import React, {forwardRef, memo, useCallback, useEffect, useImperativeHandle, useRef, useState} from 'react';
import {StyleSheet, TextInput, View} from 'react-native';
import {ComposerFolders, ComposerFooter, ComposerQueueBar, ComposerThumbs, DictateGlyph, SideGrip, type PendingMessageItem} from './ComposerChrome';
import {AccessMenu, DictationMenu, OfferMenu, PlusMenu, type DictationControls, type Speech} from './ComposerMenus';
import {dictating, stopDictating} from './dictating';
import {canDictate, cursorStyle, desktop, hoverProps, macos, noFocusRing, windows} from './host';
import {ImageLightbox} from './ImageLightbox';
import {measure, type Rect} from './Menu';
import {useViewport} from './Portal';
import type {Access, Connector, DictationDevice, Found, FoundKind, ImageAttachment, Skill} from './protocol';
import {ACCESS, type Mention} from './team';
import {themed, useTheme} from './theme';
import {COMPOSER_WIDTH, isImagePasteFile, LINE, MAX_HEIGHT, MIN_HEIGHT, useComposerDraft} from './useComposerDraft';
import {useComposerDictation, useComposerKeys, useComposerMentions, useSideResize} from './useComposerHooks';

export {COMPOSER_WIDTH, DictateGlyph, type DictationControls, type PendingMessageItem, type Speech};

/** What the shortcuts do to the composer from outside it. */
export type ComposerHandle = {focus: () => void; putDraft: (text: string) => void};

export type ComposerProps = {
  channelId: string; working: boolean; sendWithEnter: boolean; agentName?: string; autoFocus?: boolean;
  /** Tooltips, with the shortcuts as they are now. `alternate` is the chord that sends the other way while the team
   * works (queued instead of steering, or the reverse). */
  tips: {send: string; stop: string; alternate?: string}; queueMessages: boolean;
  /** `queue`, only while the team works: this one message is queued (true) or steers the run (false). */
  /** Says whether the engine took the message: one it did not take goes back in the box. */
  onSend: (body: string, images?: ImageAttachment[], options?: {queue?: boolean}) => Promise<boolean>; onStop: () => void;
  /** The person's messages waiting for the lead's next turn, oldest first. */
  queuedItems?: PendingMessageItem[]; onSendNow?: () => void; onEditQueued?: (id: string) => void; onCancelQueued?: (id: string) => void;
  /** Shown over the box: the git buttons or an agent's permission prompt. */
  above?: React.ReactNode; access: Access; onAccess: (access: Access) => void;
  /** The lead CLI's MCP connectors, offered by `@` with its subagents and skills. */
  connectors?: Connector[]; goal?: string | null; onFindFiles?: (query: string, kind?: FoundKind) => Promise<Found[]>;
  /** Opens the folder browser on files; `insert` puts the chosen path in the draft. */
  onPickFile: (insert: (relative: string) => void) => void; onPickFolder?: (insert: (relative: string) => void) => void;
  /** Extra context folders attached to this chat only: its project's own folders are left out. */
  extraFolders?: string[]; onAddFolder?: () => void; onRemoveFolder?: (path: string) => void;
  /** The subagents at work: `@` offers them, and what opens with one's handle is written to it. */
  mentions?: Mention[]; leadActions?: Skill[]; onEnsureLeadActions?: () => void;
  /** Persisted horizontal width from Settings, if the person dragged the sides. */
  savedWidth?: number | null; onSaveWidth?: (width: number) => void; onHeld?: (open: boolean) => void; onFocus?: () => void;
  /** Dictation by the model on this computer, where the person turned it on: the mic then writes with it instead of
   * the system's dictation. */
  speech?: Speech; dictation?: DictationControls; remote?: boolean; suggestion?: string | null; disconnected?: string | null;
};

type Overlay =
  | {kind: 'none'}
  | {kind: 'plus'; anchor: Rect}
  | {kind: 'access'; anchor: Rect}
  | {kind: 'dictation'; anchor: Rect; devices: DictationDevice[]}
  | {kind: 'preview'; uri: string};

const MACOS_PASTED_TYPES: ('image' | 'fileUrl' | 'string')[] = ['image', 'fileUrl', 'string'];

function composerPlaceholder(opts: {
  loading: boolean; writing: boolean; disconnected?: string | null; suggested: string | null; isDirect: boolean; leadName: string;
}): string {
  if (opts.loading) return 'Loading dictation…';
  if (opts.writing) return 'Listening…';
  if (opts.disconnected) return opts.disconnected;
  if (opts.suggested) return opts.suggested;
  return opts.isDirect ? `Message ${opts.leadName}…` : 'Message the lead…';
}

