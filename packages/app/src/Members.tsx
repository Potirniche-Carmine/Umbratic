import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {Pulse} from './Chat';
import {Hoverable, Tip} from './controls';
import {FadingScroll} from './FadingScroll';
import {hoverProps} from './host';
import {Icon} from './Icon';
import {measure, type Rect} from './Menu';
import {MODEL_PICKER_WIDTH, ModelPicker, SwapBadge, SwapGlyph, type PickerAction} from './ModelPicker';
import type {Activity, Agent, Message, Provider, Seat, Team, TeamSetup} from './protocol';
import {subAgents, type Run} from './runs';
import {MOST_WORKERS, SUBAGENT, agentModelName, atLimit, agentStatus, leadWaitNote, memberSeatLine, roleLabel, sameSeat, seatOf, teamSetup} from './team';
import {themed, useTheme} from './theme';
import {Face, PanelHeaderButton, roleColor, RosterPerson, whoIs} from './ThreadsPanel';
import {useNote} from './Work';

const EMPTY_MESSAGES: Message[] = [];
const EMPTY_ACTIVITY: Record<string, Activity> = {};

/** A member's face, the row around it, and the ⇄ at the face's bottom-right corner, a little past its edge. */
const FACE = 40;
const ROW = FACE + 16;
const BADGE = 18;
const BADGE_AT = FACE - (BADGE + 4) + 5;
/** The buttons at the right of a section's title, and the ⇄ among them. */
const ACTION = 28;
const SECTION_SWAP = 20;
/** Content padding and row inset, so the model picker opens from the faces' left edge to the content's right edge. */
const CONTENT_LEFT = 10;
const CONTENT_RIGHT = 16;
const ROW_PAD_LEFT = 8;
const FACE_LEFT = CONTENT_LEFT + ROW_PAD_LEFT;

/** The reviewer's seat while review is off, so turning it back on brings back the model it had. */
let lastReviewer: Seat | null = null;

/** Which picker is open: one seat's, the workers' together, or the reviewer's. */
type Picking = {anchor: Rect; width?: number; seat: 'lead' | 'workers' | 'reviewer' | number};

