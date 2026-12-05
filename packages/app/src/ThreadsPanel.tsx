import React, {useEffect, useMemo, useRef, useState} from 'react';
import {Animated, Pressable, StyleSheet, Text, View, useWindowDimensions} from 'react-native';
import {Avatar} from './Avatar';
import {NameLine, Pulse} from './Chat';
import {mono, type Colors} from './colors';
import {themed, useTheme} from './theme';
import {Hoverable, IconButton} from './controls';
import {useEscape} from './escape';
import {FadingScroll} from './FadingScroll';
import {Icon} from './Icon';
import {Markdown} from './Markdown';
import type {Activity, Agent, Message, Step} from './protocol';
import {agentLog, caption, outputEnd, reviewBody, subAgents, thread, type Run} from './runs';
import {roleLabel} from './team';

const WIDTH = 420;
/** How far the panel floats from the window's edges. */
const INSET = 10;
const RADIUS = 16;
/** Settles without overshoot, and turns around from wherever it is when asked to. */
const SPRING = {stiffness: 320, damping: 36, mass: 1, useNativeDriver: false};
/** The lines of a command, and of what it printed, that show before the rest is asked for. */
const GIVEN_LINES = 4;
const OUTPUT_LINES = 8;

/** The least width the chat keeps beside the card. In a narrower window the card lies over the chat instead. */
const CHAT_LEAST = 420;

/** How much of the window's width the chat gives to the card while it is open. */
export function threadsRoom(windowWidth: number): number {
  const room = WIDTH + INSET;
  return windowWidth - room >= CHAT_LEAST ? room : 0;
}

/** Where an agent's steps come from: those kept so far, and each one as it happens. */
export type StepsSource = {load: (runId: string, handle: string) => Promise<Step[]>; listen: (heard: (step: Step) => void) => () => void};

const tones = (colors: Colors) => ({plain: colors.muted, pass: colors.pass, fail: colors.fail, error: colors.danger});

/**
 * The delegation behind one answer, on a card that floats at the right of the window: a section per sub-agent with
 * everything it was handed, said and told, in order. A sub-agent's name opens its whole log: the same thread with
 * every tool it used and what its commands printed. Escape goes back, then puts the card away, the way it came.
 * `shown` goes from 0 to 1 as the card comes in; the window moves the chat aside by it.
 */
export function ThreadsPanel({run, agents, activity, live, steps, shown, onClose}: {
  run: Run | null; agents: Agent[]; activity: Record<string, Activity>;
  /** The run is the one the team is working on now. */
  live: boolean; steps: StepsSource; shown: Animated.Value; onClose: () => void;
}) {
  const {colors, dark} = useTheme(); const styles = useStyles();
  const screen = useWindowDimensions();
  // The run last shown stays drawn while the card slides away.
  const last = useRef<Run | null>(null);
  if (run) last.current = run;
  const [drawn, setDrawn] = useState(!!run);
  if (run && !drawn) setDrawn(true);
  const open = !!run;
  // Each time the card comes in it starts at the threads, also when it had not finished going away.
  const opens = useRef({count: 0, open: false});
  if (open && !opens.current.open) opens.current.count++;
  opens.current.open = open;
  useEffect(() => {
    Animated.spring(shown, {toValue: open ? 1 : 0, ...SPRING}).start(({finished}) => { if (finished && !open) setDrawn(false); });
  }, [shown, open]);
  // Taken off the window with another screen: the chat gets its width back.
  useEffect(() => () => shown.setValue(0), [shown]);
  useEscape(onClose, open);
  const current = run ?? last.current;
  if (!drawn || !current) return null;
  return <Animated.View accessibilityLabel="Sub-agent threads" pointerEvents={open ? 'auto' : 'none'}
    style={[styles.panel, {width: Math.min(WIDTH, screen.width - 2 * INSET), shadowOpacity: dark ? 0.5 : 0.16, opacity: shown,
      transform: [{translateX: shown.interpolate({inputRange: [0, 1], outputRange: [36, 0]})}]}]}>
    <View style={[styles.card, {borderColor: colors.inputBorder}]}>
      <Threads key={`${current.id} ${opens.current.count}`} run={current} agents={agents} activity={live ? activity : NOBODY} steps={steps}
        open={open} onClose={onClose} />
    </View>
  </Animated.View>;
}

const NOBODY: Record<string, Activity> = {};

