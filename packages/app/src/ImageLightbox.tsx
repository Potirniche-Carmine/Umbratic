import React, {useCallback, useEffect, useRef, useState} from 'react';
import {Image, PixelRatio, Pressable, SafeAreaView, StyleSheet, View, type ImageLoadEventData, type NativeSyntheticEvent} from 'react-native';
import {Hoverable} from './controls';
import {useEscape} from './escape';
import {canCopyImage, canSaveImage, canShowNativeContextMenu, copyImage, saveImage, secondaryProps, showNativeContextMenu,
  type ContextMenuItem} from './host';
import {Icon} from './Icon';
import {Backdrop, MenuRow, MenuRule, Popover, isControlClick, measure, type Rect} from './Menu';
import {Portal, useViewport} from './Portal';
import {themed, useTheme} from './theme';

const BUTTON_SIZE = 32;
const BUTTON_SIZE_NARROW = 44;
const GAP = 10;
const NARROW = 600;

const DATA_EXTS: readonly [string, string][] = [['image/jpeg', 'image.jpg'], ['image/jpg', 'image.jpg'], ['image/webp', 'image.webp'], ['image/gif', 'image.gif']];

/** Derives a sensible filename for saving an attached or pasted image. */
export function suggestedImageName(uriOrPath: string): string {
  if (!uriOrPath) return 'image.png';
  if (uriOrPath.startsWith('data:')) {
    const head = uriOrPath.slice(0, uriOrPath.indexOf(',')).toLowerCase();
    return DATA_EXTS.find(([mime]) => head.includes(mime))?.[1] ?? 'image.png';
  }
  if (/^https?:\/\//i.test(uriOrPath)) {
    const inner = /[?&]p=([^&]+)/.exec(uriOrPath)?.[1];
    try {
      const decoded = inner ? decodeURIComponent(inner) : '';
      if (decoded) return suggestedImageName(decoded);
    } catch { /* ignore */ }
  }
  const clean = uriOrPath.replace(/^file:\/\//, '').split(/[?#]/).at(0) ?? '';
  const last = clean.slice(clean.lastIndexOf('/') + 1);
  if (!last) return 'image.png';
  try { return decodeURIComponent(last) || 'image.png'; } catch { return last; }
}

/**
 * Opens an OS-native context menu for an image on desktop (`NSMenu` on macOS, Win32 popup on Windows), or calls
 * `onFallback` on hosts without native popup menus (web preview).
 */
export function openImageContextMenu(opts: {
  uri: string; suggestedName?: string; loadFull?: () => Promise<string>;
  onOpen?: () => void; onCopy?: () => void; onSave?: () => void; onRemove?: () => void; onFallback: () => void;
}) {
  if (!canShowNativeContextMenu()) {
    opts.onFallback();
    return;
  }
  const name = opts.suggestedName ?? suggestedImageName(opts.uri);
  const items: ContextMenuItem[] = [];
  if (opts.onOpen) items.push({id: 'open', label: 'Open'});
  if (canCopyImage()) items.push({id: 'copy', label: 'Copy Image'});
  if (canSaveImage()) items.push({id: 'save', label: 'Save Image…'});
  if (opts.onRemove) {
    if (items.length) items.push({separator: true});
    items.push({id: 'remove', label: 'Remove', destructive: true});
  }
  if (!items.length) return;
  const resolveTarget = () => (opts.loadFull ? opts.loadFull().catch(() => opts.uri) : Promise.resolve(opts.uri));
  void showNativeContextMenu(items).then(choice => {
    if (choice === 'open') opts.onOpen?.();
    else if (choice === 'copy') { if (opts.onCopy) opts.onCopy(); else void resolveTarget().then(t => copyImage(t)).catch(() => {}); }
    else if (choice === 'save') { if (opts.onSave) opts.onSave(); else void resolveTarget().then(t => saveImage(t, name)).catch(() => {}); }
    else if (choice === 'remove') opts.onRemove?.();
  });
}

/** Fallback right-click / Control-click context menu for hosts without OS-native menus (web preview). */
export function ImageContextMenu({anchor, above, uri, suggestedName, loadFull, onOpen, onRemove, onClose}: {
  anchor: Rect; above?: boolean; uri: string; suggestedName?: string; loadFull?: () => Promise<string>;
  onOpen?: () => void; onRemove?: () => void; onClose: () => void;
}) {
  const name = suggestedName ?? suggestedImageName(uri);
  const resolveTarget = () => (loadFull ? loadFull().catch(() => uri) : Promise.resolve(uri));
  const run = (fn: () => void) => () => { onClose(); fn(); };
  return <Popover anchor={anchor} above={above} width={174} offset={6} instant label="Image actions" onClose={onClose}>
    {onOpen ? <MenuRow label="Open" icon="external" onPress={run(onOpen)} /> : null}
    {canCopyImage() ? <MenuRow label="Copy image" icon="copy" onPress={run(() => { void resolveTarget().then(t => copyImage(t)).catch(() => {}); })} /> : null}
    {canSaveImage() ? <MenuRow label="Save image…" icon="download" onPress={run(() => { void resolveTarget().then(t => saveImage(t, name)).catch(() => {}); })} /> : null}
    {onRemove ? <><MenuRule /><MenuRow label="Remove" icon="trash" danger onPress={run(onRemove)} /></> : null}
  </Popover>;
}

type NaturalSize = {kind: 'known'; width: number; height: number} | {kind: 'failed'} | {kind: 'pending'};
type LightboxProps = {
  uri: string; suggestedName?: string; thumbUri?: string;
  /** Known intrinsic pixel dimensions so the preview opens at its exact size without waiting on `Image.getSize`. */
  initialSize?: {width: number; height: number}; loadFull?: () => Promise<string>; onClose: () => void;
};

/** Reads intrinsic dimensions from an RN Image `onLoad` event (web `HTMLImageElement` `target` or native `source`). */
export function readImageSize(event: NativeSyntheticEvent<ImageLoadEventData>): {width: number; height: number} | null {
  const native = event.nativeEvent;
  if ('target' in native && native.target instanceof HTMLImageElement && native.target.naturalWidth > 0 && native.target.naturalHeight > 0) {
    return {width: native.target.naturalWidth, height: native.target.naturalHeight};
  }
  if ('source' in native && native.source.width > 0 && native.source.height > 0) {
    return {width: native.source.width, height: native.source.height};
  }
  return null;
}

function fitLightbox(natural: NaturalSize, viewport: {width: number; height: number}) {
  // As large as fits in 90% of the window beside the buttons' column and its spacer, never past the image's own size
  // in points. A window as narrow as a phone's has its buttons under the picture, which takes all its width.
  const narrow = viewport.width < NARROW;
  const maxW = Math.max(1, narrow ? viewport.width - 2 * GAP : viewport.width * 0.9 - 2 * (BUTTON_SIZE + GAP));
  const maxH = Math.max(1, narrow ? viewport.height * 0.76 : viewport.height * 0.9);
  if (natural.kind !== 'known') return {narrow, imgW: Math.round(maxW * 0.7), imgH: Math.round(maxH * 0.7)};
  const ratio = PixelRatio.get() || 1;
  const baseW = natural.width / ratio;
  const baseH = natural.height / ratio;
  const fit = Math.min(1, maxW / baseW, maxH / baseH);
  return {narrow, imgW: Math.max(1, Math.round(baseW * fit)), imgH: Math.max(1, Math.round(baseH * fit))};
}

function useFlashFlag() {
  const [on, setOn] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => { if (timer.current !== undefined) clearTimeout(timer.current); }, []);
  const flash = useCallback(() => {
    setOn(true);
    if (timer.current !== undefined) clearTimeout(timer.current);
    timer.current = setTimeout(() => setOn(false), 1600);
  }, []);
  return {on, flash};
}

