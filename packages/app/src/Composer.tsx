import React, {forwardRef, memo, useCallback, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore} from 'react';
import {ActivityIndicator, Animated, Easing, PanResponder, ScrollView, StyleSheet, Text, TextInput, View, type NativeSyntheticEvent, type TextInputKeyPressEventData} from 'react-native';
import {Avatar, CircleFill} from './Avatar';
import {themed, useTheme} from './theme';
import {COMPOSER_PICTURE, Picture} from './Thumb';
import {pressEscape, useEscape} from './escape';
import {canDictate, cursorStyle, desktop, fileUri, hoverProps, keyProps, lockDragCursor, macos, noFocusRing, onPastedImages, onWindowBlur, pressedKey, scrollCaretIntoView, secondaryProps, startDictation, useCursorOver, useHoverCursor, web, windows, type KeyInfo, type WantedKey} from './host';
import {Hoverable, Tip} from './controls';
import {Icon} from './Icon';
import {ImageContextMenu, ImageLightbox, openImageContextMenu} from './ImageLightbox';
import {dictating, finishDictating, onDictated, onDictating, startDictating, stopDictating} from './dictating';
import {draftHeightOf, draftImagesOf, draftOf, flushDrafts, stillCurrent, keepDraft, keepDraftHeight, keepDraftImages, loadDraftImages, sendDraft} from './drafts';
import {caretAfter, continueMarkdownList, indentMarkdownList, isMarkdownListLine, normalizeMarkdownLists, startMarkdownList} from './listEdit';
import {joinSpeech} from './speech';
import {MenuRow, MenuRule, Popover, PopoverSheet, isControlClick, measure, type Rect} from './Menu';
import {EASE_OUT, NATIVE_DRIVER, useReducedMotion} from './motion';
import {Portal, useViewport} from './Portal';
import {baseName, KIND_LABELS, offersFor, offerText, rank, sectionOf, SECTIONS, type MentionKind, type Offer} from './lookup';
import {folderName} from './projects';
import type {Access, Connector, Dictated, DictationDevice, DictationEngine, Found, FoundKind, ImageAttachment, ProviderId, Skill} from './protocol';
import {ACCESS, type Mention} from './team';

export const COMPOSER_WIDTH = 860;
const MIN_COMPOSER_WIDTH = 440;
const MAX_COMPOSER_WIDTH = 1200;
const LINE = 22;
/** Two lines at rest, so a short prompt never resizes the box. */
const MIN_HEIGHT = LINE * 2 + 4;
const MAX_LINES = 8;
const MAX_HEIGHT = LINE * MAX_LINES + 4;

function initialDraftHeight(channelId: string, text: string): number {
  if (!text) return MIN_HEIGHT;
  const saved = draftHeightOf(channelId);
  if (saved !== undefined) return Math.min(MAX_HEIGHT, Math.max(MIN_HEIGHT, saved));
  const lines = text.split('\n').length;
  return Math.min(MAX_HEIGHT, Math.max(MIN_HEIGHT, lines * LINE + 4));
}

/** What the shortcuts do to the composer from outside it. */
export type ComposerHandle = {
  focus: () => void;
  /** Places a cancelled queued message's text back into the composer and focuses it for editing. */
  putDraft: (text: string) => void;
};

/** One queued message shown in the bar above the composer. */
export type PendingMessageItem = {id: string; preview: string; readOnly?: boolean};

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
  /** Says whether the engine took the message: one it did not take goes back in the box. */
  onSend: (body: string, images?: ImageAttachment[], options?: {queue?: boolean}) => Promise<boolean>; onStop: () => void;
  /** The person's messages waiting for the lead's next turn, oldest first. */
  queuedItems?: PendingMessageItem[];
  /** Hands what is queued to the lead now, or interrupts the running turn so pending messages go next. */
  onSendNow?: () => void;
  /** Pulls one queued message back out of the queue into the composer for editing. */
  onEditQueued?: (id: string) => void;
  /** Cancels and removes one queued message before the lead reads it. */
  onCancelQueued?: (id: string) => void;
  /** Shown over the box: the git buttons or an agent's permission prompt. */
  above?: React.ReactNode;
  /** What agents may do unattended, shown and changed at the foot of the box. */
  access: Access;
  onAccess: (access: Access) => void;
  /** The lead CLI's MCP connectors, offered by `@` with its subagents and skills. */
  connectors?: Connector[];
  /** The lead CLI's goal command ("/goal"), offered by `+` and `@` where it has one. */
  goal?: string | null;
  /** Finds the files and folders of the channel's folder (and extra folders) that `@` names, best first. Absent without a folder. */
  onFindFiles?: (query: string, kind?: FoundKind) => Promise<Found[]>;
  /** Opens the folder browser on files; `insert` puts the chosen path in the draft. */
  onPickFile: (insert: (relative: string) => void) => void;
  /** Opens the folder browser on folders; `insert` puts the chosen path in the draft. */
  onPickFolder?: (insert: (relative: string) => void) => void;
  /** Extra context folders attached to this chat only: its project's own folders are left out. */
  extraFolders?: string[];
  /** Attaches an extra context folder to this chat via the `+` menu. */
  onAddFolder?: () => void;
  /** Removes an attached extra context folder from this chat. */
  onRemoveFolder?: (path: string) => void;
  /** The subagents at work: `@` offers them, and what opens with one's handle is written to it. */
  mentions?: Mention[];
  /** Enabled skills and slash commands of the lead's provider, shown under `+ -> Skills`. */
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
  /** Dictation by the model on this computer, where the person turned it on: the mic then writes with it instead of
   * the system's dictation. */
  speech?: Speech;
  /** Engine and microphone chooser shown alongside the mic button. */
  dictation?: DictationControls;
  /** Another computer's chat: no files or folder of its to pick, its Access stays as it is, and only pictures held in
   * the message itself (pasted, as `data:` URLs) go to it. */
  remote?: boolean;
  /** The person's likely next message, in grey while the box is empty: Tab puts it in the box, sending sends it. */
  suggestion?: string | null;
  /** Disables sending while the connection is down, showing this reason in the placeholder. */
  disconnected?: string | null;
};

/** How long a suggestion is on screen before Enter sends it, so an Enter meant for something else does not. */
const SUGGESTION_SETTLES = 500;

const EMPTY_IMAGES: (ImageAttachment & {id: number})[] = [];
const EMPTY_FOUND: {query: string; kind: 'all' | 'file' | 'folder'; files: Found[]} = {query: '', kind: 'all', files: []};

/** Dictation engine & microphone selection passed from App. */
export type DictationControls = {
  engine: DictationEngine;
  device: string | null;
  localReady: boolean;
  onEngine: (engine: DictationEngine) => void;
  onDevice: (device: string | null) => void;
  loadDevices: () => Promise<DictationDevice[]>;
};

