import React, {memo, useMemo, useRef, useState} from 'react';
import {ScrollView, StyleSheet, Text, View, type LayoutChangeEvent} from 'react-native';
import {AutomationDialog} from './AutomationDialog';
import {Avatar, CircleDot} from './Avatar';
import {since} from './attention';
import {boardColumns, cardChanges, cardStatus, cardTitle, columnHeader, DONE_HOURS, type BoardCard, type BoardColumn, type BoardColumnId} from './boardColumns';
import {Pulse, TaskStatusMark, useNow} from './Chat';
import {Logo} from './Connect';
import {Button, Checkbox, Hoverable, Segmented} from './controls';
import {ConfirmDialog} from './Dialog';
import {automationTargetChannel, folderName} from './dms';
import {cursorStyle, hoverProps, noFocusRing, secondaryProps} from './host';
import {Icon} from './Icon';
import {measure, MenuRow, MenuRule, pointed, Popover, rowMenu, type Rect} from './Menu';
import {ProviderMark} from './ProviderMark';
import type {Agent, Automation, Channel, Provider, Schedule, Seat, Task, UmbraticSkill} from './protocol';
import {deletingWords, scheduleWords} from './schedules';
import {automationRunnerLabel} from './team';
import {agentModelName, authorModelName, roleLabel} from './team';
import {themed, useTheme} from './theme';

/** Below this width the columns stack, one under the other. */
const STACK_BELOW = 720;
/** The widest a lane grows on a wide window, and the room between lanes. */
const LANE_MOST = 380;
const LANE_GAP = 16;

