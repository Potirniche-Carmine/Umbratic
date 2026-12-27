import React, {useCallback, useEffect, useRef, useState} from 'react';
import {Image, PixelRatio, Pressable, SafeAreaView, StyleSheet, View} from 'react-native';
import {Hoverable} from './controls';
import {useEscape} from './escape';
import {canCopyImage, canSaveImage, canShowNativeContextMenu, copyImage, saveImage, secondaryProps, showNativeContextMenu, type ContextMenuItem} from './host';
import {Icon} from './Icon';
import {Backdrop, MenuRow, MenuRule, Popover, isControlClick, measure, type Rect} from './Menu';
import {Portal, useViewport} from './Portal';
import {themed, useTheme} from './theme';

/** Derives a sensible filename for saving an attached or pasted image. */
export function suggestedImageName(uriOrPath: string): string {
  if (!uriOrPath) return 'image.png';
  if (uriOrPath.startsWith('data:')) {
    const head = uriOrPath.slice(0, uriOrPath.indexOf(',')).toLowerCase();
    if (head.includes('image/jpeg') || head.includes('image/jpg')) return 'image.jpg';
    if (head.includes('image/webp')) return 'image.webp';
    if (head.includes('image/gif')) return 'image.gif';
    return 'image.png';
  }
  if (uriOrPath.startsWith('http://') || uriOrPath.startsWith('https://')) {
    const query = uriOrPath.split('?')[1];
    if (query) {
      for (const pair of query.split('&')) {
        if (pair.startsWith('p=')) {
          try {
            const inner = decodeURIComponent(pair.slice(2));
            if (inner) return suggestedImageName(inner);
          } catch {
            // Fall through to path parsing below.
          }
        }
      }
    }
  }
  const clean = uriOrPath.replace(/^file:\/\//, '').split(/[?#]/)[0];
  const last = clean.slice(clean.lastIndexOf('/') + 1);
  if (!last) return 'image.png';
  try {
    return decodeURIComponent(last) || 'image.png';
  } catch {
    return last;
  }
}

/**
 * Opens an OS-native context menu for an image on desktop (`NSMenu` on macOS, Win32 popup on Windows), or calls
 * `onFallback` on hosts without native popup menus (web preview).
 */
export function openImageContextMenu({
  uri,
  suggestedName,
  loadFull,
  onOpen,
  onCopy,
  onSave,
  onRemove,
  onFallback,
}: {
  uri: string;
  suggestedName?: string;
  loadFull?: () => Promise<string>;
  onOpen?: () => void;
  onCopy?: () => void;
  onSave?: () => void;
  onRemove?: () => void;
  onFallback: () => void;
}) {
  if (!canShowNativeContextMenu()) {
    onFallback();
    return;
  }
  const name = suggestedName || suggestedImageName(uri);
  const items: ContextMenuItem[] = [];
  if (onOpen) items.push({id: 'open', label: 'Open'});
  if (canCopyImage()) items.push({id: 'copy', label: 'Copy Image'});
  if (canSaveImage()) items.push({id: 'save', label: 'Save Image…'});
  if (onRemove) {
    if (items.length) items.push({separator: true});
    items.push({id: 'remove', label: 'Remove', destructive: true});
  }
  if (!items.length) return;
  const resolveTarget = () => (loadFull ? loadFull().catch(() => uri) : Promise.resolve(uri));
  showNativeContextMenu(items).then(choice => {
    if (choice === 'open') onOpen?.();
    else if (choice === 'copy') {
      if (onCopy) onCopy();
      else resolveTarget().then(target => copyImage(target)).catch(() => undefined);
    } else if (choice === 'save') {
      if (onSave) onSave();
      else resolveTarget().then(target => saveImage(target, name)).catch(() => undefined);
    } else if (choice === 'remove') onRemove?.();
  });
}

/** Fallback right-click / Control-click context menu for hosts without OS-native menus (web preview). */
export function ImageContextMenu({anchor, above, uri, suggestedName, loadFull, onOpen, onRemove, onClose}: {
  anchor: Rect; above?: boolean; uri: string; suggestedName?: string; loadFull?: () => Promise<string>; onOpen?: () => void; onRemove?: () => void; onClose: () => void;
}) {
  const name = suggestedName || suggestedImageName(uri);
  const showCopy = canCopyImage();
  const showSave = canSaveImage();
  const resolveTarget = () => (loadFull ? loadFull().catch(() => uri) : Promise.resolve(uri));
  return <Popover anchor={anchor} above={above} width={174} offset={6} instant label="Image actions" onClose={onClose}>
    {onOpen ? <MenuRow label="Open" icon="external" onPress={() => { onClose(); onOpen(); }} /> : null}
    {showCopy ? <MenuRow label="Copy image" icon="copy" onPress={() => { onClose(); resolveTarget().then(target => copyImage(target)).catch(() => undefined); }} /> : null}
    {showSave ? <MenuRow label="Save image…" icon="download" onPress={() => { onClose(); resolveTarget().then(target => saveImage(target, name)).catch(() => undefined); }} /> : null}
    {onRemove ? <>
      <MenuRule />
      <MenuRow label="Remove" icon="trash" danger onPress={() => { onClose(); onRemove(); }} />
    </> : null}
  </Popover>;
}

type NaturalSize = {width: number; height: number} | 'failed' | null;

type LightboxProps = {
  uri: string;
  suggestedName?: string;
  /** Already-loaded thumbnail URI so the preview appears immediately while full resolution decodes or loads. */
  thumbUri?: string;
  /** Known intrinsic pixel dimensions so the preview opens at its exact size without waiting on `Image.getSize`. */
  initialSize?: {width: number; height: number};
  /** Optional lazy full-resolution loader for remote thumbnails. */
  loadFull?: () => Promise<string>;
  onClose: () => void;
};

function ImageLightboxBody({uri, suggestedName, thumbUri, initialSize, loadFull, onClose}: LightboxProps) {
  const {colors} = useTheme(); const styles = useStyles();
  const viewport = useViewport();
  const knownInitial = initialSize && initialSize.width > 0 && initialSize.height > 0 ? initialSize : null;
  const [natural, setNatural] = useState<NaturalSize>(() => knownInitial);
  const [fullUri, setFullUri] = useState<string | null>(() => (loadFull ? null : uri));
  const [fullLoaded, setFullLoaded] = useState<boolean>(() => !thumbUri || (!loadFull && thumbUri === uri));
  const [copied, setCopied] = useState(false);
  const [saved, setSaved] = useState(false);
  const [menuAnchor, setMenuAnchor] = useState<Rect | null>(null);
  const imageRef = useRef<View>(null);
  const copyTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const saveTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEscape(onClose, !menuAnchor);
  useEffect(() => () => {
    if (copyTimer.current !== undefined) clearTimeout(copyTimer.current);
    if (saveTimer.current !== undefined) clearTimeout(saveTimer.current);
  }, []);

  useEffect(() => {
    if (!loadFull) {
      setFullUri(uri);
      setFullLoaded(!thumbUri || thumbUri === uri);
      return;
    }
    let cancelled = false;
    setFullUri(null);
    setFullLoaded(false);
    loadFull().then(resolved => {
      if (!cancelled) setFullUri(resolved);
    }, () => {
      if (!cancelled) setFullUri(uri);
    });
    return () => { cancelled = true; };
  }, [uri, thumbUri, loadFull]);

  const measureUri = thumbUri || fullUri || uri;
  useEffect(() => {
    if (knownInitial) {
      setNatural(knownInitial);
      return;
    }
    let cancelled = false;
    setNatural(null);
    // `Image.getSize` can stall on macOS for data: URIs; `onLoad` on the mounted Image usually resolves first, and
    // this timer guarantees the preview never stays hidden.
    const fallback = setTimeout(() => {
      if (!cancelled) setNatural(prev => prev ?? 'failed');
    }, 600);
    Image.getSize(
      measureUri,
      (width, height) => {
        if (!cancelled) setNatural(width > 0 && height > 0 ? {width, height} : 'failed');
      },
      () => {
        if (!cancelled) setNatural(prev => prev ?? 'failed');
      },
    );
    return () => {
      cancelled = true;
      clearTimeout(fallback);
    };
  }, [measureUri, knownInitial?.width, knownInitial?.height]);

  const fileName = suggestedName || suggestedImageName(uri);
  const showCopy = canCopyImage();
  const showSave = canSaveImage();
  // As large as fits in 90% of the window beside the buttons' column and its spacer, never past the image's own size
  // in points. A window as narrow as a phone's has its buttons under the picture, which takes all its width.
  const narrow = viewport.width < NARROW;
  const maxW = Math.max(1, narrow ? viewport.width - 2 * GAP : viewport.width * 0.9 - 2 * (BUTTON_SIZE + GAP));
  const maxH = Math.max(1, narrow ? viewport.height * 0.76 : viewport.height * 0.9);
  let imgW = Math.round(maxW * 0.7);
  let imgH = Math.round(maxH * 0.7);
  if (natural && natural !== 'failed') {
    const ratio = PixelRatio.get() || 1;
    const baseW = natural.width / ratio;
    const baseH = natural.height / ratio;
    const fit = Math.min(1, maxW / baseW, maxH / baseH);
    imgW = Math.max(1, Math.round(baseW * fit));
    imgH = Math.max(1, Math.round(baseH * fit));
  }

  const resolveFull = useCallback((): Promise<string> => {
    if (fullUri) return Promise.resolve(fullUri);
    if (loadFull) return loadFull().catch(() => uri);
    return Promise.resolve(uri);
  }, [fullUri, loadFull, uri]);

  const onCopy = useCallback(() => {
    resolveFull().then(target => copyImage(target)).then(ok => {
      if (!ok) return;
      setCopied(true);
      if (copyTimer.current !== undefined) clearTimeout(copyTimer.current);
      copyTimer.current = setTimeout(() => setCopied(false), 1600);
    }, () => undefined);
  }, [resolveFull]);

  const onSave = useCallback(() => {
    resolveFull().then(target => saveImage(target, fileName)).then(ok => {
      if (!ok) return;
      setSaved(true);
      if (saveTimer.current !== undefined) clearTimeout(saveTimer.current);
      saveTimer.current = setTimeout(() => setSaved(false), 1600);
    }, () => undefined);
  }, [resolveFull, fileName]);

  const openMenu = useCallback(() => {
    openImageContextMenu({
      uri: fullUri ?? uri,
      suggestedName: fileName,
      loadFull: fullUri ? undefined : loadFull,
      onCopy,
      onSave,
      onFallback: () => {
        measure(imageRef).then(rect => setMenuAnchor({x: rect.x + rect.width / 2 - 80, y: rect.y + 12, width: 1, height: 1}));
      },
    });
  }, [fullUri, uri, fileName, loadFull, onCopy, onSave]);

  const takeSize = useCallback((event: {nativeEvent?: {source?: {width?: number; height?: number}; target?: {naturalWidth?: number; naturalHeight?: number}}}) => {
    const src = event.nativeEvent?.source;
    const target = event.nativeEvent?.target;
    const w = src?.width && src.width > 0 ? src.width : (target?.naturalWidth ?? 0);
    const h = src?.height && src.height > 0 ? src.height : (target?.naturalHeight ?? 0);
    if (w > 0 && h > 0) {
      setNatural(prev => {
        if (!prev || prev === 'failed') return {width: w, height: h};
        // If the lightbox opened from a downscaled legacy thumbnail, grow once full-res dimensions arrive.
        if (w > prev.width || h > prev.height) return {width: w, height: h};
        return prev;
      });
    }
  }, []);

  const showThumbLayer = Boolean(thumbUri && (!fullLoaded || !fullUri));

  return <>
    <Backdrop label="Close image preview" onPress={onClose} style={styles.backdrop} />
    <SafeAreaView pointerEvents="box-none" style={StyleSheet.absoluteFill}>
      <View pointerEvents="box-none" style={[styles.wrap, !natural && styles.hidden]}>
        <View pointerEvents="box-none" style={[styles.stage, narrow && styles.stageNarrow]}>
          {narrow ? null : <View pointerEvents="none" style={styles.sideSpacer} />}
          <View ref={imageRef} collapsable={false} style={styles.imageFrame}>
            <Pressable focusable={false}
              onPress={event => { if (isControlClick(event)) openMenu(); }}
              {...secondaryProps(openMenu)}>
              <View style={{width: imgW, height: imgH}}>
                {showThumbLayer && thumbUri ? (
                  <Image source={{uri: thumbUri}} style={{width: imgW, height: imgH}} resizeMode="contain"
                    onLoad={takeSize}
                    onError={() => setNatural(prev => prev ?? 'failed')} />
                ) : null}
                {fullUri ? (
                  <Image source={{uri: fullUri}}
                    style={[showThumbLayer ? StyleSheet.absoluteFill : null, {width: imgW, height: imgH}]}
                    resizeMode="contain"
                    onLoad={event => {
                      takeSize(event);
                      setFullLoaded(true);
                    }}
                    onError={() => {
                      setNatural(prev => prev ?? 'failed');
                      setFullLoaded(true);
                    }} />
                ) : null}
              </View>
            </Pressable>
          </View>
          <View pointerEvents="box-none" style={narrow ? styles.actionsUnder : styles.actions}>
            <Hoverable accessibilityRole="button" accessibilityLabel="Close image preview" onPress={onClose} hitSlop={narrow ? 6 : 4}
              style={({hovered, pressed}) => [styles.iconBtn, narrow && styles.iconBtnNarrow, hovered && styles.iconBtnHover, pressed && {opacity: 0.72}]}>
              <Icon name="close" color={colors.text} size={narrow ? 18 : 16} />
            </Hoverable>
            {showCopy ? (
              <Hoverable accessibilityRole="button" accessibilityLabel="Copy image" onPress={onCopy} hitSlop={narrow ? 6 : 4}
                style={({hovered, pressed}) => [styles.iconBtn, narrow && styles.iconBtnNarrow, hovered && styles.iconBtnHover, pressed && {opacity: 0.72}]}>
                {({hovered}) => <Icon name={copied ? 'check' : 'copy'} color={copied || hovered ? colors.text : colors.secondary} size={narrow ? 18 : 16} />}
              </Hoverable>
            ) : null}
            {showSave ? (
              <Hoverable accessibilityRole="button" accessibilityLabel="Save image" onPress={onSave} hitSlop={narrow ? 6 : 4}
                style={({hovered, pressed}) => [styles.iconBtn, narrow && styles.iconBtnNarrow, hovered && styles.iconBtnHover, pressed && {opacity: 0.72}]}>
                {({hovered}) => <Icon name={saved ? 'check' : 'download'} color={saved || hovered ? colors.text : colors.secondary} size={narrow ? 18 : 16} />}
              </Hoverable>
            ) : null}
          </View>
        </View>
      </View>
    </SafeAreaView>
    {menuAnchor ? <ImageContextMenu anchor={menuAnchor} uri={fullUri ?? uri} suggestedName={fileName} loadFull={fullUri ? undefined : loadFull} onClose={() => setMenuAnchor(null)} /> : null}
  </>;
}

/** Full-size image preview modal with Copy, Save, right-click menu, and Escape/backdrop dismiss. */
export function ImageLightbox(props: LightboxProps) {
  return <Portal><ImageLightboxBody {...props} /></Portal>;
}

const BUTTON_SIZE = 32;
const BUTTON_SIZE_NARROW = 44;
const GAP = 10;
const NARROW = 600;

const useStyles = themed(colors => StyleSheet.create({
  backdrop: {backgroundColor: colors.scrim},
  wrap: {flex: 1, alignItems: 'center', justifyContent: 'center'},
  hidden: {opacity: 0},
  stage: {flexDirection: 'row', alignItems: 'flex-start', gap: GAP},
  stageNarrow: {flexDirection: 'column', alignItems: 'center', gap: 2 * GAP},
  sideSpacer: {width: BUTTON_SIZE},
  imageFrame: {borderRadius: 10, backgroundColor: colors.menu, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.menuBorder,
    overflow: 'hidden', shadowColor: colors.shadow, shadowOpacity: 0.25, shadowRadius: 24, shadowOffset: {width: 0, height: 10}},
  actions: {flexDirection: 'column', gap: 8, width: BUTTON_SIZE},
  actionsUnder: {flexDirection: 'row', gap: 2 * GAP},
  iconBtn: {width: BUTTON_SIZE, height: BUTTON_SIZE, borderRadius: BUTTON_SIZE / 2, alignItems: 'center', justifyContent: 'center',
    backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.menuBorder,
    shadowColor: colors.shadow, shadowOpacity: 0.16, shadowRadius: 8, shadowOffset: {width: 0, height: 2}},
  iconBtnNarrow: {width: BUTTON_SIZE_NARROW, height: BUTTON_SIZE_NARROW, borderRadius: BUTTON_SIZE_NARROW / 2},
  // Solid, unlike `fill`, so the button does not turn see-through over the dark backdrop.
  iconBtnHover: {backgroundColor: colors.menu, borderColor: colors.inputBorder},
}));
