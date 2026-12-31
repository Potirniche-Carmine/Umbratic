import React, {memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {ScrollView, StyleSheet, Text, View, type LayoutChangeEvent, type NativeScrollEvent, type NativeSyntheticEvent} from 'react-native';
import {
  CHAT_WIDTH, FACE, GUTTER, LandingCard, LimitFoot, Line, ModelLine, PeerLine, Pulse,
  ScheduledLine, TaskStatusMark, TEXT_WIDTH, THREAD, useNow, type ChatLimit,
} from './ChatChrome';
import {agentDisplayName, buildThreads, ChatMessage, LeadWork, NO_SUBAGENTS, NOBODY, type Block, type Receipt, type Thread} from './ChatRows';
import {Button} from './controls';
import {createFollow, followOnContentSize, followOnLayout, followOnScroll, pauseFollow, resetFollow} from './follow';
import {noFocusRing, noteScrolling} from './host';
import {ImageLightbox} from './ImageLightbox';
import {Arrive} from './motion';
import {useViewport} from './Portal';
import type {Activity, Agent, Automation, Landing, LandingAction, Message, Provider, Task} from './protocol';
import {AnsweredQuestions} from './QuestionCard';
import type {Run} from './runs';
import {automationRun} from './schedules';
import {placeTasks} from './tasks';
import {authorModelName} from './team';
import {themed} from './theme';
import type {ImagePreview} from './Thumb';
import {TITLE_HEIGHT} from './TitleBar';
import type {StepsSource} from './Work';

export {CHAT_WIDTH, Pulse, TaskStatusMark, useNow, type ChatLimit};

/** Long chats open with the newest threads mounted and reveal earlier ones on demand to keep DOM & RAM lean. */
const INITIAL_THREADS = 10;
/** Enough of the newest threads to fill the window: what a chat's first frame draws. The rest follow on the next. */
const FIRST_PAINT_THREADS = 3;
const OLDER_THREADS_STEP = 12;
const NO_TASKS: Task[] = [];
const VIRTUALIZE_THREADS_AT = 14;
const VIRTUAL_OVERSCAN_PX = 900;
const INITIAL_WINDOW_TAIL = 12;

/** Rough pixel estimate for an unmeasured thread so virtual spacers start close to actual content height. */
function estimateThreadHeight(thread: Thread, hasTopGap: boolean): number {
  let est = (hasTopGap ? THREAD : 0) + (thread.model ? 42 : 0);
  for (const block of thread.blocks) {
    if (block.type === 'message') est += 48 + Math.min(640, Math.ceil(block.message.body.length / 4.2)) + (block.asked ? 120 : 0);
    else est += block.type === 'steps' ? 40 : 34;
  }
  return est;
}

function threadIndexAt(offsets: Float64Array, y: number): number {
  let lo = 0;
  let hi = Math.max(0, offsets.length - 2);
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if ((offsets[mid] ?? 0) <= y) lo = mid; else hi = mid - 1;
  }
  return lo;
}

function senderOf(message: Message, agents: Agent[], providers: Provider[], person: string): string {
  const auto = automationRun(message)?.title;
  if (auto) return auto;
  if (message.author) return authorModelName(message.author, message.from, agents, providers);
  return message.from === 'automation' ? 'Automation' : person;
}

type BlockRenderCtx = {
  channelId: string | null; working: boolean; direct?: boolean; paused?: boolean;
  agents: Agent[]; providers: Provider[]; activity: Record<string, Activity>;
  person: string; userName?: string; leadName: string; lastRunId: string | null;
  newest: Block | undefined; marks: Map<string, Receipt>; placed: Record<string, Task[]> | null;
  automationsById: Map<string, Automation> | null; steps?: StepsSource;
  onSend: (body: string) => void; onSendNow?: () => void; onOpenAgent: (h: string, r?: string) => void;
  onOpenTask?: (id: string) => void; onOpenFile?: (p: string) => void; onOpenChat?: (id: string) => void;
  onOpenAutomation?: (a: Automation) => void; onOpenSkill?: (n: string) => void;
  onPreview: (p: ImagePreview) => void; onUnfold: () => void; shouldArrive: (k: string) => boolean;
  styles: ReturnType<typeof useStyles>;
};

