import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {since} from './attention';
import {Avatar, CircleFill} from './Avatar';
import {FACE, GUTTER, Line, Pulse, TaskStatusMark, TEXT_WIDTH, useNow} from './ChatChrome';
import {Hoverable} from './controls';
import {copyText, hoverProps, ios, isScrolling} from './host';
import {Icon} from './Icon';
import {speedWords} from './localModels';
import {Markdown} from './Markdown';
import type {Activity, Agent, Author, Message, MessageImage, Provider, Task} from './protocol';
import {InlineQuestionCard} from './QuestionCard';
import {answeredOf, dmLive, dmTurn, groupRuns, matchQuestionAnswers, modelStarts, questionsOf, stepAfter, stepsBetween, took, type Mark, type Run} from './runs';
import {automationRun, scheduledBy} from './schedules';
import {repliesLabel, taskStatusLabel, workingWho} from './tasks';
import {agentModelName, authorModelSummary, roleLabel} from './team';
import {themed, useTheme} from './theme';
import {KeptThumb, MESSAGE_PICTURE, type ImagePreview} from './Thumb';
import {Steps, useNote, useSteps, useStream, type StepsSource} from './Work';

/** Above a message inside a thread, and between one thread and the next. */
const ROW = 16;

export type AskedQuestion = ReturnType<typeof questionsOf>;
/** A subagent of a DM's agent, as the chat names it: who it is, and who wrote as it. */
export type Subagent = {handle: string; author: Author | null};
/** What became of a message the person wrote while the lead worked, in the run under way. */
export type Receipt = 'Queued' | 'Sent' | 'Read';

/**
 * What the chat draws, top to bottom: a message, or the work between two of them: the DM's agent's or the lead's,
 * between the messages `from` and `to`, with `ms` how long it took and the subagents a DM's agent started. It is
 * `answered` once the agent wrote to the person after it.
 */
export type Block =
  | {type: 'message'; key: string; message: Message; head: boolean; runId: string; asked: AskedQuestion; answer: string | null}
  | {type: 'steps'; key: string; runId: string; live: boolean; ms: number; from: Mark | null; to: Mark | null; agents: Subagent[]; answered: boolean}
  | {type: 'skill'; key: string; runId: string; name: string}
  | {type: 'peer'; key: string; runId: string; message: Message}
  | {type: 'answered'; key: string; runId: string; answered: {question: string; answer: string}[]}
  | {type: 'scheduled'; key: string; runId: string; id: string; title: string}
  | {type: 'notice'; key: string; runId: string; text: string};

/** What belongs together: a request and the answer, and after an answer that asked the person something, what they
 * chose and what came of that. */
export type Thread = {key: string; blocks: Block[]; model?: string};

export const NO_SUBAGENTS: Subagent[] = [];
export const NOBODY: Partial<Record<string, Activity>> = {};

function specialBlock(message: Message, runId: string): Block | null {
  // A skill the lead saved is a quiet line, not a reply: what comes after it answers what came before.
  if (message.kind === 'skill') return {type: 'skill', key: message.id, runId, name: message.body};
  // So is an automation the lead made.
  const made = scheduledBy(message);
  if (made) return {type: 'scheduled', key: message.id, runId, ...made};
  // So is a quiet notice from an automation (e.g. falling back to the team).
  if (message.from === 'automation' && message.kind === 'message' && !message.author) {
    return {type: 'notice', key: message.id, runId, text: message.body};
  }
  // So are the person's answers to the agent's questions, where the questions were.
  const answered = answeredOf(message);
  if (answered) return {type: 'answered', key: message.id, runId, answered};
  // So is what another chat's agent sent, with its words folded under it.
  if (message.from === 'peer') return {type: 'peer', key: message.id, runId, message};
  return null;
}

// The message drawn last, and whether it asked the person something: what they write next answers it.
type BuildCtx = {before: Extract<Block, {type: 'message'}> | null; asked: boolean};

function placeMessage(message: Message, runId: string, blocks: Block[], ctx: BuildCtx) {
  const special = specialBlock(message, runId);
  if (special) {
    blocks.push(special);
    return;
  }
  // What the person writes next answers a question, with the agent's work since or none between.
  const {before} = ctx;
  const end = blocks.at(-1);
  const prevContent = end?.type === 'steps' && end.runId === runId ? blocks.at(-2) : end;
  if (before?.asked && message.from === 'user' && (prevContent === before || (ctx.asked && !blocks.length))) {
    before.answer = message.body;
    // A clicked/submitted answer from the question card shows on the card itself, not duplicated as a chat bubble.
    if (!message.images?.length && matchQuestionAnswers(message.body, before.asked.questions).fromCard) {
      ctx.asked = false;
      return;
    }
  }
  const asked = message.author && message.kind === 'message' ? questionsOf(message.body) : null;
  ctx.before = {
    type: 'message', key: message.id, message, runId, asked, answer: null,
    head: !(end?.type === 'message' && end.message.from === message.from),
  };
  blocks.push(ctx.before);
  ctx.asked = Boolean(asked);
}

