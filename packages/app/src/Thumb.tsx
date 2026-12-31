import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Image, PixelRatio, StyleSheet, View, type ImageLoadEventData, type LayoutChangeEvent, type NativeSyntheticEvent} from 'react-native';
import {brandColors} from './colors';
import {Hoverable} from './controls';
import {fileUri, secondaryProps, web} from './host';
import {Icon} from './Icon';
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
/** Standardized pixel buckets matching `crates/umbratic-engine/src/images.rs` so views share cached thumbnails. */
const THUMB_BUCKETS = [128, 256, 512, 1280, 2048] as const;

type Size = {width: number; height: number};

/** Pixel cap for a thumbnail filling `bounds`, rounded up to a cache bucket. */
export function bucketMaxPx(bounds: PictureBounds, scale = PixelRatio.get() || 1): number {
  const effectiveScale = Math.min(Math.max(scale || 1, 1), 2);
  const wanted = Math.ceil(Math.max(bounds.width, bounds.height) * effectiveScale);
  for (let i = 0; i < THUMB_BUCKETS.length; i++) {
    if (wanted <= THUMB_BUCKETS[i]) return THUMB_BUCKETS[i];
  }
  return THUMB_BUCKETS[THUMB_BUCKETS.length - 1];
}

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
 * result does not hang on how a host draws `cover` (react-native-macos resamples for it). When `initialSize` is known
 * (stored on `MessageImage` from the engine's header scan), the exact box is reserved on frame 0 with no resize jump
 * or `Image.getSize` pass. Otherwise the size comes from the Image's own `onLoad` (`nativeEvent.source` on native,
 * `nativeEvent.target.naturalWidth/Height` on web), falling back to `getSize` only if neither reports it.
 */
export const Picture = memo(function Picture({uri, bounds, initialSize, onError}: {
  uri: string; bounds: PictureBounds; initialSize?: Size | null; onError?: () => void;
}) {
  const styles = useStyles();
  const fixed = initialSize && initialSize.width > 0 && initialSize.height > 0 ? initialSize : null;
  const [natural, setNatural] = useState<Size | null>(() => fixed ?? known(bounds).get(uri) ?? null);
  const lastUriRef = useRef(uri);
  useEffect(() => {
    if (fixed) {
      setNatural(prev => (prev && prev.width === fixed.width && prev.height === fixed.height ? prev : fixed));
      lastUriRef.current = uri;
      return;
    }
    const hit = known(bounds).get(uri) ?? null;
    if (lastUriRef.current !== uri) {
      lastUriRef.current = uri;
      setNatural(hit);
    } else if (hit) {
      setNatural(prev => (prev && prev.width === hit.width && prev.height === hit.height ? prev : hit));
    }
    // If only `bounds` changed for the same `uri` (e.g. ReplyPictures measured narrower room), keep the known size
    // rather than wiping it back to null when `<Image onLoad>` will not fire a second time.
  }, [bounds, uri, fixed?.width, fixed?.height]);
  const imageSource = useMemo(() => ({uri}), [uri]);
  const onLoad = useCallback((event: NativeSyntheticEvent<ImageLoadEventData>) => {
    // When intrinsic full-res dimensions were supplied by the engine, keep them so a downscaled thumbnail never shrinks the box.
    if (fixed) return;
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
    const native = event.nativeEvent as ImageLoadEventData & {target?: {naturalWidth?: number; naturalHeight?: number}};
    const source = native?.source;
    const target = native?.target;
    if (source && source.width > 0 && source.height > 0) take(source.width, source.height);
    else if (target && (target.naturalWidth ?? 0) > 0 && (target.naturalHeight ?? 0) > 0) take(target.naturalWidth!, target.naturalHeight!);
    else Image.getSize(uri, take, () => undefined);
  }, [bounds, uri, fixed]);
  const box = fitPicture(fixed ?? natural, bounds);
  return <Image source={imageSource} onLoad={onLoad} onError={onError} resizeMode="contain" style={[styles.picture, box]} />;
});