/** The card's two faces: the threads of every sub-agent, and under a name the log of one. */
function Threads({run, agents, activity, steps, open: shown, onClose}: {
  run: Run; agents: Agent[]; activity: Record<string, Activity>; steps: StepsSource;
  /** The card is in the window, not on its way out of it. */
  open: boolean; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  /** Whose log is open, and whose is drawn: the one last open stays while it slides away. */
  const [open, setOpen] = useState<string | null>(null);
  const [drawn, setDrawn] = useState<string | null>(null);
  const depth = useRef(new Animated.Value(0)).current;
  useEffect(() => {
    Animated.spring(depth, {toValue: open ? 1 : 0, ...SPRING}).start(({finished}) => { if (finished && !open) setDrawn(null); });
  }, [depth, open]);
  useEscape(() => setOpen(null), !!open && shown);
  const list = depth.interpolate({inputRange: [0, 1], outputRange: [1, 0]});
  const who = (handle: string) => {
    const written = run.messages.find(message => message.from === handle)?.author;
    const agent = agents.find(item => item.handle === handle);
    return {provider: written?.provider ?? agent?.provider ?? null, name: written?.name ?? agent?.name ?? roleLabel(handle)};
  };
  const logged = drawn ? who(drawn) : null;
  return <>
    <View style={styles.top}>
      <Animated.View pointerEvents={open ? 'none' : 'auto'} style={[styles.heading, {opacity: list}]}>
        <Text selectable={false} style={styles.title}>Sub-agent threads</Text>
      </Animated.View>
      {drawn && logged && <Animated.View pointerEvents={open ? 'auto' : 'none'}
        style={[styles.heading, styles.headingLog, {opacity: depth, transform: [{translateX: depth.interpolate({inputRange: [0, 1], outputRange: [12, 0]})}]}]}>
        <IconButton icon="chevronLeft" label="Back to the threads" size={18} onPress={() => setOpen(null)} />
        <Avatar provider={logged.provider} size={22} />
        <NameLine name={logged.name} tag={roleLabel(drawn)} />
      </Animated.View>}
      <IconButton icon="close" label="Close sub-agent threads" onPress={onClose} />
    </View>
    <View style={styles.faces}>
      <Animated.View aria-hidden={!!open} pointerEvents={open ? 'none' : 'auto'}
        style={[StyleSheet.absoluteFill, {opacity: list, transform: [{translateX: depth.interpolate({inputRange: [0, 1], outputRange: [0, -24]})}]}]}>
        <FadingScroll surface={colors.raised} onward="page" label="Scroll down" contentContainerStyle={styles.content}>
          {subAgents(run).map(handle => {
            const {provider, name} = who(handle);
            return <View key={handle}>
              <Hoverable accessibilityRole="button" accessibilityLabel={`Everything ${roleLabel(handle)} did`}
                onPress={() => { setDrawn(handle); setOpen(handle); }}
                style={({hovered, pressed}) => [styles.who, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
                <Avatar provider={provider} size={26} />
                <NameLine name={name} tag={roleLabel(handle)} />
                <View style={styles.space} />
                {activity[handle]?.working ? <Pulse /> : null}
                <Icon name="chevronRight" color={colors.muted} size={15} />
              </Hoverable>
              <View style={styles.thread}>
                {thread(run, handle).map(message => <Entry key={message.id} message={message} reader={handle} />)}
              </View>
            </View>;
          })}
        </FadingScroll>
      </Animated.View>
      {drawn && <Animated.View pointerEvents={open ? 'auto' : 'none'}
        style={[StyleSheet.absoluteFill, {opacity: depth, transform: [{translateX: depth.interpolate({inputRange: [0, 1], outputRange: [24, 0]})}]}]}>
        <AgentLog key={drawn} run={run} handle={drawn} doing={activity[drawn]} steps={steps} />
      </Animated.View>}
    </View>
  </>;
}

/** One message of a thread under the gray line that says what it is, for the agent whose thread it is. */
function Entry({message, reader}: {message: Message; reader: string}) {
  const {colors} = useTheme(); const styles = useStyles();
  const label = caption(message, reader);
  const body = message.kind === 'review' ? reviewBody(message.body) : message.body;
  return <View style={styles.entry}>
    <Text selectable={false} style={[styles.caption, {color: tones(colors)[label.tone]}]}>{label.text}</Text>
    {body ? <Markdown body={body} style={[styles.body, message.kind === 'error' && {color: colors.danger}]} /> : null}
  </View>;
}

/** What one agent did in a run: asked for, then added to as the agent works, and asked for again when `source`
 * changes, which it does when the window may have missed some. */
function useSteps(source: StepsSource, runId: string, handle: string): Step[] {
  const [steps, setSteps] = useState<Step[]>([]);
  useEffect(() => {
    let wanted = true;
    const add = (more: Step[]) => setSteps(have => {
      const fresh = more.filter(step => !have.some(kept => kept.id === step.id));
      return fresh.length ? [...have, ...fresh] : have;
    });
    const off = source.listen(step => { if (step.runId === runId && step.handle === handle) add([step]); });
    source.load(runId, handle).then(kept => { if (wanted) add(kept); }, () => undefined);
    return () => { wanted = false; off(); };
  }, [source, runId, handle]);
  return steps;
}

/** One sub-agent's whole log: its thread, and between the messages every tool it used and what its commands printed.
 * It follows the agent while it works, as long as the person stays at the end. */
function AgentLog({run, handle, doing, steps: source}: {run: Run; handle: string; doing?: Activity; steps: StepsSource}) {
  const {colors} = useTheme(); const styles = useStyles();
  const steps = useSteps(source, run.id, handle);
  const items = useMemo(() => agentLog(run, handle, steps), [run, handle, steps]);
  return <FadingScroll surface={colors.raised} onward="end" label="Scroll to the end" follow={!!doing?.working} contentContainerStyle={[styles.content, styles.log]}>
    {items.map(item => (item.type === 'message'
      ? <Entry key={item.message.id} message={item.message} reader={handle} />
      : <View key={item.key} style={styles.work}>
        {item.steps.map(step => <Did key={step.id} step={step} />)}
      </View>))}
    {doing?.working ? <View style={styles.now}>
      <Pulse />
      <Text selectable={false} numberOfLines={1} style={styles.nowText}>{doing.note || 'Working'}</Text>
    </View> : null}
  </FadingScroll>;
}

/** One step of a turn: a tool with what it was given, what a command printed, or something the agent wrote. */
function Did({step}: {step: Step}) {
  const styles = useStyles();
  if (step.kind === 'text') return <Markdown body={step.body} style={styles.said} />;
  if (step.kind === 'output') return <Mono text={step.body} most={OUTPUT_LINES} end boxed />;
  return <View style={styles.tool}>
    <View style={styles.node} />
    <Text selectable style={styles.toolText}>{step.body}</Text>
    {step.detail ? <Mono text={step.detail} most={GIVEN_LINES} /> : null}
  </View>;
}

/** A command, or what one printed. A long one shows `most` lines, its last with `end`, and a line that opens the rest. */
function Mono({text, most, end, boxed}: {text: string; most: number; end?: boolean; boxed?: boolean}) {
  const styles = useStyles();
  const [whole, setWhole] = useState(false);
  const lines = text.split('\n');
  const long = lines.length > most;
  const shown = whole || !long ? text : end ? outputEnd(text, most).text : lines.slice(0, most).join('\n');
  const more = long ? <Pressable accessibilityRole="button" onPress={() => setWhole(now => !now)} style={styles.more}>
    <Text selectable={false} style={styles.moreText}>{whole ? 'Show less' : `Show all ${lines.length} lines`}</Text>
  </Pressable> : null;
  return <View style={boxed ? styles.box : undefined}>
    {end ? more : null}
    <Text selectable style={[styles.mono, boxed && styles.printed]}>{shown}</Text>
    {end ? null : more}
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  panel: {position: 'absolute', top: 6, right: INSET, bottom: INSET, borderRadius: RADIUS, backgroundColor: colors.raised,
    shadowColor: colors.shadow, shadowRadius: 30, shadowOffset: {width: 0, height: 12}},
  card: {flex: 1, borderRadius: RADIUS, borderWidth: StyleSheet.hairlineWidth, overflow: 'hidden'},
  top: {height: 52, flexDirection: 'row', alignItems: 'center', justifyContent: 'flex-end', paddingRight: 12},
  heading: {position: 'absolute', left: 20, right: 48, top: 0, bottom: 0, flexDirection: 'row', alignItems: 'center'},
  headingLog: {left: 10, gap: 8},
  title: {fontSize: 15, fontWeight: '600', color: colors.text},
  faces: {flex: 1},
  content: {paddingHorizontal: 20, paddingTop: 2, paddingBottom: 30, gap: 18},
  who: {flexDirection: 'row', alignItems: 'center', gap: 9, height: 40, marginHorizontal: -8, paddingHorizontal: 8, borderRadius: 10},
  space: {flex: 1},
  // A line from under the face down the side of what the agent was handed, said and told.
  thread: {marginLeft: 12.5, marginTop: 2, paddingLeft: 21.5, paddingVertical: 3, gap: 13, borderLeftWidth: 1, borderLeftColor: colors.hairline},
  entry: {gap: 2},
  caption: {fontSize: 12, fontWeight: '500'},
  body: {fontSize: 14, lineHeight: 21},
  log: {gap: 16},
  work: {marginLeft: 3, paddingLeft: 16, paddingVertical: 2, gap: 10, borderLeftWidth: 1, borderLeftColor: colors.hairline},
  tool: {gap: 3},
  // On the line, with the card's colour inside it so the line stops at its edge.
  node: {position: 'absolute', left: -20, top: 6.5, width: 7, height: 7, borderRadius: 3.5, backgroundColor: colors.raised, borderWidth: 1.5, borderColor: colors.faint},
  toolText: {fontSize: 13.5, lineHeight: 20, color: colors.secondary},
  said: {fontSize: 13.5, lineHeight: 20, color: colors.secondary},
  mono: {fontFamily: mono, fontSize: 12, lineHeight: 17, color: colors.muted},
  box: {backgroundColor: colors.code, borderRadius: 9, paddingHorizontal: 11, paddingVertical: 8, gap: 4},
  printed: {color: colors.secondary},
  more: {alignSelf: 'flex-start'},
  moreText: {fontSize: 12, lineHeight: 17, color: colors.muted, fontWeight: '500'},
  now: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 20},
  nowText: {fontSize: 13, color: colors.muted, flexShrink: 1},
}));