function appendRunParts(run: Run, thread: Thread, ctx: BuildCtx) {
  // The agent's work is between the messages it was done between: what the person writes while the
  // agent works stands where they wrote it, with the work before it over it and what came of it under it.
  let openSteps: Extract<Block, {type: 'steps'}>[] = [];
  for (const part of dmTurn(run)) {
    if (part.type === 'work') {
      const agents = part.agents.length
        ? part.agents.map(handle => ({handle, author: run.messages.find(m => m.from === handle && m.author)?.author ?? null}))
        : NO_SUBAGENTS;
      const block: Extract<Block, {type: 'steps'}> = {
        type: 'steps', key: part.key, runId: run.id, live: false, ms: part.ms, from: part.from, to: part.to, agents, answered: false,
      };
      thread.blocks.push(block);
      openSteps.push(block);
      continue;
    }
    const {message} = part;
    if (message.from === 'lead' && message.kind !== 'skill' && message.kind !== 'scheduled') {
      for (const s of openSteps) s.answered = true;
      openSteps = [];
    }
    placeMessage(message, run.id, thread.blocks, ctx);
  }
}

function pickThread(out: Thread[], run: Run, model: string | undefined, asked: boolean): Thread {
  const first = run.messages.at(0);
  const reuse = asked && first?.main && first.from === 'user' && !model ? out.at(-1) : undefined;
  if (reuse) return reuse;
  const thread: Thread = {key: run.id, blocks: [], model};
  out.push(thread);
  return thread;
}

export function buildThreads(opts: {
  main: Message[] | null; dmRuns?: Run[]; dmMessages?: Message[];
  direct?: boolean; lead?: Agent; providers?: Provider[];
}): {baseThreads: Thread[]; nextModel: string | null; lastRunId: string | null; liveWork: {key: string; from: Mark | null} | null} {
  // Only the iPhone's finished text is a text field, so only there is it split around what can be tapped.
  const runs = opts.main ? groupRuns(opts.main) : (opts.dmRuns ?? groupRuns(opts.dmMessages ?? []));
  // In a DM the model that starts with a run is named over it, in a thread of its own.
  const starts = opts.direct && opts.providers ? modelStarts(runs, opts.lead, opts.providers) : null;
  const out: Thread[] = [];
  const ctx: BuildCtx = {before: null, asked: false};
  for (const run of runs) appendRunParts(run, pickThread(out, run, starts?.runs[run.id], ctx.asked), ctx);
  const lastRun = runs.at(-1) ?? null;
  return {baseThreads: out, nextModel: starts?.next ?? null, lastRunId: lastRun?.id ?? null, liveWork: lastRun ? dmLive(lastRun) : null};
}

/** The rows of the tasks a lead message started. */
const TaskRows = memo(function TaskRows({tasks, paused, onOpen}: {tasks: Task[]; paused?: boolean; onOpen: (taskId: string) => void}) {
  const {colors} = useTheme();
  const styles = useStyles();
  // Who is at it now: its worker, else the reviewer checking its work.
  const now = useNow();
  return <View style={styles.taskRows}>
    {tasks.map(task => <Hoverable key={task.id} accessibilityRole="button"
      accessibilityLabel={`Task ${task.id}: ${task.title}. ${taskStatusLabel(task, now)}. Open the thread`}
      onPress={() => onOpen(task.id)}
      style={({hovered, pressed}) => [styles.taskRow, hovered && styles.taskRowHovered, pressed && {opacity: 0.72}]}>
      <Avatar provider={task.author.provider} size={16} />
      <Text selectable={false} numberOfLines={1} style={styles.taskWho}>{roleLabel(task.handle)}</Text>
      <Text selectable={false} numberOfLines={1} style={styles.taskTitle}>{task.title}</Text>
      {task.replies > 0 ? <Text selectable={false} numberOfLines={1} style={[styles.taskReplies, {color: colors.link}]}>{repliesLabel(task.replies)}</Text>
        : null}
      <TaskStatusMark task={task} now={now} paused={paused} />
      <Text selectable={false} numberOfLines={1} style={styles.taskTime}>{since(task.updatedAt, now)}</Text>
    </Hoverable>)}
  </View>;
});

