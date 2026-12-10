import React, {forwardRef, memo, useCallback, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {Animated, Easing, Image, PanResponder, ScrollView, StyleSheet, Text, TextInput, View, type NativeSyntheticEvent, type TextInputKeyPressEventData} from 'react-native';
import {Avatar, AvatarStack, CircleFill} from './Avatar';
import {ContextRing} from './ContextRing';
import {themed, useTheme} from './theme';
import {pressEscape} from './escape';
import {canDictate, cursorStyle, desktop, fileUri, hoverProps, keyProps, lockDragCursor, macos, noFocusRing, onPastedImages, pressedKey, scrollCaretIntoView, secondaryProps, startNativeDictation, startWebDictation, useCursorOver, useHoverCursor, web, windows, type KeyInfo, type WantedKey} from './host';
import {Hoverable, Tip} from './controls';
import {Icon} from './Icon';
import {ImageContextMenu, ImageLightbox, openImageContextMenu} from './ImageLightbox';
import {draftOf, flushDrafts, keepDraft, markDraftCleared} from './drafts';
import {continueMarkdownList} from './listEdit';
import {MenuRow, MenuRule, PopoverSheet, isControlClick, measure, type Rect} from './Menu';
import {EASE_OUT, NATIVE_DRIVER, useReducedMotion} from './motion';
import {Portal, useViewport} from './Portal';
import {commandsFor, type Command} from './commands';
import type {ContextUsage, ImageAttachment, Provider, ProviderId, Skill, TeamChoice, Workstream} from './protocol';
import {agentModelName, effortLabel, mentionsFor, modelOffers, modelPicks, teamChoice, teamMode, teamPillProviders, type Efforts, type Mention, type ModelPick} from './team';
import {TeamEditor} from './TeamEditor';

export const COMPOSER_WIDTH = 860;
const MIN_COMPOSER_WIDTH = 440;
const MAX_COMPOSER_WIDTH = 1200;
const LINE = 22;
const MIN_HEIGHT = 28;
const MAX_LINES = 8;
const MAX_HEIGHT = LINE * MAX_LINES + 4;

/** What the shortcuts do to the composer from outside it. */
export type ComposerHandle = {focus: () => void; toggleTeam: () => void};

export type ComposerProps = {
  workstream: Workstream; context?: ContextUsage | null; providers: Provider[]; sendWithEnter: boolean;
  /** Focus the message field when this workstream opens. */
  autoFocus?: boolean;
  /** Tooltips, with the shortcuts as they are now. */
  tips: {send: string; stop: string; team: string};
  onSend: (body: string, images?: ImageAttachment[]) => void; onStop: () => void; onSetTeam: (team: TeamChoice) => void;
  /** Opens the folder browser on files; `insert` puts the chosen path in the draft. */
  onPickFile: (insert: (relative: string) => void) => void;
  /** Opens the folder browser on folders; `insert` puts the chosen path in the draft. */
  onPickFolder?: (insert: (relative: string) => void) => void;
  /** The subagents at work: a draft that starts with `@` offers them, and what opens with one's handle is written to it.
   * On Direct, while nobody works, `@` offers the models of the connected CLIs instead, and `/` Umbratic's commands. */
  mentions?: Mention[];
  /** The effort last chosen for each model on Direct: what `@` offers a model at. */
  efforts?: Efforts;
  /** Enabled skills and slash commands of the team's lead provider, shown under `+ -> Actions`. */
  leadActions?: Skill[];
  /** Lazily loads lead actions if background preloading has not cached the lead CLI yet. */
  onEnsureLeadActions?: () => void;
  /** Show the lead's context ring in the chat's lower right corner (Expert › Settings › General). */
  showContext?: boolean;
  /** Whether Expert mode is enabled, unlocking Custom teams and Access levels. */
  expert?: boolean;
  /** Compacts the lead's saved CLI session for this workstream. */
  onCompact?: () => void;
  /** Clears saved CLI sessions for this workstream so the next turn starts fresh. */
  onNewSession?: () => void;
  /** Persisted horizontal width from Settings, if the person dragged the sides. */
  savedWidth?: number | null;
  /** Called on drag release to persist the chosen horizontal width in SQLite Settings. */
  onSaveWidth?: (width: number) => void;
  /** Error returned by the engine when a team change could not be applied. */
  teamError?: string | null;
  onClearTeamError?: () => void;
  /** The team editor or context menu opened or closed: while open, shortcuts are held. */
  onTeamEditor?: (open: boolean) => void;
  /** Called when the composer input receives focus (used to activate its split pane). */
  onFocus?: () => void;
};

const IMAGE_EXT_RE = /\.(png|jpe?g|gif|webp|bmp|tiff?)$/i;
const MACOS_PASTED_TYPES: ('image' | 'fileUrl' | 'string')[] = ['image', 'fileUrl', 'string'];

function isImagePasteFile(file: {type?: string; uri?: string}): boolean {
  if (file.type?.startsWith('image/')) return true;
  if (!file.uri) return false;
  return file.uri.startsWith('data:image/') || IMAGE_EXT_RE.test(file.uri);
}

const ComposerThumb = memo(function ComposerThumb({uri, onPreview, onRemove}: {
  uri: string; onPreview: (displayUri: string) => void; onRemove: () => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const [menuAnchor, setMenuAnchor] = useState<Rect | null>(null);
  const thumbRef = useRef<View>(null);
  const resolved = fileUri(uri);
  const openPreview = useCallback(() => onPreview(resolved), [onPreview, resolved]);
  const openMenu = useCallback(() => {
    openImageContextMenu({
      uri: resolved,
      onOpen: openPreview,
      onRemove,
      onFallback: () => { measure(thumbRef).then(setMenuAnchor); },
    });
  }, [resolved, openPreview, onRemove]);
  return <View ref={thumbRef} collapsable={false} {...hoverProps(setHovered)} style={styles.thumbWrap}>
    <Hoverable accessibilityRole="button" accessibilityLabel="Open attached image"
      onPress={event => (isControlClick(event) ? openMenu() : openPreview())}
      {...secondaryProps(openMenu)}
      style={({pressed}) => [styles.thumbPress, pressed && {opacity: 0.8}]}>
      <Image source={{uri: resolved}} style={styles.thumb} resizeMode="cover" />
    </Hoverable>
    {hovered ? (
      <Hoverable accessibilityRole="button" accessibilityLabel="Remove image" hitSlop={4} onPress={onRemove}
        style={({pressed}) => [styles.thumbRemove, {backgroundColor: colors.ink}, pressed && {opacity: 0.75}]}>
        <Icon name="close" color={colors.onInk} size={11} stroke={2.4} />
      </Hoverable>
    ) : null}
    {menuAnchor ? (
      <ImageContextMenu anchor={menuAnchor} above uri={resolved} onOpen={openPreview} onRemove={onRemove} onClose={() => setMenuAnchor(null)} />
    ) : null}
  </View>;
});

function joinSpeech(base: string, spoken: string): string {
  if (!spoken) return base;
  const trimmed = spoken.replace(/^\s+/, '');
  if (!trimmed) return base;
  return `${base}${base && !/\s$/.test(base) ? ' ' : ''}${trimmed}`;
}

function SideGrip({active}: {active: boolean}) {
  const styles = useStyles();
  const reduce = useReducedMotion();
  const opacity = useRef(new Animated.Value(active ? 1 : 0)).current;
  useEffect(() => {
    if (reduce) { opacity.setValue(active ? 1 : 0); return; }
    const fade = Animated.timing(opacity, {
      toValue: active ? 1 : 0,
      duration: active ? 130 : 160,
      easing: EASE_OUT,
      useNativeDriver: NATIVE_DRIVER,
    });
    fade.start();
    return () => fade.stop();
  }, [active, reduce, opacity]);
  return <Animated.View style={[styles.sideGrip, {opacity}]} />;
}

function DictateGlyph({active, hovered, available}: {active: boolean; hovered: boolean; available: boolean}) {
  const {colors} = useTheme();
  const reduce = useReducedMotion();
  const pulse = useRef(new Animated.Value(1)).current;
  useEffect(() => {
    if (!active || reduce) {
      pulse.setValue(1);
      return;
    }
    const loop = Animated.loop(Animated.sequence([
      Animated.timing(pulse, {toValue: 0.45, duration: 650, easing: Easing.inOut(Easing.ease), useNativeDriver: NATIVE_DRIVER}),
      Animated.timing(pulse, {toValue: 1, duration: 650, easing: Easing.inOut(Easing.ease), useNativeDriver: NATIVE_DRIVER}),
    ]));
    loop.start();
    return () => loop.stop();
  }, [active, reduce, pulse]);
  return <Animated.View style={{opacity: pulse}}>
    {active ? (
      <CircleFill size={28} fill={colors.dangerTint}>
        <Icon name="mic" color={colors.danger} size={17} stroke={1.6} />
      </CircleFill>
    ) : (
      <CircleFill size={28} fill={hovered && available ? colors.fill : 'transparent'}>
        <Icon name={available ? 'mic' : 'micOff'} color={available ? colors.muted : colors.faint} size={17} stroke={1.6} />
      </CircleFill>
    )}
  </Animated.View>;
}

type PlusMenuProps = {
  anchor: Rect; leadName: string; actions: Skill[];
  onPickFiles: () => void; onPickFolder: () => void; onPickAction: (name: string) => void; onClose: () => void;
};

/** Context menu body rendered inside its own Portal so hovering/filtering never churns PortalHost. */
function PlusMenuBody({anchor, leadName, actions, onPickFiles, onPickFolder, onPickAction, onClose}: PlusMenuProps) {
  const {colors} = useTheme(); const styles = useStyles();
  const [screen, setScreen] = useState<'root' | 'actions'>('root');
  const [query, setQuery] = useState('');
  const fieldOver = useCursorOver('field');
  const needle = query.trim().toLowerCase();
  const filtered = useMemo(() => (needle
    ? actions.filter(action =>
      action.name.toLowerCase().includes(needle)
      || action.description?.toLowerCase().includes(needle)
      || action.from?.toLowerCase().includes(needle))
    : actions), [actions, needle]);

  return <PopoverSheet above anchor={anchor} width={252} offset={8} label="Add context" onClose={onClose} style={styles.plusMenu}>
    {screen === 'root' ? <>
      <MenuRow label="Files" icon="paperclip" onPress={() => { onClose(); onPickFiles(); }} />
      <MenuRow label="Folder" icon="folder" onPress={() => { onClose(); onPickFolder(); }} />
      <MenuRow label="Actions" icon="slash" onPress={() => setScreen('actions')}
        right={<View style={styles.menuRight}>
          {actions.length > 0 ? <Text selectable={false} style={styles.menuCount}>{actions.length}</Text> : null}
          <Icon name="chevronRight" color={colors.muted} size={14} stroke={1.8} />
        </View>} />
    </> : <>
      <Hoverable accessibilityRole="button" accessibilityLabel="Back to add context" onPress={() => { setScreen('root'); setQuery(''); }}
        style={({hovered, pressed}) => [styles.actionsHeader, hovered && {backgroundColor: colors.menuField}, pressed && {opacity: 0.72}]}>
        <Icon name="chevronLeft" color={colors.secondary} size={14} stroke={2} />
        <Text selectable={false} style={styles.actionsTitle}>Actions</Text>
        <Text selectable={false} numberOfLines={1} style={styles.actionsLead}>{leadName}</Text>
      </Hoverable>
      <MenuRule />
      {actions.length > 6 && <View {...fieldOver} style={styles.actionsSearch}>
        <TextInput autoFocus {...noFocusRing} spellCheck={false} autoCorrect={false} autoCapitalize="none"
          value={query} onChangeText={setQuery} placeholder="Filter actions…" placeholderTextColor={colors.placeholder}
          selectionColor={windows ? undefined : colors.selection}
          accessibilityLabel="Filter actions" style={styles.actionsSearchInput} />
        <Icon name="search" color={colors.muted} size={15} />
      </View>}
      <ScrollView {...noFocusRing} style={styles.actionsList} keyboardShouldPersistTaps="handled">
        {filtered.map(action => {
          const slug = action.name.replace(/^\/+/, '');
          return <Hoverable key={`${action.from ?? ''}:${action.name}`} accessibilityRole="menuitem"
            accessibilityLabel={`/${slug}${action.description ? `, ${action.description}` : ''}`}
            onPress={() => { onClose(); onPickAction(slug); }}
            style={({hovered, pressed}) => [styles.actionRow, hovered && {backgroundColor: colors.menuField}, pressed && {opacity: 0.75}]}>
            <View style={styles.actionHead}>
              <Text selectable={false} numberOfLines={1} style={styles.actionName}>{`/${slug}`}</Text>
              {action.from ? <Text selectable={false} numberOfLines={1} style={styles.actionTag}>{action.from}</Text> : null}
            </View>
            {action.description ? <Text selectable={false} numberOfLines={1} style={styles.actionDesc}>{action.description}</Text> : null}
          </Hoverable>;
        })}
        {!actions.length && <Text selectable={false} style={styles.actionsEmpty}>{`No enabled actions for ${leadName}.`}</Text>}
        {actions.length > 0 && !filtered.length && <Text selectable={false} style={styles.actionsEmpty}>{`No actions matching “${query.trim()}”.`}</Text>}
      </ScrollView>
    </>}
  </PopoverSheet>;
}

function PlusMenu(props: PlusMenuProps) {
  return <Portal><PlusMenuBody {...props} /></Portal>;
}

/** A draft that is so far only an unfinished `@name`: what follows the `@`. A model's name can have a dot in it. */
const NAMING = /^\s*@([\p{L}\p{N}_.-]*)$/u;

/** What the message box offers over itself while the draft is only an unfinished `@name` or `/name`: a subagent at
 * work to write to, a model to put a Direct agent on, or a command to open the message with. */
type Offer =
  | {kind: 'subagent'; key: string; mention: Mention}
  | {kind: 'model'; key: string; model: ModelPick}
  | {kind: 'command'; key: string; command: Command};

const OFFERS = {subagent: 'Subagents at work', model: 'Models', command: 'Commands'};
const OFFER_ROW = 29;
const OFFER_ROWS = 8;
/** A model's row has its effort at its right, and is as much wider. */
const OFFER_WIDTH = {subagent: 252, model: 300, command: 252};

/** How an offer reads: whose face it has, its name, what stands at its right, and what a screen reader says of it. */
function offerRow(offer: Offer): {provider?: ProviderId | null; name: string; tail?: string; label: string} {
  switch (offer.kind) {
    case 'subagent': return {provider: offer.mention.provider, name: offer.mention.name, tail: `#${offer.mention.number}`,
      label: `Write to ${offer.mention.name}, subagent ${offer.mention.number}`};
    case 'model': {
      const effort = offer.model.efforts.length ? effortLabel(offer.model.effort) : undefined;
      return {provider: offer.model.provider, name: offer.model.name, tail: effort,
        label: `Switch to ${offer.model.name}${effort ? `, ${effort} effort` : ''}`};
    }
    case 'command': return {name: offer.command.name, tail: offer.command.hint, label: `${offer.command.name}, ${offer.command.hint}`};
  }
}

/** What the draft being typed could be, over the message box. The field keeps the keys: the arrows move `picked`, and
 * Enter or Tab takes it. */
function OfferMenu({anchor, offers, picked, onPick, onClose}: {
  anchor: Rect; offers: Offer[]; picked: number; onPick: (offer: Offer) => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const list = useRef<ScrollView>(null);
  // A long list of models scrolls: the arrows keep the one they are on in view.
  useEffect(() => {
    list.current?.scrollTo({y: Math.max(0, (picked - OFFER_ROWS + 2) * OFFER_ROW), animated: false});
  }, [picked]);
  return <Portal>
    <PopoverSheet above anchor={anchor} width={OFFER_WIDTH[offers[0].kind]} offset={8} label={OFFERS[offers[0].kind]} onClose={onClose} style={styles.plusMenu}>
      <ScrollView ref={list} {...noFocusRing} style={styles.offers} keyboardShouldPersistTaps="handled">
        {offers.map((offer, index) => {
          const row = offerRow(offer);
          const current = offer.kind === 'model' && offer.model.current;
          return <Hoverable key={offer.key} accessibilityRole="menuitem" accessibilityLabel={row.label}
            accessibilityState={{selected: index === picked, checked: current || undefined}} onPress={() => onPick(offer)}
            style={({hovered}) => [styles.mention, index === picked ? {backgroundColor: colors.menuSelected} : hovered && {backgroundColor: colors.menuField}]}>
            {row.provider !== undefined ? <Avatar provider={row.provider} size={18} /> : null}
            <Text selectable={false} numberOfLines={1} style={styles.mentionName}>{row.name}</Text>
            {row.tail ? <Text selectable={false} numberOfLines={1} style={styles.mentionNumber}>{row.tail}</Text> : null}
            {current ? <><View style={styles.spacer} /><Icon name="check" color={colors.muted} size={13} stroke={2} /></> : null}
          </Hoverable>;
        })}
      </ScrollView>
    </PopoverSheet>
  </Portal>;
}

/**
 * Where the person writes to the lead. With Send with Enter on, Enter sends and Shift-Enter starts a new line;
 * off, Enter starts a new line and Mod-Enter sends. + opens Files, Folder, and Actions; the team pill opens the team
 * editor; the mic starts voice dictation. While the team works, the send button stops it, and Enter still sends (the
 * message waits for the lead). On macOS the field hands over only the keys it is told of (`keyDownEvents`), with
 * exactly their modifiers, so the others stay the field's own.
 */
export const Composer = memo(forwardRef<ComposerHandle, ComposerProps>(function Composer({
  workstream, context, providers, sendWithEnter, autoFocus, tips, onSend, onStop, onSetTeam,
  onPickFile, onPickFolder, mentions, efforts, leadActions, onEnsureLeadActions, showContext, expert, onCompact, onNewSession, savedWidth, onSaveWidth, teamError, onClearTeamError, onTeamEditor, onFocus,
}, ref) {
  const {colors} = useTheme(); const styles = useStyles();
  const viewport = useViewport();
  const trayWidthRef = useRef(0);
  const boxWidthRef = useRef(COMPOSER_WIDTH);
  const [webBoxWidth, setWebBoxWidth] = useState(0);
  const [wideEnoughToResizeX, setWideEnoughToResizeX] = useState(true);
  const [draft, setDraft] = useState(() => draftOf(workstream.id));
  const [height, setHeight] = useState(MIN_HEIGHT);
  const [selection, setSelection] = useState<{start: number; end: number} | undefined>(undefined);
  const [userWidth, setUserWidth] = useState<number | null>(() => savedWidth ?? null);
  const [resizingX, setResizingX] = useState<'left' | 'right' | null>(null);
  const [sideHovered, setSideHovered] = useState<'left' | 'right' | null>(null);
  const [plusHovered, setPlusHovered] = useState(false);
  const [micHovered, setMicHovered] = useState(false);
  const [dictating, setDictating] = useState(false);
  const [focused, setFocused] = useState(false);
  const [teamAnchor, setTeamAnchor] = useState<Rect | null>(null);
  const [plusAnchor, setPlusAnchor] = useState<Rect | null>(null);
  const [mentionAnchor, setMentionAnchor] = useState<Rect | null>(null);
  const [mentionPicked, setMentionPicked] = useState(0);
  const [mentionsClosed, setMentionsClosed] = useState(false);
  const teamMeasureRef = useRef(0);
  const plusMeasureRef = useRef(0);
  const [contextOpen, setContextOpen] = useState(false);
  const [previewImageUri, setPreviewImageUri] = useState<string | null>(null);
  const closeImagePreview = useCallback(() => setPreviewImageUri(null), []);
  const [images, setImages] = useState<(ImageAttachment & {id: number})[]>([]);
  const nextImageId = useRef(0);
  const imagesRef = useRef(images);
  imagesRef.current = images;
  const input = useRef<TextInput>(null);
  const box = useRef<View>(null);
  const plus = useRef<View>(null);
  const pill = useRef<View>(null);
  const draftRef = useRef(draft);
  draftRef.current = draft;
  const caretRef = useRef(draft.length);
  const selectionRef = useRef({start: draft.length, end: draft.length});
  const pendingWebCursorRef = useRef<number | null>(null);
  const pendingWebScrollRef = useRef(false);
  const pendingCaretScrollRef = useRef(false);
  /** Set when Enter has sent, so the newline a native field may still insert after it is dropped. */
  const sent = useRef(false);
  const stopDictationRef = useRef<(() => void) | null>(null);
  const dictationSessionRef = useRef(0);
  const dictationBaseRef = useRef('');
  const dictationFinalRef = useRef('');
  const dictationInterimRef = useRef('');

  useEffect(() => {
    if (!resizingX && savedWidth !== undefined) setUserWidth(savedWidth);
  }, [savedWidth, resizingX]);
  const shownHeight = Math.min(MAX_HEIGHT, Math.max(MIN_HEIGHT, height));
  const leadContext = context ?? workstream.context ?? null;
  const ring = !!showContext && !!leadContext && !!onCompact && !!onNewSession;
  const side = 16;
  const preferredWidth = Math.max(MIN_COMPOSER_WIDTH, Math.min(MAX_COMPOSER_WIDTH, userWidth ?? COMPOSER_WIDTH));

  // Web <textarea> cannot auto-grow from minHeight/maxHeight alone: measure its own scrollHeight synchronously before
  // paint so line wraps expand immediately with zero mirror mismatch or frame lag. Desktop hosts (Windows/macOS)
  // measure TextInput natively in Yoga via minHeight/maxHeight in the same layout pass.
  useLayoutEffect(() => {
    if (!web) return;
    const node = input.current as unknown as {
      scrollHeight?: number; scrollTop?: number; style?: {height: string; overflowY: string};
      selectionStart?: number; selectionEnd?: number; setSelectionRange?: (start: number, end: number) => void;
    } | null;
    if (!node || typeof node.scrollHeight !== 'number' || !node.style) return;
    const prevScroll = node.scrollTop ?? 0;
    node.style.height = '0px';
    const measured = node.scrollHeight;
    const next = Math.min(MAX_HEIGHT, Math.max(MIN_HEIGHT, measured));
    node.style.height = `${next}px`;
    node.style.overflowY = measured > MAX_HEIGHT ? 'auto' : 'hidden';
    if (measured > MAX_HEIGHT && typeof node.scrollTop === 'number') node.scrollTop = prevScroll;
    if (pendingWebCursorRef.current !== null) {
      const cursor = pendingWebCursorRef.current;
      pendingWebCursorRef.current = null;
      if (typeof node.setSelectionRange === 'function') node.setSelectionRange(cursor, cursor);
      else if ('selectionStart' in node) { node.selectionStart = cursor; node.selectionEnd = cursor; }
      if (pendingWebScrollRef.current) {
        pendingWebScrollRef.current = false;
        if (measured > MAX_HEIGHT && typeof node.scrollTop === 'number') {
          if (cursor >= draft.length) {
            node.scrollTop = node.scrollHeight;
          } else {
            const linesBefore = draft.slice(0, cursor).split('\n').length;
            const caretBottom = linesBefore * LINE + 4;
            if (caretBottom > node.scrollTop + MAX_HEIGHT) node.scrollTop = caretBottom - MAX_HEIGHT;
            else if (caretBottom - LINE < node.scrollTop) node.scrollTop = Math.max(0, caretBottom - LINE);
          }
        }
      }
    }
    setHeight(prev => (prev === next ? prev : next));
  }, [draft, preferredWidth, webBoxWidth]);

  // After a programmatic newline (Shift+Enter or list continuation) commits to macOS NSTextView, reveal the caret line.
  useEffect(() => {
    if (!pendingCaretScrollRef.current) return;
    pendingCaretScrollRef.current = false;
    if (!macos) return;
    const frame = requestAnimationFrame(() => scrollCaretIntoView());
    return () => cancelAnimationFrame(frame);
  }, [draft]);

  const dragStartWidth = useRef(COMPOSER_WIDTH);
  const preferredWidthRef = useRef(preferredWidth);
  preferredWidthRef.current = preferredWidth;
  const viewportWidthRef = useRef(viewport.width);
  viewportWidthRef.current = viewport.width;
  const lastDraggedWidth = useRef<number | null>(null);
  const pendingDragWidth = useRef<number | null>(null);
  const dragRaf = useRef<number | null>(null);
  const onSaveWidthRef = useRef(onSaveWidth);
  onSaveWidthRef.current = onSaveWidth;

  const onTrayLayout = useCallback((event: {nativeEvent: {layout: {width: number}}}) => {
    const next = Math.round(event.nativeEvent.layout.width);
    if (next <= 0 || next === trayWidthRef.current) return;
    trayWidthRef.current = next;
    const canResize = Math.min(MAX_COMPOSER_WIDTH, Math.max(MIN_COMPOSER_WIDTH, next - 2 * side - 4)) > MIN_COMPOSER_WIDTH + 20;
    setWideEnoughToResizeX(prev => (prev === canResize ? prev : canResize));
  }, []);

  const onBoxLayout = useCallback((event: {nativeEvent: {layout: {width: number}}}) => {
    const next = Math.round(event.nativeEvent.layout.width);
    if (next <= 0) return;
    boxWidthRef.current = next;
    if (web) setWebBoxWidth(prev => (prev === next ? prev : next));
  }, []);

  useHoverCursor('col-resize', sideHovered !== null);
  useEffect(() => () => {
    lockDragCursor(null);
    if (dragRaf.current !== null) cancelAnimationFrame(dragRaf.current);
    dictationSessionRef.current++;
    stopDictationRef.current?.();
    stopDictationRef.current = null;
  }, []);

  const makeSidePan = (dragSide: 'left' | 'right') => {
    const flushDrag = () => {
      dragRaf.current = null;
      const target = pendingDragWidth.current;
      if (target !== null) setUserWidth(prev => (prev === target ? prev : target));
    };
    const finish = () => {
      if (dragRaf.current !== null) {
        cancelAnimationFrame(dragRaf.current);
        flushDrag();
      }
      pendingDragWidth.current = null;
      setResizingX(null);
      lockDragCursor(null);
      if (lastDraggedWidth.current !== null) onSaveWidthRef.current?.(lastDraggedWidth.current);
    };
    return PanResponder.create({
      onStartShouldSetPanResponder: () => true,
      onMoveShouldSetPanResponder: (_, g) => Math.abs(g.dx) > 2,
      onPanResponderTerminationRequest: () => false,
      onPanResponderGrant: () => {
        const start = boxWidthRef.current > 0 ? boxWidthRef.current : preferredWidthRef.current;
        dragStartWidth.current = start;
        lastDraggedWidth.current = start;
        pendingDragWidth.current = start;
        setResizingX(dragSide);
        lockDragCursor('col-resize');
      },
      onPanResponderMove: (_, g) => {
        // The box stays centred, so it grows on both sides at once.
        const available = trayWidthRef.current || viewportWidthRef.current;
        const maxDrag = Math.min(MAX_COMPOSER_WIDTH, Math.max(MIN_COMPOSER_WIDTH, available - 2 * side - 4));
        const delta = dragSide === 'right' ? g.dx * 2 : -g.dx * 2;
        const next = Math.round(Math.max(MIN_COMPOSER_WIDTH, Math.min(maxDrag, dragStartWidth.current + delta)));
        if (next === pendingDragWidth.current) return;
        pendingDragWidth.current = next;
        lastDraggedWidth.current = next;
        if (dragRaf.current === null) {
          dragRaf.current = requestAnimationFrame(flushDrag);
        }
      },
      onPanResponderRelease: finish,
      onPanResponderTerminate: finish,
    });
  };
  const panLeft = useMemo(() => makeSidePan('left'), []);
  const panRight = useMemo(() => makeSidePan('right'), []);

  // The composer is drawn afresh for each workstream (its `key`) and starts from that workstream's draft.
  useEffect(() => { keepDraft(workstream.id, draft); }, [workstream.id, draft]);
  useEffect(() => () => { void flushDrafts(workstream.id); }, [workstream.id]);
  useEffect(() => { onTeamEditor?.(!!teamAnchor || !!plusAnchor || contextOpen || !!previewImageUri); }, [teamAnchor, plusAnchor, contextOpen, previewImageUri, onTeamEditor]);
  useEffect(() => () => onTeamEditor?.(false), [onTeamEditor]);
  const closeTeam = useCallback(() => {
    teamMeasureRef.current++;
    setTeamAnchor(null);
    onClearTeamError?.();
  }, [onClearTeamError]);
  const openTeam = useCallback(() => {
    plusMeasureRef.current++;
    setPlusAnchor(null);
    const token = ++teamMeasureRef.current;
    measure(pill).then(rect => {
      if (teamMeasureRef.current === token) setTeamAnchor(rect);
    });
  }, []);
  const toggleTeam = useCallback(() => {
    if (teamAnchor) closeTeam();
    else openTeam();
  }, [teamAnchor, closeTeam, openTeam]);
  useImperativeHandle(ref, () => ({
    focus: () => input.current?.focus(),
    toggleTeam,
  }), [toggleTeam]);

  useEffect(() => {
    if (!autoFocus) return;
    const frame = requestAnimationFrame(() => input.current?.focus());
    return () => cancelAnimationFrame(frame);
  }, []);

  const applyCursor = (cursor: number) => {
    caretRef.current = cursor;
    selectionRef.current = {start: cursor, end: cursor};
    if (web) {
      pendingWebCursorRef.current = cursor;
    } else {
      setSelection({start: cursor, end: cursor});
    }
  };

  const insertNewline = () => {
    const prev = draftRef.current;
    const start = Math.max(0, Math.min(prev.length, selectionRef.current.start));
    const end = Math.max(start, Math.min(prev.length, selectionRef.current.end));
    const nl = windows ? '\r' : '\n';
    const base = start === end ? prev : prev.slice(0, start) + prev.slice(end);
    const rawNext = prev.slice(0, start) + nl + prev.slice(end);
    const edited = continueMarkdownList(base, rawNext, start);
    const nextText = edited ? edited.text : rawNext;
    const nextCursor = edited ? edited.cursor : start + 1;
    if (dictating) {
      dictationBaseRef.current = nextText;
      dictationFinalRef.current = '';
      dictationInterimRef.current = '';
    }
    draftRef.current = nextText;
    caretRef.current = nextCursor;
    selectionRef.current = {start: nextCursor, end: nextCursor};
    pendingCaretScrollRef.current = true;
    if (web) pendingWebScrollRef.current = true;
    setDraft(nextText);
    if (nextCursor !== nextText.length || web) applyCursor(nextCursor);
  };

  const stopDictation = useCallback(() => {
    dictationSessionRef.current++;
    stopDictationRef.current?.();
    stopDictationRef.current = null;
    setDictating(false);
  }, []);

  const change = (text: string) => {
    if (sent.current) {
      sent.current = false;
      if (!text.trim()) {
        draftRef.current = '';
        setDraft('');
        return;
      }
    }
    if (dictating) {
      dictationBaseRef.current = text;
      dictationFinalRef.current = '';
      dictationInterimRef.current = '';
    }
    const prev = draftRef.current;
    const edited = continueMarkdownList(prev, text, caretRef.current);
    if (edited) {
      draftRef.current = edited.text;
      caretRef.current = edited.cursor;
      selectionRef.current = {start: edited.cursor, end: edited.cursor};
      pendingCaretScrollRef.current = true;
      if (web) pendingWebScrollRef.current = true;
      setDraft(edited.text);
      if (edited.cursor !== edited.text.length || web) applyCursor(edited.cursor);
      return;
    }
    draftRef.current = text;
    // Keep caret/selection refs synchronized immediately during fast typing so an immediate Shift+Enter splits at the true caret.
    const sel = selectionRef.current;
    if (sel.start === sel.end) {
      const delta = text.length - prev.length;
      if (sel.start === prev.length && delta >= 0 && text.startsWith(prev)) {
        const end = text.length;
        caretRef.current = end;
        selectionRef.current = {start: end, end};
      } else {
        const nextPos = Math.max(0, Math.min(text.length, sel.start + delta));
        caretRef.current = nextPos;
        selectionRef.current = {start: nextPos, end: nextPos};
      }
    } else if (text.length < sel.end) {
      const clamped = Math.min(text.length, sel.start);
      caretRef.current = clamped;
      selectionRef.current = {start: clamped, end: clamped};
    }
    setDraft(text);
  };

  const appendImages = useCallback((added: ImageAttachment[]) => {
    if (!added.length) return;
    setImages(prev => [...prev, ...added.map(img => ({...img, id: ++nextImageId.current}))]);
  }, []);

  const removeImage = useCallback((id: number) => {
    setImages(prev => prev.filter(item => item.id !== id));
  }, []);

  const handleNativePaste = useCallback((event: {nativeEvent: {dataTransfer: {files: {type: string; uri: string}[]}}}) => {
    const files = event.nativeEvent?.dataTransfer?.files ?? [];
    const pasted = files.filter(isImagePasteFile).map(file => ({
      uri: file.uri,
      mediaType: file.type?.startsWith('image/') ? file.type : undefined,
    }));
    if (pasted.length) appendImages(pasted);
  }, [appendImages]);

  // On Windows the host hands over a pasted picture: it goes to the message box the caret is in.
  useEffect(() => onPastedImages(pasted => { if (input.current?.isFocused()) appendImages(pasted); }), [appendImages]);

  useEffect(() => {
    if (!web) return;
    const node = input.current as unknown as {
      addEventListener?: (type: string, listener: (e: Event) => void) => void;
      removeEventListener?: (type: string, listener: (e: Event) => void) => void;
    } | null;
    if (!node?.addEventListener || !node?.removeEventListener) return;
    const onDomPaste = (raw: Event) => {
      const event = raw as unknown as {
        clipboardData?: {items?: ArrayLike<{kind?: string; type?: string; getAsFile?: () => File | null}>; files?: ArrayLike<File>};
        preventDefault?: () => void;
      };
      const data = event.clipboardData;
      if (!data) return;
      const files: File[] = [];
      if (data.items) {
        for (let i = 0; i < data.items.length; i++) {
          const item = data.items[i];
          if (item?.kind === 'file' && item.type?.startsWith('image/')) {
            const file = item.getAsFile?.();
            if (file) files.push(file);
          }
        }
      } else if (data.files) {
        for (let i = 0; i < data.files.length; i++) {
          const file = data.files[i];
          if (file?.type?.startsWith('image/')) files.push(file);
        }
      }
      if (!files.length) return;
      event.preventDefault?.();
      files.forEach(file => {
        const reader = new FileReader();
        reader.onload = () => {
          if (typeof reader.result === 'string') {
            appendImages([{uri: reader.result, mediaType: file.type || undefined}]);
          }
        };
        reader.readAsDataURL(file);
      });
    };
    node.addEventListener('paste', onDomPaste);
    return () => node.removeEventListener?.('paste', onDomPaste);
  }, [appendImages]);

  const send = () => {
    const body = draftRef.current.replace(/\r\n?/g, '\n').trim();
    const attached = imagesRef.current.map(({uri, mediaType}) => (mediaType ? {uri, mediaType} : {uri}));
    if (!body && attached.length === 0) return;
    stopDictation();
    sent.current = true;
    draftRef.current = '';
    caretRef.current = 0;
    selectionRef.current = {start: 0, end: 0};
    pendingWebCursorRef.current = null;
    imagesRef.current = [];
    setSelection(undefined);
    markDraftCleared(workstream.id);
    setDraft('');
    setImages([]);
    setHeight(MIN_HEIGHT);
    onSend(body, attached.length ? attached : undefined);
    setTimeout(() => { sent.current = false; }, 100);
  };

  const insertPath = useCallback((relative: string) => {
    setDraft(text => {
      const next = `${text}${text && !/\s$/.test(text) ? ' ' : ''}\`${relative}\` `;
      draftRef.current = next;
      caretRef.current = next.length;
      return next;
    });
    requestAnimationFrame(() => input.current?.focus());
  }, []);

  // While the draft is only an unfinished @name or /name, what it could be is offered over the box: on Direct a command
  // for `/`, and for `@` the models of the connected CLIs while nobody works; the subagents at work for `@` otherwise.
  // A model is offered at an effort, and at each of its efforts once a name is typed after `@`.
  const naming = NAMING.exec(draft);
  const named = naming?.[1];
  const leadSeat = teamChoice(workstream.team).lead;
  const onDirect = teamMode(workstream.team) === 'direct';
  const switching = onDirect && !workstream.working;
  const offered = useMemo<Offer[]>(() => {
    if (named === undefined) {
      return onDirect ? commandsFor(draft).map(command => ({kind: 'command' as const, key: command.name, command})) : [];
    }
    if (switching) {
      return modelOffers(modelPicks(leadSeat, providers, efforts), named)
        .map(model => ({kind: 'model' as const, key: `${model.provider} ${model.model} ${model.effort}`, model}));
    }
    return mentions?.length ? mentionsFor(mentions, named).map(mention => ({kind: 'subagent' as const, key: mention.handle, mention})) : [];
  }, [draft, named, onDirect, switching, leadSeat.provider, leadSeat.model, leadSeat.effort, providers, efforts, mentions]);
  const offering = offered.length > 0 && !mentionsClosed;
  const picked = Math.min(mentionPicked, offered.length - 1);
  // A menu closed with Esc or a click outside comes back as soon as the name is typed on.
  useEffect(() => {
    setMentionsClosed(false);
  }, [draft]);
  // The arrows start from the first offer, or among one model's efforts from the one Enter would have taken anyway.
  useEffect(() => {
    setMentionPicked(Math.max(0, offered.findIndex(offer => offer.kind === 'model' && offer.model.preferred)));
  }, [named, offered[0]?.kind]);
  useEffect(() => {
    if (!offering) { setMentionAnchor(null); setMentionPicked(0); return; }
    let open = true;
    measure(box).then(rect => { if (open) setMentionAnchor(rect); });
    return () => { open = false; };
  }, [offering]);
  const closeMentions = useCallback(() => setMentionsClosed(true), []);
  const write = (next: string) => {
    draftRef.current = next;
    caretRef.current = next.length;
    selectionRef.current = {start: next.length, end: next.length};
    setDraft(next);
    requestAnimationFrame(() => input.current?.focus());
  };
  /** A subagent's handle or a command is written into the box to go on from; a model is switched to, at the effort
   * its row names, and the box is empty again. */
  const take = (offer: Offer) => {
    if (offer.kind === 'subagent') return write(`@${offer.mention.handle} `);
    if (offer.kind === 'command') return write(`${offer.command.name} `);
    if (!offer.model.current) {
      const {provider, model, effort} = offer.model;
      onSetTeam({...teamChoice(workstream.team), lead: {provider, model, effort}});
    }
    write('');
  };

  const insertAction = useCallback((name: string) => {
    const slug = name.replace(/^\/+/, '');
    setDraft(text => {
      const next = `${text}${text && !/\s$/.test(text) ? ' ' : ''}/${slug} `;
      draftRef.current = next;
      caretRef.current = next.length;
      return next;
    });
    requestAnimationFrame(() => input.current?.focus());
  }, []);

  const toggleDictation = () => {
    input.current?.focus();
    if (!web) {
      startNativeDictation();
      return;
    }
    if (dictating) {
      stopDictation();
      return;
    }
    const session = ++dictationSessionRef.current;
    dictationBaseRef.current = draftRef.current;
    dictationFinalRef.current = '';
    dictationInterimRef.current = '';
    const syncSpeech = () => {
      if (dictationSessionRef.current !== session) return;
      const spoken = joinSpeech(dictationFinalRef.current, dictationInterimRef.current);
      const next = joinSpeech(dictationBaseRef.current, spoken);
      draftRef.current = next;
      caretRef.current = next.length;
      setDraft(next);
    };
    const stop = startWebDictation({
      onTranscript: text => {
        if (dictationSessionRef.current !== session) return;
        dictationFinalRef.current = joinSpeech(dictationFinalRef.current, text);
        syncSpeech();
      },
      onInterim: text => {
        if (dictationSessionRef.current !== session) return;
        dictationInterimRef.current = text;
        syncSpeech();
      },
      onEnd: () => {
        if (dictationSessionRef.current !== session) return;
        stopDictationRef.current = null;
        setDictating(false);
      },
      onError: () => {
        if (dictationSessionRef.current !== session) return;
        stopDictationRef.current = null;
        setDictating(false);
      },
    });
    if (stop) {
      stopDictationRef.current = stop;
      setDictating(true);
    }
  };

  /** Returns true for a key it used. */
  const onKey = ({key, shift, mod}: KeyInfo): boolean => {
    if (offering) {
      if (key === 'ArrowDown' || key === 'ArrowUp') {
        setMentionPicked((picked + (key === 'ArrowDown' ? 1 : offered.length - 1)) % offered.length);
        return true;
      }
      if (key === 'Tab' || (key === 'Enter' && !shift && !mod)) { take(offered[picked]); return true; }
    }
    if (key === 'Enter') {
      if (sendWithEnter ? !shift && !mod : mod) { send(); return true; }
      if (!mod && (sendWithEnter ? shift : true)) { insertNewline(); return true; }
    }
    if (key === 'Escape') return pressEscape();
    return false;
  };
  const onKeyPress = (event: NativeSyntheticEvent<TextInputKeyPressEventData>) => {
    if (desktop) return;
    if (onKey(pressedKey(event as unknown as {nativeEvent: {key: string; shiftKey?: boolean}}))) event.preventDefault();
  };
  const wantedKeys: WantedKey[] = sendWithEnter
    ? ['Escape', 'Enter', {key: 'Enter', shift: true}]
    : ['Escape', {key: 'Enter', mod: true}, 'Enter', {key: 'Enter', shift: true}];
  // The keys that choose what is offered are the field's own again once nothing is.
  const desktopKeys = desktop ? keyProps(offering ? [...wantedKeys, 'ArrowUp', 'ArrowDown', 'Tab'] : wantedKeys, onKey) : {};

  const closePlus = useCallback(() => { plusMeasureRef.current++; setPlusAnchor(null); }, []);
  const openPlus = () => {
    closeTeam();
    if (plusAnchor) { closePlus(); return; }
    onEnsureLeadActions?.();
    const token = ++plusMeasureRef.current;
    measure(plus).then(rect => {
      if (plusMeasureRef.current === token) setPlusAnchor(rect);
    });
  };
  const pickFiles = useCallback(() => onPickFile(insertPath), [onPickFile, insertPath]);
  const pickFolder = useCallback(() => (onPickFolder ?? onPickFile)(insertPath), [onPickFolder, onPickFile, insertPath]);

  const leadAgent = workstream.team.agents.find(agent => agent.role === 'lead') ?? workstream.team.agents[0];
  const leadName = leadAgent ? agentModelName(leadAgent, providers) : 'Lead';
  const mode = teamMode(workstream.team);
  const isDirect = mode === 'direct';
  // On Direct there is one agent and no team to name: the button says which model it is.
  const modeLabel = mode === 'direct' ? leadName : mode === 'auto' ? 'Auto' : 'Custom';
  const dictateAvailable = canDictate();
  const micTip = dictateAvailable ? (dictating ? 'Stop dictation' : 'Dictate') : 'Dictation is unavailable in this browser';
  const working = workstream.working;
  const empty = !draft.trim() && images.length === 0;

  return <View style={[styles.wrap, {paddingHorizontal: side}]} onLayout={onTrayLayout}>
    <View ref={box} onLayout={onBoxLayout} style={[styles.box, {width: '100%', maxWidth: preferredWidth}, (focused || !!resizingX) && {borderColor: colors.muted}]} collapsable={false}>
      {wideEnoughToResizeX && <View {...panLeft.panHandlers} {...hoverProps(over => setSideHovered(over ? 'left' : current => (current === 'left' ? null : current)))}
        accessibilityLabel="Resize message box width" style={[styles.sideStrip, styles.sideLeft, cursorStyle('col-resize')]}>
        <SideGrip active={sideHovered === 'left' || resizingX === 'left'} />
      </View>}
      {wideEnoughToResizeX && <View {...panRight.panHandlers} {...hoverProps(over => setSideHovered(over ? 'right' : current => (current === 'right' ? null : current)))}
        accessibilityLabel="Resize message box width" style={[styles.sideStrip, styles.sideRight, cursorStyle('col-resize')]}>
        <SideGrip active={sideHovered === 'right' || resizingX === 'right'} />
      </View>}
      {images.length > 0 && (
        <View style={styles.thumbs}>
          {images.map(item => <ComposerThumb key={item.id} uri={item.uri} onPreview={setPreviewImageUri} onRemove={() => removeImage(item.id)} />)}
        </View>
      )}
      <TextInput ref={input} multiline {...noFocusRing} value={draft} onChangeText={change} placeholder={isDirect ? `Message ${leadName}…` : 'Message the lead…'}
        placeholderTextColor={colors.placeholder} selectionColor={windows ? undefined : colors.selection}
        accessibilityLabel={isDirect ? `Message ${leadName}` : 'Message to the lead'}
        selection={selection}
        onSelectionChange={event => {
          selectionRef.current = event.nativeEvent.selection;
          caretRef.current = event.nativeEvent.selection.end;
          if (selection) setSelection(undefined);
        }}
        onFocus={() => { setFocused(true); onFocus?.(); }} onBlur={() => setFocused(false)}
        onKeyPress={onKeyPress} {...desktopKeys}
        {...(macos ? {pastedTypes: MACOS_PASTED_TYPES, onPaste: handleNativePaste} : {})}
        scrollEnabled={desktop || shownHeight >= MAX_HEIGHT}
        style={[styles.text, styles.input, desktop ? styles.inputDesktop : {height: shownHeight}]} />
      <View style={styles.row}>
        <View ref={plus} collapsable={false}>
          <Tip text="Add files, folder, or actions">
            <Hoverable accessibilityRole="button" accessibilityLabel="Add files, folder, or actions" accessibilityState={{expanded: !!plusAnchor}}
              hitSlop={6} onPress={openPlus} onHoverIn={() => setPlusHovered(true)} onHoverOut={() => setPlusHovered(false)}
              style={({pressed}) => [styles.plus, pressed && {opacity: 0.65}]}>
              <CircleFill size={28} fill={plusHovered || plusAnchor ? colors.fill : 'transparent'}>
                <Icon name="plus" color={colors.muted} size={17} stroke={1.6} />
              </CircleFill>
            </Hoverable>
          </Tip>
        </View>
        <View ref={pill} collapsable={false} style={styles.teamTip}>
          <Tip text={tips.team} style={styles.teamTip}>
            <Hoverable accessibilityRole="button" accessibilityLabel={isDirect ? `${modeLabel}. Choose model` : `${modeLabel}. Edit team`} accessibilityState={{expanded: !!teamAnchor}}
              onPress={toggleTeam}
              style={({hovered, pressed}) => [styles.team, (hovered || pressed || teamAnchor) && {backgroundColor: colors.menuSelected}, pressed && {opacity: 0.8}]}>
              <AvatarStack providers={teamPillProviders(workstream.team)} ring={teamAnchor ? colors.menuSelected : colors.fill} />
              <Text selectable={false} numberOfLines={1} style={styles.teamText}>{modeLabel}</Text>
              <Icon name="chevronDown" color={colors.secondary} size={13} stroke={2} />
            </Hoverable>
          </Tip>
        </View>
        <View style={styles.spacer} />
        {ring && leadContext && onCompact && onNewSession && (
          <ContextRing context={leadContext} leadName={leadName} direct={isDirect} working={working}
            onCompact={onCompact} onNewSession={onNewSession} onOpenChange={setContextOpen} />
        )}
        <Tip text={micTip}>
          <Hoverable accessibilityRole="button"
            accessibilityLabel={dictating ? 'Stop dictation' : dictateAvailable ? 'Dictate' : 'Dictation is unavailable in this browser'}
            accessibilityState={{disabled: !dictateAvailable, selected: dictating}} disabled={!dictateAvailable} hitSlop={6}
            onPress={toggleDictation} onHoverIn={() => setMicHovered(true)} onHoverOut={() => setMicHovered(false)}
            style={({pressed}) => [styles.mic, !dictateAvailable && styles.micDisabled, pressed && dictateAvailable && {opacity: 0.72}]}>
            <DictateGlyph active={dictating} hovered={micHovered} available={dictateAvailable} />
          </Hoverable>
        </Tip>
        {working ? (
          empty ? (
            <Tip text={tips.stop}>
              <Hoverable accessibilityRole="button" accessibilityLabel={isDirect ? `Stop ${leadName}` : 'Stop the team'} hitSlop={6} onPress={onStop}
                style={({hovered, pressed}) => [styles.send, hovered && {opacity: 0.88}, pressed && {opacity: 0.72}]}>
                <CircleFill size={28} fill={colors.ink}>
                  <View style={styles.stopSquare} />
                </CircleFill>
              </Hoverable>
            </Tip>
          ) : (
            <>
              <Tip text={tips.stop}>
                <Hoverable accessibilityRole="button" accessibilityLabel={isDirect ? `Stop ${leadName}` : 'Stop the team'} hitSlop={6} onPress={onStop}
                  style={({hovered, pressed}) => [styles.send, hovered && {opacity: 0.88}, pressed && {opacity: 0.72}]}>
                  <CircleFill size={28} fill={colors.fill}>
                    <View style={styles.stopSquareMuted} />
                  </CircleFill>
                </Hoverable>
              </Tip>
              <Tip text={tips.send}>
                <Hoverable accessibilityRole="button" accessibilityLabel={isDirect ? `Send to ${leadName}` : 'Send to lead'} hitSlop={6} onPress={send}
                  style={({hovered, pressed}) => [styles.send, hovered && {opacity: 0.88}, pressed && {opacity: 0.72}]}>
                  <CircleFill size={28} fill={colors.ink}>
                    <Icon name="arrowUp" color={colors.onInk} size={15} stroke={2.2} />
                  </CircleFill>
                </Hoverable>
              </Tip>
            </>
          )
        ) : (
          <Tip text={tips.send}>
            <Hoverable accessibilityRole="button" accessibilityLabel="Send" accessibilityState={{disabled: empty}} disabled={empty} hitSlop={6} onPress={send}
              style={({hovered, pressed}) => [styles.send, empty && styles.sendDisabled, hovered && !empty && {opacity: 0.88}, pressed && !empty && {opacity: 0.72}]}>
              <CircleFill size={28} fill={colors.ink}>
                <Icon name="arrowUp" color={colors.onInk} size={15} stroke={2.2} />
              </CircleFill>
            </Hoverable>
          </Tip>
        )}
      </View>
    </View>
    {previewImageUri && <ImageLightbox uri={previewImageUri} onClose={closeImagePreview} />}
    {plusAnchor && <PlusMenu anchor={plusAnchor} leadName={leadName} actions={leadActions ?? []}
      onPickFiles={pickFiles} onPickFolder={pickFolder} onPickAction={insertAction} onClose={closePlus} />}
    {offering && mentionAnchor && <OfferMenu anchor={mentionAnchor} offers={offered} picked={picked} onPick={take} onClose={closeMentions} />}
    {teamAnchor && <TeamEditor anchor={teamAnchor} team={workstream.pendingTeam ?? workstream.team} providers={providers} working={working} error={teamError}
      expert={expert} onChange={onSetTeam} onClose={closeTeam} />}
  </View>;
}));

const useStyles = themed(colors => StyleSheet.create({
  wrap: {paddingTop: 6, paddingBottom: 14, backgroundColor: 'transparent'},
  box: {alignSelf: 'center', backgroundColor: colors.composer, borderRadius: 16,
    paddingTop: 12, borderWidth: 1, borderColor: colors.inputBorder,
    shadowColor: colors.shadow, shadowOpacity: 0.08, shadowRadius: 10, shadowOffset: {width: 0, height: 3}},
  sideStrip: {position: 'absolute', top: 10, bottom: 10, width: 10, alignItems: 'center', justifyContent: 'center', zIndex: 3},
  sideLeft: {left: -5},
  sideRight: {right: -5},
  sideGrip: {width: 3, height: 24, borderRadius: 1.5, backgroundColor: colors.muted},
  text: {fontSize: 15, lineHeight: LINE, color: colors.text},
  thumbs: {flexDirection: 'row', flexWrap: 'wrap', gap: 8, marginHorizontal: 12, marginBottom: 8},
  thumbWrap: {width: 56, height: 56, position: 'relative'},
  thumbPress: {borderRadius: 8},
  thumb: {width: 56, height: 56, borderRadius: 8, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, backgroundColor: colors.fill},
  thumbRemove: {position: 'absolute', top: -5, right: -5, width: 18, height: 18, borderRadius: 9, alignItems: 'center', justifyContent: 'center', zIndex: 2},
  input: {marginTop: 0, marginHorizontal: 12, paddingTop: 2, paddingBottom: 2, paddingHorizontal: 0, textAlignVertical: 'top',
    backgroundColor: 'transparent', borderWidth: 0},
  inputDesktop: {minHeight: MIN_HEIGHT, maxHeight: MAX_HEIGHT},
  row: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 28, marginTop: 10, marginBottom: 8, paddingHorizontal: 10},
  plus: {width: 28, height: 28, alignItems: 'center', justifyContent: 'center'},
  team: {flexDirection: 'row', alignItems: 'center', gap: 7, height: 28, borderRadius: 14, paddingLeft: 3, paddingRight: 10, backgroundColor: colors.fill, flexShrink: 1},
  teamText: {fontSize: 14, color: colors.text, flexShrink: 1},
  teamTip: {flexShrink: 1, minWidth: 0},
  spacer: {flex: 1, minWidth: 0},
  mic: {width: 28, height: 28, alignItems: 'center', justifyContent: 'center'},
  micDisabled: {opacity: 0.45},
  send: {width: 28, height: 28, alignItems: 'center', justifyContent: 'center'},
  sendDisabled: {opacity: 0.35},
  stopSquare: {width: 9, height: 9, borderRadius: 2, backgroundColor: colors.onInk},
  stopSquareMuted: {width: 9, height: 9, borderRadius: 2, backgroundColor: colors.text},
  plusMenu: {paddingVertical: 6},
  mention: {height: 29, marginHorizontal: 8, borderRadius: 6, flexDirection: 'row', alignItems: 'center', gap: 8, paddingHorizontal: 8},
  mentionName: {flexShrink: 1, fontSize: 15, color: colors.text},
  mentionNumber: {fontSize: 13, color: colors.muted},
  offers: {maxHeight: OFFER_ROW * OFFER_ROWS},
  menuRight: {flexDirection: 'row', alignItems: 'center', gap: 4},
  menuCount: {fontSize: 12, color: colors.muted, fontVariant: ['tabular-nums']},
  actionsHeader: {flexDirection: 'row', alignItems: 'center', gap: 6, height: 30, marginHorizontal: 8, paddingHorizontal: 6, borderRadius: 6},
  actionsTitle: {fontSize: 14, fontWeight: '500', color: colors.text},
  actionsLead: {flex: 1, fontSize: 12.5, color: colors.muted, textAlign: 'right'},
  actionsSearch: {flexDirection: 'row', alignItems: 'center', height: 30, marginHorizontal: 8, marginBottom: 6, borderRadius: 7, backgroundColor: colors.menuField, paddingHorizontal: 8},
  actionsSearchInput: {flex: 1, minWidth: 0, fontSize: 13.5, color: colors.text, height: macos ? 18 : 22, paddingVertical: 0, paddingHorizontal: 0, backgroundColor: 'transparent', borderWidth: 0},
  actionsList: {maxHeight: 240},
  actionRow: {marginHorizontal: 8, paddingHorizontal: 8, paddingVertical: 6, borderRadius: 6},
  actionHead: {flexDirection: 'row', alignItems: 'center', gap: 6},
  actionName: {fontSize: 13.5, fontWeight: '600', color: colors.text, flexShrink: 1},
  actionTag: {fontSize: 11, color: colors.tagText, backgroundColor: colors.tag, paddingHorizontal: 5, paddingVertical: 1, borderRadius: 4, overflow: 'hidden', flexShrink: 1},
  actionDesc: {fontSize: 12, color: colors.muted, marginTop: 2},
  actionsEmpty: {fontSize: 12.5, color: colors.muted, paddingHorizontal: 14, paddingVertical: 10},
}));
