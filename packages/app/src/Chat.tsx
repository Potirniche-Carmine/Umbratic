import React, {memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore} from 'react';
import {Animated, Easing, Pressable, ScrollView, StyleSheet, Text, View, type LayoutChangeEvent, type NativeScrollEvent, type NativeSyntheticEvent} from 'react-native';
import {Avatar, CircleDot, CircleFill} from './Avatar';
import {themed, useTheme} from './theme';
import {Button, Checkbox, Hoverable} from './controls';
import {SingleLineInput} from './Dialog';
import {copyText, cursorStyle, desktop, hoverProps, ios, isScrolling, noFocusRing, noteScrolling, onReturn, onWindowBlur, pressableHover, useHoverCursor} from './host';
import {Icon} from './Icon';
import {ImageLightbox} from './ImageLightbox';
import {Markdown} from './Markdown';
import {Arrive, NATIVE_DRIVER, useReducedMotion} from './motion';
import {useViewport} from './Portal';
import {landingView} from './landing';
import {speedWords} from './localModels';
import type {Activity, Agent, Author, Automation, Landing, LandingAction, Message, MessageImage, Provider, Task} from './protocol';
import {AnsweredQuestions, InlineQuestionCard} from './QuestionCard';
import {answeredOf, dmLive, dmTurn, groupRuns, matchQuestionAnswers, modelStarts, peerOf, questionsOf, stepAfter, stepsBetween, took, type Mark, type Run} from './runs';
import {automationRun, scheduledBy, scheduledLine} from './schedules';
import {placeTasks, repliesLabel, taskStatusLabel, workingWho} from './tasks';
import {since} from './attention';
import {createFollow, followOnContentSize, followOnLayout, followOnScroll, pauseFollow, resetFollow} from './follow';
import {agentModelName, authorModelName, authorModelSummary, roleLabel} from './team';
import {Steps, useNote, useSteps, useStream, type StepsSource} from './Work';
import {TITLE_HEIGHT} from './TitleBar';
import {KeptThumb, MESSAGE_PICTURE, type ImagePreview} from './Thumb';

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
/** Long chats open with the newest threads mounted and reveal earlier ones on demand to keep DOM & RAM lean. */
const INITIAL_THREADS = 10;
/** Enough of the newest threads to fill the window: what a chat's first frame draws. The rest follow on the next. */
const FIRST_PAINT_THREADS = 3;
const OLDER_THREADS_STEP = 12;

type AskedQuestion = ReturnType<typeof questionsOf>;

const QUESTION_CACHE = new Map<string, AskedQuestion>();
const MAX_QUESTION_CACHE = 256;

function cachedQuestion(body: string): AskedQuestion {
  const hit = QUESTION_CACHE.get(body);
  if (hit !== undefined) {
    QUESTION_CACHE.delete(body);
    QUESTION_CACHE.set(body, hit);
    return hit;
  }
  const parsed = questionsOf(body);
  if (QUESTION_CACHE.size >= MAX_QUESTION_CACHE) {
    const oldest = QUESTION_CACHE.keys().next().value;
    if (oldest !== undefined) QUESTION_CACHE.delete(oldest);
  }
  QUESTION_CACHE.set(body, parsed);
  return parsed;
}

const PULSE_VALUE = new Animated.Value(0.35);
const LIVE_PULSE_STYLE = {opacity: PULSE_VALUE};
const STILL_PULSE_STYLE = {opacity: 0.9};
let pulseCount = 0;
let pulseFocused = true;
let pulseLoop: Animated.CompositeAnimation | null = null;
let pulseOffBlur: (() => void) | null = null;
let pulseOffReturn: (() => void) | null = null;

function syncPulseLoop() {
  if (pulseCount > 0 && pulseFocused) {
    if (!pulseLoop) {
      PULSE_VALUE.setValue(0.35);
      pulseLoop = Animated.loop(Animated.sequence([
        Animated.timing(PULSE_VALUE, {toValue: 1, duration: 700, easing: Easing.inOut(Easing.ease), useNativeDriver: NATIVE_DRIVER}),
        Animated.timing(PULSE_VALUE, {toValue: 0.35, duration: 700, easing: Easing.inOut(Easing.ease), useNativeDriver: NATIVE_DRIVER}),
      ]));
      pulseLoop.start();
    }
  } else if (pulseLoop) {
    pulseLoop.stop();
    pulseLoop = null;
    PULSE_VALUE.setValue(0.9);
  }
}

function retainPulse(): () => void {
  if (pulseCount++ === 0) {
    pulseOffBlur = onWindowBlur(() => { pulseFocused = false; syncPulseLoop(); });
    pulseOffReturn = onReturn(() => { pulseFocused = true; syncPulseLoop(); });
  }
  syncPulseLoop();
  return () => {
    pulseCount = Math.max(0, pulseCount - 1);
    if (pulseCount === 0) {
      pulseOffBlur?.();
      pulseOffReturn?.();
      pulseOffBlur = null;
      pulseOffReturn = null;
      pulseFocused = true;
    }
    syncPulseLoop();
  };
}

/** A dot that breathes while the team works, sharing one animation clock across all visible dots. */
export function Pulse({size = 7, color, paused = false}: {size?: number; color?: string; paused?: boolean}) {
  const {colors} = useTheme();
  const reduced = useReducedMotion();
  const still = reduced || paused;
  useEffect(() => (still ? undefined : retainPulse()), [still]);
  const dot = <CircleDot size={size} color={color ?? colors.working} />;
  return still ? <View style={STILL_PULSE_STYLE}>{dot}</View> : <Animated.View style={LIVE_PULSE_STYLE}>{dot}</Animated.View>;
}

/**
 * The last row under a question, an agent's or the one about a run's changes: the person's answer in their own
 * words, sent as their message with Return or a press on the mark.
 */