function LightboxActions({narrow, copied, saved, onClose, onCopy, onSave}: {
  narrow: boolean; copied: boolean; saved: boolean; onClose: () => void; onCopy: () => void; onSave: () => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  // A top heading is a step larger than the body, but no taller than the line it sits on, which a nested Text cannot change.
  const size = narrow ? 18 : 16;
  const hitSlop = narrow ? 6 : 4;
  const buttons: {label: string; icon: 'close' | 'check' | 'copy' | 'download'; active: boolean; onPress: () => void}[] = [
    {label: 'Close image preview', icon: 'close', active: true, onPress: onClose},
  ];
  if (canCopyImage()) buttons.push({label: 'Copy image', icon: copied ? 'check' : 'copy', active: copied, onPress: onCopy});
  if (canSaveImage()) buttons.push({label: 'Save image', icon: saved ? 'check' : 'download', active: saved, onPress: onSave});
  return <View pointerEvents="box-none" style={narrow ? styles.actionsUnder : styles.actions}>
    {buttons.map(btn => <Hoverable key={btn.label} accessibilityRole="button" accessibilityLabel={btn.label} onPress={btn.onPress} hitSlop={hitSlop}
      style={({hovered, pressed}) => [styles.iconBtn, narrow && styles.iconBtnNarrow, hovered && styles.iconBtnHover, pressed && {opacity: 0.72}]}>
      {({hovered}) => <Icon name={btn.icon} color={btn.active || hovered ? colors.text : colors.secondary} size={size} />}
    </Hoverable>)}
  </View>;
}

function useLightboxMedia(uri: string, thumbUri: string | undefined, initialSize: {width: number; height: number} | undefined, loadFull: (() =>
  Promise<string>) | undefined) {
  const initW = initialSize && initialSize.width > 0 && initialSize.height > 0 ? initialSize.width : 0;
  const initH = initW > 0 && initialSize ? initialSize.height : 0;
  const [natural, setNatural] = useState<NaturalSize>(() => (initW > 0 ? {kind: 'known', width: initW, height: initH} : {kind: 'pending'}));
  const [fullUri, setFullUri] = useState<string | null>(() => (loadFull ? null : uri));
  const [fullLoaded, setFullLoaded] = useState(() => !thumbUri || (!loadFull && thumbUri === uri));

  useEffect(() => {
    if (!loadFull) {
      setFullUri(uri);
      setFullLoaded(!thumbUri || thumbUri === uri);
      return;
    }
    let cancelled = false;
    setFullUri(null);
    setFullLoaded(false);
    void loadFull().then(resolved => { if (!cancelled) setFullUri(resolved); }, () => { if (!cancelled) setFullUri(uri); });
    return () => { cancelled = true; };
  }, [uri, thumbUri, loadFull]);

  const measureUri = thumbUri ?? fullUri ?? uri;
  useEffect(() => {
    if (initW > 0) {
      setNatural({kind: 'known', width: initW, height: initH});
      return;
    }
    let cancelled = false;
    setNatural({kind: 'pending'});
    // `Image.getSize` can stall on macOS for data: URIs; `onLoad` on the mounted Image usually resolves first, and
    // this timer guarantees the preview never stays hidden.
    const fallback = setTimeout(() => { if (!cancelled) setNatural(prev => (prev.kind === 'pending' ? {kind: 'failed'} : prev)); }, 600);
    Image.getSize(measureUri,
      (width, height) => { if (!cancelled) setNatural(width > 0 && height > 0 ? {kind: 'known', width, height} : {kind: 'failed'}); },
      () => { if (!cancelled) setNatural(prev => (prev.kind === 'pending' ? {kind: 'failed'} : prev)); },
    );
    return () => {
      cancelled = true;
      clearTimeout(fallback);
    };
  }, [measureUri, initW, initH]);

  const takeSize = useCallback((event: NativeSyntheticEvent<ImageLoadEventData>) => {
    const dims = readImageSize(event);
    if (!dims) return;
    // If the lightbox opened from a downscaled legacy thumbnail, grow once full-res dimensions arrive.
    setNatural(prev => (prev.kind !== 'known' || dims.width > prev.width || dims.height > prev.height ? {kind: 'known', ...dims} : prev));
  }, []);
  const markFailed = useCallback(() => setNatural(p => (p.kind === 'pending' ? {kind: 'failed'} : p)), []);
  return {natural, fullUri, fullLoaded, setFullLoaded, takeSize, markFailed};
}

function LightboxCanvas({imageRef, imgW, imgH, thumbUri, media, openMenu}: {
  imageRef: React.RefObject<View | null>; imgW: number; imgH: number; thumbUri?: string;
  media: ReturnType<typeof useLightboxMedia>; openMenu: () => void;
}) {
  const styles = useStyles();
  const showThumbLayer = Boolean(thumbUri && (!media.fullLoaded || !media.fullUri));
  return <View ref={imageRef} collapsable={false} style={styles.imageFrame}>
    <Pressable focusable={false} onPress={e => { if (isControlClick(e)) openMenu(); }} {...secondaryProps(openMenu)}>
      <View style={{width: imgW, height: imgH}}>
        {showThumbLayer && thumbUri ? <Image source={{uri: thumbUri}} style={{width: imgW, height: imgH}} resizeMode="contain"
          onLoad={media.takeSize} onError={media.markFailed} /> : null}
        {media.fullUri ? <Image source={{uri: media.fullUri}} style={[showThumbLayer ? StyleSheet.absoluteFill : null, {width: imgW, height: imgH}]}
          resizeMode="contain"
          onLoad={e => {
            media.takeSize(e);
            media.setFullLoaded(true);
          }}
          onError={() => {
            media.markFailed();
            media.setFullLoaded(true);
          }} /> : null}
      </View>
    </Pressable>
  </View>;
}

function ImageLightboxBody({uri, suggestedName, thumbUri, initialSize, loadFull, onClose}: LightboxProps) {
  const styles = useStyles();
  const viewport = useViewport();
  const media = useLightboxMedia(uri, thumbUri, initialSize, loadFull);
  const copied = useFlashFlag();
  const saved = useFlashFlag();
  const [menuAnchor, setMenuAnchor] = useState<Rect | null>(null);
  const imageRef = useRef<View>(null);
  useEscape(onClose, !menuAnchor);

  const fileName = suggestedName ?? suggestedImageName(uri);
  const {narrow, imgW, imgH} = fitLightbox(media.natural, viewport);
  const activeUri = media.fullUri ?? uri;
  const lazyLoad = media.fullUri ? undefined : loadFull;
  const resolveFull = useCallback(() => {
    if (media.fullUri) return Promise.resolve(media.fullUri);
    return loadFull ? loadFull().catch(() => uri) : Promise.resolve(uri);
  }, [media.fullUri, loadFull, uri]);
  const onCopy = useCallback(() => { void resolveFull().then(t => copyImage(t)).then(ok => { if (ok) copied.flash(); }, () => {}); }, [resolveFull, copied]);
  const onSave = useCallback(() => { void resolveFull().then(t => saveImage(t, fileName)).then(ok => { if (ok) saved.flash(); }, () => {}); }, [resolveFull,
    fileName, saved]);
  const openMenu = useCallback(() => {
    openImageContextMenu({
      uri: activeUri, suggestedName: fileName, loadFull: lazyLoad, onCopy, onSave,
      onFallback: () => { void measure(imageRef).then(r => setMenuAnchor({x: r.x + r.width / 2 - 80, y: r.y + 12, width: 1, height: 1})); },
    });
  }, [activeUri, fileName, lazyLoad, onCopy, onSave]);

  return <>
    <Backdrop label="Close image preview" onPress={onClose} style={styles.backdrop} />
    <SafeAreaView pointerEvents="box-none" style={StyleSheet.absoluteFill}>
      <View pointerEvents="box-none" style={[styles.wrap, media.natural.kind === 'pending' && styles.hidden]}>
        <View pointerEvents="box-none" style={[styles.stage, narrow && styles.stageNarrow]}>
          {narrow ? null : <View pointerEvents="none" style={styles.sideSpacer} />}
          <LightboxCanvas imageRef={imageRef} imgW={imgW} imgH={imgH} thumbUri={thumbUri} media={media} openMenu={openMenu} />
          <LightboxActions narrow={narrow} copied={copied.on} saved={saved.on} onClose={onClose} onCopy={onCopy} onSave={onSave} />
        </View>
      </View>
    </SafeAreaView>
    {menuAnchor ? <ImageContextMenu anchor={menuAnchor} uri={activeUri} suggestedName={fileName} loadFull={lazyLoad} onClose={() => setMenuAnchor(null)} />
      : null}
  </>;
}

/** Full-size image preview modal with Copy, Save, right-click menu, and Escape/backdrop dismiss. */
export function ImageLightbox(props: LightboxProps) {
  return <Portal><ImageLightboxBody {...props} /></Portal>;
}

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
