import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Image, PixelRatio, StyleSheet, View, type ImageLoadEventData, type LayoutChangeEvent, type NativeSyntheticEvent} from 'react-native';
import {Hoverable} from './controls';
import {fileUri, secondaryProps, web} from './host';
import {ImageContextMenu, openImageContextMenu, suggestedImageName} from './ImageLightbox';
import {isControlClick, measure, type Rect} from './Menu';
import type {MessageImage} from './protocol';
import {themed} from './theme';

/** The most room a picture takes, in points: it keeps its own shape inside it and never grows past its own size. */
export type PictureBounds = {width: number; height: number};
/** A picture in a sent message, as a chat app shows an attachment. */
export const MESSAGE_PICTURE: PictureBounds = {width: 200, height: 140};
/** A picture an agent shows in its reply: large enough to read a screenshot. */
export const REPLY_PICTURE: PictureBounds = {width: 520, height: 420};
/** A picture a step looked at, under the step's line: small, as a glance at what the agent saw. */
export const STEP_PICTURE: PictureBounds = {width: 200, height: 96};
/** A picture in the message box: a strip as tall as the row, a panorama kept from taking all of it. */
export const COMPOSER_PICTURE: PictureBounds = {width: 160, height: 72};
/** No side smaller than this, so a sliver of a picture can still be pressed. */
const SMALLEST = 32;

type Size = {width: number; height: number};

/** The sizes the pictures already drawn told, for each bounds by address, so one drawn again (a thread shown again, a
 * chat reopened) takes its shape at once. For each bounds, as a host may tell the size it decoded to for those. */
const KNOWN = new WeakMap<PictureBounds, Map<string, Size>>();
const MAX_KNOWN = 128;

function known(bounds: PictureBounds): Map<string, Size> {
  let sizes = KNOWN.get(bounds);
  if (!sizes) KNOWN.set(bounds, sizes = new Map());
  return sizes;
}

/** The box a picture is drawn in: before its size is known, all of `bounds`, so that it only ever shrinks once, to its
 * own shape, as large as `bounds` lets it. A host that decodes the picture to fit the box it is first drawn in (a Mac
 * does) still tells a size of the same shape, and fitting that to `bounds` gives the same box. */
export function fitPicture(natural: Size | null, bounds: PictureBounds, scale = PixelRatio.get() || 1): Size {
  if (!natural) return {width: bounds.width, height: bounds.height};
  const width = natural.width / scale;
  const height = natural.height / scale;
  const fit = Math.min(1, bounds.width / width, bounds.height / height);
  return {width: Math.max(SMALLEST, Math.round(width * fit)), height: Math.max(SMALLEST, Math.round(height * fit))};
}

/**
 * A picture the person attached, drawn at its own width-to-height ratio. The view itself has that shape, so the
 * result does not hang on how a host draws `cover` (react-native-macos resamples for it). The size comes from the
 * Image's own `onLoad`, as in the preview, since `Image.getSize` can stall on macOS for `data:` URIs; only a host
 * whose `onLoad` does not say it (the browser) is asked with `getSize`, once the picture is loaded.
 */
export const Picture = memo(function Picture({uri, bounds, onError}: {uri: string; bounds: PictureBounds; onError?: () => void}) {
  const styles = useStyles();
  const [natural, setNatural] = useState<Size | null>(() => known(bounds).get(uri) ?? null);
  useEffect(() => { setNatural(known(bounds).get(uri) ?? null); }, [bounds, uri]);
  const imageSource = useMemo(() => ({uri}), [uri]);
  const onLoad = useCallback((event: NativeSyntheticEvent<ImageLoadEventData>) => {
    const take = (width: number, height: number) => {
      if (!(width > 0) || !(height > 0)) return;
      const size = {width, height};
      const sizes = known(bounds);
      if (sizes.size >= MAX_KNOWN) {
        const oldest = sizes.keys().next().value;
        if (oldest !== undefined) sizes.delete(oldest);
      }
      sizes.set(uri, size);
      setNatural(prev => (prev && prev.width === width && prev.height === height ? prev : size));
    };
    const source = event.nativeEvent?.source;
    if (source && source.width > 0 && source.height > 0) take(source.width, source.height);
    else Image.getSize(uri, take, () => undefined);
  }, [bounds, uri]);
  const box = fitPicture(natural, bounds);
  return <Image source={imageSource} onLoad={onLoad} onError={onError} resizeMode="contain" style={[styles.picture, box]} />;
});