/** The box a picture's place takes while its file is still being read. */
export function PicturePlaceholder({bounds, initialSize}: {bounds: PictureBounds; initialSize?: Size | null}) {
  const styles = useStyles();
  const knownSize = initialSize && initialSize.width > 0 && initialSize.height > 0 ? initialSize : null;
  return <View style={[styles.picture, fitPicture(knownSize, bounds)]} />;
}

/** How a picture the engine keeps is read when it cannot be opened from disk or via direct loopback `/media`:
 * as a `data:` URL over RPC, optionally downscaled to `maxPx`. */
let readKept: ((path: string, maxPx?: number) => Promise<string>) | null = null;
/** Direct authenticated HTTP `/media` URL builder for loopback / SSH-tunneled engines, avoiding base64 & WebSocket framing. */
let mediaUrlFor: ((path: string, maxPx?: number) => string | null) | null = null;
/** Whether the open engine's pictures are on this computer's disk, so a native host draws them from their files. */
let keptHere = true;
/** Incremented whenever the active picture reader changes so mounted pictures reload cleanly across computer switches. */
let keptEpoch = 0;
const keptListeners = new Set<() => void>();

const webImageCache = new Map<string, string>();
let webImageCacheChars = 0;
const inFlightWebImages = new Map<string, Promise<string>>();
const MAX_WEB_IMAGE_CACHE = 64;
const MAX_WEB_IMAGE_CHARS = 24 * 1024 * 1024;

function cacheKey(path: string, maxPx?: number): string {
  return maxPx && maxPx > 0 ? `${path}\0${maxPx}` : path;
}

/** Tells the pictures the engine keeps how to read one, or that they cannot be read now, whether that engine is on
 * this computer, and optionally how to build direct authenticated HTTP `/media` URLs for it. */
export function readKeptPicturesWith(
  read: ((path: string, maxPx?: number) => Promise<string>) | null,
  here = true,
  mediaUrl: ((path: string, maxPx?: number) => string | null) | null = null,
) {
  if (readKept === read && keptHere === here && mediaUrlFor === mediaUrl) return;
  readKept = read;
  keptHere = here;
  mediaUrlFor = mediaUrl;
  webImageCache.clear();
  webImageCacheChars = 0;
  inFlightWebImages.clear();
  keptEpoch++;
  keptListeners.forEach(listener => listener());
}

/** Retries any mounted pictures that failed transiently (e.g. while disconnected) or upgrades to direct `/media` URLs
 * once the engine handshake finishes, without clearing already-cached images. */
export function retryKeptPictures() {
  keptEpoch++;
  keptListeners.forEach(listener => listener());
}

function getWebImage(key: string): string | undefined {
  const hit = webImageCache.get(key);
  if (hit !== undefined) {
    webImageCache.delete(key);
    webImageCache.set(key, hit);
  }
  return hit;
}

function setWebImage(key: string, dataUrl: string) {
  const prev = webImageCache.get(key);
  if (prev !== undefined) {
    webImageCacheChars -= prev.length;
    webImageCache.delete(key);
  }
  if (dataUrl.length > MAX_WEB_IMAGE_CHARS) return;
  while (webImageCache.size >= MAX_WEB_IMAGE_CACHE || webImageCacheChars + dataUrl.length > MAX_WEB_IMAGE_CHARS) {
    const oldest = webImageCache.keys().next().value;
    if (oldest === undefined) break;
    const evicted = webImageCache.get(oldest);
    if (evicted) webImageCacheChars -= evicted.length;
    webImageCache.delete(oldest);
  }
  webImageCache.set(key, dataUrl);
  webImageCacheChars += dataUrl.length;
}

