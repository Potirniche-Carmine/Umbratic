/** A chat on the phone: its messages as the desktop draws them, what an agent asks, and the message box. */
import React, {memo, useCallback, useEffect, useMemo, useState} from 'react';
import {ActionSheetIOS, Image, Keyboard, Pressable, ScrollView, StyleSheet, Text, TextInput, View} from 'react-native';
import {answersAtOnce, answersOf, askDetail, askHead, askIsLong, askLine, askLines, nextUnanswered, ready, stepOf} from '../asking';
import {AppIcon} from '../AppIcon';
import {useMoreBelow} from '../AskRow';
import {Avatar} from '../Avatar';
import {Chat, type ChatLimit} from '../Chat';
import {useGitActions} from '../GitActions';
import {mono} from '../colors';
import {Icon} from '../Icon';
import {ImageLightbox} from '../ImageLightbox';
import {Markdown, SelectableText} from '../Markdown';
import type {Activity, Agent, AskQuestion, Asking, Automation, Channel, GitState, ImageAttachment, Message, Provider, Seat, Task} from '../protocol';
import {groupRuns} from '../runs';
import {joinSpeech} from '../speech';
import {pausedLine, statusWord, suggestedReply, taskName, taskThread} from '../tasks';
import {agentModelName, authorModelSummary, effortLabel, modelLabel, resolvedModel, roleLabel} from '../team';
import {themed, useTheme} from '../theme';
import type {StepsSource} from '../Work';
import {dictationHint, MicButton, spokenIn, typedIn, useDictation, type Feed} from './Dictation';
import {pickPhotos} from './native';
import {Bar, GlyphButton, TARGET} from './ui';

const NO_MESSAGES: Message[] = [];
const NO_TASKS: Task[] = [];
const NOBODY: Record<string, Activity> = {};
const MOST_PHOTOS = 4;
const noop = () => undefined;

function dmAgent(seat: Seat, name: string): Agent {
  return {...seat, handle: 'lead', role: 'lead', name};
}

export type ChatProps = {
  channel: Channel; teamAgents: Agent[]; providers: Provider[]; userName: string; suggestReplies: boolean;
  messages: Message[] | undefined; tasks: Task[] | undefined; activity: Record<string, Activity> | undefined;
  loading: boolean; hasMoreEarlier: boolean; loadingEarlier: boolean; automations: Automation[]; steps: StepsSource;
  /** Whether the computer can be reached now. */
  connected: boolean;
  error: string | null; onDismissError: () => void;
  onLoadEarlier: () => void; onSend: (body: string, images?: ImageAttachment[]) => Promise<boolean>; onStop: () => void;
  /** What a usage limit paused: whether it goes on by itself at the reset, and what has it go on after it. */
  onAutoContinue: (channelId: string, on: boolean) => void; onContinue: (channelId: string) => void;
  onAllow: (id: string, allow: boolean, answers?: Record<string, string>) => void; onOpenTask: (taskId: string) => void; onFeed?: Feed; onNewChat?: () => void;
  /** Where the chat's branch stands, for the buttons over the message box. */
  loadGit: (channelId: string) => Promise<GitState | null>;
  /** A direct chat's model, as its bar offers it: before the first message it switches this chat, after it starts a new direct chat. */
  onPickModel?: (seat: Seat) => void;
  /** Opens the searchable model picker screen for a direct chat's model. */
  onPickModelScreen?: () => void;
  /** A direct chat's effort and Fast. */
  onEffort?: (change: {effort?: string; fast?: boolean}) => void;
  /** Opens the team & settings panel for a team chat. */
  onOpenTeam?: () => void;
};

