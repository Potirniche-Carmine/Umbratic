import React, {memo, useCallback, useMemo, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {Pulse} from './Chat';
import {Hoverable, Segmented, Tip} from './controls';
import {FadingScroll} from './FadingScroll';
import {Icon} from './Icon';
import type {Rect} from './Menu';
import {ModelPicker, SwapBadge, type PickerAction} from './ModelPicker';
import type {Activity, Agent, Message, Provider, Seat, Team, TeamSetup} from './protocol';
import {subAgents, type Run} from './runs';
import {ACCESS, MOST_WORKERS, SUBAGENT, agentModelName, atLimit, agentStatus, leadWaitNote, roleLabel, sameSeat, seatOf, seatSummary, teamSetup} from './team';
import {themed, useTheme} from './theme';
import {Face, PanelHeaderButton, roleColor, RosterPerson, whoIs} from './ThreadsPanel';
import {useNote} from './Work';

const EMPTY_MESSAGES: Message[] = [];

/** The reviewer's seat while review is off, so turning it back on brings back the model it had. */
let lastReviewer: Seat | null = null;

/** Which picker is open: one seat's, the workers' together, or the reviewer's. */
type Picking = {anchor: Rect; seat: 'lead' | 'workers' | 'reviewer' | number};

/** What an agent's second line says when it is not at work: its model, and Auto when the engine chose it. */
function modelLine(agent: Agent, providers: Provider[]): string {
  const summary = seatSummary(agent, providers, agent.name);
  return agent.auto ? `Auto · ${agentModelName(agent, providers)}` : summary;
}

/** One agent of the team: its face with ⇄ to change its model, its seat, and its model or what it is doing. */
const Member = memo(function Member({channelId, agent, providers, active, status, paused, onSelect, onSwap}: {
  channelId: string; agent: Agent; providers: Provider[]; active: boolean; status: string; paused?: boolean;
  onSelect: (handle: string) => void; onSwap: (handle: string, anchor: Rect) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const note = useNote(channelId, agent.handle);
  const [hovered, setHovered] = useState(false);
  const line = active ? (note || status) : modelLine(agent, providers);
  return <View>
    <Hoverable accessibilityRole="button" accessibilityLabel={`${roleLabel(agent.handle)}, ${agentModelName(agent, providers)}`}
      onPress={() => onSelect(agent.handle)} onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
      style={({pressed}) => [styles.member, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
      <Face provider={agent.provider} size={32} />
      <View style={styles.memberBody}>
        <View style={styles.nameRow}>
          <Text selectable={false} numberOfLines={1} style={[styles.memberName, {color: roleColor(agent.role, colors)}]}>{roleLabel(agent.handle)}</Text>
          {active ? <Pulse size={6} paused={paused} /> : null}
        </View>
        <Text selectable={false} numberOfLines={1} style={active ? styles.lineActive : styles.line}>
          {line}{!active && atLimit(providers.find(provider => provider.id === agent.provider))
            ? <Text style={{color: colors.faint}}> · At limit</Text> : null}
        </Text>
      </View>
    </Hoverable>
    <SwapBadge label={`Change the model of ${roleLabel(agent.handle)}`} ring={hovered ? colors.fill : colors.panel} size={14}
      style={styles.badge} onOpen={anchor => onSwap(agent.handle, anchor)} />
  </View>;
});

/** The reviewer while review is off: dimmed, reading Off; ⇄ turns it back on. */
function ReviewerOff({onSwap}: {onSwap: (anchor: Rect) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View>
    <View style={[styles.member, styles.off]}>
      <Face provider={lastReviewer?.provider ?? null} size={32} />
      <View style={styles.memberBody}>
        <Text selectable={false} numberOfLines={1} style={[styles.memberName, {color: colors.roleReviewer}]}>Reviewer</Text>
        <Text selectable={false} numberOfLines={1} style={styles.line}>Off</Text>
      </View>
    </View>
    <SwapBadge label="Turn the reviewer on" ring={colors.panel} size={14} style={styles.badge} onOpen={onSwap} />
  </View>;
}

function Section({title, children, right}: {title: string; children: React.ReactNode; right?: React.ReactNode}) {
  const styles = useStyles();
  return <View>
    <View style={styles.sectionHeader}>
      <Text selectable={false} numberOfLines={1} style={styles.sectionTitle}>{title}</Text>
      {right}
    </View>
    {children}
  </View>;
}

/**
 * A channel's members: the person, then the team every channel has. ⇄ on a face picks that seat's model, on Workers
 * every worker's; + adds a worker like the last one. Access sits at the foot.
 */
export const Members = memo(function Members({channelId, team, userName, providers, latestRun, activity, working, paused, onSelectAgent, onSetTeam, onClose}: {
  channelId: string; team: Team; userName?: string; providers: Provider[]; latestRun: Run | null; activity: Record<string, Activity>;
  working: boolean; paused?: boolean;
  onSelectAgent: (handle: string) => void; onSetTeam: (setup: TeamSetup) => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [picking, setPicking] = useState<Picking | null>(null);
  const messages = latestRun?.messages ?? EMPTY_MESSAGES;
  const live = working ? activity : {};
  const leadWait = leadWaitNote(team.agents, live, working);
  const lead = team.agents.find(agent => agent.role === 'lead');
  const workers = team.agents.filter(agent => agent.role === 'worker');
  const reviewer = team.agents.find(agent => agent.role === 'reviewer');
  if (reviewer) lastReviewer = seatOf(reviewer);
  const setup = teamSetup(team, lastReviewer);
  const subagents = useMemo(() => (latestRun ? subAgents(latestRun).filter(handle => SUBAGENT.test(handle)) : []), [latestRun]);

  const set = useCallback((change: Partial<TeamSetup>) => onSetTeam({...teamSetup(team, lastReviewer), ...change}), [team, onSetTeam]);
  const swap = useCallback((handle: string, anchor: Rect) => {
    const worker = /^worker-(\d+)$/.exec(handle);
    setPicking({anchor, seat: worker ? Number(worker[1]) - 1 : handle === 'lead' ? 'lead' : 'reviewer'});
  }, []);

  const renderAgent = (agent: Agent) => {
    const status = agentStatus(agent, messages, live, working, leadWait);
    return <Member key={agent.handle} channelId={channelId} agent={agent} providers={providers} active={status.active} status={status.text}
      paused={paused} onSelect={onSelectAgent} onSwap={swap} />;
  };
  const renderSubagent = (handle: string) => {
    const who = whoIs(handle, latestRun, team.agents, providers, activity);
    const status = agentStatus({handle, role: 'worker'}, messages, live, working, null);
    return <Hoverable key={handle} accessibilityRole="button" accessibilityLabel={`${roleLabel(handle)}, ${who.name}`} onPress={() => onSelectAgent(handle)}
      style={({hovered, pressed}) => [styles.member, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
      <Face provider={who.provider} size={32} />
      <View style={styles.memberBody}>
        <View style={styles.nameRow}>
          <Text selectable={false} numberOfLines={1} style={[styles.memberName, {color: colors.roleWorker}]}>{roleLabel(handle)}</Text>
          {status.active ? <Pulse size={6} paused={paused} /> : null}
        </View>
        <Text selectable={false} numberOfLines={1} style={styles.line}>{who.name}</Text>
      </View>
    </Hoverable>;
  };

  // The picker that is open: its seat now, what a pick does, and the rows at its foot.
  let picker: {label: string; value: Seat | null; unset?: boolean; actions?: PickerAction[]; pick: (seat: Seat | null) => void} | null = null;
  if (picking?.seat === 'lead') {
    picker = {label: 'Lead model', value: setup.lead, pick: seat => set({lead: seat})};
  } else if (picking?.seat === 'workers') {
    const first = setup.workers[0] ?? null;
    const same = setup.workers.every(seat => sameSeat(seat, first));
    picker = {label: 'Every worker’s model', value: first, unset: !same, pick: seat => set({workers: setup.workers.map(() => seat)})};
  } else if (picking?.seat === 'reviewer') {
    picker = setup.review
      ? {label: 'Reviewer model', value: setup.reviewer, actions: [{label: 'Off', onPress: () => set({review: false})}],
        pick: seat => set({reviewer: seat, review: true})}
      : {label: 'Turn the reviewer on', value: lastReviewer, unset: true, pick: seat => set({reviewer: seat, review: true})};
  } else if (typeof picking?.seat === 'number') {
    const index = picking.seat;
    picker = {
      label: `${roleLabel(`worker-${index + 1}`)} model`, value: setup.workers[index] ?? null,
      actions: setup.workers.length > 1 ? [{label: 'Remove', danger: true, onPress: () => set({workers: setup.workers.filter((_, at) => at !== index)})}] : undefined,
      pick: seat => set({workers: setup.workers.map((was, at) => (at === index ? seat : was))}),
    };
  }

  const addWorker = () => set({workers: [...setup.workers, setup.workers[setup.workers.length - 1] ?? null]});
  const workersRight = <View style={styles.sectionActions}>
    <SwapBadge label="Change every worker’s model" ring={colors.panel} size={14} onOpen={anchor => setPicking({anchor, seat: 'workers'})} />
    {workers.length < MOST_WORKERS ? <Tip text="Add a worker">
      <Hoverable accessibilityRole="button" accessibilityLabel="Add a worker" hitSlop={4} onPress={addWorker}
        style={({hovered, pressed}) => [styles.add, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
        {({hovered}) => <Icon name="plus" color={hovered ? colors.text : colors.muted} size={14} />}
      </Hoverable>
    </Tip> : null}
  </View>;

  return <>
    <View style={styles.top}>
      <Text selectable={false} numberOfLines={1} style={styles.title}>Members</Text>
      <PanelHeaderButton icon="close" label="Hide members" onPress={onClose} />
    </View>
    <FadingScroll surface={colors.panel} onward="page" label="Scroll down" contentContainerStyle={styles.content}>
      <RosterPerson userName={userName} />
      {lead ? renderAgent(lead) : null}
      <Section title={`Workers — ${workers.length}`} right={workersRight}>{workers.map(renderAgent)}</Section>
      <View style={styles.after}>{reviewer ? renderAgent(reviewer) : <ReviewerOff onSwap={anchor => setPicking({anchor, seat: 'reviewer'})} />}</View>
      {subagents.length ? <Section title={`Subagents — ${subagents.length}`}>{subagents.map(renderSubagent)}</Section> : null}
    </FadingScroll>
    <View style={styles.foot}>
      <Text selectable={false} style={styles.footLabel}>Access</Text>
      <Segmented label="Access" value={team.access} options={ACCESS} onChange={access => set({access})} style={styles.access} />
    </View>
    {picking && picker ? <ModelPicker anchor={picking.anchor} label={picker.label} providers={providers} value={picker.value} auto unset={picker.unset}
      actions={picker.actions} onPick={picker.pick} onClose={() => setPicking(null)} /> : null}
  </>;
});

const useStyles = themed(colors => StyleSheet.create({
  top: {height: 52, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 14, paddingRight: 10,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, gap: 6},
  title: {fontSize: 14, fontWeight: '600', color: colors.text, flexShrink: 1},
  content: {paddingLeft: 10, paddingRight: 16, paddingTop: 12, paddingBottom: 24, gap: 2},
  sectionHeader: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', minHeight: 30, paddingLeft: 8, paddingTop: 10, paddingBottom: 2},
  after: {paddingTop: 10},
  sectionTitle: {fontSize: 11, lineHeight: 14, fontWeight: '600', letterSpacing: 0.5, color: colors.muted, textTransform: 'uppercase', flexShrink: 1},
  sectionActions: {flexDirection: 'row', alignItems: 'center', gap: 4},
  add: {width: 22, height: 22, borderRadius: 6, alignItems: 'center', justifyContent: 'center'},
  member: {flexDirection: 'row', alignItems: 'center', gap: 10, height: 48, paddingHorizontal: 8, borderRadius: 8},
  off: {opacity: 0.5},
  memberBody: {flex: 1, minWidth: 0, justifyContent: 'center', gap: 1},
  nameRow: {flexDirection: 'row', alignItems: 'center', gap: 6, minWidth: 0},
  memberName: {fontSize: 14, lineHeight: 19, fontWeight: '600', flexShrink: 1},
  line: {fontSize: 12, lineHeight: 16, color: colors.muted},
  lineActive: {fontSize: 12, lineHeight: 16, color: colors.secondary},
  badge: {position: 'absolute', left: 8 + 32 - 13, top: 8 + 32 - 13},
  foot: {flexDirection: 'row', alignItems: 'center', gap: 10, paddingHorizontal: 18, paddingVertical: 12,
    borderTopWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  footLabel: {fontSize: 12, color: colors.muted},
  access: {flex: 1},
}));
