import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {StyleSheet, Text, View, type LayoutChangeEvent} from 'react-native';
import {since} from './attention';
import {Pulse, useNow} from './Chat';
import {Hoverable, Tip} from './controls';
import {hoverProps} from './host';
import {Icon} from './Icon';
import type {Activity, Agent, BrowserSession, ComputerSession, Provider, Step, Task} from './protocol';
import {MOST_RUNNING, noteSeen, running, shownRunning, type Running} from './running';
import {taskRun} from './tasks';
import {themed, useTheme} from './theme';
import type {StepsSource} from './Work';

const CARD_WIDTH = 184;
/** Narrower than this, the chat has no room for the card's rows beside readable text: the card folds to its heading,
 * and opens over the chat while it is pointed at. */
const ROOM = 780;
const ROW_HEIGHT = 32;
/** The line over the rows that says what the card is. */
const HEAD_HEIGHT = 26;
/** Around the rows: the card's padding, its heading, and the room kept above and below it in the chat. */
const AROUND = 2 * 5 + HEAD_HEIGHT + 2 * 10;
/** Steps read of each turn under way when the card opens on it: enough to find a to-do started long before. */
const LOG_PAGE = 500;
const NO_LOGS: Step[][] = [];
const EMPTY_LOGS: Record<string, Step[]> = {};
const EMPTY_STEP_LIST: Step[] = [];
const MAX_SEEN_CHATS = 64;

/** When each agent was first seen at work, by chat: kept while the person looks at another chat. */
const seenByChat = new Map<string, Map<string, number>>();

type Target = {runId: string; handle: string};

function keyOfTarget(target: {runId: string; handle: string}): string {
  return `${target.runId}\n${target.handle}`;
}

function mergeSortedSteps(existing: Step[], ids: Set<number>, incoming: Step[]): Step[] {
  if (!incoming.length) return existing;
  let appended = 0;
  let needSort = false;
  let lastId = existing.length ? existing[existing.length - 1].id : -Infinity;
  const toAdd: Step[] = [];
  for (let i = 0; i < incoming.length; i++) {
    const step = incoming[i];
    if (ids.has(step.id)) continue;
    ids.add(step.id);
    if (step.id < lastId) needSort = true;
    else lastId = step.id;
    toAdd.push(step);
    appended++;
  }
  if (!appended) return existing;
  const next = existing.length ? existing.concat(toAdd) : toAdd;
  if (needSort) next.sort((a, b) => a.id - b.id);
  return next;
}

/** The steps of the turns under way, incrementally diffing active targets so adding one worker never refetches others. */
function useLogs(source: StepsSource, channelId: string, targets: Target[]): Step[][] {
  const wanted = useMemo(() => targets.map(keyOfTarget).join('\0'), [targets]);
  const targetsRef = useRef(targets);
  targetsRef.current = targets;
  const [logs, setLogs] = useState<Record<string, Step[]>>(EMPTY_LOGS);

  type Entry = {steps: Step[]; ids: Set<number>; pending: Step[]; unwatch?: () => void; alive: boolean};
  const entriesRef = useRef<Map<string, Entry>>(new Map());
  const dirtyRef = useRef(false);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const scheduleFlush = useCallback(() => {
    dirtyRef.current = true;
    if (timerRef.current !== null) return;
    timerRef.current = setTimeout(() => {
      timerRef.current = null;
      if (!dirtyRef.current) return;
      dirtyRef.current = false;
      const next: Record<string, Step[]> = {};
      for (const [key, entry] of entriesRef.current) {
        if (entry.pending.length) {
          entry.steps = mergeSortedSteps(entry.steps, entry.ids, entry.pending.splice(0, entry.pending.length));
        }
        next[key] = entry.steps;
      }
      setLogs(next);
    }, 150);
  }, []);

  // Reset all watchers and step buffers when switching channels or reconnecting.
  useEffect(() => {
    const entries = entriesRef.current;
    const off = source.listen(step => {
      if (step.channelId !== channelId) return;
      const entry = entries.get(keyOfTarget(step));
      if (!entry || entry.ids.has(step.id)) return;
      entry.pending.push(step);
      scheduleFlush();
    });
    return () => {
      off();
      if (timerRef.current !== null) {
        clearTimeout(timerRef.current);
        timerRef.current = null;
      }
      dirtyRef.current = false;
      for (const entry of entries.values()) {
        entry.alive = false;
        entry.pending.length = 0;
        entry.unwatch?.();
      }
      entries.clear();
      setLogs(prev => (prev === EMPTY_LOGS ? prev : EMPTY_LOGS));
    };
  }, [source, channelId, scheduleFlush]);

  // Incrementally add/remove target subscriptions when active workers change.
  useEffect(() => {
    const entries = entriesRef.current;
    const list = targetsRef.current;
    const nextKeys = new Set<string>(list.map(keyOfTarget));
    let changed = false;
    for (const [key, entry] of Array.from(entries.entries())) {
      if (!nextKeys.has(key)) {
        entry.alive = false;
        entry.unwatch?.();
        entries.delete(key);
        changed = true;
      }
    }
    for (let i = 0; i < list.length; i++) {
      const target = list[i];
      const key = keyOfTarget(target);
      if (entries.has(key)) continue;
      const cached = source.cached?.(target.runId, target.handle);
      const initialSteps = cached ? cached.steps : EMPTY_STEP_LIST;
      const ids = new Set<number>();
      for (let j = 0; j < initialSteps.length; j++) ids.add(initialSteps[j].id);
      const entry: Entry = {steps: initialSteps, ids, pending: [], unwatch: source.watch?.(target), alive: true};
      entries.set(key, entry);
      changed = true;
      source.load(target.runId, target.handle, {limit: LOG_PAGE}).then(steps => {
        if (!entry.alive) return;
        const merged = mergeSortedSteps(entry.steps, entry.ids, steps);
        if (merged !== entry.steps) {
          entry.steps = merged;
          scheduleFlush();
        }
      }, () => undefined);
    }
    if (changed) {
      if (!entries.size) setLogs(prev => (prev === EMPTY_LOGS ? prev : EMPTY_LOGS));
      else scheduleFlush();
    }
  }, [source, channelId, wanted, scheduleFlush]);

  return useMemo(() => {
    const list = targetsRef.current;
    return list.length ? list.map(target => logs[keyOfTarget(target)] ?? EMPTY_STEP_LIST) : NO_LOGS;
  }, [logs, wanted]);
}

