/** The phone's lists: channels, the models to DM and their chats, the computers paired with, the Board by column, the models to start a chat with, and its settings. */
import React, {memo, useMemo, useState} from 'react';
import {Alert, ScrollView, StyleSheet, Text, View} from 'react-native';
import {dot, since} from '../attention';
import {Avatar} from '../Avatar';
import {boardColumns, cardChanges, cardStatus, cardTitle, columnHeader, type BoardCard} from '../boardColumns';
import {useNow} from '../Chat';
import {chatsOf, lastAt, latestDm, modelDots, pastChats} from '../dms';
import {Icon} from '../Icon';
import type {Automation, Channel, Provider, Seat, Settings, Task} from '../protocol';
import type {RemoteState} from '../remote/client';
import {clockTime} from '../tasks';
import {agentModelName} from '../team';
import {themed, useTheme} from '../theme';
import {Bar, DotMark, GlyphButton, Heading, Row, WideButton} from './ui';

const NO_CHANNELS: Channel[] = [];

/** A computer under Environments: its name, and whether it is the one on screen. */
export type EnvironmentRow = {id: string; name: string; open: boolean};

/**
 * As the desktop's sidebar: the channels as they were made, the models to DM, each with its chats' dot and when it was
 * last at, and the computers paired with, the open one ticked. A model opens its chats; a computer switches to it, and
 * held down, renames or removes it.
 */
export const Home = memo(function Home({title, channels, dms, providers, boardDot, environments, onOpen, onDms, onBoard, onNew, onSettings, onEnvironment, onEnvironmentMenu, onAddEnvironment}: {
  title: string; channels: Channel[] | undefined; dms: Seat[]; providers: Provider[]; boardDot: boolean; environments: EnvironmentRow[];
  onOpen: (channel: Channel) => void; onDms: (seat: Seat) => void; onBoard: () => void; onNew: () => void; onSettings: () => void;
  onEnvironment: (id: string) => void; onEnvironmentMenu: (id: string) => void; onAddEnvironment: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const now = useNow();
  const all = channels ?? NO_CHANNELS;
  const teams = useMemo(() => all.filter(channel => channel.kind === 'channel'), [all]);
  const dots = useMemo(() => modelDots(all), [all]);
  return <View style={styles.screen}>
    <Bar title={title}
      left={<View>
        <GlyphButton name="board" label="Board" onPress={onBoard} />
        {boardDot ? <View pointerEvents="none" style={styles.badge}><DotMark dot="waiting" size={8} /></View> : null}
      </View>}
      right={<>
        <GlyphButton name="plus" label="New chat" onPress={onNew} />
        <GlyphButton name="settings" label="Settings" onPress={onSettings} />
      </>} />
    <ScrollView contentInsetAdjustmentBehavior="automatic" contentContainerStyle={styles.list}>
      {teams.length ? <Heading text="Channels" /> : null}
      {teams.map(channel => <Row key={channel.id} label={channel.name} onPress={() => onOpen(channel)}>
        <View style={styles.face}><Icon name="hash" size={18} color={colors.muted} /></View>
        <Text numberOfLines={1} style={[styles.name, styles.grow, channel.unread > 0 && styles.strong]}>{channel.name}</Text>
        <DotMark dot={dot(channel)} />
      </Row>)}
      {dms.length ? <Heading text="Direct Messages" /> : null}
      {dms.map(seat => {
        const key = `${seat.provider}/${seat.model}`;
        const state = dots.get(key) ?? null;
        const latest = latestDm(all, seat);
        const name = seatName(seat, providers);
        return <Row key={key} label={name} onPress={() => onDms(seat)}>
          <View style={styles.face}><Avatar provider={seat.provider} size={30} /></View>
          <Text numberOfLines={1} style={[styles.name, styles.grow, (state === 'waiting' || state === 'unread') && styles.strong]}>{name}</Text>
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
    </ScrollView>
  </View>;
});

/** What a DM's model is called, as the sidebar calls it. */
export function seatName(seat: Pick<Seat, 'provider' | 'model'>, providers: Provider[]): string {
  return agentModelName({...seat, name: providers.find(item => item.id === seat.provider)?.agent ?? seat.provider}, providers);
}

/** Every chat with a model, by folder and newest first, then the archived ones, folded away until asked for. */
export const DmChats = memo(function DmChats({seat, channels, providers, onOpen, onNew}: {
  seat: Seat; channels: Channel[] | undefined; providers: Provider[]; onOpen: (channel: Channel) => void; onNew: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const now = useNow();
  const [showArchived, setShowArchived] = useState(false);
  const {groups, archived} = useMemo(() => pastChats(chatsOf(channels ?? NO_CHANNELS, seat)), [channels, seat]);
  const chat = (channel: Channel) => <Row key={channel.id} label={channel.name} onPress={() => onOpen(channel)}>
    <Text numberOfLines={1} style={[styles.name, styles.grow, channel.unread > 0 && styles.strong]}>{channel.name}</Text>
    <Text style={styles.meta}>{since(lastAt(channel), now)}</Text>
    <DotMark dot={dot(channel)} />
  </Row>;
  return <View style={styles.screen}>
    <Bar back title={seatName(seat, providers)} right={<GlyphButton name="plus" label="New chat" onPress={onNew} />} />
    <ScrollView contentContainerStyle={styles.list}>
      {groups.map(group => <View key={group.folder ?? ''}>
        {groups.length > 1 || group.folder ? <Heading text={group.name} /> : null}
        {group.chats.map(chat)}
      </View>)}
      {archived.length ? <Row label="Archived" onPress={() => setShowArchived(open => !open)} style={styles.fold}>
        <Text style={[styles.meta, styles.grow]}>Archived</Text>
        <Icon name={showArchived ? 'chevronDown' : 'chevronRight'} size={16} color={colors.muted} />
      </Row> : null}
      {showArchived ? archived.map(chat) : null}
    </ScrollView>
  </View>;
});

/** The Board as one list: Needs you, Working, Scheduled and Done, one after another. */
export const BoardList = memo(function BoardList({tasksById, channels, automations, settings, onCard}: {
  tasksById: Record<string, Task[]>; channels: Channel[]; automations: Automation[]; settings: Settings;
  onCard: (card: BoardCard) => void;
}) {
  const styles = useStyles();
  const now = useNow();
  const columns = useMemo(() => boardColumns(tasksById, channels, now, automations, settings.boardWorkers),
    [tasksById, channels, now, automations, settings.boardWorkers]);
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
          return <Row key={card.key} label={title} onPress={() => onCard(card)}>
            <View style={styles.lines}>
              <Text numberOfLines={2} style={styles.name}>{title}</Text>
              {meta ? <Text numberOfLines={1} style={styles.meta}>{meta}</Text> : null}
            </View>
            {column.id === 'done' ? <Text style={styles.meta}>{since(card.at, now)}</Text> : null}
          </Row>;
        })}
      </View>)}
    </ScrollView>
  </View>;
});

