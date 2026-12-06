import React, {forwardRef, useEffect, useImperativeHandle, useMemo, useRef, useState} from 'react';
import {PanResponder, StyleSheet, Text, TextInput, View, type NativeSyntheticEvent, type TextInputKeyPressEventData} from 'react-native';
import {AvatarStack, CircleFill} from './Avatar';
import {themed, useTheme} from './theme';
import {pressEscape} from './escape';
import {cursorStyle, desktop, hoverProps, keyProps, lockDragCursor, macos, noFocusRing, pressedKey, useHoverCursor, windows, type KeyInfo, type WantedKey} from './host';
import {Hoverable, Tip} from './controls';
import {Icon} from './Icon';
import {LimitRings, ringMetrics} from './LimitRings';
import {measure, type Rect} from './Menu';
import {useViewport} from './Portal';
import type {Provider, ProviderId, TeamChoice, Workstream} from './protocol';
import {teamPillProviders, teamProviders} from './team';
import {TeamEditor} from './TeamEditor';

export const COMPOSER_WIDTH = 860;
const MIN_COMPOSER_WIDTH = 440;
const MAX_COMPOSER_WIDTH = 1200;
const LINE = 22;
const MIN_HEIGHT = 28;
const MAX_LINES = 8;

/** Drafts kept per workstream while the window is open, so switching away does not lose one. The composer is drawn
 * afresh for each workstream (its `key`), and starts from that workstream's draft. */
const drafts = new Map<string, string>();

/** What the shortcuts do to the composer from outside it. */
export type ComposerHandle = {focus: () => void; toggleTeam: () => void};

/**
 * Where the person writes to the lead. With Send with Enter on, Enter sends and Shift-Enter starts a new line;
 * off, Enter starts a new line and Mod-Enter sends. + puts a file's path in; the team pill opens the team editor.
 * While the team works, the send button stops it, and Enter still sends (the message waits for the lead). On
 * macOS the field hands over only the keys it is told of (`keyDownEvents`), with exactly their modifiers, so the
 * others stay the field's own.
 */