/** The box a picture's place takes while its file is still being read. */
export function PicturePlaceholder({bounds}: {bounds: PictureBounds}) {
  const styles = useStyles();
  return <View style={[styles.picture, fitPicture(null, bounds)]} />;
}

/** How a picture the engine keeps is read when it cannot be opened from disk here, in the browser or from another
 * computer's engine: as a `data:` URL. */
let readKept: ((path: string) => Promise<string>) | null = null;
/** Whether the open engine's pictures are on this computer's disk, so a host draws them from their files. */
let keptHere = true;
/** Incremented whenever the active picture reader changes so mounted pictures reload cleanly across computer switches. */
let keptEpoch = 0;
const keptListeners = new Set<() => void>();

const webImageCache = new Map<string, string>();
let webImageCacheChars = 0;
const inFlightWebImages = new Map<string, Promise<string>>();
const MAX_WEB_IMAGE_CACHE = 48;
const MAX_WEB_IMAGE_CHARS = 16 * 1024 * 1024;

/** Tells the pictures the engine keeps how to read one, or that they cannot be read now, and whether that engine is on
 * this computer. The engine's hook sets it while it is connected. */
export function readKeptPicturesWith(read: ((path: string) => Promise<string>) | null, here = true) {
  if (readKept === read && keptHere === here) return;
  readKept = read;
  keptHere = here;
  webImageCache.clear();
  webImageCacheChars = 0;
  inFlightWebImages.clear();
  keptEpoch++;
  keptListeners.forEach(listener => listener());
}

/** Retries any mounted pictures that failed transiently (e.g. while disconnected) without clearing already-cached images. */
export function retryKeptPictures() {
  keptEpoch++;
  keptListeners.forEach(listener => listener());
}

function getWebImage(path: string): string | undefined {
  const hit = webImageCache.get(path);
  if (hit !== undefined) {
    webImageCache.delete(path);
    webImageCache.set(path, hit);
  }
  return hit;
}

function setWebImage(path: string, dataUrl: string) {
  const prev = webImageCache.get(path);
  if (prev !== undefined) {
    webImageCacheChars -= prev.length;
    webImageCache.delete(path);
  }
  if (dataUrl.length > MAX_WEB_IMAGE_CHARS) return;
  while (webImageCache.size >= MAX_WEB_IMAGE_CACHE || webImageCacheChars + dataUrl.length > MAX_WEB_IMAGE_CHARS) {
    const oldest = webImageCache.keys().next().value;
    if (oldest === undefined) break;
    const evicted = webImageCache.get(oldest);
    if (evicted) webImageCacheChars -= evicted.length;
    webImageCache.delete(oldest);
  }
  webImageCache.set(path, dataUrl);
  webImageCacheChars += dataUrl.length;
}

/** A picture the engine keeps, as an address to draw: its file, or what the engine answers with for it. Null until then. */
function useKeptPicture(path: string): {uri: string | null; failed: boolean; onFail: () => void} {
  const [epoch, setEpoch] = useState(keptEpoch);
  useEffect(() => {
    const onChange = () => setEpoch(keptEpoch);
    keptListeners.add(onChange);
    if (keptEpoch !== epoch) setEpoch(keptEpoch);
    return () => { keptListeners.delete(onChange); };
  }, []);
  const fromDisk = !web && keptHere;
  const [uri, setUri] = useState<string | null>(() => (fromDisk ? fileUri(path) : (getWebImage(path) ?? null)));
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    setFailed(false);
    if (fromDisk) { setUri(fileUri(path)); return; }
    const cached = getWebImage(path);
    if (cached) { setUri(cached); return; }
    const reader = readKept;
    if (!reader) { setUri(null); return; }
    setUri(null);
    const activeEpoch = keptEpoch;
    let pending = inFlightWebImages.get(path);
    if (!pending) {
      pending = reader(path).then(dataUrl => {
        if (keptEpoch === activeEpoch) {
          inFlightWebImages.delete(path);
          setWebImage(path, dataUrl);
        }
        return dataUrl;
      }, cause => {
        if (keptEpoch === activeEpoch) inFlightWebImages.delete(path);
        throw cause;
      });
      inFlightWebImages.set(path, pending);
    }
    let cancelled = false;
    pending.then(dataUrl => {
      if (!cancelled && keptEpoch === activeEpoch) setUri(dataUrl);
    }, () => { if (!cancelled && keptEpoch === activeEpoch) setFailed(true); });
    return () => { cancelled = true; };
  }, [path, fromDisk, epoch]);
  const onFail = useCallback(() => setFailed(true), []);
  return {uri, failed, onFail};
}

