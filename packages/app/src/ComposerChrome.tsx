import React, {memo, useCallback, useEffect, useRef, useState} from 'react';
import {ActivityIndicator, Animated, Easing, StyleSheet, Text, View} from 'react-native';
import {CircleFill} from './Avatar';
import {Hoverable, Tip} from './controls';
import {fileUri, hoverProps, secondaryProps} from './host';
import {Icon} from './Icon';
import {ImageContextMenu, openImageContextMenu} from './ImageLightbox';
import {isControlClick, measure, type Rect} from './Menu';
import {EASE_OUT, NATIVE_DRIVER, useReducedMotion} from './motion';
import {folderName} from './projects';
/**
 * What the person has written to a channel and not sent: kept synchronously in memory for 0ms typing latency, and
 * persisted lazily to SQLite via a single coalesced debounce timer (plus immediate flushes on blur, channel switch,
 * or app quit) so typing never hammers the database. The images pasted or attached to it are kept beside the text
 * the same way: in memory for an instant return to the channel, saved shortly after each change, and fetched from
 * the engine only when a channel the snapshot says has some is opened again after a restart.
 */
import type {ImageAttachment} from './protocol';
import {themed, useTheme} from './theme';
import {COMPOSER_PICTURE, Picture} from './Thumb';

/** One queued message shown in the bar above the composer. */
export type PendingMessageItem = {id: string; preview: string; readOnly?: boolean};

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
    openImageContextMenu({uri: resolved, onOpen: openPreview, onRemove, onFallback: () => { void measure(thumbRef).then(setMenuAnchor); }});
  }, [resolved, openPreview, onRemove]);
  return <View ref={thumbRef} collapsable={false} {...hoverProps(setHovered)} style={styles.thumbWrap}>
    <Hoverable accessibilityRole="button" accessibilityLabel="Open attached image"
      onPress={event => (isControlClick(event) ? openMenu() : openPreview())} {...secondaryProps(openMenu)}
      style={({pressed}) => [styles.thumbPress, pressed && {opacity: 0.8}]}>
      <Picture uri={resolved} bounds={COMPOSER_PICTURE} />
    </Hoverable>
    {hovered ? <Hoverable accessibilityRole="button" accessibilityLabel="Remove image" hitSlop={4} onPress={onRemove}
      style={({pressed}) => [styles.thumbRemove, {backgroundColor: colors.ink}, pressed && {opacity: 0.75}]}>
      <Icon name="close" color={colors.onInk} size={11} stroke={2.4} />
    </Hoverable> : null}
    {menuAnchor ? <ImageContextMenu anchor={menuAnchor} above uri={resolved} onOpen={openPreview} onRemove={onRemove} onClose={() => setMenuAnchor(null)} />
      : null}
  </View>;
});