/** The model that takes dictation, as the message box uses it. */
export type Speech = {
  /** Opens the microphone, and gives the dictation's number; refused when it cannot be opened. It ends a dictation
   * that is going, in whichever message box. */
  start: () => Promise<number>;
  /** Closes the microphone of that dictation, and gives all that was said once the last of it is written. */
  stop: (id: number) => Promise<string>;
  /** Calls `heard` with all that a dictation heard so far as it grows, and when it ends. Returns what stops it. */
  listen: (heard: (dictated: Dictated) => void) => () => void;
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
      <Picture uri={resolved} bounds={COMPOSER_PICTURE} />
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

export function DictateGlyph({active, loading, hovered, available}: {active: boolean; loading?: boolean; hovered: boolean; available: boolean}) {
  const {colors} = useTheme();
  const reduce = useReducedMotion();
  const pulse = useRef(new Animated.Value(1)).current;
  useEffect(() => {
    if (!active || loading || reduce) {
      pulse.setValue(1);
      return;
    }
    const loop = Animated.loop(Animated.sequence([
      Animated.timing(pulse, {toValue: 0.45, duration: 650, easing: Easing.inOut(Easing.ease), useNativeDriver: NATIVE_DRIVER}),
      Animated.timing(pulse, {toValue: 1, duration: 650, easing: Easing.inOut(Easing.ease), useNativeDriver: NATIVE_DRIVER}),
    ]));
    loop.start();
    return () => loop.stop();
  }, [active, loading, reduce, pulse]);
  return <View>
    {loading ? (
      <CircleFill size={28} fill={colors.ink}>
        <ActivityIndicator size="small" color={colors.onInk} />
      </CircleFill>
    ) : active ? (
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
  anchor: Rect; leadName: string; actions: Skill[]; goal?: string | null;
  onPickFiles: () => void; onPickFolder?: () => void; folderLabel: string; onPickGoal: () => void; onPickAction: (name: string) => void; onClose: () => void;
};

/** How many skill rows mount initially before expanding on scroll (keeps opening 143+ skills instant). */
const SKILLS_INITIAL = 30;
const SKILLS_STEP = 40;

/** Context menu body rendered inside its own Portal so hovering/filtering never churns PortalHost. */
function PlusMenuBody({anchor, leadName, actions, goal, onPickFiles, onPickFolder, folderLabel, onPickGoal, onPickAction, onClose}: PlusMenuProps) {
  const {colors} = useTheme(); const styles = useStyles();
  const [screen, setScreen] = useState<'root' | 'skills'>('root');
  const [query, setQuery] = useState('');
  const [shownCount, setShownCount] = useState(SKILLS_INITIAL);
  const fieldOver = useCursorOver('field');
  const needle = query.trim();
  const filtered = useMemo(
    () => (screen === 'skills'
      ? rank(needle, actions, action => ({name: action.name.replace(/^\/+/, ''), more: [action.description, action.from]}))
      : []),
    [screen, actions, needle],
  );
  useEffect(() => { setShownCount(SKILLS_INITIAL); }, [needle, screen]);
  const visible = useMemo(
    () => (filtered.length > shownCount ? filtered.slice(0, shownCount) : filtered),
    [filtered, shownCount],
  );
  const onListScroll = useCallback((event: {nativeEvent: {contentOffset: {y: number}; contentSize: {height: number}; layoutMeasurement: {height: number}}}) => {
    if (shownCount >= filtered.length) return;
    const {contentOffset, contentSize, layoutMeasurement} = event.nativeEvent;
    if (contentOffset.y + layoutMeasurement.height >= contentSize.height - 120) {
      setShownCount(prev => Math.min(filtered.length, prev + SKILLS_STEP));
    }
  }, [shownCount, filtered.length]);

  return <PopoverSheet above anchor={anchor} width={252} offset={8} label="Add context" onClose={onClose} style={styles.plusMenu}>
    {screen === 'root' ? <>
      <MenuRow label="Files" icon="paperclip" onPress={() => { onClose(); onPickFiles(); }} />
      {onPickFolder ? <MenuRow label={folderLabel} icon="folder" onPress={() => { onClose(); onPickFolder(); }} /> : null}
      {goal ? <MenuRow label="Goal" icon="goal" accessibilityLabel={`Goal: ${leadName} works until it is met`}
        onPress={() => { onClose(); onPickGoal(); }} /> : null}
      <MenuRow label="Skills" icon="slash" onPress={() => setScreen('skills')}
        right={<View style={styles.menuRight}>
          {actions.length > 0 ? <Text selectable={false} style={styles.menuCount}>{actions.length}</Text> : null}
          <Icon name="chevronRight" color={colors.secondary} size={15} stroke={1.8} />
        </View>} />
    </> : <>
      <Hoverable accessibilityRole="button" accessibilityLabel="Back to add context" onPress={() => { setScreen('root'); setQuery(''); }}
        style={({hovered, pressed}) => [styles.actionsHeader, hovered && {backgroundColor: colors.menuField}, pressed && {opacity: 0.72}]}>
        <Icon name="chevronLeft" color={colors.secondary} size={14} stroke={2} />
        <Text selectable={false} style={styles.actionsTitle}>Skills</Text>
        <Text selectable={false} numberOfLines={1} style={styles.actionsLead}>{leadName}</Text>
      </Hoverable>
      <MenuRule />
      {actions.length > 6 && <View {...fieldOver} style={styles.actionsSearch}>
        <TextInput autoFocus {...noFocusRing} spellCheck={false} autoCorrect={false} autoCapitalize="none"
          value={query} onChangeText={setQuery} placeholder="Filter skills…" placeholderTextColor={colors.placeholder}
          selectionColor={windows ? undefined : colors.selection}
          accessibilityLabel="Filter skills" style={styles.actionsSearchInput} />
        <Icon name="search" color={colors.secondary} size={15} />
      </View>}
      <ScrollView {...noFocusRing} style={styles.actionsList} keyboardShouldPersistTaps="handled" scrollEventThrottle={32} onScroll={onListScroll}>
        {visible.map(action => {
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
        {!actions.length && <Text selectable={false} style={styles.actionsEmpty}>{`No enabled skills for ${leadName}.`}</Text>}
        {actions.length > 0 && !filtered.length && <Text selectable={false} style={styles.actionsEmpty}>{`No skills matching “${needle}”.`}</Text>}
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

const OFFER_ROW = 29;
const OFFER_HEAD = 26;
const OFFER_ROWS = 9;
const OFFER_WIDTH = 340;

/** How long typing rests before `@` asks for files. */
const FIND_PAUSE = 30;

/** How an offer reads: whose face it has, its name, what stands at its right, and what a screen reader says of it. */
function offerRow(offer: Offer): {provider?: ProviderId | null; name: string; detail?: string | null; tag?: string | null; label: string} {
  switch (offer.kind) {
    case 'category':
      return {name: offer.label, label: offer.label};
    case 'subagent':
      return {provider: offer.mention.provider, name: offer.mention.name, detail: `#${offer.mention.number}`,
        label: `Write to ${offer.mention.name}, subagent ${offer.mention.number}`};
    case 'goal':
      return {name: 'Goal', detail: offer.command, label: `Goal: work until it is met, ${offer.command}`};
    case 'file': {
      const cut = offer.found.path.lastIndexOf('/');
      const folder = cut > 0 ? offer.found.path.slice(0, cut) : null;
      return {name: baseName(offer.found), detail: offer.found.root ?? folder, label: `${offer.found.folder ? 'Folder' : 'File'} ${offer.found.path}`};
    }
    case 'skill': case 'command': {
      const slug = offer.skill.name.replace(/^\/+/, '');
      return {name: `/${slug}`, detail: offer.skill.description, tag: offer.skill.from,
        label: `/${slug}${offer.skill.description ? `, ${offer.skill.description}` : ''}`};
    }
    case 'connector':
      return {name: offer.connector.name, detail: offer.connector.status ?? offer.connector.target, label: `Connector ${offer.connector.name}`};
  }
}

const OFFER_ICONS = {goal: 'goal', skill: 'slash', command: 'slash', connector: 'plug'} as const;
const OFFER_CATEGORY_ICONS: Record<MentionKind, 'file' | 'folder' | 'slash' | 'users' | 'plug'> = {
  file: 'file', folder: 'folder', skill: 'slash', subagent: 'users', connector: 'plug',
};

/** What the `@token` being typed could be, over the message box. The field keeps the keys: the arrows move `picked`,
 * and Enter or Tab takes it. */
function OfferMenu({anchor, offers, picked, activeKind, query, loading, onPick, onBack, onClose}: {
  anchor: Rect; offers: Offer[]; picked: number; activeKind: MentionKind | null; query: string; loading: boolean;
  onPick: (offer: Offer) => void; onBack: () => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const list = useRef<ScrollView>(null);
  const scrolled = useRef(0);
  const showHeads = !activeKind;
  // Each row and section header has its own fixed height, so where a row sits is known without measuring it.
  const tops = useMemo(() => {
    const out: number[] = [];
    let y = 0;
    let section: string | null = null;
    for (const offer of offers) {
      const nextSection = sectionOf(offer);
      if (nextSection !== section) {
        section = nextSection;
        if (showHeads && section !== 'category') y += OFFER_HEAD;
      }
      out.push(y);
      y += OFFER_ROW;
    }
    return out;
  }, [offers, showHeads]);
  // A long list scrolls: the arrows keep the one they are on in view, with its section's header at the top.
  useEffect(() => {
    const top = tops[picked];
    if (top === undefined) return;
    const view = OFFER_ROW * OFFER_ROWS;
    const currentSection = sectionOf(offers[picked]);
    const hasHead = showHeads && currentSection !== 'category';
    const first = hasHead && (picked === 0 || sectionOf(offers[picked - 1]) !== currentSection);
    let y = scrolled.current;
    if (top - (first ? OFFER_HEAD : 0) < y) y = Math.max(0, top - (first ? OFFER_HEAD : 0));
    else if (top + OFFER_ROW > y + view) y = top + OFFER_ROW - view;
    if (y === scrolled.current) return;
    scrolled.current = y;
    list.current?.scrollTo({y, animated: false});
  }, [picked, tops, offers, showHeads]);
  let section: string | null = null;
  const kindLabel = activeKind ? KIND_LABELS[activeKind] : null;
  return <Portal>
    <PopoverSheet above anchor={anchor} width={OFFER_WIDTH} offset={8} label="Mention" onClose={onClose} style={styles.plusMenu}>
      {kindLabel ? <>
        <Hoverable accessibilityRole="button" accessibilityLabel={`Back from ${kindLabel}`} onPress={onBack}
          style={({hovered, pressed}) => [styles.actionsHeader, hovered && {backgroundColor: colors.menuField}, pressed && {opacity: 0.72}]}>
          <Icon name="chevronLeft" color={colors.secondary} size={14} stroke={2} />
          <Text selectable={false} style={styles.actionsTitle}>{kindLabel}</Text>
        </Hoverable>
        <MenuRule />
      </> : null}
      <ScrollView ref={list} {...noFocusRing} style={styles.offers} keyboardShouldPersistTaps="handled" scrollEventThrottle={16}
        onScroll={event => { scrolled.current = event.nativeEvent.contentOffset.y; }}>
        {offers.flatMap((offer, index) => {
          const row = offerRow(offer);
          const nextSection = sectionOf(offer);
          const headTitle = showHeads && nextSection !== 'category' && nextSection !== section
            ? SECTIONS.find(item => item.section === nextSection)?.title
            : null;
          const head = headTitle
            ? <Text key={`head:${nextSection}`} selectable={false} numberOfLines={1} style={styles.offerHead}>
              {headTitle}
            </Text> : null;
          section = nextSection;
          const item = <Hoverable key={offer.key} accessibilityRole="menuitem" accessibilityLabel={row.label}
            accessibilityState={{selected: index === picked}} onPress={() => onPick(offer)}
            style={({hovered}) => [styles.mention, index === picked ? {backgroundColor: colors.menuSelected} : hovered && {backgroundColor: colors.menuField}]}>
            {offer.kind === 'subagent' ? <Avatar provider={row.provider ?? null} size={18} />
              : <Icon name={offer.kind === 'category' ? OFFER_CATEGORY_ICONS[offer.target] : offer.kind === 'file' ? (offer.found.folder ? 'folder' : 'file') : OFFER_ICONS[offer.kind]}
                color={colors.secondary} size={15} stroke={1.8} />}
            <Text selectable={false} numberOfLines={1} style={styles.mentionName}>{row.name}</Text>
            {row.tag ? <Text selectable={false} numberOfLines={1} style={styles.actionTag}>{row.tag}</Text> : null}
            {row.detail ? <Text selectable={false} numberOfLines={1} style={styles.mentionDetail}>{row.detail}</Text> : null}
            {offer.kind === 'category' ? <View style={styles.mentionArrow}>
              <Icon name="chevronRight" color={colors.secondary} size={14} stroke={1.8} />
            </View> : null}
          </Hoverable>;
          return head ? [head, item] : [item];
        })}
        {activeKind && offers.length === 0 && !loading ? (
          <Text selectable={false} style={styles.actionsEmpty}>
            {query ? `No ${kindLabel!.toLowerCase()} matching “${query}”` : `No ${kindLabel!.toLowerCase()}`}
          </Text>
        ) : null}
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

/** Dictation engine & microphone selector popover opened beside the mic button. */
function DictationMenu({anchor, controls, devices, onClose}: {
  anchor: Rect; controls: DictationControls; devices: DictationDevice[]; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const pickEngine = (engine: DictationEngine) => {
    onClose();
    if (engine !== controls.engine) controls.onEngine(engine);
  };
  const pickDevice = (device: string | null) => {
    onClose();
    if (device !== controls.device) controls.onDevice(device);
  };
  const localSelected = controls.localReady && controls.engine === 'local';
  const systemSelected = !localSelected;
  return <Popover above anchor={anchor} width={250} offset={8} label="Dictation options" onClose={onClose} style={styles.plusMenu}>
    <MenuRow label="Cohere Transcribe" icon={null}
      accessibilityLabel="Cohere Transcribe (on-device)"
      onPress={() => { if (controls.localReady) pickEngine('local'); else onClose(); }}
      right={localSelected ? <Icon name="check" color={colors.text} size={15} stroke={2} />
        : !controls.localReady ? <Text selectable={false} style={styles.menuCount}>Off</Text> : null} />
    <MenuRow label="System dictation" icon={null}
      accessibilityLabel="System dictation"
      onPress={() => pickEngine('system')}
      right={systemSelected ? <Icon name="check" color={colors.text} size={15} stroke={2} /> : null} />
    {controls.localReady ? <>
      <MenuRule />
      <MenuRow label="System default microphone" icon={null}
        onPress={() => pickDevice(null)}
        right={controls.device === null ? <Icon name="check" color={colors.text} size={15} stroke={2} /> : null} />
      {devices.map(dev => (
        <MenuRow key={dev.id} label={dev.default ? `${dev.name} (Default)` : dev.name} icon={null}
          onPress={() => pickDevice(dev.id)}
          right={controls.device === dev.id ? <Icon name="check" color={colors.text} size={15} stroke={2} /> : null} />
      ))}
    </> : null}
  </Popover>;
}

const ComposerQueueBar = memo(function ComposerQueueBar({items, preferredWidth, onSendNow, onEditQueued, onCancelQueued}: {
  items: PendingMessageItem[]; preferredWidth: number;
  onSendNow?: () => void; onEditQueued?: (id: string) => void; onCancelQueued?: (id: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const latestItem = items[items.length - 1];
  const previewItem = items[0];
  const barLabel = items.length === 1 ? '1 message queued' : `${items.length} messages queued`;
  return <View accessibilityLiveRegion="polite" style={[styles.queueBar, {width: '100%', maxWidth: preferredWidth}]}>
    <View style={styles.queueCopy}>
      <Text selectable={false} numberOfLines={1} style={styles.queueCount}>{barLabel}</Text>
      {previewItem?.preview ? <Text selectable={false} numberOfLines={1} ellipsizeMode="tail" style={styles.queuePreview}>{previewItem.preview}</Text> : null}
    </View>
    <View style={styles.queueActions}>
      {onSendNow ? <Tip text="Send now">
        <Hoverable accessibilityRole="button" accessibilityLabel="Send now" hitSlop={4} onPress={onSendNow}
          style={({hovered, pressed}) => [styles.queueBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
          {({hovered}) => <Icon name="arrowUp" color={hovered ? colors.text : colors.secondary} size={15} stroke={1.9} />}
        </Hoverable>
      </Tip> : null}
      {onEditQueued && !latestItem.readOnly ? <Tip text="Edit queued message">
        <Hoverable accessibilityRole="button" accessibilityLabel="Edit queued message" hitSlop={4} onPress={() => onEditQueued(latestItem.id)}
          style={({hovered, pressed}) => [styles.queueBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
          {({hovered}) => <Icon name="pencil" color={hovered ? colors.text : colors.secondary} size={14} stroke={1.8} />}
        </Hoverable>
      </Tip> : null}
      {onCancelQueued ? <Tip text="Remove queued message">
        <Hoverable accessibilityRole="button" accessibilityLabel="Remove queued message" hitSlop={4} onPress={() => onCancelQueued(latestItem.id)}
          style={({hovered, pressed}) => [styles.queueBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
          {({hovered}) => <Icon name="close" color={hovered ? colors.text : colors.secondary} size={15} stroke={1.8} />}
        </Hoverable>
      </Tip> : null}
    </View>
  </View>;
});

const ComposerFolders = memo(function ComposerFolders({extraFolders, working, onRemoveFolder}: {
  extraFolders: string[]; working: boolean; onRemoveFolder?: (path: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View style={styles.contextFolders}>
    {extraFolders.map(path => {
      const label = folderName(path);
      return <Tip key={path} text={path}>
        <View style={[styles.contextFolderChip, !onRemoveFolder && styles.contextFolderChipStatic]}>
          <Icon name="folder" color={colors.secondary} size={13} />
          <Text selectable={false} numberOfLines={1} style={styles.contextFolderName}>{label}</Text>
          {onRemoveFolder && !working ? (
            <Hoverable accessibilityRole="button" accessibilityLabel={`Remove folder ${label}`} hitSlop={4}
              onPress={() => onRemoveFolder(path)}
              style={({hovered, pressed}) => [styles.contextFolderRemove, hovered && {backgroundColor: colors.menuSelected}, pressed && {opacity: 0.72}]}>
              {({hovered}) => <Icon name="close" color={hovered ? colors.text : colors.muted} size={11} stroke={2.1} />}
            </Hoverable>
          ) : null}
        </View>
      </Tip>;
    })}
  </View>;
});

const ComposerThumbs = memo(function ComposerThumbs({images, onPreview, onRemove}: {
  images: (ImageAttachment & {id: number})[]; onPreview: (uri: string) => void; onRemove: (id: number) => void;
}) {
  const styles = useStyles();
  return <View style={styles.thumbs}>
    {images.map(item => <ComposerThumb key={item.id} uri={item.uri} onPreview={onPreview} onRemove={() => onRemove(item.id)} />)}
  </View>;
});

const ComposerFooter = memo(function ComposerFooter({
  remote, plusRef, accessRef, micMenuRef, plusOpen, accessOpen, accessLabel,
  working, empty, isDirect, leadName, stopTip, sendTip, disconnected,
  dictateAvailable, dictationOn, dictationLoading, micTip, hasDictation, dictationOpen,
  onOpenPlus, onOpenAccess, onStop, onToggleDictation, onOpenDictationMenu, onSend,
}: {
  remote?: boolean;
  plusRef: React.RefObject<View | null>;
  accessRef: React.RefObject<View | null>;
  micMenuRef: React.RefObject<View | null>;
  plusOpen: boolean;
  accessOpen: boolean;
  accessLabel: string;
  working: boolean;
  empty: boolean;
  isDirect: boolean;
  leadName: string;
  stopTip: string;
  sendTip: string;
  disconnected?: string | null;
  dictateAvailable: boolean;
  dictationOn: boolean;
  dictationLoading: boolean;
  micTip: string;
  hasDictation: boolean;
  dictationOpen: boolean;
  onOpenPlus: () => void;
  onOpenAccess: () => void;
  onStop: () => void;
  onToggleDictation: () => void;
  onOpenDictationMenu: () => void;
  onSend: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [plusHovered, setPlusHovered] = useState(false);
  const [accessHovered, setAccessHovered] = useState(false);
  const [micHovered, setMicHovered] = useState(false);
  const [micMenuHovered, setMicMenuHovered] = useState(false);
  return <View style={styles.row}>
    <View style={styles.rowLeft}>
      {remote ? null : <View ref={plusRef} collapsable={false}>
        <Tip text="Add files, folder, or skills">
          <Hoverable accessibilityRole="button" accessibilityLabel="Add files, folder, or skills" accessibilityState={{expanded: plusOpen}}
            hitSlop={6} onPress={onOpenPlus} onHoverIn={() => setPlusHovered(true)} onHoverOut={() => setPlusHovered(false)}
            style={({pressed}) => [styles.plus, pressed && {opacity: 0.65}]}>
            <CircleFill size={28} fill={plusHovered || plusOpen ? colors.fill : 'transparent'}>
              <Icon name="plus" color={plusHovered || plusOpen ? colors.text : colors.secondary} size={18} stroke={1.6} />
            </CircleFill>
          </Hoverable>
        </Tip>
      </View>}
      {remote ? null : <View ref={accessRef} collapsable={false}>
        <Tip text="Access: what agents may do unattended">
          <Hoverable accessibilityRole="button" accessibilityLabel={`Access: ${accessLabel}`} accessibilityState={{expanded: accessOpen}}
            hitSlop={4} onPress={onOpenAccess} onHoverIn={() => setAccessHovered(true)} onHoverOut={() => setAccessHovered(false)}
            style={({pressed}) => [styles.access, (accessHovered || accessOpen) && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
            <Icon name="shieldCheck" color={accessHovered || accessOpen ? colors.text : colors.secondary} size={15} stroke={1.7} />
            <Text selectable={false} numberOfLines={1} style={[styles.accessLabel, (accessHovered || accessOpen) && {color: colors.text}]}>{accessLabel}</Text>
            <Icon name="chevronDown" color={accessHovered || accessOpen ? colors.text : colors.secondary} size={13} stroke={1.8} />
          </Hoverable>
        </Tip>
      </View>}
    </View>
    <View style={styles.spacer} />
    {/* Left of the mic, so that the mic and send never move as the team starts and stops or as the draft fills. */}
    {working ? (
      <Tip text={stopTip}>
        <Hoverable accessibilityRole="button" accessibilityLabel={isDirect ? `Stop ${leadName}` : 'Stop the team'} hitSlop={6} onPress={onStop}
          style={({hovered, pressed}) => [styles.send, hovered && {opacity: 0.88}, pressed && {opacity: 0.72}]}>
          <CircleFill size={28} fill={empty ? colors.ink : colors.fill}>
            <View style={empty ? styles.stopSquare : styles.stopSquareMuted} />
          </CircleFill>
        </Hoverable>
      </Tip>
    ) : null}
    <View style={styles.micGroup}>
      <Tip text={micTip}>
        <Hoverable accessibilityRole="button" focusable={false}
          accessibilityLabel={dictationLoading ? 'Loading dictation' : dictationOn ? 'Stop dictation' : dictateAvailable ? 'Dictate' : 'Dictation is unavailable in this browser'}
          accessibilityState={{disabled: !dictateAvailable, selected: dictationOn}} disabled={!dictateAvailable} hitSlop={6}
          onPress={onToggleDictation} onHoverIn={() => setMicHovered(true)} onHoverOut={() => setMicHovered(false)}
          style={({pressed}) => [styles.mic, !dictateAvailable && styles.micDisabled, pressed && dictateAvailable && {opacity: 0.72}]}>
          <DictateGlyph active={dictationOn} loading={dictationLoading} hovered={micHovered} available={dictateAvailable} />
        </Hoverable>
      </Tip>
      {hasDictation ? (
        <View ref={micMenuRef} collapsable={false}>
          <Tip text="Dictation options">
            <Hoverable accessibilityRole="button" focusable={false} accessibilityLabel="Dictation options"
              accessibilityState={{expanded: dictationOpen}} hitSlop={4}
              onPress={onOpenDictationMenu} onHoverIn={() => setMicMenuHovered(true)} onHoverOut={() => setMicMenuHovered(false)}
              style={({pressed}) => [styles.micChevron, (micMenuHovered || dictationOpen) && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
              <Icon name="chevronDown" color={micMenuHovered || dictationOpen ? colors.text : colors.secondary} size={12} stroke={1.8} />
            </Hoverable>
          </Tip>
        </View>
      ) : null}
    </View>
    <Tip text={disconnected || sendTip}>
      <Hoverable accessibilityRole="button" accessibilityLabel={working ? (isDirect ? `Send to ${leadName}` : 'Send to lead') : 'Send'}
        accessibilityState={{disabled: empty || !!disconnected}} disabled={empty || !!disconnected} hitSlop={6} onPress={onSend}
        style={({hovered, pressed}) => [styles.send, (empty || !!disconnected) && styles.sendDisabled, hovered && !empty && !disconnected && {opacity: 0.88}, pressed && !empty && !disconnected && {opacity: 0.72}]}>
        <CircleFill size={28} fill={colors.ink}>
          <Icon name="arrowUp" color={colors.onInk} size={15} stroke={2.2} />
        </CircleFill>
      </Hoverable>
    </Tip>
  </View>;
});

/**
 * Where the person writes to the lead. With Send with Enter on, Enter sends and Shift-Enter starts a new line;
 * off, Enter starts a new line and Mod-Enter sends. + (at the foot, left of Access) opens Files, Folder, Goal and Skills; the
 * mic turns voice dictation on and off. A line over the box says how many messages wait for the next turn, with Send
 * now. While the team works, the send button stops it, and Enter still sends (the message waits for the lead). On
 * macOS the field hands over only the keys it is told of (`keyDownEvents`), with exactly their modifiers, so the others
 * stay the field's own: a new line is always the field's, so its caret goes where the field put it.
 */
export const Composer = memo(forwardRef<ComposerHandle, ComposerProps>(function Composer({
  channelId, working, agentName, sendWithEnter, queueMessages, autoFocus, tips, onSend, onStop,
  queuedItems, onSendNow, onEditQueued, onCancelQueued, above, access, onAccess, connectors,
  goal, onFindFiles, onPickFile, onPickFolder, extraFolders, onAddFolder, onRemoveFolder, mentions, leadActions, onEnsureLeadActions, savedWidth, onSaveWidth, onHeld, onFocus, speech, dictation, remote, suggestion, disconnected,
}, ref) {
  const {colors} = useTheme(); const styles = useStyles();
  const viewport = useViewport();
  const trayWidthRef = useRef(0);
  const boxWidthRef = useRef(COMPOSER_WIDTH);
  const [webBoxWidth, setWebBoxWidth] = useState(0);
  const [wideEnoughToResizeX, setWideEnoughToResizeX] = useState(true);
  const [draft, setDraft] = useState(() => draftOf(channelId));
  const [height, setHeight] = useState(() => initialDraftHeight(channelId, draftOf(channelId)));
  const [selection, setSelection] = useState<{start: number; end: number} | undefined>(undefined);
  const [userWidth, setUserWidth] = useState<number | null>(() => savedWidth ?? null);
  const [resizingX, setResizingX] = useState<'left' | 'right' | null>(null);
  const [sideHovered, setSideHovered] = useState<'left' | 'right' | null>(null);
  /** The system's dictation, or a browser's, types into this box. */
  const [systemOn, setSystemOn] = useState(false);
  /** The model's dictation, which goes on in the chat it began in while others are open (`dictating.ts`). */
  const live = useSyncExternalStore(onDictating, dictating);
  const modelOn = !!live && !live.starting;
  const dictationOn = systemOn || modelOn;
  const dictationLoading = !!live?.loading;
  const [dictationAnchor, setDictationAnchor] = useState<Rect | null>(null);
  const [dictationDevices, setDictationDevices] = useState<DictationDevice[]>([]);
  /** The model on this computer is writing what is said into this chat: its words are in the field, faint until it is
   * stopped. */
  const writing = modelOn && live.channelId === channelId;
  const [focused, setFocused] = useState(false);
  const [plusAnchor, setPlusAnchor] = useState<Rect | null>(null);
  const [accessAnchor, setAccessAnchor] = useState<Rect | null>(null);
  const micMenuRef = useRef<View>(null);
  const dictationMeasureRef = useRef(0);
  const [mentionAnchor, setMentionAnchor] = useState<Rect | null>(null);
  const [mentionPicked, setMentionPicked] = useState(0);
  const [mentionsClosed, setMentionsClosed] = useState(false);
  const mentionsClosedRef = useRef(false);
  mentionsClosedRef.current = mentionsClosed;
  /** Where the caret was last told to be: a caret moved without typing re-reads the `@token` it is in. */
  const [, setCaretSeen] = useState(-1);
  const [onListLine, setOnListLine] = useState(() => isMarkdownListLine(draft, draft.length));
  const plusMeasureRef = useRef(0);
  const [previewImageUri, setPreviewImageUri] = useState<string | null>(null);
  const closeImagePreview = useCallback(() => setPreviewImageUri(null), []);
  const nextImageId = useRef(0);
  const withIds = (list: ImageAttachment[]) => (list.length ? list.map(image => ({...image, id: ++nextImageId.current})) : EMPTY_IMAGES);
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
  /** The text the field was last measured with; null when it has to be measured anew. */
  const measuredDraftRef = useRef<string | null>(null);
  const prevMeasureWidthRef = useRef(0);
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
  /** Puts the model's words in the field while their chat is open. */
  const showSpokenRef = useRef<(text: string) => void>(() => undefined);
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
    const widthKey = Math.min(boxWidthRef.current, preferredWidth);
    const widthChanged = prevMeasureWidthRef.current !== widthKey;
    const measuredDraft = measuredDraftRef.current;
    prevMeasureWidthRef.current = widthKey;
    measuredDraftRef.current = draft;
    // Fast path: empty or short single-line text already at MIN_HEIGHT cannot wrap, skipping a forced layout reflow.
    if (pendingWebCursorRef.current === null && draft.indexOf('\n') === -1) {
      const safeChars = Math.max(20, Math.floor((widthKey - 32) / 11));
      if (draft.length === 0 || (draft.length <= safeChars && heightRef.current === MIN_HEIGHT)) {
        if (node.style.height !== `${MIN_HEIGHT}px`) node.style.height = `${MIN_HEIGHT}px`;
        if (node.style.overflowY !== 'hidden') node.style.overflowY = 'hidden';
        if (activeChannelRef.current === channelId && draftRef.current === draft) {
          keepDraftHeight(channelId, undefined);
        }
        setHeight(prev => (prev === MIN_HEIGHT ? prev : MIN_HEIGHT));
        return;
      }
    }
    // Fast path: already clamped at MAX_HEIGHT with same width — height cannot shrink when growing or far above the max cap, skip reflow.
    if (
      !widthChanged &&
      pendingWebCursorRef.current === null &&
      heightRef.current === MAX_HEIGHT &&
      measuredDraft !== null &&
      (draft.startsWith(measuredDraft) ||
        draft.length >= measuredDraft.length ||
        draft.length > Math.max(800, Math.ceil((MAX_HEIGHT / LINE) * Math.max(40, (widthKey - 32) / 7) * 1.5)))
    ) {
      if (node.style.height !== `${MAX_HEIGHT}px`) node.style.height = `${MAX_HEIGHT}px`;
      if (node.style.overflowY !== 'auto') node.style.overflowY = 'auto';
      return;
    }
    const prevScroll = node.scrollTop ?? 0;
    node.style.height = '0px';
    const measured = node.scrollHeight;
    const next = Math.min(MAX_HEIGHT, Math.max(MIN_HEIGHT, measured));
    node.style.height = `${next}px`;
    node.style.overflowY = measured > MAX_HEIGHT ? 'auto' : 'hidden';
    if (activeChannelRef.current === channelId && draftRef.current === draft) {
      keepDraftHeight(channelId, next > MIN_HEIGHT ? next : undefined);
    }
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
  }, [channelId, draft, preferredWidth, webBoxWidth]);

  // After a list continued at a new line commits to macOS NSTextView, reveal the caret line.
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
    // The system's dictation ends with the box; the model's goes on in its chat.
    dictationSessionRef.current++;
    stopDictationRef.current?.();
    stopDictationRef.current = null;
  }, []);
  useEffect(() => onDictated((id, text) => { if (id === activeChannelRef.current) showSpokenRef.current(text); }), []);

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
  // and hydrate the newly opened channel's draft synchronously before paint without tearing down native TextInput or
  // PanResponder instances.
  useEffect(() => {
    if (stillCurrent(activeChannelRef.current, channelId, draftRef.current, draft)) keepDraft(channelId, draft);
  }, [channelId, draft]);
  // The pictures go with the text: kept for the channel at once, saved shortly after.
  useEffect(() => {
    if (stillCurrent(activeChannelRef.current, channelId, imagesRef.current, images)) {
      keepDraftImages(channelId, images.map(({uri, mediaType}) => (mediaType ? {uri, mediaType} : {uri})));
    }
  }, [channelId, images]);
  useLayoutEffect(() => {
    if (activeChannelRef.current === channelId) return;
    const prevId = activeChannelRef.current;
    activeChannelRef.current = channelId;
    void flushDrafts(prevId);
    // The system's dictation types into the box, so it ends here; the model's goes on in the chat it began in.
    dictationSessionRef.current++;
    stopDictationRef.current?.();
    stopDictationRef.current = null;
    setSystemOn(false);
    const nextDraft = draftOf(channelId);
    const nextHeight = initialDraftHeight(channelId, nextDraft);
    draftRef.current = nextDraft;
    heightRef.current = nextHeight;
    measuredDraftRef.current = null;
    caretRef.current = nextDraft.length;
    selectionRef.current = {start: nextDraft.length, end: nextDraft.length};
    pendingWebCursorRef.current = null;
    const nextImages = withIds(draftImagesOf(channelId));
    imagesRef.current = nextImages;
    sent.current = false;
    setDraft(nextDraft);
    setOnListLine(isMarkdownListLine(nextDraft, nextDraft.length));
    setImages(prev => (nextImages.length ? nextImages : prev.length ? EMPTY_IMAGES : prev));
    setSelection(undefined);
    setHeight(nextHeight);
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
  useEffect(() => { onHeld?.(!!plusAnchor || !!accessAnchor || !!dictationAnchor || !!previewImageUri); }, [plusAnchor, accessAnchor, dictationAnchor, previewImageUri, onHeld]);
  useEffect(() => () => onHeld?.(false), [onHeld]);
  useImperativeHandle(ref, () => ({
    focus: () => input.current?.focus(),
    putDraft: (text: string) => {
      const trimmed = text.trim();
      if (!trimmed) {
        input.current?.focus();
        return;
      }
      const current = draftRef.current;
      const next = current.trim() ? `${trimmed}\n${current}` : trimmed;
      draftRef.current = next;
      setDraft(next);
      requestAnimationFrame(() => {
        input.current?.focus();
        const cursor = next.length;
        caretRef.current = cursor;
        selectionRef.current = {start: cursor, end: cursor};
        if (web) pendingWebCursorRef.current = cursor;
        else setSelection({start: cursor, end: cursor});
      });
    },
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
    } else if (macos) {
      // The Mac's field takes a new `selection` before a new `value` given with it, and then keeps the caret as far
      // from the end as it was: placed a frame later, once the text is in, it lands where it is meant to. Text changed
      // meanwhile keeps the caret the field gave it.
      const text = draftRef.current;
      requestAnimationFrame(() => { if (draftRef.current === text) setSelection({start: cursor, end: cursor}); });
    } else {
      setSelection({start: cursor, end: cursor});
    }
  };

  /** Puts dictated words in the field with the caret after them, and keeps the newest of them in sight. */
  const showSpoken = (next: string) => {
    if (next === draftRef.current) return;
    draftRef.current = next;
    pendingCaretScrollRef.current = true;
    if (web) pendingWebScrollRef.current = true;
    setDraft(next);
    if (macos) {
      // The Mac's field keeps its caret as far from the end as it was when its text is replaced, so a caret at the end
      // stays there as the words grow. One placed from here would land a moment after the words, at where they ended
      // before, and pull the caret and the scroll back each time.
      caretRef.current = next.length;
      selectionRef.current = {start: next.length, end: next.length};
      setSelection(undefined);
    } else {
      applyCursor(next.length);
    }
  };

  showSpokenRef.current = showSpoken;

  /** Ends the system's dictation at once, with the words that are in the field. `ask` false: the system has already
   * stopped (the field or the window lost the focus), so only the button goes off. */
  const stopSystem = useCallback((ask = true) => {
    dictationSessionRef.current++;
    stopDictationRef.current?.(ask);
    stopDictationRef.current = null;
    setSystemOn(false);
  }, []);
  /** Ends this box's dictation at once, with the words that are in the field: the model's only when it writes here. */
  const stopDictation = useCallback(() => {
    stopSystem();
    if (dictating()?.channelId === activeChannelRef.current) stopDictating();
  }, [stopSystem]);
  /** Ends dictation as the person does, from any chat: the model writes its last words first. */
  const endDictation = useCallback(() => {
    if (dictating()) finishDictating();
    else stopSystem();
  }, [stopSystem]);
  // Escape ends dictation first, wherever the focus is.
  useEscape(endDictation, dictationOn);
  // The system's dictation stops when the window loses the focus; only clear its button state.
  // Local model dictation stays on until explicitly stopped, even while another app, chat or Settings is open.
  useEffect(() => {
    if (!desktop || !systemOn) return;
    return onWindowBlur(() => stopSystem(false));
  }, [systemOn, stopSystem]);

  const change = (text: string) => {
    if (sent.current) {
      sent.current = false;
      if (!text.trim()) {
        draftRef.current = '';
        setDraft('');
        return;
      }
    }
    if (writing) {
      // The field saying again what was put in it is no edit. One by the person keeps the words as they are now and
      // ends the dictation: the model writes all of it anew each time, and would write over the edit.
      if (text === draftRef.current) return;
      stopDictation();
    } else if (systemOn) {
      dictationBaseRef.current = text;
      dictationFinalRef.current = '';
      dictationInterimRef.current = '';
    }
    if (mentionsClosedRef.current) setMentionsClosed(false);
    const prev = draftRef.current;
    const edited = continueMarkdownList(prev, text, caretRef.current) ?? startMarkdownList(prev, text, caretRef.current);
    if (edited) {
      draftRef.current = edited.text;
      caretRef.current = edited.cursor;
      selectionRef.current = {start: edited.cursor, end: edited.cursor};
      pendingCaretScrollRef.current = true;
      if (web) pendingWebScrollRef.current = true;
      setDraft(edited.text);
      setOnListLine(isMarkdownListLine(edited.text, edited.cursor));
      if (edited.cursor !== edited.text.length || web) applyCursor(edited.cursor);
      return;
    }
    draftRef.current = text;
    // Where the field's caret is now, before it says so: a list continued at the next new line starts from it.
    const caret = caretAfter(prev, text, selectionRef.current);
    caretRef.current = caret;
    selectionRef.current = {start: caret, end: caret};
    setDraft(text);
    setOnListLine(isMarkdownListLine(text, caret));
  };

  const appendImages = useCallback((pasted: ImageAttachment[]) => {
    const added = remote ? pasted.filter(image => image.uri.startsWith('data:')) : pasted;
    if (!added.length) return;
    setImages(prev => [...prev, ...added.map(img => ({...img, id: ++nextImageId.current}))]);
  }, [remote]);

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
  // One answered, by sending it or anything else, is not offered again while the chat has yet to say it is over.
  const [answered, setAnswered] = useState<string | null>(null);
  const offeredHere = suggestion ? `${channelId} ${suggestion}` : null;
  useEffect(() => { if (!offeredHere) setAnswered(null); }, [offeredHere]);
  const suggested = offeredHere !== answered && !draft && !images.length && !working && !disconnected && !dictationOn && !dictationLoading ? suggestion ?? null : null;
  const suggestedAt = useRef(0);
  useEffect(() => { suggestedAt.current = Date.now(); }, [suggested]);

  const send = (opposite = false) => {
    if (disconnected) return;
    const written = draftRef.current || suggested || '';
    const body = normalizeMarkdownLists(written.replace(/\r\n?/g, '\n')).trim();
    const attached = imagesRef.current.map(({uri, mediaType}) => (mediaType ? {uri, mediaType} : {uri}));
    if (!body && attached.length === 0) return;
    stopDictation();
    setAnswered(offeredHere);
    sent.current = true;
    draftRef.current = '';
    caretRef.current = 0;
    selectionRef.current = {start: 0, end: 0};
    pendingWebCursorRef.current = null;
    imagesRef.current = [];
    setSelection(undefined);
    setDraft('');
    setOnListLine(false);
    setImages(prev => (prev.length ? EMPTY_IMAGES : prev));
    setHeight(MIN_HEIGHT);
    void sendDraft(channelId, written, attached, () =>
      onSend(body, attached.length ? attached : undefined, opposite && working ? {queue: !queueMessages} : undefined)).then(taken => {
      // In another chat by now: it is in that chat's draft.
      if (taken || activeChannelRef.current !== channelId) return;
      const kept = draftOf(channelId);
      const pictures = withIds(draftImagesOf(channelId));
      draftRef.current = kept;
      imagesRef.current = pictures;
      setDraft(kept);
      setImages(pictures);
      applyCursor(kept.length);
    });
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

  // An unfinished @token at the caret offers kinds (Files, Folders, Skills, plus Subagents/Connectors when present)
  // when `@` is alone, narrows to a chosen kind in menu state, or searches everything when typed straight after `@`.
  const selectionNow = selectionRef.current;
  const token = selectionNow.start === selectionNow.end ? tokenAt(draft, Math.min(draft.length, caretRef.current)) : null;
  const named = token?.query;
  const [pickedKind, setPickedKind] = useState<MentionKind | null>(null);
  // Reset the chosen kind when the token goes away or the chat changes.
  useEffect(() => { if (named === undefined) setPickedKind(null); }, [named === undefined]);
  useEffect(() => { setPickedKind(null); }, [channelId]);
  const activeKind = named !== undefined ? pickedKind : null;
  const searchKind: 'all' | 'file' | 'folder' | null = activeKind === 'file' || activeKind === 'folder'
    ? activeKind
    : activeKind === null && named
      ? 'all'
      : null;
  // The files the engine found for what was typed. Until it answers what is typed now, those it found before that still
  // match stay, so the list does not jump; a late answer to something typed before is left out.
  const [found, setFound] = useState<{query: string; kind: 'all' | 'file' | 'folder'; files: Found[]}>(EMPTY_FOUND);
  const findRef = useRef(0);
  // Warm the engine's folder listing as soon as `@` is typed.
  const warmedRef = useRef(false);
  useEffect(() => {
    if (named === undefined) { warmedRef.current = false; return; }
    if (!onFindFiles || warmedRef.current) return;
    warmedRef.current = true;
    if (!searchKind) onFindFiles('').catch(() => undefined);
  }, [named !== undefined, onFindFiles, searchKind]);
  useEffect(() => {
    const asked = ++findRef.current;
    if (!onFindFiles || named === undefined || !searchKind) return;
    const rpcKind: FoundKind | undefined = searchKind === 'all' ? undefined : searchKind;
    const run = () => {
      onFindFiles(named, rpcKind).then(
        files => { if (findRef.current === asked) setFound({query: named, kind: searchKind, files}); },
        () => { if (findRef.current === asked) setFound({query: named, kind: searchKind, files: []}); },
      );
    };
    if (!named && rpcKind) {
      run();
      return;
    }
    const wait = setTimeout(run, FIND_PAUSE);
    return () => clearTimeout(wait);
  }, [named, searchKind, onFindFiles]);
  useEffect(() => { setFound(prev => (prev.query || prev.files.length || prev.kind !== 'all' ? EMPTY_FOUND : prev)); }, [channelId]);
  const loadingFiles = !!onFindFiles && !!searchKind && (found.kind !== searchKind || found.query !== (named ?? ''));
  const files = useMemo(() => {
    if (!onFindFiles || named === undefined || !searchKind) return [];
    if (found.kind === searchKind && found.query === named) return found.files;
    if (named) {
      const pool = searchKind === 'all' ? found.files : found.files.filter(item => item.folder === (searchKind === 'folder'));
      return rank(named, pool, item => ({name: baseName(item), more: [item.path]}));
    }
    return [];
  }, [named, searchKind, onFindFiles, found]);
  const offered = useMemo<Offer[]>(() => (named !== undefined
    ? offersFor(named, {mentions, skills: leadActions, connectors, files, goal, kind: activeKind, hasFiles: !!onFindFiles}) : []),
  [named, mentions, leadActions, connectors, files, goal, activeKind, onFindFiles]);
  const offering = named !== undefined && !mentionsClosed && (offered.length > 0 || activeKind !== null);
  const picked = offered.length ? Math.max(0, Math.min(mentionPicked, offered.length - 1)) : 0;
  // The lists load as soon as an `@` is typed, so they are there when the menu opens.
  const naming = named !== undefined;
  const onEnsureLeadActionsRef = useRef(onEnsureLeadActions);
  onEnsureLeadActionsRef.current = onEnsureLeadActions;
  useEffect(() => { if (naming) onEnsureLeadActionsRef.current?.(); }, [naming]);
  // A menu closed with Esc or a click outside comes back as soon as the name is typed on (cleared in `change`).
  // The arrows start from the first offer.
  useEffect(() => { setMentionPicked(0); }, [named, activeKind]);
  useEffect(() => {
    if (!offering) { setMentionAnchor(null); setMentionPicked(0); return; }
    let open = true;
    measure(box).then(rect => { if (open) setMentionAnchor(rect); });
    return () => { open = false; };
  }, [offering]);
  const closeMentions = useCallback(() => setMentionsClosed(true), []);
  const backToKinds = useCallback(() => {
    setPickedKind(null);
    setMentionPicked(0);
    requestAnimationFrame(() => input.current?.focus());
  }, []);
  /** The pick takes the place of the `@token` at the caret; the rest of the draft stays, and the caret goes after it. */
  const take = (offer: Offer) => {
    if (offer.kind === 'category') {
      setPickedKind(offer.target);
      setMentionPicked(0);
      requestAnimationFrame(() => input.current?.focus());
      return;
    }
    const text = draftRef.current;
    const at = tokenAt(text, Math.min(text.length, caretRef.current));
    if (!at) return;
    setPickedKind(null);
    // A CLI takes its goal command only first in a message: the rest of the draft becomes the goal.
    if (offer.kind === 'goal') {
      startWith(offer.command, text.slice(0, at.start) + text.slice(at.end));
      return;
    }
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

  /** Puts `command` first in the draft, before what is written, with the caret at the end. */
  const startWith = useCallback((command: string, text = draftRef.current) => {
    const rest = text.trim();
    const next = rest.startsWith(`${command} `) || rest === command ? `${rest} ` : `${command} ${rest}${rest ? ' ' : ''}`;
    draftRef.current = next;
    setDraft(next);
    if (web) applyCursor(next.length);
    else { caretRef.current = next.length; selectionRef.current = {start: next.length, end: next.length}; }
    requestAnimationFrame(() => input.current?.focus());
  }, []);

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
    if (dictationOn) {
      endDictation();
      return;
    }
    // The microphone is being opened for the model: it is on in a moment.
    if (live) return;
    input.current?.focus();
    if (speech) {
      // The model on this computer writes: all it heard so far comes each time, and goes after what the draft held. It
      // goes on in this chat while others are open.
      startDictating(speech, channelId);
      return;
    }
    const session = ++dictationSessionRef.current;
    dictationBaseRef.current = draftRef.current;
    dictationFinalRef.current = '';
    dictationInterimRef.current = '';
    const syncSpeech = () => {
      if (dictationSessionRef.current !== session) return;
      const spoken = joinSpeech(dictationFinalRef.current, dictationInterimRef.current);
      showSpoken(joinSpeech(dictationBaseRef.current, spoken));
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
        setSystemOn(false);
      },
      onError: () => {
        if (dictationSessionRef.current !== session) return;
        stopDictationRef.current = null;
        setSystemOn(false);
      },
    });
    if (stop) {
      stopDictationRef.current = stop;
      setSystemOn(true);
    }
  };

  /** Returns true for a key it used. */
  const onKey = ({key, shift, mod}: KeyInfo): boolean => {
    if (offering) {
      if (key === 'Backspace' && activeKind !== null && named === '') {
        backToKinds();
        return true;
      }
      if (key === 'Escape' && activeKind !== null) {
        backToKinds();
        return true;
      }
      if (offered.length > 0) {
        if (key === 'ArrowDown' || key === 'ArrowUp') {
          setMentionPicked((picked + (key === 'ArrowDown' ? 1 : offered.length - 1)) % offered.length);
          return true;
        }
        if (key === 'Tab' || (key === 'Enter' && !shift && !mod)) { take(offered[picked]); return true; }
      }
    }
    const offer = !draftRef.current && suggested;
    if (offer && key === 'Tab' && !mod && !shift) { startWith(offer, ''); return true; }
    if (key === 'Tab' && !mod) {
      const edited = indentMarkdownList(draftRef.current, caretRef.current, shift);
      if (edited) {
        draftRef.current = edited.text;
        caretRef.current = edited.cursor;
        selectionRef.current = {start: edited.cursor, end: edited.cursor};
        setDraft(edited.text);
        setOnListLine(isMarkdownListLine(edited.text, edited.cursor));
        applyCursor(edited.cursor);
        return true;
      }
      if (isMarkdownListLine(draftRef.current, caretRef.current)) return true;
    }
    if (key === 'Enter') {
      // Send with Enter: Enter sends, ⌘↩ sends the other way. Off: ⌘↩ sends, ⇧⌘↩ sends the other way. A new line is
      // the field's own.
      const plain = sendWithEnter ? !shift && !mod : mod && !shift;
      if (plain || (sendWithEnter ? mod && !shift : mod && shift)) {
        if (!offer || Date.now() - suggestedAt.current >= SUGGESTION_SETTLES) send(!plain);
        return true;
      }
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
  const hasSuggestion = !!suggested;
  const canBackToKinds = offering && activeKind !== null && named === '';
  // The keys that choose what is offered are the field's own again once nothing is.
  const desktopKeys = useMemo(() => {
    if (!desktop) return {};
    const wanted: WantedKey[] = sendWithEnter
      ? ['Escape', 'Enter', {key: 'Enter', mod: true}]
      : ['Escape', {key: 'Enter', mod: true}, {key: 'Enter', mod: true, shift: true}];
    const listKeys: WantedKey[] = onListLine && !offering ? ['Tab', {key: 'Tab', shift: true}] : hasSuggestion ? ['Tab'] : [];
    const choosing: WantedKey[] = ['ArrowUp', 'ArrowDown', 'Tab', ...(sendWithEnter ? [] : ['Enter']), ...(canBackToKinds ? ['Backspace'] : [])];
    return keyProps(offering ? [...wanted, ...choosing] : [...wanted, ...listKeys], info => onKeyRef.current(info));
  }, [sendWithEnter, offering, onListLine, hasSuggestion, canBackToKinds]);

  const closePlus = useCallback(() => { plusMeasureRef.current++; setPlusAnchor(null); }, []);
  const anchorsRef = useRef({plus: plusAnchor, access: accessAnchor, dictation: dictationAnchor});
  anchorsRef.current = {plus: plusAnchor, access: accessAnchor, dictation: dictationAnchor};
  const openPlus = useCallback(() => {
    if (anchorsRef.current.plus) { closePlus(); return; }
    onEnsureLeadActionsRef.current?.();
    const token = ++plusMeasureRef.current;
    measure(plus).then(rect => { if (plusMeasureRef.current === token) setPlusAnchor(rect); });
  }, [closePlus]);
  const accessMeasureRef = useRef(0);
  const closeAccess = useCallback(() => { accessMeasureRef.current++; setAccessAnchor(null); }, []);
  const openAccess = useCallback(() => {
    if (anchorsRef.current.access) { closeAccess(); return; }
    const token = ++accessMeasureRef.current;
    measure(accessRef).then(rect => { if (accessMeasureRef.current === token) setAccessAnchor(rect); });
  }, [closeAccess]);
  const closeDictationMenu = useCallback(() => { dictationMeasureRef.current++; setDictationAnchor(null); }, []);
  const dictationRef = useRef(dictation);
  dictationRef.current = dictation;
  const openDictationMenu = useCallback(() => {
    if (anchorsRef.current.dictation) { closeDictationMenu(); return; }
    dictationRef.current?.loadDevices().then(setDictationDevices, () => setDictationDevices([]));
    const token = ++dictationMeasureRef.current;
    measure(micMenuRef).then(rect => { if (dictationMeasureRef.current === token) setDictationAnchor(rect); });
  }, [closeDictationMenu]);
  const pickFiles = useCallback(() => onPickFile(insertPath), [onPickFile, insertPath]);
  const pickFolder = useMemo(
    () => (onAddFolder ?? (onPickFolder ? () => onPickFolder(insertPath) : undefined)),
    [onAddFolder, onPickFolder, insertPath],
  );
  const folderLabel = onAddFolder ? 'Add folder…' : 'Folder';

  const isDirect = !!agentName;
  const leadName = agentName ?? 'Lead';
  const dictateAvailable = !!speech || canDictate();
  const micTip = dictateAvailable ? (dictationLoading ? 'Loading dictation\u2026' : dictationOn ? 'Stop dictation' : 'Dictate') : 'Dictation is unavailable in this browser';
  const empty = !draft.trim() && images.length === 0 && !suggested;
  const accessLabel = ACCESS.find(option => option.id === access)?.label ?? access;
  const sendTip = working && tips.alternate ? `${tips.send} · ${tips.alternate} to ${queueMessages ? 'steer' : 'queue'}` : tips.send;

  const toggleDictationRef = useRef(toggleDictation);
  toggleDictationRef.current = toggleDictation;
  const stableToggleDictation = useCallback(() => toggleDictationRef.current(), []);
  const sendRef = useRef(send);
  sendRef.current = send;
  const stableSend = useCallback(() => sendRef.current(), []);
  const leftGripHover = useMemo(
    () => hoverProps(over => setSideHovered(over ? 'left' : current => (current === 'left' ? null : current))),
    [],
  );
  const rightGripHover = useMemo(
    () => hoverProps(over => setSideHovered(over ? 'right' : current => (current === 'right' ? null : current))),
    [],
  );
  const onFocusRef = useRef(onFocus);
  onFocusRef.current = onFocus;
  const systemOnRef = useRef(systemOn);
  systemOnRef.current = systemOn;
  const stopSystemRef = useRef(stopSystem);
  stopSystemRef.current = stopSystem;
  const handleInputFocus = useCallback(() => {
    setFocused(true);
    onFocusRef.current?.();
  }, []);
  const handleInputBlur = useCallback(() => {
    setFocused(false);
    if (desktop && systemOnRef.current) stopSystemRef.current(false);
  }, []);
  const handleSelectionChange = useCallback((event: NativeSyntheticEvent<{selection: {start: number; end: number}}>) => {
    const nextSel = event.nativeEvent.selection;
    selectionRef.current = nextSel;
    caretRef.current = nextSel.end;
    setOnListLine(isMarkdownListLine(draftRef.current, nextSel.end));
    if (draftRef.current.includes('@')) {
      const nextCaret = nextSel.start === nextSel.end ? nextSel.end : -1;
      setCaretSeen(prev => (prev === nextCaret ? prev : nextCaret));
    }
    setSelection(prev => (prev ? undefined : prev));
  }, []);
  const queuedCount = queuedItems?.length ?? 0;
  const barItems = queuedCount > 0 ? queuedItems! : null;

  return <View style={[styles.wrap, {paddingHorizontal: side}]} onLayout={onTrayLayout}>
    {/* The line over the box, as wide as it: the git buttons or an agent's permission question. It keeps its room
        whether or not anything is on it, so neither the box nor the chat moves as they come and go, and it is inside
        this view's bounds, where a Mac gives a view its clicks, its hover and its tooltip. A question to the person
        grows it to the card of its options while it waits. */}
    <View pointerEvents="box-none" style={[styles.over, {width: '100%', maxWidth: preferredWidth}]}>
      {above}
    </View>
    {barItems ? <ComposerQueueBar items={barItems} preferredWidth={preferredWidth}
      onSendNow={onSendNow} onEditQueued={onEditQueued} onCancelQueued={onCancelQueued} /> : null}
    <View ref={box} onLayout={onBoxLayout} style={[styles.box, {width: '100%', maxWidth: preferredWidth}, (focused || !!resizingX) && {borderColor: colors.muted}]} collapsable={false}>
      {wideEnoughToResizeX && <View {...panLeft.panHandlers} {...leftGripHover}
        accessibilityLabel="Resize message box width" style={[styles.sideStrip, styles.sideLeft, cursorStyle('col-resize')]}>
        <SideGrip active={sideHovered === 'left' || resizingX === 'left'} />
      </View>}
      {wideEnoughToResizeX && <View {...panRight.panHandlers} {...rightGripHover}
        accessibilityLabel="Resize message box width" style={[styles.sideStrip, styles.sideRight, cursorStyle('col-resize')]}>
        <SideGrip active={sideHovered === 'right' || resizingX === 'right'} />
      </View>}
      {extraFolders && extraFolders.length > 0 ? (
        <ComposerFolders extraFolders={extraFolders} working={working} onRemoveFolder={onRemoveFolder} />
      ) : null}
      {images.length > 0 && (
        <ComposerThumbs images={images} onPreview={setPreviewImageUri} onRemove={removeImage} />
      )}
      <View style={styles.inputRow}>
        <TextInput ref={input} multiline {...noFocusRing} value={draft} onChangeText={change}
          placeholder={dictationLoading ? 'Loading dictation…' : writing ? 'Listening…' : disconnected ? disconnected : suggested ? suggested : isDirect ? `Message ${leadName}…` : 'Message the lead…'}
          placeholderTextColor={colors.placeholder} selectionColor={windows ? undefined : colors.selection}
          accessibilityLabel={isDirect ? `Message ${leadName}` : 'Message to the lead'}
          selection={selection}
          onSelectionChange={handleSelectionChange}
          onFocus={handleInputFocus}
          // System dictation stops when the field loses focus; only clear its button state.
          // Local model dictation stays on until explicitly stopped (even if focus leaves for Settings or another app).
          onBlur={handleInputBlur}
          onKeyPress={onKeyPress} {...desktopKeys}
          {...(macos ? {pastedTypes: MACOS_PASTED_TYPES, onPaste: handleNativePaste, hideVerticalScrollIndicator: true} : {})}
          scrollEnabled={desktop || shownHeight >= MAX_HEIGHT}
          style={[styles.text, styles.input, desktop ? styles.inputDesktop : {height: shownHeight}, writing && styles.heard]} />
      </View>
      <ComposerFooter
        remote={remote}
        plusRef={plus}
        accessRef={accessRef}
        micMenuRef={micMenuRef}
        plusOpen={!!plusAnchor}
        accessOpen={!!accessAnchor}
        accessLabel={accessLabel}
        working={working}
        empty={empty}
        isDirect={isDirect}
        leadName={leadName}
        stopTip={tips.stop}
        sendTip={sendTip}
        disconnected={disconnected}
        dictateAvailable={dictateAvailable}
        dictationOn={dictationOn}
        dictationLoading={dictationLoading}
        micTip={micTip}
        hasDictation={!!dictation}
        dictationOpen={!!dictationAnchor}
        onOpenPlus={openPlus}
        onOpenAccess={openAccess}
        onStop={onStop}
        onToggleDictation={stableToggleDictation}
        onOpenDictationMenu={openDictationMenu}
        onSend={stableSend}
      />
    </View>
    {previewImageUri && <ImageLightbox uri={previewImageUri} onClose={closeImagePreview} />}
    {plusAnchor && <PlusMenu anchor={plusAnchor} leadName={leadName} actions={leadActions ?? []} goal={goal}
      onPickFiles={pickFiles} onPickFolder={pickFolder} folderLabel={folderLabel} onPickGoal={() => { if (goal) startWith(goal); }} onPickAction={insertAction} onClose={closePlus} />}
    {accessAnchor && <AccessMenu anchor={accessAnchor} access={access} onPick={onAccess} onClose={closeAccess} />}
    {dictation && dictationAnchor && <DictationMenu anchor={dictationAnchor} controls={dictation} devices={dictationDevices} onClose={closeDictationMenu} />}
    {offering && mentionAnchor && <OfferMenu anchor={mentionAnchor} offers={offered} picked={picked}
      activeKind={activeKind} query={named ?? ''} loading={loadingFiles}
      onPick={take} onBack={backToKinds} onClose={closeMentions} />}
  </View>;
}));

const useStyles = themed(colors => StyleSheet.create({
  wrap: {paddingTop: 2, paddingBottom: 14, backgroundColor: 'transparent'},
  over: {alignSelf: 'center', minHeight: 32, marginBottom: 6, flexDirection: 'row', alignItems: 'center', paddingHorizontal: 6},
  queueBar: {alignSelf: 'center', height: 36, marginBottom: 6, flexDirection: 'row', alignItems: 'center', gap: 10, paddingLeft: 14, paddingRight: 8,
    borderRadius: 11, backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  queueCopy: {flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 8},
  queueCount: {flexShrink: 0, fontSize: 13, fontWeight: '500', color: colors.text, fontVariant: ['tabular-nums']},
  queuePreview: {flex: 1, minWidth: 0, fontSize: 13, color: colors.muted},
  queueActions: {flexShrink: 0, flexDirection: 'row', alignItems: 'center', gap: 2},
  queueBtn: {width: 26, height: 26, borderRadius: 6, alignItems: 'center', justifyContent: 'center'},
  box: {alignSelf: 'center', backgroundColor: colors.composer, borderRadius: 16,
    paddingTop: 12, borderWidth: 1, borderColor: colors.inputBorder,
    shadowColor: colors.shadow, shadowOpacity: 0.08, shadowRadius: 10, shadowOffset: {width: 0, height: 3}},
  sideStrip: {position: 'absolute', top: 10, bottom: 10, width: 10, alignItems: 'center', justifyContent: 'center', zIndex: 3},
  sideLeft: {left: -5},
  sideRight: {right: -5},
  sideGrip: {width: 3, height: 24, borderRadius: 1.5, backgroundColor: colors.muted},
  text: {fontSize: 15, lineHeight: LINE, color: colors.text},
  contextFolders: {flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 6, marginHorizontal: 14, marginBottom: 8},
  contextFolderChip: {height: 26, maxWidth: 240, flexDirection: 'row', alignItems: 'center', gap: 6, paddingLeft: 8, paddingRight: 4, borderRadius: 8,
    backgroundColor: colors.fill, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  contextFolderChipStatic: {paddingRight: 9},
  contextFolderName: {fontSize: 12.5, fontWeight: '500', color: colors.text, flexShrink: 1},
  contextFolderRemove: {width: 18, height: 18, borderRadius: 5, alignItems: 'center', justifyContent: 'center'},
  thumbs: {flexDirection: 'row', flexWrap: 'wrap', alignItems: 'flex-start', gap: 8, marginHorizontal: 12, marginBottom: 8},
  thumbWrap: {position: 'relative'},
  thumbPress: {borderRadius: 8},
  thumbRemove: {position: 'absolute', top: -5, right: -5, width: 18, height: 18, borderRadius: 9, alignItems: 'center', justifyContent: 'center', zIndex: 2},
  input: {flex: 1, minWidth: 0, marginTop: 0, marginRight: 16, paddingTop: 2, paddingBottom: 2, paddingHorizontal: 0, textAlignVertical: 'top',
    backgroundColor: 'transparent', borderWidth: 0},
  inputDesktop: {minHeight: MIN_HEIGHT, maxHeight: MAX_HEIGHT},
  // What the model has written while it still listens: faint, until dictation is stopped.
  heard: {color: colors.placeholder},
  inputRow: {flexDirection: 'row', alignItems: 'flex-start', paddingLeft: 16},
  row: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 28, marginTop: 10, marginBottom: 8, paddingLeft: 8, paddingRight: 10},
  // + and Access sit together at the left of the foot.
  rowLeft: {flexDirection: 'row', alignItems: 'center', gap: 2},
  plus: {width: 28, height: 28, alignItems: 'center', justifyContent: 'center'},
  spacer: {flex: 1, minWidth: 0},
  micGroup: {flexDirection: 'row', alignItems: 'center', gap: 1},
  mic: {width: 28, height: 28, alignItems: 'center', justifyContent: 'center'},
  micChevron: {width: 18, height: 24, borderRadius: 6, alignItems: 'center', justifyContent: 'center'},
  micDisabled: {opacity: 0.45},
  send: {width: 28, height: 28, alignItems: 'center', justifyContent: 'center'},
  sendDisabled: {opacity: 0.35},
  stopSquare: {width: 9, height: 9, borderRadius: 2, backgroundColor: colors.onInk},
  stopSquareMuted: {width: 9, height: 9, borderRadius: 2, backgroundColor: colors.text},
  plusMenu: {paddingVertical: 6},
  mention: {height: 29, marginHorizontal: 8, borderRadius: 6, flexDirection: 'row', alignItems: 'center', gap: 8, paddingHorizontal: 8},
  mentionName: {flexShrink: 1, maxWidth: '62%', fontSize: 14.5, color: colors.text},
  mentionDetail: {flex: 1, minWidth: 0, fontSize: 12.5, color: colors.muted},
  mentionArrow: {flex: 1, alignItems: 'flex-end'},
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
