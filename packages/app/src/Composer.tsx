import React, {forwardRef, useEffect, useImperativeHandle, useMemo, useRef, useState} from 'react';
import {PanResponder, Pressable, StyleSheet, Text, TextInput, View, useWindowDimensions, type NativeSyntheticEvent, type TextInputKeyPressEventData} from 'react-native';
import {Avatar, AvatarStack} from './Avatar';
import {themed, useTheme} from './theme';
import {pressEscape, useEscape} from './escape';
import {desktop, hoverProps, keyProps, macos, noFocusRing, pressedKey, type KeyInfo, type WantedKey} from './host';
import {Hoverable, Tip} from './controls';
import {Icon} from './Icon';
import {LimitRings, ringMetrics} from './LimitRings';
import {measure, Popover, type Rect} from './Menu';
import type {Agent, Provider, ProviderId, TeamChoice, Workstream} from './protocol';
import {roleLabel, teamLabel, teamProviders} from './team';
import {TeamEditor} from './TeamEditor';

export const COMPOSER_WIDTH = 860;
const MIN_COMPOSER_WIDTH = 440;
const MAX_COMPOSER_WIDTH = 1200;
const LINE = 22;
const MIN_HEIGHT = 28;
const MAX_LINES = 8;
const MAX_USER_HEIGHT = 320;

/** The word being typed at the caret, when it starts with @: what the mention list filters on. */
function mentionAt(text: string, caret: number): {start: number; query: string} | null {
  const match = /(^|\s)@([\w-]*)$/.exec(text.slice(0, caret));
  return match ? {start: caret - match[2].length - 1, query: match[2].toLowerCase()} : null;
}

/** The team's agents that a mention being typed can mean. */
function candidates(agents: Agent[], query: string): Agent[] {
  return agents.filter(agent => agent.handle.startsWith(query) || agent.name.toLowerCase().startsWith(query) || roleLabel(agent.handle).toLowerCase().startsWith(query));
}

/** Drafts kept per workstream while the window is open, so switching away does not lose one. The composer is drawn
 * afresh for each workstream (its `key`), and starts from that workstream's draft. */
const drafts = new Map<string, string>();

/** What the shortcuts do to the composer from outside it. */
export type ComposerHandle = {focus: () => void; toggleTeam: () => void; mention: (handle: string) => void};

/**
 * Where the person writes to the team. With Send with Enter on, Enter sends and Shift-Enter starts a new line; off,
 * Enter starts a new line and Mod-Enter sends. @ at the start of a word lists the team's agents; + puts a file's path
 * in; the team pill opens the team editor. While the team works, the send button stops it, and Enter still sends (the
 * message waits for the orchestrator). On macOS the field hands over only the keys it is told of (`keyDownEvents`),
 * with exactly their modifiers, so the others stay the field's own.
 */