/** A picture the engine keeps, or a `data:` URL, filling a square of `size` points. Not drawn until it is here, nor when it cannot be read. */
export const KeptPicture = memo(function KeptPicture({path, size}: {path: string; size: number}) {
  return path.startsWith('data:') ? <Filling uri={path} size={size} /> : <KeptFilling path={path} size={size} />;
});

function KeptFilling({path, size}: {path: string; size: number}) {
  const {uri, failed, onFail} = useKeptPicture(path);
  return uri && !failed ? <Filling uri={uri} size={size} onError={onFail} /> : null;
}

function Filling({uri, size, onError}: {uri: string; size: number; onError?: () => void}) {
  const source = useMemo(() => ({uri}), [uri]);
  return <Image source={source} resizeMode="cover" style={{width: size, height: size}} onError={onError} />;
}

/** A picture opened larger. */
export type ImagePreview = {uri: string; suggestedName: string};

/**
 * A picture the engine keeps on disk, a message's or a step's, drawn within `bounds`: pressed, it opens larger
 * (`onPreview`); a secondary click opens its menu. A host draws it from its file, the browser, or a host showing another
 * computer's engine, asks the engine for it.
 * One that cannot be read, its file gone, is not drawn at all.
 */
export const KeptThumb = memo(function KeptThumb({image, bounds, label, onPreview}: {
  image: MessageImage; bounds: PictureBounds; label: string; onPreview?: (preview: ImagePreview) => void;
}) {
  const styles = useStyles();
  const {uri, failed, onFail} = useKeptPicture(image.path);
  const [menuAnchor, setMenuAnchor] = useState<Rect | null>(null);
  const thumbRef = useRef<View>(null);
  const suggestedName = suggestedImageName(image.path);
  const openPreview = useCallback(() => { if (uri) onPreview?.({uri, suggestedName}); }, [uri, suggestedName, onPreview]);
  const openMenu = useCallback(() => {
    if (!uri) return;
    openImageContextMenu({
      uri,
      suggestedName,
      onOpen: openPreview,
      onFallback: () => { measure(thumbRef).then(setMenuAnchor); },
    });
  }, [uri, suggestedName, openPreview]);
  const closeMenu = useCallback(() => setMenuAnchor(null), []);
  if (failed) return null;
  if (!uri) return <PicturePlaceholder bounds={bounds} />;
  return <View ref={thumbRef} collapsable={false}>
    <Hoverable accessibilityRole="button" accessibilityLabel={label}
      onPress={event => (isControlClick(event) ? openMenu() : openPreview())}
      {...secondaryProps(openMenu)}
      style={({pressed}) => [styles.thumbPress, pressed && {opacity: 0.8}]}>
      <Picture uri={uri} bounds={bounds} onError={onFail} />
    </Hoverable>
    {menuAnchor ? (
      <ImageContextMenu anchor={menuAnchor} uri={uri} suggestedName={suggestedName} onOpen={openPreview} onClose={closeMenu} />
    ) : null}
  </View>;
});

/** `REPLY_PICTURE` for each narrower room, kept so a size known for one stays known (`KNOWN`). */
const REPLY_BOUNDS = new Map<number, PictureBounds>();
let replyRoom = REPLY_PICTURE.width;

/** Pictures an agent shows in its reply, side by side where they fit, none wider than the reply. */
export const ReplyPictures = memo(function ReplyPictures({pictures, marginTop, onPreview}: {
  pictures: {image: MessageImage; label: string}[]; marginTop: number; onPreview?: (preview: ImagePreview) => void;
}) {
  const styles = useStyles();
  const [room, setRoom] = useState(replyRoom);
  const onLayout = useCallback((event: LayoutChangeEvent) => {
    replyRoom = Math.max(SMALLEST, Math.min(REPLY_PICTURE.width, Math.floor(event.nativeEvent.layout.width)));
    setRoom(replyRoom);
  }, []);
  let bounds = REPLY_BOUNDS.get(room);
  if (!bounds) REPLY_BOUNDS.set(room, bounds = {width: room, height: REPLY_PICTURE.height});
  const drawn = bounds;
  return <View onLayout={onLayout} style={[styles.replyPictures, {marginTop}]}>
    {pictures.map(({image, label}, index) => <KeptThumb key={`${image.path}-${index}`} image={image} bounds={drawn} label={label || 'View picture'} onPreview={onPreview} />)}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  picture: {borderRadius: 8, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, backgroundColor: colors.fill},
  thumbPress: {borderRadius: 8},
  replyPictures: {flexDirection: 'row', flexWrap: 'wrap', gap: 8},
}));
