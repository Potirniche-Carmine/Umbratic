import React, {forwardRef, memo, useCallback, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {Animated, Easing, Image, PanResponder, ScrollView, StyleSheet, Text, TextInput, View, type NativeSyntheticEvent, type TextInputKeyPressEventData} from 'react-native';
import {Avatar, CircleFill} from './Avatar';
import {themed, useTheme} from './theme';
import {pressEscape, useEscape} from './escape';
import {canDictate, cursorStyle, desktop, fileUri, hoverProps, keyProps, lockDragCursor, macos, noFocusRing, onPastedImages, onWindowBlur, pressedKey, scrollCaretIntoView, secondaryProps, startDictation, useCursorOver, useHoverCursor, web, windows, type KeyInfo, type WantedKey} from './host';
import {Hoverable, Tip} from './controls';
import {Icon} from './Icon';
import {ImageContextMenu, ImageLightbox, openImageContextMenu} from './ImageLightbox';
import {draftImagesOf, draftOf, flushDrafts, keepDraft, keepDraftImages, loadDraftImages, markDraftCleared} from './drafts';
import {continueMarkdownList} from './listEdit';
import {MenuRow, MenuRule, Popover, PopoverSheet, isControlClick, measure, type Rect} from './Menu';
import {EASE_OUT, NATIVE_DRIVER, useReducedMotion} from './motion';
import {Portal, useViewport} from './Portal';
import type {Access, Connector, ImageAttachment, ProviderId, Skill} from './protocol';
import {ACCESS, mentionsFor, type Mention} from './team';

export const COMPOSER_WIDTH = 860;
const MIN_COMPOSER_WIDTH = 440;
const MAX_COMPOSER_WIDTH = 1200;
const LINE = 22;
/** Two lines at rest, so a short prompt never resizes the box. */
const MIN_HEIGHT = LINE * 2 + 4;
const MAX_LINES = 8;
const MAX_HEIGHT = LINE * MAX_LINES + 4;
/** Between + and the text beside it. */
const PLUS_GAP = 6;
/** What + takes from the text's width: its box's left padding, itself and the gap after it. */
const PLUS_ROOM = 10 + 28 + PLUS_GAP;

/** What the shortcuts do to the composer from outside it. */
export type ComposerHandle = {focus: () => void};

export type ComposerProps = {
  channelId: string; working: boolean; sendWithEnter: boolean;
  /** Who a DM's messages go to: its model's name. Absent in a channel, where they go to the lead. */
  agentName?: string;
  /** Focus the message field when this channel opens. */
  autoFocus?: boolean;
  /** Tooltips, with the shortcuts as they are now. `alternate` is the chord that sends the other way while the team
   * works (queued instead of steering, or the reverse). */
  tips: {send: string; stop: string; alternate?: string};
  /** Settings › Queue messages: what is sent while the team works waits for the run's answer instead of steering it. */
  queueMessages: boolean;
  /** `queue`, only while the team works: this one message is queued (true) or steers the run (false). */
  onSend: (body: string, images?: ImageAttachment[], options?: {queue?: boolean}) => void; onStop: () => void;
  /** What agents may do unattended, shown and changed at the foot of the box. */
  access: Access;
  onAccess: (access: Access) => void;
  /** The lead CLI's MCP connectors, offered by `@` with its subagents and skills. */
  connectors?: Connector[];
  /** Opens the folder browser on files; `insert` puts the chosen path in the draft. */
  onPickFile: (insert: (relative: string) => void) => void;
  /** Opens the folder browser on folders; `insert` puts the chosen path in the draft. */
  onPickFolder?: (insert: (relative: string) => void) => void;
  /** The subagents at work: `@` offers them, and what opens with one's handle is written to it. */
  mentions?: Mention[];
  /** Enabled skills and slash commands of the lead's provider, shown under `+ -> Actions`. */
  leadActions?: Skill[];
  /** Lazily loads lead actions if background preloading has not cached the lead CLI yet. */
  onEnsureLeadActions?: () => void;
  /** Persisted horizontal width from Settings, if the person dragged the sides. */
  savedWidth?: number | null;
  /** Called on drag release to persist the chosen horizontal width in SQLite Settings. */
  onSaveWidth?: (width: number) => void;
  /** A menu or a picture over the composer opened or closed: while one is open, shortcuts are held. */
  onHeld?: (open: boolean) => void;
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
  return <View>
    {active ? (
      <CircleFill size={28} fill={colors.ink}>
        <Animated.View style={{opacity: pulse}}>
          <Icon name="mic" color={colors.onInk} size={17} stroke={1.6} />
        </Animated.View>
      </CircleFill>
    ) : (
      <CircleFill size={28} fill={hovered && available ? colors.fill : 'transparent'}>
        <Icon name={available ? 'mic' : 'micOff'} color={available ? (hovered ? colors.text : colors.secondary) : colors.faint} size={17} stroke={1.6} />
      </CircleFill>
    )}
  </View>;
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
          <Icon name="chevronRight" color={colors.secondary} size={15} stroke={1.8} />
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
        <Icon name="search" color={colors.secondary} size={15} />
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

/** What an `@token` may hold: a model's name can have a dot in it, a skill a colon or a slash. */
const TOKEN_CHAR = /[\p{L}\p{N}_.:/-]/u;

/** The unfinished `@token` the caret is in or at the end of (at the start of the draft or after a space), or null. */
function tokenAt(text: string, caret: number): {start: number; end: number; query: string} | null {
  if (caret < 0 || caret > text.length) return null;
  let at = caret;
  while (at > 0 && TOKEN_CHAR.test(text[at - 1])) at--;
  if (at === 0 || text[at - 1] !== '@') return null;
  const start = at - 1;
  if (start > 0 && !/\s/.test(text[start - 1])) return null;
  let end = caret;
  while (end < text.length && TOKEN_CHAR.test(text[end])) end++;
  return {start, end, query: text.slice(at, caret)};
}

/** What `@` offers over the message box: a subagent at work to write to, one of the lead CLI's skills or commands,
 * or one of its connectors. */
type Offer =
  | {kind: 'subagent'; key: string; mention: Mention}
  | {kind: 'skill'; key: string; skill: Skill}
  | {kind: 'connector'; key: string; connector: Connector};

const SECTIONS: {kind: Offer['kind']; title: string}[] = [
  {kind: 'subagent', title: 'Subagents'}, {kind: 'skill', title: 'Skills'}, {kind: 'connector', title: 'Connectors'},
];

const OFFER_ROW = 29;
const OFFER_HEAD = 26;
const OFFER_ROWS = 9;
const OFFER_WIDTH = 340;

function matches(needle: string, ...fields: (string | null | undefined)[]): boolean {
  return !needle || fields.some(field => !!field && field.toLowerCase().includes(needle));
}

/** Everything `@query` could be, section by section. */
function offersFor(query: string, mentions: Mention[] | undefined, skills: Skill[] | undefined, connectors: Connector[] | undefined): Offer[] {
  const needle = query.toLowerCase();
  const seen = new Set<string>();
  return [
    ...(mentions?.length ? mentionsFor(mentions, query) : []).map(mention => ({kind: 'subagent' as const, key: `subagent:${mention.handle}`, mention})),
    ...(skills ?? []).filter(skill => matches(needle, skill.name.replace(/^\/+/, ''), skill.description, skill.from)).flatMap(skill => {
      const key = `skill:${skill.name.replace(/^\/+/, '')}`;
      if (seen.has(key)) return [];
      seen.add(key);
      return [{kind: 'skill' as const, key, skill}];
    }),
    ...(connectors ?? []).filter(connector => connector.enabled && matches(needle, connector.name, connector.target))
      .map(connector => ({kind: 'connector' as const, key: `connector:${connector.name}`, connector})),
  ];
}

/** What a pick writes in place of the `@token`. */
function offerText(offer: Offer): string {
  if (offer.kind === 'subagent') return `@${offer.mention.handle} `;
  if (offer.kind === 'skill') return `/${offer.skill.name.replace(/^\/+/, '')} `;
  return `@${offer.connector.name} `;
}

/** How an offer reads: whose face it has, its name, what stands at its right, and what a screen reader says of it. */
function offerRow(offer: Offer): {provider?: ProviderId | null; name: string; detail?: string | null; tag?: string | null; label: string} {
  if (offer.kind === 'subagent') {
    return {provider: offer.mention.provider, name: offer.mention.name, detail: `#${offer.mention.number}`,
      label: `Write to ${offer.mention.name}, subagent ${offer.mention.number}`};
  }
  if (offer.kind === 'skill') {
    const slug = offer.skill.name.replace(/^\/+/, '');
    return {name: `/${slug}`, detail: offer.skill.description, tag: offer.skill.from,
      label: `/${slug}${offer.skill.description ? `, ${offer.skill.description}` : ''}`};
  }
  return {name: offer.connector.name, detail: offer.connector.status ?? offer.connector.target,
    label: `Connector ${offer.connector.name}`};
}

/** What the `@token` being typed could be, over the message box. The field keeps the keys: the arrows move `picked`,
 * and Enter or Tab takes it. */
function OfferMenu({anchor, offers, picked, onPick, onClose}: {
  anchor: Rect; offers: Offer[]; picked: number; onPick: (offer: Offer) => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const list = useRef<ScrollView>(null);
  const scrolled = useRef(0);
  // Each row and section header has its own fixed height, so where a row sits is known without measuring it.
  const tops = useMemo(() => {
    const out: number[] = [];
    let y = 0;
    let section: Offer['kind'] | null = null;
    for (const offer of offers) {
      if (offer.kind !== section) { section = offer.kind; y += OFFER_HEAD; }
      out.push(y);
      y += OFFER_ROW;
    }
    return out;
  }, [offers]);
  // A long list scrolls: the arrows keep the one they are on in view, with its section's header at the top.
  useEffect(() => {
    const top = tops[picked];
    if (top === undefined) return;
    const view = OFFER_ROW * OFFER_ROWS;
    const first = picked === 0 || offers[picked - 1]?.kind !== offers[picked].kind;
    let y = scrolled.current;
    if (top - (first ? OFFER_HEAD : 0) < y) y = Math.max(0, top - (first ? OFFER_HEAD : 0));
    else if (top + OFFER_ROW > y + view) y = top + OFFER_ROW - view;
    if (y === scrolled.current) return;
    scrolled.current = y;
    list.current?.scrollTo({y, animated: false});
  }, [picked, tops, offers]);
  let section: Offer['kind'] | null = null;
  return <Portal>
    <PopoverSheet above anchor={anchor} width={OFFER_WIDTH} offset={8} label="Mention" onClose={onClose} style={styles.plusMenu}>
      <ScrollView ref={list} {...noFocusRing} style={styles.offers} keyboardShouldPersistTaps="handled" scrollEventThrottle={16}
        onScroll={event => { scrolled.current = event.nativeEvent.contentOffset.y; }}>
        {offers.flatMap((offer, index) => {
          const row = offerRow(offer);
          const head = offer.kind !== section
            ? <Text key={`head:${offer.kind}`} selectable={false} numberOfLines={1} style={styles.offerHead}>
              {SECTIONS.find(item => item.kind === offer.kind)?.title}
            </Text> : null;
          section = offer.kind;
          const item = <Hoverable key={offer.key} accessibilityRole="menuitem" accessibilityLabel={row.label}
            accessibilityState={{selected: index === picked}} onPress={() => onPick(offer)}
            style={({hovered}) => [styles.mention, index === picked ? {backgroundColor: colors.menuSelected} : hovered && {backgroundColor: colors.menuField}]}>
            {offer.kind === 'subagent' ? <Avatar provider={row.provider ?? null} size={18} />
              : <Icon name={offer.kind === 'skill' ? 'slash' : 'plug'} color={colors.secondary} size={15} stroke={1.8} />}
            <Text selectable={false} numberOfLines={1} style={styles.mentionName}>{row.name}</Text>
            {row.tag ? <Text selectable={false} numberOfLines={1} style={styles.actionTag}>{row.tag}</Text> : null}
            {row.detail ? <Text selectable={false} numberOfLines={1} style={styles.mentionDetail}>{row.detail}</Text> : null}
          </Hoverable>;
          return head ? [head, item] : [item];
        })}
      </ScrollView>
    </PopoverSheet>
  </Portal>;
}

/** Read, Auto, Full: what agents may do unattended, for the whole team and every DM. */
function AccessMenu({anchor, access, onPick, onClose}: {anchor: Rect; access: Access; onPick: (access: Access) => void; onClose: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Popover above anchor={anchor} width={180} offset={8} label="Access" onClose={onClose} style={styles.plusMenu}>
    {ACCESS.map(option => <MenuRow key={option.id} label={option.label} icon={null}
      accessibilityLabel={`${option.label} access`}
      onPress={() => { onClose(); if (option.id !== access) onPick(option.id); }}
      right={option.id === access ? <Icon name="check" color={colors.text} size={15} stroke={2} /> : null} />)}
  </Popover>;
}

/**
 * Where the person writes to the lead. With Send with Enter on, Enter sends and Shift-Enter starts a new line;
 * off, Enter starts a new line and Mod-Enter sends. + (beside the first line) opens Files, Folder, and Actions; the
 * mic turns voice dictation on and off. While the team works, the send button stops it, and Enter still sends (the
 * message waits for the lead). On macOS the field hands over only the keys it is told of (`keyDownEvents`), with
 * exactly their modifiers, so the others stay the field's own.
 */
export const Composer = memo(forwardRef<ComposerHandle, ComposerProps>(function Composer({
  channelId, working, agentName, sendWithEnter, queueMessages, autoFocus, tips, onSend, onStop, access, onAccess, connectors,
  onPickFile, onPickFolder, mentions, leadActions, onEnsureLeadActions, savedWidth, onSaveWidth, onHeld, onFocus,
}, ref) {
  const {colors} = useTheme(); const styles = useStyles();
  const viewport = useViewport();
  const trayWidthRef = useRef(0);
  const boxWidthRef = useRef(COMPOSER_WIDTH);
  const [webBoxWidth, setWebBoxWidth] = useState(0);
  const [wideEnoughToResizeX, setWideEnoughToResizeX] = useState(true);
  const [draft, setDraft] = useState(() => draftOf(channelId));
  const [height, setHeight] = useState(MIN_HEIGHT);
  const [selection, setSelection] = useState<{start: number; end: number} | undefined>(undefined);
  const [userWidth, setUserWidth] = useState<number | null>(() => savedWidth ?? null);
  const [resizingX, setResizingX] = useState<'left' | 'right' | null>(null);
  const [sideHovered, setSideHovered] = useState<'left' | 'right' | null>(null);
  const [plusHovered, setPlusHovered] = useState(false);
  const [micHovered, setMicHovered] = useState(false);
  const [dictating, setDictating] = useState(false);
  const [focused, setFocused] = useState(false);
  const [plusAnchor, setPlusAnchor] = useState<Rect | null>(null);
  const [accessAnchor, setAccessAnchor] = useState<Rect | null>(null);
  const [accessHovered, setAccessHovered] = useState(false);
  const [mentionAnchor, setMentionAnchor] = useState<Rect | null>(null);
  const [mentionPicked, setMentionPicked] = useState(0);
  const [mentionsClosed, setMentionsClosed] = useState(false);
  /** Where the caret was last told to be: a caret moved without typing re-reads the `@token` it is in. */
  const [, setCaretSeen] = useState(-1);
  const plusMeasureRef = useRef(0);
  const [previewImageUri, setPreviewImageUri] = useState<string | null>(null);
  const closeImagePreview = useCallback(() => setPreviewImageUri(null), []);
  const nextImageId = useRef(0);
  const withIds = (list: ImageAttachment[]) => list.map(image => ({...image, id: ++nextImageId.current}));
  const [images, setImages] = useState<(ImageAttachment & {id: number})[]>(() => withIds(draftImagesOf(channelId)));
  const imagesRef = useRef(images);
  imagesRef.current = images;
  const input = useRef<TextInput>(null);
  const box = useRef<View>(null);
  const plus = useRef<View>(null);
  const accessRef = useRef<View>(null);
  const activeChannelRef = useRef(channelId);
  const autoFocusRef = useRef(autoFocus);
  autoFocusRef.current = autoFocus;
  const draftRef = useRef(draft);
  draftRef.current = draft;
  const heightRef = useRef(height);
  heightRef.current = height;
  const caretRef = useRef(draft.length);
  const selectionRef = useRef({start: draft.length, end: draft.length});
  const pendingWebCursorRef = useRef<number | null>(null);
  const pendingWebScrollRef = useRef(false);
  const pendingCaretScrollRef = useRef(false);
  /** Set when Enter has sent, so the newline a native field may still insert after it is dropped. */
  const sent = useRef(false);
  const stopDictationRef = useRef<((ask?: boolean) => void) | null>(null);
  const dictationSessionRef = useRef(0);
  const dictationBaseRef = useRef('');
  const dictationFinalRef = useRef('');
  const dictationInterimRef = useRef('');

  useEffect(() => {
    if (!resizingX && savedWidth !== undefined) setUserWidth(savedWidth);
  }, [savedWidth, resizingX]);
  const shownHeight = Math.min(MAX_HEIGHT, Math.max(MIN_HEIGHT, height));
  const side = 16;
  const preferredWidth = Math.max(MIN_COMPOSER_WIDTH, Math.min(MAX_COMPOSER_WIDTH, userWidth ?? COMPOSER_WIDTH));

  // Web <textarea> cannot auto-grow from minHeight/maxHeight alone: measure its own scrollHeight synchronously before
  // paint so line wraps expand immediately with zero mirror mismatch or frame lag. Desktop hosts (Windows/macOS)
  // measure TextInput natively in Yoga via minHeight/maxHeight in the same layout pass.
  useLayoutEffect(() => {
    if (!web) return;
    const node = input.current as unknown as {
      scrollHeight?: number; scrollTop?: number; style?: {height: string; overflowY: string; scrollbarWidth?: string};
      selectionStart?: number; selectionEnd?: number; setSelectionRange?: (start: number, end: number) => void;
    } | null;
    if (!node || typeof node.scrollHeight !== 'number' || !node.style) return;
    // A scrollbar that takes room (a mouse's, always shown) would re-wrap the text as the field reaches its last line.
    if (node.style.scrollbarWidth !== 'none') node.style.scrollbarWidth = 'none';
    // Fast path: empty or short single-line text already at MIN_HEIGHT cannot wrap, skipping a forced layout reflow.
    if (pendingWebCursorRef.current === null && draft.indexOf('\n') === -1) {
      const safeChars = Math.max(20, Math.floor((Math.min(boxWidthRef.current, preferredWidth) - 32 - PLUS_ROOM) / 11));
      if (draft.length === 0 || (draft.length <= safeChars && heightRef.current === MIN_HEIGHT)) {
        if (node.style.height !== `${MIN_HEIGHT}px`) node.style.height = `${MIN_HEIGHT}px`;
        if (node.style.overflowY !== 'hidden') node.style.overflowY = 'hidden';
        setHeight(prev => (prev === MIN_HEIGHT ? prev : MIN_HEIGHT));
        return;
      }
    }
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

  // Keep the composer mounted across channel switches: save the active draft, flush the previous channel on switch,
  // and hydrate the newly opened channel's draft without tearing down native TextInput or PanResponder instances.
  useEffect(() => {
    if (activeChannelRef.current === channelId) keepDraft(channelId, draft);
  }, [channelId, draft]);
  // The pictures go with the text: kept for the channel at once, saved shortly after.
  useEffect(() => {
    if (activeChannelRef.current === channelId) {
      keepDraftImages(channelId, images.map(({uri, mediaType}) => (mediaType ? {uri, mediaType} : {uri})));
    }
  }, [channelId, images]);
  useEffect(() => {
    if (activeChannelRef.current === channelId) return;
    const prevId = activeChannelRef.current;
    activeChannelRef.current = channelId;
    void flushDrafts(prevId);
    dictationSessionRef.current++;
    stopDictationRef.current?.();
    stopDictationRef.current = null;
    setDictating(false);
    const nextDraft = draftOf(channelId);
    draftRef.current = nextDraft;
    caretRef.current = nextDraft.length;
    selectionRef.current = {start: nextDraft.length, end: nextDraft.length};
    pendingWebCursorRef.current = null;
    const nextImages = withIds(draftImagesOf(channelId));
    imagesRef.current = nextImages;
    sent.current = false;
    setDraft(nextDraft);
    setImages(nextImages);
    setSelection(undefined);
    setHeight(MIN_HEIGHT);
    setPlusAnchor(null);
    setAccessAnchor(null);
    setMentionAnchor(null);
    setMentionPicked(0);
    setMentionsClosed(false);
    setPreviewImageUri(null);
    if (!autoFocusRef.current) return;
    const frame = requestAnimationFrame(() => input.current?.focus());
    return () => cancelAnimationFrame(frame);
  }, [channelId]);
  // After a restart the pictures are in the engine only: fetched when the channel opens with none here.
  useEffect(() => {
    if (imagesRef.current.length) return;
    let live = true;
    loadDraftImages(channelId).then(list => {
      if (!live || !list.length || activeChannelRef.current !== channelId || imagesRef.current.length) return;
      const loaded = withIds(list);
      imagesRef.current = loaded;
      setImages(loaded);
    });
    return () => { live = false; };
  }, [channelId]);
  useEffect(() => () => { void flushDrafts(activeChannelRef.current); }, []);
  useEffect(() => { onHeld?.(!!plusAnchor || !!accessAnchor || !!previewImageUri); }, [plusAnchor, accessAnchor, previewImageUri, onHeld]);
  useEffect(() => () => onHeld?.(false), [onHeld]);
  useImperativeHandle(ref, () => ({
    focus: () => input.current?.focus(),
  }), []);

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

  /** `ask` false: the system has already stopped (the field or the window lost the focus), so only the button goes off. */
  const stopDictation = useCallback((ask = true) => {
    dictationSessionRef.current++;
    stopDictationRef.current?.(ask);
    stopDictationRef.current = null;
    setDictating(false);
  }, []);
  // Escape ends dictation first, wherever the focus is.
  useEscape(stopDictation, dictating);
  // The system's dictation stops when the window loses the focus.
  useEffect(() => (desktop && dictating ? onWindowBlur(() => stopDictation(false)) : undefined), [dictating, stopDictation]);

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

  /** `opposite`: sent the other way than Queue messages says, while the team works. */
  const send = (opposite = false) => {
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
    markDraftCleared(channelId);
    setDraft('');
    setImages([]);
    setHeight(MIN_HEIGHT);
    onSend(body, attached.length ? attached : undefined, opposite && working ? {queue: !queueMessages} : undefined);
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

  // An unfinished @token at the caret offers the subagents at work, the lead CLI's skills and its connectors over the box.
  const selectionNow = selectionRef.current;
  const token = selectionNow.start === selectionNow.end ? tokenAt(draft, Math.min(draft.length, caretRef.current)) : null;
  const named = token?.query;
  const offered = useMemo<Offer[]>(() => (named !== undefined ? offersFor(named, mentions, leadActions, connectors) : []),
    [named, mentions, leadActions, connectors]);
  const offering = offered.length > 0 && !mentionsClosed;
  const picked = Math.max(0, Math.min(mentionPicked, offered.length - 1));
  // The lists load as soon as an `@` is typed, so they are there when the menu opens.
  const naming = named !== undefined;
  const onEnsureLeadActionsRef = useRef(onEnsureLeadActions);
  onEnsureLeadActionsRef.current = onEnsureLeadActions;
  useEffect(() => { if (naming) onEnsureLeadActionsRef.current?.(); }, [naming]);
  // A menu closed with Esc or a click outside comes back as soon as the name is typed on.
  useEffect(() => {
    setMentionsClosed(false);
  }, [draft]);
  // The arrows start from the first offer.
  useEffect(() => { setMentionPicked(0); }, [named]);
  useEffect(() => {
    if (!offering) { setMentionAnchor(null); setMentionPicked(0); return; }
    let open = true;
    measure(box).then(rect => { if (open) setMentionAnchor(rect); });
    return () => { open = false; };
  }, [offering]);
  const closeMentions = useCallback(() => setMentionsClosed(true), []);
  /** The pick takes the place of the `@token` at the caret; the rest of the draft stays, and the caret goes after it. */
  const take = (offer: Offer) => {
    const text = draftRef.current;
    const at = tokenAt(text, Math.min(text.length, caretRef.current));
    if (!at) return;
    let insert = offerText(offer);
    const rest = text.slice(at.end);
    if (/^\s/.test(rest)) insert = insert.trimEnd();
    const next = text.slice(0, at.start) + insert + rest;
    const cursor = at.start + insert.length + (insert.endsWith(' ') ? 0 : 1);
    draftRef.current = next;
    setDraft(next);
    if (cursor !== next.length || web) applyCursor(cursor);
    else { caretRef.current = cursor; selectionRef.current = {start: cursor, end: cursor}; }
    requestAnimationFrame(() => input.current?.focus());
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
    if (dictating) {
      stopDictation();
      return;
    }
    input.current?.focus();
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
    // The system's dictation types into the field itself, which reports it like typing; a browser's words come here.
    const stop = startDictation({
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
      // Send with Enter: Enter sends, ⌘↩ sends the other way. Off: ⌘↩ sends, ⇧⌘↩ sends the other way.
      if (sendWithEnter ? !shift && !mod : mod && !shift) { send(); return true; }
      if (sendWithEnter ? mod && !shift : mod && shift) { send(true); return true; }
      if (!mod && (sendWithEnter ? shift : true)) { insertNewline(); return true; }
    }
    if (key === 'Escape') return pressEscape();
    return false;
  };
  const onKeyRef = useRef(onKey);
  onKeyRef.current = onKey;
  const onKeyPress = useCallback((event: NativeSyntheticEvent<TextInputKeyPressEventData>) => {
    if (desktop) return;
    if (onKeyRef.current(pressedKey(event as unknown as {nativeEvent: {key: string; shiftKey?: boolean}}))) event.preventDefault();
  }, []);
  // The keys that choose what is offered are the field's own again once nothing is.
  const desktopKeys = useMemo(() => {
    if (!desktop) return {};
    const wanted: WantedKey[] = sendWithEnter
      ? ['Escape', 'Enter', {key: 'Enter', shift: true}, {key: 'Enter', mod: true}]
      : ['Escape', {key: 'Enter', mod: true}, {key: 'Enter', mod: true, shift: true}, 'Enter', {key: 'Enter', shift: true}];
    return keyProps(offering ? [...wanted, 'ArrowUp', 'ArrowDown', 'Tab'] : wanted, info => onKeyRef.current(info));
  }, [sendWithEnter, offering]);

  const closePlus = useCallback(() => { plusMeasureRef.current++; setPlusAnchor(null); }, []);
  const openPlus = () => {
    if (plusAnchor) { closePlus(); return; }
    onEnsureLeadActions?.();
    const token = ++plusMeasureRef.current;
    measure(plus).then(rect => {
      if (plusMeasureRef.current === token) setPlusAnchor(rect);
    });
  };
  const accessMeasureRef = useRef(0);
  const closeAccess = useCallback(() => { accessMeasureRef.current++; setAccessAnchor(null); }, []);
  const openAccess = () => {
    if (accessAnchor) { closeAccess(); return; }
    const token = ++accessMeasureRef.current;
    measure(accessRef).then(rect => {
      if (accessMeasureRef.current === token) setAccessAnchor(rect);
    });
  };
  const pickFiles = useCallback(() => onPickFile(insertPath), [onPickFile, insertPath]);
  const pickFolder = useCallback(() => (onPickFolder ?? onPickFile)(insertPath), [onPickFolder, onPickFile, insertPath]);

  const isDirect = !!agentName;
  const leadName = agentName ?? 'Lead';
  const dictateAvailable = canDictate();
  const micTip = dictateAvailable ? (dictating ? 'Stop dictation' : 'Dictate') : 'Dictation is unavailable in this browser';
  const empty = !draft.trim() && images.length === 0;
  const accessLabel = ACCESS.find(option => option.id === access)?.label ?? access;
  const sendTip = working && tips.alternate ? `${tips.send} · ${tips.alternate} to ${queueMessages ? 'steer' : 'queue'}` : tips.send;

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
      {/* + sits level with the first line of text and stays there as the field grows. */}
      <View style={styles.inputRow}>
        <View ref={plus} collapsable={false} style={styles.plusSlot}>
          <Tip text="Add files, folder, or actions">
            <Hoverable accessibilityRole="button" accessibilityLabel="Add files, folder, or actions" accessibilityState={{expanded: !!plusAnchor}}
              hitSlop={6} onPress={openPlus} onHoverIn={() => setPlusHovered(true)} onHoverOut={() => setPlusHovered(false)}
              style={({pressed}) => [styles.plus, pressed && {opacity: 0.65}]}>
              <CircleFill size={28} fill={plusHovered || plusAnchor ? colors.fill : 'transparent'}>
                <Icon name="plus" color={plusHovered || plusAnchor ? colors.text : colors.secondary} size={17} stroke={1.6} />
              </CircleFill>
            </Hoverable>
          </Tip>
        </View>
        <TextInput ref={input} multiline {...noFocusRing} value={draft} onChangeText={change} placeholder={isDirect ? `Message ${leadName}…` : 'Message the lead…'}
          placeholderTextColor={colors.placeholder} selectionColor={windows ? undefined : colors.selection}
          accessibilityLabel={isDirect ? `Message ${leadName}` : 'Message to the lead'}
          selection={selection}
          onSelectionChange={event => {
            selectionRef.current = event.nativeEvent.selection;
            caretRef.current = event.nativeEvent.selection.end;
            setCaretSeen(event.nativeEvent.selection.start === event.nativeEvent.selection.end ? event.nativeEvent.selection.end : -1);
            if (selection) setSelection(undefined);
          }}
          onFocus={() => { setFocused(true); onFocus?.(); }}
          // The system's dictation ends when the field loses the focus.
          onBlur={() => { setFocused(false); if (desktop && dictating) stopDictation(false); }}
          onKeyPress={onKeyPress} {...desktopKeys}
          {...(macos ? {pastedTypes: MACOS_PASTED_TYPES, onPaste: handleNativePaste, hideVerticalScrollIndicator: true} : {})}
          scrollEnabled={desktop || shownHeight >= MAX_HEIGHT}
          style={[styles.text, styles.input, desktop ? styles.inputDesktop : {height: shownHeight}]} />
      </View>
      <View style={styles.row}>
        <View ref={accessRef} collapsable={false}>
          <Tip text="Access: what agents may do unattended">
            <Hoverable accessibilityRole="button" accessibilityLabel={`Access: ${accessLabel}`} accessibilityState={{expanded: !!accessAnchor}}
              hitSlop={4} onPress={openAccess} onHoverIn={() => setAccessHovered(true)} onHoverOut={() => setAccessHovered(false)}
              style={({pressed}) => [styles.access, (accessHovered || !!accessAnchor) && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
              <Icon name="shieldCheck" color={accessHovered || accessAnchor ? colors.text : colors.secondary} size={15} stroke={1.7} />
              <Text selectable={false} numberOfLines={1} style={[styles.accessLabel, (accessHovered || !!accessAnchor) && {color: colors.text}]}>{accessLabel}</Text>
              <Icon name="chevronDown" color={accessHovered || accessAnchor ? colors.text : colors.secondary} size={13} stroke={1.8} />
            </Hoverable>
          </Tip>
        </View>
        <View style={styles.spacer} />
        {/* Left of the mic, so that the mic and send never move as the team starts and stops or as the draft fills. */}
        {working ? (
          <Tip text={tips.stop}>
            <Hoverable accessibilityRole="button" accessibilityLabel={isDirect ? `Stop ${leadName}` : 'Stop the team'} hitSlop={6} onPress={onStop}
              style={({hovered, pressed}) => [styles.send, hovered && {opacity: 0.88}, pressed && {opacity: 0.72}]}>
              <CircleFill size={28} fill={empty ? colors.ink : colors.fill}>
                <View style={empty ? styles.stopSquare : styles.stopSquareMuted} />
              </CircleFill>
            </Hoverable>
          </Tip>
        ) : null}
        {/* Not focusable: a click must leave the focus in the field, whose dictation would otherwise end under it. */}
        <Tip text={micTip}>
          <Hoverable accessibilityRole="button" focusable={false}
            accessibilityLabel={dictating ? 'Stop dictation' : dictateAvailable ? 'Dictate' : 'Dictation is unavailable in this browser'}
            accessibilityState={{disabled: !dictateAvailable, selected: dictating}} disabled={!dictateAvailable} hitSlop={6}
            onPress={toggleDictation} onHoverIn={() => setMicHovered(true)} onHoverOut={() => setMicHovered(false)}
            style={({pressed}) => [styles.mic, !dictateAvailable && styles.micDisabled, pressed && dictateAvailable && {opacity: 0.72}]}>
            <DictateGlyph active={dictating} hovered={micHovered} available={dictateAvailable} />
          </Hoverable>
        </Tip>
        <Tip text={sendTip}>
          <Hoverable accessibilityRole="button" accessibilityLabel={working ? (isDirect ? `Send to ${leadName}` : 'Send to lead') : 'Send'}
            accessibilityState={{disabled: empty}} disabled={empty} hitSlop={6} onPress={() => send()}
            style={({hovered, pressed}) => [styles.send, empty && styles.sendDisabled, hovered && !empty && {opacity: 0.88}, pressed && !empty && {opacity: 0.72}]}>
            <CircleFill size={28} fill={colors.ink}>
              <Icon name="arrowUp" color={colors.onInk} size={15} stroke={2.2} />
            </CircleFill>
          </Hoverable>
        </Tip>
      </View>
    </View>
    {previewImageUri && <ImageLightbox uri={previewImageUri} onClose={closeImagePreview} />}
    {plusAnchor && <PlusMenu anchor={plusAnchor} leadName={leadName} actions={leadActions ?? []}
      onPickFiles={pickFiles} onPickFolder={pickFolder} onPickAction={insertAction} onClose={closePlus} />}
    {accessAnchor && <AccessMenu anchor={accessAnchor} access={access} onPick={onAccess} onClose={closeAccess} />}
    {offering && mentionAnchor && <OfferMenu anchor={mentionAnchor} offers={offered} picked={picked} onPick={take} onClose={closeMentions} />}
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
  input: {flex: 1, minWidth: 0, marginTop: 0, marginRight: 12, paddingTop: 2, paddingBottom: 2, paddingHorizontal: 0, textAlignVertical: 'top',
    backgroundColor: 'transparent', borderWidth: 0},
  inputDesktop: {minHeight: MIN_HEIGHT, maxHeight: MAX_HEIGHT},
  inputRow: {flexDirection: 'row', alignItems: 'flex-start', paddingLeft: 10},
  // The field's first line is LINE high under 2px of padding: the 28px circle is centred on it.
  plusSlot: {marginTop: 2 + LINE / 2 - 14, marginRight: PLUS_GAP},
  row: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 28, marginTop: 10, marginBottom: 8, paddingHorizontal: 10},
  plus: {width: 28, height: 28, alignItems: 'center', justifyContent: 'center'},
  spacer: {flex: 1, minWidth: 0},
  mic: {width: 28, height: 28, alignItems: 'center', justifyContent: 'center'},
  micDisabled: {opacity: 0.45},
  send: {width: 28, height: 28, alignItems: 'center', justifyContent: 'center'},
  sendDisabled: {opacity: 0.35},
  stopSquare: {width: 9, height: 9, borderRadius: 2, backgroundColor: colors.onInk},
  stopSquareMuted: {width: 9, height: 9, borderRadius: 2, backgroundColor: colors.text},
  plusMenu: {paddingVertical: 6},
  mention: {height: 29, marginHorizontal: 8, borderRadius: 6, flexDirection: 'row', alignItems: 'center', gap: 8, paddingHorizontal: 8},
  mentionName: {flexShrink: 1, maxWidth: '62%', fontSize: 14.5, color: colors.text},
  mentionDetail: {flex: 1, minWidth: 0, fontSize: 12.5, color: colors.muted},
  offerHead: {height: OFFER_HEAD, lineHeight: OFFER_HEAD, paddingHorizontal: 16, fontSize: 12, fontWeight: '500', color: colors.secondary},
  offers: {maxHeight: OFFER_ROW * OFFER_ROWS},
  access: {flexDirection: 'row', alignItems: 'center', gap: 5, height: 28, paddingLeft: 8, paddingRight: 7, borderRadius: 14},
  accessLabel: {fontSize: 13.5, color: colors.secondary},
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