function fetchViaRpc(path: string, maxPx?: number): Promise<string> {
  const key = cacheKey(path, maxPx);
  const cached = getWebImage(key);
  if (cached) return Promise.resolve(cached);
  const reader = readKept;
  if (!reader) return Promise.reject(new Error('Image reader unavailable.'));
  let pending = inFlightWebImages.get(key);
  if (!pending) {
    const activeEpoch = keptEpoch;
    pending = reader(path, maxPx).then(dataUrl => {
      if (keptEpoch === activeEpoch) {
        inFlightWebImages.delete(key);
        setWebImage(key, dataUrl);
      }
      return dataUrl;
    }, cause => {
      if (keptEpoch === activeEpoch) inFlightWebImages.delete(key);
      throw cause;
    });
    inFlightWebImages.set(key, pending);
  }
  return pending;
}

/** Starts loading kept message images as soon as a message arrives, in parallel with React rendering it. */
export function prefetchKeptPictures(images: readonly MessageImage[] | undefined) {
  if (!images?.length) return;
  if (!web && keptHere) return;
  const limit = Math.min(images.length, 6);
  for (let i = 0; i < limit; i++) {
    const image = images[i];
    if (!image?.path) continue;
    const maxPx = bucketMaxPx(image.source ? REPLY_PICTURE : MESSAGE_PICTURE);
    const direct = mediaUrlFor?.(image.path, maxPx) ?? null;
    if (direct) {
      void Image.prefetch(direct).catch(() => undefined);
    } else if (readKept) {
      fetchViaRpc(image.path, maxPx).catch(() => undefined);
    }
  }
}

/** A picture the engine keeps, as an address to draw: its disk file, direct `/media` URL, or RPC `data:` URL. */
function useKeptPicture(path: string, maxPx?: number): {uri: string | null; failed: boolean; onFail: () => void} {
  const [epoch, setEpoch] = useState(keptEpoch);
  useEffect(() => {
    const onChange = () => setEpoch(keptEpoch);
    keptListeners.add(onChange);
    if (keptEpoch !== epoch) setEpoch(keptEpoch);
    return () => { keptListeners.delete(onChange); };
  }, []);
  const fromDisk = !web && keptHere;
  const direct = !fromDisk ? (mediaUrlFor?.(path, maxPx) ?? null) : null;
  const key = cacheKey(path, maxPx);
  const [rpcUri, setRpcUri] = useState<string | null>(() => (fromDisk || direct ? null : (getWebImage(key) ?? null)));
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    setFailed(false);
    if (fromDisk || direct) return;
    const cached = getWebImage(key);
    if (cached) { setRpcUri(cached); return; }
    if (!readKept) { setRpcUri(null); return; }
    setRpcUri(null);
    const activeEpoch = keptEpoch;
    let cancelled = false;
    fetchViaRpc(path, maxPx).then(dataUrl => {
      if (!cancelled && keptEpoch === activeEpoch) setRpcUri(dataUrl);
    }, () => {
      if (!cancelled && keptEpoch === activeEpoch) setFailed(true);
    });
    return () => { cancelled = true; };
  }, [path, maxPx, key, fromDisk, direct, epoch]);
  const uri = fromDisk ? fileUri(path) : (direct ?? rpcUri);
  const onFail = useCallback(() => setFailed(true), []);
  return {uri, failed, onFail};
}

/** A picture the engine keeps, or a `data:` URL, filling a square of `size` points. Not drawn until it is here, nor when it cannot be read. */
export const KeptPicture = memo(function KeptPicture({path, size}: {path: string; size: number}) {
  return path.startsWith('data:') ? <Filling uri={path} size={size} /> : <KeptFilling path={path} size={size} />;
});

function KeptFilling({path, size}: {path: string; size: number}) {
  const maxPx = bucketMaxPx({width: size, height: size});
  const {uri, failed, onFail} = useKeptPicture(path, maxPx);
  return uri && !failed ? <Filling uri={uri} size={size} onError={onFail} /> : null;
}

