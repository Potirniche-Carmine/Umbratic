import React, {memo, useCallback, useEffect, useRef, useState} from 'react';
import {Image, StyleSheet, Text, View} from 'react-native';
import {Pulse} from './Chat';
import {Hoverable} from './controls';
import {useEscape} from './escape';
import {noFocusRing} from './host';
import {Icon, type IconName} from './Icon';
import {Backdrop} from './Menu';
import {Appear, FadeBackdrop, SPRING} from './motion';
import {Portal, useViewport} from './Portal';
import type {BrowserFrame, BrowserSession} from './protocol';
import {themed, useTheme} from './theme';

const HEADER_HEIGHT = 42, OUTER_PAD = 24;
/** How far past its own CSS size a page may grow to fill a large window (frames arrive at 2x, so it stays sharp). */
const MAX_SCALE = 1.25;
const DEFAULT_SIZE = {width: 1280, height: 720};
type Size = {width: number; height: number};
type Slot = 0 | 1;
type SlotFrame = {uri: string; size: Size};

/** Fits a browser viewport inside the app window beside the dialog's outer padding and header, growing it up to `MAX_SCALE`. */
export function fitBrowserStage(viewport: Size, width: number, height: number): Size {
  const safeW = width > 0 ? width : DEFAULT_SIZE.width;
  const safeH = height > 0 ? height : DEFAULT_SIZE.height;
  const maxW = Math.max(240, viewport.width - OUTER_PAD * 2);
  const maxH = Math.max(160, viewport.height - OUTER_PAD * 2 - HEADER_HEIGHT);
  const scale = Math.min(MAX_SCALE, maxW / safeW, maxH / safeH);
  return {width: Math.max(1, Math.round(safeW * scale)), height: Math.max(1, Math.round(safeH * scale))};
}

export type LiveFrame = {id: string; uri: string; width: number; height: number};

type LiveFrameViewerProps<F extends LiveFrame> = {
  id: string; live: boolean; paused?: boolean;
  defaultSize?: Size; icon: IconName; dialogLabel: string; closeLabel: string; closedText: string;
  heading: string; onFrameMeta?: (frame: F) => void;
  watch: (id: string) => () => void; listen: (heard: (frame: F) => void) => () => void;
  onShown: (id: string) => void; onClose: () => void;
};

function findSlot(uris: [string | null, string | null], uri: string): Slot | null {
  if (uris[0] === uri) return 0;
  return uris[1] === uri ? 1 : null;
}

function useFrameSlots<F extends LiveFrame>(opts: Pick<LiveFrameViewerProps<F>, 'id' | 'live' | 'watch' | 'listen' | 'onShown' | 'onFrameMeta'>) {
  const {id, live, watch, listen, onShown, onFrameMeta} = opts;
  // Double-buffered image slots: the back slot decodes each incoming frame underneath the visible front slot so
  // swapping on `onLoad` avoids flicker on macOS, Windows and web.
  const [slots, setSlots] = useState<[SlotFrame | null, SlotFrame | null]>([null, null]);
  const [shown, setShown] = useState<Slot | null>(null);
  const shownRef = useRef<Slot | null>(null);
  /** What each slot was last given. */
  const urisRef = useRef<[string | null, string | null]>([null, null]);
  useEffect(() => {
    shownRef.current = null;
    urisRef.current = [null, null];
    setSlots([null, null]);
    setShown(null);
  }, [id]);
  const reveal = useCallback((slot: Slot) => {
    shownRef.current = slot;
    setShown(prev => (prev === slot ? prev : slot));
  }, []);
  const loaded = useCallback((slot: Slot) => {
    reveal(slot);
    onShown(id);
  }, [reveal, onShown, id]);
  const failed = useCallback((slot: Slot) => {
    urisRef.current[slot] = null;
    onShown(id);
  }, [onShown, id]);

  useEffect(() => {
    if (!live) return;
    const unlisten = listen(frame => {
      if (frame.id !== id) return;
      onFrameMeta?.(frame);
      const existing = findSlot(urisRef.current, frame.uri);
      if (!frame.uri || existing !== null) {
        if (existing !== null) reveal(existing);
        onShown(id);
        return;
      }
      const target: Slot = shownRef.current === 0 ? 1 : 0;
      urisRef.current[target] = frame.uri;
      const size: Size = {width: frame.width > 0 ? frame.width : DEFAULT_SIZE.width, height: frame.height > 0 ? frame.height : DEFAULT_SIZE.height};
      setSlots(prev => (target === 0 ? [{uri: frame.uri, size}, prev[1]] : [prev[0], {uri: frame.uri, size}]));
    });
    const unwatch = watch(id);
    return () => {
      unwatch();
      unlisten();
    };
  }, [id, live, watch, listen, onShown, onFrameMeta, reveal]);
  return {slots, shown, loaded, failed};
}