/** A direct chat's model, effort and Fast, as its bar shows them under its name: a tap changes them. */
function tuningOf(channel: Channel, providers: Provider[], {onPickModel, onEffort, onPickModelScreen}: Pick<ChatProps, 'onPickModel' | 'onEffort' | 'onPickModelScreen'>) {
  const seat = channel.kind === 'dm' ? channel.model : null;
  if (!seat) return {line: null, tune: undefined};
  const model = resolvedModel(seat, providers);
  const name = agentModelName({...seat, name: providers.find(item => item.id === seat.provider)?.agent ?? seat.provider}, providers);
  const line = [name, model?.efforts.length ? effortLabel(seat.effort) : null, seat.fast ? 'Fast' : null].filter(Boolean).join(' · ');
  const pick = (title: string, labels: string[], chosen: number, then: (index: number) => void) => {
    const options = [...labels.map((label, index) => (index === chosen ? `${label} ✓` : label)), 'Cancel'];
    ActionSheetIOS.showActionSheetWithOptions({title, options, cancelButtonIndex: options.length - 1}, index => {
      if (index < labels.length) then(index);
    });
  };
  const models = () => {
    if (onPickModelScreen) { onPickModelScreen(); return; }
    const ready = providers.filter(provider => provider.signedIn && provider.models.length)
      .flatMap(provider => provider.models.map(item => ({provider, item})));
    pick('Model', ready.map(({provider, item}) => `${provider.agent} ${modelLabel(item)}`),
      ready.findIndex(({provider, item}) => provider.id === seat.provider && item.id === model?.id),
      index => {
        const picked = ready.at(index);
        if (picked) onPickModel?.({provider: picked.provider.id, model: picked.item.id, effort: 'default', fast: false});
      });
  };
  const efforts = () => {
    const list = model?.efforts ?? [];
    pick('Effort', list.map(effortLabel), list.indexOf(seat.effort), index => {
      const picked = list.at(index);
      if (picked) onEffort?.({effort: picked});
    });
  };
  const actions: [string, () => void][] = [];
  if (onPickModel || onPickModelScreen) actions.push(['Model…', models]);
  if (onEffort && model?.efforts.length) actions.push(['Effort…', efforts]);
  if (onEffort && model?.fast) actions.push([seat.fast ? 'Turn Off Fast' : 'Turn On Fast', () => onEffort({fast: !seat.fast})]);
  if (!actions.length) return {line, tune: undefined};
  const tune = () => ActionSheetIOS.showActionSheetWithOptions(
    {title: line, options: [...actions.map(([label]) => label), 'Cancel'], cancelButtonIndex: actions.length},
    index => { actions[index]?.[1](); });
  return {line, tune};
}

export const ChatScreen = memo(function ChatScreen(props: ChatProps) {
  const {channel, providers, onOpenTask, onSend, onAutoContinue, onContinue} = props;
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
    if (task) onOpenTask(task.id);
  }, [tasks, onOpenTask]);
  const limit = useMemo<ChatLimit | null>(() => {
    const line = pausedLine(channel, providers, tasks);
    return line ? {line, auto: channel.autoContinue, over: channel.waiting === 'limit',
      onAuto: on => onAutoContinue(channel.id, on), onContinue: () => onContinue(channel.id)} : null;
  }, [channel, providers, tasks, onAutoContinue, onContinue]);
  const tuning = tuningOf(channel, providers, props);
  const rightButton = <>
    {props.onNewChat ? <GlyphButton name="plus" label={channel.kind === 'dm' ? 'New direct chat' : 'New chat'} onPress={props.onNewChat} /> : null}
    {channel.kind === 'channel' && props.onOpenTeam ? <GlyphButton name="panelRight" label="Team & settings" onPress={props.onOpenTeam} /> : null}
  </>;
  return <View style={styles.screen}>
    <Bar back title={channel.name} subtitle={tuning.line} onSubtitle={tuning.tune} subtitleLabel={tuning.line ? `${tuning.line}. Change model or effort` : undefined}
      right={rightButton} />
    <View style={styles.chat}>
      <Chat channelId={channel.id} working={channel.working} limit={limit} agents={agents} messages={messages} runs={runs} tasks={tasks}
        landing={null} providers={providers} activity={props.activity ?? NOBODY} userName={props.userName} direct={direct}
        loading={props.loading} hasMoreEarlier={props.hasMoreEarlier} loadingEarlier={props.loadingEarlier} onLoadEarlier={props.onLoadEarlier}
        steps={props.steps} onSend={onSend} onOpenThreads={noop} onOpenAgent={openAgent}
        onOpenTask={props.onOpenTask} automations={props.automations}
        queued={channel.queued} sent={channel.sent} read={channel.read} />
    </View>
    {props.error ? <Text accessibilityRole="alert" style={styles.error} onPress={props.onDismissError}>{props.error}</Text> : null}
    {channel.asking?.questions?.length
      ? <Questions key={channel.asking.id} asking={channel.asking} questions={channel.asking.questions} connected={props.connected}
        onAnswer={props.onAllow} onFeed={props.onFeed} />
      : channel.asking ? <Ask asking={channel.asking} onAnswer={props.onAllow} />
        : props.connected ? <GitRow channel={channel} load={props.loadGit} onSend={onSend} /> : null}
    <Composer key={channel.id} connected={props.connected} working={channel.working || !!channel.pausedUntil} onSend={props.onSend} onStop={props.onStop} onFeed={props.onFeed}
      suggestion={suggestedReply(channel, props.suggestReplies)} />
  </View>;
});

