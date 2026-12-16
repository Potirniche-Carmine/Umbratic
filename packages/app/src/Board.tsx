import React, {memo, useEffect, useMemo, useRef, useState} from 'react';
import {ScrollView, StyleSheet, Text, View, type LayoutChangeEvent} from 'react-native';
import {AutomationDialog} from './AutomationDialog';
import {Avatar, CircleDot} from './Avatar';
import {since} from './attention';
import {boardColumns, cardChanges, cardStatus, cardTitle, columnHeader, type BoardCard} from './boardColumns';
import {TaskStatusMark} from './Chat';
import {Logo} from './Connect';
import {Button, Hoverable} from './controls';
import {ConfirmDialog} from './Dialog';
import {cursorStyle, hoverProps, noFocusRing, secondaryProps} from './host';
import {Icon} from './Icon';
import {measure, MenuRow, MenuRule, Popover, type Rect} from './Menu';
import type {Agent, Automation, Channel, Provider, Schedule, Task} from './protocol';
import {scheduleWords} from './schedules';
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

const Card = memo(function Card({card, channel, lead, agents, providers, now, paused, onOpen, onOpenTask}: {
  card: Exclude<BoardCard, {kind: 'automation'}>; channel: Channel; lead?: Agent; agents: Agent[]; providers: Provider[]; now: number; paused?: boolean;
  onOpen: (channelId: string) => void; onOpenTask: (channelId: string, taskId: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const title = cardTitle(card);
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

/** What the person does with an automation from its card. */
export type AutomationActions = {
  run: (id: string) => void;
  set: (id: string, change: {paused?: boolean; schedule?: Schedule; prompt?: string; title?: string}) => Promise<unknown>;
  remove: (id: string) => void;
};

/** An automation's card: its title, when it runs in words, its channel and its next run. Its ⋯ or a right-click opens
 * what can be done with it; a click opens its channel. */
const AutomationCard = memo(function AutomationCard({automation, channel, now, onOpen, onMenu}: {
  automation: Automation; channel: Channel; now: number; onOpen: (channelId: string) => void; onMenu: (automation: Automation, anchor: Rect) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const ref = useRef<View>(null);
  const [hovered, setHovered] = useState(false);
  const hover = useMemo(() => hoverProps(setHovered), []);
  const menu = () => { measure(ref).then(anchor => onMenu(automation, anchor)); };
  return <View ref={ref} collapsable={false} {...hover}>
    <Hoverable accessibilityRole="button" accessibilityLabel={`${automation.title}, #${channel.name}`} onPress={() => onOpen(channel.id)} {...secondaryProps(menu)}
      style={({pressed}) => [styles.card, hovered && {borderColor: colors.inputBorder}, pressed && {opacity: 0.8}]}>
      <Text selectable={false} numberOfLines={2} style={[styles.title, styles.automationTitle]}>{automation.title}</Text>
      <View style={styles.line}>
        <Icon name="clock" color={colors.muted} size={14} />
        <Text selectable={false} numberOfLines={1} style={styles.who}>{scheduleWords(automation.schedule)}</Text>
      </View>
      <View style={styles.line}>
        <Text selectable={false} numberOfLines={1} style={styles.where}>#{channel.name}</Text>
        <Text selectable={false} style={styles.time}>{cardStatus({kind: 'automation', key: '', automation, at: automation.nextRun}, now)}</Text>
      </View>
    </Hoverable>
    <View style={[styles.more, !hovered && styles.hidden]} pointerEvents={hovered ? 'auto' : 'none'}>
      <Hoverable {...noFocusRing} accessibilityRole="button" accessibilityLabel={`Options for ${automation.title}`} onPress={menu}
        style={({hovered: over}) => [styles.moreButton, cursorStyle('pointer'), over && {backgroundColor: colors.fill}]}>
        <Icon name="more" color={colors.secondary} size={15} />
      </Hoverable>
    </View>
  </View>;
});

/**
 * The Board, at the top of the sidebar: every channel's tasks in columns, what needs the person, what is at work and
 * what is done this week. A card opens its channel, and a task's thread beside it.
 */
export const Board = memo(function Board({channels, tasksById, automations, agents, providers, paused, onOpen, onOpenTask, onNewChannel, automationActions}: {
  channels: Channel[]; tasksById: Record<string, Task[]>; automations: Automation[]; agents: Agent[]; providers: Provider[]; paused?: boolean;
  onOpen: (channelId: string) => void; onOpenTask: (channelId: string, taskId: string) => void; onNewChannel: () => void;
  automationActions: AutomationActions;
}) {
  const styles = useStyles();
  const now = useNow();
  const [stacked, setStacked] = useState(false);
  const [menu, setMenu] = useState<{automation: Automation; anchor: Rect} | null>(null);
  const [editing, setEditing] = useState<Automation | null>(null);
  const [removing, setRemoving] = useState<Automation | null>(null);
  // Bucket the 7-day "Done" cutoff to 10-minute intervals so the 30s relative clock never rebuilds all columns.
  const cutoffBucket = Math.floor(now / 600_000) * 600_000;
  const columns = useMemo(() => boardColumns(tasksById, channels, cutoffBucket, automations), [tasksById, channels, cutoffBucket, automations]);
  const lead = useMemo(() => agents.find(agent => agent.role === 'lead'), [agents]);
  const onMenu = useMemo(() => (automation: Automation, anchor: Rect) => setMenu({automation, anchor}), []);
  const run = (act: (automation: Automation) => void) => () => { const shown = menu?.automation; setMenu(null); if (shown) act(shown); };
  const byId = useMemo(() => new Map(channels.map(channel => [channel.id, channel])), [channels]);
  const onPageLayout = useMemo(() => (event: LayoutChangeEvent) => {
    const w = event.nativeEvent.layout.width;
    const next = w > 0 && w < STACK_BELOW;
    setStacked(prev => (prev === next ? prev : next));
  }, []);

  if (!channels.some(channel => channel.kind === 'channel')) {
    return <View style={[styles.page, styles.empty]}>
      <Logo style={styles.logo} />
      <Button label="New channel" primary onPress={onNewChannel} style={styles.button} />
    </View>;
  }
  return <ScrollView {...noFocusRing} style={styles.page} contentContainerStyle={styles.content}
    onLayout={onPageLayout}>
    <View style={[styles.columns, stacked && styles.stacked]}>
      {columns.map(column => <View key={column.id} style={[styles.column, stacked && styles.columnStacked]}>
        <Text selectable={false} accessibilityRole="header" style={styles.header}>{columnHeader(column)}</Text>
        {column.cards.length ? column.cards.map(card => {
          const channel = byId.get(card.kind === 'task' ? card.task.channelId : card.kind === 'automation' ? card.automation.channelId : card.channel.id);
          if (!channel) return null;
          return card.kind === 'automation'
            ? <AutomationCard key={card.key} automation={card.automation} channel={channel} now={now} onOpen={onOpen} onMenu={onMenu} />
            : <Card key={card.key} card={card} channel={channel} lead={lead} agents={agents} providers={providers} now={now} paused={paused}
              onOpen={onOpen} onOpenTask={onOpenTask} />;
        }) : <Text selectable={false} style={styles.nothing}>Nothing here</Text>}
      </View>)}
    </View>
    {menu ? <Popover anchor={{x: menu.anchor.x + menu.anchor.width - 190, y: menu.anchor.y, width: 190, height: 30}} width={190} offset={4}
      label={`Options for ${menu.automation.title}`} onClose={() => setMenu(null)}>
      <MenuRow label="Run now" icon="play" onPress={run(automation => automationActions.run(automation.id))} />
      {menu.automation.paused
        ? <MenuRow label="Resume" icon="play" onPress={run(automation => { automationActions.set(automation.id, {paused: false}).catch(() => undefined); })} />
        : <MenuRow label="Pause" icon="pause" onPress={run(automation => { automationActions.set(automation.id, {paused: true}).catch(() => undefined); })} />}
      <MenuRow label="Edit…" icon="pencil" onPress={run(setEditing)} />
      <MenuRule />
      <MenuRow label="Delete…" icon="trash" danger onPress={run(setRemoving)} />
    </Popover> : null}
    {editing ? <AutomationDialog automation={editing} onClose={() => setEditing(null)}
      onSave={change => automationActions.set(editing.id, change)} /> : null}
    {removing ? <ConfirmDialog title={`Delete ${removing.title}?`} body="It will no longer run." confirm="Delete" onClose={() => setRemoving(null)}
      onConfirm={() => automationActions.remove(removing.id)} /> : null}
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
  automationTitle: {paddingRight: 22},
  more: {position: 'absolute', top: 7, right: 8},
  moreButton: {width: 24, height: 24, borderRadius: 6, alignItems: 'center', justifyContent: 'center'},
  hidden: {opacity: 0},
}));