function Filling({uri, size, onError}: {uri: string; size: number; onError?: () => void}) {
  const source = useMemo(() => ({uri}), [uri]);
  return <Image source={source} resizeMode="cover" style={{width: size, height: size}} onError={onError} />;
}

/** A picture opened larger. */
export type ImagePreview = {
  uri: string;
  suggestedName: string;
  /** Already-loaded thumbnail URI so the lightbox appears immediately while full-res decodes or fetches. */
  thumbUri?: string;
  /** Known intrinsic pixel size so the lightbox opens at its final dimensions with zero hidden-opacity delay. */
  initialSize?: Size;
  /** Fetches the full-resolution `data:` URL on demand when `uri` is a remote thumbnail. */
  loadFull?: () => Promise<string>;
};

/**
 * A picture the engine keeps on disk, a message's or a step's, drawn within `bounds`: pressed, it opens larger
 * (`onPreview`); a secondary click opens its menu. Native local hosts draw it from its file, web/Linux/SSH hosts
 * stream raw bytes from authenticated loopback HTTP `/media`, and remote devices fetch a compact resized thumbnail
 * over RPC (upgrading to full resolution when opened, copied, or saved).
 * One that cannot be read, its file gone, is not drawn at all.
 */
export const KeptThumb = memo(function KeptThumb({image, bounds, label, onPreview}: {
  image: MessageImage; bounds: PictureBounds; label: string; onPreview?: (preview: ImagePreview) => void;
}) {
  const styles = useStyles();
  const initialSize = useMemo<Size | null>(
    () => (image.width && image.height ? {width: image.width, height: image.height} : null),
    [image.width, image.height],
  );
  const maxPx = bucketMaxPx(bounds);
  const {uri, failed, onFail} = useKeptPicture(image.path, maxPx);
  const [menuAnchor, setMenuAnchor] = useState<Rect | null>(null);
  const thumbRef = useRef<View>(null);
  const suggestedName = suggestedImageName(image.path);
  const fromDisk = !web && keptHere;
  const fullDirect = !fromDisk ? (mediaUrlFor?.(image.path) ?? null) : null;
  const fullUri = fromDisk ? fileUri(image.path) : fullDirect;
  const loadFull = useMemo(
    () => (fullUri ? undefined : () => fetchViaRpc(image.path)),
    [fullUri, image.path],
  );
  const openPreview = useCallback(() => {
    if (!uri) return;
    const knownSize = initialSize ?? known(bounds).get(uri) ?? undefined;
    onPreview?.({
      uri: fullUri ?? uri,
      suggestedName,
      thumbUri: fullUri && fullUri !== uri ? uri : (!fullUri ? uri : undefined),
      initialSize: knownSize,
      loadFull,
    });
  }, [uri, fullUri, suggestedName, initialSize, bounds, loadFull, onPreview]);
  const openMenu = useCallback(() => {
    if (!uri) return;
    openImageContextMenu({
      uri: fullUri ?? uri,
      suggestedName,
      loadFull,
      onOpen: openPreview,
      onFallback: () => { measure(thumbRef).then(setMenuAnchor); },
    });
  }, [uri, fullUri, suggestedName, loadFull, openPreview]);
  const closeMenu = useCallback(() => setMenuAnchor(null), []);
  if (failed) return null;
  if (!uri) return <PicturePlaceholder bounds={bounds} initialSize={initialSize} />;
  return <View ref={thumbRef} collapsable={false}>
    <Hoverable accessibilityRole="button" accessibilityLabel={label}
      onPress={event => (isControlClick(event) ? openMenu() : openPreview())}
      {...secondaryProps(openMenu)}
      style={({pressed}) => [styles.thumbPress, pressed && {opacity: 0.8}]}>
      <Picture uri={uri} bounds={bounds} initialSize={initialSize} onError={onFail} />
    </Hoverable>
    {menuAnchor ? (
      <ImageContextMenu anchor={menuAnchor} uri={fullUri ?? uri} suggestedName={suggestedName} loadFull={loadFull} onOpen={openPreview} onClose={closeMenu} />
    ) : null}
  </View>;
});