export const Composer = forwardRef<ComposerHandle, {
  workstream: Workstream; providers: Provider[]; sendWithEnter: boolean;
  /** Focus the message field when this workstream opens. */
  autoFocus?: boolean;
  /** Tooltips, with the shortcuts as they are now. */
  tips: {send: string; stop: string; team: string};
  onSend: (body: string) => void; onStop: () => void; onSetTeam: (team: TeamChoice) => void;
  /** Opens the folder browser on files; `insert` puts the chosen path in the draft. */
  onPickFile: (insert: (relative: string) => void) => void;
  /** Usage-limit rings rendered at the bottom left of the composer tray. */
  onAskLimits?: (id: ProviderId) => void;
  /** Opens a CLI's page in Settings: a click on its usage ring. */
  onOpenProvider?: (id: ProviderId) => void;
  /** Persisted horizontal width from Settings, if the person dragged the sides. */
  savedWidth?: number | null;
  /** Called on drag release to persist the chosen horizontal width in SQLite Settings. */
  onSaveWidth?: (width: number) => void;
  /** The team editor opened or closed: while it is open, shortcuts are held. */
  onTeamEditor?: (open: boolean) => void;
}>(function Composer({workstream, providers, sendWithEnter, autoFocus, tips, onSend, onStop, onSetTeam, onPickFile, onAskLimits, onOpenProvider, savedWidth, onSaveWidth, onTeamEditor}, ref) {
  const {colors} = useTheme(); const styles = useStyles();
  const viewport = useViewport();
  const [trayWidth, setTrayWidth] = useState(0);
  const [draft, setDraft] = useState(() => drafts.get(workstream.id) ?? '');
  const [height, setHeight] = useState(MIN_HEIGHT);
  const [userWidth, setUserWidth] = useState<number | null>(() => savedWidth ?? null);
  const [resizingX, setResizingX] = useState<'left' | 'right' | null>(null);
  const [sideHovered, setSideHovered] = useState<'left' | 'right' | null>(null);
  const [plusHovered, setPlusHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const [width, setWidth] = useState(0);
  const [teamAnchor, setTeamAnchor] = useState<Rect | null>(null);
  const input = useRef<TextInput>(null);
  const box = useRef<View>(null);
  const pill = useRef<View>(null);
  /** Set when Enter has sent, so the newline a native field may still insert after it is dropped. */
  const sent = useRef(false);
  useEffect(() => {
    if (!resizingX && savedWidth !== undefined) setUserWidth(savedWidth);
  }, [savedWidth, resizingX]);
  const maxHeight = LINE * MAX_LINES;
  const shownHeight = Math.min(maxHeight, Math.max(MIN_HEIGHT, height));
  const trayAvailable = trayWidth || viewport.width;
  const minBoxWidth = Math.min(MIN_COMPOSER_WIDTH, Math.max(240, trayAvailable - 32));
  const activeCount = teamProviders(workstream.team).filter(id => providers.some(provider => provider.id === id)).length;
  const rawMaxBoxWidth = Math.min(MAX_COMPOSER_WIDTH, Math.max(minBoxWidth, trayAvailable - 36));
  const wantedBoxWidth = Math.min(rawMaxBoxWidth, Math.max(minBoxWidth, userWidth ?? COMPOSER_WIDTH));
  const metrics = onAskLimits ? ringMetrics(trayAvailable, activeCount, wantedBoxWidth) : null;
  const inlineRings = !!metrics && !metrics.floating;
  const maxBoxWidth = inlineRings ? Math.max(minBoxWidth, Math.min(MAX_COMPOSER_WIDTH, trayAvailable - metrics!.total - 52)) : rawMaxBoxWidth;
  const shownWidth = Math.min(maxBoxWidth, Math.max(minBoxWidth, userWidth ?? COMPOSER_WIDTH));

  const dragStartWidth = useRef(COMPOSER_WIDTH);
  const shownWidthRef = useRef(shownWidth);
  shownWidthRef.current = shownWidth;
  const maxWidthRef = useRef(maxBoxWidth);
  maxWidthRef.current = maxBoxWidth;
  const inlineRingsRef = useRef(inlineRings);
  inlineRingsRef.current = inlineRings;
  const lastDraggedWidth = useRef<number | null>(null);
  const onSaveWidthRef = useRef(onSaveWidth);
  onSaveWidthRef.current = onSaveWidth;

  useHoverCursor('col-resize', sideHovered !== null);
  useEffect(() => () => { lockDragCursor(null); }, []);

  const makeSidePan = (side: 'left' | 'right') => PanResponder.create({
    onStartShouldSetPanResponder: () => true,
    onMoveShouldSetPanResponder: (_, g) => Math.abs(g.dx) > 2,
    onPanResponderGrant: () => {
      dragStartWidth.current = shownWidthRef.current;
      lastDraggedWidth.current = shownWidthRef.current;
      setResizingX(side);
      lockDragCursor('col-resize');
    },
    onPanResponderMove: (_, g) => {
      const factor = inlineRingsRef.current ? 1 : 2;
      const delta = side === 'right' ? g.dx * factor : -g.dx * factor;
      const next = Math.round(Math.max(MIN_COMPOSER_WIDTH, Math.min(maxWidthRef.current, dragStartWidth.current + delta)));
      lastDraggedWidth.current = next;
      setUserWidth(next);
    },
    onPanResponderRelease: () => {
      setResizingX(null);
      lockDragCursor(null);
      if (lastDraggedWidth.current !== null) onSaveWidthRef.current?.(lastDraggedWidth.current);
    },
    onPanResponderTerminate: () => {
      setResizingX(null);
      lockDragCursor(null);
      if (lastDraggedWidth.current !== null) onSaveWidthRef.current?.(lastDraggedWidth.current);
    },
  });
  const panLeft = useMemo(() => makeSidePan('left'), []);
  const panRight = useMemo(() => makeSidePan('right'), []);

  useEffect(() => { drafts.set(workstream.id, draft); }, [workstream.id, draft]);
  useEffect(() => { onTeamEditor?.(!!teamAnchor); }, [teamAnchor, onTeamEditor]);
  useEffect(() => () => onTeamEditor?.(false), [onTeamEditor]);
  useImperativeHandle(ref, () => ({
    focus: () => input.current?.focus(),
    toggleTeam: () => { if (teamAnchor) setTeamAnchor(null); else measure(pill).then(setTeamAnchor); },
  }), [teamAnchor]);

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
  const insertPath = (relative: string) => {
    setDraft(text => `${text}${text && !/\s$/.test(text) ? ' ' : ''}\`${relative}\` `);
    input.current?.focus();
  };

  /** Returns true for a key it used. */
  const onKey = ({key, shift, mod}: KeyInfo): boolean => {
    if (key === 'Enter' && (sendWithEnter ? !shift && !mod : mod)) { send(); return true; }
    if (key === 'Escape') return pressEscape();
    return false;
  };
  const onKeyPress = (event: NativeSyntheticEvent<TextInputKeyPressEventData>) => {
    if (desktop) return;
    if (onKey(pressedKey(event as unknown as {nativeEvent: {key: string; shiftKey?: boolean}}))) event.preventDefault();
  };
  const enter: WantedKey = sendWithEnter ? 'Enter' : {key: 'Enter', mod: true};
  const desktopKeys = desktop ? keyProps(['Escape', enter], onKey) : {};

  const working = workstream.working;
  const empty = !draft.trim();
  const wideEnoughToResizeX = maxBoxWidth > MIN_COMPOSER_WIDTH + 20;
  return <View style={[styles.wrap, inlineRings && styles.wrapRow]} onLayout={event => setTrayWidth(event.nativeEvent.layout.width)}>
    {onAskLimits && metrics && <LimitRings team={workstream.team} providers={providers} availableWidth={trayAvailable} composerWidth={shownWidth} onAsk={onAskLimits}
      onOpen={id => onOpenProvider?.(id)} />}
    <View ref={box} style={[styles.box, inlineRings && styles.boxInline, {maxWidth: shownWidth}, (focused || !!resizingX) && {borderColor: colors.muted}]} collapsable={false}>
      {wideEnoughToResizeX && <View {...panLeft.panHandlers} {...hoverProps(over => setSideHovered(over ? 'left' : current => (current === 'left' ? null : current)))}
        accessibilityLabel="Resize message box width" style={[styles.sideStrip, styles.sideLeft, cursorStyle('col-resize')]}>
        <View style={[styles.sideGrip, (sideHovered === 'left' || resizingX === 'left') && styles.resizeGripActive]} />
      </View>}
      {wideEnoughToResizeX && <View {...panRight.panHandlers} {...hoverProps(over => setSideHovered(over ? 'right' : current => (current === 'right' ? null : current)))}
        accessibilityLabel="Resize message box width" style={[styles.sideStrip, styles.sideRight, cursorStyle('col-resize')]}>
        <View style={[styles.sideGrip, (sideHovered === 'right' || resizingX === 'right') && styles.resizeGripActive]} />
      </View>}
      {/* The draft again, unseen, at the field's width: its height is the field's, up to eight lines. */}
      <View style={[styles.mirror, {width}]} pointerEvents="none" accessibilityElementsHidden importantForAccessibility="no-hide-descendants">
        <Text style={styles.mirrorText} onLayout={event => setHeight(Math.min(LINE * MAX_LINES, Math.max(MIN_HEIGHT, Math.ceil(event.nativeEvent.layout.height) + 6)))}>
          {`${draft}\u200b`}
        </Text>
      </View>
      <TextInput ref={input} multiline {...noFocusRing} value={draft} onChangeText={change} placeholder="Message the lead…"
        placeholderTextColor={colors.placeholder} selectionColor={windows ? undefined : colors.selection}
        accessibilityLabel="Message to the lead"
        onFocus={() => setFocused(true)} onBlur={() => setFocused(false)}
        onKeyPress={onKeyPress} {...desktopKeys}
        onLayout={event => setWidth(event.nativeEvent.layout.width)}
        scrollEnabled={macos || shownHeight >= LINE * MAX_LINES}
        style={[styles.text, styles.input, !macos && {lineHeight: LINE}, {height: shownHeight}]} />
      <View style={styles.row}>
        <Hoverable press={0.92} accessibilityRole="button" accessibilityLabel="Add a file's path" hitSlop={6} onPress={() => onPickFile(insertPath)}
          onHoverIn={() => setPlusHovered(true)} onHoverOut={() => setPlusHovered(false)}
          style={({pressed}) => [styles.plus, pressed && {opacity: 0.65}]}>
          {plusHovered ? <CircleFill size={28} fill={colors.fill} style={StyleSheet.absoluteFill} /> : null}
          <Icon name="plus" color={colors.muted} size={17} stroke={1.6} />
        </Hoverable>
        <View ref={pill} collapsable={false} style={styles.teamTip}>
          <Tip text={tips.team} style={styles.teamTip}>
            <Hoverable press={0.97} accessibilityRole="button" accessibilityLabel={`${workstream.team.auto ? 'Auto' : 'Models'}. Edit team`} accessibilityState={{expanded: !!teamAnchor}}
              onPress={() => measure(pill).then(setTeamAnchor)}
              style={({hovered, pressed}) => [styles.team, (hovered || pressed || teamAnchor) && {backgroundColor: colors.menuSelected}, pressed && {opacity: 0.8}]}>
              <AvatarStack providers={teamPillProviders(workstream.team)} ring={teamAnchor ? colors.menuSelected : colors.fill} />
              <Text selectable={false} numberOfLines={1} style={styles.teamText}>{workstream.team.auto ? 'Auto' : 'Models'}</Text>
              <Icon name="chevronDown" color={colors.secondary} size={13} stroke={2} />
            </Hoverable>
          </Tip>
        </View>
        <View style={styles.spacer} />
        {working
          ? <Tip text={tips.stop}><Hoverable press={0.9} accessibilityRole="button" accessibilityLabel="Stop the team" hitSlop={6} onPress={onStop}
            style={({hovered, pressed}) => [styles.send, hovered && {opacity: 0.88}, pressed && {opacity: 0.72}]}>
            <CircleFill size={28} fill={colors.ink} style={StyleSheet.absoluteFill} />
            <View style={styles.stopSquare} />
          </Hoverable></Tip>
          : <Tip text={tips.send}><Hoverable press={0.9} accessibilityRole="button" accessibilityLabel="Send" accessibilityState={{disabled: empty}} disabled={empty} hitSlop={6} onPress={send}
            style={({hovered, pressed}) => [styles.send, empty && styles.sendDisabled, hovered && !empty && {opacity: 0.88}, pressed && !empty && {opacity: 0.72}]}>
            <CircleFill size={28} fill={colors.ink} style={StyleSheet.absoluteFill} />
            <Icon name="arrowUp" color={colors.onInk} size={15} stroke={2.2} />
          </Hoverable></Tip>}
      </View>
    </View>
    {teamAnchor && <TeamEditor anchor={teamAnchor} team={workstream.team} providers={providers} onChange={onSetTeam} onClose={() => setTeamAnchor(null)} />}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  wrap: {paddingHorizontal: 16, paddingTop: 10, paddingBottom: 14, backgroundColor: colors.panel,
    borderTopWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  wrapRow: {flexDirection: 'row', alignItems: 'flex-end', justifyContent: 'center', gap: 12},
  box: {width: '100%', maxWidth: COMPOSER_WIDTH, alignSelf: 'center', backgroundColor: colors.raised, borderRadius: 14,
    paddingTop: 11, borderWidth: 1, borderColor: colors.inputBorder,
    shadowColor: colors.shadow, shadowOpacity: 0.1, shadowRadius: 12, shadowOffset: {width: 0, height: 4}},
  boxInline: {flex: 1, width: undefined, alignSelf: 'auto'},
  resizeGripActive: {backgroundColor: colors.muted},
  sideStrip: {position: 'absolute', top: 10, bottom: 10, width: 10, alignItems: 'center', justifyContent: 'center', zIndex: 3},
  sideLeft: {left: -5},
  sideRight: {right: -5},
  sideGrip: {width: 3, height: 24, borderRadius: 1.5, backgroundColor: 'transparent'},
  text: {fontSize: 15, color: colors.text},
  mirrorText: {fontSize: 15, lineHeight: LINE, color: colors.text},
  mirror: {position: 'absolute', opacity: 0, left: 12, top: 11},
  input: {marginTop: 0, marginHorizontal: 12, paddingTop: 2, paddingBottom: 2, paddingHorizontal: 0, textAlignVertical: 'top',
    backgroundColor: 'transparent', borderWidth: 0},
  row: {flexDirection: 'row', alignItems: 'center', height: 28, marginTop: 10, marginBottom: 7, paddingLeft: 7, paddingRight: 7},
  plus: {width: 28, height: 28, alignItems: 'center', justifyContent: 'center', marginRight: 10},
  team: {flexDirection: 'row', alignItems: 'center', gap: 7, height: 28, borderRadius: 14, paddingLeft: 3, paddingRight: 10, backgroundColor: colors.fill, flexShrink: 1},
  teamText: {fontSize: 14, color: colors.text, flexShrink: 1},
  teamTip: {flexShrink: 1, minWidth: 0},
  spacer: {flex: 1},
  send: {width: 28, height: 28, alignItems: 'center', justifyContent: 'center'},
  sendDisabled: {opacity: 0.35},
  stopSquare: {width: 9, height: 9, borderRadius: 2, backgroundColor: colors.onInk},
}));
