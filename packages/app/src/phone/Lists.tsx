/** The phone's lists: projects, a project's chats and direct chats, the computers paired with, and the Board by column. */
import React, {memo} from 'react';
import {ScrollView, StyleSheet, Text, View} from 'react-native';
import {dot, since} from '../attention';
import {Avatar} from '../Avatar';
import {boardColumns, cardChanges, cardStatus, cardTitle, columnHeader, type BoardCard} from '../boardColumns';
import {useNow} from '../Chat';
import {dmModels, latestDm, modelDots, pastModelChats} from '../dms';
import {Icon} from '../Icon';
import {ProjectIcon} from '../ProjectIcon';
import {lastAt, projectChats, projectDot} from '../projects';
import type {Automation, Channel, Project, Provider, Seat, Settings, Task} from '../protocol';
import type {RemoteState} from '../remote/client';
import {clockTime} from '../tasks';
import {agentModelName} from '../team';
import {themed, useTheme} from '../theme';
import {HomeLimitRings} from './LimitsScreen';
import {Bar, DotMark, GlyphButton, Heading, Row} from './ui';

const NO_CHANNELS: Channel[] = [];
const NO_PROJECTS: Project[] = [];

/** A computer under Environments: its name, and whether it is the one on screen. */
export type EnvironmentRow = {id: string; name: string; open: boolean};

/**
 * The phone's Home: each project with its icon, dot and when it was last at, then the computers paired with and the
 * usage limit rings. Tapping a project opens its chats; holding it renames or removes it.
 */