function renderBlock(block: Block, index: number, total: number, ctx: BlockRenderCtx): React.ReactNode {
  const {styles} = ctx;
  switch (block.type) {
    case 'message': {
      const msgEl = <ChatMessage key={block.key} message={block.message} head={block.head} first={index === 0} last={index === total - 1}
        userName={ctx.userName} sender={senderOf(block.message, ctx.agents, ctx.providers, ctx.person)}
        asked={block.asked} answer={block.answer} mark={ctx.marks.get(block.message.id)} onSendNow={ctx.onSendNow}
        onChoose={block === ctx.newest && !ctx.working ? ctx.onSend : undefined} tasks={ctx.placed?.[block.message.id]}
        paused={ctx.paused} onOpenAgent={ctx.onOpenAgent} onOpenTask={ctx.onOpenTask} onOpenFile={ctx.onOpenFile} onPreviewImage={ctx.onPreview} />;
      return ctx.shouldArrive(block.key) ? <Arrive key={block.key} fresh>{msgEl}</Arrive> : msgEl;
    }
    case 'skill':
      return <View key={block.key} style={styles.steps}>
        <Line text={`Saved skill ${block.name}`} onPress={ctx.onOpenSkill ? () => ctx.onOpenSkill?.(block.name) : undefined} />
      </View>;
    case 'peer':
      return <View key={block.key} style={styles.steps}>
        <PeerLine message={block.message} userName={ctx.userName} onOpenChat={ctx.onOpenChat} onOpenFile={ctx.onOpenFile} />
      </View>;
    case 'answered':
      return <View key={block.key} style={styles.steps}>
        <View style={styles.answered}><AnsweredQuestions answered={block.answered} /></View>
      </View>;
    case 'scheduled':
      return <ScheduledLine key={block.key} title={block.title} automation={ctx.automationsById?.get(block.id)} onOpen={ctx.onOpenAutomation} />;
    case 'notice':
      return <View key={block.key} style={styles.steps}><Line text={block.text} /></View>;
    case 'steps': {
      // A DM's newest work stays unfolded; a channel's folds once the lead has answered.
      const newestWork = block.runId === ctx.lastRunId;
      return <LeadWork key={block.key} channelId={ctx.channelId} runId={block.runId} from={block.from} to={block.to} ms={block.ms} live={block.live}
        unfolded={newestWork && (Boolean(ctx.direct) || (ctx.working && !block.answered))} agents={block.agents}
        activity={newestWork ? ctx.activity : NOBODY} source={ctx.steps} name={ctx.leadName} direct={ctx.direct}
        providers={ctx.providers} paused={ctx.paused} onOpenAgent={ctx.onOpenAgent} onOpenFile={ctx.onOpenFile} onUnfold={ctx.onUnfold} />;
    }
  }
}

function appendLiveWork(
  baseThreads: Thread[], working: boolean, lastRunId: string | null,
  liveWork: {key: string; from: {seq: number; at?: number} | null} | null,
): Thread[] {
  const tail = working && lastRunId ? baseThreads.at(-1) : undefined;
  if (!tail || !lastRunId) return baseThreads;
  const lastBlock = tail.blocks.at(-1);
  const nextBlocks: Block[] = lastBlock?.type === 'steps' && lastBlock.runId === lastRunId
    ? [...tail.blocks.slice(0, -1), {...lastBlock, live: true}]
    : [...tail.blocks, {
      type: 'steps', key: liveWork?.key ?? `live-${lastRunId}`, runId: lastRunId, live: true, ms: 0,
      from: liveWork?.from ?? null, to: null, agents: NO_SUBAGENTS, answered: false,
    }];
  return [...baseThreads.slice(0, -1), {...tail, blocks: nextBlocks}];
}

