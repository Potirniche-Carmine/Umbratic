import React, {memo, useEffect, useMemo, useRef, useState, useSyncExternalStore} from 'react';
import {Animated, Easing, StyleSheet, Text, View} from 'react-native';
import {CircleDot, CircleFill} from './Avatar';
import {Button, Checkbox, Hoverable} from './controls';
import {SingleLineInput} from './Dialog';
import {onReturn, onWindowBlur} from './host';
import {Icon} from './Icon';
import {landingView} from './landing';
import {Markdown} from './Markdown';
import {NATIVE_DRIVER, useReducedMotion} from './motion';
import type {Automation, Landing, LandingAction, Message, Task} from './protocol';
import {peerOf} from './runs';
import {scheduledLine} from './schedules';
import {taskStatusLabel} from './tasks';
import {themed, useTheme} from './theme';

/** The chat's column: spacious across desktop screens while staying comfortable to read. */
export const CHAT_WIDTH = 960;
/** A message's width, its face included: fills the chat column cleanly. */
export const TEXT_WIDTH = 920;
export const FACE = 28;
/** From the column's edge to where the words start: the face and the space after it. */
export const GUTTER = FACE + 10;
export const THREAD = 40;

/** What a usage limit holds in a chat: the line that says so, whether it goes on by itself at the reset, and, once the
 * limit has reset without it, what has it go on. */
export type ChatLimit = {line: string; auto: boolean; over: boolean; onAuto?: (on: boolean) => void; onContinue?: () => void};

/** Shared window-focus-aware lifecycle helper for background animations and timers. */
function createFocusDriver(sync: (active: boolean) => void, onWake?: () => void) {
  let count = 0;
  let focused = true;
  let offBlur: (() => void) | null = null;
  let offReturn: (() => void) | null = null;
  return () => {
    if (count++ === 0) {
      offBlur = onWindowBlur(() => {
        focused = false;
        sync(false);
      });
      offReturn = onReturn(() => {
        focused = true;
        onWake?.();
        sync(count > 0);
      });
    }
    sync(count > 0 && focused);
    return () => {
      count = Math.max(0, count - 1);
      if (count === 0) {
        offBlur?.();
        offReturn?.();
        offBlur = null;
        offReturn = null;
        focused = true;
      }
      sync(count > 0 && focused);
    };
  };
}

const PULSE_VALUE = new Animated.Value(0.35);
const LIVE_PULSE_STYLE = {opacity: PULSE_VALUE};
const STILL_PULSE_STYLE = {opacity: 0.9};
let pulseLoop: Animated.CompositeAnimation | null = null;

const retainPulse = createFocusDriver(active => {
  if (active) {
    if (pulseLoop) return;
    PULSE_VALUE.setValue(0.35);
    pulseLoop = Animated.loop(Animated.sequence([
      Animated.timing(PULSE_VALUE, {toValue: 1, duration: 700, easing: Easing.inOut(Easing.ease), useNativeDriver: NATIVE_DRIVER}),
      Animated.timing(PULSE_VALUE, {toValue: 0.35, duration: 700, easing: Easing.inOut(Easing.ease), useNativeDriver: NATIVE_DRIVER}),
    ]));
    pulseLoop.start();
  } else if (pulseLoop) {
    pulseLoop.stop();
    pulseLoop = null;
    PULSE_VALUE.setValue(0.9);
  }
});

