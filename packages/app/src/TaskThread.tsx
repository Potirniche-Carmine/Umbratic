import React, {memo, useEffect, useMemo, useState} from 'react';
import {StyleSheet, Text, TextInput, View, type NativeSyntheticEvent, type TextInputKeyPressEventData} from 'react-native';
import {Avatar} from './Avatar';
import {ChangesLine, type ChangesActions} from './ChangesLine';
import {Pulse, TaskStatusMark} from './Chat';
import {Hoverable} from './controls';
import {FadingScroll} from './FadingScroll';
import {desktop, keyProps, noFocusRing, pressedKey, web, windows, type KeyInfo} from './host';
import {Icon} from './Icon';
import {Markdown} from './Markdown';
import type {Activity, Agent, Message, Provider, Step, Task} from './protocol';
import {firstLines, threadBody} from './runs';
import {movedLine, stepsByMessage, taskName, taskOpen, taskRun, replyPlaceholder} from './tasks';
import {authorModelSummary, roleLabel} from './team';
import {speedWords} from './localModels';
import {themed, useTheme} from './theme';
import {Face, PanelHeaderButton} from './ThreadsPanel';
import {Steps, useNote, useSpeed, useSteps, type StepsSource} from './Work';

const MIN_REPLY = 20;
const MAX_REPLY = 120;

/** What an agent did on the way to a message: one quiet line that opens its steps. Expands automatically while live,
 * and collapses again when finished. */