function computeOffsets(visibleThreads: Thread[], heights: Map<string, number>): Float64Array {
  const out = new Float64Array(visibleThreads.length + 1);
  for (const [i, thread] of visibleThreads.entries()) {
    out[i + 1] = (out[i] ?? 0) + (heights.get(thread.key) ?? estimateThreadHeight(thread, i > 0));
  }
  return out;
}

function useChatWindow(opts: {channelId: string | null; threads: Thread[]; open: boolean; hasMoreEarlier?: boolean; onLoadEarlier?: () => void}) {
  const {channelId, threads, open, hasMoreEarlier, onLoadEarlier} = opts;
  const scroll = useRef<ScrollView>(null);
  const follow = useRef(createFollow());
  // How many threads were drawn when `last` was the last one; those that came after it are drawn as well.
  const [shown, setShown] = useState<{channelId: string | null; count: number; last: string | null}>({channelId, count: FIRST_PAINT_THREADS, last: null});
  const [winState, setWinState] = useState<{channelId: string | null; range: [number, number]}>({channelId, range: [0, INITIAL_WINDOW_TAIL]});
  const [, setMeasureVersion] = useState(0);
  // Measured per-thread heights for ScrollView viewport windowing (preserves native cross-message text selection).
  const refs = useRef({
    prevChannel: channelId, heights: new Map<string, number>(), anchor: null as {prevCount: number; prevHeight: number; prevY: number} | null,
    measureRaf: 0, offsets: null as Float64Array | null, visibleLen: 0, wasOpen: open,
  });

  if (refs.current.prevChannel !== channelId) {
    refs.current.prevChannel = channelId;
    refs.current.heights.clear();
    resetFollow(follow.current);
    refs.current.anchor = null;
    setShown({channelId, count: FIRST_PAINT_THREADS, last: null});
    setWinState({channelId, range: [0, INITIAL_WINDOW_TAIL]});
  }

  // A new thread takes none away at the top: that would move the page, which looks like the person scrolling up.
  const lastKey = threads.at(-1)?.key ?? null;
  const idx = shown.last !== null ? threads.findIndex(t => t.key === shown.last) : -1;
  const activeShown = shown.channelId === channelId ? shown.count + (idx >= 0 ? threads.length - 1 - idx : 0) : FIRST_PAINT_THREADS;
  const hiddenCount = Math.max(0, threads.length - activeShown);
  const visibleThreads = useMemo(() => (hiddenCount > 0 ? threads.slice(hiddenCount) : threads), [threads, hiddenCount]);
  const virtualize = visibleThreads.length > VIRTUALIZE_THREADS_AT;
  const offsets = virtualize ? computeOffsets(visibleThreads, refs.current.heights) : null;
  refs.current.offsets = offsets;
  refs.current.visibleLen = visibleThreads.length;

  useEffect(() => () => { if (refs.current.measureRaf) cancelAnimationFrame(refs.current.measureRaf); }, []);
  // Only the first paint is short: from then on there is room for what comes, so that it hides nothing above it.
  useEffect(() => {
    if (!threads.length || activeShown >= INITIAL_THREADS) return;
    const raf = requestAnimationFrame(() => {
      const {following, contentHeight, lastY} = follow.current;
      if (!following && hiddenCount && !refs.current.anchor) {
        refs.current.anchor = {prevCount: refs.current.visibleLen, prevHeight: contentHeight, prevY: lastY};
      }
      setShown(prev => (prev.channelId === channelId && prev.count >= INITIAL_THREADS ? prev : {channelId, count: INITIAL_THREADS, last: lastKey}));
    });
    return () => cancelAnimationFrame(raf);
  }, [channelId, activeShown, threads.length, hiddenCount, lastKey]);

  const setRange = useCallback((start: number, end: number) => {
    setWinState(prev => (prev.channelId === channelId && prev.range[0] === start && prev.range[1] === end ? prev : {channelId, range: [start, end]}));
  }, [channelId]);

  const updateWindow = useCallback((y: number, viewH: number) => {
    const offs = refs.current.offsets;
    const total = refs.current.visibleLen;
    if (!offs || total <= VIRTUALIZE_THREADS_AT) return;
    const h = viewH > 0 ? viewH : 800;
    setRange(Math.max(0, threadIndexAt(offs, Math.max(0, y - VIRTUAL_OVERSCAN_PX))), Math.min(total, threadIndexAt(offs, y + h + VIRTUAL_OVERSCAN_PX) + 1));
  }, [setRange]);

  useEffect(() => {
    if (!virtualize) return;
    if (follow.current.following) setRange(Math.max(0, visibleThreads.length - INITIAL_WINDOW_TAIL), visibleThreads.length);
    else updateWindow(follow.current.lastY, follow.current.viewHeight);
  }, [virtualize, visibleThreads.length, setRange, updateWindow]);

  // Switching between two non-empty channels of the same height skips onContentSizeChange/onLayout: scroll explicitly.
  useEffect(() => { if (open && threads.length > 0 && follow.current.following) scroll.current?.scrollToEnd({animated: false}); }, [channelId, threads.length, open]);
  // A chat opens at its end, also one that was kept.
  useLayoutEffect(() => {
    if (open && !refs.current.wasOpen) {
      resetFollow(follow.current);
      setRange(Math.max(0, refs.current.visibleLen - INITIAL_WINDOW_TAIL), refs.current.visibleLen);
      scroll.current?.scrollToEnd({animated: false});
    }
    refs.current.wasOpen = open;
  }, [open, setRange]);

  const onThreadMeasure = useCallback((id: string, nextH: number) => {
    if (!(nextH > 0)) return;
    const prevH = refs.current.heights.get(id);
    if (prevH !== undefined && Math.abs(prevH - nextH) < 2) return;
    refs.current.heights.set(id, nextH);
    refs.current.measureRaf ||= requestAnimationFrame(() => {
      refs.current.measureRaf = 0;
      setMeasureVersion(v => v + 1);
    });
  }, []);

  // Only scrolling up lets go of the end, and the first step up does, so new work coming in never pulls the person
  // back down while they start to read up. Non-user drops (shrink, subpixel rounding, bounce) keep it following.
  const onScroll = useCallback((event: NativeSyntheticEvent<NativeScrollEvent>) => {
    const {contentOffset, layoutMeasurement, contentSize} = event.nativeEvent;
    if (followOnScroll(follow.current, contentOffset.y, layoutMeasurement.height, contentSize.height).scrolled) noteScrolling();
    updateWindow(contentOffset.y, layoutMeasurement.height);
  }, [updateWindow]);

  const onContentSizeChange = useCallback((_: number, nextHeight: number) => {
    if (!nextHeight) return;
    if (followOnContentSize(follow.current, nextHeight)) {
      scroll.current?.scrollToEnd({animated: false});
      return;
    }
    const anchor = refs.current.anchor;
    if (anchor && nextHeight > anchor.prevHeight && refs.current.visibleLen > anchor.prevCount) {
      const targetY = anchor.prevY + (nextHeight - anchor.prevHeight);
      refs.current.anchor = null;
      follow.current.lastY = targetY;
      scroll.current?.scrollTo({y: targetY, animated: false});
      updateWindow(targetY, follow.current.viewHeight);
    }
  }, [updateWindow]);

  // The chat's own height changes as the message box under it grows with what the person writes, and shrinks once
  // it is sent: at the end, the chat stays at the end rather than leaving its last lines behind the box.
  const onLayout = useCallback((event: LayoutChangeEvent) => {
    const next = event.nativeEvent.layout.height;
    if (!next) return;
    const {changed, scrollToEnd} = followOnLayout(follow.current, next);
    if (!changed) return;
    if (scrollToEnd) scroll.current?.scrollToEnd({animated: false});
    else updateWindow(follow.current.lastY, next);
  }, [updateWindow]);

  const showEarlier = useCallback(() => {
    pauseFollow(follow.current);
    refs.current.anchor = {prevCount: refs.current.visibleLen, prevHeight: follow.current.contentHeight, prevY: follow.current.lastY};
    setShown({channelId, count: Math.max(INITIAL_THREADS, activeShown) + OLDER_THREADS_STEP, last: lastKey});
    if (hasMoreEarlier && hiddenCount <= OLDER_THREADS_STEP) onLoadEarlier?.();
  }, [channelId, activeShown, lastKey, hasMoreEarlier, hiddenCount, onLoadEarlier]);

  const activeRange: [number, number] = winState.channelId === channelId
    ? winState.range : [Math.max(0, visibleThreads.length - INITIAL_WINDOW_TAIL), visibleThreads.length];
  const winStart = offsets ? Math.min(activeRange[0], visibleThreads.length) : 0;
  const winEnd = offsets ? Math.min(activeRange[1], visibleThreads.length) : visibleThreads.length;
  return {
    scroll, follow, hiddenCount, visibleThreads, virtualize, winStart, onThreadMeasure, showEarlier, onScroll, onContentSizeChange, onLayout,
    topSpacer: offsets ? (offsets[winStart] ?? 0) : 0,
    bottomSpacer: offsets ? Math.max(0, (offsets[visibleThreads.length] ?? 0) - (offsets[winEnd] ?? 0)) : 0,
    renderedThreads: virtualize ? visibleThreads.slice(winStart, winEnd) : visibleThreads,
  };
}