/** Commit and push, Create PR and Merge and push, as the desktop has them over its message box: a tap sends the model
 * their words as the person's message, and they come back once it has stopped. */
const GitRow = memo(function GitRow({channel, load, onSend}: {
  channel: Channel; load: (channelId: string) => Promise<GitState | null>; onSend: (body: string) => void;
}) {
  const styles = useStyles();
  const {actions, take} = useGitActions(channel, load, onSend);
  if (!actions.length) return null;
  return <ScrollView horizontal showsHorizontalScrollIndicator={false} keyboardShouldPersistTaps="handled" style={styles.git} contentContainerStyle={styles.gitInside}>
    {actions.map(action => <Pressable key={action.label} accessibilityRole="button" accessibilityLabel={action.label} accessibilityHint={action.tip}
      hitSlop={{top: 5, bottom: 5}} onPress={() => take(action)} style={({pressed}) => [styles.gitChip, pressed && styles.pressed]}>
      <Text numberOfLines={1} style={styles.gitLabel}>{action.label}</Text>
    </Pressable>)}
  </ScrollView>;
});

/** What an agent's CLI asks before it uses a tool: the question (expandable when long or multi-line), then Don't allow and Allow. */
const Ask = memo(function Ask({asking, onAnswer}: {asking: Asking; onAnswer: (id: string, allow: boolean) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [expanded, setExpanded] = useState(false);
  useEffect(() => { setExpanded(false); }, [asking.id]);
  const head = askHead(asking);
  const detail = askDetail(asking);
  const line = askLine(asking);
  const expandable = askIsLong(asking);
  const lines = askLines(asking);
  const below = useMoreBelow();
  const {app} = asking;
  const full = <>
    <ScrollView {...below.scroll} style={styles.askDetailScroll} contentContainerStyle={styles.askDetailInside}>
      <SelectableText style={styles.askDetailText}>{detail}</SelectableText>
    </ScrollView>
    {below.more ? <Text style={[styles.askCount, styles.askMore]}>Scroll for more</Text> : null}
  </>;
  return <View accessibilityRole="alert" style={styles.ask}>
    {app ? <>
      <Pressable accessibilityRole="button" accessibilityLabel={`${expanded ? 'Hide' : 'Show'} full command: ${line}`} accessibilityState={{expanded}}
        onPress={() => setExpanded(!expanded)} style={({pressed}) => [styles.askToggle, styles.askApp, pressed && styles.pressed]}>
        <AppIcon app={app} size={40} />
        <View style={styles.askLineFlex}>
          <Text numberOfLines={3} style={[styles.askLine, styles.askHeadText]}>{head}</Text>
          {app.command && !expanded ? <Text numberOfLines={1} ellipsizeMode="tail" style={styles.askCommand}>{app.command}</Text> : null}
        </View>
        <Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={15} color={colors.secondary} />
      </Pressable>
      {expanded ? full : null}
    </> : expanded && detail ? <>
      <Pressable accessibilityRole="button" accessibilityLabel={`Hide full command: ${head}`} accessibilityState={{expanded: true}}
        onPress={() => setExpanded(false)} style={({pressed}) => [styles.askToggle, pressed && styles.pressed]}>
        <Icon name="chevronDown" size={15} color={colors.secondary} />
        <Text numberOfLines={2} style={[styles.askLine, styles.askLineFlex, styles.askHeadText]}>{head}</Text>
        {lines ? <Text style={styles.askCount}>{lines}</Text> : null}
      </Pressable>
      {full}
    </> : expandable ? (
      <Pressable accessibilityRole="button" accessibilityLabel={`Show full command: ${line}`} accessibilityState={{expanded: false}}
        onPress={() => setExpanded(true)} style={({pressed}) => [styles.askToggle, pressed && styles.pressed]}>
        <Text numberOfLines={3} ellipsizeMode="tail" style={[styles.askLine, styles.askLineFlex]}>{line}</Text>
        {lines ? <Text style={styles.askCount}>{lines}</Text> : null}
        <Icon name="chevronRight" size={15} color={colors.secondary} />
      </Pressable>
    ) : (
      <Text style={styles.askLine}>{line}</Text>
    )}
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

/** What an agent asks the person in its own words, one question at a time: its header (tabs across the top when
 * there are several), its options as numbered rows (boxes to tick when several may be chosen), and last a field for
 * their own answer, typed or said. One tap answers the one question; with several, a choice moves on to the next one
 * still open and Send sends them all. The X dismisses it. */
const Questions = memo(function Questions({asking, questions, connected, onAnswer, onFeed}: {
  asking: Asking; questions: AskQuestion[]; connected: boolean;
  onAnswer: (id: string, allow: boolean, answers?: Record<string, string>) => void; onFeed?: Feed;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [chosen, setChosen] = useState<Record<number, string[]>>({});
  // What the person wrote under each question, which counts as its Other answer while it is not empty.
  const [other, setOther] = useState<Record<number, string>>({});
  const [at, setAt] = useState(0);
  const [busy, setBusy] = useState(false);
  const question = questions.at(at);
  const firstQuestion = questions.at(0);
  // What is written replaces a single choice, and comes after the chosen ones where several may be chosen.
  const write = (index: number, next: (before: string) => string) => {
    setOther(current => ({...current, [index]: next(current[index] ?? '')}));
    if (!questions.at(index)?.multiSelect) setChosen(current => ({...current, [index]: []}));
  };
  const dictation = useDictation(onFeed, connected, said => write(at, before => joinSpeech(before.trimEnd(), said)));
  if (!question || !firstQuestion) return null;
  const multi = question.multiSelect;
  const written = other[at] ?? '';
  const answered = (index: number) => {
    const item = questions.at(index);
    return item ? ready([item], {0: chosen[index] ?? []}, {0: other[index] ?? ''}) : false;
  };
  const send = (picked: Record<number, string[]>, typed: Record<number, string>) => {
    if (busy || !ready(questions, picked, typed)) return;
    setBusy(true);
    onAnswer(asking.id, true, answersOf(questions, picked, typed));
  };
  const moveOn = (picked: Record<number, string[]>, typed: Record<number, string>) => {
    const next = nextUnanswered(questions, picked, typed, at);
    if (next !== null && next !== at) setAt(next);
  };
  const pick = (label: string) => {
    const current = chosen[at] ?? [];
    const picked = {...chosen, [at]: multi ? (current.includes(label) ? current.filter(item => item !== label) : [...current, label]) : [label]};
    const typed = multi ? other : {...other, [at]: ''};
    setChosen(picked);
    setOther(typed);
    if (multi) return;
    if (answersAtOnce(questions)) send(picked, typed);
    else moveOn(picked, typed);
  };
  const submit = () => {
    if (ready(questions, chosen, other)) send(chosen, other);
    else if (answered(at)) moveOn(chosen, other);
  };
  const several = questions.length > 1;
  const step = stepOf(questions.map((_, index) => answered(index)), at);
  const pill = (label: string, current: boolean, done: boolean) =>
    <View style={[styles.pill, {backgroundColor: current ? colors.ink : colors.fill}]}>
      {done ? <Icon name="check" size={13} color={current ? colors.onInk : colors.secondary} /> : null}
      <Text numberOfLines={1} style={[styles.pillLabel, {color: current ? colors.onInk : colors.secondary}]}>{label}</Text>
    </View>;
  const head = several
    ? <ScrollView horizontal showsHorizontalScrollIndicator={false} style={styles.head} contentContainerStyle={styles.tabs}>
      {questions.map((item, index) => {
        const label = item.header || `Question ${index + 1}`;
        const done = answered(index);
        return <Pressable key={index} accessibilityRole="tab" accessibilityLabel={done ? `${label}, answered` : label}
          accessibilityState={{selected: index === at}} onPress={() => setAt(index)} style={({pressed}) => [styles.tab, pressed && styles.pressed]}>
          {pill(label, index === at, done)}
        </Pressable>;
      })}
    </ScrollView>
    : question.header ? <View style={[styles.head, styles.tab]}>{pill(question.header, false, false)}</View> : null;
  const title = <Text style={[styles.question, !head && styles.titleBeside]}>{question.question}</Text>;
  const mark = (on: boolean, number: number) => multi
    ? <View style={[styles.tick, on ? {backgroundColor: colors.ink, borderColor: colors.ink} : {borderColor: colors.faint}]}>
      {on ? <Icon name="check" size={14} color={colors.onInk} /> : null}
    </View>
    : <View style={[styles.number, {backgroundColor: on ? colors.ink : colors.tag}]}>
      <Text style={[styles.numberLabel, {color: on ? colors.onInk : colors.tagText}]}>{number}</Text>
    </View>;
  const chosenAt = at in chosen ? chosen[at] : undefined;
  return <View accessibilityRole="alert" style={styles.questions}>
    <View style={styles.top}>
      {head ?? title}
      <GlyphButton name="close" label={`Dismiss: ${firstQuestion.question}`} size={16} color={colors.muted} disabled={busy}
        onPress={() => { setBusy(true); onAnswer(asking.id, false); }} />
    </View>
    <ScrollView style={styles.body} contentContainerStyle={styles.bodyInside} keyboardShouldPersistTaps="handled">
      {head ? title : null}
      {question.options.map((item, index) => {
        const on = Boolean(chosenAt?.includes(item.label));
        return <Pressable key={item.label} accessibilityRole={multi ? 'checkbox' : 'button'}
          accessibilityLabel={item.description ? `${item.label}, ${item.description}` : item.label}
          accessibilityState={multi ? {checked: on, disabled: busy} : {selected: on, disabled: busy}} disabled={busy} onPress={() => pick(item.label)}
          style={({pressed}) => [styles.option, (on || pressed) && {backgroundColor: colors.fill}]}>
          {mark(on, index + 1)}
          <View style={styles.optionText}>
            <Text style={styles.optionLabel}>{item.label}</Text>
            {item.description ? <Text style={styles.optionNote}>{item.description}</Text> : null}
          </View>
          {on && !multi ? <Icon name="check" size={18} color={colors.text} /> : null}
        </Pressable>;
      })}
      <View style={[styles.option, !!written.trim() && {backgroundColor: colors.fill}]}>
        {mark(!!written.trim(), question.options.length + 1)}
        <View style={styles.own}>
          <TextInput editable={!busy} value={spokenIn(dictation, written)} onSubmitEditing={submit}
            onChangeText={next => typedIn(dictation, written, next, text => write(at, () => text))}
            placeholder={dictationHint(dictation, 'Type something…')} placeholderTextColor={colors.placeholder}
            returnKeyType={step.label === 'Next' ? 'next' : 'send'} accessibilityLabel={`Your own answer: ${question.question}`}
            style={[styles.ownField, !!dictation.heard && {color: colors.placeholder}]} />
          {dictation.available ? <MicButton dictation={dictation} /> : null}
        </View>
      </View>
      {dictation.error ? <Text accessibilityRole="alert" style={styles.micError} onPress={dictation.clearError}>{dictation.error}</Text> : null}
    </ScrollView>
    {!answersAtOnce(questions) || written.trim() ? <Pressable accessibilityRole="button" accessibilityLabel={step.label === 'Next' ? 'Next unanswered question' : `Send answers: ${firstQuestion.question}`}
      accessibilityState={{disabled: busy || !step.on}} disabled={busy || !step.on} onPress={submit}
      style={({pressed}) => [styles.sendAll, {backgroundColor: colors.ink}, (busy || !step.on) && styles.off, pressed && styles.pressed]}>
      <Text style={[styles.askLabel, {color: colors.onInk}]}>{step.label}</Text>
    </Pressable> : null}
  </View>;
});

/** The message box: photos, the text, and Send, or Stop while the agents work and nothing is written. Both wait for the
 * computer, so what is written stays in the box until it can be sent, and comes back when it is not taken. */
const Composer = memo(function Composer({connected, working, suggestion, onSend, onStop, onFeed}: {
  connected: boolean; working: boolean; onSend: (body: string, images?: ImageAttachment[]) => Promise<boolean>; onStop: () => void;
  onFeed?: Feed;
  /** The person's likely next message, in grey while the box is empty: Send sends it, a space puts it in the box. */
  suggestion: string | null;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [text, setText] = useState('');
  const [photos, setPhotos] = useState<ImageAttachment[]>([]);
  const [previewUri, setPreviewUri] = useState<string | null>(null);
  const dictation = useDictation(onFeed, connected, said => setText(before => joinSpeech(before.trimEnd(), said)));
  // One answered, by sending it or anything else, is not offered again while the chat has yet to say it is over.
  const [answered, setAnswered] = useState<string | null>(null);
  useEffect(() => { if (!suggestion) setAnswered(null); }, [suggestion]);
  useEffect(() => {
    if (previewUri && !photos.some(photo => photo.uri === previewUri)) setPreviewUri(null);
  }, [photos, previewUri]);
  const suggested = connected && suggestion !== answered && !text && !photos.length && dictation.state === 'idle' ? suggestion : null;
  const empty = !text.trim() && !photos.length && !suggested;
  const send = () => {
    if (empty) return;
    const body = text.trim() || (photos.length ? '' : suggested ?? '');
    setAnswered(suggestion);
    setText('');
    setPhotos([]);
    setPreviewUri(null);
    void onSend(body, photos.length ? photos : undefined).then(taken => {
      if (taken) return;
      setText(since => (body && since.trim() ? `${body}\n${since}` : body || since));
      setPhotos(since => [...photos, ...since].slice(0, MOST_PHOTOS));
    });
  };
  const openPreview = (uri: string) => {
    Keyboard.dismiss();
    setPreviewUri(uri);
  };
  const closePreview = () => setPreviewUri(null);
  const addPhotos = () => {
    pickPhotos(MOST_PHOTOS - photos.length).then(picked => {
      if (picked.length) setPhotos(current => [...current, ...picked].slice(0, MOST_PHOTOS));
    }, () => undefined);
  };
  const stop = working && empty;
  const off = !connected || (!stop && empty);
  return <View style={styles.composer}>
    {dictation.error ? <Text accessibilityRole="alert" style={styles.micError} onPress={dictation.clearError}>{dictation.error}</Text> : null}
    {photos.length ? <ScrollView horizontal showsHorizontalScrollIndicator={false} keyboardShouldPersistTaps="handled" contentContainerStyle={styles.photos}>
      {photos.map((photo, index) => <View key={index}>
        <Pressable accessibilityRole="button" accessibilityLabel="View photo" onPress={() => openPreview(photo.uri)}
          style={({pressed}) => pressed && styles.pressed}>
          <Image source={{uri: photo.uri}} style={styles.photo} accessibilityLabel="Photo" />
        </Pressable>
        <Pressable accessibilityRole="button" accessibilityLabel="Remove photo" hitSlop={10}
          onPress={() => setPhotos(current => current.filter((_, at) => at !== index))} style={styles.remove}>
          <Icon name="close" size={12} color={colors.onInk} />
        </Pressable>
      </View>)}
    </ScrollView> : null}
    <View style={styles.box}>
      <GlyphButton name="plus" label="Add photos" size={22} color={colors.muted} disabled={photos.length >= MOST_PHOTOS} onPress={addPhotos} />
      <TextInput value={spokenIn(dictation, text)} onChangeText={next => (suggested && next === ' ' ? setText(suggested) : typedIn(dictation, text, next, setText))} multiline
        placeholder={dictationHint(dictation, suggested ?? 'Message')} placeholderTextColor={colors.placeholder}
        style={[styles.field, !!dictation.heard && {color: colors.placeholder}]} accessibilityLabel="Message" />
      {dictation.available ? <View style={styles.micAt}><MicButton dictation={dictation} /></View> : null}
      <Pressable accessibilityRole="button" accessibilityLabel={stop ? 'Stop' : 'Send'} disabled={off}
        onPress={stop ? onStop : send} style={({pressed}) => [styles.send, {backgroundColor: off ? colors.fill : colors.ink}, pressed && styles.pressed]}>
        {stop ? <View style={[styles.stop, {backgroundColor: off ? colors.faint : colors.onInk}]} /> : <Icon name="arrowUp" size={18} color={off ? colors.faint : colors.onInk} />}
      </Pressable>
    </View>
    {previewUri ? <ImageLightbox uri={previewUri} onClose={closePreview} /> : null}
  </View>;
});

/** A task: what the lead asked, where it stands, its thread, and what it changed. */
export const TaskScreen = memo(function TaskScreen({task, messages, agents, providers, onDiff}: {
  task: Task; messages: Message[] | undefined; agents: Agent[]; providers: Provider[];
  onDiff: () => Promise<string>;
}) {
  const styles = useStyles();
  const thread = taskThread(messages ?? NO_MESSAGES, task.id);
  const [diff, setDiff] = useState<string | null>(null);
  const showDiff = () => { onDiff().then(setDiff, cause => setDiff(cause instanceof Error ? cause.message : String(cause))); };
  return <View style={styles.screen}>
    <Bar back title={taskName(task)} subtitle={`${roleLabel(task.handle)} · ${statusWord(task.status)}`} />
    <ScrollView contentContainerStyle={styles.task}>
      <SelectableText style={styles.taskTitle}>{task.title}</SelectableText>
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
        : <ScrollView horizontal style={styles.diff} contentContainerStyle={styles.diffInside}><SelectableText style={styles.diffText}>{diff}</SelectableText></ScrollView>) : null}
    </ScrollView>
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  screen: {flex: 1, backgroundColor: colors.bg},
  chat: {flex: 1, marginHorizontal: -14},
  pressed: {opacity: 0.6},
  error: {marginHorizontal: 12, marginBottom: 6, padding: 10, borderRadius: 10, overflow: 'hidden', backgroundColor: colors.dangerTint, color: colors.danger, fontSize: 15},
  ask: {marginHorizontal: 12, marginBottom: 8, padding: 12, gap: 10, borderRadius: 14, backgroundColor: colors.panel, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  askToggle: {flexDirection: 'row', alignItems: 'center', gap: 6},
  askApp: {gap: 12},
  askCommand: {fontFamily: mono, fontSize: 12, color: colors.secondary},
  askLine: {fontSize: 15, color: colors.text},
  askLineFlex: {flex: 1},
  askCount: {flexShrink: 0, fontSize: 13, color: colors.secondary},
  askMore: {textAlign: 'center'},
  askHeadText: {fontWeight: '500'},
  askDetailScroll: {maxHeight: 220, borderRadius: 10, backgroundColor: colors.code},
  askDetailInside: {padding: 10},
  askDetailText: {fontFamily: mono, fontSize: 13, lineHeight: 18, color: colors.text},
  askButtons: {flexDirection: 'row', gap: 8},
  askButton: {flex: 1, minHeight: TARGET, borderRadius: 10, alignItems: 'center', justifyContent: 'center', paddingHorizontal: 12},
  askLabel: {fontSize: 16, fontWeight: '600'},
  questions: {maxHeight: '70%', marginHorizontal: 12, marginBottom: 8, paddingHorizontal: 10, paddingTop: 2, paddingBottom: 10, gap: 4,
    borderRadius: 16, backgroundColor: colors.panel, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  top: {flexDirection: 'row', alignItems: 'flex-start', marginRight: -6},
  head: {flex: 1},
  tabs: {gap: 6, paddingRight: 6},
  tab: {minHeight: TARGET, justifyContent: 'center', alignItems: 'flex-start'},
  pill: {height: 28, flexDirection: 'row', alignItems: 'center', gap: 4, paddingHorizontal: 11, borderRadius: 14},
  pillLabel: {fontSize: 13, fontWeight: '600', maxWidth: 160},
  question: {fontSize: 17, fontWeight: '500', color: colors.text, paddingHorizontal: 4, paddingBottom: 6},
  titleBeside: {flex: 1, paddingTop: 11},
  body: {flexGrow: 0, flexShrink: 1},
  bodyInside: {gap: 2},
  option: {minHeight: TARGET, flexDirection: 'row', alignItems: 'center', gap: 12, paddingHorizontal: 8, paddingVertical: 8, borderRadius: 12},
  number: {width: 24, height: 24, borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
  numberLabel: {fontSize: 13, fontWeight: '600'},
  tick: {width: 22, height: 22, borderRadius: 6, borderWidth: 1.5, alignItems: 'center', justifyContent: 'center'},
  optionText: {flex: 1, gap: 2},
  optionLabel: {fontSize: 16, fontWeight: '500', color: colors.text},
  optionNote: {fontSize: 14, color: colors.secondary},
  own: {flex: 1, minHeight: TARGET, flexDirection: 'row', alignItems: 'center', paddingLeft: 12, paddingRight: 4, borderRadius: 10,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, backgroundColor: colors.composer},
  ownField: {flex: 1, minHeight: TARGET, paddingVertical: 10, fontSize: 16, color: colors.text},
  sendAll: {minHeight: TARGET, marginTop: 6, borderRadius: 10, alignItems: 'center', justifyContent: 'center', paddingHorizontal: 12},
  off: {opacity: 0.45},
  git: {flexGrow: 0},
  gitInside: {gap: 8, paddingHorizontal: 12, paddingBottom: 8},
  gitChip: {height: 34, justifyContent: 'center', paddingHorizontal: 14, borderRadius: 17, backgroundColor: colors.raised,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  gitLabel: {fontSize: 14, fontWeight: '500', color: colors.secondary},
  composer: {paddingHorizontal: 10, paddingTop: 6, paddingBottom: 8, borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: colors.hairline, backgroundColor: colors.bg},
  photos: {gap: 8, paddingHorizontal: 4, paddingBottom: 8},
  photo: {width: 64, height: 64, borderRadius: 10, backgroundColor: colors.fill},
  remove: {position: 'absolute', top: 4, right: 4, width: 20, height: 20, borderRadius: 10, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.ink},
  box: {flexDirection: 'row', alignItems: 'flex-end', gap: 4, borderRadius: 22, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, backgroundColor: colors.composer, paddingRight: 4},
  field: {flex: 1, minHeight: TARGET, maxHeight: 160, paddingTop: 12, paddingBottom: 12, fontSize: 17, color: colors.text},
  micError: {marginBottom: 6, fontSize: 13, color: colors.danger, paddingHorizontal: 4},
  micAt: {marginBottom: 4},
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