function composerMicTip(available: boolean, loading: boolean, on: boolean): string {
  if (!available) return 'Dictation is unavailable in this browser';
  if (loading) return 'Loading dictation\u2026';
  return on ? 'Stop dictation' : 'Dictate';
}

function useComposerOverlays(onEnsureLeadActions?: () => void, dictation?: DictationControls, onHeld?: (open: boolean) => void) {
  const [overlay, setOverlay] = useState<Overlay>({kind: 'none'});
  const tokenRef = useRef(0);
  useEffect(() => { onHeld?.(overlay.kind !== 'none'); }, [overlay.kind, onHeld]);
  useEffect(() => () => onHeld?.(false), [onHeld]);
  const closeOverlay = useCallback(() => {
    tokenRef.current++;
    setOverlay({kind: 'none'});
  }, []);
  const openMenu = useCallback((kind: 'plus' | 'access' | 'dictation', anchorRef: React.RefObject<View | null>) => {
    if (overlay.kind === kind) {
      closeOverlay();
      return;
    }
    if (kind === 'plus') onEnsureLeadActions?.();
    const token = ++tokenRef.current;
    const devicesPromise = kind === 'dictation' && dictation
      ? dictation.loadDevices().catch(() => [] as DictationDevice[])
      : Promise.resolve([] as DictationDevice[]);
    void Promise.all([measure(anchorRef), devicesPromise]).then(([anchor, devices]) => {
      if (tokenRef.current !== token) return;
      if (kind === 'dictation') setOverlay({kind: 'dictation', anchor, devices});
      else setOverlay({kind, anchor});
    });
  }, [overlay.kind, closeOverlay, onEnsureLeadActions, dictation]);
  return {overlay, setOverlay, closeOverlay, openMenu};
}

function ComposerOverlays(props: {
  overlay: Overlay; mentionMenu: ReturnType<typeof useComposerMentions>; draft: ReturnType<typeof useComposerDraft>;
  leadName: string; leadActions?: Skill[]; goal?: string | null; access: Access; dictation?: DictationControls;
  onPickFiles: () => void; onPickFolder?: () => void; folderLabel: string; onStartGoal: () => void; onInsertAction: (n: string) => void;
  onAccess: (a: Access) => void; onClose: () => void;
}) {
  const {overlay, mentionMenu, draft, leadName, leadActions, goal, access, dictation,
    onPickFiles, onPickFolder, folderLabel, onStartGoal, onInsertAction, onAccess, onClose} = props;
  const renderMenu = () => {
    switch (overlay.kind) {
      case 'none': return null;
      case 'preview': return <ImageLightbox uri={overlay.uri} onClose={onClose} />;
      case 'plus': return <PlusMenu anchor={overlay.anchor} leadName={leadName} actions={leadActions ?? []} goal={goal}
        onPickFiles={onPickFiles} onPickFolder={onPickFolder} folderLabel={folderLabel}
        onPickGoal={onStartGoal} onPickAction={onInsertAction} onClose={onClose} />;
      case 'access': return <AccessMenu anchor={overlay.anchor} access={access} onPick={onAccess} onClose={onClose} />;
      case 'dictation': return dictation ? <DictationMenu anchor={overlay.anchor} controls={dictation} devices={overlay.devices} onClose={onClose} /> : null;
    }
  };
  return <>
    {renderMenu()}
    {mentionMenu.offering && mentionMenu.anchor ? <OfferMenu anchor={mentionMenu.anchor} offers={mentionMenu.offered}
      picked={mentionMenu.picked} activeKind={mentionMenu.activeKind} query={mentionMenu.named ?? ''} loading={mentionMenu.loadingFiles}
      onPick={o => mentionMenu.take(o, draft.refs.current.draft, draft.refs.current.caret)}
      onBack={mentionMenu.backToKinds} onClose={mentionMenu.close} /> : null}
  </>;
}

function SideHandles({resize}: {resize: ReturnType<typeof useSideResize>}) {
  const styles = useStyles();
  if (!resize.wideEnough) return null;
  const sides = [{side: 'left' as const, pan: resize.panLeft, style: styles.sideLeft}, {side: 'right' as const, pan: resize.panRight, style: styles.sideRight}];
  return <>{sides.map(({side, pan, style}) => <View key={side} {...pan.panHandlers}
    {...hoverProps(o => resize.setSideHovered(o ? side : c => (c === side ? null : c)))}
    accessibilityLabel="Resize message box width" style={[styles.sideStrip, style, cursorStyle('col-resize')]}>
    <SideGrip active={resize.sideHovered === side || resize.resizingX === side} />
  </View>)}</>;
}