function useArrivalTracker(channelId: string | null, threads: Thread[], landing: Landing | null | undefined, loading?: boolean) {
  // What was here when the channel opened is drawn in place with zero animation wrapper overhead; what comes
  // after is added to `arrived` so it animates in once and keeps a stable tree shape without remounting.
  const seen = useRef<{id: string | null; keys: Set<string> | null; arrived: Set<string>}>({id: null, keys: null, arrived: new Set()});
  if (seen.current.id !== channelId) seen.current = {id: channelId, keys: null, arrived: new Set()};
  useEffect(() => {
    if ((loading || !threads.length) && !seen.current.keys) return;
    const keys = seen.current.keys ?? (seen.current.keys = new Set());
    for (const t of threads) for (const b of t.blocks) keys.add(b.key);
    if (landing) keys.add(`landing-${landing.runId}`);
  }, [threads, landing, loading]);
  return (key: string) => {
    if (seen.current.arrived.has(key)) return true;
    if (seen.current.keys && !seen.current.keys.has(key)) {
      seen.current.arrived.add(key);
      return true;
    }
    return false;
  };
}

function renderLanding(
  landing: Landing, shouldArrive: (k: string) => boolean, onLand?: (a: LandingAction) => Promise<unknown> | void, onSend?: (b: string) => void,
) {
  const key = `landing-${landing.runId}`;
  const card = <LandingCard key={key} landing={landing} onLand={onLand} onSend={onSend} />;
  return shouldArrive(key) ? <Arrive key={key} fresh>{card}</Arrive> : card;
}