/** A member's face as a button: pressing it opens the model picker there. ⇄ on its corner says so. */
function FaceButton({provider, label, dim, onOpen}: {provider: Provider['id'] | null; label: string; dim?: boolean; onOpen: (anchor: Rect) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const ref = useRef<View>(null);
  return <Hoverable ref={ref} collapsable={false} accessibilityRole="button" accessibilityLabel={label}
    onPress={() => { measure(ref).then(onOpen); }} style={({pressed}) => [styles.face, pressed && {opacity: 0.7}]}>
    {({hovered}) => <>
      <View pointerEvents="none" style={[styles.halo, hovered && {backgroundColor: colors.fill}]} />
      <View style={dim && styles.off}><Face provider={provider} size={FACE} /></View>
      <View pointerEvents="none" style={styles.badge}><SwapGlyph ring={colors.panel} size={BADGE} hovered={hovered} /></View>
    </>}
  </Hoverable>;
}

/**
 * One agent of the team: its face, which changes its model, and beside it its model's name over what it is doing, or
 * else its seat in words (which worker, its effort, Fast, At limit), which opens what it is doing.
 */
const Member = memo(function Member({channelId, agent, providers, active, status, paused, onSelect, onSwap, removeIndex, onRemoveWorker}: {
  channelId: string; agent: Agent; providers: Provider[]; active: boolean; status: string; paused?: boolean;
  onSelect: (handle: string) => void; onSwap?: (handle: string, anchor: Rect) => void; removeIndex?: number; onRemoveWorker?: (index: number) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [rowHovered, setRowHovered] = useState(false);
  const rowHover = useMemo(() => hoverProps(setRowHovered), []);
  const note = useNote(channelId, agent.handle);
  const role = roleLabel(agent.handle);
  const name = agentModelName(agent, providers);
  const line = active ? (note || status) : memberSeatLine(agent, providers, atLimit(providers.find(provider => provider.id === agent.provider)));
  const canRemove = removeIndex !== undefined && !!onRemoveWorker;
  return <View {...rowHover} style={styles.member}>
    {onSwap ? <FaceButton provider={agent.provider} label={`Change the model of ${role}`} onOpen={anchor => onSwap(agent.handle, anchor)} />
      : <View style={styles.face}><Face provider={agent.provider} size={FACE} /></View>}
    <Hoverable accessibilityRole="button" accessibilityLabel={`${role}, ${name}: show what it is doing`}
      onPress={() => onSelect(agent.handle)}
      style={({hovered, pressed}) => [styles.memberBody, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
      <View style={styles.nameRow}>
        <Text selectable={false} numberOfLines={1} style={styles.memberName}>{name}</Text>
        {active ? <Pulse size={6} paused={paused} /> : null}
      </View>
      {line ? <Text selectable={false} numberOfLines={1} style={active ? styles.lineActive : styles.line}>{line}</Text> : null}
    </Hoverable>
    {canRemove && rowHovered ? <Tip text={`Remove ${role}`}>
      <Hoverable accessibilityRole="button" accessibilityLabel={`Remove ${role}`} hitSlop={4} onPress={() => onRemoveWorker(removeIndex)}
        style={({hovered, pressed}) => [styles.removeButton, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
        {({hovered}) => <Icon name="close" color={hovered ? colors.text : colors.muted} size={14} />}
      </Hoverable>
    </Tip> : null}
  </View>;
});

/** The reviewer while review is off: dimmed, reading Off over the model it had (or the lead's); its face turns it back on. */
function ReviewerOff({providers, fallback, onSwap}: {providers: Provider[]; fallback: Seat | null; onSwap?: (anchor: Rect) => void}) {
  const styles = useStyles();
  const seat = lastReviewer ?? fallback;
  return <View style={styles.member}>
    {onSwap ? <FaceButton provider={seat?.provider ?? null} label="Turn the reviewer on" dim onOpen={onSwap} />
      : <View style={[styles.face, styles.off]}><Face provider={seat?.provider ?? null} size={FACE} /></View>}
    <View style={[styles.memberBody, styles.off]}>
      <Text selectable={false} numberOfLines={1} style={styles.memberName}>Off</Text>
      {seat ? <Text selectable={false} numberOfLines={1} style={styles.line}>{agentModelName({...seat, name: providers.find(item => item.id === seat.provider)?.agent ?? seat.provider}, providers)}</Text> : null}
    </View>
  </View>;
}

/** A button at the right of a section's title: + adds a worker or the reviewer, −/× removes one. */
function SectionButton({icon, label, onPress}: {icon: 'plus' | 'minus' | 'close'; label: string; onPress: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Tip text={label}>
    <Hoverable accessibilityRole="button" accessibilityLabel={label} hitSlop={2} onPress={onPress}
      style={({hovered, pressed}) => [styles.action, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
      {({hovered}) => <Icon name={icon} color={hovered ? colors.text : colors.secondary} size={17} />}
    </Hoverable>
  </Tip>;
}

function Section({title, color, children, right}: {title: string; color?: string; children: React.ReactNode; right?: React.ReactNode}) {
  const styles = useStyles();
  return <View>
    <View style={styles.sectionHeader}>
      <Text selectable={false} numberOfLines={1} style={[styles.sectionTitle, color ? {color} : null]}>{title}</Text>
      {right}
    </View>
    {children}
  </View>;
}

/**
 * A channel's members: the person, then the team every channel has, by role. A face picks that seat's model, ⇄ on
 * Workers every worker's; + adds a worker like the last one; × beside Reviewer turns review off, + back on. The
 * words beside a face open what that agent is doing.
 */
export const Members = memo(function Members({channelId, team, userName, providers, latestRun, activity, working, paused, onSelectAgent, onSetTeam, onClose}: {
  channelId: string; team: Team; userName?: string; providers: Provider[]; latestRun: Run | null; activity: Record<string, Activity>;
  working: boolean; paused?: boolean;
  onSelectAgent: (handle: string) => void; onClose: () => void;
  /** Absent for another computer's channel, whose team is only shown. */
  onSetTeam?: (setup: TeamSetup) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const panelRef = useRef<View>(null);
  const panelRectRef = useRef<Rect | null>(null);
  const measurePanel = useCallback(() => {
    measure(panelRef).then(panel => {
      if (panel.width > 0) panelRectRef.current = panel;
    });
  }, []);
  useEffect(() => {
    measurePanel();
    return () => { panelRectRef.current = null; };
  }, [measurePanel]);
  const [picking, setPicking] = useState<Picking | null>(null);
  const messages = latestRun?.messages ?? EMPTY_MESSAGES;
  const live = working ? activity : EMPTY_ACTIVITY;
  const leadWait = useMemo(() => leadWaitNote(team.agents, live, working), [team.agents, live, working]);
  const lead = useMemo(() => team.agents.find(agent => agent.role === 'lead'), [team.agents]);
  const leadSeat = useMemo(() => (lead ? seatOf(lead) : null), [lead]);
  const workers = useMemo(() => team.agents.filter(agent => agent.role === 'worker'), [team.agents]);
  const reviewer = useMemo(() => team.agents.find(agent => agent.role === 'reviewer'), [team.agents]);
  if (reviewer) lastReviewer = seatOf(reviewer);
  const setup = useMemo(() => teamSetup(team, lastReviewer), [team, reviewer]);
  const subagents = useMemo(() => (latestRun ? subAgents(latestRun).filter(handle => SUBAGENT.test(handle)) : []), [latestRun]);

  const set = useCallback((change: Partial<TeamSetup>) => onSetTeam?.({...teamSetup(team, lastReviewer), ...change}), [team, onSetTeam]);
  const openPicker = useCallback((anchor: Rect, seat: Picking['seat']) => {
    const apply = (panel: Rect) => {
      if (panel.width > 0) {
        const width = Math.min(MODEL_PICKER_WIDTH, Math.max(180, panel.width - FACE_LEFT - CONTENT_RIGHT));
        setPicking({anchor: {...anchor, x: panel.x + FACE_LEFT}, width, seat});
      } else {
        setPicking({anchor, seat});
      }
    };
    const cached = panelRectRef.current;
    if (cached) { apply(cached); return; }
    measure(panelRef).then(panel => {
      if (panel.width > 0) panelRectRef.current = panel;
      apply(panel);
    });
  }, []);
  const swap = useCallback((handle: string, anchor: Rect) => {
    const worker = /^worker-(\d+)$/.exec(handle);
    openPicker(anchor, worker ? Number(worker[1]) - 1 : handle === 'lead' ? 'lead' : 'reviewer');
  }, [openPicker]);

  const removeWorkerAt = useCallback((index: number) => {
    set({workers: setup.workers.filter((_, at) => at !== index)});
  }, [set, setup.workers]);

  const renderAgent = (agent: Agent, removeIndex?: number) => {
    const status = agentStatus(agent, messages, live, working, leadWait);
    return <Member key={agent.handle} channelId={channelId} agent={agent} providers={providers} active={status.active} status={status.text}
      paused={paused} onSelect={onSelectAgent} onSwap={onSetTeam ? swap : undefined}
      removeIndex={onSetTeam ? removeIndex : undefined} onRemoveWorker={onSetTeam && workers.length > 1 ? removeWorkerAt : undefined} />;
  };
  const renderSubagent = (handle: string) => {
    const who = whoIs(handle, latestRun, team.agents, providers, activity);
    const status = agentStatus({handle, role: 'worker'}, messages, live, working, null);
    return <Hoverable key={handle} accessibilityRole="button" accessibilityLabel={`${roleLabel(handle)}, ${who.name}: show what it is doing`}
      onPress={() => onSelectAgent(handle)}
      style={({hovered, pressed}) => [styles.member, styles.subagent, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
      <Face provider={who.provider} size={FACE} />
      <View style={styles.subagentBody}>
        <View style={styles.nameRow}>
          <Text selectable={false} numberOfLines={1} style={styles.memberName}>{who.name}</Text>
          {status.active ? <Pulse size={6} paused={paused} /> : null}
        </View>
        <Text selectable={false} numberOfLines={1} style={status.active ? styles.lineActive : styles.line}>
          {status.active ? status.text : roleLabel(handle)}
        </Text>
      </View>
    </Hoverable>;
  };

  const resolvedSeat = (agent: Agent | undefined): Seat | null => (agent ? {provider: agent.provider, model: agent.model, effort: agent.effort, fast: agent.fast} : null);

  // The picker that is open: its seat now, what a pick does, and the rows at its foot.
  let picker: {label: string; value: Seat | null; current?: Seat | null; unset?: boolean; actions?: PickerAction[]; pick: (seat: Seat | null) => void} | null = null;
  if (picking?.seat === 'lead') {
    picker = {label: 'Lead model', value: setup.lead, current: resolvedSeat(lead), pick: seat => { if (seat) set({lead: seat}); }};
  } else if (picking?.seat === 'workers') {
    const first = setup.workers[0] ?? null;
    const same = setup.workers.every(seat => sameSeat(seat, first));
    picker = {label: 'Every worker’s model', value: first, current: same ? resolvedSeat(workers[0]) : null, unset: !same, pick: seat => { if (seat) set({workers: setup.workers.map(() => seat)}); }};
  } else if (picking?.seat === 'reviewer') {
    const offSeat = lastReviewer ?? leadSeat;
    picker = setup.review
      ? {label: 'Reviewer model', value: setup.reviewer, current: resolvedSeat(reviewer), actions: [{label: 'Off', onPress: () => set({review: false})}],
        pick: seat => { if (seat) set({reviewer: seat, review: true}); }}
      : {label: 'Turn the reviewer on', value: offSeat, current: offSeat, unset: true, pick: seat => { if (seat) set({reviewer: seat, review: true}); }};
  } else if (typeof picking?.seat === 'number') {
    const index = picking.seat;
    picker = {
      label: `${roleLabel(`worker-${index + 1}`)} model`, value: setup.workers[index] ?? null, current: resolvedSeat(workers[index]),
      actions: setup.workers.length > 1 ? [{label: 'Remove', danger: true, onPress: () => set({workers: setup.workers.filter((_, at) => at !== index)})}] : undefined,
      pick: seat => { if (seat) set({workers: setup.workers.map((was, at) => (at === index ? seat : was))}); },
    };
  }

  const addWorker = () => set({workers: [...setup.workers, setup.workers[setup.workers.length - 1] ?? leadSeat]});
  const removeLastWorker = () => { if (setup.workers.length > 1) set({workers: setup.workers.slice(0, -1)}); };
  const workersRight = onSetTeam && <View style={styles.sectionActions}>
    <View style={styles.action}>
      <SwapBadge label="Change every worker’s model" ring={colors.panel} size={SECTION_SWAP} onOpen={anchor => openPicker(anchor, 'workers')} />
    </View>
    {workers.length > 1 ? <SectionButton icon="minus" label="Remove a worker" onPress={removeLastWorker} /> : null}
    {workers.length < MOST_WORKERS ? <SectionButton icon="plus" label="Add a worker" onPress={addWorker} /> : null}
  </View>;
  const reviewerRight = onSetTeam && <View style={styles.sectionActions}>
    {reviewer ? <SectionButton icon="close" label="Remove the reviewer" onPress={() => set({review: false})} />
      : <SectionButton icon="plus" label="Add a reviewer" onPress={() => set({reviewer: lastReviewer ?? leadSeat, review: true})} />}
  </View>;

  return <View ref={panelRef} collapsable={false} onLayout={measurePanel} style={styles.panel}>
    <View style={styles.top}>
      <Text selectable={false} numberOfLines={1} style={styles.title}>Members</Text>
      <PanelHeaderButton icon="close" label="Hide members" onPress={onClose} />
    </View>
    <FadingScroll surface={colors.panel} onward="page" label="Scroll down" contentContainerStyle={styles.content}>
      <RosterPerson userName={userName} size={FACE} />
      {lead ? <Section title="Lead" color={roleColor('lead', colors)}>{renderAgent(lead)}</Section> : null}
      <Section title={`Workers — ${workers.length}`} color={roleColor('worker', colors)} right={workersRight}>
        {workers.map((worker, index) => renderAgent(worker, workers.length > 1 ? index : undefined))}
      </Section>
      <Section title="Reviewer" color={roleColor('reviewer', colors)} right={reviewerRight}>
        {reviewer ? renderAgent(reviewer) : <ReviewerOff providers={providers} fallback={leadSeat} onSwap={onSetTeam ? anchor => openPicker(anchor, 'reviewer') : undefined} />}
      </Section>
      {subagents.length ? <Section title={`Subagents — ${subagents.length}`}>{subagents.map(renderSubagent)}</Section> : null}
    </FadingScroll>
    {picking && picker ? <ModelPicker anchor={picking.anchor} width={picking.width} label={picker.label} providers={providers} value={picker.value} current={picker.current} unset={picker.unset}
      actions={picker.actions} onPick={picker.pick} onClose={() => setPicking(null)} /> : null}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  panel: {flex: 1, minWidth: 0},
  top: {height: 52, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 18, paddingRight: 15,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, gap: 6},
  title: {fontSize: 14, fontWeight: '600', color: colors.text, flexShrink: 1},
  content: {paddingLeft: CONTENT_LEFT, paddingRight: CONTENT_RIGHT, paddingTop: 12, paddingBottom: 24, gap: 2},
  sectionHeader: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', minHeight: 30, paddingLeft: ROW_PAD_LEFT, paddingTop: 10, paddingBottom: 2},
  sectionTitle: {fontSize: 11, lineHeight: 14, fontWeight: '600', letterSpacing: 0.5, color: colors.muted, textTransform: 'uppercase', flexShrink: 1},
  sectionActions: {flexDirection: 'row', alignItems: 'center', gap: 6, marginVertical: -3},
  action: {width: ACTION, height: ACTION, borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
  // Two presses side by side: the face (the model) and the words beside it (what the agent is doing).
  member: {flexDirection: 'row', alignItems: 'center', height: ROW, paddingLeft: ROW_PAD_LEFT, borderRadius: 8},
  face: {width: FACE, height: FACE},
  halo: {position: 'absolute', left: -3, top: -3, width: FACE + 6, height: FACE + 6, borderRadius: (FACE + 6) / 2},
  badge: {position: 'absolute', left: BADGE_AT, top: BADGE_AT},
  memberBody: {flex: 1, minWidth: 0, alignSelf: 'stretch', justifyContent: 'center', gap: 1, marginLeft: 4, paddingHorizontal: 8, borderRadius: 8},
  removeButton: {width: 24, height: 24, borderRadius: 6, alignItems: 'center', justifyContent: 'center', marginLeft: 2, flexShrink: 0},
  subagent: {gap: 12, paddingRight: 8},
  subagentBody: {flex: 1, minWidth: 0, justifyContent: 'center', gap: 1},
  off: {opacity: 0.5},
  nameRow: {flexDirection: 'row', alignItems: 'center', gap: 6, minWidth: 0},
  memberName: {fontSize: 14, lineHeight: 19, fontWeight: '600', color: colors.text, flexShrink: 1},
  // A line that says nothing is left out, so the name alone sits in the middle of the row.
  line: {fontSize: 12, lineHeight: 16, color: colors.muted},
  lineActive: {fontSize: 12, lineHeight: 16, color: colors.secondary},
}));