/** A dot that breathes while the team works, sharing one animation clock across all visible dots. */
export function Pulse({size = 7, color, paused = false}: {size?: number; color?: string; paused?: boolean}) {
  const {colors} = useTheme();
  const still = useReducedMotion() || paused;
  useEffect(() => (still ? undefined : retainPulse()), [still]);
  const dot = <CircleDot size={size} color={color ?? colors.working} />;
  return still ? <View style={STILL_PULSE_STYLE}>{dot}</View> : <Animated.View style={LIVE_PULSE_STYLE}>{dot}</Animated.View>;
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
const sharedNowListeners = new Set<() => void>();
const tickSharedNow = () => {
  sharedNow = Date.now();
  for (const fn of sharedNowListeners) fn();
};
const retainNow = createFocusDriver(active => {
  if (active) sharedNowTimer ??= setInterval(tickSharedNow, 30000);
  else if (sharedNowTimer !== null) {
    clearInterval(sharedNowTimer);
    sharedNowTimer = null;
  }
}, tickSharedNow);

function subscribeHalfMinute(listener: () => void): () => void {
  if (sharedNowListeners.size === 0) sharedNow = Date.now();
  sharedNowListeners.add(listener);
  const release = retainNow();
  return () => {
    sharedNowListeners.delete(listener);
    release();
  };
}

const getSharedNow = () => sharedNow;
const noopSubscribe = () => () => {};

/** Now, to the half minute: the times on the task rows. Pass `enabled = false` to skip 30s wakeups while idle. */
export function useNow(enabled = true): number {
  return useSyncExternalStore(enabled ? subscribeHalfMinute : noopSubscribe, getSharedNow, getSharedNow);
}

/** Where a task stands: a pulse while it works or waits on the lead, else a word or two. */
export const TaskStatusMark = memo(function TaskStatusMark({task, now, paused}: {task: Pick<Task, 'status' | 'resumesAt'>; now?: number; paused?: boolean}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const active = task.status === 'working' || task.status === 'reviewing' || task.status === 'waiting';
  return <View style={styles.taskStatus}>
    {active ? <Pulse size={6} paused={paused} /> : null}
    <Text selectable={false} numberOfLines={1} style={[styles.taskStatusText, task.status === 'failed' && {color: colors.danger}]}>
      {taskStatusLabel(task, now)}
    </Text>
  </View>;
});

/** One quiet line under the message that set the team to work, with its node on the line down from the face. It
 * opens what it is about; its chevron, shown on hover, always keeps its room so the words never reflow. */
export const Line = memo(function Line({text, live, paused, onPress}: {text: string; live?: boolean; paused?: boolean; onPress?: () => void}) {
  const {colors} = useTheme();
  const styles = useStyles();
  // A sub-agent's steps hang on their own line, as the log has it, in the chat too.
  const node = live
    ? <View style={styles.nodeLive}><CircleFill size={11} fill={colors.bg}><Pulse paused={paused} /></CircleFill></View>
    : <View style={styles.node}><CircleFill size={8} fill={colors.bg} stroke={colors.faint} strokeWidth={1.5} /></View>;
  // A line that opens nothing is a plain view, with no pointer to follow while the chat scrolls under it.
  if (!onPress) {
    return <View accessibilityRole="text" accessibilityLabel={text} style={styles.step}>
      {node}<Text selectable={false} numberOfLines={1} style={[styles.stepText, live && styles.liveText]}>{text}</Text>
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

/** The foot of a chat a usage limit paused. */
export const LimitFoot = memo(function LimitFoot({limit}: {limit: ChatLimit}) {
  const styles = useStyles();
  let control: React.ReactNode = null;
  if (limit.over && limit.onContinue) control = <Button label="Continue" onPress={limit.onContinue} style={styles.limitContinue} />;
  else if (!limit.over && limit.onAuto) {
    control = <Checkbox label="Continue when the limit resets" value={limit.auto} onChange={limit.onAuto} style={styles.limitAuto} />;
  }
  return <><Line text={limit.line} />{control}</>;
});

/** One quiet line naming the model that starts there in a DM. */
export const ModelLine = memo(function ModelLine({name, last}: {name: string; last?: boolean}) {
  const styles = useStyles();
  return <View accessibilityRole="text" accessibilityLabel={`${name} starts here`} style={[styles.model, last && styles.modelLast]}>
    <View style={styles.modelRule} /><Text selectable={false} numberOfLines={1} style={styles.modelText}>{name}</Text><View style={styles.modelRule} />
  </View>;
});

/** Memoized row for a scheduled automation created by the lead so `memo(Line)` holds across chat updates. */
export const ScheduledLine = memo(function ScheduledLine({title, automation, onOpen}: {
  title: string; automation?: Automation; onOpen?: (automation: Automation) => void;
}) {
  const styles = useStyles();
  return <View style={styles.steps}>
    <Line text={scheduledLine(title, automation)} onPress={automation && onOpen ? () => onOpen(automation) : undefined} />
  </View>;
});

/** A message another chat's agent sent: one quiet line naming that chat, which opens it, with what it said folded
 * under it. */
export const PeerLine = memo(function PeerLine({message, userName, onOpenChat, onOpenFile}: {
  message: Message; userName?: string; onOpenChat?: (channelId: string) => void; onOpenFile?: (path: string) => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const peer = useMemo(() => peerOf(message), [message]);
  const [open, setOpen] = useState(false);
  if (!peer) return null;
  const {chatId} = peer;
  return <>
    <Hoverable accessibilityRole="button" accessibilityLabel={`Message from ${peer.name}. ${open ? 'Hide' : 'Show'} it`} accessibilityState={{expanded: open}}
      onPress={() => setOpen(was => !was)} style={({pressed}) => [styles.step, pressed && {opacity: 0.6}]}>
      {({hovered}) => <>
        <View style={styles.peerNode}><CircleFill size={16} fill={colors.bg}><Icon name="chatDots" color={colors.muted} size={12} /></CircleFill></View>
        <Text selectable={false} numberOfLines={1} style={[styles.stepText, hovered && {color: colors.text}]}>
          {'Message from '}
          {chatId && onOpenChat
            ? <Text accessibilityRole="link" accessibilityLabel={`Open ${peer.name}`} onPress={() => onOpenChat(chatId)} style={styles.peerName}>{peer.name}</Text>
            : peer.name}
        </Text>
        <Icon name={open ? 'chevronDown' : 'chevronRight'} color={hovered ? colors.text : colors.secondary} size={14} />
      </>}
    </Hoverable>
    {open ? <View style={styles.peerBody}><Markdown body={peer.body} userName={userName} onFilePress={onOpenFile} /></View> : null}
  </>;
});

function OtherChoice({onSend}: {onSend: (body: string) => void}) {
  const {colors} = useTheme();
  const styles = useStyles();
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

function LandingOptionRow({option, index, open, onTrigger}: {
  option: ReturnType<typeof landingView>['options'][number]; index: number; open: boolean; onTrigger: (action: LandingAction) => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const taken = Boolean(option.taken);
  const dim = !taken && !open;
  const {action} = option;
  return <Hoverable accessibilityRole="radio" accessibilityLabel={[option.label, option.detail].filter(Boolean).join('. ')}
    accessibilityState={{checked: taken, disabled: !open}} disabled={!open} onPress={() => { if (action) onTrigger(action); }}
    style={({hovered, pressed}) => [styles.choice, index > 0 && styles.choiceRule, taken && styles.choiceTaken,
      open && hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
    {({hovered}) => {
      let stroke = dim ? colors.hairline : colors.faint;
      if (taken) stroke = colors.ink;
      else if (open && hovered) stroke = colors.text;
      return <>
        <View style={styles.choiceMark}>
          <CircleFill size={16} fill={taken ? colors.ink : 'transparent'} stroke={stroke} strokeWidth={1.5}>
            {taken ? <Icon name="check" color={colors.onInk} size={10} stroke={2.6} /> : null}
          </CircleFill>
        </View>
        <View style={styles.choiceWords}>
          <View style={styles.choiceHead}>
            <Text selectable={false} style={[styles.choiceText, taken && styles.choiceTextTaken, dim && {color: colors.muted}]}>{option.label}</Text>
            {option.recommended ? <View style={[styles.choiceBadge, dim && styles.choiceBadgeDim]}>
              <Text selectable={false} style={[styles.choiceBadgeText, dim && {color: colors.muted}]}>Recommended</Text>
            </View> : null}
          </View>
          {option.detail ? <Text selectable={false} style={[styles.choiceDetail, dim && {color: colors.faint}]}>{option.detail}</Text> : null}
        </View>
      </>;
    }}
  </Hoverable>;
}

export const LandingCard = memo(function LandingCard({landing, onLand, onSend}: {
  landing: Landing; onLand?: (action: LandingAction) => Promise<unknown> | void; onSend?: (body: string) => void;
}) {
  const styles = useStyles();
  const [busy, setBusy] = useState(false);
  const mounted = useRef(true);
  useEffect(() => () => { mounted.current = false; }, []);
  useEffect(() => { setBusy(false); }, [landing.status, landing.runId]);
  const view = landingView(landing);
  const trigger = (action: LandingAction) => {
    if (busy || !onLand) return;
    setBusy(true);
    void Promise.resolve(onLand(action)).catch(() => null).finally(() => { if (mounted.current) setBusy(false); });
  };
  return <View style={styles.landingWrap}>
    <View style={styles.landingHead}>
      {view.heading ? <Text style={styles.ask}>{view.heading}</Text> : null}
      <Text style={styles.landingSummary}>{view.summary}</Text>
    </View>
    {view.error ? <View style={[styles.error, styles.landingError]}><Text style={styles.errorText}>{view.error}</Text></View> : null}
    <View accessibilityRole="radiogroup" style={styles.choices}>
      {view.options.map((option, index) => (
        <LandingOptionRow key={index} option={option} index={index}
          open={!option.taken && Boolean(option.action) && Boolean(onLand) && !busy} onTrigger={trigger} />
      ))}
      {view.other && onSend && !busy ? <OtherChoice onSend={onSend} /> : null}
    </View>
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  // A command the person opened a message with: a mention's colours, on a line of its own over their words.
  // The model that starts here: its name between two hairlines, across the column.
  model: {flexDirection: 'row', alignItems: 'center', gap: 12, maxWidth: TEXT_WIDTH, marginBottom: 20},
  modelLast: {marginTop: THREAD, marginBottom: 0},
  modelRule: {flex: 1, height: StyleSheet.hairlineWidth, backgroundColor: colors.hairline},
  modelText: {fontSize: 12.5, lineHeight: 18, color: colors.muted},
  error: {backgroundColor: colors.dangerTint, borderRadius: 8, paddingHorizontal: 10, paddingVertical: 6, marginTop: 2},
  errorText: {color: colors.danger},
  ask: {fontSize: 15, lineHeight: 22, fontWeight: '600', color: colors.text},
  choices: {width: '100%', maxWidth: 620, marginTop: 10, borderRadius: 12, overflow: 'hidden', backgroundColor: colors.raised,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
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
  step: {flexDirection: 'row', alignItems: 'center', gap: 4, height: 26, alignSelf: 'flex-start', maxWidth: '100%'},
  node: {position: 'absolute', left: -(GUTTER - FACE / 2) - 4, top: 9, width: 8, height: 8, alignItems: 'center', justifyContent: 'center'},
  // A message from another chat's agent: its mark on the line, where a step's node would be.
  peerNode: {position: 'absolute', left: -(GUTTER - FACE / 2) - 8, top: 5, width: 16, height: 16, alignItems: 'center', justifyContent: 'center'},
  peerName: {color: colors.secondary, fontWeight: '500'},
  peerBody: {paddingTop: 2, paddingBottom: 6, maxWidth: TEXT_WIDTH - GUTTER, minWidth: 0},
  nodeLive: {position: 'absolute', left: -(GUTTER - FACE / 2) - 5.5, top: 7.5, width: 11, height: 11, alignItems: 'center', justifyContent: 'center'},
  limitAuto: {alignSelf: 'flex-start', marginLeft: -6},
  limitContinue: {alignSelf: 'flex-start', marginTop: 4},
  stepText: {fontSize: 13, lineHeight: 18, color: colors.muted, flexShrink: 1},
  liveText: {color: colors.secondary},
  unseen: {opacity: 0},
  taskStatus: {flexDirection: 'row', alignItems: 'center', gap: 5, flexShrink: 1},
  taskStatusText: {flexShrink: 1, fontSize: 12.5, lineHeight: 16, color: colors.muted},
  landingWrap: {marginLeft: GUTTER, marginTop: 14, maxWidth: 620},
  landingHead: {flexDirection: 'row', alignItems: 'baseline', flexWrap: 'wrap', columnGap: 10, rowGap: 2},
  landingSummary: {fontSize: 12.5, lineHeight: 18, color: colors.muted},
  landingError: {marginTop: 8},
}));
