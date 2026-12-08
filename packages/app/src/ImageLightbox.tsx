import React, {useCallback, useEffect, useRef, useState} from 'react';
import {Image, Pressable, StyleSheet, Text, View} from 'react-native';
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

function ImageLightboxBody({uri, suggestedName, onClose}: {uri: string; suggestedName?: string; onClose: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const viewport = useViewport();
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

  const fileName = suggestedName || suggestedImageName(uri);
  const maxW = Math.max(260, viewport.width - 96);
  const maxH = Math.max(260, viewport.height - 96);
  const barHeight = 40;
  const imgW = maxW - 24;
  const imgH = Math.max(160, maxH - barHeight - 24);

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
    <View pointerEvents="box-none" style={styles.wrap}>
      <View style={[styles.card, {maxWidth: maxW, maxHeight: maxH}]}>
        <View style={styles.bar}>
          <Text selectable={false} numberOfLines={1} style={styles.fileName}>{fileName}</Text>
          <View style={styles.actions}>
            <Hoverable accessibilityRole="button" accessibilityLabel="Copy image" onPress={onCopy}
              style={({hovered, pressed}) => [styles.actionBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
              <Icon name={copied ? 'check' : 'copy'} color={copied ? colors.text : colors.secondary} size={13} />
              <Text selectable={false} style={[styles.actionLabel, copied && {color: colors.text}]}>{copied ? 'Copied' : 'Copy'}</Text>
            </Hoverable>
            <Hoverable accessibilityRole="button" accessibilityLabel="Save image" onPress={onSave}
              style={({hovered, pressed}) => [styles.actionBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
              <Icon name={saved ? 'check' : 'download'} color={saved ? colors.text : colors.secondary} size={13} />
              <Text selectable={false} style={[styles.actionLabel, saved && {color: colors.text}]}>{saved ? 'Saved' : 'Save'}</Text>
            </Hoverable>
            <Hoverable accessibilityRole="button" accessibilityLabel="Close image preview" onPress={onClose} hitSlop={6}
              style={({hovered, pressed}) => [styles.closeBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
              <Icon name="close" color={colors.text} size={15} />
            </Hoverable>
          </View>
        </View>
        <View ref={imageRef} collapsable={false} style={styles.imageWrap}>
          <Pressable focusable={false}
            onPress={event => { if (isControlClick(event)) openMenu(); }}
            {...secondaryProps(openMenu)}>
            <Image source={{uri}} style={{width: imgW, height: imgH}} resizeMode="contain" />
          </Pressable>
        </View>
      </View>
    </View>
    {menuAnchor ? <ImageContextMenu anchor={menuAnchor} uri={uri} suggestedName={fileName} onClose={() => setMenuAnchor(null)} /> : null}
  </>;
}

/** Full-size image preview modal with Copy, Save, right-click menu, and Escape/backdrop dismiss. */
export function ImageLightbox({uri, suggestedName, onClose}: {uri: string; suggestedName?: string; onClose: () => void}) {
  return <Portal><ImageLightboxBody uri={uri} suggestedName={suggestedName} onClose={onClose} /></Portal>;
}

const useStyles = themed(colors => StyleSheet.create({
  wrap: {...StyleSheet.absoluteFillObject, alignItems: 'center', justifyContent: 'center', padding: 32},
  card: {borderRadius: 12, backgroundColor: colors.menu, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.menuBorder,
    overflow: 'hidden', shadowColor: colors.shadow, shadowOpacity: 0.25, shadowRadius: 24, shadowOffset: {width: 0, height: 10}},
  bar: {height: 40, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 12,
    paddingLeft: 14, paddingRight: 8, borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  fileName: {fontSize: 12.5, fontWeight: '500', color: colors.muted, flexShrink: 1},
  actions: {flexDirection: 'row', alignItems: 'center', gap: 4, flexShrink: 0},
  actionBtn: {flexDirection: 'row', alignItems: 'center', gap: 5, height: 26, paddingHorizontal: 8, borderRadius: 6},
  actionLabel: {fontSize: 12, fontWeight: '500', color: colors.secondary},
  closeBtn: {width: 26, height: 26, borderRadius: 6, alignItems: 'center', justifyContent: 'center', marginLeft: 2},
  imageWrap: {padding: 12, alignItems: 'center', justifyContent: 'center'},
}));
