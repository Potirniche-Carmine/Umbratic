import React, {memo, useEffect, useMemo, useState} from 'react';
import {ScrollView, StyleSheet, Text, View, type LayoutChangeEvent} from 'react-native';
import {Avatar, CircleDot} from './Avatar';
import {since} from './attention';
import {boardColumns, cardChanges, cardTitle, columnHeader, type BoardCard} from './boardColumns';
import {TaskStatusMark} from './Chat';
import {Logo} from './Connect';
import {Button, Hoverable} from './controls';
import {noFocusRing} from './host';
import type {Agent, Channel, Provider, Task} from './protocol';
import {agentModelName, authorModelName, roleLabel} from './team';
import {themed, useTheme} from './theme';

/** Below this width the columns stack, one under the other. */
const STACK_BELOW = 720;

/** Now, to the half minute: the times on the cards. */
function useNow(): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const tick = setInterval(() => setNow(Date.now()), 30000);
    return () => clearInterval(tick);
  }, []);
  return now;
}

const Card = memo(function Card({card, channel, agents, providers, now, paused, onOpen, onOpenTask}: {
  card: BoardCard; channel: Channel; agents: Agent[]; providers: Provider[]; now: number; paused?: boolean;
  onOpen: (channelId: string) => void; onOpenTask: (channelId: string, taskId: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const title = cardTitle(card);
  const lead = agents.find(agent => agent.role === 'lead');
  const face = card.kind === 'task' ? card.task.author.provider : lead?.provider ?? null;
  const who = card.kind === 'task'
    ? `${roleLabel(card.task.handle)} · ${authorModelName(card.task.author, card.task.handle, agents, providers)}`
    : lead ? `Lead · ${agentModelName(lead, providers)}` : 'Lead';
  const changes = card.kind === 'task' ? cardChanges(card.task.landing) : null;
  const open = () => (card.kind === 'task' ? onOpenTask(card.task.channelId, card.task.id) : onOpen(card.channel.id));
  return <Hoverable accessibilityRole="button" accessibilityLabel={`${title}, #${channel.name}`} onPress={open}
    style={({hovered, pressed}) => [styles.card, hovered && {borderColor: colors.inputBorder}, pressed && {opacity: 0.8}]}>
    <Text selectable={false} numberOfLines={2} style={styles.title}>{title}</Text>
    <View style={styles.line}>
      <Avatar provider={face} size={16} />
      <Text selectable={false} numberOfLines={1} style={styles.who}>{who}</Text>
    </View>
    <View style={styles.line}>
      <Text selectable={false} numberOfLines={1} style={styles.where}>
        #{channel.name}{changes ? <Text style={styles.changes}>{` · ${changes}`}</Text> : null}
      </Text>
      {card.kind === 'task' ? <TaskStatusMark task={card.task} paused={paused} />
        : <View style={styles.asked}><CircleDot size={7} color={colors.waiting} /><Text selectable={false} style={styles.askedText}>Question</Text></View>}
      <Text selectable={false} style={styles.time}>{since(card.at, now)}</Text>
    </View>
  </Hoverable>;
});

/**
 * The Board, at the top of the sidebar: every channel's tasks in columns, what needs the person, what is at work and
 * what is done this week. A card opens its channel, and a task's thread beside it.
 */
export const Board = memo(function Board({channels, tasksById, agents, providers, paused, onOpen, onOpenTask, onNewChannel}: {
  channels: Channel[]; tasksById: Record<string, Task[]>; agents: Agent[]; providers: Provider[]; paused?: boolean;
  onOpen: (channelId: string) => void; onOpenTask: (channelId: string, taskId: string) => void; onNewChannel: () => void;
}) {
  const styles = useStyles();
  const now = useNow();
  const [width, setWidth] = useState(0);
  const columns = useMemo(() => boardColumns(tasksById, channels, now), [tasksById, channels, now]);
  const byId = useMemo(() => new Map(channels.map(channel => [channel.id, channel])), [channels]);
  const stacked = width > 0 && width < STACK_BELOW;

  if (!channels.some(channel => channel.kind === 'channel')) {
    return <View style={[styles.page, styles.empty]}>
      <Logo style={styles.logo} />
      <Button label="New channel" primary onPress={onNewChannel} style={styles.button} />
    </View>;
  }
  return <ScrollView {...noFocusRing} style={styles.page} contentContainerStyle={styles.content}
    onLayout={(event: LayoutChangeEvent) => setWidth(event.nativeEvent.layout.width)}>
    <View style={[styles.columns, stacked && styles.stacked]}>
      {columns.map(column => <View key={column.id} style={[styles.column, stacked && styles.columnStacked]}>
        <Text selectable={false} accessibilityRole="header" style={styles.header}>{columnHeader(column)}</Text>
        {column.cards.length ? column.cards.map(card => {
          const channel = byId.get(card.kind === 'task' ? card.task.channelId : card.channel.id);
          return channel ? <Card key={card.key} card={card} channel={channel} agents={agents} providers={providers} now={now} paused={paused}
            onOpen={onOpen} onOpenTask={onOpenTask} /> : null;
        }) : <Text selectable={false} style={styles.nothing}>Nothing here</Text>}
      </View>)}
    </View>
  </ScrollView>;
});

const useStyles = themed(colors => StyleSheet.create({
  page: {flex: 1, backgroundColor: colors.panel},
  content: {width: '100%', maxWidth: 1180, alignSelf: 'center', paddingTop: 28, paddingHorizontal: 24, paddingBottom: 64},
  empty: {alignItems: 'center', justifyContent: 'center', gap: 16, paddingBottom: 40},
  logo: {width: 26, height: 32, opacity: 0.22},
  button: {height: 32, paddingHorizontal: 14},
  columns: {flexDirection: 'row', alignItems: 'flex-start', gap: 16},
  stacked: {flexDirection: 'column', alignItems: 'stretch', gap: 26},
  column: {flex: 1, minWidth: 0, gap: 8},
  columnStacked: {flex: 0},
  header: {height: 22, paddingLeft: 4, fontSize: 12.5, fontWeight: '600', letterSpacing: 0.3, color: colors.secondary},
  nothing: {paddingLeft: 4, paddingTop: 2, fontSize: 13, color: colors.faint},
  card: {backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, borderRadius: 12,
    paddingHorizontal: 14, paddingTop: 11, paddingBottom: 10, gap: 7,
    shadowColor: colors.shadow, shadowOpacity: 0.04, shadowRadius: 2, shadowOffset: {width: 0, height: 1}},
  title: {fontSize: 14, lineHeight: 19, fontWeight: '500', color: colors.text},
  line: {flexDirection: 'row', alignItems: 'center', gap: 7, minHeight: 18},
  who: {flex: 1, minWidth: 0, fontSize: 12.5, color: colors.secondary},
  where: {flex: 1, minWidth: 0, fontSize: 12.5, color: colors.muted},
  changes: {fontVariant: ['tabular-nums']},
  asked: {flexDirection: 'row', alignItems: 'center', gap: 6},
  askedText: {fontSize: 12.5, color: colors.text},
  time: {fontSize: 12, color: colors.muted, fontVariant: ['tabular-nums']},
}));