export const Home = memo(function Home({title, projects, channels, providers, boardDot, environments, onProject, onProjectMenu, onNewProject, onBoard, onSettings, onEnvironment, onEnvironmentMenu, onAddEnvironment, onLimits}: {
  title: string; projects: Project[] | undefined; channels: Channel[] | undefined; providers: Provider[]; boardDot: boolean; environments: EnvironmentRow[];
  onProject: (project: Project) => void; onProjectMenu?: (project: Project) => void; onNewProject: () => void;
  onBoard: () => void; onSettings: () => void;
  onEnvironment: (id: string) => void; onEnvironmentMenu: (id: string) => void; onAddEnvironment: () => void;
  onLimits?: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const now = useNow();
  const all = channels ?? NO_CHANNELS;
  const list = projects ?? NO_PROJECTS;
  return <View style={styles.screen}>
    <Bar title={title}
      left={<View>
        <GlyphButton name="board" label="Board" onPress={onBoard} />
        {boardDot ? <View pointerEvents="none" style={styles.badge}><DotMark dot="waiting" size={8} /></View> : null}
      </View>}
      right={<>
        <GlyphButton name="plus" label="New project" onPress={onNewProject} />
        <GlyphButton name="settings" label="Settings" onPress={onSettings} />
      </>} />
    <ScrollView contentInsetAdjustmentBehavior="automatic" contentContainerStyle={styles.list}>
      {list.length ? <Heading text="Projects" /> : null}
      {list.map(project => {
        const state = projectDot(all, project.id);
        const {chats, direct} = projectChats(all, project.id);
        const chat = chats.at(0);
        const dm = direct.at(0);
        const latest = chat && dm ? (lastAt(chat) >= lastAt(dm) ? chat : dm) : (chat ?? dm ?? null);
        return <Row key={project.id} label={project.name} onPress={() => onProject(project)}
          onLongPress={onProjectMenu ? () => onProjectMenu(project) : undefined}>
          <ProjectIcon project={project} size={40} radius={11} />
          <Text numberOfLines={1} style={[styles.name, styles.grow, (state === 'waiting' || state === 'unread') && styles.strong]}>{project.name}</Text>
          {latest ? <Text style={styles.meta}>{since(lastAt(latest), now)}</Text> : null}
          <DotMark dot={state} />
        </Row>;
      })}
      <Heading text="Environments" action={<GlyphButton name="plus" label="Add environment" size={18} onPress={onAddEnvironment} />} />
      {environments.map(item => <Row key={item.id} label={item.name} onPress={() => onEnvironment(item.id)} onLongPress={() => onEnvironmentMenu(item.id)}>
        <View style={styles.face}><Icon name="monitor" size={18} color={colors.muted} /></View>
        <Text numberOfLines={1} style={[styles.name, styles.grow]}>{item.name}</Text>
        {item.open ? <Icon name="check" size={18} color={colors.text} /> : null}
      </Row>)}
      {onLimits ? <HomeLimitRings providers={providers} onOpen={onLimits} /> : null}
    </ScrollView>
  </View>;
});

/** What a DM's model is called, as the sidebar calls it. */
export function seatName(seat: Pick<Seat, 'provider' | 'model'>, providers: Provider[]): string {
  return agentModelName({...seat, name: providers.find(item => item.id === seat.provider)?.agent ?? seat.provider}, providers);
}

/** A project: its Notes, its Archived chats, its team chats, and its Direct Messages models (configured in Settings). */
export const ProjectScreen = memo(function ProjectScreen({
  project, channels, providers, settings, onOpen, onNotes, onArtifacts, onArchived, onNewChat, onOpenDmModel, onManageDms, onChatMenu,
}: {
  project: Project; channels: Channel[] | undefined; providers: Provider[]; settings: Settings;
  onOpen: (channel: Channel) => void; onNotes: () => void; onArtifacts: () => void; onArchived?: () => void; onNewChat: () => void;
  onOpenDmModel: (seat: Seat) => void; onManageDms?: () => void; onChatMenu?: (channel: Channel) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const now = useNow();
  const all = channels ?? NO_CHANNELS;
  const {chats} = projectChats(all, project.id);
  const dms = dmModels(settings.dmModels, providers);
  const dots = modelDots(all, project.id);
  const chatRow = (channel: Channel) => <Row key={channel.id} label={channel.name} onPress={() => onOpen(channel)}
    onLongPress={onChatMenu ? () => onChatMenu(channel) : undefined}>
    <View style={styles.face}>
      {channel.kind === 'dm'
        ? <Avatar provider={channel.model?.provider ?? null} size={30} />
        : <Icon name="users" size={18} color={colors.muted} />}
    </View>
    <Text numberOfLines={1} style={[styles.name, styles.grow, channel.unread > 0 && styles.strong]}>{channel.name}</Text>
    <Text style={styles.meta}>{since(lastAt(channel), now)}</Text>
    <DotMark dot={dot(channel)} />
  </Row>;
  return <View style={styles.screen}>
    <Bar back title={project.name} />
    <ScrollView contentContainerStyle={styles.list}>
      <Row label="Notes" onPress={onNotes}>
        <View style={styles.face}><Icon name="notes" size={18} color={colors.muted} /></View>
        <Text numberOfLines={1} style={[styles.name, styles.grow]}>Notes</Text>
      </Row>
      <Row label="Artifacts" onPress={onArtifacts}>
        <View style={styles.face}><Icon name="shapes" size={18} color={colors.muted} /></View>
        <Text numberOfLines={1} style={[styles.name, styles.grow]}>Artifacts</Text>
      </Row>
      {onArchived ? <Row label="Archived" onPress={onArchived}>
        <View style={styles.face}><Icon name="archive" size={18} color={colors.muted} /></View>
        <Text numberOfLines={1} style={[styles.name, styles.grow]}>Archived</Text>
      </Row> : null}
      <Heading text="Chats" action={<GlyphButton name="plus" label="New chat" size={18} onPress={onNewChat} />} />
      {chats.map(chatRow)}
      <Heading text="Direct Messages"
        action={onManageDms ? <GlyphButton name="settings" label="Manage direct messages" size={16} color={colors.muted} onPress={onManageDms} /> : undefined} />
      {dms.map(seat => {
        const key = `${seat.provider}/${seat.model}`;
        const state = dots.get(key) ?? null;
        const latest = latestDm(all, seat, project.id);
        const name = seatName(seat, providers);
        return <Row key={key} label={name} onPress={() => onOpenDmModel(seat)}>
          <View style={styles.face}><Avatar provider={seat.provider} size={30} /></View>
          <Text numberOfLines={1} style={[styles.name, styles.grow, (state === 'waiting' || state === 'unread') && styles.strong]}>{name}</Text>
          {latest ? <Text style={styles.meta}>{since(lastAt(latest), now)}</Text> : null}
          <DotMark dot={state} />
        </Row>;
      })}
    </ScrollView>
  </View>;
});

/** Every active chat with a model inside a project, newest first. */
export const DmChats = memo(function DmChats({project, seat, channels, providers, onOpen, onNew, onChatMenu}: {
  project: Project; seat: Seat; channels: Channel[] | undefined; providers: Provider[];
  onOpen: (channel: Channel) => void; onNew: () => void; onChatMenu?: (channel: Channel) => void;
}) {
  const styles = useStyles();
  const now = useNow();
  const {active} = pastModelChats(channels ?? NO_CHANNELS, seat, project.id);
  const chat = (channel: Channel) => <Row key={channel.id} label={channel.name} onPress={() => onOpen(channel)}
    onLongPress={onChatMenu ? () => onChatMenu(channel) : undefined}>
    <Text numberOfLines={1} style={[styles.name, styles.grow, channel.unread > 0 && styles.strong]}>{channel.name}</Text>
    <Text style={styles.meta}>{since(lastAt(channel), now)}</Text>
    <DotMark dot={dot(channel)} />
  </Row>;
  return <View style={styles.screen}>
    <Bar back title={seatName(seat, providers)} subtitle={project.name} right={<GlyphButton name="plus" label="New chat" onPress={onNew} />} />
    <ScrollView contentContainerStyle={styles.list}>
      {active.map(chat)}
    </ScrollView>
  </View>;
});

/** The Board as one list: Needs you, Working, Scheduled and Done, one after another. */
export const BoardList = memo(function BoardList({tasksById, channels, automations, settings, onCard, onAutomationMenu}: {
  tasksById: Record<string, Task[]>; channels: Channel[]; automations: Automation[]; settings: Settings;
  onCard: (card: BoardCard) => void; onAutomationMenu: (automation: Automation) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const now = useNow();
  const columns = boardColumns(tasksById, channels, now, automations, settings.boardWorkers);
  const nameOf = (id: string) => channels.find(channel => channel.id === id)?.name ?? '';
  return <View style={styles.screen}>
    <Bar back title="Board" />
    <ScrollView contentContainerStyle={styles.list}>
      {columns.map(column => <View key={column.id}>
        <Heading text={columnHeader(column)} />
        {column.cards.map(card => {
          const status = cardStatus(card, now);
          const changes = card.kind === 'task' ? cardChanges(card.task.landing) : null;
          const where = card.kind === 'automation' ? nameOf(card.automation.channelId) : card.kind === 'task' ? nameOf(card.task.channelId) : card.channel.name;
          const title = cardTitle(card);
          const meta = [where === title ? null : where, status, changes].filter(Boolean).join(' · ');
          const menu = card.kind === 'automation' ? () => onAutomationMenu(card.automation) : undefined;
          return <Row key={card.key} label={title} onPress={() => onCard(card)} onLongPress={menu} style={menu && styles.withMenu}>
            <View style={styles.lines}>
              <Text numberOfLines={2} style={styles.name}>{title}</Text>
              {meta ? <Text numberOfLines={1} style={styles.meta}>{meta}</Text> : null}
            </View>
            {menu ? <GlyphButton name="more" label={`Options for ${title}`} color={colors.muted} onPress={menu} /> : null}
            {column.id === 'done' ? <Text style={styles.meta}>{since(card.at, now)}</Text> : null}
          </Row>;
        })}
      </View>)}
    </ScrollView>
  </View>;
});

/** What the link's state says on screen, or null while it is up. */
export function stateWords(state: RemoteState, computer: string, reconnecting = false): string | null {
  switch (state.kind) {
    case 'ready': return null;
    case 'connecting': return state.unreachable ? `Can't reach ${computer}` : reconnecting ? 'Reconnecting…' : 'Connecting…';
    case 'offline': return `${computer} is offline`;
    case 'paused': return 'Paused · Touch to go on';
    case 'replaced': return 'Opened elsewhere · Touch to go on';
    case 'limited': return state.until ? `The relay's daily limit is reached · Until ${clockTime(state.until)}` : "The relay's daily limit is reached";
    case 'unpaired': return 'No longer paired';
    case 'failed': return state.message?.length ? state.message : 'Could not pair';
  }
}

const useStyles = themed(colors => StyleSheet.create({
  screen: {flex: 1, backgroundColor: colors.bg},
  list: {paddingBottom: 32},
  badge: {position: 'absolute', top: 9, right: 9},
  face: {width: 30, alignItems: 'center'},
  withMenu: {paddingRight: 6},
  lines: {flex: 1, minWidth: 0, gap: 2},
  name: {fontSize: 17, color: colors.text},
  grow: {flex: 1},
  strong: {fontWeight: '600'},
  meta: {fontSize: 13, color: colors.muted},
}));