/**
 * A card at the middle of the chat's right edge with what is running in it now, under a breathing dot and the word
 * Running: the subagents at work, the commands left running in the background and the tasks being
 * worked on, one row each with its kind's icon on a tile, its name and how long it has been going. It is not there while nothing runs. In
 * a chat too narrow for its rows it is its heading alone, which says that something runs, and opens while pointed
 * at. Its wrapper fills the chat, above the message box, and lets everything outside the card through
 * to the messages; the card stays inside it, as a view outside its parent gets no hover or click on the Mac.
 */
export const RunningCard = memo(function RunningCard({channelId, direct, working, paused, runId, activity, tasks, agents, providers, steps, browsers, computers, onOpenBrowser, onOpenComputer, onOpenAgent, onOpenTask}: {
  channelId: string; direct: boolean; working: boolean; paused?: boolean;
  /** The chat's newest run: the one under way while it works. */
  runId: string | null;
  activity: Record<string, Activity>; tasks: Task[]; agents: Agent[]; providers: Provider[]; steps: StepsSource;
  browsers?: BrowserSession[];
  computers?: ComputerSession[];
  onOpenBrowser?: (id: string) => void;
  onOpenComputer?: (id: string) => void;
  onOpenAgent: (handle: string, runId?: string, call?: string) => void; onOpenTask: (taskId: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const hasLive = !!browsers?.length || !!computers?.length;
  const now = useNow(working || hasLive);
  const [size, setSize] = useState({width: 0, height: 0});
  const [expanded, setExpanded] = useState(false);
  useEffect(() => { setExpanded(false); }, [channelId]);
  const onLayout = useCallback((event: LayoutChangeEvent) => {
    const {width, height} = event.nativeEvent.layout;
    setSize(was => (was.width === width && was.height === height ? was : {width, height}));
  }, []);
  const seen = useMemo(() => {
    let map = seenByChat.get(channelId);
    if (!map) {
      if (seenByChat.size >= MAX_SEEN_CHATS) {
        const oldest = seenByChat.keys().next().value;
        if (oldest !== undefined) seenByChat.delete(oldest);
      }
      seenByChat.set(channelId, map = new Map());
    }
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
  const items = useMemo(() => (working || hasLive ? running({activity, tasks, logs, seen, agents, providers, browsers, computers, now: Date.now()}) : []),
    [working, hasLive, activity, tasks, logs, seen, agents, providers, browsers, computers]);
  const fit = Math.floor((size.height - AROUND) / ROW_HEIGHT);
  const collapsedLimit = Math.min(MOST_RUNNING, fit);
  const canExpand = items.length > collapsedLimit && fit > collapsedLimit;
  const shownExpanded = expanded && canExpand;
  useEffect(() => { if (!canExpand && expanded) setExpanded(false); }, [canExpand, expanded]);
  // Collapsed: up to 4 rows (or fewer if the chat is short), with a clickable "+N more" row to expand the rest.
  const {rows, more} = shownExpanded
    ? shownRunning(items, Math.max(collapsedLimit, fit - 1))
    : shownRunning(items, collapsedLimit);
  const open = useCallback((item: Running) => {
    if (!item.open) return;
    if ('browser' in item.open) onOpenBrowser?.(item.open.browser);
    else if ('computer' in item.open) onOpenComputer?.(item.open.computer);
    else if ('task' in item.open) onOpenTask(item.open.task);
    else onOpenAgent(item.open.handle, item.open.runId ?? runId ?? undefined, item.open.call);
  }, [onOpenBrowser, onOpenComputer, onOpenAgent, onOpenTask, runId]);
  return <View pointerEvents="box-none" style={styles.place} onLayout={onLayout}>
    {rows.length || more ? <Card folds={size.width < ROOM} paused={paused}>
      {rows.map(item => <RunningRow key={item.key} item={item} now={now} onOpen={item.open ? open : undefined} />)}
      {shownExpanded
        ? <Hoverable accessibilityRole="button" accessibilityLabel="Show fewer running items" onPress={() => setExpanded(false)}
          style={({hovered, pressed}) => [styles.moreBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
          <Text selectable={false} style={styles.moreText}>{more ? `+${more} more · Show less` : 'Show less'}</Text>
        </Hoverable>
        : more
          ? (canExpand
            ? <Hoverable accessibilityRole="button" accessibilityLabel={`Show ${more} more running items`} onPress={() => setExpanded(true)}
              style={({hovered, pressed}) => [styles.moreBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
              <Text selectable={false} style={styles.moreText}>{`+${more} more`}</Text>
            </Hoverable>
            : <Text selectable={false} style={styles.more}>{`+${more} more`}</Text>)
          : null}
    </Card> : null}
  </View>;
});

/** The card itself: its heading over its rows. One that folds shows its rows only while the pointer is over it. */
function Card({folds, paused, children}: {folds: boolean; paused?: boolean; children: React.ReactNode}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [pointed, setPointed] = useState(false);
  const hover = useMemo(() => hoverProps(setPointed), []);
  const folded = folds && !pointed;
  return <View {...hover} style={[styles.card, !folded && styles.open]}>
    <View style={styles.head}>
      <Pulse size={7} color={colors.pass} paused={paused} />
      <Text selectable={false} numberOfLines={1} style={styles.heading}>Running</Text>
    </View>
    {folded ? null : children}
  </View>;
}

/** Each kind of thing running: its icon, and the word that says what it is. */
const KINDS = {browser: ['globe', 'browser'], computer: ['monitor', 'app'], subagent: ['bot', 'subagent'], command: ['terminal', 'command'], task: ['listTodo', 'task']} as const;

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
  return <Tip text={item.tip ?? named}>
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
  place: {...StyleSheet.absoluteFillObject, justifyContent: 'center', alignItems: 'flex-end', paddingVertical: 10, paddingRight: 24},
  // Folded, it is as wide as its heading; open, as wide as its rows need.
  card: {padding: 5, borderRadius: 12, backgroundColor: colors.raised,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.menuBorder,
    shadowColor: colors.shadow, shadowOpacity: 0.14, shadowRadius: 16, shadowOffset: {width: 0, height: 5}},
  open: {width: CARD_WIDTH},
  head: {flexDirection: 'row', alignItems: 'center', gap: 7, height: HEAD_HEIGHT, paddingHorizontal: 8},
  heading: {fontSize: 12, lineHeight: 16, fontWeight: '600', color: colors.secondary},
  row: {flexDirection: 'row', alignItems: 'center', gap: 8, height: ROW_HEIGHT, paddingHorizontal: 5, borderRadius: 8},
  tile: {width: 22, height: 22, borderRadius: 6, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.fill},
  name: {flex: 1, minWidth: 0, fontSize: 13, lineHeight: 18, fontWeight: '500', color: colors.text},
  // As the task rows' times: room for the widest of now, 59m, 23h, so a row's words keep their place.
  time: {fontSize: 12, lineHeight: 17, color: colors.muted, fontVariant: ['tabular-nums'], flexShrink: 0, minWidth: 26, textAlign: 'right'},
  more: {fontSize: 12, lineHeight: 17, color: colors.muted, paddingHorizontal: 8, paddingTop: 3, paddingBottom: 4},
  moreBtn: {borderRadius: 6, paddingHorizontal: 8, paddingVertical: 4, marginTop: 1},
  moreText: {fontSize: 12, lineHeight: 17, fontWeight: '500', color: colors.muted},
}));