/** Hover-revealed button that copies an entire chat message (all paragraphs and code blocks) in one click. */
function MessageCopyButton({body, onKeepVisible, floating}: {body: string; onKeepVisible: (keep: boolean) => void; floating?: boolean}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const [copied, setCopied] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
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
  const btn = <Hoverable accessibilityRole="button" accessibilityLabel="Copy message" onPress={onCopy} hitSlop={6}
    onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
    style={({pressed}) => [styles.copyBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
    <Icon name={copied ? 'check' : 'copy'} color={copied ? colors.text : colors.muted} size={12} />
    <Text selectable={false} style={[styles.copyBtnText, copied && {color: colors.text}]}>{copied ? 'Copied' : 'Copy'}</Text>
  </Hoverable>;
  return floating ? <View style={styles.floatingCopy}>{btn}</View> : btn;
}

function MessageBody({message, body, asked, answer, shown, userName, onChoose, openAgent, onOpenFile, onPreviewImage}: {
  message: Message; body: string; asked: AskedQuestion; answer: string | null; shown?: MessageImage[];
  userName?: string; onChoose?: (choice: string) => void; openAgent: (h: string) => void;
  onOpenFile?: (p: string) => void; onPreviewImage?: (p: ImagePreview) => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  if (asked) {
    return <>
      {asked.before || shown?.length ? <Markdown body={asked.before} pictures={shown} onPreviewImage={onPreviewImage} userName={userName}
        onMentionPress={openAgent} onFilePress={onOpenFile} /> : null}
      <InlineQuestionCard questions={asked.questions} answer={answer} onChoose={onChoose} />
    </>;
  }
  if (message.kind === 'error') {
    return <View style={styles.error}><Markdown body={message.body} style={styles.errorText} surface={colors.dangerTint} userName={userName}
      onMentionPress={openAgent} onFilePress={onOpenFile} /></View>;
  }
  if (!body) return null;
  return <Markdown body={body} pictures={shown} onPreviewImage={onPreviewImage} userName={userName} onMentionPress={openAgent} onFilePress={onOpenFile} />;
}

function MessageReceipt({mark, onSendNow}: {mark?: Receipt; onSendNow?: () => void}) {
  const {colors} = useTheme();
  const styles = useStyles();
  if (!mark) return null;
  if (mark === 'Sent' && onSendNow) {
    return <Hoverable accessibilityRole="button" accessibilityLabel="Send now" onPress={onSendNow}
      style={({hovered, pressed}) => [styles.sendNow, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
      {({hovered}) => <Text selectable={false} style={[styles.mark, styles.sendNowText, hovered && {color: colors.text}]}>Send now</Text>}
    </Hoverable>;
  }
  return <Text selectable={false} accessibilityLiveRegion="polite" style={styles.mark}>{mark}</Text>;
}

function MessageHead({head, first, last, above, isAuto, author, userName}: {
  head: boolean; first: boolean; last: boolean; above: number; isAuto: boolean; author: Author | null; userName?: string;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  return <>
    {head && !first ? <View style={[styles.rail, {top: 0, height: above - 3}]} /> : null}
    {last ? null : <View style={[styles.rail, {top: head ? above + FACE + 5 : 0, bottom: 0}]} />}
    {head ? <View style={styles.face}>
      {isAuto ? <CircleFill size={FACE} fill={colors.fill}><Icon name="clock" color={colors.secondary} size={15} /></CircleFill>
        : <Avatar provider={author?.provider ?? null} userName={author ? undefined : userName} size={FACE} />}
    </View> : null}
  </>;
}

function messageAbove(first: boolean, head: boolean): number {
  if (first) return 0;
  return head ? ROW : 8;
}

/** `mark` sits under the message, at its right edge. */
export const ChatMessage = memo(function ChatMessage({
  message, head, first, last, userName, sender, asked, answer, mark, onSendNow, tasks, paused, onChoose, onOpenAgent, onOpenTask, onOpenFile, onPreviewImage,
}: {
  message: Message; head: boolean; first: boolean; last: boolean; userName?: string; sender: string; asked: AskedQuestion; answer: string | null;
  mark?: Receipt; onSendNow?: () => void; tasks?: Task[]; paused?: boolean;
  onChoose?: (choice: string) => void; onOpenAgent: (handle: string, runId?: string) => void; onOpenTask?: (taskId: string) => void;
  onOpenFile?: (path: string) => void; onPreviewImage?: (preview: ImagePreview) => void;
}) {
  const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const [keepCopy, setKeepCopy] = useState(false);
  const openAgent = useCallback((handle: string) => onOpenAgent(handle, message.runId), [onOpenAgent, message.runId]);
  // An automation's run shows its prompt, under a clock and its title.
  const run = useMemo(() => automationRun(message), [message]);
  const body = run ? run.prompt : message.body;
  const attached = message.images?.filter(image => !image.source) ?? [];
  const shown = message.images?.filter(image => image.source);
  const above = messageAbove(first, head);
  const copyEl = Boolean(body) && (hovered || keepCopy || (ios && head))
    ? <MessageCopyButton body={body} onKeepVisible={setKeepCopy} floating={!head} />
    : null;
  const speed = message.author?.speed;
  return <View {...hoverProps(next => { if (!next || !isScrolling()) setHovered(next); })}
    style={[styles.message, {paddingTop: above}, !head && {paddingLeft: GUTTER}]}>
    <MessageHead head={head} first={first} last={last} above={above} isAuto={Boolean(run)} author={message.author} userName={userName} />
    <View style={styles.content}>
      {head ? <View style={styles.headerRow}>
        <Text selectable={false} numberOfLines={1} style={styles.header}><Text style={styles.name}>{sender}</Text></Text>
        {copyEl}
      </View> : copyEl}
      {attached.length ? <View style={[styles.thumbs, Boolean(message.body) && styles.thumbsBefore]}>
        {attached.map((image, i) => <KeptThumb key={`${image.path}-${i}`} image={image} bounds={MESSAGE_PICTURE} label="View attached image"
          onPreview={onPreviewImage} />)}
      </View> : null}
      <MessageBody message={message} body={body} asked={asked} answer={answer} shown={shown} userName={userName}
        onChoose={onChoose} openAgent={openAgent} onOpenFile={onOpenFile} onPreviewImage={onPreviewImage} />
      {tasks?.length && onOpenTask ? <TaskRows tasks={tasks} paused={paused} onOpen={onOpenTask} /> : null}
      {speed ? <Text selectable={false} style={styles.speed}>{speedWords(speed)}</Text> : null}
      <MessageReceipt mark={mark} onSendNow={onSendNow} />
    </View>
  </View>;
});

function formatLiveText(direct: boolean | undefined, name: string, whoText: string | undefined, note: string): string {
  if (direct) return note ? `${name} · ${note}` : `${name} is working…`;
  return `${whoText ?? 'Team'} · ${note || 'Working'}`;
}

function LiveStatus({channelId, runId, direct, name, activity, paused, onOpenAgent, onOpenFile}: {
  channelId: string | null; runId: string; direct?: boolean; name: string; activity: Partial<Record<string, Activity>>;
  paused?: boolean; onOpenAgent: (handle: string, runId?: string) => void; onOpenFile?: (path: string) => void;
}) {
  const styles = useStyles();
  const busy = useMemo(
    () => Object.values(activity).filter((item): item is Activity => Boolean(item?.working)).map(item => item.handle).sort((a, b) => a.localeCompare(b,
      undefined, {numeric: true})),
    [activity],
  );
  const who = direct ? null : workingWho(busy);
  const targetHandle = direct ? 'lead' : (who?.handle ?? '');
  const note = useNote(channelId, targetHandle);
  const streamed = useStream(channelId, targetHandle);
  const handle = who?.handle;
  return <>
    <Line live paused={paused} text={formatLiveText(direct, name, who?.text, note)} onPress={!direct && handle ? () => onOpenAgent(handle, runId)
      : undefined} />
    {streamed ? <View style={styles.liveStream}><Markdown body={streamed} streaming onFilePress={onOpenFile} /></View> : null}
  </>;
}

/** The steps of one part of the lead's work, or of a DM's agent's, read when it is shown and live while it is on screen. The page of the run's
 * steps the log keeps can start inside the part: then what came before is read until the part is whole. */
const LeadSteps = memo(function LeadSteps({source, runId, from, to, onOpenFile}: {
  source: StepsSource; runId: string; from: Mark | null; to: Mark | null; onOpenFile?: (path: string) => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const {steps, loading, hasMore, loadingEarlier, loadEarlier} = useSteps(source, runId, 'lead');
  const part = useMemo(() => stepsBetween(steps, from, to), [steps, from, to]);
  const firstStep = steps.at(0);
  const cut = hasMore && !(from && firstStep && !stepAfter(firstStep, from));
  const asked = useRef<number | null>(null);
  const oldest = firstStep?.id ?? null;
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

function SubagentChips({agents, runId, activity, providers, paused, onOpenAgent}: {
  agents: Subagent[]; runId: string; activity: Partial<Record<string, Activity>>; providers: Provider[];
  paused?: boolean; onOpenAgent: (handle: string, runId?: string) => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  return <View style={styles.chips}>
    {agents.map(agent => {
      const author = agent.author ?? activity[agent.handle]?.author ?? null;
      const model = author ? authorModelSummary(author, agent.handle, [], providers) : null;
      const label = roleLabel(agent.handle);
      const working = Boolean(activity[agent.handle]?.working);
      return <Hoverable key={agent.handle} accessibilityRole="button"
        accessibilityLabel={`${label}${model ? `, ${model}` : ''}${working ? ', working' : ''}. Open what it did`}
        onPress={() => onOpenAgent(agent.handle, runId)}
        style={({hovered, pressed}) => [styles.chip, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
        {({hovered}) => <>
          <Avatar provider={author?.provider ?? null} size={16} />
          <Text selectable={false} numberOfLines={1} style={[styles.chipName, (working || hovered) && {color: colors.text}]}>{label}</Text>
          {model ? <Text selectable={false} numberOfLines={1} style={styles.chipModel}>{model}</Text> : null}
          {working ? <Pulse size={6} paused={paused} /> : null}
        </>}
      </Hoverable>;
    })}
  </View>;
}

function WorkHeader({live, source, text, open, onToggle}: {
  live: boolean; source?: StepsSource; text: string; open: boolean; onToggle: () => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  if (live) return null;
  if (!source) return <Line text={text} />;
  return <Hoverable accessibilityRole="button" accessibilityLabel={`${text}. ${open ? 'Hide' : 'Show'} the steps`} accessibilityState={{expanded: open}}
    onPress={onToggle} style={({pressed}) => [styles.step, pressed && {opacity: 0.6}]}>
    {({hovered}) => <>
      <View style={styles.node}><CircleFill size={8} fill={colors.bg} stroke={colors.faint} strokeWidth={1.5} /></View>
      <Text selectable={false} numberOfLines={1} style={[styles.stepText, hovered && {color: colors.text}]}>{text}</Text>
      <Icon name={open ? 'chevronDown' : 'chevronRight'} color={hovered ? colors.text : colors.secondary} size={14} />
    </>}
  </Hoverable>;
}

function workSummaryText(ms: number, used: number | null, agentCount: number): string {
  /** A dictation's words as they are compared: without case, and without the punctuation the model adds and takes back. */
  const words = [`Worked for ${took(ms)}`];
  if (used) words.push(used === 1 ? '1 step' : `${used} steps`);
  if (agentCount) words.push(agentCount === 1 ? '1 subagent' : `${agentCount} subagents`);
  return words.join(' · ');
}

/**
 * What a DM's agent or a channel's lead did between two messages, in the chat as its CLI tells it: what it wrote on the
 * way, a line for each tool it used, and while it works, what it is doing now. Finished work folds to how long it took,
 * and unfolds in place; it starts unfolded while `unfolded`. The subagents a DM's agent started are under it.
 */
export const LeadWork = memo(function LeadWork({
  channelId, runId, from, to, ms, live, unfolded, agents, activity, source, name, direct, providers, paused, onOpenAgent, onOpenFile, onUnfold,
}: {
  channelId: string | null; runId: string; from: Mark | null; to: Mark | null; ms: number; live: boolean; unfolded: boolean;
  agents: Subagent[]; activity: Partial<Record<string, Activity>>; source?: StepsSource; name: string; direct?: boolean;
  providers: Provider[]; paused?: boolean; onOpenAgent: (handle: string, runId?: string) => void; onOpenFile?: (path: string) => void; onUnfold: () => void;
}) {
  const styles = useStyles();
  const [picked, setPicked] = useState<boolean | null>(null);
  /** The sub-agent calls still going, by call. */
  const open = live || (picked ?? unfolded);
  // How many tools it used, when the steps already read hold all of this part.
  const used = useMemo(() => {
    if (open || !source?.cached) return null;
    const hit = source.cached(runId, 'lead');
    const first = hit?.steps.at(0);
    if (!hit || (hit.hasMore && !(from && first && !stepAfter(first, from)))) return null;
    return stepsBetween(hit.steps, from, to).filter(step => step.kind === 'tool' && !step.within).length;
  }, [open, source, runId, from, to]);
  return <View style={styles.steps}>
    <WorkHeader live={live} source={source} text={workSummaryText(ms, used, agents.length)} open={open} onToggle={() => {
      if (!open) onUnfold();
      setPicked(!open);
    }} />
    {open && source ? <LeadSteps source={source} runId={runId} from={from} to={to} onOpenFile={onOpenFile} /> : null}
    {(open || !source) && agents.length ? <SubagentChips agents={agents} runId={runId} activity={activity} providers={providers} paused={paused}
      onOpenAgent={onOpenAgent} /> : null}
    {live ? <LiveStatus channelId={channelId} runId={runId} direct={direct} name={name} activity={activity} paused={paused} onOpenAgent={onOpenAgent}
      onOpenFile={onOpenFile} /> : null}
  </View>;
});

export function agentDisplayName(lead: Agent | undefined, providers: Provider[]): string {
  return lead ? agentModelName(lead, providers) : 'Agent';
}

const useStyles = themed(colors => StyleSheet.create({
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
  error: {backgroundColor: colors.dangerTint, borderRadius: 8, paddingHorizontal: 10, paddingVertical: 6, marginTop: 2},
  errorText: {color: colors.danger},
  thumbs: {flexDirection: 'row', flexWrap: 'wrap', alignItems: 'flex-start', gap: 8},
  thumbsBefore: {marginBottom: 8},
  steps: {marginLeft: FACE / 2 - 0.5, paddingTop: 8, paddingLeft: GUTTER - FACE / 2 - 0.5, borderLeftWidth: 1, borderColor: colors.hairline},
  // Work in the chat: its steps under the line over them, and the subagents it started.
  leadSteps: {gap: 8, paddingTop: 4, paddingBottom: 6, maxWidth: TEXT_WIDTH - GUTTER, minWidth: 0},
  liveStream: {paddingTop: 6, maxWidth: TEXT_WIDTH - GUTTER, minWidth: 0},
  earlierSteps: {alignSelf: 'flex-start', paddingHorizontal: 8, paddingVertical: 3, marginLeft: -8, borderRadius: 6},
  earlierStepsText: {fontSize: 12.5, lineHeight: 18, fontWeight: '500', color: colors.secondary},
  chips: {flexDirection: 'row', flexWrap: 'wrap', gap: 6, paddingTop: 4, paddingBottom: 4},
  // The git buttons' size and hairline: they take each other's place.
  chip: {flexDirection: 'row', alignItems: 'center', gap: 6, height: 26, paddingHorizontal: 8, borderRadius: 13, maxWidth: 320,
    backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  chipName: {fontSize: 12.5, lineHeight: 17, fontWeight: '600', color: colors.secondary, flexShrink: 0},
  chipModel: {fontSize: 12.5, lineHeight: 17, color: colors.muted, flexShrink: 1},
  step: {flexDirection: 'row', alignItems: 'center', gap: 4, height: 26, alignSelf: 'flex-start', maxWidth: '100%'},
  node: {position: 'absolute', left: -(GUTTER - FACE / 2) - 4, top: 9, width: 8, height: 8, alignItems: 'center', justifyContent: 'center'},
  stepText: {fontSize: 13, lineHeight: 18, color: colors.muted, flexShrink: 1},
  // A lead message's tasks, Slack-style: one quiet row each, under its words.
  taskRows: {marginTop: 6, marginLeft: -8, gap: 2, maxWidth: 720},
  taskRow: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 30, paddingHorizontal: 8, borderRadius: 8, borderWidth: 1,
    borderColor: 'transparent'},
  taskRowHovered: {backgroundColor: colors.raised, borderColor: colors.inputBorder},
  taskWho: {fontSize: 13, lineHeight: 16, fontWeight: '600', color: colors.text, flexShrink: 0, maxWidth: '40%'},
  taskTitle: {fontSize: 13, lineHeight: 16, color: colors.secondary, flex: 1, minWidth: 0},
  taskReplies: {fontSize: 12.5, lineHeight: 16, fontWeight: '500', flexShrink: 0},
  // Room for the widest of now, 59m, 23h: a task that changes keeps its row's words in place.
  taskTime: {fontSize: 12.5, lineHeight: 16, color: colors.faint, fontVariant: ['tabular-nums'], flexShrink: 0, minWidth: 28, textAlign: 'right'},
}));