export const Composer = forwardRef<ComposerHandle, {
  workstream: Workstream; providers: Provider[]; sendWithEnter: boolean;
  /** How many workers Settings lets a team have. */
  maxWorkers: number;
  /** Focus the message field when this workstream opens. */
  autoFocus?: boolean;
  /** Tooltips, with the shortcuts as they are now. */
  tips: {send: string; stop: string; team: string};
  onSend: (body: string) => void; onStop: () => void; onSetTeam: (team: TeamChoice) => void;
  /** Opens the folder browser on files; `insert` puts the chosen path in the draft. */
  onPickFile: (insert: (relative: string) => void) => void;
  /** Usage-limit rings rendered at the bottom left of the composer tray. */
  onAskLimits?: (id: ProviderId) => void;
  /** The team editor opened or closed: while it is open, shortcuts are held. */
  onTeamEditor?: (open: boolean) => void;
}>(function Composer({workstream, providers, sendWithEnter, maxWorkers, autoFocus, tips, onSend, onStop, onSetTeam, onPickFile, onAskLimits, onTeamEditor}, ref) {
  const {colors} = useTheme(); const styles = useStyles();
  const screen = useWindowDimensions();
  const [trayWidth, setTrayWidth] = useState(0);
  const [draft, setDraft] = useState(() => drafts.get(workstream.id) ?? '');
  const [caret, setCaret] = useState(0);
  const [selection, setSelection] = useState<{start: number; end: number} | undefined>(undefined);
  const [height, setHeight] = useState(MIN_HEIGHT);
  const [userHeight, setUserHeight] = useState<number | null>(null);
  const [userWidth, setUserWidth] = useState<number | null>(null);
  const [resizing, setResizing] = useState(false);
  const [resizingX, setResizingX] = useState<'left' | 'right' | null>(null);
  const [gripHovered, setGripHovered] = useState(false);
  const [sideHovered, setSideHovered] = useState<'left' | 'right' | null>(null);
  const [focused, setFocused] = useState(false);
  const [width, setWidth] = useState(0);
  const [highlight, setHighlight] = useState(0);
  const [dismissed, setDismissed] = useState<number | null>(null);
  const [teamAnchor, setTeamAnchor] = useState<Rect | null>(null);
  const [mentionAnchor, setMentionAnchor] = useState<Rect | null>(null);
  const input = useRef<TextInput>(null);
  const box = useRef<View>(null);
  const pill = useRef<View>(null);
  /** Set when Enter has sent, so the newline a native field may still insert after it is dropped. */
  const sent = useRef(false);
  const maxHeight = Math.max(LINE * MAX_LINES, Math.min(MAX_USER_HEIGHT, Math.round(screen.height * 0.45)));
  const shownHeight = Math.min(maxHeight, Math.max(height, userHeight ?? MIN_HEIGHT));
  const trayAvailable = trayWidth || screen.width;
  const activeCount = teamProviders(workstream.team).filter(id => providers.some(provider => provider.id === id)).length;
  const rawMaxBoxWidth = Math.min(MAX_COMPOSER_WIDTH, Math.max(MIN_COMPOSER_WIDTH, trayAvailable - 36));
  const wantedBoxWidth = Math.min(rawMaxBoxWidth, Math.max(MIN_COMPOSER_WIDTH, userWidth ?? COMPOSER_WIDTH));
  const metrics = onAskLimits ? ringMetrics(trayAvailable, activeCount, wantedBoxWidth) : null;
  const inlineRings = !!metrics && !metrics.floating;
  const maxBoxWidth = inlineRings ? Math.max(MIN_COMPOSER_WIDTH, Math.min(MAX_COMPOSER_WIDTH, trayAvailable - metrics!.total - 52)) : rawMaxBoxWidth;
  const shownWidth = Math.min(maxBoxWidth, Math.max(MIN_COMPOSER_WIDTH, userWidth ?? COMPOSER_WIDTH));

  const dragStart = useRef(MIN_HEIGHT);
  const shownHeightRef = useRef(shownHeight);
  shownHeightRef.current = shownHeight;
  const maxHeightRef = useRef(maxHeight);
  maxHeightRef.current = maxHeight;
  const dragStartWidth = useRef(COMPOSER_WIDTH);
  const shownWidthRef = useRef(shownWidth);
  shownWidthRef.current = shownWidth;
  const maxWidthRef = useRef(maxBoxWidth);
  maxWidthRef.current = maxBoxWidth;
  const inlineRingsRef = useRef(inlineRings);
  inlineRingsRef.current = inlineRings;

  const pan = useMemo(() => PanResponder.create({
    onStartShouldSetPanResponder: () => true,
    onMoveShouldSetPanResponder: (_, g) => Math.abs(g.dy) > 2,
    onPanResponderGrant: () => { dragStart.current = shownHeightRef.current; setResizing(true); },
    onPanResponderMove: (_, g) => {
      const next = Math.round(Math.max(MIN_HEIGHT, Math.min(maxHeightRef.current, dragStart.current - g.dy)));
      setUserHeight(next <= MIN_HEIGHT + 2 ? null : next);
    },
    onPanResponderRelease: () => setResizing(false),
    onPanResponderTerminate: () => setResizing(false),
  }), []);
  const makeSidePan = (side: 'left' | 'right') => PanResponder.create({
    onStartShouldSetPanResponder: () => true,
    onMoveShouldSetPanResponder: (_, g) => Math.abs(g.dx) > 2,
    onPanResponderGrant: () => { dragStartWidth.current = shownWidthRef.current; setResizingX(side); },
    onPanResponderMove: (_, g) => {
      const factor = inlineRingsRef.current ? 1 : 2;
      const delta = side === 'right' ? g.dx * factor : -g.dx * factor;
      const next = Math.round(Math.max(MIN_COMPOSER_WIDTH, Math.min(maxWidthRef.current, dragStartWidth.current + delta)));
      setUserWidth(next);
    },
    onPanResponderRelease: () => setResizingX(null),
    onPanResponderTerminate: () => setResizingX(null),
  });
  const panLeft = useMemo(() => makeSidePan('left'), []);
  const panRight = useMemo(() => makeSidePan('right'), []);

  useEffect(() => { drafts.set(workstream.id, draft); }, [workstream.id, draft]);
  useEffect(() => { onTeamEditor?.(!!teamAnchor); }, [teamAnchor, onTeamEditor]);
  useEffect(() => () => onTeamEditor?.(false), [onTeamEditor]);
  useImperativeHandle(ref, () => ({
    focus: () => input.current?.focus(),
    toggleTeam: () => { if (teamAnchor) setTeamAnchor(null); else measure(pill).then(setTeamAnchor); },
    mention: (handle: string) => {
      setDraft(text => `${text}${text && !/\s$/.test(text) ? ' ' : ''}@${handle} `);
      input.current?.focus();
    },
  }), [teamAnchor]);

  const agents = workstream.team.agents;
  const mention = mentionAt(draft, caret);
  const options = mention && dismissed !== mention.start ? candidates(agents, mention.query) : [];
  const listing = options.length > 0;
  useEffect(() => { setHighlight(0); }, [mention?.query, listing]);
  useEffect(() => {
    if (listing) measure(box).then(setMentionAnchor); else setMentionAnchor(null);
  }, [listing]);
  useEscape(() => { if (mention) setDismissed(mention.start); }, listing);
  useEffect(() => {
    if (!autoFocus) return;
    const frame = requestAnimationFrame(() => input.current?.focus());
    return () => cancelAnimationFrame(frame);
  }, []);

  const change = (text: string) => {
    if (sent.current) { sent.current = false; if (!text.trim()) { setDraft(''); return; } }
    setDraft(text);
  };
  const send = () => {
    const body = draft.trim();
    if (!body) return;
    sent.current = true;
    setDraft('');
    setHeight(MIN_HEIGHT);
    onSend(body);
    setTimeout(() => { sent.current = false; }, 100);
  };
  const insertMention = (agent: Agent) => {
    if (!mention) return;
    const before = draft.slice(0, mention.start), after = draft.slice(caret);
    const text = `${before}@${agent.handle} ${after.replace(/^\s+/, '')}`;
    const at = before.length + agent.handle.length + 2;
    setDraft(text);
    setCaret(at);
    setSelection({start: at, end: at});
    input.current?.focus();
  };
  const insertPath = (relative: string) => {
    setDraft(text => `${text}${text && !/\s$/.test(text) ? ' ' : ''}\`${relative}\` `);
    input.current?.focus();
  };

  /** Returns true for a key it used. */
  const onKey = ({key, shift, mod}: KeyInfo): boolean => {
    if (listing) {
      if (key === 'ArrowDown') { setHighlight(index => (index + 1) % options.length); return true; }
      if (key === 'ArrowUp') { setHighlight(index => (index - 1 + options.length) % options.length); return true; }
      if (key === 'Enter' || key === 'Tab') { insertMention(options[Math.min(highlight, options.length - 1)]); return true; }
      if (key === 'Escape') { setDismissed(mention!.start); return true; }
    }
    if (key === 'Enter' && (sendWithEnter ? !shift && !mod : mod)) { send(); return true; }
    if (key === 'Escape') return pressEscape();
    return false;
  };
  const onKeyPress = (event: NativeSyntheticEvent<TextInputKeyPressEventData>) => {
    if (desktop) return;
    if (onKey(pressedKey(event as unknown as {nativeEvent: {key: string; shiftKey?: boolean}}))) event.preventDefault();
  };
  // Arrows and Tab are taken from the field only while the mention list is up, so they still move the caret.
  const enter: WantedKey = sendWithEnter ? 'Enter' : {key: 'Enter', mod: true};
  const desktopKeys = desktop ? keyProps(listing ? ['ArrowDown', 'ArrowUp', 'Tab', 'Escape', 'Enter'] : ['Escape', enter], onKey) : {};

  const working = workstream.working;
  const empty = !draft.trim();
  const wideEnoughToResizeX = maxBoxWidth > MIN_COMPOSER_WIDTH + 20;
  return <View style={[styles.wrap, inlineRings && styles.wrapRow]} onLayout={event => setTrayWidth(event.nativeEvent.layout.width)}>
    {onAskLimits && metrics && <LimitRings team={workstream.team} providers={providers} availableWidth={trayAvailable} composerWidth={shownWidth} onAsk={onAskLimits} />}
    <View ref={box} style={[styles.box, inlineRings && styles.boxInline, {maxWidth: shownWidth}, (focused || resizing || !!resizingX) && {borderColor: colors.muted}]} collapsable={false}>
      {wideEnoughToResizeX && <View {...panLeft.panHandlers} {...hoverProps(over => setSideHovered(over ? 'left' : current => (current === 'left' ? null : current)))}
        accessibilityLabel="Resize message box width" style={[styles.sideStrip, styles.sideLeft]}>
        <View style={[styles.sideGrip, (sideHovered === 'left' || resizingX === 'left') && styles.resizeGripActive]} />
      </View>}
      {wideEnoughToResizeX && <View {...panRight.panHandlers} {...hoverProps(over => setSideHovered(over ? 'right' : current => (current === 'right' ? null : current)))}
        accessibilityLabel="Resize message box width" style={[styles.sideStrip, styles.sideRight]}>
        <View style={[styles.sideGrip, (sideHovered === 'right' || resizingX === 'right') && styles.resizeGripActive]} />
      </View>}
      {/* Drag the top edge up or down to scale the prompt box. */}
      <View {...pan.panHandlers} {...hoverProps(setGripHovered)} accessibilityLabel="Resize message box height" style={styles.resizeStrip}>
        <View style={[styles.resizeGrip, (gripHovered || resizing) && styles.resizeGripActive]} />
      </View>
      {/* The draft again, unseen, at the field's width: its height is the field's, up to eight lines. */}
      <View style={[styles.mirror, {width}]} pointerEvents="none" accessibilityElementsHidden importantForAccessibility="no-hide-descendants">
        <Text style={styles.mirrorText} onLayout={event => setHeight(Math.min(LINE * MAX_LINES, Math.max(MIN_HEIGHT, Math.ceil(event.nativeEvent.layout.height) + 6)))}>
          {`${draft}\u200b`}
        </Text>
      </View>
      <TextInput ref={input} multiline {...noFocusRing} value={draft} onChangeText={change} placeholder="Direct the team, or @mention an agent…"
        placeholderTextColor={colors.placeholder} accessibilityLabel="Message to the team"
        onFocus={() => setFocused(true)} onBlur={() => setFocused(false)}
        onSelectionChange={event => { setCaret(event.nativeEvent.selection.end); setSelection(undefined); }} selection={selection}
        onKeyPress={onKeyPress} {...desktopKeys}
        onLayout={event => setWidth(event.nativeEvent.layout.width)}
        scrollEnabled={macos || shownHeight >= LINE * MAX_LINES || (userHeight !== null && height > userHeight)}
        style={[styles.text, styles.input, !macos && {lineHeight: LINE}, {height: shownHeight}]} />
      <View style={styles.row}>
        <Hoverable accessibilityRole="button" accessibilityLabel="Add a file's path" hitSlop={6} onPress={() => onPickFile(insertPath)}
          style={({hovered, pressed}) => [styles.plus, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.65, transform: [{scale: 0.94}]}]}>
          <Icon name="plus" color={colors.muted} size={17} stroke={1.6} />
        </Hoverable>
        <Tip text={tips.team} style={styles.teamTip}>
          <Hoverable ref={pill} accessibilityRole="button" accessibilityLabel={`Team: ${teamLabel(workstream.team)}. Edit team`}
            onPress={() => measure(pill).then(setTeamAnchor)}
            style={({hovered, pressed}) => [styles.team, (hovered || pressed || teamAnchor) && {backgroundColor: colors.menuSelected}, pressed && {opacity: 0.8}]}>
            <AvatarStack providers={teamProviders(workstream.team)} ring={teamAnchor ? colors.menuSelected : colors.fill} />
            <Text selectable={false} numberOfLines={1} style={styles.teamText}>{teamLabel(workstream.team)}</Text>
            <Icon name="chevronDown" color={colors.secondary} size={13} stroke={2} />
          </Hoverable>
        </Tip>
        <View style={styles.spacer} />
        {working
          ? <Tip text={tips.stop}><Hoverable accessibilityRole="button" accessibilityLabel="Stop the team" hitSlop={6} onPress={onStop}
            style={({hovered, pressed}) => [styles.send, hovered && {opacity: 0.86}, pressed && {opacity: 0.7, transform: [{scale: 0.94}]}]}>
            <View style={styles.stopSquare} />
          </Hoverable></Tip>
          : <Tip text={tips.send}><Hoverable accessibilityRole="button" accessibilityLabel="Send" accessibilityState={{disabled: empty}} disabled={empty} hitSlop={6} onPress={send}
            style={({hovered, pressed}) => [styles.send, empty && styles.sendDisabled, hovered && !empty && {opacity: 0.86}, pressed && !empty && {opacity: 0.7, transform: [{scale: 0.94}]}]}>
            <Icon name="arrowUp" color={colors.onInk} size={15} stroke={2.2} />
          </Hoverable></Tip>}
      </View>
    </View>
    {listing && mentionAnchor && <Popover anchor={{...mentionAnchor, x: mentionAnchor.x + 8}} above passive offset={6} width={280} label="Mention an agent"
      onClose={() => setDismissed(mention!.start)} style={styles.mentions}>
      {options.map((agent, index) => <Pressable key={agent.handle} accessibilityRole="menuitem" accessibilityLabel={`Mention ${agent.handle}`}
        onHoverIn={() => setHighlight(index)} onPress={() => insertMention(agent)}
        style={[styles.option, index === highlight && {backgroundColor: colors.menuSelected}]}>
        <Avatar provider={agent.provider} size={20} />
        <Text selectable={false} style={styles.handle}>@{agent.handle}</Text>
        <Text selectable={false} numberOfLines={1} style={styles.who}>{agent.name} · {roleLabel(agent.handle)}</Text>
      </Pressable>)}
    </Popover>}
    {teamAnchor && <TeamEditor anchor={teamAnchor} team={workstream.team} providers={providers} most={maxWorkers} onChange={onSetTeam} onClose={() => setTeamAnchor(null)} />}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  wrap: {paddingHorizontal: 16, paddingTop: 10, paddingBottom: 14, backgroundColor: colors.panel,
    borderTopWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  wrapRow: {flexDirection: 'row', alignItems: 'flex-end', justifyContent: 'center', gap: 12},
  box: {width: '100%', maxWidth: COMPOSER_WIDTH, alignSelf: 'center', backgroundColor: colors.raised, borderRadius: 14,
    borderWidth: 1, borderColor: colors.inputBorder,
    shadowColor: colors.shadow, shadowOpacity: 0.1, shadowRadius: 12, shadowOffset: {width: 0, height: 4}},
  boxInline: {flex: 1, width: undefined, alignSelf: 'auto'},
  resizeStrip: {height: 14, alignItems: 'center', justifyContent: 'center'},
  resizeGrip: {width: 28, height: 3, borderRadius: 1.5, backgroundColor: colors.hairline},
  resizeGripActive: {backgroundColor: colors.muted},
  sideStrip: {position: 'absolute', top: 10, bottom: 10, width: 10, alignItems: 'center', justifyContent: 'center', zIndex: 3},
  sideLeft: {left: -5},
  sideRight: {right: -5},
  sideGrip: {width: 3, height: 24, borderRadius: 1.5, backgroundColor: 'transparent'},
  text: {fontSize: 15, color: colors.text},
  mirrorText: {fontSize: 15, lineHeight: LINE, color: colors.text},
  mirror: {position: 'absolute', opacity: 0, left: 12, top: 14},
  input: {marginTop: 0, marginHorizontal: 12, paddingTop: 2, paddingBottom: 2, paddingHorizontal: 0, textAlignVertical: 'top',
    backgroundColor: 'transparent', borderWidth: 0},
  row: {flexDirection: 'row', alignItems: 'center', height: 28, marginTop: 10, marginBottom: 7, paddingLeft: 7, paddingRight: 7},
  plus: {width: 28, height: 28, borderRadius: 14, alignItems: 'center', justifyContent: 'center', marginRight: 10},
  team: {flexDirection: 'row', alignItems: 'center', gap: 7, height: 28, borderRadius: 14, paddingLeft: 3, paddingRight: 10, backgroundColor: colors.fill, flexShrink: 1},
  teamText: {fontSize: 15, color: colors.text, flexShrink: 1},
  teamTip: {flexShrink: 1, minWidth: 0},
  spacer: {flex: 1},
  send: {width: 28, height: 28, borderRadius: 14, backgroundColor: colors.ink, alignItems: 'center', justifyContent: 'center'},
  sendDisabled: {opacity: 0.35},
  stopSquare: {width: 9, height: 9, borderRadius: 2, backgroundColor: colors.onInk},
  mentions: {paddingVertical: 6},
  option: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 32, marginHorizontal: 6, paddingHorizontal: 8, borderRadius: 6},
  handle: {fontSize: 14, fontWeight: '500', color: colors.text},
  who: {flex: 1, fontSize: 13, color: colors.muted},
}));
