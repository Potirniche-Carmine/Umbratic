import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Animated, PanResponder, Pressable, StyleSheet, Text, View} from 'react-native';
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
import type {Activity, Agent, Message, Provider, Step, TeamMode} from './protocol';
import {agentLog, caption, firstLines, subAgents, thread, threadBody, type LogItem, type Run} from './runs';
import {SUBAGENT, agentEffortLabel, agentModelName, agentStatus, agentWorkingLabel, authorModelName, leadWaitNote, roleLabel} from './team';
import {themed, useTheme} from './theme';
import {Steps, useNote, useSteps, type StepsSource} from './Work';

export const MIN_PANEL_WIDTH = 260;
export const DEFAULT_PANEL_WIDTH = 300;
export const MAX_PANEL_WIDTH = 540;
const EMPTY_MESSAGES: Message[] = [];

/** What the right-hand side panel is currently showing. */
export type PanelView =
  | {kind: 'roster'}
  | {kind: 'threads'; runId: string}
  | {kind: 'agent'; handle: string; runId?: string; backToThreads?: boolean};

const NOBODY: Record<string, Activity> = {};

/** Non-scaling header button so fast clicks on Back or Close never drop mid-press during live activity updates. */
const PanelHeaderButton = memo(function PanelHeaderButton({icon, label, size = 16, onPress}: {
  icon: 'close' | 'chevronLeft'; label: string; size?: number; onPress: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Hoverable accessibilityRole="button" accessibilityLabel={label} onPress={onPress} hitSlop={8}
    style={({hovered, pressed}) => [styles.headerButton, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
    {({hovered}) => <Icon name={icon} color={hovered ? colors.text : colors.secondary} size={size} />}
  </Hoverable>;
});

/** Full activity log for the lead, including tool steps and incoming reports in order while hiding the user prompt,
 * delegated tasks/reviewer handoffs (shown in those agents' own views), and what the lead wrote to the person, which
 * the chat shows. */
function leadLog(run: Run, steps: Step[]): LogItem[] {
  const did = steps.filter(step => step.runId === run.id && step.handle === 'lead').sort((a, b) => a.id - b.id);
  const relevant = run.messages.filter(message => {
    if (message.from === 'user') return false;
    if (message.from === 'lead' && !message.main && (message.kind === 'task' || message.to.includes('reviewer'))) return false;
    return message.from === 'lead' || message.to.includes('lead');
  });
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
    if (!(message.from === 'lead' && message.main)) items.push({type: 'message', message});
    last = message.id;
  }
  work(Infinity);
  return items;
}

/** Who an agent is in a run: as what it wrote there says, else as the engine said when it set to work, else by its seat. */
function whoIs(handle: string, run: Run | null, agents: Agent[], providers: Provider[], seen: Record<string, Activity>): {provider: Provider['id'] | null; name: string} {
  const author = run?.messages.find(message => message.from === handle)?.author ?? seen[handle]?.author;
  const agent = agents.find(item => item.handle === handle);
  return {
    provider: author?.provider ?? agent?.provider ?? null,
    name: author ? authorModelName(author, handle, agents, providers) : (agent ? agentModelName(agent, providers) : roleLabel(handle)),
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

/** Draggable left-edge resize handle for ThreadsPanel, isolated so hover/drag state never re-renders panel contents. */
const PanelSash = memo(function PanelSash({widthAnim, clampedPropWidth, minWidth, maxWidth, onResize, onResizeEnd}: {
  widthAnim: Animated.Value;
  clampedPropWidth: number;
  minWidth: number;
  maxWidth: number;
  onResize?: (width: number) => void;
  onResizeEnd?: (width: number) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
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

  return <View {...sashPan.panHandlers} {...hoverProps(setSashHovered)} accessibilityLabel="Resize team panel" style={[styles.sash, cursorStyle('col-resize')]}>
    <View style={[styles.sashLine, (sashHovered || resizing) && {backgroundColor: colors.muted}]} />
  </View>;
});

/**
 * The docked right-hand sidebar: shows everyone in the chat with live status, drills into any agent clicked from the
 * roster or named in the chat, and opens a run's sub-agent threads. Always stays docked beside the chat at a constant
 * user-resizable width without dimming or covering the conversation.
 */
export const ThreadsPanel = memo(function ThreadsPanel({open, workstreamId, view, width, runs, agents, mode, userName, providers, activity, working, steps, paused, onView, onResize, onResizeEnd, onOpenFile, onClose}: {
  open: boolean;
  workstreamId: string;
  view: PanelView;
  width: number;
  runs: Run[];
  agents: Agent[];
  mode?: TeamMode;
  userName?: string;
  providers: Provider[];
  activity: Record<string, Activity>;
  working: boolean;
  steps: StepsSource;
  paused?: boolean;
  onView: (next: PanelView) => void;
  onResize?: (width: number) => void;
  onResizeEnd?: (width: number) => void;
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
  const direct = mode === 'direct';

  if (!open) return null;

  let agentDoingLabel: string | undefined;
  if (view.kind === 'agent' && working && (!agentRun || agentRun === latestRun)) {
    const started = Object.values(liveActivity).some(item => item.working);
    const activeHere = started ? !!liveActivity[view.handle]?.working : view.handle === 'lead';
    if (activeHere || (view.handle === 'lead' && !!leadWait)) {
      agentDoingLabel = agentWorkingLabel(view.handle, leadWait);
    }
  }

  return <Animated.View accessibilityLabel="Team panel" style={[styles.docked, {width: widthAnim}]}>
    <PanelSash widthAnim={widthAnim} clampedPropWidth={clampedPropWidth} minWidth={minWidth} maxWidth={maxWidth}
      onResize={onResize} onResizeEnd={onResizeEnd} />
    <View style={styles.panelBody}>
      {view.kind === 'threads' && threadsRun ? (
        <ThreadsView run={threadsRun} agents={agents} providers={providers} activity={working && threadsRun === latestRun ? activity : NOBODY}
          seen={threadsRun === latestRun ? activity : NOBODY}
          paused={paused} onBack={goRoster} onSelectAgent={selectAgentFromThreads}
          onOpenFile={onOpenFile} onDismiss={goRoster} />
      ) : view.kind === 'agent' ? (
        <AgentView workstreamId={workstreamId} handle={view.handle} run={agentRun} agents={agents} providers={providers}
          seen={!agentRun || agentRun === latestRun ? activity : NOBODY} direct={direct}
          doingLabel={agentDoingLabel} steps={steps} paused={paused}
          backLabel={view.backToThreads ? 'Back to sub-agent threads' : 'Back to team'}
          onBack={goBack} onOpenFile={onOpenFile} onDismiss={goRoster} />
      ) : (
        <RosterView workstreamId={workstreamId} userName={userName} agents={agents} providers={providers} direct={direct} latestRun={latestRun} activity={liveActivity} seen={activity} working={working} leadWait={leadWait}
          paused={paused} onSelectAgent={selectAgentFromRoster} onClose={onClose} />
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

function roleColor(role: Agent['role'], colors: Colors): string {
  if (role === 'lead') return colors.roleLead;
  if (role === 'reviewer') return colors.roleReviewer;
  return colors.roleWorker;
}

/** The person's own row at the top of the Team panel: face and name, no activity line or click action. */
function RosterPerson({userName}: {userName?: string}) {
  const {colors} = useTheme(); const styles = useStyles();
  const trimmed = userName?.trim() || undefined;
  return <View style={styles.member}>
    <Face userName={trimmed} size={32} />
    <View style={styles.memberBody}>
      <Text selectable={false} numberOfLines={1} style={[styles.memberName, {color: colors.roleUser}]}>{trimmed ?? 'You'}</Text>
    </View>
  </View>;
}

/** One agent's row in the panel: its face, its model name, an optional worker index tag, and its live workflow state. */
const RosterMember = memo(function RosterMember({workstreamId, handle, role, provider, displayName, seatBadge, active, statusText: status, paused, onSelect}: {
  workstreamId: string; handle: string; role: Agent['role']; provider: Provider['id'] | null; displayName: string; seatBadge?: string; active: boolean; statusText: string; paused?: boolean;
  onSelect: (handle: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  // An agent at work says what it is doing in its own words; until it has, and when it is not, the line is its state.
  const note = useNote(workstreamId, handle);
  const statusText = (active && note) || status;
  const handlePress = useCallback(() => onSelect(handle), [onSelect, handle]);
  return <Hoverable accessibilityRole="button" accessibilityLabel={`Inspect ${roleLabel(handle)}, ${displayName}`}
    onPress={handlePress}
    style={({hovered, pressed}) => [styles.member, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
    {({hovered}) => <>
      <Face provider={provider} size={32} status={active ? 'working' : status === 'Waiting…' ? undefined : 'online'} ring={hovered ? colors.fill : colors.panel} paused={paused} />
      <View style={styles.memberBody}>
        <View style={styles.memberNameRow}>
          <Text selectable={false} numberOfLines={1} style={[styles.memberName, {color: roleColor(role, colors)}]}>{displayName}</Text>
          {seatBadge ? <Text selectable={false} style={styles.memberSeat}>{seatBadge}</Text> : null}
        </View>
        {statusText ? <Text selectable={false} numberOfLines={1} style={active ? styles.memberActivityActive : styles.memberActivity}>{statusText}</Text> : null}
      </View>
      <View style={styles.chevronSlot}>
        {hovered ? <AnimatedChevron hovered color={colors.faint} activeColor={colors.text} size={14} /> : null}
      </View>
    </>}
  </Hoverable>;
});

/**
 * The team, grouped by role in Discord style: the person, the lead, the workers, and the reviewer. The subagents a
 * Direct agent started in its latest run follow it, each from the moment it is handed its task.
 */

const RosterView = memo(function RosterView({workstreamId, userName, agents, providers, direct, latestRun, activity, seen, working, leadWait, paused, onSelectAgent, onClose}: {
  workstreamId: string; userName?: string; agents: Agent[]; providers: Provider[]; direct?: boolean; latestRun: Run | null; activity: Record<string, Activity>; seen: Record<string, Activity>;
  working: boolean; leadWait: string | null; paused?: boolean; onSelectAgent: (handle: string) => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const latestMessages = latestRun?.messages ?? EMPTY_MESSAGES;
  const leads = agents.filter(agent => agent.role === 'lead');
  const workers = agents.filter(agent => agent.role === 'worker');
  const reviewers = agents.filter(agent => agent.role === 'reviewer');
  const subagents = useMemo(() => (latestRun ? subAgents(latestRun).filter(handle => SUBAGENT.test(handle)) : []), [latestRun]);
  const multiWorkers = workers.length > 1;

  const renderAgent = (agent: Agent) => {
    const status = agentStatus(agent, latestMessages, activity, working, leadWait);
    const displayName = agentModelName(agent, providers);
    const workerMatch = multiWorkers && agent.role === 'worker' ? /^worker-(\d+)$/.exec(agent.handle) : null;
    const seatBadge = workerMatch ? `#${workerMatch[1]}` : undefined;
    return <RosterMember key={agent.handle} workstreamId={workstreamId} handle={agent.handle} role={agent.role} provider={agent.provider} displayName={displayName} seatBadge={seatBadge}
      active={status.active} statusText={status.text} paused={paused} onSelect={onSelectAgent} />;
  };

  const renderSubagent = (handle: string) => {
    const status = agentStatus({handle, role: 'worker'}, latestMessages, activity, working, null);
    const who = whoIs(handle, latestRun, agents, providers, seen);
    return <RosterMember key={handle} workstreamId={workstreamId} handle={handle} role="worker" provider={who.provider} displayName={who.name} seatBadge={`#${SUBAGENT.exec(handle)?.[1]}`}
      active={status.active} statusText={status.text} paused={paused} onSelect={onSelectAgent} />;
  };

  const renderSection = (label: string, count: number, children: React.ReactNode, first = false) => (
    <View key={label}>
      <View style={[styles.sectionHeader, first && styles.sectionHeaderFirst]}>
        <Text selectable={false} numberOfLines={1} style={styles.sectionTitle}>{`${label} \u2014 ${count}`}</Text>
      </View>
      {children}
    </View>
  );

  return <>
    <View style={styles.top}>
      <Text selectable={false} numberOfLines={1} style={styles.title}>Team</Text>
      <View style={styles.topActions}>
        <PanelHeaderButton icon="close" label="Close team panel" onPress={onClose} />
      </View>
    </View>
    <FadingScroll surface={colors.panel} onward="page" label="Scroll down" contentContainerStyle={styles.rosterContent}>
      {renderSection('YOU', 1, <RosterPerson userName={userName} />, true)}
      {leads.length > 0 ? renderSection(direct ? 'AGENT' : 'LEAD', leads.length, leads.map(renderAgent)) : null}
      {subagents.length > 0 ? renderSection('SUBAGENTS', subagents.length, subagents.map(renderSubagent)) : null}
      {workers.length > 0 ? renderSection('WORKERS', workers.length, workers.map(renderAgent)) : null}
      {reviewers.length > 0 ? renderSection('REVIEWER', reviewers.length, reviewers.map(renderAgent)) : null}
    </FadingScroll>
  </>;
});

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
        <AnimatedChevron hovered={hovered} color={colors.muted} activeColor={colors.text} size={14} />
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
        <PanelHeaderButton icon="chevronLeft" label="Back to team" size={17} onPress={onBack} />
        <Text selectable={false} numberOfLines={1} style={styles.title}>Sub-agent threads</Text>
      </View>
      <View style={styles.topActions}>
        <PanelHeaderButton icon="close" label="Back to team" onPress={onDismiss} />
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
const AgentView = memo(function AgentView({workstreamId, handle, run, agents, providers, seen, direct, doingLabel, steps, paused, backLabel, onBack, onOpenFile, onDismiss}: {
  workstreamId: string; handle: string; run: Run | null; agents: Agent[]; providers: Provider[]; seen: Record<string, Activity>; direct?: boolean; doingLabel?: string; steps: StepsSource;
  paused?: boolean; backLabel: string; onBack: () => void; onOpenFile?: (path: string) => void; onDismiss: () => void;
}) {
  const styles = useStyles();
  const agent = agents.find(item => item.handle === handle);
  const {provider, name: displayName} = whoIs(handle, run, agents, providers, seen);
  const effort = agent ? agentEffortLabel(agent, providers) : null;

  return <>
    <View style={styles.top}>
      <View style={styles.backTitle}>
        <PanelHeaderButton icon="chevronLeft" label={backLabel} size={17} onPress={onBack} />
        <Face provider={provider} size={26} status={doingLabel ? 'working' : 'online'} paused={paused} />
        <View style={styles.agentTitleCopy}>
          <View style={styles.agentTitleLine}>
            <Text selectable={false} numberOfLines={1} style={styles.title}>{displayName}</Text>
            <View style={styles.roleTag}><Text selectable={false} style={styles.roleTagText}>{direct && handle === 'lead' ? 'Direct' : roleLabel(handle)}</Text></View>
          </View>
          {effort ? <Text selectable={false} numberOfLines={1} style={styles.agentHeaderSub}>{effort}</Text> : null}
        </View>
      </View>
      <View style={styles.topActions}>
        <PanelHeaderButton icon="close" label="Back to team" onPress={onDismiss} />
      </View>
    </View>
    {run
      ? <AgentLog key={`${run.id}:${handle}`} workstreamId={workstreamId} run={run} handle={handle} doingLabel={doingLabel} steps={steps} paused={paused} onOpenFile={onOpenFile} />
      : <View style={styles.emptyAgent}>
        {doingLabel
          ? <Now workstreamId={workstreamId} handle={handle} label={doingLabel} paused={paused} />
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
          <Icon name={passed ? 'shieldCheck' : 'circleAlert'} size={14} stroke={2} color={passed ? colors.pass : colors.fail} />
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
            : <Icon name={said.tone === 'pass' ? 'circleCheck' : 'circleAlert'} size={13} stroke={2}
              color={said.tone === 'pass' ? colors.pass : failed ? colors.danger : colors.fail} />}
          <Text selectable={false} numberOfLines={1} style={[styles.caption, failed && {color: colors.danger}]}>{said.text}</Text>
        </View>
      )}
      {showCopy ? <EntryCopyButton body={body} label={said.text} onKeepVisible={setKeepCopy} /> : null}
    </View>
    {shown ? <Markdown body={shown} style={failed ? styles.bodyFailed : styles.body} onFilePress={onOpenFile} /> : null}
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
const Now = memo(function Now({workstreamId, handle, label, paused}: {workstreamId: string; handle: string; label: string; paused?: boolean}) {
  const styles = useStyles();
  const note = useNote(workstreamId, handle);
  return <View style={styles.now}>
    <Pulse paused={paused} />
    <Text selectable={false} numberOfLines={1} style={styles.nowText}>{note || label}</Text>
  </View>;
});

const AgentLog = memo(function AgentLog({workstreamId, run, handle, doingLabel, steps: source, paused, onOpenFile}: {
  workstreamId: string; run: Run; handle: string; doingLabel?: string; steps: StepsSource; paused?: boolean; onOpenFile?: (path: string) => void;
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
    {items.map(item => (item.type === 'message'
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
    {doingLabel ? <Now workstreamId={workstreamId} handle={handle} label={doingLabel} paused={paused} /> : null}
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
  headerButton: {width: 28, height: 28, borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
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
  work: {marginLeft: 6, paddingLeft: 16, paddingVertical: 2, gap: 10, borderLeftWidth: 1, borderColor: colors.hairline, minWidth: 0, maxWidth: '100%'},
  now: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 20},
  nowText: {fontSize: 13, color: colors.muted, flexShrink: 1},
}));
