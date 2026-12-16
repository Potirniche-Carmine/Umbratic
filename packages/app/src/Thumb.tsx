import React, {memo, useEffect, useState} from 'react';
import {Image, PixelRatio, StyleSheet, View, type ImageLoadEventData, type NativeSyntheticEvent} from 'react-native';
import {themed} from './theme';

/** The most room a picture takes, in points: it keeps its own shape inside it and never grows past its own size. */
export type PictureBounds = {width: number; height: number};
/** A picture in a sent message, as a chat app shows an attachment. */
export const MESSAGE_PICTURE: PictureBounds = {width: 320, height: 220};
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
export const Picture = memo(function Picture({uri, bounds}: {uri: string; bounds: PictureBounds}) {
  const styles = useStyles();
  const [natural, setNatural] = useState<Size | null>(() => known(bounds).get(uri) ?? null);
  useEffect(() => { setNatural(known(bounds).get(uri) ?? null); }, [bounds, uri]);
  const onLoad = (event: NativeSyntheticEvent<ImageLoadEventData>) => {
    const take = (width: number, height: number) => {
      if (!(width > 0) || !(height > 0)) return;
      const size = {width, height};
      const sizes = known(bounds);
      if (sizes.size >= MAX_KNOWN) sizes.clear();
      sizes.set(uri, size);
      setNatural(prev => (prev && prev.width === width && prev.height === height ? prev : size));
    };
    const source = event.nativeEvent?.source;
    if (source && source.width > 0 && source.height > 0) take(source.width, source.height);
    else Image.getSize(uri, take, () => undefined);
  };
  const box = fitPicture(natural, bounds);
  return <Image source={{uri}} onLoad={onLoad} resizeMode="contain" style={[styles.picture, box]} />;
});

/** The box a picture's place takes while its file is still being read. */
export function PicturePlaceholder({bounds}: {bounds: PictureBounds}) {
  const styles = useStyles();
  return <View style={[styles.picture, fitPicture(null, bounds)]} />;
}

const useStyles = themed(colors => StyleSheet.create({
  picture: {borderRadius: 8, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, backgroundColor: colors.fill},
}));
