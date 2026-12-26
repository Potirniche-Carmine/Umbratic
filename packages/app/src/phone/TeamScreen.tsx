/** Team & settings panel and new project screen for the iPhone app. */
import React, {memo, useMemo, useRef, useState} from 'react';
import {ActionSheetIOS, Pressable, ScrollView, StyleSheet, Text, TextInput, View} from 'react-native';
import {Avatar} from '../Avatar';
import {Icon} from '../Icon';
import {folderName} from '../projects';
import type {Access, Activity, Agent, Channel, Message, Project, Provider, Seat, Task, TeamSetup} from '../protocol';
import {groupRuns, subAgents} from '../runs';
import {ACCESS, MOST_WORKERS, SUBAGENT, agentModelName, agentStatus, atLimit, authorModelName, leadWaitNote,
  memberSeatLine, roleLabel, sameSeat, teamSetup} from '../team';
import {themed, useTheme} from '../theme';
import type {ModelSelectProps} from './ModelSelect';
import {addWorkerSeat, knownFolders, removeWorkerSeat, setAllWorkersSeat, setReviewerSeat, setWorkerSeat, toggleReview} from './teamHelpers';
import {Bar, DotMark, GlyphButton, Heading, Row, TARGET} from './ui';

const NO_MESSAGES: Message[] = [];
const NO_TASKS: Task[] = [];
const NOBODY: Record<string, Activity> = {};

function resolvedSeat(agent: Agent | undefined): Seat | null {
  return agent ? {provider: agent.provider, model: agent.model, effort: agent.effort, fast: agent.fast} : null;
}

