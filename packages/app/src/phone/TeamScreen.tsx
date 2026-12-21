/** Channel team & settings panel, notes editor, and new channel screen for the iPhone app. */
import React, {memo, useMemo, useState} from 'react';
import {ActionSheetIOS, Pressable, ScrollView, StyleSheet, Text, TextInput, View} from 'react-native';
import {Avatar} from '../Avatar';
import {folderName} from '../dms';
import {Icon} from '../Icon';
import type {Access, Activity, Agent, Channel, Message, Provider, Seat, Task, TeamSetup} from '../protocol';
import {groupRuns, subAgents} from '../runs';
import {ACCESS, MOST_WORKERS, SUBAGENT, agentModelName, agentStatus, atLimit, authorModelName, leadWaitNote,
  memberSeatLine, roleLabel, sameSeat, seatOf, teamSetup} from '../team';
import {themed, useTheme} from '../theme';
import type {ModelSelectProps} from './ModelSelect';
import {useBack} from './Stack';
import {addWorkerSeat, knownFolders, removeWorkerSeat, setAllWorkersSeat, setReviewerSeat, setWorkerSeat, toggleReview} from './teamHelpers';
import {Bar, DotMark, GlyphButton, Heading, Row, TARGET} from './ui';

const NO_MESSAGES: Message[] = [];
const NO_TASKS: Task[] = [];
const NOBODY: Record<string, Activity> = {};

function resolvedSeat(agent: Agent | undefined): Seat | null {
  return agent ? {provider: agent.provider, model: agent.model, effort: agent.effort, fast: agent.fast} : null;
}