const Log = memo(function Log({steps, live, label, paused, onOpenFile}: {
  steps: Step[]; live?: boolean; label?: string; paused?: boolean; onOpenFile?: (path: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [open, setOpen] = useState(!!live);
  useEffect(() => { setOpen(!!live); }, [live]);
  if (!steps.length && !live) return null;
  const text = label ?? 'Log';
  const expanded = open && steps.length > 0;
  return <View style={styles.logWrap}>
    <Hoverable accessibilityRole="button" accessibilityState={{expanded}} accessibilityLabel={expanded ? `Hide ${text}` : `Show ${text}`}
      disabled={!steps.length} onPress={() => setOpen(now => !now)}
      style={({hovered, pressed}) => [styles.logToggle, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
      {({hovered}) => <>
        {live ? <Pulse size={6} paused={paused} /> : null}
        <Text selectable={false} numberOfLines={1} style={[styles.logText, (hovered || live) && {color: colors.secondary}]}>{text}</Text>
        {steps.length ? <Icon name={expanded ? 'chevronDown' : 'chevronRight'} color={colors.faint} size={11} /> : null}
      </>}
    </Hoverable>
    {expanded ? <View style={styles.work}><Steps steps={steps} onOpenFile={onOpenFile} /></View> : null}
  </View>;
});

/** One message of a task's thread: who wrote it, and what; a review with its verdict; a report with its log. */
const ThreadMessage = memo(function ThreadMessage({message, name, provider, userName, steps, onOpenFile}: {
  message: Message; name: string; provider: Provider['id'] | null; userName?: string; steps?: Step[]; onOpenFile?: (path: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const body = threadBody(message);
  const first = useMemo(() => firstLines(body), [body]);
  const [whole, setWhole] = useState(false);
  const shown = first !== null && !whole ? first : body;
  const review = message.kind === 'review';
  const passed = message.verdict === 'pass';
  const failed = message.kind === 'error';
  return <View style={styles.message}>
    <View style={styles.face}><Avatar provider={provider} userName={message.from === 'user' ? userName : undefined} size={22} /></View>
    <View style={styles.content}>
      <View style={styles.head}>
        <Text selectable={false} numberOfLines={1} style={styles.name}>{name}</Text>
        {review ? <View style={[styles.verdict, {backgroundColor: passed ? colors.passTint : colors.failTint}]}>
          <Icon name={passed ? 'shieldCheck' : 'circleAlert'} size={12} stroke={2} color={passed ? colors.pass : colors.fail} />
          <Text selectable={false} style={[styles.verdictText, {color: passed ? colors.pass : colors.fail}]}>{passed ? 'Passed' : 'Sent back'}</Text>
        </View> : null}
      </View>
      {shown ? <Markdown body={shown} style={failed ? styles.bodyFailed : styles.body} surface={colors.panel} userName={userName} onFilePress={onOpenFile} /> : null}
      {first !== null ? <Hoverable accessibilityRole="button" onPress={() => setWhole(now => !now)}
        style={({hovered, pressed}) => [styles.more, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
        <Text selectable={false} style={styles.logText}>{whole ? 'Show less' : 'Show all'}</Text>
      </Hoverable> : null}
      {steps ? <Log steps={steps} onOpenFile={onOpenFile} /> : null}
    </View>
  </View>;
});

/** Where a task's work moved to another CLI at a usage limit: one quiet line between its messages. */
function MovedLine({message, providers}: {message: Message; providers: Provider[]}) {
  const styles = useStyles();
  return <Text selectable numberOfLines={2} style={styles.moved}>{movedLine(message.body, providers)}</Text>;
}

/** The last line of a working task's thread: who is at it now and what it is doing, which opens its steps so far. */
function NowLine({channelId, handle, steps, paused, onOpenFile}: {
  channelId: string; handle: string; steps: Step[]; paused?: boolean; onOpenFile?: (path: string) => void;
}) {
  const note = useNote(channelId, handle);
  return <Log live steps={steps} label={`${roleLabel(handle)} · ${note || 'Working'}`} paused={paused} onOpenFile={onOpenFile} />;
}

/** Where the person writes in a task's thread, to its worker. Enter sends; Shift+Enter starts a line. What is written
 * stays while the engine is away, and comes back when it does not take it. */
function Reply({task, disconnected, onSend}: {task: Task; disconnected?: string | null; onSend: (body: string) => Promise<boolean>}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [text, setText] = useState('');
  const [height, setHeight] = useState(MIN_REPLY);
  const [focused, setFocused] = useState(false);
  const open = taskOpen(task);
  const body = text.trim();
  const off = !body || !open || !!disconnected;
  const send = () => {
    if (off) return;
    setText('');
    setHeight(MIN_REPLY);
    void onSend(body).then(taken => {
      if (!taken) setText(since => (since.trim() ? `${body}\n${since}` : body));
    });
  };
  const onKey = ({key, shift, mod}: KeyInfo): boolean => {
    if (key !== 'Enter' || shift || mod) return false;
    send();
    return true;
  };
  // As in the message box: the desktop hosts hand the field's keys over, the web reads them as they are pressed.
  const keys = desktop ? keyProps(['Enter'], onKey)
    : {onKeyPress: (event: NativeSyntheticEvent<TextInputKeyPressEventData>) => { if (onKey(pressedKey(event as never))) event.preventDefault(); }};
  return <View style={styles.replyWrap}>
    <View style={[styles.reply, focused && {borderColor: colors.muted}, !open && styles.replyOver]}>
      <TextInput multiline {...noFocusRing} value={text} onChangeText={setText} editable={open}
        placeholder={disconnected || replyPlaceholder(task)} placeholderTextColor={colors.placeholder} accessibilityLabel={replyPlaceholder(task)}
        selectionColor={windows ? undefined : colors.selection}
        onFocus={() => setFocused(true)} onBlur={() => setFocused(false)}
        onContentSizeChange={event => setHeight(Math.max(MIN_REPLY, Math.min(MAX_REPLY, Math.ceil(event.nativeEvent.contentSize.height))))}
        {...keys}
        style={[styles.replyInput, {height: web ? height : undefined, maxHeight: MAX_REPLY}]} />
      {open ? <Hoverable accessibilityRole="button" accessibilityLabel="Send" disabled={off} onPress={send} hitSlop={6}
        style={({hovered, pressed}) => [styles.send, off ? null : {backgroundColor: colors.ink}, hovered && off && {backgroundColor: colors.fill},
          pressed && {opacity: 0.72}]}>
        <Icon name="arrowUp" color={off ? colors.faint : colors.onInk} size={14} stroke={2.2} />
      </Hoverable> : null}
    </View>
  </View>;
}

/**
 * A task's thread in the right panel: what it is and who is on it, then its messages oldest first (the lead's prompt,
 * the reports with their logs, the reviews, the lead's follow-ups and the person's replies), and a box to reply in.
 */
export const TaskThread = memo(function TaskThread({channelId, task, messages, agents, providers, activity, steps: source, userName, paused, changes,
  disconnected, onBack, onClose, onStop, onReply, onOpenFile}: {
  channelId: string; task: Task; messages: Message[]; agents: Agent[]; providers: Provider[]; activity: Record<string, Activity>;
  steps: StepsSource; userName?: string; paused?: boolean; changes?: ChangesActions;
  onBack: () => void; onClose: () => void; onStop: (taskId: string) => void; onReply: (body: string, taskId: string) => Promise<boolean>;
  /** What to say in the reply box while the engine cannot be reached. */
  disconnected?: string | null;
  onOpenFile?: (path: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const runId = taskRun(task.id);
  const needReviewer = useMemo(
    () => !!activity.reviewer?.working || messages.some(message => message.from === 'reviewer'),
    [activity.reviewer?.working, messages],
  );
  const worker = useSteps(source, runId, task.handle);
  const reviewer = useSteps(source, runId, 'reviewer', needReviewer);
  const workerSteps = useMemo(() => stepsByMessage(messages, task.handle, worker.steps), [messages, task.handle, worker.steps]);
  const reviewerSteps = useMemo(() => stepsByMessage(messages, 'reviewer', reviewer.steps), [messages, reviewer.steps]);
  const latestError = useMemo(() => {
    for (let i = messages.length - 1; i >= 0; i--) {
      if (messages[i].kind === 'error') return messages[i].body;
    }
    return undefined;
  }, [messages]);
  const model = authorModelSummary(task.author, task.handle, agents, providers);
  const working = task.status === 'working';
  const reviewing = task.status === 'reviewing';
  const liveRate = useSpeed(channelId, working ? task.handle : '');
  const liveSpeed = working ? (liveRate ?? activity[task.handle]?.speed ?? task.author.speed) : task.author.speed;
  const sub = liveSpeed ? `${model} \u00b7 ${speedWords(liveSpeed)}` : model;
  const person = userName?.trim() || 'You';
  // Who is at it now: its worker, else the reviewer checking its work.
  const now = reviewing
    ? (activity.reviewer?.working ? {handle: 'reviewer', steps: reviewerSteps.rest} : null)
    : !working ? null
      : activity[task.handle]?.working ? {handle: task.handle, steps: workerSteps.rest}
        : activity.reviewer?.working && reviewerSteps.rest.length ? {handle: 'reviewer', steps: reviewerSteps.rest}
          : null;

  const nameOf = (message: Message) => (message.from === 'user' ? person : roleLabel(message.from));
  const providerOf = (message: Message) => message.author?.provider
    ?? (message.from === task.handle ? task.author.provider : agents.find(agent => agent.handle === message.from)?.provider ?? null);

  return <>
    <View style={styles.top}>
      <View style={styles.titleRow}>
        <PanelHeaderButton icon="chevronLeft" label="Back to members" size={17} onPress={onBack} />
        <Face provider={task.author.provider} size={26} />
        <View style={styles.titleCopy}>
          <Text selectable={false} numberOfLines={1} style={styles.who}>{roleLabel(task.handle)}</Text>
          <Text selectable={false} numberOfLines={1} style={styles.sub}>{sub}</Text>
        </View>
      </View>
      <View style={styles.actions}>
        {working || reviewing || task.status === 'paused' || task.status === 'queued' ? <Hoverable accessibilityRole="button" accessibilityLabel={`Stop ${taskName(task)}`} onPress={() => onStop(task.id)}
          style={({hovered, pressed}) => [styles.stop, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
          <View style={styles.stopSquare} />
          <Text selectable={false} style={styles.stopText}>Stop</Text>
        </Hoverable> : null}
        <PanelHeaderButton icon="close" label="Close" onPress={onClose} />
      </View>
    </View>
    <View style={styles.heading}>
      <Text selectable numberOfLines={2} style={styles.title}>{`${taskName(task)} · ${task.title}`}</Text>
      <TaskStatusMark task={task} paused={paused} />
    </View>
    <FadingScroll surface={colors.panel} onward="end" label="Scroll to the end" startAtEnd follow={working || reviewing} contentContainerStyle={styles.scrollBody}>
      {messages.map(message => message.kind === 'moved' ? <MovedLine key={message.id} message={message} providers={providers} /> : <ThreadMessage key={message.id} message={message} name={nameOf(message)} provider={providerOf(message)}
        userName={userName} onOpenFile={onOpenFile}
        steps={message.from === task.handle ? workerSteps.byMessage[message.id] : message.from === 'reviewer' ? reviewerSteps.byMessage[message.id] : undefined} />)}
      {now ? <View style={styles.nowRow}>
        <NowLine channelId={channelId} handle={now.handle} steps={now.steps} paused={paused} onOpenFile={onOpenFile} />
      </View> : null}
      {task.landing && changes ? <View style={styles.nowRow}>
        <ChangesLine task={task} actions={changes} said={latestError} />
      </View> : null}
    </FadingScroll>
    <Reply key={task.id} task={task} disconnected={disconnected} onSend={body => onReply(body, task.id)} />
  </>;
});

const useStyles = themed(colors => StyleSheet.create({
  top: {height: 52, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 14, paddingRight: 10,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, gap: 6, zIndex: 2},
  titleRow: {flexDirection: 'row', alignItems: 'center', gap: 8, flex: 1, minWidth: 0, marginLeft: -6},
  titleCopy: {flex: 1, minWidth: 0, gap: 1},
  who: {fontSize: 13.5, lineHeight: 18, fontWeight: '600', color: colors.text},
  heading: {gap: 3, paddingHorizontal: 16, paddingTop: 11, paddingBottom: 11, borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  title: {fontSize: 14, lineHeight: 20, fontWeight: '600', color: colors.text},
  sub: {fontSize: 11.5, lineHeight: 16, color: colors.muted, flexShrink: 1},
  actions: {flexDirection: 'row', alignItems: 'center', gap: 2, flexShrink: 0},
  stop: {flexDirection: 'row', alignItems: 'center', gap: 6, height: 26, paddingHorizontal: 8, borderRadius: 7,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, marginRight: 2},
  stopSquare: {width: 8, height: 8, borderRadius: 2, backgroundColor: colors.secondary},
  stopText: {fontSize: 12, fontWeight: '500', color: colors.secondary},
  scrollBody: {paddingLeft: 14, paddingRight: 18, paddingTop: 14, paddingBottom: 24, gap: 16},
  message: {flexDirection: 'row', gap: 9, minWidth: 0},
  face: {paddingTop: 1},
  content: {flex: 1, minWidth: 0, gap: 3},
  head: {flexDirection: 'row', alignItems: 'center', gap: 7, minHeight: 20},
  name: {fontSize: 13, fontWeight: '600', color: colors.text, flexShrink: 1},
  verdict: {flexDirection: 'row', alignItems: 'center', gap: 4, borderRadius: 5, paddingHorizontal: 6, paddingVertical: 1.5},
  verdictText: {fontSize: 11, lineHeight: 14, fontWeight: '600'},
  body: {fontSize: 13.5, lineHeight: 20},
  bodyFailed: {fontSize: 13.5, lineHeight: 20, color: colors.danger},
  more: {alignSelf: 'flex-start', paddingHorizontal: 8, paddingVertical: 3, marginLeft: -8, borderRadius: 6},
  logWrap: {marginTop: 2, gap: 6, minWidth: 0},
  logToggle: {flexDirection: 'row', alignItems: 'center', gap: 5, alignSelf: 'flex-start', maxWidth: '100%', height: 22,
    paddingHorizontal: 8, marginLeft: -8, borderRadius: 6},
  logText: {fontSize: 12, fontWeight: '500', color: colors.muted, flexShrink: 1},
  work: {marginLeft: 4, paddingLeft: 16, paddingVertical: 2, gap: 10, borderLeftWidth: 1, borderColor: colors.hairline, minWidth: 0, maxWidth: '100%'},
  nowRow: {paddingLeft: 31},
  moved: {fontSize: 12, lineHeight: 17, color: colors.muted, paddingLeft: 31},
  replyWrap: {paddingHorizontal: 12, paddingTop: 8, paddingBottom: 12},
  reply: {flexDirection: 'row', alignItems: 'flex-end', gap: 6, borderRadius: 10, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder,
    backgroundColor: colors.raised, paddingLeft: 11, paddingRight: 5, paddingVertical: 5},
  replyOver: {backgroundColor: 'transparent'},
  replyInput: {flex: 1, minHeight: MIN_REPLY, fontSize: 13.5, lineHeight: 20, color: colors.text, paddingVertical: 1, paddingTop: 1},
  send: {width: 26, height: 26, borderRadius: 13, alignItems: 'center', justifyContent: 'center'},
}));
