/** A chat on the phone: its messages as the desktop draws them, what an agent asks, and the message box. */
import React, {memo, useCallback, useEffect, useMemo, useState} from 'react';
import {ActivityIndicator, Image, Pressable, ScrollView, StyleSheet, Text, TextInput, View} from 'react-native';
import {answersAtOnce, answersOf, askLine, ready} from '../asking';
import {Avatar} from '../Avatar';
import {Chat} from '../Chat';
import {mono} from '../colors';
import {Icon} from '../Icon';
import {Markdown} from '../Markdown';
import type {Activity, Agent, AskQuestion, Asking, Automation, Channel, ImageAttachment, Message, Provider, Seat, Task} from '../protocol';
import {groupRuns} from '../runs';
import {statusWord, taskName, taskThread} from '../tasks';
import {authorModelSummary, roleLabel} from '../team';
import {themed, useTheme} from '../theme';
import type {StepsSource} from '../Work';
import {canRecord, cancelRecording, pickPhotos, startRecording, stopRecording} from './native';
import {Bar, GlyphButton, TARGET} from './ui';

const NO_MESSAGES: Message[] = [];
const NO_TASKS: Task[] = [];
const NOBODY: Record<string, Activity> = {};
const MOST_PHOTOS = 4;

function dmAgent(seat: Seat, name: string): Agent {
  return {...seat, handle: 'lead', role: 'lead', name, auto: false};
}

export type ChatProps = {
  channel: Channel; teamAgents: Agent[]; providers: Provider[]; userName: string;
  messages: Message[] | undefined; tasks: Task[] | undefined; activity: Record<string, Activity> | undefined;
  loading: boolean; hasMoreEarlier: boolean; loadingEarlier: boolean; automations: Automation[]; steps: StepsSource;
  /** Whether the computer can be reached now. */
  connected: boolean;
  error: string | null; onDismissError: () => void;
  onLoadEarlier: () => void; onSend: (body: string, images?: ImageAttachment[]) => void; onStop: () => void;
  onAllow: (id: string, allow: boolean, answers?: Record<string, string>) => void; onOpenTask: (taskId: string) => void; onTranscribe?: (audio: string) => Promise<string>; onNewChat?: () => void;
};

export const ChatScreen = memo(function ChatScreen(props: ChatProps) {
  const {channel, providers} = props;
  const styles = useStyles();
  const messages = props.messages ?? NO_MESSAGES;
  const tasks = props.tasks ?? NO_TASKS;
  const runs = useMemo(() => groupRuns(messages), [messages]);
  const direct = channel.kind === 'dm' && !!channel.model;
  const agents = useMemo(() => (channel.kind === 'dm' && channel.model
    ? [dmAgent(channel.model, providers.find(item => item.id === channel.model?.provider)?.agent ?? channel.model.provider)]
    : props.teamAgents), [channel.kind, channel.model, providers, props.teamAgents]);
  // A worker's name opens its task, when it has one.
  const openAgent = useCallback((handle: string) => {
    const task = [...tasks].reverse().find(item => item.handle === handle);
    if (task) props.onOpenTask(task.id);
  }, [tasks, props.onOpenTask]);
  const sendText = useCallback((body: string) => props.onSend(body), [props.onSend]);
  const noop = useCallback(() => undefined, []);
  return <View style={styles.screen}>
    <Bar back title={channel.name}
      right={props.onNewChat ? <GlyphButton name="plus" label="New chat" onPress={props.onNewChat} /> : null} />
    <View style={styles.chat}>
      <Chat channelId={channel.id} working={channel.working} agents={agents} messages={messages} runs={runs} tasks={tasks}
        landing={null} providers={providers} activity={props.activity ?? NOBODY} userName={props.userName} direct={direct}
        loading={props.loading} hasMoreEarlier={props.hasMoreEarlier} loadingEarlier={props.loadingEarlier} onLoadEarlier={props.onLoadEarlier}
        steps={direct ? props.steps : undefined} onSend={sendText} onOpenThreads={noop} onOpenAgent={openAgent}
        onOpenTask={props.onOpenTask} automations={props.automations}
        queued={channel.queued} sent={channel.sent} read={channel.read} />
    </View>
    {props.error ? <Text accessibilityRole="alert" style={styles.error} onPress={props.onDismissError}>{props.error}</Text> : null}
    {channel.asking?.questions?.length
      ? <Questions key={channel.asking.id} asking={channel.asking} questions={channel.asking.questions} onAnswer={props.onAllow} />
      : channel.asking ? <Ask asking={channel.asking} onAnswer={props.onAllow} /> : null}
    <Composer key={channel.id} connected={props.connected} working={channel.working || !!channel.pausedUntil} onSend={props.onSend} onStop={props.onStop} onTranscribe={props.onTranscribe} />
  </View>;
});

