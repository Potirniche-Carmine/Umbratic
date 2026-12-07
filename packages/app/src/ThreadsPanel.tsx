import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Animated, PanResponder, Pressable, StyleSheet, Text, View} from 'react-native';
import {Avatar, CircleDot, CircleFill} from './Avatar';
import {Pulse} from './Chat';
import {mono} from './colors';
import {AnimatedChevron, Hoverable} from './controls';
import {useEscape} from './escape';
import {FadingScroll} from './FadingScroll';
import {copyText, cursorStyle, hoverProps, lockDragCursor, noFocusRing, useHoverCursor} from './host';
import {Icon} from './Icon';
import {FileLink, Markdown, namesFile} from './Markdown';
import {useViewport} from './Portal';
import type {Activity, Agent, Message, Provider, Step} from './protocol';
import {agentLog, caption, outputEnd, subAgents, thread, threadBody, type LogItem, type Run} from './runs';
import {agentSummary, leadWaitNote, roleLabel} from './team';
import {themed, useTheme} from './theme';

export const MIN_PANEL_WIDTH = 260;
export const DEFAULT_PANEL_WIDTH = 300;
export const MAX_PANEL_WIDTH = 540;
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

/** Non-scaling header button so fast clicks on Back or Close never drop mid-press during live activity updates. */
const PanelHeaderButton = memo(function PanelHeaderButton({icon, label, size = 16, onPress}: {
  icon: 'close' | 'chevronLeft'; label: string; size?: number; onPress: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Hoverable accessibilityRole="button" accessibilityLabel={label} onPress={onPress} hitSlop={8}
    style={({hovered, pressed}) => [styles.headerButton, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
    {({hovered}) => <Icon name={icon} color={hovered ? colors.text : colors.muted} size={size} />}
  </Hoverable>;
});

/** Full activity log for the lead, including main messages and tool steps in order. */
function leadLog(run: Run, steps: Step[]): LogItem[] {
  const did = steps.filter(step => step.runId === run.id && step.handle === 'lead').sort((a, b) => a.id - b.id);
  const relevant = run.messages.filter(message => message.from === 'lead' || message.to.includes('lead'));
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
 * The docked right-hand sidebar: shows everyone in the chat with live status, drills into any agent clicked from the
 * roster or named in the chat, and opens a run's sub-agent threads. Always stays docked beside the chat at a constant
 * user-resizable width without dimming or covering the conversation.
 */
export const ThreadsPanel = memo(function ThreadsPanel({open, view, width, runs, agents, asNeeded, providers, activity, last, working, userName, steps, paused, onView, onResize, onResizeEnd, onEditProfile, onOpenFile, onClose}: {
  open: boolean;
  view: PanelView;
  width: number;
  runs: Run[];
  agents: Agent[];
  /** True on an automatic team, which has as many workers as Settings allows: the list of the team then names a
   * worker only once it has been given work. */
  asNeeded: boolean;
  providers: Provider[];
  activity: Record<string, Activity>;
  /** The last tool each agent used, by handle. */
  last: Record<string, Step>;
  working: boolean;
  userName?: string;
  steps: StepsSource;
  paused?: boolean;
  onView: (next: PanelView) => void;
  onResize?: (width: number) => void;
  onResizeEnd?: (width: number) => void;
  onEditProfile?: () => void;
  onOpenFile?: (path: string) => void;
  onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const viewport = useViewport();
  const maxWidth = Math.max(220, Math.min(MAX_PANEL_WIDTH, Math.round(viewport.width * 0.48)));
  const minWidth = Math.min(MIN_PANEL_WIDTH, maxWidth);
  const clampedPropWidth = Math.max(minWidth, Math.min(maxWidth, width));

  // Drive live drag width through an Animated.Value updated at most once per animation frame so dragging the sash
  // never triggers React reconciliation of the sidebar's messages, logs, or scroll views.
  const widthAnim = useRef(new Animated.Value(clampedPropWidth)).current;
  const resizingRef = useRef(false);
  const currentWidth = useRef(clampedPropWidth);
  const pendingWidth = useRef<number | null>(null);
  const dragRaf = useRef<number | null>(null);
  useEffect(() => {
    if (!resizingRef.current) {
      currentWidth.current = clampedPropWidth;
      widthAnim.setValue(clampedPropWidth);
    }
  }, [clampedPropWidth, widthAnim]);

  const [sashHovered, setSashHovered] = useState(false);
  const [resizing, setResizing] = useState(false);
  const startWidth = useRef(clampedPropWidth);
  const minWidthRef = useRef(minWidth);
  minWidthRef.current = minWidth;
  const maxWidthRef = useRef(maxWidth);
  maxWidthRef.current = maxWidth;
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
      const target = pendingWidth.current;
      if (target !== null && target !== currentWidth.current) {
        currentWidth.current = target;
        widthAnim.setValue(target);
      }
    };
    const finish = () => {
      if (dragRaf.current !== null) {
        cancelAnimationFrame(dragRaf.current);
        flushWidth();
      }
      pendingWidth.current = null;
      resizingRef.current = false;
      setResizing(false);
      lockDragCursor(null);
      const finalWidth = lastDraggedWidth.current;
      if (finalWidth !== null) {
        currentWidth.current = finalWidth;
        widthAnim.setValue(finalWidth);
        onResizeRef.current?.(finalWidth);
        onResizeEndRef.current?.(finalWidth);
      }
    };
    return PanResponder.create({
      onStartShouldSetPanResponder: () => true,
      onMoveShouldSetPanResponder: (_, g) => Math.abs(g.dx) > 2,
      onPanResponderTerminationRequest: () => false,
      onPanResponderGrant: () => {
        startWidth.current = currentWidth.current;
        lastDraggedWidth.current = currentWidth.current;
        pendingWidth.current = currentWidth.current;
        resizingRef.current = true;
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
  }, [widthAnim]);

  const canGoBack = view.kind !== 'roster';
  const goRoster = useCallback(() => onView({kind: 'roster'}), [onView]);
  const goBack = useCallback(() => {
    if (view.kind === 'agent' && view.backToThreads && view.runId) onView({kind: 'threads', runId: view.runId});
    else onView({kind: 'roster'});
  }, [view, onView]);
  useEscape(goBack, open && canGoBack);

  const selectAgentFromRoster = useCallback((handle: string) => onView({kind: 'agent', handle}), [onView]);
  const selectAgentFromThreads = useCallback((handle: string, runId: string) => {
    onView({kind: 'agent', handle, runId, backToThreads: true});
  }, [onView]);

  const latestRun = runs[runs.length - 1] ?? null;
  const threadsRun = view.kind === 'threads' ? runs.find(run => run.id === view.runId) ?? null : null;
  const agentRun = view.kind === 'agent' ? resolveRun(runs, view.handle, view.runId, working) : null;
  const liveActivity = working ? activity : NOBODY;
  const needsLeadWait = view.kind === 'roster' || (view.kind === 'agent' && view.handle === 'lead');
  const leadWait = needsLeadWait ? leadWaitNote(agents, liveActivity, working) : null;

  const listed = useMemo(() => {
    if (view.kind !== 'roster') return agents;
    if (!asNeeded) return agents;
    const given = new Set<string>();
    for (let i = 0; i < runs.length; i++) {
      const subs = subAgents(runs[i]);
      for (let j = 0; j < subs.length; j++) given.add(subs[j]);
    }
    return agents.filter(agent => agent.role !== 'worker' || given.has(agent.handle) || liveActivity[agent.handle]?.working);
  }, [view.kind, asNeeded, runs, agents, liveActivity]);

  if (!open) return null;

  let agentDoing: Activity | undefined;
  if (view.kind === 'agent' && working && (!agentRun || agentRun === latestRun)) {
    agentDoing = liveActivity[view.handle];
    if (!agentDoing?.working && view.handle === 'lead' && leadWait) {
      agentDoing = {workstreamId: '', handle: 'lead', working: true, note: leadWait};
    }
  }

  return <Animated.View accessibilityLabel="Team panel" style={[styles.docked, {width: widthAnim}]}>
    <View {...sashPan.panHandlers} {...hoverProps(setSashHovered)} accessibilityLabel="Resize team panel" style={[styles.sash, cursorStyle('col-resize')]}>
      <View style={[styles.sashLine, (sashHovered || resizing) && {backgroundColor: colors.muted}]} />
    </View>
    <View style={styles.panelBody} pointerEvents={resizing ? 'none' : 'auto'}>
      {view.kind === 'threads' && threadsRun ? (
        <ThreadsView run={threadsRun} agents={agents} activity={working && threadsRun === latestRun ? activity : NOBODY}
          paused={paused} onBack={goRoster} onSelectAgent={selectAgentFromThreads}
          onOpenFile={onOpenFile} onDismiss={goRoster} />
      ) : view.kind === 'agent' ? (
        <AgentView handle={view.handle} run={agentRun} agents={agents} providers={providers}
          doing={agentDoing} steps={steps} paused={paused}
          backLabel={view.backToThreads ? 'Back to sub-agent threads' : 'Back to team'}
          onBack={goBack} onOpenFile={onOpenFile} onDismiss={goRoster} />
      ) : (
        <RosterView agents={listed} activity={liveActivity} last={last} working={working} leadWait={leadWait} userName={userName}
          paused={paused} onSelectAgent={selectAgentFromRoster} onEditProfile={onEditProfile} onClose={onClose} />
      )}
    </View>
  </Animated.View>;
});

/** A face, with a Discord-style status dot cutout at its bottom-right corner. */
function Face({provider, userName, size, status, ring, paused}: {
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

/** A Discord-style role group heading: role title and member count, e.g. "Lead — 1". */
function RoleHeading({label, count, first}: {label: string; count: number; first?: boolean}) {
  const styles = useStyles();
  return <Text selectable={false} numberOfLines={1} style={[styles.roleHeading, first && styles.roleHeadingFirst]}>
    {`${label} — ${count}`}
  </Text>;
}

/** One agent's row in the sidebar: avatar with status badge, provider name, and current or last activity underneath. */
function RosterMember({agent, indexTag, active, step, paused, onSelect}: {
  agent: Agent; indexTag?: string; active: boolean; step: string | null; paused?: boolean; onSelect: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Hoverable accessibilityRole="button" accessibilityLabel={`Inspect ${roleLabel(agent.handle)}, ${agent.name}`}
    onPress={onSelect}
    style={({hovered, pressed}) => [styles.member, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
    {({hovered}) => <>
      <Face provider={agent.provider} size={32} status={active ? 'working' : 'online'} ring={hovered ? colors.fill : colors.panel} paused={paused} />
      <View style={styles.memberBody}>
        <View style={styles.memberHead}>
          <Text selectable={false} numberOfLines={1} style={styles.memberName}>{agent.name}</Text>
          {indexTag ? <Text selectable={false} style={styles.memberIndex}>{indexTag}</Text> : null}
        </View>
        {step ? (active
          ? <View style={styles.memberActivityRow}>
            <Pulse size={6} paused={paused} />
            <Text selectable={false} numberOfLines={1} style={styles.memberActivityActive}>{step}</Text>
          </View>
          : <Text selectable={false} numberOfLines={1} style={styles.memberActivity}>{step}</Text>) : null}
      </View>
      <View style={styles.chevronSlot}>
        {hovered ? <AnimatedChevron hovered color={colors.faint} activeColor={colors.text} size={14} /> : null}
      </View>
    </>}
  </Hoverable>;
}

/** Everyone in this workstream, grouped cleanly by role like Discord's member list. */
const RosterView = memo(function RosterView({agents, activity, last, working, leadWait, userName, paused, onSelectAgent, onEditProfile, onClose}: {
  agents: Agent[]; activity: Record<string, Activity>; last: Record<string, Step>; working: boolean; leadWait: string | null; userName?: string;
  paused?: boolean; onSelectAgent: (handle: string) => void; onEditProfile?: () => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const started = agents.some(agent => activity[agent.handle]?.working);
  const displayName = userName?.trim() || 'You';

  const leads = agents.filter(agent => agent.role === 'lead');
  const workers = agents.filter(agent => agent.role === 'worker');
  const reviewers = agents.filter(agent => agent.role === 'reviewer');
  const workerCounts = useMemo(() => {
    const counts = new Map<string, number>();
    for (const worker of workers) counts.set(worker.name, (counts.get(worker.name) ?? 0) + 1);
    return counts;
  }, [workers]);

  const groups: {key: string; label: string; list: Agent[]}[] = [
    ...(leads.length ? [{key: 'lead', label: 'Lead', list: leads}] : []),
    ...(workers.length ? [{key: 'workers', label: workers.length === 1 ? 'Worker' : 'Workers', list: workers}] : []),
    ...(reviewers.length ? [{key: 'reviewer', label: 'Reviewer', list: reviewers}] : []),
  ];

  const renderAgent = (agent: Agent) => {
    const waiting = agent.handle === 'lead' && !!leadWait;
    const active = waiting || (working && (started ? !!activity[agent.handle]?.working : agent.handle === 'lead'));
    const step = waiting
      ? leadWait
      : active
        ? (activity[agent.handle]?.note || (started ? 'Working…' : 'Thinking…'))
        : last[agent.handle]?.body ?? null;
    const dupWorker = agent.role === 'worker' && (workerCounts.get(agent.name) ?? 0) > 1;
    const workerNum = dupWorker ? /^worker-(\d+)$/.exec(agent.handle)?.[1] : undefined;
    return <RosterMember key={agent.handle} agent={agent} indexTag={workerNum ? `#${workerNum}` : undefined}
      active={active} step={step} paused={paused} onSelect={() => onSelectAgent(agent.handle)} />;
  };

  return <>
    <View style={styles.top}>
      <Text selectable={false} numberOfLines={1} style={styles.title}>In this chat</Text>
      <View style={styles.topActions}>
        <PanelHeaderButton icon="close" label="Close team panel" onPress={onClose} />
      </View>
    </View>
    <FadingScroll surface={colors.panel} onward="page" label="Scroll down" contentContainerStyle={styles.rosterContent}>
      <RoleHeading label="You" count={1} first />
      <Hoverable accessibilityRole="button" accessibilityLabel={userName?.trim() ? `${displayName}, edit your name` : 'Set your name'}
        onPress={onEditProfile}
        style={({hovered, pressed}) => [styles.member, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
        {({hovered}) => <>
          <Face userName={userName} size={32} status="online" ring={hovered ? colors.fill : colors.panel} paused={paused} />
          <View style={styles.memberBody}>
            <Text selectable={false} numberOfLines={1} style={styles.memberName}>{displayName}</Text>
          </View>
        </>}
      </Hoverable>

      {groups.map(group => <View key={group.key}>
        <RoleHeading label={group.label} count={group.list.length} />
        {group.list.map(renderAgent)}
      </View>)}
    </FadingScroll>
  </>;
});

/** One sub-agent's card in the Sub-agent threads view: who it is, which opens everything it did, and its thread. */
const SubAgentCard = memo(function SubAgentCard({handle, provider, name, messages, working, paused, onSelect, onOpenFile}: {
  handle: string; provider: Provider['id'] | null; name: string; messages: Message[]; working: boolean; paused?: boolean; onSelect: () => void; onOpenFile?: (path: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View style={styles.agentCard}>
    <Hoverable accessibilityRole="button" accessibilityLabel={`Everything ${roleLabel(handle)} did`}
      onPress={onSelect}
      style={({hovered, pressed}) => [styles.agentCardHead, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
      {({hovered}) => <>
        <Face provider={provider} size={26} status={working ? 'working' : undefined} ring={hovered ? colors.fill : colors.raised} paused={paused} />
        <View style={styles.agentCardIdentity}>
          <Text selectable={false} numberOfLines={1} style={styles.agentCardRole}>{name}</Text>
          <Text selectable={false} numberOfLines={1} style={styles.agentCardProvider}>{roleLabel(handle)}</Text>
        </View>
        <AnimatedChevron hovered={hovered} color={colors.muted} activeColor={colors.text} size={14} />
      </>}
    </Hoverable>
    <View style={styles.agentCardBody}>
      {messages.map((message, index) => <View key={message.id} style={index > 0 ? styles.entryDivider : undefined}>
        <Entry message={message} reader={handle} onOpenFile={onOpenFile} />
      </View>)}
    </View>
  </View>;
});

/** Every sub-agent's thread for one delegated run, each in its own card. */
const ThreadsView = memo(function ThreadsView({run, agents, activity, paused, onBack, onSelectAgent, onOpenFile, onDismiss}: {
  run: Run; agents: Agent[]; activity: Record<string, Activity>; paused?: boolean;
  onBack: () => void; onSelectAgent: (handle: string, runId: string) => void; onOpenFile?: (path: string) => void; onDismiss: () => void;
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
        <PanelHeaderButton icon="chevronLeft" label="Back to team" size={17} onPress={onBack} />
        <Text selectable={false} numberOfLines={1} style={styles.title}>Sub-agent threads</Text>
      </View>
      <View style={styles.topActions}>
        <PanelHeaderButton icon="close" label="Back to team" onPress={onDismiss} />
      </View>
    </View>
    <FadingScroll surface={colors.panel} onward="page" label="Scroll down" contentContainerStyle={styles.threadsContent}>
      {subAgents(run).map(handle => {
        const {provider, name} = who(handle);
        return <SubAgentCard key={handle} handle={handle} provider={provider} name={name}
          messages={thread(run, handle)} working={!!activity[handle]?.working} paused={paused}
          onSelect={() => onSelectAgent(handle, run.id)} onOpenFile={onOpenFile} />;
      })}
    </FadingScroll>
  </>;
});

/** One agent: its name, role, full model/effort summary, and full turn-by-turn log. */
const AgentView = memo(function AgentView({handle, run, agents, providers, doing, steps, paused, backLabel, onBack, onOpenFile, onDismiss}: {
  handle: string; run: Run | null; agents: Agent[]; providers: Provider[]; doing?: Activity; steps: StepsSource;
  paused?: boolean; backLabel: string; onBack: () => void; onOpenFile?: (path: string) => void; onDismiss: () => void;
}) {
  const styles = useStyles();
  const agent = agents.find(item => item.handle === handle);
  const written = run?.messages.find(message => message.from === handle)?.author;
  const provider = written?.provider ?? agent?.provider ?? null;
  const displayName = agent?.name ?? written?.name ?? roleLabel(handle);
  const summary = agent ? agentSummary(agent, providers) : (written?.name ?? roleLabel(handle));

  return <>
    <View style={styles.top}>
      <View style={styles.backTitle}>
        <PanelHeaderButton icon="chevronLeft" label={backLabel} size={17} onPress={onBack} />
        <Face provider={provider} size={26} status={doing?.working ? 'working' : 'online'} paused={paused} />
        <View style={styles.agentTitleCopy}>
          <View style={styles.agentTitleLine}>
            <Text selectable={false} numberOfLines={1} style={styles.title}>{displayName}</Text>
            <View style={styles.roleTag}><Text selectable={false} style={styles.roleTagText}>{roleLabel(handle)}</Text></View>
          </View>
          <Text selectable={false} numberOfLines={1} style={styles.agentHeaderSub}>{summary}</Text>
        </View>
      </View>
      <View style={styles.topActions}>
        <PanelHeaderButton icon="close" label="Back to team" onPress={onDismiss} />
      </View>
    </View>
    {run
      ? <AgentLog key={`${run.id}:${handle}`} run={run} handle={handle} doing={doing} steps={steps} paused={paused} onOpenFile={onOpenFile} />
      : <View style={styles.emptyAgent}>
        {doing?.working
          ? <View style={styles.now}><Pulse paused={paused} /><Text selectable={false} style={styles.nowText}>{doing.note || 'Thinking…'}</Text></View>
          : <Text selectable={false} style={styles.emptyAgentText}>No activity yet in this workstream.</Text>}
      </View>}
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
    <Icon name={copied ? 'check' : 'copy'} color={copied ? colors.text : colors.muted} size={11.5} />
    <Text selectable={false} style={[styles.entryCopyText, copied && {color: colors.text}]}>{copied ? 'Copied' : 'Copy'}</Text>
  </Pressable>;
}

/** One message of a thread: a line saying what it is, with the reviewer's verdict marked, and under it what was written. */
const Entry = memo(function Entry({message, reader, onOpenFile}: {message: Message; reader: string; onOpenFile?: (path: string) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const [keepCopy, setKeepCopy] = useState(false);
  const said = caption(message, reader);
  const body = threadBody(message);
  const failed = said.tone === 'error';
  const showCopy = !!body && (hovered || keepCopy);
  return <View {...hoverProps(setHovered)} style={styles.entry}>
    <View style={styles.entryHead}>
      <View style={styles.entryHeadTitle}>
        {said.tone === 'plain' ? null
          : <Icon name={said.tone === 'pass' ? 'circleCheck' : 'circleAlert'} size={13} stroke={2}
            color={said.tone === 'pass' ? colors.pass : failed ? colors.danger : colors.fail} />}
        <Text selectable={false} numberOfLines={1} style={[styles.caption, failed && {color: colors.danger}]}>{said.text}</Text>
      </View>
      {showCopy ? <EntryCopyButton body={body} label={said.text} onKeepVisible={setKeepCopy} /> : null}
    </View>
    {body ? <Markdown body={body} style={failed ? styles.bodyFailed : styles.body} onFilePress={onOpenFile} /> : null}
  </View>;
});

/** What one agent did in a run: asked for, then added to as the agent works, and asked for again when `source`
 * changes, which it does when the window may have missed some. */
function useSteps(source: StepsSource, runId: string, handle: string): Step[] {
  const [steps, setSteps] = useState<Step[]>([]);
  useEffect(() => {
    let wanted = true;
    const add = (more: Step[]) => {
      if (!more.length) return;
      setSteps(have => {
        if (!have.length) return more;
        if (more.length === 1) {
          const id = more[0].id;
          for (let i = have.length - 1; i >= 0; i--) if (have[i].id === id) return have;
          return [...have, more[0]];
        }
        const seen = new Set<number>();
        for (let i = 0; i < have.length; i++) seen.add(have[i].id);
        let fresh: Step[] | null = null;
        for (let i = 0; i < more.length; i++) {
          const step = more[i];
          if (seen.has(step.id)) continue;
          seen.add(step.id);
          if (!fresh) fresh = [];
          fresh.push(step);
        }
        return fresh ? [...have, ...fresh] : have;
      });
    };
    const off = source.listen(step => { if (step.runId === runId && step.handle === handle) add([step]); });
    source.load(runId, handle).then(kept => { if (wanted) add(kept); }, () => undefined);
    return () => { wanted = false; off(); };
  }, [source, runId, handle]);
  return steps;
}

/** One agent's whole log: its thread, and between the messages every tool it used and what its commands printed.
 * It follows the agent while it works, as long as the person stays at the end. */
const AgentLog = memo(function AgentLog({run, handle, doing, steps: source, paused, onOpenFile}: {
  run: Run; handle: string; doing?: Activity; steps: StepsSource; paused?: boolean; onOpenFile?: (path: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const steps = useSteps(source, run.id, handle);
  const items = useMemo(() => (handle === 'lead' ? leadLog(run, steps) : agentLog(run, handle, steps)), [run, handle, steps]);
  if (!items.length && !doing?.working) {
    return <View style={styles.emptyAgent}>
      <Text selectable={false} style={styles.emptyAgentText}>No activity yet in this run.</Text>
    </View>;
  }
  return <FadingScroll surface={colors.panel} onward="end" label="Scroll to the end" follow={!!doing?.working} contentContainerStyle={[styles.content, styles.log]}>
    {items.map(item => (item.type === 'message'
      ? <View key={item.message.id} style={styles.logEntryCard}>
        <Entry message={item.message} reader={handle} onOpenFile={onOpenFile} />
      </View>
      : <View key={item.key} style={styles.work}>
        {item.steps.map(step => <Did key={step.id} step={step} onOpenFile={onOpenFile} />)}
      </View>))}
    {doing?.working ? <View style={styles.now}>
      <Pulse paused={paused} />
      <Text selectable={false} numberOfLines={1} style={styles.nowText}>{doing.note || 'Working'}</Text>
    </View> : null}
  </FadingScroll>;
});

/** One step of a turn: a tool with what it was given, what a command printed, or something the agent wrote. */
const Did = memo(function Did({step, onOpenFile}: {step: Step; onOpenFile?: (path: string) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  if (step.kind === 'text') return <Markdown body={step.body} style={styles.said} onFilePress={onOpenFile} />;
  if (step.kind === 'output') return <Mono text={step.body} most={OUTPUT_LINES} end boxed />;
  const detailLines = step.detail ? step.detail.split('\n').map(line => line.trim()).filter(Boolean) : [];
  const detailFiles = onOpenFile && detailLines.length > 0 && detailLines.length <= 20 && detailLines.every(namesFile) ? detailLines : null;
  const bodyMatch = !detailFiles && onOpenFile ? /^(Reading|Editing|Writing)\s+(.+)$/.exec(step.body.trim()) : null;
  const bodyFile = bodyMatch && namesFile(bodyMatch[2]) ? {verb: bodyMatch[1], path: bodyMatch[2]} : null;
  return <View style={styles.tool}>
    <View style={styles.node}><CircleFill size={8} fill={colors.panel} stroke={colors.faint} strokeWidth={1.5} /></View>
    {bodyFile && onOpenFile
      ? <Text selectable {...noFocusRing} style={styles.toolText}>
        {`${bodyFile.verb} `}
        <FileLink code={bodyFile.path} onPress={onOpenFile} style={styles.toolFile} />
      </Text>
      : <Text selectable {...noFocusRing} style={styles.toolText}>{step.body}</Text>}
    {step.detail ? (detailFiles && onOpenFile
      ? <View style={styles.detailFiles}>
        {detailFiles.map((file, index) => (
          <Hoverable key={index} press={0.985} accessibilityRole="link" accessibilityLabel={`Open ${file}`}
            onPress={() => onOpenFile(file)}
            style={({hovered, pressed}) => [styles.detailFileRow, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
            <Icon name="file" color={colors.link} size={12} />
            <Text selectable={false} numberOfLines={1} style={styles.detailFileText}>{file}</Text>
          </Hoverable>
        ))}
      </View>
      : <Mono text={step.detail} most={GIVEN_LINES} />) : null}
  </View>;
});

/** Slices the first `most` lines of `text` and counts total lines without allocating a full split array. */
function outputStart(text: string, most: number): {text: string; lines: number; cut: boolean} {
  let newlines = 0;
  let cutPos = -1;
  let scan = 0;
  while (scan < text.length) {
    const next = text.indexOf('\n', scan);
    if (next < 0) break;
    newlines++;
    if (newlines === most && cutPos < 0) cutPos = next;
    scan = next + 1;
  }
  const lines = newlines + 1;
  return cutPos >= 0 ? {text: text.slice(0, cutPos), lines, cut: true} : {text, lines, cut: false};
}

/** A command, or what one printed. A long one shows `most` lines, its last with `end`, and a line that opens the rest. */
const Mono = memo(function Mono({text, most, end, boxed}: {text: string; most: number; end?: boolean; boxed?: boolean}) {
  const styles = useStyles();
  const [whole, setWhole] = useState(false);
  const clipped = useMemo(() => (end ? outputEnd(text, most) : outputStart(text, most)), [text, most, end]);
  const shown = whole || !clipped.cut ? text : clipped.text;
  const more = clipped.cut ? <Hoverable accessibilityRole="button" hitSlop={6} onPress={() => setWhole(now => !now)}
    style={({hovered, pressed}) => [styles.more, hovered && {opacity: 0.8}, pressed && {opacity: 0.6}]}>
    <Text selectable={false} style={styles.moreText}>{whole ? 'Show less' : `Show all ${clipped.lines} lines`}</Text>
  </Hoverable> : null;
  return <View style={boxed ? styles.box : styles.monoWrap}>
    {end ? more : null}
    <Text selectable {...noFocusRing} style={[styles.mono, boxed && styles.printed]}>{shown}</Text>
    {end ? null : more}
  </View>;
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
  headerButton: {width: 28, height: 28, borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
  rosterContent: {paddingHorizontal: 10, paddingTop: 12, paddingBottom: 24, gap: 2},
  roleHeading: {fontSize: 12, fontWeight: '600', color: colors.muted, paddingHorizontal: 8, marginTop: 14, marginBottom: 4},
  roleHeadingFirst: {marginTop: 2},
  member: {flexDirection: 'row', alignItems: 'center', gap: 10, paddingHorizontal: 8, paddingVertical: 6, borderRadius: 8},
  memberBody: {flex: 1, minWidth: 0, justifyContent: 'center', gap: 1},
  memberHead: {flexDirection: 'row', alignItems: 'center', gap: 5, minWidth: 0},
  memberName: {fontSize: 14, lineHeight: 19, fontWeight: '600', color: colors.text, flexShrink: 1},
  memberIndex: {fontSize: 11.5, fontWeight: '500', color: colors.muted, flexShrink: 0},
  memberActivityRow: {flexDirection: 'row', alignItems: 'center', gap: 5, minWidth: 0},
  memberActivityActive: {fontSize: 12, lineHeight: 16, color: colors.secondary, flexShrink: 1},
  memberActivity: {fontSize: 12, lineHeight: 16, color: colors.muted, flexShrink: 1},
  chevronSlot: {width: 14, height: 14, alignItems: 'center', justifyContent: 'center'},
  statusCorner: {position: 'absolute', right: -2, bottom: -2, alignItems: 'center', justifyContent: 'center'},
  emptyAgent: {flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24},
  emptyAgentText: {fontSize: 13.5, color: colors.muted, textAlign: 'center'},
  threadsContent: {paddingHorizontal: 12, paddingTop: 12, paddingBottom: 30, gap: 14},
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
  body: {fontSize: 13.5, lineHeight: 20},
  bodyFailed: {fontSize: 13.5, lineHeight: 20, color: colors.danger},
  content: {paddingHorizontal: 12, paddingTop: 12, paddingBottom: 30, gap: 12},
  log: {gap: 12},
  logEntryCard: {width: '100%', minWidth: 0, backgroundColor: colors.raised, borderRadius: 11, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline,
    paddingHorizontal: 12, paddingVertical: 10, overflow: 'hidden'},
  work: {marginLeft: 6, paddingLeft: 16, paddingVertical: 2, gap: 10, borderLeftWidth: 1, borderColor: colors.hairline, minWidth: 0, maxWidth: '100%'},
  tool: {gap: 3, minWidth: 0, maxWidth: '100%'},
  node: {position: 'absolute', left: -20.5, top: 6, width: 8, height: 8, alignItems: 'center', justifyContent: 'center'},
  toolText: {fontSize: 13, lineHeight: 19, color: colors.secondary, flexShrink: 1},
  toolFile: {lineHeight: 19},
  detailFiles: {gap: 2, alignItems: 'flex-start', minWidth: 0, maxWidth: '100%'},
  detailFileRow: {flexDirection: 'row', alignItems: 'center', gap: 5, maxWidth: '100%', paddingHorizontal: 6, paddingVertical: 2, marginLeft: -6, borderRadius: 6},
  detailFileText: {fontFamily: mono, fontSize: 12, lineHeight: 17, color: colors.link, flexShrink: 1},
  said: {fontSize: 13, lineHeight: 19, color: colors.secondary},
  monoWrap: {minWidth: 0, maxWidth: '100%'},
  mono: {fontFamily: mono, fontSize: 12, lineHeight: 17, color: colors.muted, flexShrink: 1},
  box: {width: '100%', minWidth: 0, backgroundColor: colors.code, borderRadius: 9, paddingHorizontal: 11, paddingVertical: 8, gap: 4, overflow: 'hidden'},
  printed: {color: colors.secondary},
  more: {alignSelf: 'flex-start'},
  moreText: {fontSize: 12, lineHeight: 17, color: colors.muted, fontWeight: '500'},
  now: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 20},
  nowText: {fontSize: 13, color: colors.muted, flexShrink: 1},
}));
