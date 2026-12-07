import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Animated, Easing, ScrollView, StyleSheet, Text, View, type NativeScrollEvent, type NativeSyntheticEvent} from 'react-native';
import {Avatar, CircleDot, CircleFill} from './Avatar';
import {themed, useTheme} from './theme';
import {Hoverable} from './controls';
import {noFocusRing} from './host';
import {Icon} from './Icon';
import {Markdown} from './Markdown';
import {Arrive, NATIVE_DRIVER, useReducedMotion} from './motion';
import {useViewport} from './Portal';
import type {Activity, Agent, Message, Workstream} from './protocol';
import {chosen, groupRuns, names, question, recommended, timeline, type Choice, type Moment} from './runs';
import {roleLabel} from './team';
import {TITLE_HEIGHT} from './TitleBar';

/** The chat's column: spacious across desktop screens while staying comfortable to read. */
export const CHAT_WIDTH = 960;
/** A message's width, its face included: fills the chat column cleanly. */
const TEXT_WIDTH = 920;
const FACE = 28;
/** From the column's edge to where the words start: the face and the space after it. */
const GUTTER = FACE + 10;
/** Above a message inside a thread, and between one thread and the next. */
const ROW = 16;
const THREAD = 40;

type Step = Extract<Moment, {type: 'step'}>;

/** A dot that breathes while the team works. */
export function Pulse({size = 7, color, paused = false}: {size?: number; color?: string; paused?: boolean}) {
  const {colors} = useTheme();
  const reduced = useReducedMotion();
  const value = useRef(new Animated.Value(0.35)).current;
  const still = reduced || paused;
  useEffect(() => {
    if (still) return;
    value.setValue(0.35);
    const loop = Animated.loop(Animated.sequence([
      Animated.timing(value, {toValue: 1, duration: 700, easing: Easing.inOut(Easing.ease), useNativeDriver: NATIVE_DRIVER}),
      Animated.timing(value, {toValue: 0.35, duration: 700, easing: Easing.inOut(Easing.ease), useNativeDriver: NATIVE_DRIVER}),
    ]));
    loop.start();
    return () => loop.stop();
  }, [value, still]);
  return <Animated.View style={{opacity: still ? 0.9 : value}}>
    <CircleDot size={size} color={color ?? colors.working} />
  </Animated.View>;
}

/**
 * The choices under a question of the lead's. Pressing one sends it as the person's answer. Once the person
 * has answered, by a choice or in their own words, the choices stay as they were asked, with the one taken marked.
 */