/** A channel's team panel: lead, workers, reviewer, access, notes, and any active subagents. */
export const TeamScreen = memo(function TeamScreen({
  channel, providers, messages, tasks, activity, lastReviewer, onRememberReviewer, access, onSetAccess, onSetTeam, onPickModel, onOpenNotes, onOpenTask,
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
  onOpenNotes: () => void;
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

  if (!team) {
    return <View style={styles.screen}>
      <Bar back title={channel.name} />
      <Text style={styles.empty}>No team configured.</Text>
    </View>;
  }

  const lead = team.agents.find(agent => agent.role === 'lead');
  const workers = team.agents.filter(agent => agent.role === 'worker');
  const reviewer = team.agents.find(agent => agent.role === 'reviewer');
  const effectiveLastReviewer = reviewer ? seatOf(reviewer) : lastReviewer;
  const setup = teamSetup(team, effectiveLastReviewer);
  const leadWait = leadWaitNote(team.agents, live, channel.working);

  const commit = (next: TeamSetup) => {
    if (reviewer) onRememberReviewer(seatOf(reviewer) ?? effectiveLastReviewer ?? {provider: reviewer.provider, model: reviewer.model, effort: reviewer.effort, fast: reviewer.fast});
    onSetTeam(next);
  };

  const latestTaskFor = (handle: string) => {
    for (let i = taskList.length - 1; i >= 0; i--) {
      if (taskList[i].handle === handle) return taskList[i];
    }
    return undefined;
  };

  const openLeadPicker = () => {
    onPickModel({
      title: 'Lead model',
      providers,
      value: setup.lead,
      current: resolvedSeat(lead),
      auto: true,
      onPick: seat => commit({...teamSetup(team, effectiveLastReviewer), lead: seat}),
    });
  };

  const openAllWorkersPicker = () => {
    const first = setup.workers[0] ?? null;
    const same = setup.workers.every(seat => sameSeat(seat, first));
    onPickModel({
      title: 'Every worker’s model',
      providers,
      value: first,
      current: same ? resolvedSeat(workers[0]) : null,
      auto: true,
      unset: !same,
      onPick: seat => commit(setAllWorkersSeat(teamSetup(team, effectiveLastReviewer), seat)),
    });
  };

  const openWorkerPicker = (index: number) => {
    const worker = workers[index];
    const handle = worker?.handle ?? `worker-${index + 1}`;
    const task = latestTaskFor(handle);
    const actions = [
      ...(task ? [{label: 'Open task', onPress: () => onOpenTask(task.id)}] : []),
      ...(setup.workers.length > 1 ? [{
        label: 'Remove worker',
        danger: true,
        onPress: () => commit(removeWorkerSeat(teamSetup(team, effectiveLastReviewer), index)),
      }] : []),
    ];
    onPickModel({
      title: `${roleLabel(handle)} model`,
      providers,
      value: setup.workers[index] ?? null,
      current: resolvedSeat(worker),
      auto: true,
      actions: actions.length ? actions : undefined,
      onPick: seat => commit(setWorkerSeat(teamSetup(team, effectiveLastReviewer), index, seat)),
    });
  };

  const openReviewerPicker = () => {
    if (setup.review) {
      onPickModel({
        title: 'Reviewer model',
        providers,
        value: setup.reviewer,
        current: resolvedSeat(reviewer),
        auto: true,
        actions: [{label: 'Off', onPress: () => commit(toggleReview(teamSetup(team, effectiveLastReviewer), false, effectiveLastReviewer))}],
        onPick: seat => commit(setReviewerSeat(teamSetup(team, effectiveLastReviewer), seat)),
      });
    } else {
      onPickModel({
        title: 'Turn the reviewer on',
        providers,
        value: effectiveLastReviewer,
        current: effectiveLastReviewer,
        auto: true,
        unset: true,
        onPick: seat => commit(setReviewerSeat(teamSetup(team, effectiveLastReviewer), seat)),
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
  const notesPreview = channel.notes.trim().split(/\r?\n/)[0]?.trim() || '';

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
            <Avatar provider={effectiveLastReviewer?.provider ?? null} size={32} />
            <View style={styles.lines}>
              <Text style={styles.name}>Off</Text>
              <Text numberOfLines={1} style={styles.meta}>
                {effectiveLastReviewer
                  ? agentModelName({...effectiveLastReviewer, name: providers.find(item => item.id === effectiveLastReviewer.provider)?.agent ?? effectiveLastReviewer.provider}, providers)
                  : 'Auto'}
              </Text>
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
        <Pressable accessibilityRole="button" accessibilityLabel="Notes" onPress={onOpenNotes}
          style={({pressed}) => [styles.settingRow, styles.rule, pressed && styles.rowPressed]}>
          <Text style={styles.name}>Notes</Text>
          <Text numberOfLines={1} style={[styles.value, styles.grow, !notesPreview && styles.placeholder]}>
            {notesPreview || 'Add notes…'}
          </Text>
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

/** Editor for what a channel's team keeps in mind between sessions. */
export const NotesScreen = memo(function NotesScreen({
  channel, onSave,
}: {
  channel: Channel;
  onSave: (notes: string) => Promise<void>;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const goBack = useBack();
  const [text, setText] = useState(channel.notes);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const dirty = text !== channel.notes;

  const save = () => {
    if (saving || !dirty) return;
    setSaving(true);
    setError(null);
    onSave(text).then(() => goBack(), cause => {
      setSaving(false);
      setError(cause instanceof Error ? cause.message : String(cause));
    });
  };

  return <View style={styles.screen}>
    <Bar back title="Notes" right={<Pressable accessibilityRole="button" accessibilityLabel="Save notes" disabled={saving || !dirty} onPress={save}
      style={({pressed}) => [styles.actionBtn, (saving || !dirty) && styles.dim, pressed && styles.pressed]}>
      <Text style={styles.actionLabel}>{saving ? 'Saving…' : 'Save'}</Text>
    </Pressable>} />
    {error ? <Text accessibilityRole="alert" style={styles.error}>{error}</Text> : null}
    <TextInput value={text} onChangeText={setText} multiline autoFocus textAlignVertical="top"
      placeholder="What the team should keep in mind…" placeholderTextColor={colors.placeholder}
      accessibilityLabel="Channel notes" style={styles.notesField} />
  </View>;
});

/** Creates a new team channel, optionally inside a folder already used on the computer. */
export const NewChannelScreen = memo(function NewChannelScreen({
  channels, onCreate,
}: {
  channels: Channel[];
  onCreate: (name: string, folder: string | null) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [name, setName] = useState('');
  const [folder, setFolder] = useState<string | null>(null);
  const folders = useMemo(() => knownFolders(channels), [channels]);
  const trimmed = name.trim();

  const create = () => {
    if (!trimmed) return;
    onCreate(trimmed, folder);
  };

  return <View style={styles.screen}>
    <Bar back title="New channel" right={<Pressable accessibilityRole="button" accessibilityLabel="Create channel" disabled={!trimmed} onPress={create}
      style={({pressed}) => [styles.actionBtn, !trimmed && styles.dim, pressed && styles.pressed]}>
      <Text style={styles.actionLabel}>Create</Text>
    </Pressable>} />
    <ScrollView contentContainerStyle={styles.list} keyboardShouldPersistTaps="handled">
      <Heading text="Name" />
      <View style={styles.group}>
        <TextInput value={name} onChangeText={setName} autoFocus placeholder="Channel name" placeholderTextColor={colors.placeholder}
          returnKeyType="done" onSubmitEditing={create} accessibilityLabel="Channel name" style={styles.nameField} />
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
  placeholder: {color: colors.placeholder},
  empty: {fontSize: 15, color: colors.muted, textAlign: 'center', paddingVertical: 32},
  actionBtn: {minHeight: TARGET, justifyContent: 'center', paddingHorizontal: 12},
  actionLabel: {fontSize: 17, fontWeight: '600', color: colors.text},
  error: {marginHorizontal: 16, marginTop: 10, padding: 10, borderRadius: 10, overflow: 'hidden', backgroundColor: colors.dangerTint, color: colors.danger, fontSize: 14},
  notesField: {flex: 1, paddingHorizontal: 16, paddingTop: 14, paddingBottom: 24, fontSize: 17, lineHeight: 24, color: colors.text},
  nameField: {minHeight: 48, paddingHorizontal: 16, fontSize: 17, color: colors.text},
}));
