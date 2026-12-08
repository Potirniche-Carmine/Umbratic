import React, {useCallback, useEffect, useRef, useState} from 'react';
import {Image, PixelRatio, Pressable, StyleSheet, View} from 'react-native';
import {Hoverable} from './controls';
import {useEscape} from './escape';
import {copyImage, saveImage, secondaryProps} from './host';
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
  const clean = uriOrPath.replace(/^file:\/\//, '').split(/[?#]/)[0];
  const last = clean.slice(clean.lastIndexOf('/') + 1);
  if (!last) return 'image.png';
  try {
    return decodeURIComponent(last) || 'image.png';
  } catch {
    return last;
  }
}

/** Right-click / Control-click context menu for an image thumbnail or preview. */
export function ImageContextMenu({anchor, uri, suggestedName, onOpen, onRemove, onClose}: {
  anchor: Rect; uri: string; suggestedName?: string; onOpen?: () => void; onRemove?: () => void; onClose: () => void;
}) {
  const name = suggestedName || suggestedImageName(uri);
  return <Popover anchor={anchor} width={174} offset={6} instant label="Image actions" onClose={onClose}>
    {onOpen ? <MenuRow label="Open" icon="external" onPress={() => { onClose(); onOpen(); }} /> : null}
    <MenuRow label="Copy image" icon="copy" onPress={() => { onClose(); copyImage(uri).catch(() => undefined); }} />
    <MenuRow label="Save image…" icon="download" onPress={() => { onClose(); saveImage(uri, name).catch(() => undefined); }} />
    {onRemove ? <>
      <MenuRule />
      <MenuRow label="Remove" icon="trash" danger onPress={() => { onClose(); onRemove(); }} />
    </> : null}
  </Popover>;
}

type NaturalSize = {width: number; height: number} | 'failed' | null;

function ImageLightboxBody({uri, suggestedName, onClose}: {uri: string; suggestedName?: string; onClose: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const viewport = useViewport();
  const [natural, setNatural] = useState<NaturalSize>(null);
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
    let cancelled = false;
    setNatural(null);
    Image.getSize(
      uri,
      (width, height) => {
        if (!cancelled) setNatural(width > 0 && height > 0 ? {width, height} : 'failed');
      },
      () => {
        if (!cancelled) setNatural('failed');
      },
    );
    return () => { cancelled = true; };
  }, [uri]);

  const fileName = suggestedName || suggestedImageName(uri);
  let imgW = 0;
  let imgH = 0;
  if (natural === 'failed') {
    imgW = Math.round(viewport.width * 0.6);
    imgH = Math.round(viewport.height * 0.6);
  } else if (natural) {
    const divisor = natural.width > viewport.width ? 2 : (PixelRatio.get() || 1);
    const baseW = natural.width / divisor;
    const baseH = natural.height / divisor;
    const maxW = viewport.width * 0.8;
    const maxH = viewport.height * 0.8;
    const fit = Math.min(1, maxW / baseW, maxH / baseH);
    imgW = Math.max(1, Math.round(baseW * fit));
    imgH = Math.max(1, Math.round(baseH * fit));
  }

  const onCopy = useCallback(() => {
    copyImage(uri).then(ok => {
      if (!ok) return;
      setCopied(true);
      if (copyTimer.current !== undefined) clearTimeout(copyTimer.current);
      copyTimer.current = setTimeout(() => setCopied(false), 1600);
    }, () => undefined);
  }, [uri]);

  const onSave = useCallback(() => {
    saveImage(uri, fileName).then(ok => {
      if (!ok) return;
      setSaved(true);
      if (saveTimer.current !== undefined) clearTimeout(saveTimer.current);
      saveTimer.current = setTimeout(() => setSaved(false), 1600);
    }, () => undefined);
  }, [uri, fileName]);

  const openMenu = useCallback(() => {
    measure(imageRef).then(rect => setMenuAnchor({x: rect.x + rect.width / 2 - 80, y: rect.y + 12, width: 1, height: 1}));
  }, []);

  return <>
    <Backdrop label="Close image preview" onPress={onClose} style={{backgroundColor: colors.backdrop}} />
    {natural ? <View pointerEvents="box-none" style={styles.wrap}>
      <View pointerEvents="box-none" style={styles.stage}>
        <View pointerEvents="none" style={styles.sideSpacer} />
        <View ref={imageRef} collapsable={false} style={styles.imageFrame}>
          <Pressable focusable={false}
            onPress={event => { if (isControlClick(event)) openMenu(); }}
            {...secondaryProps(openMenu)}>
            <Image source={{uri}} style={{width: imgW, height: imgH}} resizeMode="contain" />
          </Pressable>
        </View>
        <View pointerEvents="box-none" style={styles.actions}>
          <Hoverable accessibilityRole="button" accessibilityLabel="Close image preview" onPress={onClose} hitSlop={4}
            style={({hovered, pressed}) => [styles.iconBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
            <Icon name="close" color={colors.text} size={15} />
          </Hoverable>
          <Hoverable accessibilityRole="button" accessibilityLabel="Copy image" onPress={onCopy} hitSlop={4}
            style={({hovered, pressed}) => [styles.iconBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
            <Icon name={copied ? 'check' : 'copy'} color={copied ? colors.text : colors.secondary} size={14} />
          </Hoverable>
          <Hoverable accessibilityRole="button" accessibilityLabel="Save image" onPress={onSave} hitSlop={4}
            style={({hovered, pressed}) => [styles.iconBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
            <Icon name={saved ? 'check' : 'download'} color={saved ? colors.text : colors.secondary} size={14} />
          </Hoverable>
        </View>
      </View>
    </View> : null}
    {menuAnchor ? <ImageContextMenu anchor={menuAnchor} uri={uri} suggestedName={fileName} onClose={() => setMenuAnchor(null)} /> : null}
  </>;
}

/** Full-size image preview modal with Copy, Save, right-click menu, and Escape/backdrop dismiss. */
export function ImageLightbox({uri, suggestedName, onClose}: {uri: string; suggestedName?: string; onClose: () => void}) {
  return <Portal><ImageLightboxBody uri={uri} suggestedName={suggestedName} onClose={onClose} /></Portal>;
}

const BUTTON_SIZE = 32;

const useStyles = themed(colors => StyleSheet.create({
  wrap: {...StyleSheet.absoluteFillObject, alignItems: 'center', justifyContent: 'center'},
  stage: {flexDirection: 'row', alignItems: 'flex-start', gap: 10},
  sideSpacer: {width: BUTTON_SIZE},
  imageFrame: {borderRadius: 10, backgroundColor: colors.menu, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.menuBorder,
    overflow: 'hidden', shadowColor: colors.shadow, shadowOpacity: 0.25, shadowRadius: 24, shadowOffset: {width: 0, height: 10}},
  actions: {flexDirection: 'column', gap: 8, width: BUTTON_SIZE},
  iconBtn: {width: BUTTON_SIZE, height: BUTTON_SIZE, borderRadius: BUTTON_SIZE / 2, alignItems: 'center', justifyContent: 'center',
    backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.menuBorder,
    shadowColor: colors.shadow, shadowOpacity: 0.16, shadowRadius: 8, shadowOffset: {width: 0, height: 2}},
}));