function OtherChoice({onSend}: {onSend: (body: string) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [text, setText] = useState('');
  const body = text.trim();
  const send = () => {
    if (!body) return;
    setText('');
    onSend(body);
  };
  return <View style={[styles.choice, styles.choiceRule, styles.other]}>
    <Hoverable accessibilityRole="button" accessibilityLabel="Send your own answer" disabled={!body} onPress={send} hitSlop={6} style={() => styles.otherMark}>
      {({hovered}) => <CircleFill size={16} fill="transparent" stroke={body && hovered ? colors.text : colors.faint} strokeWidth={1.5} />}
    </Hoverable>
    <SingleLineInput value={text} onChangeText={setText} onSubmitEditing={send} placeholder="Other" accessibilityLabel="Other"
      style={styles.otherBox} inputStyle={styles.otherField} />
  </View>;
}

/**
 * End-of-task landing choice card rendered directly below the run that produced branch changes. While it asks, what
 * the person writes under Other goes to the lead as their message.
 */
const LandingCard = memo(function LandingCard({landing, onLand, onSend}: {
  landing: Landing; onLand?: (action: LandingAction) => Promise<unknown> | void; onSend?: (body: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [busy, setBusy] = useState(false);
  const mounted = useRef(true);
  useEffect(() => () => { mounted.current = false; }, []);
  useEffect(() => { setBusy(false); }, [landing.status, landing.runId]);
  const view = landingView(landing);
  const trigger = (action: LandingAction) => {
    if (busy || !onLand) return;
    setBusy(true);
    Promise.resolve(onLand(action)).catch(() => undefined).finally(() => {
      if (mounted.current) setBusy(false);
    });
  };
  return <View style={styles.landingWrap}>
    <View style={styles.landingHead}>
      {view.heading ? <Text style={styles.ask}>{view.heading}</Text> : null}
      <Text style={styles.landingSummary}>{view.summary}</Text>
    </View>
    {view.error ? <View style={[styles.error, styles.landingError]}><Text style={styles.errorText}>{view.error}</Text></View> : null}
    <View accessibilityRole="radiogroup" style={styles.choices}>
      {view.options.map((option, index) => {
        const taken = !!option.taken;
        const action = option.action;
        const open = !taken && !!action && !!onLand && !busy;
        const dim = !taken && !open;
        return <Hoverable key={index} accessibilityRole="radio" accessibilityLabel={[option.label, option.detail].filter(Boolean).join('. ')}
          accessibilityState={{checked: taken, disabled: !open}} disabled={!open} onPress={() => action && trigger(action)}
          style={({hovered, pressed}) => [
            styles.choice,
            index > 0 && styles.choiceRule,
            taken && styles.choiceTaken,
            open && hovered && {backgroundColor: colors.fill},
            pressed && {opacity: 0.72},
          ]}>
          {({hovered}) => <>
            <View style={styles.choiceMark}>
              <CircleFill size={16} fill={taken ? colors.ink : 'transparent'}
                stroke={taken ? colors.ink : open && hovered ? colors.text : dim ? colors.hairline : colors.faint} strokeWidth={1.5}>
                {taken ? <Icon name="check" color={colors.onInk} size={10} stroke={2.6} /> : null}
              </CircleFill>
            </View>
            <View style={styles.choiceWords}>
              <View style={styles.choiceHead}>
                <Text selectable={false} style={[styles.choiceText, taken && styles.choiceTextTaken, dim && {color: colors.muted}]}>
                  {option.label}
                </Text>
                {option.recommended ? <View style={[styles.choiceBadge, dim && styles.choiceBadgeDim]}>
                  <Text selectable={false} style={[styles.choiceBadgeText, dim && {color: colors.muted}]}>Recommended</Text>
                </View> : null}
              </View>
              {option.detail ? <Text selectable={false} style={[styles.choiceDetail, dim && {color: colors.faint}]}>{option.detail}</Text> : null}
            </View>
          </>}
        </Hoverable>;
      })}
      {view.other && onSend && !busy ? <OtherChoice onSend={onSend} /> : null}
    </View>
  </View>;
});

/** Hover-revealed button that copies an entire chat message (all paragraphs and code blocks) in one click. */
function MessageCopyButton({body, onKeepVisible, floating}: {
  body: string; onKeepVisible: (keep: boolean) => void; floating?: boolean;
}) {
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
  const btn = <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel="Copy message" onPress={onCopy} hitSlop={6}
    {...pressableHover(setHovered)}
    style={({pressed}) => [styles.copyBtn, cursorStyle('pointer'), hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
    <Icon name={copied ? 'check' : 'copy'} color={copied ? colors.text : colors.muted} size={12} />
    <Text selectable={false} style={[styles.copyBtnText, copied && {color: colors.text}]}>{copied ? 'Copied' : 'Copy'}</Text>
  </Pressable>;
  return floating ? <View style={styles.floatingCopy}>{btn}</View> : btn;
}

/**
 * One message of the main chat, on the line of its thread: the request, what the lead said it is starting,
 * and its answer hang on one line down the faces, so what belongs together reads as one. `head` draws the face and
 * the name over it: the first of several from the same sender has it, the ones after sit under it. `first` and
 * `last` say where the thread's line begins and ends. `answer` is what the person wrote back next, or null when they
 * have not yet.
 */
// Single shared 30s clock for relative timestamps across all mounted TaskRows, Board, LimitRings, ProviderPage, and RemoteSettings.
let sharedNow = Date.now();
let sharedNowTimer: ReturnType<typeof setInterval> | null = null;
let sharedNowFocused = true;
let sharedNowOffBlur: (() => void) | null = null;
let sharedNowOffReturn: (() => void) | null = null;
const sharedNowListeners = new Set<() => void>();

function tickSharedNow() {
  sharedNow = Date.now();
  for (const fn of sharedNowListeners) fn();
}

function syncSharedNowTimer() {
  if (sharedNowListeners.size > 0 && sharedNowFocused) {
    if (sharedNowTimer === null) {
      sharedNowTimer = setInterval(tickSharedNow, 30000);
    }
  } else if (sharedNowTimer !== null) {
    clearInterval(sharedNowTimer);
    sharedNowTimer = null;
  }
}

function subscribeHalfMinute(listener: () => void): () => void {
  const first = sharedNowListeners.size === 0;
  sharedNowListeners.add(listener);
  if (first) {
    sharedNow = Date.now();
    sharedNowOffBlur = onWindowBlur(() => { sharedNowFocused = false; syncSharedNowTimer(); });
    sharedNowOffReturn = onReturn(() => {
      sharedNowFocused = true;
      tickSharedNow();
      syncSharedNowTimer();
    });
  }
  syncSharedNowTimer();
  return () => {
    sharedNowListeners.delete(listener);
    if (sharedNowListeners.size === 0) {
      sharedNowOffBlur?.();
      sharedNowOffReturn?.();
      sharedNowOffBlur = null;
      sharedNowOffReturn = null;
      sharedNowFocused = true;
    }
    syncSharedNowTimer();
  };
}

function getSharedNow(): number { return sharedNow; }

const noopSubscribe = () => () => {};

/** Now, to the half minute: the times on the task rows. Pass `enabled = false` to skip 30s wakeups while idle. */
export function useNow(enabled = true): number {
  return useSyncExternalStore(enabled ? subscribeHalfMinute : noopSubscribe, getSharedNow, getSharedNow);
}

/** Where a task stands: a pulse while it works or waits on the lead, the yellow dot while git refused its changes, else a word or two. */
export const TaskStatusMark = memo(function TaskStatusMark({task, now, paused}: {task: Pick<Task, 'status' | 'resumesAt' | 'landing'>; now?: number; paused?: boolean}) {
  const {colors} = useTheme(); const styles = useStyles();
  const status = task.status;
  const blocked = task.landing?.status === 'blocked';
  const waitingOnLead = status === 'waiting' && !blocked;
  return <View style={styles.taskStatus}>
    {status === 'working' || status === 'reviewing' || waitingOnLead ? <Pulse size={6} paused={paused} />
      : blocked ? <CircleDot size={7} color={colors.waiting} /> : null}
    <Text selectable={false} numberOfLines={1}
      style={[styles.taskStatusText, blocked && {color: colors.text}, status === 'failed' && {color: colors.danger}]}>
      {taskStatusLabel(task, now)}
    </Text>
  </View>;
});

/** One task under the lead message that started it, Slack-style: who is on it, what it is, its replies, where it stands. */
const TaskRow = memo(function TaskRow({task, name, now, paused, onOpen}: {
  task: Task; name: string; now: number; paused?: boolean; onOpen: (taskId: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const handleOpen = useCallback(() => onOpen(task.id), [onOpen, task.id]);
  return <Hoverable accessibilityRole="button" accessibilityLabel={`Task ${task.id}: ${task.title}. ${taskStatusLabel(task, now)}. Open the thread`}
    onPress={handleOpen}
    style={({hovered, pressed}) => [styles.taskRow, hovered && styles.taskRowHovered, pressed && {opacity: 0.72}]}>
    <Avatar provider={task.author.provider} size={16} />
    <Text selectable={false} numberOfLines={1} style={styles.taskWho}>{name}</Text>
    <Text selectable={false} numberOfLines={1} style={styles.taskTitle}>{task.title}</Text>
    {task.replies > 0 ? <Text selectable={false} numberOfLines={1} style={[styles.taskReplies, {color: colors.link}]}>{repliesLabel(task.replies)}</Text> : null}
    <TaskStatusMark task={task} now={now} paused={paused} />
    <Text selectable={false} numberOfLines={1} style={styles.taskTime}>{since(task.updatedAt, now)}</Text>
  </Hoverable>;
});

/** The rows of the tasks a lead message started. */
const TaskRows = memo(function TaskRows({tasks, paused, onOpen}: {
  tasks: Task[]; paused?: boolean; onOpen: (taskId: string) => void;
}) {
  const styles = useStyles();
  const now = useNow();
  return <View style={styles.taskRows}>
    {tasks.map(task => <TaskRow key={task.id} task={task} name={roleLabel(task.handle)} now={now} paused={paused} onOpen={onOpen} />)}
  </View>;
});

/** What became of a message the person wrote while the lead worked, in the run under way. */
type Receipt = 'Queued' | 'Sent' | 'Read';

/** `mark` sits under the message, at its right edge. */
const ChatMessage = memo(function ChatMessage({message, head, first, last, userName, sender, asked, answer, mark, onSendNow, tasks, paused, onChoose, onOpenAgent, onOpenTask, onOpenFile, onPreviewImage}: {
  message: Message; head: boolean; first: boolean; last: boolean; userName?: string; sender: string; asked: AskedQuestion; answer: string | null;
  mark?: Receipt; onSendNow?: () => void; tasks?: Task[]; paused?: boolean;
  onChoose?: (choice: string) => void; onOpenAgent: (handle: string, runId?: string) => void; onOpenTask?: (taskId: string) => void; onOpenFile?: (path: string) => void;
  onPreviewImage?: (preview: ImagePreview) => void;
}) {
  const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const [keepCopy, setKeepCopy] = useState(false);
  const hover = useMemo(() => hoverProps(next => { if (!next || !isScrolling()) setHovered(next); }), []);
  const openAgent = useCallback((handle: string) => onOpenAgent(handle, message.runId), [onOpenAgent, message.runId]);
  const {colors} = useTheme();
  const author = message.author;
  // An automation's run shows its prompt, under a clock and its title.
  const run = useMemo(() => automationRun(message), [message]);
  const body = run ? run.prompt : message.body;
  const {attached, shown} = useMemo(() => ({attached: message.images?.filter(image => !image.source) ?? [], shown: message.images?.filter(image => image.source)}), [message.images]);
  const above = first ? 0 : head ? ROW : 8;
  const showCopy = !!body && (hovered || keepCopy || (ios && head));
  return <View {...hover} style={[styles.message, {paddingTop: above}, !head && {paddingLeft: GUTTER}]}>
    {head && !first ? <View style={[styles.rail, {top: 0, height: above - 3}]} /> : null}
    {last ? null : <View style={[styles.rail, {top: head ? above + FACE + 5 : 0, bottom: 0}]} />}
    {head ? <View style={styles.face}>
      {run ? <CircleFill size={FACE} fill={colors.fill}><Icon name="clock" color={colors.secondary} size={15} /></CircleFill>
        : <Avatar provider={author?.provider ?? null} userName={author ? undefined : userName} size={FACE} />}
    </View> : null}
    <View style={styles.content}>
      {head ? <View style={styles.headerRow}>
        <Text selectable={false} numberOfLines={1} style={styles.header}>
          <Text style={styles.name}>{sender}</Text>
        </Text>
        {showCopy ? <MessageCopyButton body={body} onKeepVisible={setKeepCopy} /> : null}
      </View> : (showCopy ? <MessageCopyButton body={body} onKeepVisible={setKeepCopy} floating /> : null)}
      {attached.length ? (
        <View style={[styles.thumbs, !!message.body && styles.thumbsBefore]}>
          {attached.map((image, index) => <KeptThumb key={`${image.path}-${index}`} image={image} bounds={MESSAGE_PICTURE} label="View attached image" onPreview={onPreviewImage} />)}
        </View>
      ) : null}
      {asked ? <>
        {asked.before || shown?.length ? <Markdown body={asked.before} pictures={shown} onPreviewImage={onPreviewImage} userName={userName} onMentionPress={openAgent} onFilePress={onOpenFile} /> : null}
        <InlineQuestionCard questions={asked.questions} answer={answer} onChoose={onChoose} />
      </> : (message.kind === 'error'
        ? <View style={styles.error}><Markdown body={message.body} style={styles.errorText} surface={colors.dangerTint} userName={userName} onMentionPress={openAgent} onFilePress={onOpenFile} /></View>
        : <>
          {body ? <Markdown body={body} pictures={shown} onPreviewImage={onPreviewImage} userName={userName} onMentionPress={openAgent} onFilePress={onOpenFile} /> : null}
        </>)}
      {tasks?.length && onOpenTask ? <TaskRows tasks={tasks} paused={paused} onOpen={onOpenTask} /> : null}
      {author?.speed ? <Text selectable={false} style={styles.speed}>{speedWords(author.speed)}</Text> : null}
      {mark === 'Sent' && onSendNow ? <Hoverable accessibilityRole="button" accessibilityLabel="Send now" onPress={onSendNow}
        style={({hovered, pressed}) => [styles.sendNow, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
        {({hovered}) => <Text selectable={false} style={[styles.mark, styles.sendNowText, hovered && {color: colors.text}]}>Send now</Text>}
      </Hoverable>
        : mark ? <Text selectable={false} accessibilityLiveRegion="polite" style={styles.mark}>{mark}</Text> : null}
    </View>
  </View>;
});

/** One quiet line under the message that set the team to work, with its node on the line down from the face. It
 * opens what it is about; its chevron, shown on hover, always keeps its room so the words never reflow. */
const Line = memo(function Line({text, live, paused, onPress}: {text: string; live?: boolean; paused?: boolean; onPress?: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const node = live
    ? <View style={styles.nodeLive}>
      <CircleFill size={11} fill={colors.bg}><Pulse paused={paused} /></CircleFill>
    </View>
    : <View style={styles.node}><CircleFill size={8} fill={colors.bg} stroke={colors.faint} strokeWidth={1.5} /></View>;
  // A line that opens nothing is a plain view, with no pointer to follow while the chat scrolls under it.
  if (!onPress) {
    return <View accessibilityRole="text" accessibilityLabel={text} style={styles.step}>
      {node}
      <Text selectable={false} numberOfLines={1} style={[styles.stepText, live && styles.liveText]}>{text}</Text>
    </View>;
  }
  return <Hoverable accessibilityRole="button" accessibilityLabel={`${text}. Open the details`} onPress={onPress}
    style={({pressed}) => [styles.step, pressed && {opacity: 0.6}]}>
    {({hovered}) => <>
      {node}
      <Text selectable={false} numberOfLines={1} style={[styles.stepText, live && styles.liveText, hovered && {color: colors.text}]}>{text}</Text>
      <View style={!hovered && styles.unseen}><Icon name="chevronRight" color={colors.muted} size={13} /></View>
    </>}
  </Hoverable>;
});

/** What a usage limit holds in a chat: the line that says so, whether it goes on by itself at the reset, and, once the
 * limit has reset without it, what has it go on. */
export type ChatLimit = {line: string; auto: boolean; over: boolean; onAuto?: (on: boolean) => void; onContinue?: () => void};

/** The foot of a chat a usage limit paused. */
const LimitFoot = memo(function LimitFoot({limit}: {limit: ChatLimit}) {
  const styles = useStyles();
  return <>
    <Line text={limit.line} />
    {limit.over ? limit.onContinue ? <Button label="Continue" onPress={limit.onContinue} style={styles.limitContinue} /> : null
      : limit.onAuto ? <Checkbox label="Continue when the limit resets" value={limit.auto} onChange={limit.onAuto} style={styles.limitAuto} /> : null}
  </>;
});

/** One quiet line naming the model that starts there in a DM. */
const ModelLine = memo(function ModelLine({name, last}: {name: string; last?: boolean}) {
  const styles = useStyles();
  return <View accessibilityRole="text" accessibilityLabel={`${name} starts here`} style={[styles.model, last && styles.modelLast]}>
    <View style={styles.modelRule} />
    <Text selectable={false} numberOfLines={1} style={styles.modelText}>{name}</Text>
    <View style={styles.modelRule} />
  </View>;
});

/** The last line of a DM's work while its agent is at it: what it is doing, plus any live streaming response text. */
const DmLive = memo(function DmLive({channelId, name, paused, onOpenFile}: {
  channelId: string | null; name: string; paused?: boolean; onOpenFile?: (path: string) => void;
}) {
  const styles = useStyles();
  const note = useNote(channelId, 'lead');
  const streamed = useStream(channelId, 'lead');
  return <>
    <Line live paused={paused} text={note ? `${name} · ${note}` : `${name} is working…`} />
    {streamed ? <View style={styles.liveStream}><Markdown body={streamed} streaming onFilePress={onOpenFile} /></View> : null}
  </>;
});

/** At the foot of a channel while its team works: the lead and what it is doing, which it opens, with what it writes as
 * it writes it, or that its team is at work. Who of the team is shows on the tasks, where they were handed out, and in the side panel. */
const ChannelLive = memo(function ChannelLive({channelId, runId, activity, paused, onOpenAgent, onOpenFile}: {
  channelId: string | null; runId: string; activity: Record<string, Activity>; paused?: boolean;
  onOpenAgent: (handle: string, runId?: string) => void; onOpenFile?: (path: string) => void;
}) {
  const styles = useStyles();
  const who = useMemo(() => {
    const busy = Object.values(activity).filter(item => item.working).map(item => item.handle)
      .sort((a, b) => a.localeCompare(b, undefined, {numeric: true}));
    return workingWho(busy);
  }, [activity]);
  const note = useNote(channelId, who.handle ?? '');
  const streamed = useStream(channelId, who.handle ?? '');
  const handle = who.handle;
  const onPress = useCallback(() => { if (handle) onOpenAgent(handle, runId); }, [handle, runId, onOpenAgent]);
  return <>
    <Line live paused={paused} text={`${who.text} · ${note || 'Working'}`} onPress={handle ? onPress : undefined} />
    {streamed ? <View style={styles.liveStream}><Markdown body={streamed} streaming onFilePress={onOpenFile} /></View> : null}
  </>;
});

/** The line over finished work, which shows its steps under it or folds them away. */
const FoldLine = memo(function FoldLine({text, open, onPress}: {text: string; open: boolean; onPress: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Hoverable accessibilityRole="button" accessibilityLabel={`${text}. ${open ? 'Hide' : 'Show'} the steps`} accessibilityState={{expanded: open}}
    onPress={onPress} style={({pressed}) => [styles.step, pressed && {opacity: 0.6}]}>
    {({hovered}) => <>
      <View style={styles.node}><CircleFill size={8} fill={colors.bg} stroke={colors.faint} strokeWidth={1.5} /></View>
      <Text selectable={false} numberOfLines={1} style={[styles.stepText, hovered && {color: colors.text}]}>{text}</Text>
      <Icon name={open ? 'chevronDown' : 'chevronRight'} color={hovered ? colors.text : colors.secondary} size={14} />
    </>}
  </Hoverable>;
});

/** A message another chat's agent sent: one quiet line naming that chat, which opens it, with what it said folded
 * under it. */
const PeerLine = memo(function PeerLine({message, userName, onOpenChat, onOpenFile}: {
  message: Message; userName?: string; onOpenChat?: (channelId: string) => void; onOpenFile?: (path: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const peer = useMemo(() => peerOf(message), [message]);
  const [open, setOpen] = useState(false);
  const toggle = useCallback(() => setOpen(was => !was), []);
  const chatId = peer?.chatId ?? null;
  const openChat = useCallback(() => { if (chatId && onOpenChat) onOpenChat(chatId); }, [chatId, onOpenChat]);
  if (!peer) return null;
  return <>
    <Hoverable accessibilityRole="button" accessibilityLabel={`Message from ${peer.name}. ${open ? 'Hide' : 'Show'} it`} accessibilityState={{expanded: open}}
      onPress={toggle} style={({pressed}) => [styles.step, pressed && {opacity: 0.6}]}>
      {({hovered}) => <>
        <View style={styles.peerNode}><CircleFill size={16} fill={colors.bg}><Icon name="chatDots" color={colors.muted} size={12} /></CircleFill></View>
        <Text selectable={false} numberOfLines={1} style={[styles.stepText, hovered && {color: colors.text}]}>
          {'Message from '}
          {chatId && onOpenChat
            ? <Text accessibilityRole="link" accessibilityLabel={`Open ${peer.name}`} onPress={openChat} style={styles.peerName}>{peer.name}</Text>
            : peer.name}
        </Text>
        <Icon name={open ? 'chevronDown' : 'chevronRight'} color={hovered ? colors.text : colors.secondary} size={14} />
      </>}
    </Hoverable>
    {open ? <View style={styles.peerBody}><Markdown body={peer.body} userName={userName} onFilePress={onOpenFile} /></View> : null}
  </>;
});

/** A subagent of a DM's agent, as the chat names it: who it is, and who wrote as it. */
type Subagent = {handle: string; author: Author | null};
const NO_SUBAGENTS: Subagent[] = [];
const NOBODY: Record<string, Activity> = {};

/** One subagent the agent started, under the work it started it in: its face, which one it is and on what model, and
 * a pulse while it works. It opens what the subagent does in the side panel. */
const SubagentChip = memo(function SubagentChip({handle, runId, author, providers, working, paused, onOpen}: {
  handle: string; runId: string; author: Author | null; providers: Provider[]; working: boolean; paused?: boolean;
  onOpen: (handle: string, runId?: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const model = author ? authorModelSummary(author, handle, [], providers) : null;
  const label = roleLabel(handle);
  const open = useCallback(() => onOpen(handle, runId), [onOpen, handle, runId]);
  return <Hoverable accessibilityRole="button" accessibilityLabel={`${label}${model ? `, ${model}` : ''}${working ? ', working' : ''}. Open what it did`}
    onPress={open} style={({hovered, pressed}) => [styles.chip, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
    {({hovered}) => <>
      <Avatar provider={author?.provider ?? null} size={16} />
      <Text selectable={false} numberOfLines={1} style={[styles.chipName, (working || hovered) && {color: colors.text}]}>{label}</Text>
      {model ? <Text selectable={false} numberOfLines={1} style={styles.chipModel}>{model}</Text> : null}
      {working ? <Pulse size={6} paused={paused} /> : null}
    </>}
  </Hoverable>;
});

/** The steps of one part of the lead's work, or of a DM's agent's, read when it is shown and live while it is on screen. The page of the run's
 * steps the log keeps can start inside the part: then what came before is read until the part is whole. */
const LeadSteps = memo(function LeadSteps({source, runId, from, to, onOpenFile}: {
  source: StepsSource; runId: string; from: Mark | null; to: Mark | null; onOpenFile?: (path: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const {steps, loading, hasMore, loadingEarlier, loadEarlier} = useSteps(source, runId, 'lead');
  const part = useMemo(() => stepsBetween(steps, from, to), [steps, from, to]);
  const cut = hasMore && !(from && steps.length > 0 && !stepAfter(steps[0], from));
  // With none of the part read yet, read further back by itself, once for each page.
  const asked = useRef<number | null>(null);
  const oldest = steps[0]?.id ?? null;
  useEffect(() => {
    if (!cut || part.length || loading || loadingEarlier || oldest === null || asked.current === oldest) return;
    asked.current = oldest;
    loadEarlier();
  }, [cut, part.length, loading, loadingEarlier, oldest, loadEarlier]);
  if (!part.length) return null;
  return <View style={styles.leadSteps}>
    {cut ? <Hoverable accessibilityRole="button" accessibilityLabel="Show earlier steps" disabled={loadingEarlier} onPress={loadEarlier}
      style={({hovered, pressed}) => [styles.earlierSteps, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
      <Text selectable={false} style={styles.earlierStepsText}>{loadingEarlier ? 'Loading earlier steps…' : 'Show earlier steps'}</Text>
    </Hoverable> : null}
    <Steps steps={part} inline onOpenFile={onOpenFile} />
  </View>;
});

/**
 * What a DM's agent or a channel's lead did between two messages, in the chat as its CLI tells it: what it wrote on the
 * way, a line for each tool it used, and while it works, what it is doing now. Finished work folds to how long it took,
 * and unfolds in place; it starts unfolded while `unfolded`. The subagents a DM's agent started are under it.
 */
const LeadWork = memo(function LeadWork({channelId, runId, from, to, ms, live, unfolded, agents, activity, source, name, direct, providers, paused, onOpenAgent, onOpenFile, onUnfold}: {
  channelId: string | null; runId: string; from: Mark | null; to: Mark | null; ms: number; live: boolean; unfolded: boolean;
  agents: Subagent[]; activity: Record<string, Activity>; source?: StepsSource; name: string; direct?: boolean; providers: Provider[]; paused?: boolean;
  onOpenAgent: (handle: string, runId?: string) => void; onOpenFile?: (path: string) => void; onUnfold: () => void;
}) {
  const styles = useStyles();
  const [picked, setPicked] = useState<boolean | null>(null);
  const open = live || (picked ?? unfolded);
  const toggle = useCallback(() => {
    if (!open) onUnfold();
    setPicked(!open);
  }, [open, onUnfold]);
  // How many tools it used, when the steps already read hold all of this part.
  const used = useMemo(() => {
    if (open || !source?.cached) return null;
    const hit = source.cached(runId, 'lead');
    if (!hit || (hit.hasMore && !(from && hit.steps.length > 0 && !stepAfter(hit.steps[0], from)))) return null;
    return stepsBetween(hit.steps, from, to).filter(step => step.kind === 'tool' && !step.within).length;
  }, [open, source, runId, from, to]);
  const words = [`Worked for ${took(ms)}`];
  if (used) words.push(used === 1 ? '1 step' : `${used} steps`);
  if (agents.length) words.push(agents.length === 1 ? '1 subagent' : `${agents.length} subagents`);
  return <View style={styles.steps}>
    {live ? null : source ? <FoldLine text={words.join(' · ')} open={open} onPress={toggle} /> : <Line text={words.join(' · ')} />}
    {open && source ? <LeadSteps source={source} runId={runId} from={from} to={to} onOpenFile={onOpenFile} /> : null}
    {(open || !source) && agents.length ? <View style={styles.chips}>
      {agents.map(agent => <SubagentChip key={agent.handle} handle={agent.handle} runId={runId} author={agent.author ?? activity[agent.handle]?.author ?? null}
        providers={providers} working={!!activity[agent.handle]?.working} paused={paused} onOpen={onOpenAgent} />)}
    </View> : null}
    {!live ? null : direct ? <DmLive channelId={channelId} name={name} paused={paused} onOpenFile={onOpenFile} />
      : <ChannelLive channelId={channelId} runId={runId} activity={activity} paused={paused} onOpenAgent={onOpenAgent} onOpenFile={onOpenFile} />}
  </View>;
});

/** Isolated empty-chat placeholder so window resizes only re-render when the chat is actually empty. */
const EmptyChat = memo(function EmptyChat({direct}: {direct?: boolean}) {
  const styles = useStyles();
  const viewport = useViewport();
  // Placed from the window's height, not centred in what the composer leaves: it stays put as the composer grows.
  return <View style={[styles.empty, {paddingTop: Math.max(24, Math.round((viewport.height - TITLE_HEIGHT) / 2) - 80)}]}>
    <Text style={styles.emptyText}>{direct ? 'What would you like to work on?' : 'Tell the team what to do.'}</Text>
  </View>;
});

/**
 * What the chat draws, top to bottom: a message, or the work between two of them: the DM's agent's or the lead's,
 * between the messages `from` and `to`, with `ms` how long it took and the subagents a DM's agent started. It is
 * `answered` once the agent wrote to the person after it.
 */
type Block =
  | {type: 'message'; key: string; message: Message; head: boolean; runId: string; asked: AskedQuestion; answer: string | null}
  | {type: 'steps'; key: string; runId: string; live: boolean; ms: number; from: Mark | null; to: Mark | null; agents: Subagent[]; answered: boolean}
  | {type: 'skill'; key: string; runId: string; name: string}
  | {type: 'peer'; key: string; runId: string; message: Message}
  | {type: 'answered'; key: string; runId: string; answered: {question: string; answer: string}[]}
  | {type: 'scheduled'; key: string; runId: string; id: string; title: string}
  | {type: 'notice'; key: string; runId: string; text: string};

/** What belongs together: a request and the answer, and after an answer that asked the person something, what they
 * chose and what came of that. */
type Thread = {key: string; blocks: Block[]; model?: string};

const NO_TASKS: Task[] = [];
const VIRTUALIZE_THREADS_AT = 14;
const VIRTUAL_OVERSCAN_PX = 900;
const INITIAL_WINDOW_TAIL = 12;

/** Memoized row for a scheduled automation created by the lead so `memo(Line)` holds across chat updates. */
const ScheduledLine = memo(function ScheduledLine({title, automation, onOpen}: {
  title: string; automation?: Automation; onOpen?: (automation: Automation) => void;
}) {
  const styles = useStyles();
  const handlePress = useCallback(() => {
    if (automation && onOpen) onOpen(automation);
  }, [automation, onOpen]);
  return <View style={styles.steps}>
    <Line text={scheduledLine(title, automation)} onPress={automation && onOpen ? handlePress : undefined} />
  </View>;
});

/** Rough pixel estimate for an unmeasured thread so virtual spacers start close to actual content height. */
function estimateThreadHeight(thread: Thread, hasTopGap: boolean): number {
  let est = hasTopGap ? THREAD : 0;
  if (thread.model) est += 42;
  for (let i = 0; i < thread.blocks.length; i++) {
    const block = thread.blocks[i];
    if (block.type === 'message') {
      est += 48 + Math.min(640, Math.ceil(block.message.body.length / 4.2));
      if (block.asked) est += 120;
    } else if (block.type === 'steps') {
      est += 40;
    } else {
      est += 34;
    }
  }
  return est;
}

function threadIndexAt(offsets: Float64Array, y: number): number {
  let lo = 0, hi = Math.max(0, offsets.length - 2);
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (offsets[mid] <= y) lo = mid; else hi = mid - 1;
  }
  return lo;
}

const ThreadSlot = memo(function ThreadSlot({id, gap, onMeasure, children}: {
  id: string; gap: boolean; onMeasure?: (id: string, height: number) => void; children: React.ReactNode;
}) {
  const onLayout = useCallback((event: LayoutChangeEvent) => {
    onMeasure?.(id, event.nativeEvent.layout.height);
  }, [id, onMeasure]);
  return <View style={gap ? {paddingTop: THREAD} : undefined} onLayout={onMeasure ? onLayout : undefined}>
    {children}
  </View>;
});

/**
 * The main chat of the open channel, newest at the bottom, a thread for each request: what the person asked and what
 * the lead answered, on one line down the page, with a row under a lead message for each task it started. It follows
 * new messages while the person is at the bottom, and leaves them where they are when they have scrolled up to read.
 */
export const Chat = memo(function Chat({channelId, working, limit, agents, messages, runs: precomputedRuns, tasks = NO_TASKS, landing, providers, activity, userName, direct, paused, loading, hasMoreEarlier, loadingEarlier, onLoadEarlier, steps, onSend, onLand, onOpenAgent, onOpenTask, onOpenFile, onOpenChat, automations, onOpenAutomation, onOpenSkill, queued, sent, read, onSendNow, open = true}: {
  channelId: string | null; working: boolean; agents: Agent[]; messages: Message[]; runs?: Run[]; tasks?: Task[];
  /** The foot line of a channel whose lead is paused at usage limits ("Paused until 3:40 PM · Codex limit"). */
  /** What a usage limit holds in this chat. */
  limit?: ChatLimit | null;
  /** A DM's landing card. */
  landing?: Landing | null;
  providers: Provider[]; activity: Record<string, Activity>; userName?: string; direct?: boolean; paused?: boolean; loading?: boolean;
  /** True when SQLite still holds older messages before the loaded window. */
  hasMoreEarlier?: boolean;
  /** True while fetching an earlier page of messages from SQLite. */
  loadingEarlier?: boolean;
  onLoadEarlier?: () => void;
  /** Where the steps of the DM's agent or the channel's lead come from, for its work in the chat. */
  steps?: StepsSource;
  onSend: (body: string) => void; onLand?: (action: LandingAction) => Promise<unknown> | void; onOpenThreads: (runId: string) => void; onOpenAgent: (handle: string, runId?: string) => void;
  onOpenTask?: (taskId: string) => void; onOpenFile?: (path: string) => void;
  /** Opens another chat: the one a message from another chat's agent came from. */
  onOpenChat?: (channelId: string) => void;
  /** The automations there are, for the line saying the lead made one, which opens it. */
  automations?: Automation[];
  onOpenAutomation?: (automation: Automation) => void;
  /** Opens a saved skill's instructions when clicking its `Saved skill …` line. */
  onOpenSkill?: (name: string) => void;
  /** The person's messages written while the lead works, by id: those that wait for its next turn, those written to
   * it that it has not read yet, and those it has read. */
  queued?: string[]; sent?: string[]; read?: string[];
  /** Interrupts the lead's turn so what it has not read yet goes in now: offered under a steered message in place of Sent. */
  onSendNow?: () => void;
  /** It is the one on screen, and not kept drawn behind it (`KeptChats.tsx`). */
  open?: boolean;
}) {
  const styles = useStyles();
  const scroll = useRef<ScrollView>(null);
  const marks = useMemo(() => {
    const byId = new Map<string, Receipt>();
    for (const id of read ?? []) byId.set(id, 'Read');
    for (const id of sent ?? []) byId.set(id, 'Sent');
    for (const id of queued ?? []) byId.set(id, 'Queued');
    return byId;
  }, [queued, sent, read]);
  const follow = useRef(createFollow());
  const [preview, setPreview] = useState<ImagePreview | null>(null);
  const closePreview = useCallback(() => setPreview(null), []);
  // How many threads were drawn when `last` was the last one; those that came after it are drawn as well.
  const [shownState, setShownState] = useState<{channelId: string | null; count: number; last: string | null}>({channelId, count: FIRST_PAINT_THREADS, last: null});
  const prevChannelIdRef = useRef<string | null>(channelId);
  // Measured per-thread heights for ScrollView viewport windowing (preserves native cross-message text selection).
  const measuredHeights = useRef<Map<string, number>>(new Map());
  const anchorAdjustRef = useRef<{prevCount: number; prevHeight: number; prevY: number} | null>(null);
  const [windowState, setWindowState] = useState<{channelId: string | null; range: [number, number]}>({channelId, range: [0, INITIAL_WINDOW_TAIL]});
  const channelChanged = prevChannelIdRef.current !== channelId;
  if (channelChanged) {
    prevChannelIdRef.current = channelId;
    measuredHeights.current.clear();
    resetFollow(follow.current);
    anchorAdjustRef.current = null;
    setShownState({channelId, count: FIRST_PAINT_THREADS, last: null});
    setWindowState({channelId, range: [0, INITIAL_WINDOW_TAIL]});
  }
  const person = userName?.trim() || 'You';

  // A channel's main chat is its main messages: what is said in a task's thread stays in the thread.
  // Keep the previous array identity when only non-main task-thread messages changed.
  const prevMainRef = useRef<Message[] | null>(null);
  const main = useMemo(() => {
    if (direct) { prevMainRef.current = null; return null; }
    const next = messages.filter(message => message.main);
    const prev = prevMainRef.current;
    if (prev && prev.length === next.length) {
      let same = true;
      for (let i = 0; i < next.length; i++) {
        if (prev[i] !== next[i]) { same = false; break; }
      }
      if (same) return prev;
    }
    prevMainRef.current = next;
    return next;
  }, [direct, messages]);
  const placed = useMemo(() => (main ? placeTasks(main, tasks) : null), [main, tasks]);
  const automationsById = useMemo(() => {
    if (!automations?.length) return null;
    const map = new Map<string, Automation>();
    for (let i = 0; i < automations.length; i++) map.set(automations[i].id, automations[i]);
    return map;
  }, [automations]);

  const lead = agents[0];
  const dmProviders = direct ? providers : undefined;
  const dmMessages = direct ? messages : undefined;
  const dmRuns = direct ? precomputedRuns : undefined;
  // Build historical threads without depending on `working`, so starting/stopping a run never reparses the chat.
  const {baseThreads, nextModel, lastRunId, liveWork} = useMemo(() => {
    const runs = main ? groupRuns(main) : (dmRuns ?? groupRuns(dmMessages ?? []));
    // In a DM the model that starts with a run is named over it, in a thread of its own.
    const starts = direct && dmProviders ? modelStarts(runs, lead, dmProviders) : null;
    const out: Thread[] = [];
    // The message drawn last, and whether it asked the person something: what they write next answers it.
    let before: Extract<Block, {type: 'message'}> | null = null;
    let asked = false;
    for (let index = 0; index < runs.length; index++) {
      const run = runs[index];
      const opens = run.messages[0]?.main && run.messages[0].from === 'user';
      const model = starts?.runs[run.id];
      let thread = asked && opens && !model ? out[out.length - 1] : null;
      if (!thread) { thread = {key: run.id, blocks: [], model}; out.push(thread); }
      const blocks = thread.blocks;
      const place = (message: Message) => {
        // A skill the lead saved is a quiet line, not a reply: what comes after it answers what came before.
        if (message.kind === 'skill') {
          blocks.push({type: 'skill', key: message.id, runId: run.id, name: message.body});
          return;
        }
        // So is an automation the lead made.
        const made = scheduledBy(message);
        if (made) {
          blocks.push({type: 'scheduled', key: message.id, runId: run.id, ...made});
          return;
        }
        // So is a quiet notice from an automation (e.g. falling back to the team).
        if (message.from === 'automation' && message.kind === 'message' && !message.author) {
          blocks.push({type: 'notice', key: message.id, runId: run.id, text: message.body});
          return;
        }
        // So are the person's answers to the agent's questions, where the questions were.
        const answered = answeredOf(message);
        if (answered) {
          blocks.push({type: 'answered', key: message.id, runId: run.id, answered});
          return;
        }
        // So is what another chat's agent sent, with its words folded under it.
        if (message.from === 'peer') {
          blocks.push({type: 'peer', key: message.id, runId: run.id, message});
          return;
        }
        // What the person writes next answers a question, with the agent's work since or none between.
        let end = blocks.length - 1;
        if (blocks[end]?.type === 'steps' && blocks[end].runId === run.id) end--;
        if (before?.asked && message.from === 'user' && (blocks[end] === before || (asked && !blocks.length))) {
          before.answer = message.body;
          // A clicked/submitted answer from the question card shows on the card itself, not duplicated as a chat bubble.
          if (!message.images?.length && matchQuestionAnswers(message.body, before.asked.questions).fromCard) {
            asked = false;
            return;
          }
        }
        const last = blocks[blocks.length - 1];
        const parsedQuestion = message.author && message.kind === 'message' ? cachedQuestion(message.body) : null;
        before = {type: 'message', key: message.id, message, runId: run.id, asked: parsedQuestion, answer: null,
          head: !(last?.type === 'message' && last.message.from === message.from)};
        blocks.push(before);
        asked = !!parsedQuestion;
      };
      // The agent's work is between the messages it was done between: what the person writes while the
      // agent works stands where they wrote it, with the work before it over it and what came of it under it.
      let open: Extract<Block, {type: 'steps'}>[] = [];
      for (const part of dmTurn(run)) {
        if (part.type === 'message') {
          if (part.message.from === 'lead' && part.message.kind !== 'skill' && part.message.kind !== 'scheduled') {
            for (const block of open) block.answered = true;
            open = [];
          }
          place(part.message);
          continue;
        }
        const subagents = part.agents.length ? part.agents.map(handle => ({
          handle, author: run.messages.find(message => message.from === handle && message.author)?.author ?? null,
        })) : NO_SUBAGENTS;
        const block: Extract<Block, {type: 'steps'}> = {type: 'steps', key: part.key, runId: run.id, live: false, ms: part.ms, from: part.from, to: part.to,
          agents: subagents, answered: false};
        blocks.push(block);
        open.push(block);
      }
    }
    const lastRun = runs.length ? runs[runs.length - 1] : null;
    return {baseThreads: out, nextModel: starts?.next ?? null, lastRunId: lastRun?.id ?? null, liveWork: lastRun ? dmLive(lastRun) : null};
  }, [main, dmRuns, dmMessages, direct, lead?.provider, lead?.model, dmProviders]);

  const threads = useMemo(() => {
    if (!working || !baseThreads.length || !lastRunId) return baseThreads;
    const tail = baseThreads[baseThreads.length - 1];
    const lastBlock = tail.blocks[tail.blocks.length - 1];
    const nextBlocks = lastBlock?.type === 'steps' && lastBlock.runId === lastRunId
      ? [...tail.blocks.slice(0, -1), {...lastBlock, live: true}]
      : [...tail.blocks, {type: 'steps' as const, key: liveWork?.key ?? `live-${lastRunId}`, runId: lastRunId, live: true, ms: 0,
        from: liveWork?.from ?? null, to: null, agents: NO_SUBAGENTS, answered: false}];
    return [...baseThreads.slice(0, -1), {...tail, blocks: nextBlocks}];
  }, [baseThreads, working, lastRunId, liveWork]);
  const leadName = useMemo(() => (lead ? agentModelName(lead, providers) : 'Agent'), [lead, providers]);

  const hasThreads = threads.length > 0;
  const lastKey = hasThreads ? threads[threads.length - 1].key : null;
  // A new thread takes none away at the top: that would move the page, which looks like the person scrolling up.
  let arrivedSince = 0;
  if (shownState.last !== null) {
    let at = threads.length - 1;
    while (at >= 0 && threads[at].key !== shownState.last) at--;
    if (at >= 0) arrivedSince = threads.length - 1 - at;
  }
  const activeShownThreads = shownState.channelId === channelId ? shownState.count + arrivedSince : FIRST_PAINT_THREADS;
  const hiddenCount = Math.max(0, threads.length - activeShownThreads);
  const visibleThreads = useMemo(
    () => (hiddenCount > 0 ? threads.slice(hiddenCount) : threads),
    [threads, hiddenCount],
  );
  const virtualize = visibleThreads.length > VIRTUALIZE_THREADS_AT;

  const [measureVersion, setMeasureVersion] = useState(0);
  const measureRaf = useRef<number>(0);
  useEffect(() => () => { if (measureRaf.current) cancelAnimationFrame(measureRaf.current); }, []);

  const offsets = useMemo(() => {
    if (!virtualize) return null;
    const out = new Float64Array(visibleThreads.length + 1);
    const map = measuredHeights.current;
    for (let i = 0; i < visibleThreads.length; i++) {
      const thread = visibleThreads[i];
      const known = map.get(thread.key);
      out[i + 1] = out[i] + (known !== undefined ? known : estimateThreadHeight(thread, i > 0));
    }
    return out;
  }, [visibleThreads, virtualize, measureVersion]);

  const onThreadMeasure = useCallback((id: string, nextH: number) => {
    if (!(nextH > 0)) return;
    const prevH = measuredHeights.current.get(id);
    if (prevH !== undefined && Math.abs(prevH - nextH) < 2) return;
    measuredHeights.current.set(id, nextH);
    if (!measureRaf.current) {
      measureRaf.current = requestAnimationFrame(() => {
        measureRaf.current = 0;
        setMeasureVersion(v => v + 1);
      });
    }
  }, []);

  useEffect(() => {
    // Only the first paint is short: from then on there is room for what comes, so that it hides nothing above it.
    if (!hasThreads || activeShownThreads >= INITIAL_THREADS) return;
    const raf = requestAnimationFrame(() => {
      const {following, contentHeight, lastY} = follow.current;
      if (!following && hiddenCount && !anchorAdjustRef.current) {
        anchorAdjustRef.current = {prevCount: visibleLenRef.current, prevHeight: contentHeight, prevY: lastY};
      }
      setShownState(prev => (prev.channelId === channelId && prev.count >= INITIAL_THREADS ? prev : {channelId, count: INITIAL_THREADS, last: lastKey}));
    });
    return () => cancelAnimationFrame(raf);
  }, [channelId, activeShownThreads, hasThreads, hiddenCount, lastKey]);

  const activeWindowRange: [number, number] = windowState.channelId === channelId
    ? windowState.range
    : [Math.max(0, visibleThreads.length - INITIAL_WINDOW_TAIL), visibleThreads.length];
  const offsetsRef = useRef(offsets);
  offsetsRef.current = offsets;
  const visibleLenRef = useRef(visibleThreads.length);
  visibleLenRef.current = visibleThreads.length;

  const updateWindow = useCallback((y: number, viewH: number) => {
    const offs = offsetsRef.current;
    const total = visibleLenRef.current;
    if (!offs || total <= VIRTUALIZE_THREADS_AT) return;
    const h = viewH > 0 ? viewH : 800;
    const topBound = Math.max(0, y - VIRTUAL_OVERSCAN_PX);
    const bottomBound = y + h + VIRTUAL_OVERSCAN_PX;
    const nextStart = Math.max(0, threadIndexAt(offs, topBound));
    const nextEnd = Math.min(total, threadIndexAt(offs, bottomBound) + 1);
    setWindowState(prev => (prev.channelId === channelId && prev.range[0] === nextStart && prev.range[1] === nextEnd
      ? prev
      : {channelId, range: [nextStart, nextEnd]}));
  }, [channelId]);

  useEffect(() => {
    if (!virtualize) return;
    if (follow.current.following) {
      const len = visibleThreads.length;
      const start = Math.max(0, len - INITIAL_WINDOW_TAIL);
      setWindowState(prev => (prev.channelId === channelId && prev.range[0] === start && prev.range[1] === len
        ? prev
        : {channelId, range: [start, len]}));
    } else {
      updateWindow(follow.current.lastY, follow.current.viewHeight);
    }
  }, [channelId, virtualize, visibleThreads.length, updateWindow]);

  // Switching between two non-empty channels of the same height skips onContentSizeChange/onLayout: scroll explicitly.
  useEffect(() => {
    if (open && hasThreads && follow.current.following) scroll.current?.scrollToEnd({animated: false});
  }, [channelId, hasThreads, open]);
  // A chat opens at its end, also one that was kept.
  const wasOpen = useRef(open);
  useLayoutEffect(() => {
    if (open && !wasOpen.current) {
      resetFollow(follow.current);
      const end = visibleLenRef.current;
      const start = Math.max(0, end - INITIAL_WINDOW_TAIL);
      setWindowState(prev => (prev.channelId === channelId && prev.range[0] === start && prev.range[1] === end ? prev : {channelId, range: [start, end]}));
      scroll.current?.scrollToEnd({animated: false});
    }
    wasOpen.current = open;
  }, [channelId, open]);

  const showEarlier = useCallback(() => {
    pauseFollow(follow.current);
    anchorAdjustRef.current = {prevCount: visibleLenRef.current, prevHeight: follow.current.contentHeight, prevY: follow.current.lastY};
    setShownState({channelId, count: Math.max(INITIAL_THREADS, activeShownThreads) + OLDER_THREADS_STEP, last: lastKey});
    if (hasMoreEarlier && hiddenCount <= OLDER_THREADS_STEP) {
      onLoadEarlier?.();
    }
  }, [channelId, activeShownThreads, hasMoreEarlier, hiddenCount, lastKey, onLoadEarlier]);

  // What was here when the channel opened is drawn in place with zero animation wrapper overhead; what comes
  // after is added to `arrived` so it animates in once and keeps a stable tree shape without remounting.
  const seen = useRef<{id: string | null; keys: Set<string> | null; arrived: Set<string>}>({id: null, keys: null, arrived: new Set()});
  if (seen.current.id !== channelId) seen.current = {id: channelId, keys: null, arrived: new Set()};
  const shouldArrive = (key: string) => {
    if (seen.current.arrived.has(key)) return true;
    if (seen.current.keys && !seen.current.keys.has(key)) {
      seen.current.arrived.add(key);
      return true;
    }
    return false;
  };
  useEffect(() => {
    if (loading && !seen.current.keys) return;
    if (!threads.length && !seen.current.keys) return;
    const keys = seen.current.keys ?? (seen.current.keys = new Set());
    for (const thread of threads) for (const block of thread.blocks) keys.add(block.key);
    if (landing) keys.add(`landing-${landing.runId}`);
  }, [threads, landing, loading]);

  // Only scrolling up lets go of the end, and the first step up does, so new work coming in never pulls the person
  // back down while they start to read up. Non-user drops (shrink, subpixel rounding, bounce) keep it following.
  const onScroll = useCallback((event: NativeSyntheticEvent<NativeScrollEvent>) => {
    const {contentOffset, layoutMeasurement, contentSize} = event.nativeEvent;
    const y = contentOffset.y;
    if (followOnScroll(follow.current, y, layoutMeasurement.height, contentSize.height).scrolled) noteScrolling();
    updateWindow(y, layoutMeasurement.height);
  }, [updateWindow]);
  const onContentSizeChange = useCallback((_: number, nextHeight: number) => {
    if (!nextHeight) return;
    if (followOnContentSize(follow.current, nextHeight)) {
      scroll.current?.scrollToEnd({animated: false});
      return;
    }
    const anchor = anchorAdjustRef.current;
    if (anchor && nextHeight > anchor.prevHeight && visibleLenRef.current > anchor.prevCount) {
      const targetY = anchor.prevY + (nextHeight - anchor.prevHeight);
      anchorAdjustRef.current = null;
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
  // Work the person unfolds opens downwards from where they pressed, rather than pushing what they read up.
  const letGo = useCallback(() => { pauseFollow(follow.current); }, []);

  if (!threads.length) {
    if (loading) return <View style={styles.scroll} />;
    return <EmptyChat direct={direct} />;
  }
  const ending = threads[threads.length - 1].blocks;
  const newest = ending[ending.length - 1];
  const anchoredIndex = !landing || working || !visibleThreads.length
    ? -1
    : (() => {
        const found = visibleThreads.findIndex(thread => thread.blocks.some(block => block.runId === landing.runId));
        return found >= 0 ? found : visibleThreads.length - 1;
      })();

  const winStart = virtualize && offsets ? Math.min(activeWindowRange[0], visibleThreads.length) : 0;
  const winEnd = virtualize && offsets ? Math.min(activeWindowRange[1], visibleThreads.length) : visibleThreads.length;
  const topSpacer = virtualize && offsets ? offsets[winStart] : 0;
  const bottomSpacer = virtualize && offsets ? Math.max(0, offsets[visibleThreads.length] - offsets[winEnd]) : 0;
  const renderedThreads = virtualize ? visibleThreads.slice(winStart, winEnd) : visibleThreads;
  const showEarlierButton = hiddenCount > 0 || !!hasMoreEarlier;

  return <ScrollView ref={scroll} horizontal={false} showsHorizontalScrollIndicator={false} {...noFocusRing} style={styles.scroll} contentContainerStyle={styles.scrollContent} keyboardShouldPersistTaps="handled"
    onScroll={onScroll} scrollEventThrottle={32}
    onContentSizeChange={onContentSizeChange} onLayout={onLayout}>
    <View style={styles.column}>
      {showEarlierButton ? (
        <View style={styles.earlier}>
          <Button label={loadingEarlier && hiddenCount === 0 ? 'Loading earlier messages…' : 'Show earlier messages'} quiet disabled={loadingEarlier && hiddenCount === 0} onPress={showEarlier} />
        </View>
      ) : null}
      {topSpacer > 0 ? <View style={{height: topSpacer}} /> : null}
      {renderedThreads.map((thread, localIdx) => {
        const at = winStart + localIdx;
        return <ThreadSlot key={thread.key} id={thread.key} gap={at > 0} onMeasure={virtualize ? onThreadMeasure : undefined}>
          {thread.model ? <ModelLine name={thread.model} /> : null}
          {thread.blocks.map((block, index) => {
            if (block.type === 'message') {
              const sender = automationRun(block.message)?.title
                ?? (block.message.author ? authorModelName(block.message.author, block.message.from, agents, providers)
                  : block.message.from === 'automation' ? 'Automation' : person);
              const msgEl = <ChatMessage key={block.key} message={block.message} head={block.head} first={index === 0} last={index === thread.blocks.length - 1}
                userName={userName} sender={sender} asked={block.asked} answer={block.answer} mark={marks.get(block.message.id)} onSendNow={onSendNow} onChoose={block === newest && !working ? onSend : undefined}
                tasks={placed?.[block.message.id]} paused={paused}
                onOpenAgent={onOpenAgent} onOpenTask={onOpenTask} onOpenFile={onOpenFile} onPreviewImage={setPreview} />;
              return shouldArrive(block.key) ? <Arrive key={block.key} fresh>{msgEl}</Arrive> : msgEl;
            }
            if (block.type === 'skill') {
              return <View key={block.key} style={styles.steps}>
                <Line text={`Saved skill ${block.name}`} onPress={onOpenSkill ? () => onOpenSkill(block.name) : undefined} />
              </View>;
            }
            if (block.type === 'peer') {
              return <View key={block.key} style={styles.steps}>
                <PeerLine message={block.message} userName={userName} onOpenChat={onOpenChat} onOpenFile={onOpenFile} />
              </View>;
            }
            if (block.type === 'answered') {
              return <View key={block.key} style={styles.steps}>
                <View style={styles.answered}><AnsweredQuestions answered={block.answered} /></View>
              </View>;
            }
            if (block.type === 'scheduled') {
              return <ScheduledLine key={block.key} title={block.title} automation={automationsById?.get(block.id)} onOpen={onOpenAutomation} />;
            }
            if (block.type === 'notice') {
              return <View key={block.key} style={styles.steps}>
                <Line text={block.text} />
              </View>;
            }
            const newestWork = block.runId === lastRunId;
            // A DM's newest work stays unfolded; a channel's folds once the lead has answered.
            return <LeadWork key={block.key} channelId={channelId} runId={block.runId} from={block.from} to={block.to} ms={block.ms} live={block.live}
              unfolded={newestWork && (!!direct || (working && !block.answered))} agents={block.agents} activity={newestWork ? activity : NOBODY}
              source={steps} name={leadName} direct={direct} providers={providers}
              paused={paused} onOpenAgent={onOpenAgent} onOpenFile={onOpenFile} onUnfold={letGo} />;
          })}
          {landing && at === anchoredIndex ? (() => {
            const cardKey = `landing-${landing.runId}`;
            const cardEl = <LandingCard key={cardKey} landing={landing} onLand={onLand} onSend={onSend} />;
            return shouldArrive(cardKey) ? <Arrive key={cardKey} fresh>{cardEl}</Arrive> : cardEl;
          })() : null}
        </ThreadSlot>;
      })}
      {bottomSpacer > 0 ? <View style={{height: bottomSpacer}} /> : null}
      {nextModel ? <ModelLine name={nextModel} last /> : null}
      {limit && !working ? <View style={styles.steps}><LimitFoot limit={limit} /></View> : null}
    </View>
    {preview ? <ImageLightbox uri={preview.uri} suggestedName={preview.suggestedName} thumbUri={preview.thumbUri} initialSize={preview.initialSize} loadFull={preview.loadFull} onClose={closePreview} /> : null}
  </ScrollView>;
});

const useStyles = themed(colors => StyleSheet.create({
  scroll: {flex: 1},
  // The message box keeps a line of its own over itself, which is most of the room under the last message.
  scrollContent: {flexGrow: 1, justifyContent: 'flex-end', paddingTop: 20, paddingBottom: 12},
  column: {width: '100%', maxWidth: CHAT_WIDTH, paddingHorizontal: 28, alignSelf: 'center'},
  earlier: {alignItems: 'center', marginBottom: 20},
  thread: {marginTop: THREAD},
  message: {flexDirection: 'row', width: '100%', maxWidth: TEXT_WIDTH},
  // The thread's line, down the middle of the faces: from one face to the next, and through the steps between.
  rail: {position: 'absolute', left: FACE / 2 - 0.5, width: 1, backgroundColor: colors.hairline},
  face: {width: GUTTER, paddingTop: 1},
  content: {flex: 1, minWidth: 0},
  headerRow: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 8, height: 22, marginBottom: 2},
  header: {fontSize: 13, lineHeight: 22, color: colors.muted, flexShrink: 1},
  name: {fontSize: 15, fontWeight: '600', color: colors.text},
  copyBtn: {flexDirection: 'row', alignItems: 'center', gap: 4, paddingHorizontal: 7, height: 22, borderRadius: 6, flexShrink: 0},
  copyBtnText: {fontSize: 11.5, fontWeight: '500', color: colors.muted},
  floatingCopy: {position: 'absolute', right: 0, top: 0, zIndex: 2},
  // Under the message, at its right edge: small and close to it.
  mark: {alignSelf: 'flex-end', fontSize: 11.5, lineHeight: 15, fontWeight: '500', color: colors.muted, marginTop: 2},
  // Sits where Sent would, the same words' size, with room to be pointed at.
  sendNow: {alignSelf: 'flex-end', marginTop: 1, marginRight: -6, paddingHorizontal: 6, borderRadius: 5},
  sendNowText: {marginTop: 0, color: colors.secondary},
  speed: {fontSize: 11.5, lineHeight: 15, color: colors.muted, marginTop: 4},
  // A command the person opened a message with: a mention's colours, on a line of its own over their words.
  // The model that starts here: its name between two hairlines, across the column.
  model: {flexDirection: 'row', alignItems: 'center', gap: 12, maxWidth: TEXT_WIDTH, marginBottom: 20},
  modelLast: {marginTop: THREAD, marginBottom: 0},
  modelRule: {flex: 1, height: StyleSheet.hairlineWidth, backgroundColor: colors.hairline},
  modelText: {fontSize: 12.5, lineHeight: 18, color: colors.muted},
  error: {backgroundColor: colors.dangerTint, borderRadius: 8, paddingHorizontal: 10, paddingVertical: 6, marginTop: 2},
  errorText: {color: colors.danger},
  thumbs: {flexDirection: 'row', flexWrap: 'wrap', alignItems: 'flex-start', gap: 8},
  thumbsBefore: {marginBottom: 8},
  ask: {fontSize: 15, lineHeight: 22, fontWeight: '600', color: colors.text},
  askAfter: {fontSize: 15, lineHeight: 22, fontWeight: '600', color: colors.text, marginTop: 14},
  choices: {width: '100%', maxWidth: 620, marginTop: 10, borderRadius: 12, overflow: 'hidden',
    backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  choice: {flexDirection: 'row', alignItems: 'flex-start', gap: 11, paddingHorizontal: 14, paddingVertical: 11},
  choiceRule: {borderTopWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  choiceTaken: {backgroundColor: colors.fill},
  choiceMark: {width: 16, height: 16, marginTop: 2, alignItems: 'center', justifyContent: 'center', flexShrink: 0},
  choiceWords: {flex: 1, minWidth: 0, gap: 3},
  choiceHead: {flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap', gap: 8},
  choiceText: {fontSize: 14, lineHeight: 20, fontWeight: '500', color: colors.text, flexShrink: 1},
  choiceTextTaken: {fontWeight: '600'},
  choiceBadge: {backgroundColor: colors.mention, borderRadius: 5, paddingHorizontal: 6, paddingVertical: 1.5},
  choiceBadgeDim: {backgroundColor: colors.tag},
  choiceBadgeText: {fontSize: 11, lineHeight: 15, fontWeight: '600', color: colors.link},
  choiceDetail: {fontSize: 13, lineHeight: 19, color: colors.secondary},
  // The row to write in: as tall as a choice of one line, its field bare.
  other: {alignItems: 'center', paddingVertical: 10},
  otherMark: {width: 16, height: 16, alignItems: 'center', justifyContent: 'center', flexShrink: 0},
  otherBox: {flex: 1, height: 22, borderWidth: 0, borderRadius: 0, paddingHorizontal: 0, backgroundColor: 'transparent'},
  otherField: {fontWeight: '500'},
  // A line down from the face of the message that set the team to work, with a node on it for each step.
  steps: {marginLeft: FACE / 2 - 0.5, paddingTop: 8, paddingLeft: GUTTER - FACE / 2 - 0.5, borderLeftWidth: 1, borderColor: colors.hairline},
  // Work in the chat: its steps under the line over them, and the subagents it started.
  leadSteps: {gap: 8, paddingTop: 4, paddingBottom: 6, maxWidth: TEXT_WIDTH - GUTTER, minWidth: 0},
  liveStream: {paddingTop: 6, maxWidth: TEXT_WIDTH - GUTTER, minWidth: 0},
  earlierSteps: {alignSelf: 'flex-start', paddingHorizontal: 8, paddingVertical: 3, marginLeft: -8, borderRadius: 6},
  earlierStepsText: {fontSize: 12.5, lineHeight: 18, fontWeight: '500', color: colors.secondary},
  chips: {flexDirection: 'row', flexWrap: 'wrap', gap: 6, paddingTop: 4, paddingBottom: 4},
  chip: {flexDirection: 'row', alignItems: 'center', gap: 6, height: 26, paddingHorizontal: 8, borderRadius: 13, maxWidth: 320,
    backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  chipName: {fontSize: 12.5, lineHeight: 17, fontWeight: '600', color: colors.secondary, flexShrink: 0},
  chipModel: {fontSize: 12.5, lineHeight: 17, color: colors.muted, flexShrink: 1},
  step: {flexDirection: 'row', alignItems: 'center', gap: 4, height: 26, alignSelf: 'flex-start', maxWidth: '100%'},
  node: {position: 'absolute', left: -(GUTTER - FACE / 2) - 4, top: 9, width: 8, height: 8, alignItems: 'center', justifyContent: 'center'},
  // A message from another chat's agent: its mark on the line, where a step's node would be.
  peerNode: {position: 'absolute', left: -(GUTTER - FACE / 2) - 8, top: 5, width: 16, height: 16, alignItems: 'center', justifyContent: 'center'},
  peerName: {color: colors.secondary, fontWeight: '500'},
  peerBody: {paddingTop: 2, paddingBottom: 6, maxWidth: TEXT_WIDTH - GUTTER, minWidth: 0},
  answered: {paddingBottom: 4, maxWidth: TEXT_WIDTH - GUTTER, minWidth: 0},
  nodeLive: {position: 'absolute', left: -(GUTTER - FACE / 2) - 5.5, top: 7.5, width: 11, height: 11, alignItems: 'center', justifyContent: 'center'},
  limitAuto: {alignSelf: 'flex-start', marginLeft: -6},
  limitContinue: {alignSelf: 'flex-start', marginTop: 4},
  stepText: {fontSize: 13, lineHeight: 18, color: colors.muted, flexShrink: 1},
  liveText: {color: colors.secondary},
  unseen: {opacity: 0},
  // A lead message's tasks, Slack-style: one quiet row each, under its words.
  taskRows: {marginTop: 6, marginLeft: -8, gap: 2, maxWidth: 720},
  taskRow: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 30, paddingHorizontal: 8, borderRadius: 8,
    borderWidth: 1, borderColor: 'transparent'},
  taskRowHovered: {backgroundColor: colors.raised, borderColor: colors.inputBorder},
  taskWho: {fontSize: 13, lineHeight: 16, fontWeight: '600', color: colors.text, flexShrink: 0, maxWidth: '40%'},
  taskTitle: {fontSize: 13, lineHeight: 16, color: colors.secondary, flex: 1, minWidth: 0},
  taskReplies: {fontSize: 12.5, lineHeight: 16, fontWeight: '500', flexShrink: 0},
  taskStatus: {flexDirection: 'row', alignItems: 'center', gap: 5, flexShrink: 1},
  taskStatusText: {flexShrink: 1, fontSize: 12.5, lineHeight: 16, color: colors.muted},
  // Room for the widest of now, 59m, 23h: a task that changes keeps its row's words in place.
  taskTime: {fontSize: 12.5, lineHeight: 16, color: colors.faint, fontVariant: ['tabular-nums'], flexShrink: 0, minWidth: 28, textAlign: 'right'},
  landingWrap: {marginLeft: GUTTER, marginTop: 14, maxWidth: 620},
  landingHead: {flexDirection: 'row', alignItems: 'baseline', flexWrap: 'wrap', columnGap: 10, rowGap: 2},
  landingSummary: {fontSize: 12.5, lineHeight: 18, color: colors.muted},
  landingError: {marginTop: 8, alignSelf: 'flex-start'},
  empty: {flex: 1, alignItems: 'center'},
  emptyText: {fontSize: 15, color: colors.muted},
}));