function findAnchoredIndex(visibleThreads: Thread[], landing: Landing | null | undefined, working: boolean): number {
  if (!landing || working) return -1;
  const found = visibleThreads.findIndex(t => t.blocks.some(b => b.runId === landing.runId));
  return found >= 0 ? found : visibleThreads.length - 1;
}

/**
 * The main chat of the open channel, newest at the bottom, a thread for each request: what the person asked and what
 * the lead answered, on one line down the page, with a row under a lead message for each task it started. It follows
 * new messages while the person is at the bottom, and leaves them where they are when they have scrolled up to read.
 */
export const Chat = memo(function Chat({
  channelId, working, limit, agents, messages, runs: precomputedRuns, tasks = NO_TASKS, landing, providers, activity,
  userName, direct, paused, loading, hasMoreEarlier, loadingEarlier, onLoadEarlier, steps, onSend, onLand,
  onOpenAgent, onOpenTask, onOpenFile, onOpenChat, automations, onOpenAutomation, onOpenSkill, queued, sent, read, onSendNow, open = true,
}: {
  channelId: string | null; working: boolean; agents: Agent[]; messages: Message[]; runs?: Run[]; tasks?: Task[];
  limit?: ChatLimit | null; landing?: Landing | null; providers: Provider[]; activity: Record<string, Activity>;
  userName?: string; direct?: boolean; paused?: boolean; loading?: boolean;
  hasMoreEarlier?: boolean; loadingEarlier?: boolean; onLoadEarlier?: () => void; steps?: StepsSource;
  onSend: (body: string) => void; onLand?: (action: LandingAction) => Promise<unknown> | void;
  onOpenThreads: (runId: string) => void; onOpenAgent: (handle: string, runId?: string) => void;
  onOpenTask?: (taskId: string) => void; onOpenFile?: (path: string) => void; onOpenChat?: (channelId: string) => void;
  automations?: Automation[]; onOpenAutomation?: (automation: Automation) => void; onOpenSkill?: (name: string) => void;
  queued?: string[]; sent?: string[]; read?: string[]; onSendNow?: () => void; open?: boolean;
}) {
  const styles = useStyles();
  const viewport = useViewport();
  const [preview, setPreview] = useState<ImagePreview | null>(null);
  const marks = useMemo(() => {
    const byId = new Map<string, Receipt>();
    for (const id of read ?? []) byId.set(id, 'Read');
    for (const id of sent ?? []) byId.set(id, 'Sent');
    for (const id of queued ?? []) byId.set(id, 'Queued');
    return byId;
  }, [queued, sent, read]);
  // A channel's main chat is its main messages: what is said in a task's thread stays in the thread.
  const main = useMemo(() => (direct ? null : messages.filter(m => m.main)), [direct, messages]);
  const placed = useMemo(() => (main ? placeTasks(main, tasks) : null), [main, tasks]);
  const automationsById = useMemo(() => (automations?.length ? new Map(automations.map(a => [a.id, a])) : null), [automations]);
  const lead = agents.at(0);
  // Build historical threads without depending on `working`, so starting/stopping a run never reparses the chat.
  const {baseThreads, nextModel, lastRunId, liveWork} = useMemo(
    () => buildThreads({main, dmRuns: direct ? precomputedRuns : undefined, dmMessages: direct ? messages : undefined, direct, lead, providers: direct ? providers : undefined}),
    [main, direct, precomputedRuns, messages, lead, providers],
  );
  const threads = useMemo(() => appendLiveWork(baseThreads, working, lastRunId, liveWork), [baseThreads, working, lastRunId, liveWork]);
  const leadName = useMemo(() => agentDisplayName(lead, providers), [lead, providers]);
  const win = useChatWindow({channelId, threads, open, hasMoreEarlier, onLoadEarlier});
  const shouldArrive = useArrivalTracker(channelId, threads, landing, loading);

  if (!threads.length) {
    if (loading) return <View style={styles.scroll} />;
    // Placed from the window's height, not centred in what the composer leaves: it stays put as the composer grows.
    return <View style={[styles.empty, {paddingTop: Math.max(24, Math.round((viewport.height - TITLE_HEIGHT) / 2) - 80)}]}>
      <Text style={styles.emptyText}>{direct ? 'What would you like to work on?' : 'Tell the team what to do.'}</Text>
    </View>;
  }

  const anchoredIndex = findAnchoredIndex(win.visibleThreads, landing, working);
  const trimmedName = userName?.trim();
  const blockCtx: BlockRenderCtx = {
    channelId, working, direct, paused, agents, providers, activity, person: trimmedName && trimmedName.length > 0 ? trimmedName : 'You',
    userName, leadName, lastRunId, newest: threads.at(-1)?.blocks.at(-1), marks, placed, automationsById,
    steps, onSend, onSendNow, onOpenAgent, onOpenTask, onOpenFile, onOpenChat, onOpenAutomation, onOpenSkill,
    onPreview: setPreview, onUnfold: () => pauseFollow(win.follow.current), shouldArrive, styles,
  };
  const showEarlierBtn = win.hiddenCount > 0 || Boolean(hasMoreEarlier);
  const fetchingEarlier = Boolean(loadingEarlier) && win.hiddenCount === 0;

  return <ScrollView ref={win.scroll} horizontal={false} showsHorizontalScrollIndicator={false} {...noFocusRing} style={styles.scroll}
    contentContainerStyle={styles.scrollContent} keyboardShouldPersistTaps="handled"
    onScroll={win.onScroll} scrollEventThrottle={32} onContentSizeChange={win.onContentSizeChange} onLayout={win.onLayout}>
    <View style={styles.column}>
      {showEarlierBtn ? <View style={styles.earlier}>
        <Button label={fetchingEarlier ? 'Loading earlier messages…' : 'Show earlier messages'} quiet disabled={fetchingEarlier} onPress={win.showEarlier} />
      </View> : null}
      {win.topSpacer > 0 ? <View style={{height: win.topSpacer}} /> : null}
      {win.renderedThreads.map((thread, localIdx) => {
        const at = win.winStart + localIdx;
        return <View key={thread.key} style={at > 0 ? {paddingTop: THREAD} : undefined}
          onLayout={win.virtualize ? e => win.onThreadMeasure(thread.key, e.nativeEvent.layout.height) : undefined}>
          {thread.model ? <ModelLine name={thread.model} /> : null}
          {thread.blocks.map((block, i) => renderBlock(block, i, thread.blocks.length, blockCtx))}
          {landing && at === anchoredIndex ? renderLanding(landing, shouldArrive, onLand, onSend) : null}
        </View>;
      })}
      {win.bottomSpacer > 0 ? <View style={{height: win.bottomSpacer}} /> : null}
      {nextModel ? <ModelLine name={nextModel} last /> : null}
      {limit && !working ? <View style={styles.steps}><LimitFoot limit={limit} /></View> : null}
    </View>
    {preview ? <ImageLightbox uri={preview.uri} suggestedName={preview.suggestedName} thumbUri={preview.thumbUri} initialSize={preview.initialSize}
      loadFull={preview.loadFull} onClose={() => setPreview(null)} /> : null}
  </ScrollView>;
});

const useStyles = themed(colors => StyleSheet.create({
  scroll: {flex: 1},
  // The message box keeps a line of its own over itself, which is most of the room under the last message.
  scrollContent: {flexGrow: 1, justifyContent: 'flex-end', paddingTop: 20, paddingBottom: 12},
  column: {width: '100%', maxWidth: CHAT_WIDTH, paddingHorizontal: 28, alignSelf: 'center'},
  earlier: {alignItems: 'center', marginBottom: 20},
  steps: {marginLeft: FACE / 2 - 0.5, paddingTop: 8, paddingLeft: GUTTER - FACE / 2 - 0.5, borderLeftWidth: 1, borderColor: colors.hairline},
  answered: {paddingBottom: 4, maxWidth: TEXT_WIDTH - GUTTER, minWidth: 0},
  empty: {flex: 1, alignItems: 'center'},
  emptyText: {fontSize: 15, color: colors.muted},
}));