/** A video without a still takes this shape, and no more room than it needs. */
const BARE_VIDEO: Size = {width: 320, height: 180};

/** A video an agent shows: a still of it with a play button, pressed to play it (`onPlay`). Where nothing plays it, as
 * on the phone, the still is a picture like any other. */
const KeptVideo = memo(function KeptVideo({image, bounds, label, onPreview, onPlay}: {
  image: MessageImage; bounds: PictureBounds; label: string; onPreview?: (preview: ImagePreview) => void; onPlay?: (path: string) => void;
}) {
  const styles = useStyles();
  const initialSize = useMemo<Size | null>(() => (image.width && image.height ? {width: image.width, height: image.height} : null), [image.width, image.height]);
  if (!onPlay) return image.path ? <KeptThumb image={image} bounds={bounds} label={label || 'View picture'} onPreview={onPreview} /> : null;
  return <Hoverable accessibilityRole="button" accessibilityLabel={label ? `Play ${label}` : 'Play video'} onPress={() => onPlay(image.video!)}
    style={({pressed}) => [styles.thumbPress, pressed && {opacity: 0.8}]}>
    {({hovered}) => <>
      {image.path ? <VideoStill path={image.path} bounds={bounds} initialSize={initialSize} /> : <View style={[styles.picture, styles.bareVideo, {maxWidth: bounds.width}]} />}
      <View pointerEvents="none" style={styles.playPlace}>
        <View style={[styles.play, hovered && styles.playHovered]}><View style={styles.playMark}><Icon name="play" size={22} color={brandColors.playMark} /></View></View>
      </View>
    </>}
  </Hoverable>;
});

function VideoStill({path, bounds, initialSize}: {path: string; bounds: PictureBounds; initialSize: Size | null}) {
  const {uri, failed, onFail} = useKeptPicture(path, bucketMaxPx(bounds));
  return uri && !failed ? <Picture uri={uri} bounds={bounds} initialSize={initialSize} onError={onFail} /> : <PicturePlaceholder bounds={bounds} initialSize={initialSize} />;
}

/** `REPLY_PICTURE` for each narrower room, kept so a size known for one stays known (`KNOWN`). */
const REPLY_BOUNDS = new Map<number, PictureBounds>();
let replyRoom = REPLY_PICTURE.width;

/** Pictures and videos an agent shows in its reply, side by side where they fit, none wider than the reply. */
export const ReplyPictures = memo(function ReplyPictures({pictures, marginTop, onPreview, onPlay}: {
  pictures: {image: MessageImage; label: string}[]; marginTop: number; onPreview?: (preview: ImagePreview) => void; onPlay?: (path: string) => void;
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
    {pictures.map(({image, label}, index) => image.video
      ? <KeptVideo key={`${image.video}-${index}`} image={image} bounds={drawn} label={label} onPreview={onPreview} onPlay={onPlay} />
      : <KeptThumb key={`${image.path}-${index}`} image={image} bounds={drawn} label={label || 'View picture'} onPreview={onPreview} />)}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  picture: {borderRadius: 8, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, backgroundColor: colors.fill},
  thumbPress: {borderRadius: 8},
  bareVideo: {...BARE_VIDEO, backgroundColor: brandColors.videoGround},
  playPlace: {...StyleSheet.absoluteFillObject, alignItems: 'center', justifyContent: 'center'},
  play: {width: 56, height: 56, borderRadius: 28, alignItems: 'center', justifyContent: 'center', backgroundColor: brandColors.playGround,
    borderWidth: 1, borderColor: brandColors.playEdge},
  playHovered: {backgroundColor: brandColors.videoGround},
  // A triangle looks centered a little to the right of where it is.
  playMark: {marginLeft: 3},
  replyPictures: {flexDirection: 'row', flexWrap: 'wrap', gap: 8},
}));