/** Every model of a CLI that is ready, by CLI: one starts a chat with it. */
export const NewChat = memo(function NewChat({providers, onPick}: {providers: Provider[]; onPick: (seat: Seat) => void}) {
  const styles = useStyles();
  const ready = providers.filter(provider => provider.signedIn && provider.models.length);
  return <View style={styles.screen}>
    <Bar back title="New chat" />
    <ScrollView contentContainerStyle={styles.list}>
      {ready.map(provider => <View key={provider.id}>
        <Heading text={provider.name} />
        {provider.models.map(model => <Row key={model.id} label={model.label}
          onPress={() => onPick({provider: provider.id, model: model.id, effort: 'default', fast: false})}>
          <View style={styles.face}><Avatar provider={provider.id} size={30} /></View>
          <Text numberOfLines={1} style={[styles.name, styles.grow]}>{model.label}</Text>
        </Row>)}
      </View>)}
    </ScrollView>
  </View>;
});

/** The computer, how the phone reaches it, and Unpair. */
export function PhoneSettings({computer, state, onUnpair}: {computer: string; state: RemoteState; onUnpair: () => void}) {
  const styles = useStyles();
  const rows: [string, string][] = [
    ['Computer', computer],
    ['Connection', stateWords(state, computer) ?? 'Connected'],
  ];
  if (state.computer?.version) rows.push(['Version', state.computer.version]);
  return <View style={styles.screen}>
    <Bar back title="Settings" />
    <ScrollView contentContainerStyle={styles.list}>
      <View style={styles.group}>
        {rows.map(([label, value], index) => <View key={label} style={[styles.setting, index > 0 && styles.rule]}>
          <Text style={[styles.name, styles.grow]}>{label}</Text>
          <Text numberOfLines={1} style={styles.value}>{value}</Text>
        </View>)}
      </View>
      <View style={styles.unpair}>
        <WideButton plain danger label="Unpair" onPress={() => Alert.alert(`Unpair from ${computer}?`, undefined, [
          {text: 'Cancel', style: 'cancel'},
          {text: 'Unpair', style: 'destructive', onPress: onUnpair},
        ])} />
      </View>
    </ScrollView>
  </View>;
}

/** What the link's state says on screen, or null while it is up. */
export function stateWords(state: RemoteState, computer: string): string | null {
  switch (state.kind) {
    case 'ready': return null;
    case 'connecting': return state.unreachable ? `Can't reach ${computer}` : 'Connecting…';
    case 'offline': return `${computer} is offline`;
    case 'paused': return 'Paused · Touch to go on';
    case 'replaced': return 'Opened elsewhere · Touch to go on';
    case 'limited': return state.until ? `The relay's daily limit is reached · Until ${clockTime(state.until)}` : "The relay's daily limit is reached";
    case 'unpaired': return 'No longer paired';
    case 'failed': return state.message || 'Could not pair';
  }
}

const useStyles = themed(colors => StyleSheet.create({
  screen: {flex: 1, backgroundColor: colors.bg},
  list: {paddingBottom: 32},
  badge: {position: 'absolute', top: 9, right: 9},
  face: {width: 30, alignItems: 'center'},
  lines: {flex: 1, minWidth: 0, gap: 2},
  name: {fontSize: 17, color: colors.text},
  grow: {flex: 1},
  strong: {fontWeight: '600'},
  meta: {fontSize: 13, color: colors.muted},
  fold: {minHeight: 44, marginTop: 12},
  group: {marginTop: 24, marginHorizontal: 16, borderRadius: 12, backgroundColor: colors.panel, overflow: 'hidden'},
  setting: {minHeight: 48, flexDirection: 'row', alignItems: 'center', gap: 12, paddingHorizontal: 16, paddingVertical: 10},
  rule: {borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: colors.hairline},
  value: {flexShrink: 1, fontSize: 17, color: colors.muted, textAlign: 'right'},
  unpair: {marginTop: 32, marginHorizontal: 16},
}));