const Card = memo(function Card({card, channel, lead, agents, providers, now, paused, onOpen, onOpenTask}: {
  card: Extract<BoardCard, {kind: 'task' | 'question'}>; channel: Channel; lead?: Agent; agents: Agent[]; providers: Provider[]; now: number; paused?: boolean;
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
    style={({hovered, pressed}) => [styles.card, hovered && styles.cardHovered, pressed && {opacity: 0.8}]}>
    <Text selectable={false} numberOfLines={2} style={styles.title}>{title}</Text>
    <View style={styles.line}>
      <Avatar provider={face} size={18} />
      <Text selectable={false} numberOfLines={1} style={styles.who}>{who}</Text>
    </View>
    <View style={[styles.line, styles.foot]}>
      <Text selectable={false} numberOfLines={1} style={styles.where}>
        #{channel.name}{changes ? <Text style={styles.changes}>{` · ${changes}`}</Text> : null}
      </Text>
      {card.kind === 'task' ? <TaskStatusMark task={card.task} paused={paused} />
        : <View style={styles.asked}><CircleDot size={7} color={colors.waiting} /><Text selectable={false} style={styles.askedText}>Question</Text></View>}
      <Text selectable={false} style={styles.time}>{since(card.at, now)}</Text>
    </View>
  </Hoverable>;
});

/** A direct message chat's card: its name, or the line its model asks, over the model and where it works, with whether
 * it waits on the person or works. A click opens the chat. */
const ChatCard = memo(function ChatCard({card, providers, now, paused, onOpen}: {
  card: Extract<BoardCard, {kind: 'chat'}>; providers: Provider[]; now: number; paused?: boolean; onOpen: (channelId: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const {channel} = card;
  const seat = channel.model;
  const title = cardTitle(card);
  const who = seat ? agentModelName({...seat, name: providers.find(item => item.id === seat.provider)?.agent ?? seat.provider}, providers) : 'Direct message';
  const status = cardStatus(card, now);
  return <Hoverable accessibilityRole="button" accessibilityLabel={`${title}, ${who}${status ? `, ${status}` : ''}`} onPress={() => onOpen(channel.id)}
    style={({hovered, pressed}) => [styles.card, hovered && styles.cardHovered, pressed && {opacity: 0.8}]}>
    <Text selectable={false} numberOfLines={2} style={styles.title}>{title}</Text>
    <View style={styles.line}>
      <Avatar provider={seat?.provider ?? null} size={18} />
      <Text selectable={false} numberOfLines={1} style={styles.who}>{who}</Text>
    </View>
    <View style={[styles.line, styles.foot]}>
      {channel.folder ? <View style={styles.lineIcon}><Icon name="folder" color={colors.muted} size={14} stroke={1.8} /></View> : null}
      <Text selectable={false} numberOfLines={1} style={styles.where}>{channel.folder ? folderName(channel.folder) : 'Direct message'}</Text>
      {channel.waiting ? <View style={styles.asked}><CircleDot size={7} color={colors.waiting} /><Text selectable={false} style={styles.askedText}>{status}</Text></View>
        : channel.working ? <View style={styles.asked}><Pulse size={6} paused={paused} /><Text selectable={false} style={styles.stateText}>{status}</Text></View>
        : status ? <Text selectable={false} numberOfLines={1} style={styles.stateText}>{status}</Text> : null}
      <Text selectable={false} style={styles.time}>{since(card.at, now)}</Text>
    </View>
  </Hoverable>;
});

/** What the person does with an automation from its card. */
export type AutomationActions = {
  run: (id: string) => void;
  set: (id: string, change: {paused?: boolean; schedule?: Schedule; prompt?: string; title?: string; model?: Seat | null}) => Promise<unknown>;
  remove: (id: string) => void;
};

/** An automation's card: its title, when it runs in words, who runs it with its mark, its channel and its next run. Its ⋯ or a right-click opens
 * what can be done with it; a click opens its DM (when it runs with one model and that DM exists) or its channel. */
const AutomationCard = memo(function AutomationCard({automation, channel, targetId, providers, now, onOpen, onOpenSkill, onMenu}: {
  automation: Automation; channel: Channel; targetId: string; providers: Provider[]; now: number; onOpen: (channelId: string) => void;
  onOpenSkill?: (name: string) => void; onMenu?: (automation: Automation, anchor: Rect) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const ref = useRef<View>(null);
  const [hovered, setHovered] = useState(false);
  const hover = useMemo(() => hoverProps(setHovered), []);
  const menu = () => { if (onMenu) measure(ref).then(anchor => onMenu(automation, anchor)); };
  // A secondary click opens the menu where the pointer is; ⋯ opens it under the card's right end.
  const menuAt = onMenu ? (at: {x: number; y: number} | null) => { (at ? pointed(at) : measure(ref)).then(anchor => onMenu(automation, anchor)); } : undefined;
  return <View ref={ref} collapsable={false} {...hover}>
    <Hoverable accessibilityRole="button" accessibilityLabel={`${automation.title}, #${channel.name}`} onPress={() => onOpen(targetId)} {...secondaryProps(menuAt)}
      style={({pressed}) => [styles.card, hovered && styles.cardHovered, pressed && {opacity: 0.8}]}>
      <Text selectable={false} numberOfLines={2} style={[styles.title, styles.automationTitle]}>{automation.title}</Text>
      <View style={styles.line}>
        <View style={styles.lineIcon}><Icon name="clock" color={colors.secondary} size={15} /></View>
        <Text selectable={false} numberOfLines={1} style={styles.who}>{scheduleWords(automation.schedule)}</Text>
      </View>
      <View style={styles.line}>
        <View style={styles.lineIcon}>{automation.model ? <ProviderMark provider={automation.model.provider} size={15} />
          : <Icon name="users" color={colors.secondary} size={15} />}</View>
        <Text selectable={false} numberOfLines={1} style={styles.who}>{automationRunnerLabel(automation.model, providers)}</Text>
      </View>
      {automation.skills.length > 0 ? (onOpenSkill
        ? <Hoverable accessibilityRole="button" accessibilityLabel={`Open skill ${automation.skills[0]}`}
          onPress={event => { event?.stopPropagation?.(); onOpenSkill(automation.skills[0]); }}
          style={({hovered: over}) => [styles.line, over && {opacity: 0.72}]}>
          <View style={styles.lineIcon}><Icon name="bookOpen" color={colors.muted} size={13} /></View>
          <Text selectable={false} numberOfLines={1} style={styles.skillLine}>{automation.skills.join(' · ')}</Text>
        </Hoverable>
        : <View style={styles.line}>
          <View style={styles.lineIcon}><Icon name="bookOpen" color={colors.muted} size={13} /></View>
          <Text selectable={false} numberOfLines={1} style={styles.skillLine}>{automation.skills.join(' · ')}</Text>
        </View>) : null}
      <View style={[styles.line, styles.foot]}>
        <Text selectable={false} numberOfLines={1} style={styles.where}>#{channel.name}</Text>
        <Text selectable={false} style={styles.time}>{cardStatus({kind: 'automation', key: '', automation, at: automation.nextRun}, now)}</Text>
      </View>
    </Hoverable>
    {onMenu ? <View style={[styles.more, !hovered && styles.hidden]} pointerEvents={hovered ? 'auto' : 'none'}>
      <Hoverable {...noFocusRing} accessibilityRole="button" accessibilityLabel={`Options for ${automation.title}`} onPress={menu}
        style={({hovered: over}) => [styles.moreButton, cursorStyle('pointer'), over && {backgroundColor: colors.fill}]}>
        <Icon name="more" color={colors.secondary} size={15} />
      </Hoverable>
    </View> : null}
  </View>;
});

/** The dot beside a column's title, in what the column means: yellow for Needs you, the breathing grey of work, an
 * open ring for what is scheduled, green for Done. */
function LaneDot({id, busy, paused}: {id: BoardColumnId; busy: boolean; paused?: boolean}) {
  const {colors} = useTheme();
  if (id === 'working') return busy ? <Pulse size={8} paused={paused} /> : <CircleDot size={8} color={colors.working} />;
  if (id === 'scheduled') return <CircleDot size={8} color="transparent" stroke={colors.secondary} strokeWidth={1.5} />;
  return <CircleDot size={8} color={id === 'needs' ? colors.waiting : colors.pass} />;
}

/** One column of the Board: a lane with its dot, title and count over its cards, or an empty slot. */
const Lane = memo(function Lane({column, channels, byId, lead, agents, providers, now, paused, stacked, onOpen, onOpenTask, onOpenSkill, onMenu}: {
  column: BoardColumn; channels: Channel[]; byId: Map<string, Channel>; lead?: Agent; agents: Agent[]; providers: Provider[]; now: number; paused?: boolean;
  stacked: boolean; onOpen: (channelId: string) => void; onOpenTask: (channelId: string, taskId: string) => void;
  onOpenSkill?: (name: string) => void;
  onMenu?: (automation: Automation, anchor: Rect) => void;
}) {
  const styles = useStyles();
  const count = column.cards.length;
  return <View style={[styles.lane, stacked && styles.laneStacked]}>
    <View accessible accessibilityRole="header" accessibilityLabel={columnHeader(column)} style={styles.laneHead}>
      <LaneDot id={column.id} busy={count > 0} paused={paused} />
      <Text selectable={false} numberOfLines={1} style={styles.laneTitle}>{column.title}</Text>
      <View style={styles.count}><Text selectable={false} style={styles.countText}>{count}</Text></View>
    </View>
    <View style={styles.laneBody}>
      {count ? column.cards.map(card => {
        const channel = byId.get(card.kind === 'task' ? card.task.channelId : card.kind === 'automation' ? card.automation.channelId : card.channel.id);
        if (!channel) return null;
        if (card.kind === 'chat') return <ChatCard key={card.key} card={card} providers={providers} now={now} paused={paused} onOpen={onOpen} />;
        return card.kind === 'automation'
          ? <AutomationCard key={card.key} automation={card.automation} channel={channel} targetId={automationTargetChannel(card.automation, channels)} providers={providers} now={now} onOpen={onOpen} onOpenSkill={onOpenSkill} onMenu={onMenu} />
          : <Card key={card.key} card={card} channel={channel} lead={lead} agents={agents} providers={providers} now={now} paused={paused}
            onOpen={onOpen} onOpenTask={onOpenTask} />;
      }) : <View style={styles.nothing}><Text selectable={false} style={styles.nothingText}>Nothing here</Text></View>}
    </View>
  </View>;
});

/**
 * The Board, at the top of the sidebar: every channel's tasks and every direct message chat in columns, what needs the
 * person, what is at work, what is scheduled and what is done in the hours chosen. A card opens its channel or chat, and a task's
 * thread beside it. Each lane is as tall as its cards. Over the lanes, Workers takes the workers' tasks off it, but for
 * those that need the person, and the hours say how far back Done goes.
 */
export const Board = memo(function Board({channels, tasksById, automations, skills, agents, providers, paused, workers, onWorkers, hours, onHours, onOpen, onOpenTask, onOpenSkill, onNewChannel, automationActions}: {
  channels: Channel[]; tasksById: Record<string, Task[]>; automations: Automation[]; skills?: UmbraticSkill[]; agents: Agent[]; providers: Provider[]; paused?: boolean;
  workers: boolean; onWorkers: (shown: boolean) => void; hours: number; onHours: (hours: number) => void;
  onOpen: (channelId: string) => void; onOpenTask: (channelId: string, taskId: string) => void; onOpenSkill?: (name: string) => void;
  /** Both absent for another computer's Board: its channels and automations are made and changed there. */
  onNewChannel?: () => void; automationActions?: AutomationActions;
}) {
  const styles = useStyles();
  const now = useNow(!paused);
  const [stacked, setStacked] = useState(false);
  const [menu, setMenu] = useState<{automation: Automation; anchor: Rect} | null>(null);
  const [editing, setEditing] = useState<Automation | null>(null);
  const [removing, setRemoving] = useState<Automation | null>(null);
  // Bucket the "Done" cutoff to 10-minute intervals so the 30s relative clock never rebuilds all columns.
  const cutoffBucket = Math.floor(now / 600_000) * 600_000;
  const columns = useMemo(() => boardColumns(tasksById, channels, cutoffBucket, automations, workers, hours), [tasksById, channels, cutoffBucket, automations, workers, hours]);
  const lead = useMemo(() => agents.find(agent => agent.role === 'lead'), [agents]);
  const onMenu = useMemo(() => (automation: Automation, anchor: Rect) => setMenu({automation, anchor}), []);
  const run = (act: (automation: Automation) => void) => () => { const shown = menu?.automation; setMenu(null); if (shown) act(shown); };
  const byId = useMemo(() => new Map(channels.map(channel => [channel.id, channel])), [channels]);
  const onPageLayout = useMemo(() => (event: LayoutChangeEvent) => {
    const w = event.nativeEvent.layout.width;
    const next = w > 0 && w < STACK_BELOW;
    setStacked(prev => (prev === next ? prev : next));
  }, []);

  // With no channel yet and nothing on a card, the way to make the first channel. Chats alone still get their lanes.
  if (!channels.some(channel => channel.kind === 'channel') && !columns.some(column => column.cards.length)) {
    return <View style={[styles.page, styles.empty]}>
      <View style={styles.welcome}>
        <Logo style={styles.logo} />
        {onNewChannel ? <Button label="New channel" icon="plus" primary onPress={onNewChannel} style={styles.button} /> : null}
      </View>
    </View>;
  }
  // The lanes share the page up to a comfortable width each, and the group sits in the middle. A plain View centres
  // it: a ScrollView's content container is placed by the host, which ignores `alignSelf` on macOS.
  const most = stacked ? undefined : columns.length * LANE_MOST + (columns.length - 1) * LANE_GAP;
  return <ScrollView {...noFocusRing} style={styles.page} contentContainerStyle={styles.content}
    onLayout={onPageLayout}>
    <View style={styles.center}>
      <View style={[styles.tools, most ? {maxWidth: most} : null]}>
        <Checkbox label="Workers" accessibilityLabel="Show workers" value={workers} onChange={onWorkers} />
        <Segmented label="Show done from the last" value={hours} options={DONE_HOURS} onChange={onHours} style={styles.hours} />
      </View>
      <View style={[styles.columns, stacked && styles.stacked, most ? {maxWidth: most} : null]}>
        {columns.map(column => <Lane key={column.id} column={column} channels={channels} byId={byId} lead={lead} agents={agents} providers={providers} now={now}
          paused={paused} stacked={stacked} onOpen={onOpen} onOpenTask={onOpenTask} onOpenSkill={onOpenSkill} onMenu={automationActions ? onMenu : undefined} />)}
      </View>
    </View>
    {menu && automationActions ? <Popover anchor={rowMenu(menu.anchor, 190, 30)} width={190} offset={4}
      label={`Options for ${menu.automation.title}`} onClose={() => setMenu(null)}>
      <MenuRow label="Run now" icon="play" onPress={run(automation => automationActions.run(automation.id))} />
      {menu.automation.paused
        ? <MenuRow label="Resume" icon="play" onPress={run(automation => { automationActions.set(automation.id, {paused: false}).catch(() => undefined); })} />
        : <MenuRow label="Pause" icon="pause" onPress={run(automation => { automationActions.set(automation.id, {paused: true}).catch(() => undefined); })} />}
      <MenuRow label="Edit…" icon="pencil" onPress={run(setEditing)} />
      <MenuRule />
      <MenuRow label="Delete…" icon="trash" danger onPress={run(setRemoving)} />
    </Popover> : null}
    {editing && automationActions ? <AutomationDialog automation={editing} providers={providers} skills={skills} onOpenSkill={onOpenSkill} onClose={() => setEditing(null)}
      onSave={change => automationActions.set(editing.id, change)} /> : null}
    {removing && automationActions ? <ConfirmDialog title={`Delete ${removing.title}?`} body={deletingWords(removing, automations, skills)} confirm="Delete" onClose={() => setRemoving(null)}
      onConfirm={() => automationActions.remove(removing.id)} /> : null}
  </ScrollView>;
});

const useStyles = themed(colors => StyleSheet.create({
  page: {flex: 1, backgroundColor: colors.bg},
  content: {flexGrow: 1, paddingTop: 12, paddingHorizontal: 24, paddingBottom: 40},
  center: {flexGrow: 1, alignSelf: 'stretch', alignItems: 'center'},
  empty: {alignItems: 'center', justifyContent: 'center', padding: 24, paddingBottom: 64},
  welcome: {width: 260, alignItems: 'center', gap: 22, paddingTop: 36, paddingBottom: 30, borderRadius: 14, borderWidth: 1,
    borderColor: colors.hairline, backgroundColor: colors.panel},
  logo: {width: 34, height: 43, opacity: 0.85},
  button: {height: 34, paddingHorizontal: 16},
  tools: {width: '100%', flexDirection: 'row', justifyContent: 'flex-end', alignItems: 'center', gap: 12, marginBottom: 10},
  hours: {width: 252},
  columns: {width: '100%', flexDirection: 'row', alignItems: 'flex-start', gap: LANE_GAP},
  stacked: {flexDirection: 'column', alignItems: 'stretch', gap: 14},
  lane: {flex: 1, minWidth: 0, backgroundColor: colors.panel, borderWidth: 1, borderColor: colors.hairline, borderRadius: 14},
  laneStacked: {flex: 0},
  laneHead: {height: 44, flexDirection: 'row', alignItems: 'center', gap: 9, paddingLeft: 16, paddingRight: 12,
    borderBottomWidth: 1, borderColor: colors.hairline},
  laneTitle: {flexShrink: 1, fontSize: 13.5, fontWeight: '600', color: colors.text},
  count: {minWidth: 22, height: 20, paddingHorizontal: 6, borderRadius: 10, alignItems: 'center', justifyContent: 'center',
    backgroundColor: colors.tag},
  countText: {fontSize: 11.5, lineHeight: 14, fontWeight: '600', color: colors.tagText, fontVariant: ['tabular-nums']},
  laneBody: {padding: 10, gap: 8},
  nothing: {height: 64, alignItems: 'center', justifyContent: 'center', borderRadius: 10, borderWidth: 1, borderColor: colors.hairline},
  nothingText: {fontSize: 12.5, color: colors.muted},
  card: {backgroundColor: colors.raised, borderWidth: 1, borderColor: colors.hairline, borderRadius: 10,
    paddingHorizontal: 13, paddingTop: 11, paddingBottom: 10, gap: 8,
    shadowColor: colors.shadow, shadowOpacity: 0.05, shadowRadius: 2, shadowOffset: {width: 0, height: 1}},
  cardHovered: {borderColor: colors.faceBorder, shadowOpacity: 0.12, shadowRadius: 8, shadowOffset: {width: 0, height: 3}},
  title: {fontSize: 14, lineHeight: 19, fontWeight: '500', color: colors.text},
  line: {flexDirection: 'row', alignItems: 'center', gap: 7, minHeight: 20},
  lineIcon: {width: 18, height: 18, alignItems: 'center', justifyContent: 'center'},
  foot: {paddingTop: 8, borderTopWidth: 1, borderColor: colors.hairline},
  who: {flex: 1, minWidth: 0, fontSize: 12.5, color: colors.secondary},
  skillLine: {flex: 1, minWidth: 0, fontSize: 12.5, color: colors.muted},
  // The foot's words share one size so they stand centered with each other and with TaskStatusMark.
  where: {flex: 1, minWidth: 0, fontSize: 12.5, color: colors.muted},
  changes: {fontVariant: ['tabular-nums']},
  asked: {flexDirection: 'row', alignItems: 'center', gap: 6},
  askedText: {fontSize: 12.5, color: colors.text},
  stateText: {fontSize: 12.5, color: colors.muted},
  time: {fontSize: 12.5, color: colors.muted, fontVariant: ['tabular-nums']},
  automationTitle: {paddingRight: 22},
  more: {position: 'absolute', top: 7, right: 8},
  moreButton: {width: 24, height: 24, borderRadius: 6, alignItems: 'center', justifyContent: 'center'},
  hidden: {opacity: 0},
}));