export function SideGrip({active}: {active: boolean}) {
  const styles = useStyles();
  const reduce = useReducedMotion();
  const opacity = useRef(new Animated.Value(active ? 1 : 0)).current;
  useEffect(() => {
    if (reduce) {
      opacity.setValue(active ? 1 : 0);
      return;
    }
    const fade = Animated.timing(opacity, {toValue: active ? 1 : 0, duration: active ? 130 : 160, easing: EASE_OUT, useNativeDriver: NATIVE_DRIVER});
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
  if (loading) return <CircleFill size={28} fill={colors.ink}><ActivityIndicator size="small" color={colors.onInk} /></CircleFill>;
  if (active) {
    return <CircleFill size={28} fill={colors.ink}>
      <Animated.View style={{opacity: pulse}}><Icon name="mic" color={colors.onInk} size={17} stroke={1.6} /></Animated.View>
    </CircleFill>;
  }
  let idleColor = colors.faint;
  if (available) idleColor = hovered ? colors.text : colors.secondary;
  return <CircleFill size={28} fill={hovered && available ? colors.fill : 'transparent'}>
    <Icon name={available ? 'mic' : 'micOff'} color={idleColor} size={17} stroke={1.6} />
  </CircleFill>;
}

export const ComposerQueueBar = memo(function ComposerQueueBar({items, preferredWidth, onSendNow, onEditQueued, onCancelQueued}: {
  items: PendingMessageItem[]; preferredWidth: number;
  onSendNow?: () => void; onEditQueued?: (id: string) => void; onCancelQueued?: (id: string) => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const latestItem = items.at(-1);
  const previewItem = items.at(0);
  if (!latestItem) return null;
  const actions: {label: string; icon: 'arrowUp' | 'pencil' | 'close'; size: number; stroke: number; onPress: () => void}[] = [];
  if (onSendNow) actions.push({label: 'Send now', icon: 'arrowUp', size: 15, stroke: 1.9, onPress: onSendNow});
  if (onEditQueued && !latestItem.readOnly) actions.push({label: 'Edit queued message', icon: 'pencil', size: 14, stroke: 1.8, onPress: () => onEditQueued(latestItem.id)});
  if (onCancelQueued) actions.push({label: 'Remove queued message', icon: 'close', size: 15, stroke: 1.8, onPress: () => onCancelQueued(latestItem.id)});
  return <View accessibilityLiveRegion="polite" style={[styles.queueBar, {width: '100%', maxWidth: preferredWidth}]}>
    <View style={styles.queueCopy}>
      <Text selectable={false} numberOfLines={1} style={styles.queueCount}>{items.length === 1 ? '1 message queued' : `${items.length} messages queued`}</Text>
      {previewItem?.preview ? <Text selectable={false} numberOfLines={1} ellipsizeMode="tail" style={styles.queuePreview}>{previewItem.preview}</Text> : null}
    </View>
    <View style={styles.queueActions}>
      {actions.map(action => <Tip key={action.label} text={action.label}><Hoverable accessibilityRole="button" accessibilityLabel={action.label} hitSlop={4}
        onPress={action.onPress} style={({hovered, pressed}) => [styles.queueBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
        {({hovered}) => <Icon name={action.icon} color={hovered ? colors.text : colors.secondary} size={action.size} stroke={action.stroke} />}
      </Hoverable></Tip>)}
    </View>
  </View>;
});

export const ComposerFolders = memo(function ComposerFolders({extraFolders, working, onRemoveFolder}: {
  extraFolders: string[]; working: boolean; onRemoveFolder?: (path: string) => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  return <View style={styles.contextFolders}>
    {extraFolders.map(path => {
      const label = folderName(path);
      return <Tip key={path} text={path}>
        <View style={[styles.contextFolderChip, !onRemoveFolder && styles.contextFolderChipStatic]}>
          <Icon name="folder" color={colors.secondary} size={13} />
          <Text selectable={false} numberOfLines={1} style={styles.contextFolderName}>{label}</Text>
          {onRemoveFolder && !working ? <Hoverable accessibilityRole="button" accessibilityLabel={`Remove folder ${label}`} hitSlop={4}
            onPress={() => onRemoveFolder(path)}
            style={({hovered, pressed}) => [styles.contextFolderRemove, hovered && {backgroundColor: colors.menuSelected}, pressed && {opacity: 0.72}]}>
            {({hovered}) => <Icon name="close" color={hovered ? colors.text : colors.muted} size={11} stroke={2.1} />}
          </Hoverable> : null}
        </View>
      </Tip>;
    })}
  </View>;
});

export const ComposerThumbs = memo(function ComposerThumbs({images, onPreview, onRemove}: {
  images: (ImageAttachment & {id: number})[]; onPreview: (uri: string) => void; onRemove: (id: number) => void;
}) {
  const styles = useStyles();
  return <View style={styles.thumbs}>
    {images.map(item => <ComposerThumb key={item.id} uri={item.uri} onPreview={onPreview} onRemove={() => onRemove(item.id)} />)}
  </View>;
});

function micAccessibilityLabel(loading: boolean, on: boolean, available: boolean): string {
  if (loading) return 'Loading dictation';
  if (on) return 'Stop dictation';
  return available ? 'Dictate' : 'Dictation is unavailable in this browser';
}

function sendAccessibilityLabel(working: boolean, isDirect: boolean, leadName: string): string {
  if (!working) return 'Send';
  return isDirect ? `Send to ${leadName}` : 'Send to lead';
}

function FooterLeft({remote, plusRef, accessRef, plusOpen, accessOpen, accessLabel, onOpenPlus, onOpenAccess}: {
  remote?: boolean; plusRef: React.RefObject<View | null>; accessRef: React.RefObject<View | null>;
  plusOpen: boolean; accessOpen: boolean; accessLabel: string; onOpenPlus: () => void; onOpenAccess: () => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  if (remote) return <View style={styles.rowLeft} />;
  return <View style={styles.rowLeft}>
    <View ref={plusRef} collapsable={false}>
      <Tip text="Add files, folder, or skills">
        <Hoverable accessibilityRole="button" accessibilityLabel="Add files, folder, or skills" accessibilityState={{expanded: plusOpen}}
          hitSlop={6} onPress={onOpenPlus} style={({pressed}) => [styles.plus, pressed && {opacity: 0.65}]}>
          {({hovered}) => <CircleFill size={28} fill={hovered || plusOpen ? colors.fill : 'transparent'}>
            <Icon name="plus" color={hovered || plusOpen ? colors.text : colors.secondary} size={18} stroke={1.6} />
          </CircleFill>}
        </Hoverable>
      </Tip>
    </View>
    <View ref={accessRef} collapsable={false}>
      <Tip text="Access: what agents may do unattended">
        <Hoverable accessibilityRole="button" accessibilityLabel={`Access: ${accessLabel}`} accessibilityState={{expanded: accessOpen}}
          hitSlop={4} onPress={onOpenAccess}
          style={({hovered, pressed}) => [styles.access, (hovered || accessOpen) && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
          {({hovered}) => <>
            <Icon name="shieldCheck" color={hovered || accessOpen ? colors.text : colors.secondary} size={15} stroke={1.7} />
            <Text selectable={false} numberOfLines={1} style={[styles.accessLabel, (hovered || accessOpen) && {color: colors.text}]}>{accessLabel}</Text>
            <Icon name="chevronDown" color={hovered || accessOpen ? colors.text : colors.secondary} size={13} stroke={1.8} />
          </>}
        </Hoverable>
      </Tip>
    </View>
  </View>;
}

function FooterMic({micMenuRef, dictateAvailable, dictationOn, dictationLoading, micTip, hasDictation, dictationOpen, onToggleDictation,
  onOpenDictationMenu}: {
  micMenuRef: React.RefObject<View | null>; dictateAvailable: boolean; dictationOn: boolean; dictationLoading: boolean;
  micTip: string; hasDictation: boolean; dictationOpen: boolean; onToggleDictation: () => void; onOpenDictationMenu: () => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  return <View style={styles.micGroup}>
    <Tip text={micTip}>
      <Hoverable accessibilityRole="button" focusable={false} accessibilityLabel={micAccessibilityLabel(dictationLoading, dictationOn, dictateAvailable)}
        accessibilityState={{disabled: !dictateAvailable, selected: dictationOn}} disabled={!dictateAvailable} hitSlop={6} onPress={onToggleDictation}
        style={({pressed}) => [styles.mic, !dictateAvailable && styles.micDisabled, pressed && dictateAvailable && {opacity: 0.72}]}>
        {({hovered}) => <DictateGlyph active={dictationOn} loading={dictationLoading} hovered={hovered} available={dictateAvailable} />}
      </Hoverable>
    </Tip>
    {hasDictation ? <View ref={micMenuRef} collapsable={false}>
      <Tip text="Dictation options">
        <Hoverable accessibilityRole="button" focusable={false} accessibilityLabel="Dictation options" accessibilityState={{expanded: dictationOpen}}
          hitSlop={4} onPress={onOpenDictationMenu}
          style={({hovered, pressed}) => [styles.micChevron, (hovered || dictationOpen) && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
          {({hovered}) => <Icon name="chevronDown" color={hovered || dictationOpen ? colors.text : colors.secondary} size={12} stroke={1.8} />}
        </Hoverable>
      </Tip>
    </View> : null}
  </View>;
}

export const ComposerFooter = memo(function ComposerFooter(props: {
  remote?: boolean; plusRef: React.RefObject<View | null>; accessRef: React.RefObject<View | null>; micMenuRef: React.RefObject<View | null>;
  plusOpen: boolean; accessOpen: boolean; accessLabel: string; working: boolean; empty: boolean; isDirect: boolean; leadName: string;
  stopTip: string; sendTip: string; disconnected?: string | null; dictateAvailable: boolean; dictationOn: boolean; dictationLoading: boolean;
  micTip: string; hasDictation: boolean; dictationOpen: boolean;
  onOpenPlus: () => void; onOpenAccess: () => void; onStop: () => void; onToggleDictation: () => void; onOpenDictationMenu: () => void; onSend: () => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const sendDisabled = props.empty || Boolean(props.disconnected);
  return <View style={styles.row}>
    <FooterLeft remote={props.remote} plusRef={props.plusRef} accessRef={props.accessRef} plusOpen={props.plusOpen} accessOpen={props.accessOpen}
      accessLabel={props.accessLabel} onOpenPlus={props.onOpenPlus} onOpenAccess={props.onOpenAccess} />
    <View style={styles.spacer} />
    {props.working ? <Tip text={props.stopTip}>
      <Hoverable accessibilityRole="button" accessibilityLabel={props.isDirect ? `Stop ${props.leadName}` : 'Stop the team'} hitSlop={6}
        onPress={props.onStop}
        style={({hovered, pressed}) => [styles.send, hovered && {opacity: 0.88}, pressed && {opacity: 0.72}]}>
        <CircleFill size={28} fill={props.empty ? colors.ink : colors.fill}>
          <View style={props.empty ? styles.stopSquare : styles.stopSquareMuted} />
        </CircleFill>
      </Hoverable>
    </Tip> : null}
    <FooterMic micMenuRef={props.micMenuRef} dictateAvailable={props.dictateAvailable} dictationOn={props.dictationOn}
      dictationLoading={props.dictationLoading}
      micTip={props.micTip} hasDictation={props.hasDictation} dictationOpen={props.dictationOpen} onToggleDictation={props.onToggleDictation}
        onOpenDictationMenu={props.onOpenDictationMenu} />
    <Tip text={props.disconnected && props.disconnected.length > 0 ? props.disconnected : props.sendTip}>
      <Hoverable accessibilityRole="button" accessibilityLabel={sendAccessibilityLabel(props.working, props.isDirect, props.leadName)}
        accessibilityState={{disabled: sendDisabled}} disabled={sendDisabled} hitSlop={6} onPress={props.onSend}
        style={({hovered, pressed}) => [styles.send, sendDisabled && styles.sendDisabled, hovered && !sendDisabled && {opacity: 0.88}, pressed
          && !sendDisabled && {opacity: 0.72}]}>
        <CircleFill size={28} fill={colors.ink}><Icon name="arrowUp" color={colors.onInk} size={15} stroke={2.2} /></CircleFill>
      </Hoverable>
    </Tip>
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  queueBar: {alignSelf: 'center', height: 36, marginBottom: 6, flexDirection: 'row', alignItems: 'center', gap: 10, paddingLeft: 14, paddingRight: 8,
    borderRadius: 11, backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  queueCopy: {flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 8},
  queueCount: {flexShrink: 0, fontSize: 13, fontWeight: '500', color: colors.text, fontVariant: ['tabular-nums']},
  queuePreview: {flex: 1, minWidth: 0, fontSize: 13, color: colors.muted},
  queueActions: {flexShrink: 0, flexDirection: 'row', alignItems: 'center', gap: 2},
  queueBtn: {width: 26, height: 26, borderRadius: 6, alignItems: 'center', justifyContent: 'center'},
  sideGrip: {width: 3, height: 24, borderRadius: 1.5, backgroundColor: colors.muted},
  contextFolders: {flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 6, marginHorizontal: 14, marginBottom: 8},
  contextFolderChip: {height: 26, maxWidth: 240, flexDirection: 'row', alignItems: 'center', gap: 6, paddingLeft: 8, paddingRight: 4, borderRadius: 8,
    backgroundColor: colors.fill, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  contextFolderChipStatic: {paddingRight: 9},
  contextFolderName: {fontSize: 12.5, fontWeight: '500', color: colors.text, flexShrink: 1},
  contextFolderRemove: {width: 18, height: 18, borderRadius: 5, alignItems: 'center', justifyContent: 'center'},
  thumbs: {flexDirection: 'row', flexWrap: 'wrap', alignItems: 'flex-start', gap: 8, marginHorizontal: 12, marginBottom: 8},
  thumbWrap: {position: 'relative'}, thumbPress: {borderRadius: 8},
  thumbRemove: {position: 'absolute', top: -5, right: -5, width: 18, height: 18, borderRadius: 9, alignItems: 'center', justifyContent: 'center', zIndex: 2},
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
  access: {flexDirection: 'row', alignItems: 'center', gap: 5, height: 28, paddingLeft: 8, paddingRight: 7, borderRadius: 14},
  accessLabel: {fontSize: 13.5, color: colors.secondary},
}));
