import React, {useEffect, useMemo, useRef, useState} from 'react';
import {PanResponder, Pressable, StyleSheet, Text, View, useWindowDimensions} from 'react-native';
import {Avatar} from './Avatar';
import {Pulse, RoleBadge, VerdictBadge} from './Chat';
import {mono, roleTone} from './colors';
import {AnimatedChevron, Button, Hoverable, IconButton} from './controls';
import {useEscape} from './escape';
import {FadingScroll} from './FadingScroll';
import {cursorStyle, hoverProps, lockDragCursor, noFocusRing, useHoverCursor} from './host';
import {Icon} from './Icon';
import {Markdown} from './Markdown';
import type {Activity, Agent, Message, Provider, Step} from './protocol';
import {agentLog, outputEnd, pillText, review, subAgents, thread, threadBody, type LogItem, type Run} from './runs';
import {agentSummary, roleLabel} from './team';
import {themed, useTheme} from './theme';

export const MIN_PANEL_WIDTH = 260;
export const DEFAULT_PANEL_WIDTH = 320;
export const MAX_PANEL_WIDTH = 540;
export const DOCK_MIN_WINDOW = 860;
const INSET = 10;
const RADIUS = 16;
/** The lines of a command, and of what it printed, that show before the rest is asked for. */
const GIVEN_LINES = 4;
const OUTPUT_LINES = 8;

/** What the right-hand side panel is currently showing. */
export type PanelView =
  | {kind: 'roster'}
  | {kind: 'threads'; runId: string}
  | {kind: 'agent'; handle: string; runId?: string; backToThreads?: boolean};

/** Where an agent's steps come from: those kept so far, and each one as it happens. */
export type StepsSource = {load: (runId: string, handle: string) => Promise<Step[]>; listen: (heard: (step: Step) => void) => () => void};

const NOBODY: Record<string, Activity> = {};