/** What an agent's CLI asks before it uses a tool: the question, then Don't allow and Allow. */
const Ask = memo(function Ask({asking, onAnswer}: {asking: Asking; onAnswer: (id: string, allow: boolean) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const line = askLine(asking);
  return <View accessibilityRole="alert" style={styles.ask}>
    <Text style={styles.askLine}>{line}</Text>
    <View style={styles.askButtons}>
      <Pressable accessibilityRole="button" accessibilityLabel={`Don't allow: ${line}`} onPress={() => onAnswer(asking.id, false)}
        style={({pressed}) => [styles.askButton, {backgroundColor: colors.fill}, pressed && styles.pressed]}>
        <Text style={[styles.askLabel, {color: colors.text}]}>Don't allow</Text>
      </Pressable>
      <Pressable accessibilityRole="button" accessibilityLabel={`Allow: ${line}`} onPress={() => onAnswer(asking.id, true)}
        style={({pressed}) => [styles.askButton, {backgroundColor: colors.ink}, pressed && styles.pressed]}>
        <Text style={[styles.askLabel, {color: colors.onInk}]}>Allow</Text>
      </Pressable>
    </View>
  </View>;
});

/** What an agent asks the person in its own words: each question's options, Other for their own answer, and Send
 * unless one tap on the one question answers it. The X dismisses it. */
const Questions = memo(function Questions({asking, questions, onAnswer}: {
  asking: Asking; questions: AskQuestion[]; onAnswer: (id: string, allow: boolean, answers?: Record<string, string>) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [chosen, setChosen] = useState<Record<number, string[]>>({});
  // A question's Other field is open while it has an entry here.
  const [other, setOther] = useState<Record<number, string>>({});
  const [busy, setBusy] = useState(false);
  const atOnce = answersAtOnce(questions);
  const send = (picked: Record<number, string[]>, written: Record<number, string>) => {
    if (busy || !ready(questions, picked, written)) return;
    setBusy(true);
    onAnswer(asking.id, true, answersOf(questions, picked, written));
  };
  const close = (index: number) => { const next = {...other}; delete next[index]; return next; };
  const pick = (index: number, label: string) => {
    const multi = questions[index].multiSelect;
    const current = chosen[index] ?? [];
    const next = {...chosen, [index]: multi ? (current.includes(label) ? current.filter(item => item !== label) : [...current, label]) : [label]};
    const written = multi ? other : close(index);
    setChosen(next);
    setOther(written);
    if (atOnce) send(next, written);
  };
  const toggleOther = (index: number) => {
    if (index in other) { setOther(close(index)); return; }
    setOther({...other, [index]: ''});
    if (!questions[index].multiSelect) setChosen({...chosen, [index]: []});
  };
  const option = (index: number, label: string, selected: boolean, onPress: () => void) =>
    <Pressable key={label} accessibilityRole="button" accessibilityLabel={`${label}: ${questions[index].question}`} accessibilityState={{selected, disabled: busy}}
      disabled={busy} onPress={onPress} style={({pressed}) => [styles.option, {backgroundColor: selected ? colors.ink : colors.fill}, pressed && styles.pressed]}>
      <Text style={[styles.optionLabel, {color: selected ? colors.onInk : colors.text}]}>{label}</Text>
    </Pressable>;
  return <View accessibilityRole="alert" style={styles.ask}>
    <View style={styles.dismiss}>
      <GlyphButton name="close" label={`Dismiss: ${questions[0].question}`} size={16} color={colors.muted} disabled={busy}
        onPress={() => { setBusy(true); onAnswer(asking.id, false); }} />
    </View>
    {questions.map((question, index) => <View key={index} style={styles.questionBlock}>
      {question.header ? <Text style={[styles.questionHeader, index === 0 && styles.clearsX]}>{question.header}</Text> : null}
      <Text style={[styles.askLine, index === 0 && !question.header && styles.clearsX]}>{question.question}</Text>
      {question.options.map(item => option(index, item.label, !!chosen[index]?.includes(item.label), () => pick(index, item.label)))}
      {option(index, 'Other\u2026', index in other, () => toggleOther(index))}
      {index in other ? <TextInput autoFocus editable={!busy} value={other[index]} placeholder="Your answer" placeholderTextColor={colors.faint}
        accessibilityLabel={`Your answer: ${question.question}`} returnKeyType="send" onChangeText={text => setOther({...other, [index]: text})}
        onSubmitEditing={() => send(chosen, other)} style={styles.otherField} /> : null}
    </View>)}
    {!atOnce || Object.keys(other).length ? <Pressable accessibilityRole="button" accessibilityLabel={`Send answers: ${questions[0].question}`}
      accessibilityState={{disabled: busy || !ready(questions, chosen, other)}} disabled={busy || !ready(questions, chosen, other)} onPress={() => send(chosen, other)}
      style={({pressed}) => [styles.askButton, {backgroundColor: colors.ink}, (busy || !ready(questions, chosen, other)) && styles.micDisabled, pressed && styles.pressed]}>
      <Text style={[styles.askLabel, {color: colors.onInk}]}>Send</Text>
    </Pressable> : null}
  </View>;
});

/** The message box: photos, the text, and Send, or Stop while the agents work and nothing is written. Both wait for the
 * computer, so what is written stays in the box until it can be sent. */
const Composer = memo(function Composer({connected, working, onSend, onStop, onTranscribe}: {
  connected: boolean; working: boolean; onSend: (body: string, images?: ImageAttachment[]) => void; onStop: () => void;
  onTranscribe?: (audio: string) => Promise<string>;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [text, setText] = useState('');
  const [photos, setPhotos] = useState<ImageAttachment[]>([]);
  const [micState, setMicState] = useState<'idle' | 'recording' | 'transcribing'>('idle');
  const [micError, setMicError] = useState<string | null>(null);
  useEffect(() => () => { void cancelRecording(); }, []);
  const empty = !text.trim() && !photos.length;
  const send = () => {
    if (empty) return;
    onSend(text.trim(), photos.length ? photos : undefined);
    setText('');
    setPhotos([]);
  };
  const addPhotos = () => {
    pickPhotos(MOST_PHOTOS - photos.length).then(picked => {
      if (picked.length) setPhotos(current => [...current, ...picked].slice(0, MOST_PHOTOS));
    }, () => undefined);
  };
  const toggleMic = () => {
    if (!onTranscribe || !connected || micState === 'transcribing') return;
    setMicError(null);
    if (micState === 'idle') {
      startRecording().then(() => setMicState('recording'), cause => setMicError(cause instanceof Error ? cause.message : String(cause)));
      return;
    }
    setMicState('transcribing');
    stopRecording()
      .then(audio => {
        if (!audio) return '';
        return onTranscribe(audio);
      })
      .then(said => {
        const clean = said.trim();
        if (clean) setText(prev => (prev.trim() ? `${prev.trimEnd()} ${clean}` : clean));
        setMicState('idle');
      }, cause => {
        setMicError(cause instanceof Error ? cause.message : String(cause));
        setMicState('idle');
      });
  };
  const stop = working && empty;
  const off = !connected || (!stop && empty);
  return <View style={styles.composer}>
    {micError ? <Text accessibilityRole="alert" style={styles.micError} onPress={() => setMicError(null)}>{micError}</Text> : null}
    {photos.length ? <ScrollView horizontal showsHorizontalScrollIndicator={false} contentContainerStyle={styles.photos}>
      {photos.map((photo, index) => <View key={index}>
        <Image source={{uri: photo.uri}} style={styles.photo} accessibilityLabel="Photo" />
        <Pressable accessibilityRole="button" accessibilityLabel="Remove photo" hitSlop={10}
          onPress={() => setPhotos(current => current.filter((_, at) => at !== index))} style={styles.remove}>
          <Icon name="close" size={12} color={colors.onInk} />
        </Pressable>
      </View>)}
    </ScrollView> : null}
    <View style={styles.box}>
      <GlyphButton name="plus" label="Add photos" size={22} color={colors.muted} disabled={photos.length >= MOST_PHOTOS} onPress={addPhotos} />
      <TextInput value={text} onChangeText={setText} multiline
        placeholder={micState === 'transcribing' ? 'Transcribing…' : micState === 'recording' ? 'Listening…' : 'Message'}
        placeholderTextColor={colors.placeholder} style={styles.field} accessibilityLabel="Message" />
      {canRecord && onTranscribe ? (
        <Pressable accessibilityRole="button"
          accessibilityLabel={micState === 'recording' ? 'Stop dictation' : micState === 'transcribing' ? 'Transcribing dictation' : 'Dictate'}
          disabled={!connected || micState === 'transcribing'} onPress={toggleMic}
          style={({pressed}) => [styles.micBtn, micState === 'recording' && {backgroundColor: colors.ink}, (!connected || micState === 'transcribing') && styles.micDisabled, pressed && styles.pressed]}>
          {micState === 'transcribing'
            ? <ActivityIndicator size="small" color={colors.secondary} />
            : <Icon name="mic" size={19} color={micState === 'recording' ? colors.onInk : colors.muted} />}
        </Pressable>
      ) : null}
      <Pressable accessibilityRole="button" accessibilityLabel={stop ? 'Stop' : 'Send'} disabled={off}
        onPress={stop ? onStop : send} style={({pressed}) => [styles.send, {backgroundColor: off ? colors.fill : colors.ink}, pressed && styles.pressed]}>
        {stop ? <View style={[styles.stop, {backgroundColor: off ? colors.faint : colors.onInk}]} /> : <Icon name="arrowUp" size={18} color={off ? colors.faint : colors.onInk} />}
      </Pressable>
    </View>
  </View>;
});

/** A task: what the lead asked, where it stands, its thread, and what it changed. */
export const TaskScreen = memo(function TaskScreen({task, messages, agents, providers, onDiff}: {
  task: Task; messages: Message[] | undefined; agents: Agent[]; providers: Provider[];
  onDiff: () => Promise<string>;
}) {
  const styles = useStyles();
  const thread = useMemo(() => taskThread(messages ?? NO_MESSAGES, task.id), [messages, task.id]);
  const [diff, setDiff] = useState<string | null>(null);
  const showDiff = () => { onDiff().then(setDiff, cause => setDiff(cause instanceof Error ? cause.message : String(cause))); };
  return <View style={styles.screen}>
    <Bar back title={taskName(task)} subtitle={`${roleLabel(task.handle)} · ${statusWord(task.status)}`} />
    <ScrollView contentContainerStyle={styles.task}>
      <Text style={styles.taskTitle}>{task.title}</Text>
      {thread.map(message => <View key={message.id} style={styles.entry}>
        <View style={styles.entryHead}>
          <Avatar provider={message.author?.provider ?? null} size={22} />
          <Text numberOfLines={1} style={styles.entryName}>
            {message.author ? `${roleLabel(message.from)} · ${authorModelSummary(message.author, message.from, agents, providers)}` : 'You'}
          </Text>
        </View>
        <Markdown body={message.body} />
      </View>)}
      {task.landing ? (diff === null
        ? <Pressable accessibilityRole="button" onPress={showDiff} style={({pressed}) => [styles.changes, pressed && styles.pressed]}>
          <Text style={styles.changesLabel}>Changes</Text>
        </Pressable>
        : <ScrollView horizontal style={styles.diff} contentContainerStyle={styles.diffInside}><Text selectable style={styles.diffText}>{diff}</Text></ScrollView>) : null}
    </ScrollView>
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  screen: {flex: 1, backgroundColor: colors.bg},
  chat: {flex: 1, marginHorizontal: -14},
  pressed: {opacity: 0.6},
  error: {marginHorizontal: 12, marginBottom: 6, padding: 10, borderRadius: 10, overflow: 'hidden', backgroundColor: colors.dangerTint, color: colors.danger, fontSize: 15},
  ask: {marginHorizontal: 12, marginBottom: 8, padding: 12, gap: 10, borderRadius: 14, backgroundColor: colors.panel, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  askLine: {fontSize: 15, color: colors.text},
  askButtons: {flexDirection: 'row', gap: 8},
  askButton: {flex: 1, minHeight: TARGET, borderRadius: 10, alignItems: 'center', justifyContent: 'center', paddingHorizontal: 12},
  askLabel: {fontSize: 16, fontWeight: '600'},
  dismiss: {position: 'absolute', top: 2, right: 2, zIndex: 1},
  clearsX: {marginRight: 32},
  questionBlock: {gap: 8},
  questionHeader: {fontSize: 13, fontWeight: '500', color: colors.muted},
  option: {minHeight: TARGET, borderRadius: 10, justifyContent: 'center', paddingHorizontal: 14, paddingVertical: 10},
  optionLabel: {fontSize: 16, fontWeight: '500'},
  otherField: {minHeight: TARGET, borderRadius: 10, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, backgroundColor: colors.composer,
    paddingHorizontal: 12, fontSize: 17, color: colors.text},
  composer: {paddingHorizontal: 10, paddingTop: 6, paddingBottom: 8, borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: colors.hairline, backgroundColor: colors.bg},
  photos: {gap: 8, paddingHorizontal: 4, paddingBottom: 8},
  photo: {width: 64, height: 64, borderRadius: 10, backgroundColor: colors.fill},
  remove: {position: 'absolute', top: 4, right: 4, width: 20, height: 20, borderRadius: 10, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.ink},
  box: {flexDirection: 'row', alignItems: 'flex-end', gap: 4, borderRadius: 22, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, backgroundColor: colors.composer, paddingRight: 4},
  field: {flex: 1, minHeight: TARGET, maxHeight: 160, paddingTop: 12, paddingBottom: 12, fontSize: 17, color: colors.text},
  micError: {marginBottom: 6, fontSize: 13, color: colors.danger, paddingHorizontal: 4},
  micBtn: {width: 36, height: 36, borderRadius: 18, alignItems: 'center', justifyContent: 'center', marginBottom: 4},
  micDisabled: {opacity: 0.45},
  send: {width: 36, height: 36, borderRadius: 18, alignItems: 'center', justifyContent: 'center', marginBottom: 4},
  stop: {width: 12, height: 12, borderRadius: 2},
  task: {padding: 16, gap: 18, paddingBottom: 40},
  taskTitle: {fontSize: 20, fontWeight: '600', color: colors.text},
  entry: {gap: 6},
  entryHead: {flexDirection: 'row', alignItems: 'center', gap: 8},
  entryName: {flex: 1, fontSize: 13, color: colors.muted},
  changes: {alignSelf: 'flex-start', minHeight: TARGET, justifyContent: 'center', paddingHorizontal: 16, borderRadius: 10, backgroundColor: colors.fill},
  changesLabel: {fontSize: 16, fontWeight: '600', color: colors.text},
  diff: {flexGrow: 0, borderRadius: 10, backgroundColor: colors.code},
  diffInside: {padding: 12},
  diffText: {fontFamily: mono, fontSize: 12, color: colors.text},
}));