/** A chat's team panel: lead, workers, reviewer, access, and any active subagents. */
export const TeamScreen = memo(function TeamScreen({
  channel, providers, messages, tasks, activity, lastReviewer, onRememberReviewer, access, onSetAccess, onSetTeam, onPickModel, onOpenTask,
}: {
  channel: Channel;
  providers: Provider[];
  messages: Message[] | undefined;
  tasks: Task[] | undefined;
  activity: Record<string, Activity> | undefined;
  lastReviewer: Seat | null;
  onRememberReviewer: (seat: Seat) => void;
  access: Access;
  onSetAccess: (access: Access) => void;
  onSetTeam: (setup: TeamSetup) => void;
  onPickModel: (props: ModelSelectProps) => void;
  onOpenTask: (taskId: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const team = channel.team;
  const list = messages ?? NO_MESSAGES;
  const taskList = tasks ?? NO_TASKS;
  const live = channel.working ? (activity ?? NOBODY) : NOBODY;

  const latestRun = useMemo(() => {
    const runs = groupRuns(list);
    return runs.length ? runs[runs.length - 1] : null;
  }, [list]);

  const subagentHandles = useMemo(
    () => (latestRun ? subAgents(latestRun).filter(handle => SUBAGENT.test(handle)) : []),
    [latestRun],
  );

  const lead = team?.agents.find(agent => agent.role === 'lead');
  const workers = team?.agents.filter(agent => agent.role === 'worker') ?? [];
  const reviewer = team?.agents.find(agent => agent.role === 'reviewer');
  const effectiveLastReviewer = resolvedSeat(reviewer) ?? lastReviewer;
  const latestRef = useRef({team, effectiveLastReviewer, reviewer, onRememberReviewer, onSetTeam, onOpenTask});
  latestRef.current = {team, effectiveLastReviewer, reviewer, onRememberReviewer, onSetTeam, onOpenTask};

  if (!team) {
    return <View style={styles.screen}>
      <Bar back title={channel.name} />
      <Text style={styles.empty}>No team configured.</Text>
    </View>;
  }

  const setup = teamSetup(team, effectiveLastReviewer);
  const leadWait = leadWaitNote(team.agents, live, channel.working);

  const commit = (next: TeamSetup) => {
    const currentReviewer = resolvedSeat(reviewer);
    if (currentReviewer) onRememberReviewer(currentReviewer);
    onSetTeam(next);
  };

  const updateTeam = (change: (current: TeamSetup, remembered: Seat | null) => TeamSetup) => {
    const latest = latestRef.current;
    if (!latest.team) return;
    const currentReviewer = resolvedSeat(latest.reviewer);
    if (currentReviewer) latest.onRememberReviewer(currentReviewer);
    latest.onSetTeam(change(teamSetup(latest.team, latest.effectiveLastReviewer), latest.effectiveLastReviewer));
  };

  const latestTaskFor = (handle: string) => {
    for (let i = taskList.length - 1; i >= 0; i--) {
      if (taskList[i].handle === handle) return taskList[i];
    }
    return undefined;
  };

  const openLeadPicker = () => {
    const current = resolvedSeat(lead);
    onPickModel({
      title: 'Lead model',
      providers,
      value: current,
      current,
      onPick: seat => updateTeam(currentSetup => ({...currentSetup, lead: seat})),
    });
  };

  const openAllWorkersPicker = () => {
    const resolved = workers.map(resolvedSeat);
    const first = resolved[0] ?? null;
    const same = resolved.every(seat => sameSeat(seat, first));
    onPickModel({
      title: 'Every worker’s model',
      providers,
      value: same ? first : null,
      current: same ? first : null,
      unset: !same,
      onPick: seat => updateTeam(currentSetup => setAllWorkersSeat(currentSetup, seat)),
    });
  };

  const openWorkerPicker = (index: number) => {
    const worker = workers[index];
    const handle = worker?.handle ?? `worker-${index + 1}`;
    const task = latestTaskFor(handle);
    const current = resolvedSeat(worker);
    const actions = [
      ...(task ? [{label: 'Open task', onPress: () => latestRef.current.onOpenTask(task.id)}] : []),
      ...(setup.workers.length > 1 ? [{
        label: 'Remove worker',
        danger: true,
        onPress: () => updateTeam(currentSetup => removeWorkerSeat(currentSetup, index)),
      }] : []),
    ];
    onPickModel({
      title: `${roleLabel(handle)} model`,
      providers,
      value: current,
      current,
      actions: actions.length ? actions : undefined,
      onPick: seat => updateTeam(currentSetup => setWorkerSeat(currentSetup, index, seat)),
    });
  };

  const openReviewerPicker = () => {
    if (setup.review) {
      const current = resolvedSeat(reviewer);
      onPickModel({
        title: 'Reviewer model',
        providers,
        value: current,
        current,
        actions: [{label: 'Off', onPress: () => updateTeam((currentSetup, remembered) => toggleReview(currentSetup, false, remembered))}],
        onPick: seat => updateTeam(currentSetup => setReviewerSeat(currentSetup, seat)),
      });
    } else {
      const fallback = effectiveLastReviewer ?? resolvedSeat(lead);
      onPickModel({
        title: 'Turn the reviewer on',
        providers,
        value: fallback,
        current: fallback,
        unset: true,
        onPick: seat => updateTeam(currentSetup => setReviewerSeat(currentSetup, seat)),
      });
    }
  };

  const pickAccess = () => {
    const options = [...ACCESS.map(item => (item.id === access ? `${item.label} ✓` : item.label)), 'Cancel'];
    ActionSheetIOS.showActionSheetWithOptions({title: 'Access', options, cancelButtonIndex: ACCESS.length}, index => {
      if (index < ACCESS.length) onSetAccess(ACCESS[index].id as Access);
    });
  };

  const renderMemberRow = (agent: Agent, onPress: () => void, task?: Task, first?: boolean) => {
    const name = agentModelName(agent, providers);
    const status = agentStatus(agent, latestRun?.messages ?? NO_MESSAGES, live, channel.working, leadWait);
    const limited = atLimit(providers.find(provider => provider.id === agent.provider));
    const line = status.active ? status.text : memberSeatLine(agent, providers, limited);
    return <View key={agent.handle} style={[styles.memberRow, !first && styles.rule]}>
      <Pressable accessibilityRole="button" accessibilityLabel={`${roleLabel(agent.handle)}, ${name}`} onPress={onPress}
        style={({pressed}) => [styles.memberPress, pressed && styles.rowPressed]}>
        <Avatar provider={agent.provider} size={32} />
        <View style={styles.lines}>
          <View style={styles.nameRow}>
            <Text numberOfLines={1} style={styles.name}>{name}</Text>
            {status.active ? <DotMark dot="working" size={7} /> : null}
          </View>
          {line ? <Text numberOfLines={1} style={[styles.meta, status.active && styles.metaActive]}>{line}</Text> : null}
        </View>
        <Icon name="chevronRight" size={16} color={colors.muted} />
      </Pressable>
      {task ? <GlyphButton name="listTodo" label={`Open task for ${roleLabel(agent.handle)}`} size={18} color={colors.secondary}
        onPress={() => onOpenTask(task.id)} /> : null}
    </View>;
  };

  const accessLabel = ACCESS.find(item => item.id === access)?.label ?? access;
  const offReviewer = effectiveLastReviewer ?? resolvedSeat(lead);
  const offReviewerName = offReviewer
    ? agentModelName({...offReviewer, name: providers.find(item => item.id === offReviewer.provider)?.agent ?? offReviewer.provider}, providers)
    : '';

  return <View style={styles.screen}>
    <Bar back title={channel.name} subtitle="Team" />
    <ScrollView contentContainerStyle={styles.list}>
      {lead ? <>
        <Heading text="Lead" />
        <Group>{renderMemberRow(lead, openLeadPicker, undefined, true)}</Group>
      </> : null}

      <Heading text={`Workers — ${workers.length}`} action={<View style={styles.headActions}>
        <GlyphButton name="swap" label="Change every worker’s model" size={18} color={colors.secondary} onPress={openAllWorkersPicker} />
        {workers.length < MOST_WORKERS ? <GlyphButton name="plus" label="Add a worker" size={18} color={colors.secondary}
          onPress={() => commit(addWorkerSeat(teamSetup(team, effectiveLastReviewer)))} /> : null}
      </View>} />
      <Group>
        {workers.map((worker, index) => renderMemberRow(worker, () => openWorkerPicker(index), latestTaskFor(worker.handle), index === 0))}
      </Group>

      <Heading text="Reviewer" action={reviewer
        ? <GlyphButton name="close" label="Turn the reviewer off" size={17} color={colors.secondary}
          onPress={() => commit(toggleReview(teamSetup(team, effectiveLastReviewer), false, effectiveLastReviewer))} />
        : <GlyphButton name="plus" label="Add a reviewer" size={18} color={colors.secondary}
          onPress={() => commit(toggleReview(teamSetup(team, effectiveLastReviewer), true, effectiveLastReviewer))} />} />
      <Group>
        {reviewer ? renderMemberRow(reviewer, openReviewerPicker, undefined, true)
          : <Pressable accessibilityRole="button" accessibilityLabel="Turn the reviewer on" onPress={openReviewerPicker}
            style={({pressed}) => [styles.memberPress, styles.off, pressed && styles.rowPressed]}>
            <Avatar provider={offReviewer?.provider ?? null} size={32} />
            <View style={styles.lines}>
              <Text style={styles.name}>Off</Text>
              {offReviewerName ? <Text numberOfLines={1} style={styles.meta}>{offReviewerName}</Text> : null}
            </View>
            <Icon name="chevronRight" size={16} color={colors.muted} />
          </Pressable>}
      </Group>

      <Heading text="Settings" />
      <Group>
        <Pressable accessibilityRole="button" accessibilityLabel={`Access: ${accessLabel}`} onPress={pickAccess}
          style={({pressed}) => [styles.settingRow, pressed && styles.rowPressed]}>
          <Text style={[styles.name, styles.grow]}>Access</Text>
          <Text style={styles.value}>{accessLabel}</Text>
          <Icon name="chevronRight" size={16} color={colors.muted} />
        </Pressable>
      </Group>

      {subagentHandles.length ? <>
        <Heading text={`Subagents — ${subagentHandles.length}`} />
        <Group>
          {subagentHandles.map((handle, index) => {
            const doing = live[handle];
            const msg = latestRun?.messages.find(item => item.from === handle);
            const author = doing?.author ?? msg?.author;
            const name = author ? authorModelName(author, handle, team.agents, providers) : roleLabel(handle);
            const status = agentStatus({handle, role: 'worker'}, latestRun?.messages ?? NO_MESSAGES, live, channel.working, null);
            return <View key={handle} style={[styles.subRow, index > 0 && styles.rule]}>
              <Avatar provider={author?.provider ?? null} size={30} />
              <View style={styles.lines}>
                <View style={styles.nameRow}>
                  <Text numberOfLines={1} style={styles.name}>{name}</Text>
                  {status.active ? <DotMark dot="working" size={7} /> : null}
                </View>
                <Text numberOfLines={1} style={styles.meta}>{status.active ? status.text : roleLabel(handle)}</Text>
              </View>
            </View>;
          })}
        </Group>
      </> : null}
    </ScrollView>
  </View>;
});

/** Creates a new project, optionally inside a folder already used on the computer. */
export const NewProjectScreen = memo(function NewProjectScreen({
  projects, channels, onCreate,
}: {
  projects: Project[];
  channels: Channel[];
  onCreate: (name: string, folder: string | null) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [name, setName] = useState('');
  const [folder, setFolder] = useState<string | null>(null);
  const folders = useMemo(() => knownFolders([...projects, ...channels]), [projects, channels]);
  const trimmed = name.trim();

  const create = () => {
    if (!trimmed) return;
    onCreate(trimmed, folder);
  };

  return <View style={styles.screen}>
    <Bar back title="New project" right={<Pressable accessibilityRole="button" accessibilityLabel="Create project" disabled={!trimmed} onPress={create}
      style={({pressed}) => [styles.actionBtn, !trimmed && styles.dim, pressed && styles.pressed]}>
      <Text style={styles.actionLabel}>Create</Text>
    </Pressable>} />
    <ScrollView contentContainerStyle={styles.list} keyboardShouldPersistTaps="handled">
      <Heading text="Name" />
      <View style={styles.group}>
        <TextInput value={name} onChangeText={setName} autoFocus placeholder="Project name" placeholderTextColor={colors.placeholder}
          returnKeyType="done" onSubmitEditing={create} accessibilityLabel="Project name" style={styles.nameField} />
      </View>

      <Heading text="Folder" />
      <View style={styles.group}>
        <Row label="No folder" onPress={() => setFolder(null)} style={styles.folderRow}>
          <Text style={[styles.name, styles.grow]}>No folder</Text>
          {folder === null ? <Icon name="check" size={18} color={colors.text} /> : null}
        </Row>
        {folders.map(path => <Row key={path} label={folderName(path)} onPress={() => setFolder(path)} style={[styles.folderRow, styles.rule]}>
          <View style={styles.lines}>
            <Text numberOfLines={1} style={styles.name}>{folderName(path)}</Text>
            <Text numberOfLines={1} style={styles.meta}>{path}</Text>
          </View>
          {folder === path ? <Icon name="check" size={18} color={colors.text} /> : null}
        </Row>)}
      </View>
    </ScrollView>
  </View>;
});

function Group({children}: {children: React.ReactNode}) {
  const styles = useStyles();
  return <View style={styles.group}>{children}</View>;
}

const useStyles = themed(colors => StyleSheet.create({
  screen: {flex: 1, backgroundColor: colors.bg},
  list: {paddingBottom: 32},
  headActions: {flexDirection: 'row', alignItems: 'center'},
  group: {marginHorizontal: 16, borderRadius: 12, backgroundColor: colors.panel, overflow: 'hidden'},
  memberRow: {flexDirection: 'row', alignItems: 'center', paddingRight: 4},
  memberPress: {flex: 1, minHeight: 58, flexDirection: 'row', alignItems: 'center', gap: 12, paddingHorizontal: 16, paddingVertical: 8},
  subRow: {minHeight: 54, flexDirection: 'row', alignItems: 'center', gap: 12, paddingHorizontal: 16, paddingVertical: 8},
  settingRow: {minHeight: 48, flexDirection: 'row', alignItems: 'center', gap: 12, paddingHorizontal: 16, paddingVertical: 10},
  folderRow: {minHeight: 48, paddingVertical: 10},
  rule: {borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: colors.hairline},
  rowPressed: {backgroundColor: colors.fill},
  pressed: {opacity: 0.55},
  off: {opacity: 0.55},
  dim: {opacity: 0.35},
  lines: {flex: 1, minWidth: 0, gap: 2},
  nameRow: {flexDirection: 'row', alignItems: 'center', gap: 6},
  name: {fontSize: 17, color: colors.text},
  grow: {flex: 1},
  meta: {fontSize: 13, color: colors.muted},
  metaActive: {color: colors.secondary},
  value: {fontSize: 17, color: colors.muted, textAlign: 'right', flexShrink: 1},
  empty: {fontSize: 15, color: colors.muted, textAlign: 'center', paddingVertical: 32},
  actionBtn: {minHeight: TARGET, justifyContent: 'center', paddingHorizontal: 12},
  actionLabel: {fontSize: 17, fontWeight: '600', color: colors.text},
  nameField: {minHeight: 48, paddingHorizontal: 16, fontSize: 17, color: colors.text},
}));