/** Full activity log for the orchestrator, including main messages and tool steps in order. */
function orchestratorLog(run: Run, steps: Step[]): LogItem[] {
  const did = steps.filter(step => step.runId === run.id && step.handle === 'orchestrator').sort((a, b) => a.id - b.id);
  const relevant = run.messages.filter(message => message.from === 'orchestrator' || message.to.includes('orchestrator'));
  const items: LogItem[] = [];
  let next = 0;
  let last = 'start';
  const work = (before: number) => {
    const from = next;
    while (next < did.length && did[next].after < before) next++;
    if (next > from) items.push({type: 'work', key: `after-${last}`, steps: did.slice(from, next)});
  };
  for (const message of relevant) {
    work(message.seq);
    items.push({type: 'message', message});
    last = message.id;
  }
  work(Infinity);
  return items;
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
 * The docked right-hand panel: shows everyone in the chat ("In this chat") with live status, drills into any agent
 * clicked from the roster or an @mention in chat, and opens a run's sub-agent threads. Keeps a constant user-resizable
 * width across all views so clicking an agent causes zero layout shift. On narrow windows it opens as a dismissible
 * drawer over a subtle backdrop.
 */
export function ThreadsPanel({open, view, width, runs, agents, providers, activity, working, userName, steps, onView, onResize, onResizeEnd, onMention, onEditProfile, onClose}: {
  open: boolean;
  view: PanelView;
  width: number;
  runs: Run[];
  agents: Agent[];
  providers: Provider[];
  activity: Record<string, Activity>;
  working: boolean;
  userName?: string;
  steps: StepsSource;
  onView: (next: PanelView) => void;
  onResize: (width: number) => void;
  onResizeEnd?: (width: number) => void;
  onMention?: (handle: string) => void;
  onEditProfile?: () => void;
  onClose: () => void;
}) {
  const {colors, dark} = useTheme(); const styles = useStyles();
  const screen = useWindowDimensions();
  const docked = screen.width >= DOCK_MIN_WINDOW;
  const maxWidth = Math.max(MIN_PANEL_WIDTH, Math.min(MAX_PANEL_WIDTH, Math.round(screen.width * 0.5)));
  const clampedWidth = Math.max(MIN_PANEL_WIDTH, Math.min(maxWidth, width));

  const [sashHovered, setSashHovered] = useState(false);
  const [resizing, setResizing] = useState(false);
  const startWidth = useRef(clampedWidth);
  const currentWidth = useRef(clampedWidth);
  currentWidth.current = clampedWidth;
  const maxWidthRef = useRef(maxWidth);
  maxWidthRef.current = maxWidth;
  const onResizeRef = useRef(onResize);
  onResizeRef.current = onResize;
  const onResizeEndRef = useRef(onResizeEnd);
  onResizeEndRef.current = onResizeEnd;
  const lastDraggedWidth = useRef<number | null>(null);

  useHoverCursor('col-resize', sashHovered);
  useEffect(() => () => { lockDragCursor(null); }, []);

  const sashPan = useMemo(() => PanResponder.create({
    onStartShouldSetPanResponder: () => true,
    onMoveShouldSetPanResponder: (_, g) => Math.abs(g.dx) > 2,
    onPanResponderGrant: () => {
      startWidth.current = currentWidth.current;
      lastDraggedWidth.current = currentWidth.current;
      setResizing(true);
      lockDragCursor('col-resize');
    },
    onPanResponderMove: (_, g) => {
      const next = Math.round(Math.max(MIN_PANEL_WIDTH, Math.min(maxWidthRef.current, startWidth.current - g.dx)));
      lastDraggedWidth.current = next;
      onResizeRef.current(next);
    },
    onPanResponderRelease: () => {
      setResizing(false);
      lockDragCursor(null);
      if (lastDraggedWidth.current !== null) onResizeEndRef.current?.(lastDraggedWidth.current);
    },
    onPanResponderTerminate: () => {
      setResizing(false);
      lockDragCursor(null);
      if (lastDraggedWidth.current !== null) onResizeEndRef.current?.(lastDraggedWidth.current);
    },
  }), []);

  const canGoBack = view.kind !== 'roster';
  const goBack = () => {
    if (view.kind === 'agent' && view.backToThreads && view.runId) onView({kind: 'threads', runId: view.runId});
    else onView({kind: 'roster'});
  };
  useEscape(() => {
    if (canGoBack) goBack();
    else if (!docked) onClose();
  }, open && (canGoBack || !docked));

  if (!open) return null;

  const latestRun = runs[runs.length - 1] ?? null;
  const threadsRun = view.kind === 'threads' ? runs.find(run => run.id === view.runId) ?? null : null;
  const agentRun = view.kind === 'agent' ? resolveRun(runs, view.handle, view.runId, working) : null;

  const inner = view.kind === 'threads' && threadsRun
    ? <ThreadsView run={threadsRun} agents={agents} activity={working && threadsRun === latestRun ? activity : NOBODY}
      onBack={goBack} onSelectAgent={handle => onView({kind: 'agent', handle, runId: threadsRun.id, backToThreads: true})} onClose={onClose} />
    : view.kind === 'agent'
      ? <AgentView handle={view.handle} run={agentRun} agents={agents} providers={providers}
        doing={working && (!agentRun || agentRun === latestRun) ? activity[view.handle] : undefined}
        steps={steps} backLabel={view.backToThreads ? 'Back to sub-agent threads' : 'Back to team'}
        onBack={goBack} onMention={onMention ? () => onMention(view.handle) : undefined} onClose={onClose} />
      : <RosterView agents={agents} providers={providers} runs={runs} activity={working ? activity : NOBODY} working={working} userName={userName}
        onSelectAgent={handle => onView({kind: 'agent', handle})}
        onOpenThreads={runId => onView({kind: 'threads', runId})}
        onEditProfile={onEditProfile} onClose={onClose} />;

  if (docked) {
    return <View accessibilityLabel="Team panel" style={[styles.docked, {width: clampedWidth}]}>
      <View {...sashPan.panHandlers} {...hoverProps(setSashHovered)} accessibilityLabel="Resize team panel" style={[styles.sash, cursorStyle('col-resize')]}>
        <View style={[styles.sashLine, (sashHovered || resizing) && {backgroundColor: colors.muted}]} />
      </View>
      {inner}
    </View>;
  }
  const drawerWidth = Math.min(340, screen.width - 2 * INSET);
  return <>
    <Pressable accessibilityLabel="Close team panel" focusable={false} onPress={onClose} style={[StyleSheet.absoluteFill, styles.backdrop]} />
    <View accessibilityLabel="Team panel" style={[styles.floating, {width: drawerWidth, shadowOpacity: dark ? 0.5 : 0.18}]}>
      <View style={[styles.floatingCard, {borderColor: colors.inputBorder}]}>{inner}</View>
    </View>
  </>;
}

/** One clickable agent seat in the "In this chat" roster, with role color, hover motion, and live status. */
function RosterMember({agent, summary, active, note, onSelect}: {
  agent: Agent; summary: string; active: boolean; note: string | null; onSelect: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const tone = roleTone(agent.handle, colors);
  return <Hoverable accessibilityRole="button" accessibilityLabel={`Inspect ${roleLabel(agent.handle)}`}
    onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
    onPress={onSelect}
    style={({pressed}) => [styles.member,
      active && {backgroundColor: colors.raised, borderColor: tone.border},
      hovered && {backgroundColor: colors.fill, borderColor: tone.border},
      pressed && {opacity: 0.78, transform: [{scale: 0.985}]}]}>
    <View style={[styles.memberAccent, {backgroundColor: tone.accent, opacity: hovered || active ? 1 : 0.55}]} />
    <View>
      <Avatar provider={agent.provider} size={28} />
      <View style={[styles.statusDotWrap, {backgroundColor: colors.panel}]}>
        {active ? <Pulse /> : <View style={[styles.statusDot, {backgroundColor: colors.faint}]} />}
      </View>
    </View>
    <View style={styles.memberBody}>
      <View style={styles.memberHead}>
        <Text selectable={false} numberOfLines={1} style={styles.memberName}>{roleLabel(agent.handle)}</Text>
        <RoleBadge handle={agent.handle} label={`@${agent.handle}`} />
      </View>
      <Text selectable={false} numberOfLines={1} style={[styles.memberSub, active && styles.memberSubWorking]}>
        {note ?? summary}
      </Text>
    </View>
    <AnimatedChevron hovered={hovered} color={colors.faint} activeColor={colors.text} size={14} />
  </Hoverable>;
}

/** Everyone in this workstream: the person and each agent on the team, with live working state. */
function RosterView({agents, providers, runs, activity, working, userName, onSelectAgent, onOpenThreads, onEditProfile, onClose}: {
  agents: Agent[]; providers: Provider[]; runs: Run[]; activity: Record<string, Activity>; working: boolean; userName?: string;
  onSelectAgent: (handle: string) => void; onOpenThreads: (runId: string) => void;
  onEditProfile?: () => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [delegationHovered, setDelegationHovered] = useState(false);
  const started = agents.some(agent => activity[agent.handle]?.working);
  const latestDelegated = useMemo(() => [...runs].reverse().find(run => subAgents(run).length > 0) ?? null, [runs]);
  const latestVerdict = useMemo(() => (latestDelegated ? review(latestDelegated) : null), [latestDelegated]);
  const latestCount = latestDelegated ? subAgents(latestDelegated).length : 0;
  const displayName = userName?.trim() || 'You';

  return <>
    <View style={styles.top}>
      <View style={styles.titleRow}>
        <Text selectable={false} style={styles.title}>In this chat</Text>
        <View style={styles.countBadge}><Text selectable={false} style={styles.countText}>{agents.length + 1}</Text></View>
      </View>
      <View style={styles.topActions}>
        <IconButton icon="close" label="Close team panel" onPress={onClose} />
      </View>
    </View>
    <FadingScroll surface={colors.panel} onward="page" label="Scroll down" contentContainerStyle={styles.rosterContent}>
      <Hoverable accessibilityRole="button" accessibilityLabel={userName?.trim() ? `${displayName}, edit your name` : 'Set your name'}
        onPress={onEditProfile}
        style={({hovered, pressed}) => [styles.member, hovered && {backgroundColor: colors.fill, borderColor: colors.inputBorder}, pressed && {opacity: 0.78, transform: [{scale: 0.985}]}]}>
        <View>
          <Avatar userName={userName} size={28} />
          <View style={[styles.statusDotWrap, {backgroundColor: colors.panel}]}><View style={[styles.statusDot, {backgroundColor: colors.pass}]} /></View>
        </View>
        <View style={styles.memberBody}>
          <View style={styles.memberHead}>
            <Text selectable={false} numberOfLines={1} style={styles.memberName}>{displayName}</Text>
            {userName?.trim() ? <View style={styles.handleTag}><Text selectable={false} style={styles.handleText}>you</Text></View> : null}
          </View>
        </View>
      </Hoverable>

      <View style={styles.divider} />

      {agents.map(agent => {
        const active = working && (started ? !!activity[agent.handle]?.working : agent.handle === 'orchestrator');
        const note = active ? (activity[agent.handle]?.note || (started ? 'Working' : 'Thinking')) : null;
        return <RosterMember key={agent.handle} agent={agent} summary={agentSummary(agent, providers)}
          active={active} note={note} onSelect={() => onSelectAgent(agent.handle)} />;
      })}

      {latestDelegated && <>
        <View style={styles.divider} />
        <Hoverable accessibilityRole="button" accessibilityLabel={`Open ${pillText(latestDelegated)}`}
          onHoverIn={() => setDelegationHovered(true)} onHoverOut={() => setDelegationHovered(false)}
          onPress={() => onOpenThreads(latestDelegated.id)}
          style={({hovered, pressed}) => [styles.threadsShortcut,
            hovered && {backgroundColor: colors.fill, borderColor: colors.muted},
            pressed && {opacity: 0.78, transform: [{scale: 0.985}]}]}>
          <View style={styles.shortcutBody}>
            <View style={styles.shortcutHead}>
              <Text selectable={false} numberOfLines={1} style={styles.shortcutLabel}>Latest delegation</Text>
              {latestVerdict && <VerdictBadge passed={latestVerdict.passed} label={latestVerdict.passed ? 'QA passed' : 'QA flagged'} />}
            </View>
            <Text selectable={false} numberOfLines={1} style={styles.memberSub}>
              {`${latestCount} sub-agent thread${latestCount === 1 ? '' : 's'}${latestVerdict ? ` · Reviewed by ${latestVerdict.by}` : ''}`}
            </Text>
          </View>
          <AnimatedChevron hovered={delegationHovered} color={colors.muted} activeColor={colors.text} size={14} />
        </Hoverable>
      </>}
    </FadingScroll>
  </>;
}

/** One sub-agent's clearly separated card inside the Sub-agent threads view. */
function SubAgentCard({handle, provider, name, messages, working, onSelect}: {
  handle: string; provider: Provider['id'] | null; name: string; messages: Message[]; working: boolean; onSelect: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const tone = roleTone(handle, colors);
  return <View style={[styles.agentCard, {borderLeftColor: tone.accent}]}>
    <Hoverable accessibilityRole="button" accessibilityLabel={`Everything ${roleLabel(handle)} did`}
      onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
      onPress={onSelect}
      style={({pressed}) => [styles.agentCardHead, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.78}]}>
      <Avatar provider={provider} size={24} />
      <View style={styles.agentCardIdentity}>
        <View style={styles.agentCardTitleRow}>
          <Text selectable={false} numberOfLines={1} style={styles.agentCardRole}>{roleLabel(handle)}</Text>
          <RoleBadge handle={handle} label={`@${handle}`} />
        </View>
        <Text selectable={false} numberOfLines={1} style={styles.agentCardProvider}>{name}</Text>
      </View>
      <View style={styles.agentCardRight}>
        {working ? <Pulse /> : null}
        {hovered ? <Text selectable={false} style={styles.logCue}>Log</Text> : null}
        <AnimatedChevron hovered={hovered} color={colors.muted} activeColor={colors.text} size={14} />
      </View>
    </Hoverable>
    <View style={styles.agentCardBody}>
      {messages.map((message, index) => <View key={message.id} style={index > 0 ? styles.entryDivider : undefined}>
        <Entry message={message} reader={handle} />
      </View>)}
    </View>
  </View>;
}

/** Every sub-agent's thread for one delegated run, each separated into its own role-colored card. */
function ThreadsView({run, agents, activity, onBack, onSelectAgent, onClose}: {
  run: Run; agents: Agent[]; activity: Record<string, Activity>;
  onBack: () => void; onSelectAgent: (handle: string) => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const who = (handle: string) => {
    const written = run.messages.find(message => message.from === handle)?.author;
    const agent = agents.find(item => item.handle === handle);
    return {provider: written?.provider ?? agent?.provider ?? null, name: written?.name ?? agent?.name ?? roleLabel(handle)};
  };
  return <>
    <View style={styles.top}>
      <View style={styles.backTitle}>
        <IconButton icon="chevronLeft" label="Back to team" size={17} onPress={onBack} />
        <Text selectable={false} numberOfLines={1} style={styles.title}>Sub-agent threads</Text>
      </View>
      <IconButton icon="close" label="Close panel" onPress={onClose} />
    </View>
    <FadingScroll surface={colors.panel} onward="page" label="Scroll down" contentContainerStyle={styles.threadsContent}>
      {subAgents(run).map(handle => {
        const {provider, name} = who(handle);
        return <SubAgentCard key={handle} handle={handle} provider={provider} name={name}
          messages={thread(run, handle)} working={!!activity[handle]?.working} onSelect={() => onSelectAgent(handle)} />;
      })}
    </FadingScroll>
  </>;
}

/** One agent's live status, mention button, and full turn-by-turn log. */
function AgentView({handle, run, agents, providers, doing, steps, backLabel, onBack, onMention, onClose}: {
  handle: string; run: Run | null; agents: Agent[]; providers: Provider[]; doing?: Activity; steps: StepsSource;
  backLabel: string; onBack: () => void; onMention?: () => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const agent = agents.find(item => item.handle === handle);
  const written = run?.messages.find(message => message.from === handle)?.author;
  const provider = written?.provider ?? agent?.provider ?? null;
  const summary = agent ? agentSummary(agent, providers) : (written?.name ?? roleLabel(handle));
  const tone = roleTone(handle, colors);

  return <>
    <View style={styles.top}>
      <View style={styles.backTitle}>
        <IconButton icon="chevronLeft" label={backLabel} size={17} onPress={onBack} />
        <Avatar provider={provider} size={22} />
        <View style={styles.agentTitleCopy}>
          <View style={styles.agentHeaderTitleRow}>
            <View style={[styles.roleDotSmall, {backgroundColor: tone.accent}]} />
            <Text selectable={false} numberOfLines={1} style={styles.title}>{roleLabel(handle)}</Text>
          </View>
          <Text selectable={false} numberOfLines={1} style={[styles.agentHeaderSub, doing?.working && styles.memberSubWorking]}>
            {doing?.working ? doing.note || 'Working' : summary}
          </Text>
        </View>
      </View>
      <View style={styles.topActions}>
        {onMention ? <Button label={`@${handle}`} quiet onPress={onMention} accessibilityLabel={`Mention @${handle} in chat`} style={styles.mentionButton} /> : null}
        <IconButton icon="close" label="Close panel" onPress={onClose} />
      </View>
    </View>
    {run
      ? <AgentLog key={`${run.id}:${handle}`} run={run} handle={handle} doing={doing} steps={steps} />
      : <View style={styles.emptyAgent}>
        <Text selectable={false} style={styles.emptyAgentText}>No activity yet in this workstream.</Text>
      </View>}
  </>;
}

/** One message of a thread with structured role routing and dedicated QA verdict cards. */
function Entry({message, reader}: {message: Message; reader: string}) {
  const {colors} = useTheme(); const styles = useStyles();
  const body = threadBody(message);

  if (message.kind === 'review') {
    const passed = message.verdict === 'pass';
    const verdictTone = passed ? colors.verdict.pass : colors.verdict.fail;
    const reviewingOthers = message.from === reader && message.to.length > 0;
    return <View style={[styles.reviewCard, {backgroundColor: verdictTone.tint, borderColor: verdictTone.border, borderLeftColor: verdictTone.accent}]}>
      <View style={styles.reviewHead}>
        <View style={styles.reviewTitleGroup}>
          <Icon name="shieldCheck" color={verdictTone.accent} size={14} stroke={2} />
          <Text selectable={false} style={[styles.reviewLabel, {color: verdictTone.text}]}>
            {reviewingOthers ? 'Review of' : 'QA Review'}
          </Text>
          {reviewingOthers ? message.to.map(target => <RoleBadge key={target} handle={target} />) : null}
        </View>
        <VerdictBadge passed={passed} />
      </View>
      {body ? <Markdown body={body} style={styles.body} /> : null}
    </View>;
  }

  if (message.kind === 'error') {
    return <View style={[styles.errorCard, {backgroundColor: colors.dangerTint}]}>
      <View style={styles.entryHead}>
        <Icon name="circleAlert" color={colors.danger} size={14} stroke={2} />
        <Text selectable={false} style={[styles.errorHeading, {color: colors.danger}]}>Error</Text>
      </View>
      {body ? <Markdown body={body} style={[styles.body, {color: colors.danger}]} /> : null}
    </View>;
  }

  const isTask = message.kind === 'task';
  const isReport = message.kind === 'report';
  const incoming = message.to.includes(reader) && message.from !== reader;
  const targets = message.to.filter(target => target !== 'user');
  return <View style={styles.entry}>
    <View style={styles.entryHead}>
      <View style={styles.kindTag}>
        <Text selectable={false} style={styles.kindTagText}>{isTask ? 'TASK' : isReport ? 'REPORT' : 'MESSAGE'}</Text>
      </View>
      {incoming ? <>
        <Text selectable={false} style={styles.flowWord}>from</Text>
        {message.from === 'user'
          ? <Text selectable={false} style={styles.flowPerson}>You</Text>
          : <RoleBadge handle={message.from} />}
      </> : <>
        <Icon name="arrowRight" color={colors.muted} size={12} stroke={2} />
        {targets.length
          ? targets.map(target => <RoleBadge key={target} handle={target} />)
          : <Text selectable={false} style={styles.flowPerson}>You</Text>}
      </>}
    </View>
    {body ? <Markdown body={body} style={styles.body} /> : null}
  </View>;
}

/** What one agent did in a run: asked for, then added to as the agent works, and asked for again when `source`
 * changes, which it does when the window may have missed some. */
function useSteps(source: StepsSource, runId: string, handle: string): Step[] {
  const [steps, setSteps] = useState<Step[]>([]);
  useEffect(() => {
    let wanted = true;
    const add = (more: Step[]) => setSteps(have => {
      const fresh = more.filter(step => !have.some(kept => kept.id === step.id));
      return fresh.length ? [...have, ...fresh] : have;
    });
    const off = source.listen(step => { if (step.runId === runId && step.handle === handle) add([step]); });
    source.load(runId, handle).then(kept => { if (wanted) add(kept); }, () => undefined);
    return () => { wanted = false; off(); };
  }, [source, runId, handle]);
  return steps;
}

/** One agent's whole log: its thread, and between the messages every tool it used and what its commands printed.
 * It follows the agent while it works, as long as the person stays at the end. */
function AgentLog({run, handle, doing, steps: source}: {run: Run; handle: string; doing?: Activity; steps: StepsSource}) {
  const {colors} = useTheme(); const styles = useStyles();
  const steps = useSteps(source, run.id, handle);
  const items = useMemo(() => (handle === 'orchestrator' ? orchestratorLog(run, steps) : agentLog(run, handle, steps)), [run, handle, steps]);
  if (!items.length && !doing?.working) {
    return <View style={styles.emptyAgent}>
      <Text selectable={false} style={styles.emptyAgentText}>No activity yet in this run.</Text>
    </View>;
  }
  return <FadingScroll surface={colors.panel} onward="end" label="Scroll to the end" follow={!!doing?.working} contentContainerStyle={[styles.content, styles.log]}>
    {items.map(item => (item.type === 'message'
      ? <View key={item.message.id} style={item.message.kind === 'review' || item.message.kind === 'error' ? undefined : styles.logEntryCard}>
        <Entry message={item.message} reader={handle} />
      </View>
      : <View key={item.key} style={styles.work}>
        {item.steps.map(step => <Did key={step.id} step={step} />)}
      </View>))}
    {doing?.working ? <View style={styles.now}>
      <Pulse />
      <Text selectable={false} numberOfLines={1} style={styles.nowText}>{doing.note || 'Working'}</Text>
    </View> : null}
  </FadingScroll>;
}

/** One step of a turn: a tool with what it was given, what a command printed, or something the agent wrote. */
function Did({step}: {step: Step}) {
  const styles = useStyles();
  if (step.kind === 'text') return <Markdown body={step.body} style={styles.said} />;
  if (step.kind === 'output') return <Mono text={step.body} most={OUTPUT_LINES} end boxed />;
  return <View style={styles.tool}>
    <View style={styles.node} />
    <Text selectable {...noFocusRing} style={styles.toolText}>{step.body}</Text>
    {step.detail ? <Mono text={step.detail} most={GIVEN_LINES} /> : null}
  </View>;
}

/** A command, or what one printed. A long one shows `most` lines, its last with `end`, and a line that opens the rest. */
function Mono({text, most, end, boxed}: {text: string; most: number; end?: boolean; boxed?: boolean}) {
  const styles = useStyles();
  const [whole, setWhole] = useState(false);
  const lines = text.split('\n');
  const long = lines.length > most;
  const shown = whole || !long ? text : end ? outputEnd(text, most).text : lines.slice(0, most).join('\n');
  const more = long ? <Hoverable accessibilityRole="button" hitSlop={6} onPress={() => setWhole(now => !now)}
    style={({hovered, pressed}) => [styles.more, hovered && {opacity: 0.8}, pressed && {opacity: 0.6}]}>
    <Text selectable={false} style={styles.moreText}>{whole ? 'Show less' : `Show all ${lines.length} lines`}</Text>
  </Hoverable> : null;
  return <View style={boxed ? styles.box : undefined}>
    {end ? more : null}
    <Text selectable {...noFocusRing} style={[styles.mono, boxed && styles.printed]}>{shown}</Text>
    {end ? null : more}
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  docked: {backgroundColor: colors.panel, borderLeftWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, flexShrink: 0},
  sash: {position: 'absolute', left: -4, top: 0, bottom: 0, width: 9, alignItems: 'center', zIndex: 10},
  sashLine: {width: 2, flex: 1, backgroundColor: 'transparent'},
  backdrop: {backgroundColor: colors.backdrop, zIndex: 3},
  floating: {position: 'absolute', top: 6, right: INSET, bottom: INSET, borderRadius: RADIUS, backgroundColor: colors.panel,
    shadowColor: colors.shadow, shadowRadius: 28, shadowOffset: {width: 0, height: 10}, zIndex: 4},
  floatingCard: {flex: 1, borderRadius: RADIUS, borderWidth: StyleSheet.hairlineWidth, overflow: 'hidden'},
  top: {height: 50, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 14, paddingRight: 10,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, gap: 6},
  titleRow: {flexDirection: 'row', alignItems: 'center', gap: 7, flex: 1, minWidth: 0},
  backTitle: {flexDirection: 'row', alignItems: 'center', gap: 7, flex: 1, minWidth: 0, marginLeft: -6},
  agentTitleCopy: {flex: 1, minWidth: 0, gap: 1},
  agentHeaderTitleRow: {flexDirection: 'row', alignItems: 'center', gap: 6},
  roleDotSmall: {width: 7, height: 7, borderRadius: 3.5},
  agentHeaderSub: {fontSize: 11.5, color: colors.muted},
  title: {fontSize: 14, fontWeight: '600', color: colors.text, flexShrink: 1},
  countBadge: {minWidth: 20, height: 18, borderRadius: 9, paddingHorizontal: 6, backgroundColor: colors.tag, alignItems: 'center', justifyContent: 'center'},
  countText: {fontSize: 11.5, fontWeight: '500', color: colors.tagText},
  topActions: {flexDirection: 'row', alignItems: 'center', gap: 2, flexShrink: 0},
  mentionButton: {height: 24, paddingHorizontal: 7},
  rosterContent: {paddingHorizontal: 10, paddingTop: 10, paddingBottom: 24, gap: 4},
  member: {flexDirection: 'row', alignItems: 'center', gap: 10, paddingHorizontal: 9, paddingVertical: 8, borderRadius: 10,
    borderWidth: StyleSheet.hairlineWidth, borderColor: 'transparent'},
  memberAccent: {width: 3, height: 22, borderRadius: 1.5, marginLeft: -3},
  memberBody: {flex: 1, minWidth: 0, gap: 2},
  memberHead: {flexDirection: 'row', alignItems: 'center', gap: 6, flexWrap: 'nowrap'},
  memberName: {fontSize: 13.5, fontWeight: '600', color: colors.text, flexShrink: 1},
  handleTag: {backgroundColor: colors.tag, borderRadius: 4, paddingHorizontal: 5, height: 17, justifyContent: 'center'},
  handleText: {fontSize: 11, color: colors.tagText},
  memberSub: {fontSize: 12, color: colors.muted},
  memberSubWorking: {color: colors.working, fontWeight: '500'},
  statusDotWrap: {position: 'absolute', right: -2, bottom: -2, width: 11, height: 11, borderRadius: 5.5, alignItems: 'center', justifyContent: 'center'},
  statusDot: {width: 7, height: 7, borderRadius: 3.5},
  divider: {height: StyleSheet.hairlineWidth, backgroundColor: colors.hairline, marginVertical: 6, marginHorizontal: 6},
  threadsShortcut: {flexDirection: 'row', alignItems: 'center', gap: 8, paddingHorizontal: 11, paddingVertical: 10, borderRadius: 11,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, backgroundColor: colors.raised},
  shortcutBody: {flex: 1, minWidth: 0, gap: 4},
  shortcutHead: {flexDirection: 'row', alignItems: 'center', gap: 7, flexWrap: 'wrap'},
  shortcutLabel: {fontSize: 13, fontWeight: '600', color: colors.text},
  emptyAgent: {flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24},
  emptyAgentText: {fontSize: 13.5, color: colors.muted, textAlign: 'center'},
  threadsContent: {paddingHorizontal: 12, paddingTop: 12, paddingBottom: 30, gap: 14},
  agentCard: {backgroundColor: colors.raised, borderRadius: 12, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder,
    borderLeftWidth: 3, overflow: 'hidden'},
  agentCardHead: {flexDirection: 'row', alignItems: 'center', gap: 9, paddingHorizontal: 11, paddingVertical: 10,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  agentCardIdentity: {flex: 1, minWidth: 0, gap: 2},
  agentCardTitleRow: {flexDirection: 'row', alignItems: 'center', gap: 6},
  agentCardRole: {fontSize: 13.5, fontWeight: '600', color: colors.text, flexShrink: 1},
  agentCardProvider: {fontSize: 11.5, color: colors.muted},
  agentCardRight: {flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 0},
  logCue: {fontSize: 11.5, fontWeight: '500', color: colors.muted},
  agentCardBody: {paddingHorizontal: 12, paddingVertical: 10, gap: 12},
  entryDivider: {paddingTop: 12, borderTopWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  entry: {gap: 7, minWidth: 0, flexShrink: 1},
  entryHead: {flexDirection: 'row', alignItems: 'center', gap: 6, flexWrap: 'wrap'},
  kindTag: {backgroundColor: colors.tag, borderRadius: 4, paddingHorizontal: 5, height: 18, justifyContent: 'center'},
  kindTagText: {fontSize: 10, fontWeight: '700', letterSpacing: 0.4, color: colors.tagText},
  flowWord: {fontSize: 11.5, color: colors.muted},
  flowPerson: {fontSize: 12, fontWeight: '600', color: colors.text},
  reviewCard: {borderRadius: 10, borderWidth: 1, borderLeftWidth: 3, paddingHorizontal: 11, paddingVertical: 10, gap: 8},
  reviewHead: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 8, flexWrap: 'wrap'},
  reviewTitleGroup: {flexDirection: 'row', alignItems: 'center', gap: 6, flexWrap: 'wrap', flexShrink: 1},
  reviewLabel: {fontSize: 12.5, fontWeight: '600'},
  errorCard: {borderRadius: 10, paddingHorizontal: 11, paddingVertical: 10, gap: 6},
  errorHeading: {fontSize: 12.5, fontWeight: '600'},
  body: {fontSize: 13.5, lineHeight: 20},
  content: {paddingHorizontal: 12, paddingTop: 12, paddingBottom: 30, gap: 12},
  log: {gap: 12},
  logEntryCard: {backgroundColor: colors.raised, borderRadius: 11, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline,
    paddingHorizontal: 12, paddingVertical: 10},
  work: {marginLeft: 6, paddingLeft: 16, paddingVertical: 2, gap: 10, borderLeftWidth: 1, borderColor: colors.hairline, minWidth: 0},
  tool: {gap: 3, minWidth: 0},
  node: {position: 'absolute', left: -20, top: 6.5, width: 7, height: 7, borderRadius: 3.5, backgroundColor: colors.panel, borderWidth: 1.5, borderColor: colors.faint},
  toolText: {fontSize: 13, lineHeight: 19, color: colors.secondary},
  said: {fontSize: 13, lineHeight: 19, color: colors.secondary},
  mono: {fontFamily: mono, fontSize: 12, lineHeight: 17, color: colors.muted},
  box: {backgroundColor: colors.code, borderRadius: 9, paddingHorizontal: 11, paddingVertical: 8, gap: 4},
  printed: {color: colors.secondary},
  more: {alignSelf: 'flex-start'},
  moreText: {fontSize: 12, lineHeight: 17, color: colors.muted, fontWeight: '500'},
  now: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 20},
  nowText: {fontSize: 13, color: colors.muted, flexShrink: 1},
}));
