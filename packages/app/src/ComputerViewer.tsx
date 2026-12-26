import React, {memo, useCallback, useEffect, useRef, useState} from 'react';
import {Image, StyleSheet, Text, View} from 'react-native';
import {fitBrowserStage} from './BrowserViewer';
import {Pulse} from './Chat';
import {Hoverable} from './controls';
import {useEscape} from './escape';
import {noFocusRing} from './host';
import {Icon} from './Icon';
import {Backdrop} from './Menu';
import {Appear, FadeBackdrop, SPRING} from './motion';
import {Portal, useViewport} from './Portal';
import type {ComputerFrame, ComputerSession} from './protocol';
import {themed, useTheme} from './theme';

const HEADER_HEIGHT = 42;
const OUTER_PAD = 24;
const DEFAULT_SIZE = {width: 1280, height: 720};

type Size = {width: number; height: number};
type Slot = 0 | 1;

function windowLabel(app: string, title: string): string {
  const safeApp = app.trim() || 'App';
  const safeTitle = title.trim();
  return safeTitle && safeTitle !== safeApp ? `${safeApp} \u00b7 ${safeTitle}` : safeApp;
}

type ComputerViewerProps = {
  /** The session being viewed (the last known metadata once it closes, so the final frame stays readable). */
  session: ComputerSession;
  /** Whether the agent still has this window open. */
  live: boolean;
  /** Pauses the header's breathing dot when another overlay covers the screen. */
  paused?: boolean;
  /** Subscribes this window to live frames for `id`, returning the unsubscribe function. */
  watch: (id: string) => () => void;
  /** Registers a listener for incoming `computerframe` events, returning the unsubscribe function. */
  listen: (heard: (frame: ComputerFrame) => void) => () => void;
  /** Says a frame of `id` is shown: the engine sends the next only then. */
  onShown: (id: string) => void;
  onClose: () => void;
};

type SlotFrame = {uri: string; size: Size};