function suggestedText(opts: {
  offeredHere: string | null; answered: string | null; draft: string; imageCount: number; working: boolean;
  disconnected?: string | null; dictationOn: boolean; dictationLoading: boolean; suggestion?: string | null;
}): string | null {
  if (opts.offeredHere === opts.answered || opts.draft || opts.imageCount > 0) return null;
  if (opts.working || opts.disconnected || opts.dictationOn || opts.dictationLoading) return null;
  return opts.suggestion ?? null;
}

function macosPasteProps(appendImages: (imgs: ImageAttachment[]) => void) {
  if (!macos) return {};
  return {
    pastedTypes: MACOS_PASTED_TYPES,
    onPaste: (e: {nativeEvent: {dataTransfer: {files: {type: string; uri: string}[]}}}) => {
      const pasted = e.nativeEvent.dataTransfer.files
        .filter(isImagePasteFile)
        .map(f => ({uri: f.uri, mediaType: f.type.startsWith('image/') ? f.type : undefined}));
      if (pasted.length) appendImages(pasted);
    },
    hideVerticalScrollIndicator: true,
  };
}

function sendTipText(working: boolean, tips: ComposerProps['tips'], queueMessages: boolean): string {
  if (!working || !tips.alternate) return tips.send;
  return `${tips.send} · ${tips.alternate} to ${queueMessages ? 'steer' : 'queue'}`;
}

