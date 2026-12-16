import React, {memo, useCallback, useEffect, useMemo, useState} from 'react';
import {StyleSheet, Text, View, type LayoutChangeEvent} from 'react-native';
import {since} from './attention';
import {Pulse, useNow} from './Chat';
import {Hoverable, Tip} from './controls';
import {Icon} from './Icon';
import type {Activity, Agent, Provider, Step, Task} from './protocol';
import {MOST_RUNNING, noteSeen, running, shownRunning, type Running} from './running';
import {taskRun} from './tasks';
import {themed, useTheme} from './theme';
import type {StepsSource} from './Work';

const CARD_WIDTH = 184;
/** Narrower than this, the chat has no room for the card beside readable text, and it is not shown. */
const ROOM = 780;
const ROW_HEIGHT = 32;
/** The line over the rows that says what the card is. */
const HEAD_HEIGHT = 26;
/** Around the rows: the card's padding, its heading, and the room kept above and below it in the chat. */
const AROUND = 2 * 5 + HEAD_HEIGHT + 2 * 10;
/** Steps read of each turn under way when the card opens on it: enough to find a to-do started long before. */
const LOG_PAGE = 500;
const NO_LOGS: Step[][] = [];

/** When each agent was first seen at work, by chat: kept while the person looks at another chat. */
const seenByChat = new Map<string, Map<string, number>>();

type Target = {runId: string; handle: string};

/** The steps of the turns under way, read when they open and live while they go on. */
function useLogs(source: StepsSource, channelId: string, targets: Target[]): Step[][] {
  const wanted = JSON.stringify(targets);
  const [logs, setLogs] = useState<Record<string, Step[]>>({});
  useEffect(() => {
    const list = JSON.parse(wanted) as Target[];
    setLogs({});
    if (!list.length) return;
    let live = true;
    const kept: Record<string, Map<number, Step>> = {};
    const keyOf = (target: Target) => `${target.runId}\n${target.handle}`;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const flush = () => {
      timer = null;
      if (!live) return;
      const next: Record<string, Step[]> = {};
      for (const [key, steps] of Object.entries(kept)) next[key] = [...steps.values()].sort((a, b) => a.id - b.id);
      setLogs(next);
    };
    const add = (key: string, steps: Step[]) => {
      const into = kept[key] ??= new Map();
      for (const step of steps) into.set(step.id, step);
      if (timer === null) timer = setTimeout(flush, 150);
    };
    const keys = new Set(list.map(keyOf));
    const off = source.listen(step => {
      const key = keyOf(step);
      if (step.channelId === channelId && keys.has(key)) add(key, [step]);
    });
    const unwatch = list.map(target => source.watch?.(target));
    for (const target of list) source.load(target.runId, target.handle, {limit: LOG_PAGE}).then(steps => add(keyOf(target), steps), () => undefined);
    return () => {
      live = false;
      off();
      for (const stop of unwatch) stop?.();
      if (timer !== null) clearTimeout(timer);
    };
  }, [source, channelId, wanted]);
  return useMemo(() => {
    const list = JSON.parse(wanted) as Target[];
    return list.length ? list.map(target => logs[`${target.runId}\n${target.handle}`] ?? []) : NO_LOGS;
  }, [logs, wanted]);
}

/**
 * A card at the middle of the chat's right edge with what is running in it now, under a breathing dot and the word
 * Running with how many: the subagents at work, the commands left running in the background and the tasks being
 * worked on, one row each with its kind's icon on a tile, its name and how long it has been going. It is not there while nothing runs. Its
 * wrapper fills the chat, above the message box, and lets everything outside the card through to the messages; the
 * card stays inside it, as a view outside its parent gets no hover or click on the Mac.
 */
