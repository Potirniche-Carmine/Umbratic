import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {PanResponder, Pressable, StyleSheet, Text, View} from 'react-native';
import {Avatar, CircleDot, CircleFill} from './Avatar';
import {Pulse} from './Chat';
import {type Colors} from './colors';
import {AnimatedChevron, Hoverable} from './controls';
import {useEscape} from './escape';
import {FadingScroll} from './FadingScroll';
import {copyText, cursorStyle, hoverProps, lockDragCursor, noFocusRing, useHoverCursor} from './host';
import {Icon} from './Icon';
import {Markdown} from './Markdown';
import {useViewport} from './Portal';
import type {Activity, Agent, Message, Provider, Step} from './protocol';
import {subAgentName, subAgentSteps} from './running';
import {agentLog, caption, firstLines, leadLog, subAgents, thread, threadBody, type Run} from './runs';
import {SUBAGENT, agentEffortLabel, agentModelName, agentStatus, agentWorkingLabel, authorModelName, authorModelSummary, leadWaitNote, roleLabel} from './team';
import {speedWords} from './localModels';
import {themed, useTheme} from './theme';
import {Steps, useNote, useSpeed, useSteps, type StepsSource} from './Work';

export const MIN_PANEL_WIDTH = 260;
export const DEFAULT_PANEL_WIDTH = 300;
export const MAX_PANEL_WIDTH = 540;
const EMPTY_MESSAGES: Message[] = [];

/** What the right-hand side panel is currently showing. */
export type PanelView =
  | {kind: 'roster'}
  | {kind: 'threads'; runId: string}
  /** `back` is what Back returns to: the sub-agent threads or the log the agent was opened from. With `call`, what a
   * sub-agent of the agent's CLI's own did: the one that call in the agent's log of `runId` started. */
  | {kind: 'agent'; handle: string; runId?: string; call?: string; back?: PanelView}
  | {kind: 'task'; taskId: string}
  | {kind: 'diff'; taskId: string}
  | {kind: 'notes'};

const NOBODY: Record<string, Activity> = {};