function Choices({choices, answer, onChoose}: {choices: Choice[]; answer: string | null; onChoose?: (choice: string) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const open = answer === null && !!onChoose;
  return <View accessibilityRole="radiogroup" style={styles.choices}>
    {choices.map((choice, index) => {
      const label = chosen(choice.label);
      const taken = answer !== null && label === answer.trim();
      const dim = !open && !taken;
      return <Hoverable key={index} accessibilityRole="radio" accessibilityLabel={[choice.label, choice.detail].filter(Boolean).join('. ')}
        accessibilityState={{checked: taken, disabled: !open}} disabled={!open} onPress={() => onChoose?.(label)}
        style={({hovered, pressed}) => [styles.choice, index > 0 && styles.choiceRule, open && hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
        <View style={styles.choiceWords}>
          <Text selectable={false} style={[styles.choiceText, dim && {color: colors.muted}]}>
            {label}{recommended(choice.label) ? <Text style={styles.choiceNote}>{'  Recommended'}</Text> : null}
          </Text>
          {choice.detail ? <Text selectable={false} style={[styles.choiceDetail, dim && {color: colors.faint}]}>{choice.detail}</Text> : null}
        </View>
        {taken ? <Icon name="check" color={colors.text} size={14} stroke={2} /> : null}
      </Hoverable>;
    })}
  </View>;
}

/**
 * One message of the main chat, on the line of its thread: the request, what the lead said it is starting,
 * and its answer hang on one line down the faces, so what belongs together reads as one. `head` draws the face and
 * the name over it: the first of several from the same sender has it, the ones after sit under it. `first` and
 * `last` say where the thread's line begins and ends. `answer` is what the person wrote back next, or null when they
 * have not yet.
 */
const ChatMessage = memo(function ChatMessage({message, head, first, last, userName, answer, onChoose, onOpenAgent, onOpenFile}: {
  message: Message; head: boolean; first: boolean; last: boolean; userName?: string; answer: string | null;
  onChoose?: (choice: string) => void; onOpenAgent: (handle: string, runId?: string) => void; onOpenFile?: (path: string) => void;
}) {
  const styles = useStyles();
  const openAgent = useCallback((handle: string) => onOpenAgent(handle, message.runId), [onOpenAgent, message.runId]);
  const author = message.author;
  const person = userName?.trim() || 'You';
  const sender = author?.name ?? person;
  const asked = author && message.kind === 'message' ? question(message.body) : null;
  const above = first ? 0 : head ? ROW : 8;
  return <View style={[styles.message, {paddingTop: above}, !head && {paddingLeft: GUTTER}]}>
    {head && !first ? <View style={[styles.rail, {top: 0, height: above - 3}]} /> : null}
    {last ? null : <View style={[styles.rail, {top: head ? above + FACE + 5 : 0, bottom: 0}]} />}
    {head ? <View style={styles.face}><Avatar provider={author?.provider ?? null} userName={author ? undefined : userName} size={FACE} /></View> : null}
    <View style={styles.content}>
      {head ? <Text selectable={false} numberOfLines={1} style={styles.header}>
        <Text style={styles.name}>{sender}</Text>
      </Text> : null}
      {asked ? <>
        {asked.before ? <Markdown body={asked.before} userName={userName} onMentionPress={openAgent} onFilePress={onOpenFile} /> : null}
        <Text selectable {...noFocusRing} style={[styles.ask, !!asked.before && styles.askAfter]}>{asked.ask}</Text>
        <Choices choices={asked.choices} answer={answer} onChoose={onChoose} />
      </> : <View style={message.kind === 'error' && styles.error}>
        <Markdown body={message.body} style={message.kind === 'error' && styles.errorText} userName={userName} onMentionPress={openAgent} onFilePress={onOpenFile} />
      </View>}
    </View>
  </View>;
});

/** One quiet line under the message that set the team to work, with its node on the line down from the face. It
 * opens what it is about. */
function Line({text, live, paused, onPress}: {text: string; live?: boolean; paused?: boolean; onPress: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Hoverable accessibilityRole="button" accessibilityLabel={`${text}. Open the details`} onPress={onPress}
    style={({pressed}) => [styles.step, pressed && {opacity: 0.6}]}>
    {({hovered}) => <>
      {live
        ? <View style={styles.nodeLive}>
          <CircleFill size={11} fill={colors.bg}><Pulse paused={paused} /></CircleFill>
        </View>
        : <View style={styles.node}><CircleFill size={8} fill={colors.bg} stroke={colors.faint} strokeWidth={1.5} /></View>}
      <Text selectable={false} numberOfLines={1} style={[styles.stepText, live && styles.liveText, hovered && {color: colors.text}]}>{text}</Text>
      <View style={{opacity: hovered ? 1 : 0}}><Icon name="chevronRight" color={colors.muted} size={13} /></View>
    </>}
  </Hoverable>;
}

/** Who is at work now and on what, as the last line of the newest run. It keeps its place and its height while the
 * agents start, change what they do and finish. */
function LiveLine({activity, agents, paused, onOpenAgent, onOpenThreads}: {
  activity: Record<string, Activity>; agents: Agent[]; paused?: boolean; onOpenAgent: (handle: string) => void; onOpenThreads: () => void;
}) {
  const busy = agents.filter(agent => activity[agent.handle]?.working).map(agent => agent.handle);
  // Before the engine has said who is at work, the lead is reading the message.
  const text = busy.length > 1 ? `${names(busy)} are working`
    : busy.length ? `${roleLabel(busy[0])} · ${activity[busy[0]]?.note || 'Working'}`
      : 'Lead · Thinking';
  return <Line live paused={paused} text={text} onPress={() => (busy.length > 1 ? onOpenThreads() : onOpenAgent(busy[0] ?? 'lead'))} />;
}

/** What the chat draws, top to bottom: a message, or the steps between two of them. */
type Block =
  | {type: 'message'; key: string; message: Message; head: boolean; runId: string; answer: string | null}
  | {type: 'steps'; key: string; steps: Step[]; runId: string; live: boolean};

/** What belongs together: a request, what the team did about it and the answer, and after an answer that asked the
 * person something, what they chose and what came of that. */
type Thread = {key: string; blocks: Block[]};

/**
 * The main chat of the open workstream, newest at the bottom, a thread for each request: what the person asked, a
 * line for each step the team took, and what the lead answered, on one line down the page. It follows new
 * messages while the person is at the bottom, and leaves them where they are when they have scrolled up to read.
 */
export const Chat = memo(function Chat({workstream, messages, activity, userName, paused, loading, onSend, onOpenThreads, onOpenAgent, onOpenFile}: {
  workstream: Workstream | null; messages: Message[]; activity: Record<string, Activity>; userName?: string; paused?: boolean; loading?: boolean;
  onSend: (body: string) => void; onOpenThreads: (runId: string) => void; onOpenAgent: (handle: string, runId?: string) => void;
  onOpenFile?: (path: string) => void;
}) {
  const styles = useStyles();
  const viewport = useViewport();
  const scroll = useRef<ScrollView>(null);
  const atBottom = useRef(true);
  const agents = workstream?.team.agents ?? [];
  const working = !!workstream?.working;

  const threads = useMemo(() => {
    const runs = groupRuns(messages);
    const out: Thread[] = [];
    // The message drawn last, and whether it asked the person something: what they write next answers it.
    let before: Extract<Block, {type: 'message'}> | null = null;
    let asked = false;
    runs.forEach((run, index) => {
      const moments = timeline(run);
      const opens = moments[0]?.type === 'message' && moments[0].message.from === 'user';
      let thread = asked && opens ? out[out.length - 1] : null;
      if (!thread) { thread = {key: run.id, blocks: []}; out.push(thread); }
      const blocks = thread.blocks;
      for (const moment of moments) {
        const last = blocks[blocks.length - 1];
        if (moment.type === 'message') {
          if (before && last === before && moment.message.from === 'user') before.answer = moment.message.body;
          before = {type: 'message', key: moment.message.id, message: moment.message, runId: run.id, answer: null,
            head: !(last?.type === 'message' && last.message.from === moment.message.from)};
          blocks.push(before);
          asked = !!moment.message.author && moment.message.kind === 'message' && !!question(moment.message.body);
        } else if (last?.type === 'steps' && last.runId === run.id) last.steps.push(moment);
        else blocks.push({type: 'steps', key: `steps-${moment.key}`, steps: [moment], runId: run.id, live: false});
      }
      if (working && index === runs.length - 1) {
        const last = blocks[blocks.length - 1];
        if (last?.type === 'steps' && last.runId === run.id) last.live = true;
        else blocks.push({type: 'steps', key: `steps-live-${run.id}-${blocks.length}`, steps: [], runId: run.id, live: true});
      }
    });
    return out;
  }, [messages, working]);

  // What was here when the workstream opened is drawn in place; what comes after arrives.
  const seen = useRef<{id: string | undefined; keys: Set<string> | null}>({id: undefined, keys: null});
  if (seen.current.id !== workstream?.id) seen.current = {id: workstream?.id, keys: null};
  const fresh = (key: string) => !!seen.current.keys && !seen.current.keys.has(key);
  useEffect(() => {
    if (!threads.length && !seen.current.keys) return;
    const keys = seen.current.keys ?? (seen.current.keys = new Set());
    for (const thread of threads) for (const block of thread.blocks) { keys.add(block.key); if (block.type === 'steps') for (const step of block.steps) keys.add(step.key); }
  }, [threads]);

  useEffect(() => { atBottom.current = true; }, [workstream?.id]);
  const onScroll = (event: NativeSyntheticEvent<NativeScrollEvent>) => {
    const {contentOffset, layoutMeasurement, contentSize} = event.nativeEvent;
    atBottom.current = contentOffset.y + layoutMeasurement.height >= contentSize.height - 40;
  };

  if (!threads.length) {
    if (loading) return <View style={styles.scroll} />;
    // Placed from the window's height, not centred in what the composer leaves: it stays put as the composer grows.
    return <View style={[styles.empty, {paddingTop: Math.max(24, Math.round((viewport.height - TITLE_HEIGHT) / 2) - 80)}]}>
      <Text style={styles.emptyText}>Tell the team what to do.</Text>
    </View>;
  }
  const ending = threads[threads.length - 1].blocks;
  const newest = ending[ending.length - 1];
  return <ScrollView ref={scroll} horizontal={false} showsHorizontalScrollIndicator={false} {...noFocusRing} style={styles.scroll} contentContainerStyle={styles.scrollContent} keyboardShouldPersistTaps="handled"
    onScroll={onScroll} scrollEventThrottle={32}
    onContentSizeChange={() => { if (atBottom.current) scroll.current?.scrollToEnd({animated: false}); }}>
    <View style={styles.column}>
      {threads.map((thread, at) => <View key={thread.key} style={at > 0 && styles.thread}>
        {thread.blocks.map((block, index) => (block.type === 'message'
          ? <Arrive key={block.key} fresh={fresh(block.key)}>
            <ChatMessage message={block.message} head={block.head} first={index === 0} last={index === thread.blocks.length - 1}
              userName={userName} answer={block.answer} onChoose={block === newest && !working ? onSend : undefined}
              onOpenAgent={onOpenAgent} onOpenFile={onOpenFile} />
          </Arrive>
          : <View key={block.key} style={styles.steps}>
            {block.steps.map(step => <Arrive key={step.key} fresh={fresh(step.key)}>
              <Line text={step.text}
                onPress={() => (step.handles.length > 1 ? onOpenThreads(block.runId) : onOpenAgent(step.handles[0], block.runId))} />
            </Arrive>)}
            {block.live ? <LiveLine activity={activity} agents={agents} paused={paused}
              onOpenAgent={handle => onOpenAgent(handle, block.runId)} onOpenThreads={() => onOpenThreads(block.runId)} /> : null}
          </View>))}
      </View>)}
    </View>
  </ScrollView>;
});

const useStyles = themed(colors => StyleSheet.create({
  scroll: {flex: 1},
  scrollContent: {flexGrow: 1, justifyContent: 'flex-end', paddingTop: 20, paddingBottom: 26},
  column: {width: '100%', maxWidth: CHAT_WIDTH, paddingHorizontal: 28, alignSelf: 'center'},
  thread: {marginTop: THREAD},
  message: {flexDirection: 'row', width: '100%', maxWidth: TEXT_WIDTH},
  // The thread's line, down the middle of the faces: from one face to the next, and through the steps between.
  rail: {position: 'absolute', left: FACE / 2 - 0.5, width: 1, backgroundColor: colors.hairline},
  face: {width: GUTTER, paddingTop: 1},
  content: {flex: 1, minWidth: 0},
  header: {height: 22, marginBottom: 1, fontSize: 13, lineHeight: 22, color: colors.muted},
  name: {fontSize: 15, fontWeight: '600', color: colors.text},
  error: {backgroundColor: colors.dangerTint, borderRadius: 8, paddingHorizontal: 10, paddingVertical: 6, marginTop: 2},
  errorText: {color: colors.danger},
  ask: {fontSize: 15, lineHeight: 22, fontWeight: '600', color: colors.text},
  askAfter: {marginTop: 12},
  choices: {alignSelf: 'flex-start', minWidth: 280, maxWidth: 560, marginTop: 8, borderRadius: 10, overflow: 'hidden',
    backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  choice: {flexDirection: 'row', alignItems: 'center', gap: 12, minHeight: 38, paddingHorizontal: 12, paddingVertical: 8},
  choiceRule: {borderTopWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  choiceWords: {flex: 1, minWidth: 0},
  choiceText: {fontSize: 14, lineHeight: 20, color: colors.text},
  choiceNote: {fontSize: 12.5, color: colors.muted},
  choiceDetail: {fontSize: 13, lineHeight: 18, color: colors.muted, marginTop: 1},
  // A line down from the face of the message that set the team to work, with a node on it for each step.
  steps: {marginLeft: FACE / 2 - 0.5, paddingTop: 8, paddingLeft: GUTTER - FACE / 2 - 0.5, borderLeftWidth: 1, borderColor: colors.hairline},
  step: {flexDirection: 'row', alignItems: 'center', gap: 4, height: 26, alignSelf: 'flex-start', maxWidth: '100%'},
  node: {position: 'absolute', left: -(GUTTER - FACE / 2) - 4, top: 9, width: 8, height: 8, alignItems: 'center', justifyContent: 'center'},
  nodeLive: {position: 'absolute', left: -(GUTTER - FACE / 2) - 5.5, top: 7.5, width: 11, height: 11, alignItems: 'center', justifyContent: 'center'},
  stepText: {fontSize: 13, lineHeight: 18, color: colors.muted, flexShrink: 1},
  liveText: {color: colors.secondary},
  empty: {flex: 1, alignItems: 'center'},
  emptyText: {fontSize: 15, color: colors.muted},
}));