export const RunningCard = memo(function RunningCard({channelId, direct, working, runId, activity, tasks, agents, providers, steps, onOpenAgent, onOpenTask}: {
  channelId: string; direct: boolean; working: boolean;
  /** The chat's newest run: the one under way while it works. */
  runId: string | null;
  activity: Record<string, Activity>; tasks: Task[]; agents: Agent[]; providers: Provider[]; steps: StepsSource;
  onOpenAgent: (handle: string, runId?: string, call?: string) => void; onOpenTask: (taskId: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const now = useNow();
  const [size, setSize] = useState({width: 0, height: 0});
  const onLayout = useCallback((event: LayoutChangeEvent) => {
    const {width, height} = event.nativeEvent.layout;
    setSize(was => (was.width === width && was.height === height ? was : {width, height}));
  }, []);
  const seen = useMemo(() => {
    let map = seenByChat.get(channelId);
    if (!map) seenByChat.set(channelId, map = new Map());
    return noteSeen(map, activity, Date.now());
  }, [channelId, activity]);
  // The lead's turn under way, and each worker's on a task being worked on: where the CLIs' own sub-agents and to-dos are.
  const targets = useMemo(() => {
    const out: Target[] = [];
    if (!working) return out;
    if (runId && (direct || activity.lead?.working)) out.push({runId, handle: 'lead'});
    for (const task of tasks) {
      if (task.status === 'working' && activity[task.handle]?.working) out.push({runId: taskRun(task.id), handle: task.handle});
    }
    return out;
  }, [working, runId, direct, activity, tasks]);
  const logs = useLogs(steps, channelId, targets);
  const items = useMemo(() => (working ? running({activity, tasks, logs, seen, agents, providers, now: Date.now()}) : []),
    [working, activity, tasks, logs, seen, agents, providers]);
  // As many rows as the chat has room for, five at most, so the card never runs past the chat's top or foot.
  const {rows, more} = shownRunning(items, Math.min(MOST_RUNNING, Math.floor((size.height - AROUND) / ROW_HEIGHT)));
  const open = useCallback((item: Running) => {
    if (!item.open) return;
    if ('task' in item.open) onOpenTask(item.open.task);
    else onOpenAgent(item.open.handle, item.open.runId ?? runId ?? undefined, item.open.call);
  }, [onOpenAgent, onOpenTask, runId]);
  return <View pointerEvents="box-none" style={styles.place} onLayout={onLayout}>
    {(rows.length || more) && size.width >= ROOM ? <View style={styles.card}>
      <View style={styles.head}>
        <Pulse size={7} color={colors.pass} />
        <Text selectable={false} numberOfLines={1} style={styles.heading}>Running</Text>
        <Text selectable={false} style={styles.count}>{items.length}</Text>
      </View>
      {rows.map(item => <RunningRow key={item.key} item={item} now={now} onOpen={item.open ? open : undefined} />)}
      {more ? <Text selectable={false} style={styles.more}>{`+${more} more`}</Text> : null}
    </View> : null}
  </View>;
});

/** Each kind of thing running: its icon, and the word that says what it is. */
const KINDS = {subagent: ['bot', 'subagent'], command: ['terminal', 'command'], task: ['listTodo', 'task']} as const;

/** One thing running: its kind's icon, its name, cut short, and how long it has been going, with the whole of its name
 * and model in its tip. It opens its log or thread, if it has one. */
const RunningRow = memo(function RunningRow({item, now, onOpen}: {item: Running; now: number; onOpen?: (item: Running) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const time = since(item.at, now);
  const named = `${item.name}${item.model ? `, ${item.model}` : ''}`;
  const [icon, kind] = KINDS[item.kind];
  const label = `${named}, ${kind}, ${time}`;
  const row = (hovered: boolean) => <>
    <View style={[styles.tile, hovered && {backgroundColor: colors.menuSelected}]}><Icon name={icon} color={hovered ? colors.text : colors.secondary} size={14} /></View>
    <Text selectable={false} numberOfLines={1} style={styles.name}>{item.name}</Text>
    <Text selectable={false} numberOfLines={1} style={styles.time}>{time}</Text>
  </>;
  return <Tip text={named}>
    {onOpen
      ? <Hoverable accessibilityRole="button" accessibilityLabel={label} onPress={() => onOpen(item)}
        style={({hovered, pressed}) => [styles.row, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
        {({hovered}) => row(hovered)}
      </Hoverable>
      : <View accessibilityRole="text" accessibilityLabel={label} style={styles.row}>{row(false)}</View>}
  </Tip>;
});

const useStyles = themed(colors => StyleSheet.create({
  // Over the whole chat, the card at the middle of its right edge.
  place: {...StyleSheet.absoluteFillObject, justifyContent: 'center', alignItems: 'flex-end', paddingVertical: 10, paddingRight: 12},
  card: {width: CARD_WIDTH, padding: 5, borderRadius: 12, backgroundColor: colors.raised,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.menuBorder,
    shadowColor: colors.shadow, shadowOpacity: 0.14, shadowRadius: 16, shadowOffset: {width: 0, height: 5}},
  head: {flexDirection: 'row', alignItems: 'center', gap: 7, height: HEAD_HEIGHT, paddingHorizontal: 8},
  heading: {flex: 1, minWidth: 0, fontSize: 12, lineHeight: 16, fontWeight: '600', color: colors.secondary},
  count: {fontSize: 12, lineHeight: 16, color: colors.muted, fontVariant: ['tabular-nums']},
  row: {flexDirection: 'row', alignItems: 'center', gap: 8, height: ROW_HEIGHT, paddingHorizontal: 5, borderRadius: 8},
  tile: {width: 22, height: 22, borderRadius: 6, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.fill},
  name: {flex: 1, minWidth: 0, fontSize: 13, lineHeight: 18, fontWeight: '500', color: colors.text},
  // As the task rows' times: room for the widest of now, 59m, 23h, so a row's words keep their place.
  time: {fontSize: 12, lineHeight: 17, color: colors.muted, fontVariant: ['tabular-nums'], flexShrink: 0, minWidth: 26, textAlign: 'right'},
  more: {fontSize: 12, lineHeight: 17, color: colors.muted, paddingHorizontal: 8, paddingTop: 3, paddingBottom: 4},
}));