/** Non-scaling header button so fast clicks on Back or Close never drop mid-press during live activity updates. */
export const PanelHeaderButton = memo(function PanelHeaderButton({icon, label, size = 18, onPress}: {
  icon: 'close' | 'chevronLeft'; label: string; size?: number; onPress: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Hoverable accessibilityRole="button" accessibilityLabel={label} onPress={onPress} hitSlop={8}
    style={({hovered, pressed}) => [styles.headerButton, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
    {({hovered}) => <Icon name={icon} color={hovered ? colors.text : colors.secondary} size={size} />}
  </Hoverable>;
});

/** Who an agent is in a run: as what it wrote there says, else as the engine said when it set to work, else by its seat.
 * One with no seat, a subagent, is named with its effort too ("Claude Opus 5.5 · Medium"). */
export function whoIs(handle: string, run: Run | null, agents: Agent[], providers: Provider[], seen: Record<string, Activity>): {provider: Provider['id'] | null; name: string} {
  const author = run?.messages.find(message => message.from === handle)?.author ?? seen[handle]?.author;
  const agent = agents.find(item => item.handle === handle);
  return {
    provider: author?.provider ?? agent?.provider ?? null,
    name: author ? (agent ? authorModelName : authorModelSummary)(author, handle, agents, providers) : (agent ? agentModelName(agent, providers) : roleLabel(handle)),
  };
}

/** Finds the best run to display for `handle`: the requested run if it has activity, else the most recent relevant run. */
function resolveRun(runs: Run[], handle: string, preferredRunId?: string, working?: boolean): Run | null {
  const hasHandle = (run: Run) => run.messages.some(message => message.from === handle || message.to.includes(handle));
  if (preferredRunId) {
    const exact = runs.find(run => run.id === preferredRunId);
    if (exact && (hasHandle(exact) || (working && exact === runs[runs.length - 1]))) return exact;
  }
  for (let index = runs.length - 1; index >= 0; index--) {
    if (hasHandle(runs[index])) return runs[index];
  }
  return working && runs.length ? runs[runs.length - 1] : null;
}

/**
 * Draggable left-edge resize handle for ThreadsPanel, isolated so its hover state never re-renders the panel. While
 * dragging it hands the panel its width at most once per animation frame, clamped; on release it reports it once.
 */
const PanelSash = memo(function PanelSash({width, minWidth, maxWidth, onDrag, onResize, onResizeEnd}: {
  width: number;
  minWidth: number;
  maxWidth: number;
  /** The width while dragging, or null once the drag is over. */
  onDrag: (width: number | null) => void;
  onResize?: (width: number) => void;
  onResizeEnd?: (width: number) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const widthRef = useRef(width);
  widthRef.current = width;
  const pendingWidth = useRef<number | null>(null);
  const dragRaf = useRef<number | null>(null);
  const [sashHovered, setSashHovered] = useState(false);
  const [resizing, setResizing] = useState(false);
  const startWidth = useRef(width);
  const minWidthRef = useRef(minWidth);
  minWidthRef.current = minWidth;
  const maxWidthRef = useRef(maxWidth);
  maxWidthRef.current = maxWidth;
  const onDragRef = useRef(onDrag);
  onDragRef.current = onDrag;
  const onResizeRef = useRef(onResize);
  onResizeRef.current = onResize;
  const onResizeEndRef = useRef(onResizeEnd);
  onResizeEndRef.current = onResizeEnd;
  const lastDraggedWidth = useRef<number | null>(null);

  useHoverCursor('col-resize', sashHovered);
  useEffect(() => () => {
    lockDragCursor(null);
    if (dragRaf.current !== null) cancelAnimationFrame(dragRaf.current);
  }, []);

  const sashPan = useMemo(() => {
    const flushWidth = () => {
      dragRaf.current = null;
      if (pendingWidth.current !== null) onDragRef.current(pendingWidth.current);
    };
    const finish = () => {
      if (dragRaf.current !== null) cancelAnimationFrame(dragRaf.current);
      dragRaf.current = null;
      pendingWidth.current = null;
      setResizing(false);
      lockDragCursor(null);
      const finalWidth = lastDraggedWidth.current;
      lastDraggedWidth.current = null;
      if (finalWidth !== null) {
        onResizeRef.current?.(finalWidth);
        onResizeEndRef.current?.(finalWidth);
      }
      onDragRef.current(null);
    };
    return PanResponder.create({
      onStartShouldSetPanResponder: () => true,
      onMoveShouldSetPanResponder: (_, g) => Math.abs(g.dx) > 2,
      onPanResponderTerminationRequest: () => false,
      onPanResponderGrant: () => {
        startWidth.current = widthRef.current;
        lastDraggedWidth.current = widthRef.current;
        pendingWidth.current = widthRef.current;
        setResizing(true);
        lockDragCursor('col-resize');
      },
      onPanResponderMove: (_, g) => {
        const next = Math.round(Math.max(minWidthRef.current, Math.min(maxWidthRef.current, startWidth.current - g.dx)));
        if (next === pendingWidth.current) return;
        pendingWidth.current = next;
        lastDraggedWidth.current = next;
        if (dragRaf.current === null) {
          dragRaf.current = requestAnimationFrame(flushWidth);
        }
      },
      onPanResponderRelease: finish,
      onPanResponderTerminate: finish,
    });
  }, []);

  return <View {...sashPan.panHandlers} {...hoverProps(setSashHovered)} accessibilityLabel="Resize panel" style={[styles.sash, cursorStyle('col-resize')]}>
    <View style={[styles.sashLine, (sashHovered || resizing) && {backgroundColor: colors.muted}]} />
  </View>;
});

/**
 * The docked right-hand sidebar: shows everyone in the chat with live status, drills into any agent clicked from the
 * roster or named in the chat, and opens a run's sub-agent threads. Always stays docked beside the chat at a constant
 * user-resizable width without dimming or covering the conversation.
 */
export const ThreadsPanel = memo(function ThreadsPanel({open, channelId, view, width, runs, agents, direct, home, side, providers, activity, working, steps, paused, onView, onResize, onResizeEnd, onOpenFile}: {
  open: boolean;
  channelId: string;
  view: PanelView;
  width: number;
  runs: Run[];
  agents: Agent[];
  /** A DM: its one agent is named as such. */
  direct?: boolean;
  /** What the panel shows when no agent or thread is open: the members of a channel, or a DM's past chats. */
  home: React.ReactNode;
  /** What it shows for a task's thread, its changes or the Notes: drawn by the caller. */
  side?: React.ReactNode;
  providers: Provider[];
  activity: Record<string, Activity>;
  working: boolean;
  steps: StepsSource;
  paused?: boolean;
  onView: (next: PanelView) => void;
  onResize?: (width: number) => void;
  onResizeEnd?: (width: number) => void;
  onOpenFile?: (path: string) => void;
}) {
  const styles = useStyles();
  const viewport = useViewport();
  const maxWidth = Math.max(220, Math.min(MAX_PANEL_WIDTH, Math.round(viewport.width * 0.48)));
  const minWidth = Math.min(MIN_PANEL_WIDTH, maxWidth);
  const clampedPropWidth = Math.max(minWidth, Math.min(maxWidth, width));

  // The width while the sash is dragged, set at most once a frame. What the panel shows is memoised or handed in as
  // elements made by the caller, so drawing it at a new width each frame re-renders little. The chat beside it takes
  // the rest as it goes, so what shows while dragging is what there will be on release.
  const [dragWidth, setDragWidth] = useState<number | null>(null);
  const shownWidth = dragWidth ?? clampedPropWidth;

  const canGoBack = view.kind !== 'roster';
  const goRoster = useCallback(() => onView({kind: 'roster'}), [onView]);
  const goBack = useCallback(() => {
    onView(view.kind === 'agent' && view.back ? view.back : {kind: 'roster'});
  }, [view, onView]);
  useEscape(goBack, open && canGoBack);

  const selectAgentFromThreads = useCallback((handle: string, runId: string) => {
    onView({kind: 'agent', handle, runId, back: {kind: 'threads', runId}});
  }, [onView]);
  const selectAgentFromLog = useCallback((handle: string, runId: string) => {
    if (view.kind === 'agent') onView({kind: 'agent', handle, runId, back: view});
  }, [view, onView]);

  const latestRun = runs[runs.length - 1] ?? null;
  const threadsRun = view.kind === 'threads' ? runs.find(run => run.id === view.runId) ?? null : null;
  const agentRun = view.kind === 'agent' ? resolveRun(runs, view.handle, view.runId, working) : null;
  const liveActivity = working ? activity : NOBODY;
  const leadWait = view.kind === 'agent' && view.handle === 'lead' ? leadWaitNote(agents, liveActivity, working) : null;

  if (!open) return null;

  let agentDoingLabel: string | undefined;
  if (view.kind === 'agent' && working && (!agentRun || agentRun === latestRun)) {
    const started = Object.values(liveActivity).some(item => item.working);
    const activeHere = started ? !!liveActivity[view.handle]?.working : view.handle === 'lead';
    if (activeHere || (view.handle === 'lead' && !!leadWait)) {
      agentDoingLabel = agentWorkingLabel(view.handle, leadWait);
    }
  }

  return <View accessibilityLabel="Side panel" style={[styles.docked, {width: shownWidth}]}>
    <PanelSash width={shownWidth} minWidth={minWidth} maxWidth={maxWidth} onDrag={setDragWidth}
      onResize={onResize} onResizeEnd={onResizeEnd} />
    <View style={styles.panelBody}>
      {view.kind === 'threads' && threadsRun ? (
        <ThreadsView run={threadsRun} agents={agents} providers={providers} activity={working && threadsRun === latestRun ? activity : NOBODY}
          seen={threadsRun === latestRun ? activity : NOBODY}
          paused={paused} onBack={goRoster} onSelectAgent={selectAgentFromThreads}
          onOpenFile={onOpenFile} onDismiss={goRoster} />
      ) : view.kind === 'agent' && view.call && view.runId ? (
        <SubAgentView runId={view.runId} handle={view.handle} call={view.call} working={working} steps={steps} paused={paused}
          onBack={goBack} onOpenFile={onOpenFile} onDismiss={goRoster} />
      ) : view.kind === 'agent' ? (
        <AgentView channelId={channelId} handle={view.handle} run={agentRun} agents={agents} providers={providers}
          seen={!agentRun || agentRun === latestRun ? activity : NOBODY} direct={direct}
          doingLabel={agentDoingLabel} steps={steps} paused={paused}
          backLabel={view.back?.kind === 'threads' ? 'Back to sub-agent threads' : 'Back'}
          onBack={goBack} onOpenAgent={selectAgentFromLog} onOpenFile={onOpenFile} onDismiss={goRoster} />
      ) : (view.kind === 'task' || view.kind === 'diff' || view.kind === 'notes') && side ? side : home}
    </View>
  </View>;
});

/** A face, with a Discord-style status dot cutout at its bottom-right corner. */
export function Face({provider, userName, size, status, ring, paused}: {
  provider?: Provider['id'] | null; userName?: string; size: number; status?: 'online' | 'working'; ring?: string; paused?: boolean;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const badge = size >= 30 ? 14 : 12;
  const inner = size >= 30 ? 8 : 7;
  return <View style={{width: size, height: size}}>
    <Avatar provider={provider} userName={userName} size={size} />
    {status === 'working' ? <View style={[styles.statusCorner, {width: badge, height: badge}]}>
      <CircleFill size={badge} fill={ring ?? colors.panel}><Pulse size={inner} paused={paused} /></CircleFill>
    </View> : status === 'online' ? <View style={[styles.statusCorner, {width: badge, height: badge}]}>
      <CircleDot size={badge} color={colors.pass} ring={ring ?? colors.panel} ringWidth={size >= 30 ? 2.5 : 2} />
    </View> : null}
  </View>;
}

export function roleColor(role: Agent['role'], colors: Colors): string {
  if (role === 'lead') return colors.roleLead;
  if (role === 'reviewer') return colors.roleReviewer;
  return colors.roleWorker;
}

/** The person's own row at the top of the Team panel: face and name, no activity line or click action. */
export function RosterPerson({userName, size = 32}: {userName?: string; size?: number}) {
  const {colors} = useTheme(); const styles = useStyles();
  const trimmed = userName?.trim() || undefined;
  return <View style={[styles.member, size > 32 && {height: size + 16}]}>
    <Face userName={trimmed} size={size} />
    <View style={styles.memberBody}>
      <Text selectable={false} numberOfLines={1} style={[styles.memberName, {color: colors.roleUser}]}>{trimmed ?? 'You'}</Text>
    </View>
  </View>;
}

/** One sub-agent's card in the Sub-agent threads view: who it is, which opens everything it did, and its thread. */
const SubAgentCard = memo(function SubAgentCard({handle, runId, provider, name, messages, working, paused, onSelect, onOpenFile}: {
  handle: string; runId: string; provider: Provider['id'] | null; name: string; messages: Message[]; working: boolean; paused?: boolean;
  onSelect: (handle: string, runId: string) => void; onOpenFile?: (path: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const handlePress = useCallback(() => onSelect(handle, runId), [onSelect, handle, runId]);
  return <View style={styles.agentCard}>
    <Hoverable accessibilityRole="button" accessibilityLabel={`Everything ${roleLabel(handle)} did`}
      onPress={handlePress}
      style={({hovered, pressed}) => [styles.agentCardHead, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
      {({hovered}) => <>
        <Face provider={provider} size={26} status={working ? 'working' : undefined} ring={hovered ? colors.fill : colors.raised} paused={paused} />
        <View style={styles.agentCardIdentity}>
          <Text selectable={false} numberOfLines={1} style={styles.agentCardRole}>{name}</Text>
          <Text selectable={false} numberOfLines={1} style={styles.agentCardProvider}>{roleLabel(handle)}</Text>
        </View>
        <AnimatedChevron hovered={hovered} color={colors.muted} activeColor={colors.text} size={16} />
      </>}
    </Hoverable>
    <View style={styles.agentCardBody}>
      {messages.map((message, index) => {
        const isReview = message.kind === 'review';
        const reviewBorder = isReview ? (message.verdict === 'pass' ? colors.pass : colors.fail) : undefined;
        return <View key={message.id} style={[
          index > 0 && styles.entryDivider,
          isReview && [styles.threadReviewBox, {borderLeftColor: reviewBorder}],
        ]}>
          <Entry message={message} reader={handle} onOpenFile={onOpenFile} />
        </View>;
      })}
    </View>
  </View>;
});

/** Every sub-agent's thread for one delegated run, each in its own card. */
const ThreadsView = memo(function ThreadsView({run, agents, providers, activity, seen, paused, onBack, onSelectAgent, onOpenFile, onDismiss}: {
  run: Run; agents: Agent[]; providers: Provider[]; activity: Record<string, Activity>; seen: Record<string, Activity>; paused?: boolean;
  onBack: () => void; onSelectAgent: (handle: string, runId: string) => void; onOpenFile?: (path: string) => void; onDismiss: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const cards = useMemo(
    () => subAgents(run).map(handle => ({handle, ...whoIs(handle, run, agents, providers, seen), messages: thread(run, handle)})),
    [run, agents, providers, seen],
  );
  return <>
    <View style={styles.top}>
      <View style={styles.backTitle}>
        <PanelHeaderButton icon="chevronLeft" label="Back" size={19} onPress={onBack} />
        <Text selectable={false} numberOfLines={1} style={styles.title}>Sub-agent threads</Text>
      </View>
      <View style={styles.topActions}>
        <PanelHeaderButton icon="close" label="Back" onPress={onDismiss} />
      </View>
    </View>
    <FadingScroll surface={colors.panel} onward="page" label="Scroll down" contentContainerStyle={styles.threadsContent}>
      {cards.map(card => (
        <SubAgentCard key={card.handle} handle={card.handle} runId={run.id} provider={card.provider} name={card.name}
          messages={card.messages} working={!!activity[card.handle]?.working} paused={paused}
          onSelect={onSelectAgent} onOpenFile={onOpenFile} />
      ))}
    </FadingScroll>
  </>;
});

/** One agent: its model name, role tag, effort, and full interleaved thread + tool activity log. */
const AgentView = memo(function AgentView({channelId, handle, run, agents, providers, seen, direct, doingLabel, steps, paused, backLabel, onBack, onOpenAgent, onOpenFile, onDismiss}: {
  channelId: string; handle: string; run: Run | null; agents: Agent[]; providers: Provider[]; seen: Record<string, Activity>; direct?: boolean; doingLabel?: string; steps: StepsSource;
  paused?: boolean; backLabel: string; onBack: () => void; onOpenAgent: (handle: string, runId: string) => void; onOpenFile?: (path: string) => void; onDismiss: () => void;
}) {
  const styles = useStyles();
  const agent = agents.find(item => item.handle === handle);
  const {provider, name: displayName} = whoIs(handle, run, agents, providers, seen);
  const effort = agent ? agentEffortLabel(agent, providers) : null;
  const liveRate = useSpeed(channelId, seen[handle]?.working ? handle : '');
  const activeSpeed = seen[handle]?.working ? (liveRate ?? seen[handle]?.speed) : undefined;
  let lastSpeed: number | undefined;
  if (run?.messages) {
    for (let i = run.messages.length - 1; i >= 0; i--) {
      const m = run.messages[i];
      if (m.from === handle && m.author?.speed) { lastSpeed = m.author.speed; break; }
    }
  }
  const speed = activeSpeed ?? lastSpeed;
  const headerSub = [effort, speed ? speedWords(speed) : null].filter(Boolean).join(' \u00b7 ');

  return <>
    <View style={styles.top}>
      <View style={styles.backTitle}>
        <PanelHeaderButton icon="chevronLeft" label={backLabel} size={19} onPress={onBack} />
        <Face provider={provider} size={26} status={doingLabel ? 'working' : 'online'} paused={paused} />
        <View style={styles.agentTitleCopy}>
          <View style={styles.agentTitleLine}>
            <Text selectable={false} numberOfLines={1} style={styles.title}>{displayName}</Text>
            <View style={styles.roleTag}><Text selectable={false} style={styles.roleTagText}>{direct && handle === 'lead' ? 'DM' : roleLabel(handle)}</Text></View>
          </View>
          {headerSub ? <Text selectable={false} numberOfLines={1} style={styles.agentHeaderSub}>{headerSub}</Text> : null}
        </View>
      </View>
      <View style={styles.topActions}>
        <PanelHeaderButton icon="close" label="Back" onPress={onDismiss} />
      </View>
    </View>
    {run
      ? <AgentLog key={`${run.id}:${handle}`} channelId={channelId} run={run} handle={handle} agents={agents} providers={providers} seen={seen}
        doingLabel={doingLabel} steps={steps} paused={paused} onOpenAgent={onOpenAgent} onOpenFile={onOpenFile} />
      : <View style={styles.emptyAgent}>
        {doingLabel
          ? <Now channelId={channelId} handle={handle} label={doingLabel} paused={paused} />
          : <Text selectable={false} style={styles.emptyAgentText}>No activity yet in this channel.</Text>}
      </View>}
  </>;
});

/**
 * What a sub-agent of a CLI's own or a command in the background did, out of the log of the agent that started it, as
 * an agent's log shows it: what it was asked or the command, then its steps or what the command printed, live while it
 * goes on.
 */
const SubAgentView = memo(function SubAgentView({runId, handle, call, working, steps: source, paused, onBack, onOpenFile, onDismiss}: {
  runId: string; handle: string; call: string; working: boolean; steps: StepsSource; paused?: boolean;
  onBack: () => void; onOpenFile?: (path: string) => void; onDismiss: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const {steps, loading, hasMore, loadingEarlier, loadEarlier} = useSteps(source, runId, handle);
  const mine = useMemo(() => subAgentSteps(steps, call), [steps, call]);
  const going = working && mine.going;
  return <>
    <View style={styles.top}>
      <View style={styles.backTitle}>
        <PanelHeaderButton icon="chevronLeft" label="Back" size={19} onPress={onBack} />
        <View style={styles.subAgentIcon}><Icon name={mine.started?.act === 'run' ? 'terminal' : 'bot'} color={colors.secondary} size={17} /></View>
        <Text selectable={false} numberOfLines={1} style={styles.title}>{mine.started ? subAgentName(mine.started) : 'Sub-agent'}</Text>
      </View>
      <View style={styles.topActions}>
        <PanelHeaderButton icon="close" label="Back" onPress={onDismiss} />
      </View>
    </View>
    {!mine.steps.length && !going && !loading && !hasMore
      ? <View style={styles.emptyAgent}><Text selectable={false} style={styles.emptyAgentText}>No activity yet in this run.</Text></View>
      : <FadingScroll key={`${runId}:${handle}:${call}`} surface={colors.panel} onward="end" label="Scroll to the end" startAtEnd follow={going}
        contentContainerStyle={[styles.content, styles.log]}>
        {hasMore && !mine.started ? (
          <Hoverable accessibilityRole="button" accessibilityLabel="Show earlier steps" disabled={loadingEarlier} onPress={loadEarlier}
            style={({hovered, pressed}) => [styles.logToggle, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
            <Text selectable={false} style={styles.logToggleText}>{loadingEarlier ? 'Loading earlier steps…' : 'Show earlier steps'}</Text>
          </Hoverable>
        ) : null}
        {mine.steps.length ? <View style={styles.work}><Steps steps={mine.steps} onOpenFile={onOpenFile} /></View> : null}
        {going ? <View style={styles.now}>
          <Pulse paused={paused} />
          <Text selectable={false} numberOfLines={1} style={styles.nowText}>Working</Text>
        </View> : null}
      </FadingScroll>}
  </>;
});

/** Hover-revealed copy button for a thread entry, mounted only while hovered or showing Copied. */
function EntryCopyButton({body, label, onKeepVisible}: {body: string; label: string; onKeepVisible: (keep: boolean) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const [copied, setCopied] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useHoverCursor('pointer', hovered);
  useEffect(() => { onKeepVisible(hovered || copied); }, [hovered, copied, onKeepVisible]);
  useEffect(() => () => {
    if (timer.current !== undefined) clearTimeout(timer.current);
    onKeepVisible(false);
  }, [onKeepVisible]);
  const onCopy = () => {
    copyText(body);
    setCopied(true);
    if (timer.current !== undefined) clearTimeout(timer.current);
    timer.current = setTimeout(() => setCopied(false), 1600);
  };
  return <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel={`Copy ${label}`} onPress={onCopy} hitSlop={6}
    onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
    style={({pressed}) => [styles.entryCopy, cursorStyle('pointer'), hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
    <Icon name={copied ? 'check' : 'copy'} color={copied ? colors.text : colors.muted} size={13} />
    <Text selectable={false} style={[styles.entryCopyText, copied && {color: colors.text}]}>{copied ? 'Copied' : 'Copy'}</Text>
  </Pressable>;
}

/** One message of a thread: a line saying what it is, with reviews highlighted by a distinct badge and verdict pill.
 * A long one shows its first lines until it is opened. */
const Entry = memo(function Entry({message, reader, onOpenFile}: {message: Message; reader: string; onOpenFile?: (path: string) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const [keepCopy, setKeepCopy] = useState(false);
  const said = caption(message, reader);
  const body = threadBody(message);
  const first = useMemo(() => firstLines(body), [body]);
  const [whole, setWhole] = useState(false);
  const shown = first !== null && !whole ? first : body;
  const isReview = message.kind === 'review';
  const passed = message.verdict === 'pass';
  const failed = said.tone === 'error';
  const showCopy = !!body && (hovered || keepCopy);
  const reviewTarget = isReview && reader === 'reviewer' && message.to[0] ? ` · ${roleLabel(message.to[0])}` : '';
  return <View {...hoverProps(setHovered)} style={styles.entry}>
    <View style={styles.entryHead}>
      {isReview ? (
        <View style={styles.entryHeadTitle}>
          <Icon name={passed ? 'shieldCheck' : 'circleAlert'} size={16} stroke={2} color={passed ? colors.pass : colors.fail} />
          <Text selectable={false} numberOfLines={1} style={styles.reviewHeading}>{`Review${reviewTarget}`}</Text>
          <View style={[styles.verdictPill, {backgroundColor: passed ? colors.passTint : colors.failTint}]}>
            <Text selectable={false} style={[styles.verdictPillText, {color: passed ? colors.pass : colors.fail}]}>
              {passed ? 'Passed' : 'Sent back'}
            </Text>
          </View>
        </View>
      ) : (
        <View style={styles.entryHeadTitle}>
          {said.tone === 'plain' ? null
            : <Icon name={said.tone === 'pass' ? 'circleCheck' : 'circleAlert'} size={15} stroke={2}
              color={said.tone === 'pass' ? colors.pass : failed ? colors.danger : colors.fail} />}
          <Text selectable={false} numberOfLines={1} style={[styles.caption, failed && {color: colors.danger}]}>{said.text}</Text>
        </View>
      )}
      {showCopy ? <EntryCopyButton body={body} label={said.text} onKeepVisible={setKeepCopy} /> : null}
    </View>
    {shown ? <Markdown body={shown} style={failed ? styles.bodyFailed : styles.body} surface={colors.raised} onFilePress={onOpenFile} /> : null}
    {first !== null ? (
      <Hoverable accessibilityRole="button" onPress={() => setWhole(now => !now)}
        style={({hovered: over, pressed}) => [styles.logToggle, over && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
        <Text selectable={false} style={styles.logToggleText}>{whole ? 'Show less' : 'Show all'}</Text>
      </Hoverable>
    ) : null}
  </View>;
});

/**
 * One agent's full details in a run: its messages (tasks, reports, reviews) interleaved with its tool activity log
 * by default, hydrated from cache and tail-paginated so opening any agent stays fast.
 */
/** The last line of an agent's log while it works: what it is doing, in its own words once it has said. */
const Now = memo(function Now({channelId, handle, label, paused}: {channelId: string; handle: string; label: string; paused?: boolean}) {
  const styles = useStyles();
  const note = useNote(channelId, handle);
  return <View style={styles.now}>
    <Pulse paused={paused} />
    <Text selectable={false} numberOfLines={1} style={styles.nowText}>{note || label}</Text>
  </View>;
});

/** A sub-agent the agent handed work to, in the agent's log: who it is and what it was asked, which opens its log. */
const SubAgentRow = memo(function SubAgentRow({handle, runId, provider, name, asked, onOpen}: {
  handle: string; runId: string; provider: Provider['id'] | null; name: string; asked: string; onOpen: (handle: string, runId: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Hoverable accessibilityRole="button" accessibilityLabel={`Everything ${roleLabel(handle)} did`} onPress={() => onOpen(handle, runId)}
    style={({hovered, pressed}) => [styles.logEntryCard, styles.subAgentRow, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
    {({hovered}) => <>
      <Face provider={provider} size={22} />
      <View style={styles.agentCardIdentity}>
        <Text selectable={false} numberOfLines={1} style={styles.subAgentName}>{name}</Text>
        {asked ? <Text selectable={false} numberOfLines={1} style={styles.subAgentAsked}>{asked}</Text> : null}
      </View>
      <AnimatedChevron hovered={hovered} color={colors.muted} activeColor={colors.text} size={16} />
    </>}
  </Hoverable>;
});

const AgentLog = memo(function AgentLog({channelId, run, handle, agents, providers, seen, doingLabel, steps: source, paused, onOpenAgent, onOpenFile}: {
  channelId: string; run: Run; handle: string; agents: Agent[]; providers: Provider[]; seen: Record<string, Activity>; doingLabel?: string; steps: StepsSource;
  paused?: boolean; onOpenAgent: (handle: string, runId: string) => void; onOpenFile?: (path: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const {steps, loading, hasMore, loadingEarlier, loadEarlier} = useSteps(source, run.id, handle);
  const items = useMemo(
    () => (handle === 'lead' ? leadLog(run, steps) : agentLog(run, handle, steps)),
    [run, handle, steps],
  );

  if (!items.length && !doingLabel && !loading) {
    return <View style={styles.emptyAgent}>
      <Text selectable={false} style={styles.emptyAgentText}>No activity yet in this run.</Text>
    </View>;
  }
  return <FadingScroll surface={colors.panel} onward="end" label="Scroll to the end" startAtEnd follow={!!doingLabel} contentContainerStyle={[styles.content, styles.log]}>
    {hasMore ? (
      <Hoverable accessibilityRole="button" accessibilityLabel="Show earlier steps" disabled={loadingEarlier} onPress={loadEarlier}
        style={({hovered, pressed}) => [styles.logToggle, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
        <Text selectable={false} style={styles.logToggleText}>{loadingEarlier ? 'Loading earlier steps…' : 'Show earlier steps'}</Text>
      </Hoverable>
    ) : null}
    {items.map(item => (item.type === 'agent'
      ? <SubAgentRow key={`agent-${item.handle}`} handle={item.handle} runId={run.id} asked={item.asked} onOpen={onOpenAgent}
        {...whoIs(item.handle, run, agents, providers, seen)} />
      : item.type === 'message'
      ? <View key={item.message.id} style={[
        styles.logEntryCard,
        item.message.kind === 'review' && [
          styles.reviewEntryCard,
          {borderLeftColor: item.message.verdict === 'pass' ? colors.pass : colors.fail},
        ],
      ]}>
        <Entry message={item.message} reader={handle} onOpenFile={onOpenFile} />
      </View>
      : <View key={item.key} style={styles.work}>
        <Steps steps={item.steps} onOpenFile={onOpenFile} />
      </View>))}
    {doingLabel ? <Now channelId={channelId} handle={handle} label={doingLabel} paused={paused} /> : null}
  </FadingScroll>;
});

const useStyles = themed(colors => StyleSheet.create({
  docked: {backgroundColor: colors.panel, borderLeftWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, flexShrink: 0, overflow: 'hidden'},
  panelBody: {flex: 1, minWidth: 0},
  sash: {position: 'absolute', left: -4, top: 0, bottom: 0, width: 9, alignItems: 'center', zIndex: 10},
  sashLine: {width: 2, flex: 1, backgroundColor: 'transparent'},
  top: {height: 52, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 14, paddingRight: 10,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, gap: 6, zIndex: 2},
  backTitle: {flexDirection: 'row', alignItems: 'center', gap: 8, flex: 1, minWidth: 0, marginLeft: -6},
  agentTitleCopy: {flex: 1, minWidth: 0, gap: 1},
  agentTitleLine: {flexDirection: 'row', alignItems: 'center', gap: 6, minWidth: 0},
  roleTag: {backgroundColor: colors.tag, borderRadius: 4, paddingHorizontal: 5, height: 17, justifyContent: 'center', flexShrink: 0},
  roleTagText: {fontSize: 11, fontWeight: '500', color: colors.tagText},
  agentHeaderSub: {fontSize: 11.5, color: colors.muted},
  title: {fontSize: 14, fontWeight: '600', color: colors.text, flexShrink: 1},
  topActions: {flexDirection: 'row', alignItems: 'center', gap: 2, flexShrink: 0, zIndex: 3},
  headerButton: {width: 30, height: 30, borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
  rosterContent: {paddingLeft: 10, paddingRight: 16, paddingTop: 12, paddingBottom: 24, gap: 2},
  sectionHeader: {paddingHorizontal: 8, paddingTop: 12, paddingBottom: 4},
  sectionHeaderFirst: {paddingTop: 2},
  sectionTitle: {fontSize: 11, lineHeight: 14, fontWeight: '600', letterSpacing: 0.5, color: colors.muted, textTransform: 'uppercase'},
  // Fixed row height so appearing or clearing an agent's status line ("Working…", "Done") never shifts rows below.
  member: {flexDirection: 'row', alignItems: 'center', gap: 10, height: 48, paddingHorizontal: 8, borderRadius: 8},
  memberBody: {flex: 1, minWidth: 0, justifyContent: 'center', gap: 1},
  memberNameRow: {flexDirection: 'row', alignItems: 'baseline', gap: 5, minWidth: 0},
  memberName: {fontSize: 14, lineHeight: 19, fontWeight: '600', color: colors.text, flexShrink: 1},
  memberSeat: {fontSize: 11.5, lineHeight: 16, fontWeight: '500', color: colors.faint, flexShrink: 0},
  memberActivityRow: {flexDirection: 'row', alignItems: 'center', gap: 5, minWidth: 0},
  memberActivityActive: {fontSize: 12, lineHeight: 16, color: colors.secondary, flexShrink: 1},
  memberActivity: {fontSize: 12, lineHeight: 16, color: colors.muted, flexShrink: 1},
  chevronSlot: {width: 14, height: 14, alignItems: 'center', justifyContent: 'center'},
  statusCorner: {position: 'absolute', right: -2, bottom: -2, alignItems: 'center', justifyContent: 'center'},
  subAgentIcon: {width: 26, height: 26, alignItems: 'center', justifyContent: 'center'},
  emptyAgent: {flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24, gap: 10},
  emptyAgentText: {fontSize: 13.5, color: colors.muted, textAlign: 'center'},
  logFooter: {flexDirection: 'row', alignItems: 'center', gap: 10, paddingTop: 2},
  logToggle: {alignSelf: 'flex-start', paddingHorizontal: 10, paddingVertical: 5, borderRadius: 7, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  logToggleText: {fontSize: 12, fontWeight: '500', color: colors.muted},
  logFooterHint: {fontSize: 12, color: colors.faint},
  threadsContent: {paddingLeft: 12, paddingRight: 19, paddingTop: 12, paddingBottom: 30, gap: 14},
  agentCard: {width: '100%', minWidth: 0, backgroundColor: colors.raised, borderRadius: 12, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, overflow: 'hidden'},
  agentCardHead: {flexDirection: 'row', alignItems: 'center', gap: 9, paddingHorizontal: 11, paddingVertical: 10,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  agentCardIdentity: {flex: 1, minWidth: 0, gap: 2},
  agentCardRole: {fontSize: 13.5, fontWeight: '600', color: colors.text, flexShrink: 1},
  agentCardProvider: {fontSize: 11.5, color: colors.muted},
  agentCardBody: {paddingHorizontal: 12, paddingVertical: 10, gap: 12, minWidth: 0},
  entryDivider: {paddingTop: 12, borderTopWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  entry: {gap: 5, minWidth: 0, flexShrink: 1},
  entryHead: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 6, minHeight: 20},
  entryHeadTitle: {flexDirection: 'row', alignItems: 'center', gap: 5, flex: 1, minWidth: 0},
  entryCopy: {flexDirection: 'row', alignItems: 'center', gap: 4, paddingHorizontal: 6, height: 20, borderRadius: 5, flexShrink: 0},
  entryCopyText: {fontSize: 11, fontWeight: '500', color: colors.muted},
  caption: {fontSize: 12, lineHeight: 16, color: colors.muted, flexShrink: 1},
  reviewHeading: {fontSize: 12.5, lineHeight: 17, fontWeight: '600', color: colors.text, flexShrink: 1},
  verdictPill: {borderRadius: 5, paddingHorizontal: 6, paddingVertical: 1.5, flexShrink: 0},
  verdictPillText: {fontSize: 11, lineHeight: 14, fontWeight: '600'},
  threadReviewBox: {borderLeftWidth: 3, paddingLeft: 10, paddingVertical: 2},
  body: {fontSize: 13.5, lineHeight: 20},
  bodyFailed: {fontSize: 13.5, lineHeight: 20, color: colors.danger},
  content: {paddingLeft: 12, paddingRight: 19, paddingTop: 12, paddingBottom: 30, gap: 12},
  log: {gap: 12},
  logEntryCard: {width: '100%', minWidth: 0, backgroundColor: colors.raised, borderRadius: 11, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline,
    paddingHorizontal: 12, paddingVertical: 10, overflow: 'hidden'},
  reviewEntryCard: {borderLeftWidth: 3, borderColor: colors.inputBorder},
  subAgentRow: {flexDirection: 'row', alignItems: 'center', gap: 9, paddingVertical: 8},
  subAgentName: {fontSize: 13, lineHeight: 17, fontWeight: '600', color: colors.text, flexShrink: 1},
  subAgentAsked: {fontSize: 12, lineHeight: 16, color: colors.muted, flexShrink: 1},
  work: {marginLeft: 6, paddingLeft: 16, paddingVertical: 2, gap: 10, borderLeftWidth: 1, borderColor: colors.hairline, minWidth: 0, maxWidth: '100%'},
  now: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 20},
  nowText: {fontSize: 13, color: colors.muted, flexShrink: 1},
}));