const ComputerViewerSheet = memo(function ComputerViewerSheet({session, live, paused, watch, listen, onShown, onClose}: ComputerViewerProps) {
  const {colors} = useTheme();
  const styles = useStyles();
  const viewport = useViewport();
  useEscape(onClose);

  // Double-buffered image slots: the back slot decodes each incoming frame underneath the visible front slot so
  // swapping on `onLoad` avoids flicker on macOS, Windows and web.
  const [slots, setSlots] = useState<[SlotFrame | null, SlotFrame | null]>([null, null]);
  const [shown, setShown] = useState<Slot | null>(null);
  const [frameMeta, setFrameMeta] = useState<{app: string; title: string} | null>(null);
  const shownRef = useRef<Slot | null>(null);
  /** What each slot was last given. */
  const urisRef = useRef<[string | null, string | null]>([null, null]);

  useEffect(() => {
    shownRef.current = null;
    urisRef.current = [null, null];
    setSlots([null, null]);
    setShown(null);
    setFrameMeta(null);
  }, [session.id]);

  const reveal = useCallback((slot: Slot) => {
    shownRef.current = slot;
    setShown(prev => (prev === slot ? prev : slot));
  }, []);
  const loaded = useCallback((slot: Slot) => { reveal(slot); onShown(session.id); }, [reveal, onShown, session.id]);
  const failed = useCallback((slot: Slot) => { urisRef.current[slot] = null; onShown(session.id); }, [onShown, session.id]);

  useEffect(() => {
    if (!live) return;
    const unlisten = listen(frame => {
      if (frame.id !== session.id) return;
      if (frame.app || frame.title) {
        setFrameMeta(prev => (prev && prev.app === frame.app && prev.title === frame.title ? prev : {app: frame.app, title: frame.title}));
      }
      // A slot that has this very frame does not load it again: it is there to show.
      const has = urisRef.current.indexOf(frame.uri);
      if (!frame.uri || has >= 0) {
        if (has >= 0) reveal(has as Slot);
        onShown(session.id);
        return;
      }
      const target: Slot = shownRef.current === 0 ? 1 : 0;
      urisRef.current[target] = frame.uri;
      const size: Size = {
        width: frame.width > 0 ? frame.width : DEFAULT_SIZE.width,
        height: frame.height > 0 ? frame.height : DEFAULT_SIZE.height,
      };
      setSlots(prev => (target === 0 ? [{uri: frame.uri, size}, prev[1]] : [prev[0], {uri: frame.uri, size}]));
    });
    const unwatch = watch(session.id);
    return () => {
      unwatch();
      unlisten();
    };
  }, [session.id, live, watch, listen, onShown, reveal]);

  const activeFrame = shown !== null ? slots[shown] : (slots[0] ?? slots[1]);
  const stage = fitBrowserStage(viewport, activeFrame?.size.width ?? (session.width || DEFAULT_SIZE.width), activeFrame?.size.height ?? (session.height || DEFAULT_SIZE.height));
  const heading = windowLabel(
    live ? (session.app || frameMeta?.app || '') : (frameMeta?.app || session.app || ''),
    live ? (session.title || frameMeta?.title || '') : (frameMeta?.title || session.title || ''),
  );

  return <>
    <FadeBackdrop style={StyleSheet.absoluteFill}>
      <Backdrop label="Close window view" onPress={onClose} style={styles.backdrop} />
    </FadeBackdrop>
    <View style={styles.center} pointerEvents="box-none">
      <Appear origin="center" from={0.96} response={SPRING.modal} accessibilityRole="none" accessibilityLabel={heading} accessibilityViewIsModal
        style={[styles.card, {width: stage.width}]}>
        <View style={styles.header}>
          <View style={styles.headerLeft}>
            {live ? <Pulse size={7} color={colors.pass} paused={paused} /> : <Icon name="monitor" color={colors.muted} size={14} />}
            <Text selectable {...noFocusRing} numberOfLines={1} ellipsizeMode="tail" style={styles.title}>{heading}</Text>
            {!live ? <Text selectable={false} style={styles.closed}>Closed</Text> : null}
          </View>
          <Hoverable accessibilityRole="button" accessibilityLabel="Close window view" onPress={onClose} hitSlop={4}
            style={({hovered, pressed}) => [styles.closeBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
            {({hovered}) => <Icon name="close" color={hovered ? colors.text : colors.secondary} size={15} />}
          </Hoverable>
        </View>
        <View style={[styles.stage, {width: stage.width, height: stage.height}]}>
          {shown === null ? <View style={styles.stateBox}>
            <Text selectable={false} style={styles.stateText}>{live ? 'Loading\u2026' : 'Window closed'}</Text>
          </View> : null}
          {slots[0] ? <Image source={{uri: slots[0].uri}} fadeDuration={0} resizeMode="contain"
            onLoad={() => loaded(0)} onError={() => failed(0)}
            style={[styles.frame, shown === 0 ? styles.front : styles.back]} /> : null}
          {slots[1] ? <Image source={{uri: slots[1].uri}} fadeDuration={0} resizeMode="contain"
            onLoad={() => loaded(1)} onError={() => failed(1)}
            style={[styles.frame, shown === 1 ? styles.front : styles.back]} /> : null}
        </View>
      </Appear>
    </View>
  </>;
});

/** Centered live preview dialog for an agent's active background computer-use window session. */
export function ComputerViewer(props: ComputerViewerProps) {
  return <Portal><ComputerViewerSheet {...props} /></Portal>;
}

const useStyles = themed(colors => StyleSheet.create({
  backdrop: {backgroundColor: colors.backdrop},
  center: {...StyleSheet.absoluteFillObject, alignItems: 'center', justifyContent: 'center', padding: OUTER_PAD},
  card: {backgroundColor: colors.bg, borderRadius: 14, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, overflow: 'hidden',
    shadowColor: colors.shadow, shadowOpacity: 0.24, shadowRadius: 34, shadowOffset: {width: 0, height: 14}},
  header: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 10, height: HEADER_HEIGHT,
    paddingLeft: 14, paddingRight: 8, backgroundColor: colors.panel, borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  headerLeft: {flexDirection: 'row', alignItems: 'center', gap: 8, flex: 1, minWidth: 0},
  title: {fontSize: 13, lineHeight: 18, color: colors.secondary, flexShrink: 1},
  closed: {fontSize: 12, lineHeight: 16, color: colors.muted, flexShrink: 0},
  closeBtn: {width: 28, height: 28, borderRadius: 7, alignItems: 'center', justifyContent: 'center', flexShrink: 0},
  stage: {position: 'relative', backgroundColor: colors.bg, overflow: 'hidden'},
  frame: {...StyleSheet.absoluteFillObject, backgroundColor: colors.bg},
  front: {zIndex: 2},
  back: {zIndex: 1},
  stateBox: {...StyleSheet.absoluteFillObject, zIndex: 3, alignItems: 'center', justifyContent: 'center', padding: 24, backgroundColor: colors.bg},
  stateText: {fontSize: 13.5, color: colors.muted, textAlign: 'center'},
}));