function FrameStage({slots, shown, live, closedText, stage, loaded, failed}: {
  slots: [SlotFrame | null, SlotFrame | null]; shown: Slot | null; live: boolean; closedText: string; stage: Size;
  loaded: (slot: Slot) => void; failed: (slot: Slot) => void;
}) {
  const styles = useStyles();
  return <View style={[styles.stage, {width: stage.width, height: stage.height}]}>
    {shown === null
      ? <View style={styles.stateBox}>
      <Text selectable={false} style={styles.stateText}>
      {live
      ? 'Loading\u2026'
      : closedText}
    </Text>
    </View>
      : null}
    {slots[0]
      ? <Image source={{uri: slots[0].uri}} fadeDuration={0} resizeMode="contain" onLoad={() => loaded(0)}
      onError={() => failed(0)} style={[styles.frame,
      shown === 0
      ? styles.front
      : styles.back]} />
      : null}
    {slots[1]
      ? <Image source={{uri: slots[1].uri}} fadeDuration={0} resizeMode="contain" onLoad={() => loaded(1)}
      onError={() => failed(1)} style={[styles.frame,
      shown === 1
      ? styles.front
      : styles.back]} />
      : null}
  </View>;
}

function LiveFrameSheet<F extends LiveFrame>(props: LiveFrameViewerProps<F>) {
  const {live, paused, defaultSize = DEFAULT_SIZE, icon, dialogLabel, closeLabel, closedText, heading, onClose} = props;
  const {colors} = useTheme();
  const styles = useStyles();
  const viewport = useViewport();
  useEscape(onClose);
  const {slots, shown, loaded, failed} = useFrameSlots(props);
  const activeFrame = shown !== null ? slots[shown] : (slots[0] ?? slots[1]);
  const stage = fitBrowserStage(viewport, activeFrame?.size.width ?? defaultSize.width, activeFrame?.size.height ?? defaultSize.height);

  return <>
    <FadeBackdrop style={StyleSheet.absoluteFill}><Backdrop label={closeLabel} onPress={onClose} style={styles.backdrop} /></FadeBackdrop>
    <View style={styles.center} pointerEvents="box-none">
      <Appear origin="center" from={0.96} response={SPRING.modal} accessibilityRole="none" accessibilityLabel={dialogLabel}
        accessibilityViewIsModal style={[styles.card,
        {width: stage.width}]}>
        <View style={styles.header}>
          <View style={styles.headerLeft}>
            {live ? <Pulse size={7} color={colors.pass} paused={paused} /> : <Icon name={icon} color={colors.muted} size={14} />}
            <Text selectable {...noFocusRing} numberOfLines={1} ellipsizeMode="tail" style={styles.address}>{heading}</Text>
            {!live ? <Text selectable={false} style={styles.closed}>Closed</Text> : null}
          </View>
          <Hoverable accessibilityRole="button" accessibilityLabel={closeLabel} onPress={onClose} hitSlop={4}
            style={({hovered, pressed}) => [styles.closeBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
            {({hovered}) => <Icon name="close" color={hovered ? colors.text : colors.secondary} size={15} />}
          </Hoverable>
        </View>
        <FrameStage slots={slots} shown={shown} live={live} closedText={closedText} stage={stage} loaded={loaded} failed={failed} />
      </Appear>
    </View>
  </>;
}

export function LiveFrameViewer<F extends LiveFrame>(props: LiveFrameViewerProps<F>) {
  return <Portal><LiveFrameSheet {...props} /></Portal>;
}

function addressLabel(url: string, title: string): string {
  const trimmed = url.trim();
  if (!trimmed || trimmed === 'about:blank' || trimmed.startsWith('data:')) return title.trim() || 'Browser';
  return trimmed;
}

type BrowserViewerProps = {
  /** The session being viewed (the last known metadata once it closes, so the final frame stays readable). */
  session: BrowserSession;
  /** Whether the agent still has this browser open. */
  live: boolean;
  /** Pauses the header's breathing dot when another overlay covers the screen. */
  paused?: boolean;
  /** Subscribes this window to live frames for `id`, returning the unsubscribe function. */
  watch: (id: string) => () => void;
  /** Registers a listener for incoming `browserframe` events, returning the unsubscribe function. */
  listen: (heard: (frame: BrowserFrame) => void) => () => void;
  /** Says a frame of `id` is shown: the engine sends the next only then. */
  onShown: (id: string) => void; onClose: () => void;
};

export function pickMeta(live: boolean, primary: string, fallback: string | undefined): string {
  const first = live ? primary : (fallback ?? '');
  const second = live ? (fallback ?? '') : primary;
  return first.length ? first : second;
}

/** Centered live preview dialog for an agent's active Playwright browser session. */
export const BrowserViewer = memo(function BrowserViewer({session, live, paused, watch, listen, onShown, onClose}: BrowserViewerProps) {
  const [meta, setMeta] = useState<{url: string; title: string} | null>(null);
  useEffect(() => setMeta(null), [session.id]);
  const onFrameMeta = useCallback((f: BrowserFrame) => {
    if (f.url || f.title) setMeta(p => (p && p.url === f.url && p.title === f.title ? p : {url: f.url, title: f.title}));
  }, []);
  const heading = addressLabel(pickMeta(live, session.url, meta?.url), pickMeta(live, session.title, meta?.title));
  return <LiveFrameViewer id={session.id} live={live} paused={paused} icon="globe" dialogLabel="Browser"
    closeLabel="Close browser view" closedText="Browser closed"
    heading={heading} onFrameMeta={onFrameMeta} watch={watch} listen={listen} onShown={onShown} onClose={onClose} />;
});

const useStyles = themed(colors => StyleSheet.create({
  backdrop: {backgroundColor: colors.backdrop},
  center: {...StyleSheet.absoluteFillObject, alignItems: 'center', justifyContent: 'center', padding: OUTER_PAD},
  card: {backgroundColor: colors.bg, borderRadius: 14, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder,
    overflow: 'hidden', shadowColor: colors.shadow, shadowOpacity: 0.24, shadowRadius: 34, shadowOffset: {width: 0,
    height: 14}},
  header: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 10, height: HEADER_HEIGHT,
    paddingLeft: 14, paddingRight: 8, backgroundColor: colors.panel, borderBottomWidth: StyleSheet.hairlineWidth,
    borderColor: colors.hairline},
  headerLeft: {flexDirection: 'row', alignItems: 'center', gap: 8, flex: 1, minWidth: 0},
  address: {fontSize: 13, lineHeight: 18, color: colors.secondary, flexShrink: 1},
  closed: {fontSize: 12, lineHeight: 16, color: colors.muted, flexShrink: 0},
  closeBtn: {width: 28, height: 28, borderRadius: 7, alignItems: 'center', justifyContent: 'center', flexShrink: 0},
  stage: {position: 'relative', backgroundColor: colors.bg, overflow: 'hidden'},
  frame: {...StyleSheet.absoluteFillObject, backgroundColor: colors.bg}, front: {zIndex: 2}, back: {zIndex: 1},
  stateBox: {...StyleSheet.absoluteFillObject, zIndex: 3, alignItems: 'center', justifyContent: 'center', padding: 24, backgroundColor: colors.bg},
  stateText: {fontSize: 13.5, color: colors.muted, textAlign: 'center'},
}));