function ComposerBox(props: {
  box: React.RefObject<View | null>; resize: ReturnType<typeof useSideResize>; draft: ReturnType<typeof useComposerDraft>;
  dict: ReturnType<typeof useComposerDictation>; mentionMenu: ReturnType<typeof useComposerMentions>;
  focused: boolean; setFocused: (v: boolean) => void; onFocus?: () => void;
  onKeyPress: ReturnType<typeof useComposerKeys>['onKeyPress']; desktopKeys: object;
  working: boolean; extraFolders?: string[]; onRemoveFolder?: (p: string) => void; setOverlay: (o: Overlay) => void;
  placeholder: string; isDirect: boolean; leadName: string; footer: React.ReactNode;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const shownHeight = Math.min(MAX_HEIGHT, Math.max(MIN_HEIGHT, props.draft.height));
  const boxStyle = [styles.box, {width: '100%' as const, maxWidth: props.resize.preferredWidth}, (props.focused || Boolean(props.resize.resizingX)) && {borderColor: colors.muted}];
  return <View ref={props.box} onLayout={e => props.resize.onBoxLayout(e.nativeEvent.layout.width)} collapsable={false} style={boxStyle}>
    <SideHandles resize={props.resize} />
    {props.extraFolders?.length ? <ComposerFolders extraFolders={props.extraFolders} working={props.working} onRemoveFolder={props.onRemoveFolder} /> : null}
    {props.draft.images.length > 0 ? <ComposerThumbs images={props.draft.images} onPreview={uri => props.setOverlay({kind: 'preview', uri})}
      onRemove={id => props.draft.setImages(p => p.filter(i => i.id !== id))} /> : null}
    <View style={styles.inputRow}>
      <TextInput ref={props.draft.input} multiline {...noFocusRing} value={props.draft.draft}
        onChangeText={text => props.draft.changeText(text, t => {
          if (props.dict.onEdit(t)) return true;
          props.mentionMenu.reopen();
          return false;
        })}
        placeholder={props.placeholder} placeholderTextColor={colors.placeholder} selectionColor={windows ? undefined : colors.selection}
        accessibilityLabel={props.isDirect ? `Message ${props.leadName}` : 'Message to the lead'} selection={props.draft.selection}
        onSelectionChange={e => props.draft.onSelectionChange(e.nativeEvent.selection)}
        onFocus={() => {
          props.setFocused(true);
          props.onFocus?.();
        }}
        onBlur={() => {
          props.setFocused(false);
          if (desktop && props.dict.systemOn) props.dict.stopSystem(false);
        }}
        onKeyPress={props.onKeyPress} {...props.desktopKeys} {...macosPasteProps(props.draft.appendImages)}
        scrollEnabled={desktop || shownHeight >= MAX_HEIGHT}
        style={[styles.text, styles.input, desktop ? styles.inputDesktop : {height: shownHeight}, props.dict.writing && styles.heard]} />
    </View>
    {props.footer}
  </View>;
}

/**
 * Where the person writes to the lead. With Send with Enter on, Enter sends and Shift-Enter starts a new line;
 * off, Enter starts a new line and Mod-Enter sends. + (at the foot, left of Access) opens Files, Folder, Goal and Skills; the
 * mic turns voice dictation on and off. A line over the box says how many messages wait for the next turn, with Send
 * now. While the team works, the send button stops it, and Enter still sends (the message waits for the lead). On
 * macOS the field hands over only the keys it is told of (`keyDownEvents`), with exactly their modifiers, so the others
 * stay the field's own: a new line is always the field's, so its caret goes where the field put it.
 */
export const Composer = memo(forwardRef<ComposerHandle, ComposerProps>(function Composer(props, ref) {
  const {
    channelId, working, agentName, sendWithEnter, queueMessages, autoFocus, tips, onSend, onStop,
    queuedItems, onSendNow, onEditQueued, onCancelQueued, above, access, onAccess, connectors,
    goal, onFindFiles, onPickFile, onPickFolder, extraFolders, onAddFolder, onRemoveFolder, mentions,
    leadActions, onEnsureLeadActions, savedWidth, onSaveWidth, onHeld, onFocus, speech, dictation, remote, suggestion, disconnected,
  } = props;
  const styles = useStyles();
  const viewport = useViewport();
  const [focused, setFocused] = useState(false);
  /** `opposite`: sent the other way than Queue messages says, while the team works. */
  // One answered, by sending it or anything else, is not offered again while the chat has yet to say it is over.
  const [answered, setAnswered] = useState<string | null>(null);
  const box = useRef<View>(null);
  const plusRef = useRef<View>(null);
  const accessRef = useRef<View>(null);
  const micMenuRef = useRef<View>(null);

  const resize = useSideResize(savedWidth, onSaveWidth, viewport.width);
  const {overlay, setOverlay, closeOverlay, openMenu} = useComposerOverlays(onEnsureLeadActions, dictation, onHeld);
  const stopSystemRef = useRef(() => {});
  const draft = useComposerDraft({
    channelId, preferredWidth: resize.preferredWidth, boxWidth: resize.boxWidth, autoFocus, remote,
    onChannelSwitch: () => {
      stopSystemRef.current();
      closeOverlay();
    },
  });
  const dict = useComposerDictation({channelId, speech, input: draft.input, onSpoken: draft.applySpoken, getDraft: () => draft.refs.current.draft});
  stopSystemRef.current = dict.stopSystem;

  useImperativeHandle(ref, () => ({
    focus: () => draft.input.current?.focus(),
    putDraft: (text: string) => {
      const trimmed = text.trim();
      if (!trimmed) {
        draft.input.current?.focus();
        return;
      }
      const next = draft.refs.current.draft.trim() ? `${trimmed}\n${draft.refs.current.draft}` : trimmed;
      draft.setTextAt(next, next.length);
      requestAnimationFrame(() => draft.input.current?.focus());
    },
  }), [draft]);

  const mentionMenu = useComposerMentions({
    channelId, draft: draft.draft, caret: draft.refs.current.caret,
    collapsed: draft.refs.current.sel.start === draft.refs.current.sel.end,
    box, input: draft.input, mentions, leadActions, connectors, goal, onFindFiles, onEnsureLeadActions, onInsertOffer: draft.insertOffer,
  });

  const offeredHere = suggestion ? `${channelId} ${suggestion}` : null;
  useEffect(() => { if (!offeredHere) setAnswered(null); }, [offeredHere]);
  const suggested = suggestedText({
    offeredHere, answered, draft: draft.draft, imageCount: draft.images.length, working, disconnected,
    dictationOn: dict.dictationOn, dictationLoading: dict.dictationLoading, suggestion,
  });
  const suggestedAt = useRef(0);
  useEffect(() => { suggestedAt.current = Date.now(); }, [suggested]);

  const send = (opposite = false) => {
    if (disconnected) return;
    const sendOpts = opposite && working ? {queue: !queueMessages} : undefined;
    draft.submit(suggested, (body, attached) => onSend(body, attached.length ? attached : undefined, sendOpts), () => {
      dict.stopSystem();
      if (dictating()?.channelId === draft.refs.current.channelId) stopDictating();
      setAnswered(offeredHere);
    });
  };
  const {onKeyPress, desktopKeys} = useComposerKeys({mentionMenu, draft, suggested, suggestedAt, sendWithEnter, onSend: send});

  const leadName = agentName ?? 'Lead';
  const isDirect = Boolean(agentName);
  const dictateAvailable = Boolean(speech) || canDictate();
  const accessLabel = ACCESS.find(o => o.id === access)?.label ?? access;
  const pickFolder = onAddFolder ?? (onPickFolder ? () => onPickFolder(r => draft.insertToken(`\`${r}\``)) : undefined);
  const placeholder = composerPlaceholder({loading: dict.dictationLoading, writing: dict.writing, disconnected, suggested, isDirect, leadName});

  const footer = <ComposerFooter remote={remote} plusRef={plusRef} accessRef={accessRef} micMenuRef={micMenuRef}
    plusOpen={overlay.kind === 'plus'} accessOpen={overlay.kind === 'access'} accessLabel={accessLabel}
    working={working} empty={!draft.draft.trim() && draft.images.length === 0 && !suggested} isDirect={isDirect} leadName={leadName}
    stopTip={tips.stop} sendTip={sendTipText(working, tips, queueMessages)} disconnected={disconnected} dictateAvailable={dictateAvailable}
    dictationOn={dict.dictationOn} dictationLoading={dict.dictationLoading}
    micTip={composerMicTip(dictateAvailable, dict.dictationLoading, dict.dictationOn)} hasDictation={Boolean(dictation)}
    dictationOpen={overlay.kind === 'dictation'} onOpenPlus={() => openMenu('plus', plusRef)}
    onOpenAccess={() => openMenu('access', accessRef)} onStop={onStop} onToggleDictation={dict.toggleDictation}
    onOpenDictationMenu={() => openMenu('dictation', micMenuRef)} onSend={() => send()} />;

  return <View style={[styles.wrap, {paddingHorizontal: 16}]} onLayout={e => resize.onTrayLayout(e.nativeEvent.layout.width)}>
    <View pointerEvents="box-none" style={[styles.over, {width: '100%', maxWidth: resize.preferredWidth}]}>{above}</View>
    {queuedItems?.length ? <ComposerQueueBar items={queuedItems} preferredWidth={resize.preferredWidth}
      onSendNow={onSendNow} onEditQueued={onEditQueued} onCancelQueued={onCancelQueued} /> : null}
    <ComposerBox box={box} resize={resize} draft={draft} dict={dict} mentionMenu={mentionMenu} focused={focused} setFocused={setFocused}
      onFocus={onFocus} onKeyPress={onKeyPress} desktopKeys={desktopKeys} working={working} extraFolders={extraFolders}
      onRemoveFolder={onRemoveFolder} setOverlay={setOverlay} placeholder={placeholder} isDirect={isDirect} leadName={leadName} footer={footer} />
    <ComposerOverlays overlay={overlay} mentionMenu={mentionMenu} draft={draft} leadName={leadName}
      leadActions={leadActions} goal={goal} access={access} dictation={dictation}
      onPickFiles={() => onPickFile(r => draft.insertToken(`\`${r}\``))} onPickFolder={pickFolder}
      folderLabel={onAddFolder ? 'Add folder…' : 'Folder'} onStartGoal={() => { if (goal) draft.startWith(goal); }}
      onInsertAction={n => draft.insertToken(`/${n.replace(/^\/+/, '')}`)} onAccess={onAccess} onClose={closeOverlay} />
  </View>;
}));

const useStyles = themed(colors => StyleSheet.create({
  wrap: {paddingTop: 2, paddingBottom: 14, backgroundColor: 'transparent'},
  over: {alignSelf: 'center', minHeight: 32, marginBottom: 6, flexDirection: 'row', alignItems: 'center', paddingHorizontal: 6},
  box: {alignSelf: 'center', backgroundColor: colors.composer, borderRadius: 16, paddingTop: 12, borderWidth: 1, borderColor: colors.inputBorder,
    shadowColor: colors.shadow, shadowOpacity: 0.08, shadowRadius: 10, shadowOffset: {width: 0, height: 3}},
  sideStrip: {position: 'absolute', top: 10, bottom: 10, width: 10, alignItems: 'center', justifyContent: 'center', zIndex: 3},
  sideLeft: {left: -5},
  sideRight: {right: -5},
  text: {fontSize: 15, lineHeight: LINE, color: colors.text},
  input: {flex: 1, minWidth: 0, marginTop: 0, marginRight: 16, paddingTop: 2, paddingBottom: 2, paddingHorizontal: 0,
    textAlignVertical: 'top', backgroundColor: 'transparent', borderWidth: 0},
  inputDesktop: {minHeight: MIN_HEIGHT, maxHeight: MAX_HEIGHT},
  // What the model has written while it still listens: faint, until dictation is stopped.
  heard: {color: colors.placeholder},
  inputRow: {flexDirection: 'row', alignItems: 'flex-start', paddingLeft: 16},
}));
