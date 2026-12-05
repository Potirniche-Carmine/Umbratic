import React, {useEffect, useRef, useState, type RefObject} from 'react';
import {Pressable, StyleSheet, Text, View, useWindowDimensions} from 'react-native';
import {themed, useTheme} from './theme';
import {setDragRegion, TITLE_INSET} from './host';
import {Logo} from './Connect';
import {Tip} from './controls';
import {Icon} from './Icon';
import {measure, type Rect} from './Menu';
import type {UpdateNotice} from './updateHost';

const UPDATE = {available: 'Update available', ready: 'Update ready'};

export const TITLE_HEIGHT = 58;

/** The empty stretch of the title bar. The native host treats it as the title bar: drag to move, double-click to zoom. */
export function WindowDragSpace({layoutKey}: {layoutKey?: unknown}) {
  const styles = useStyles();
  const space = useRef<View>(null);
  const {width, height} = useWindowDimensions();
  const report = () => space.current?.measureInWindow((x, y, measuredWidth, measuredHeight) => setDragRegion(x, y, measuredWidth, measuredHeight));
  useEffect(() => { const frame = requestAnimationFrame(report); return () => cancelAnimationFrame(frame); }, [width, height, layoutKey]);
  useEffect(() => () => setDragRegion(0, 0, 0, 0), []);
  return <View ref={space} collapsable={false} style={styles.dragSpace} onLayout={report} />;
}

/** A name in the title bar that opens its menu. Drawn as a gray pill while the menu is open. */
function NameButton({label, accessibilityLabel, open, onOpen, buttonRef}: {
  label: string; accessibilityLabel: string; open: boolean; onOpen: (anchor: Rect) => void; buttonRef?: RefObject<View | null>;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const own = useRef<View>(null);
  const ref = buttonRef ?? own;
  const [hovered, setHovered] = useState(false);
  return <Pressable ref={ref} accessibilityRole="button" accessibilityLabel={accessibilityLabel} accessibilityState={{expanded: open}}
    onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
    onPress={() => { measure(ref).then(onOpen); }}
    style={[styles.name, (open || hovered) && {backgroundColor: colors.fill}]}>
    <Text selectable={false} numberOfLines={1} style={styles.nameText}>{label}</Text>
    <Icon name="chevronDown" color={colors.secondary} size={13} stroke={2} />
  </Pressable>;
}

/**
 * The logo, then the folder's name and the workstream's name, each opening its menu; the rest drags the window. At the
 * right end, a notice while the engine is away, and "Update available" once a newer version is out, "Update ready" once
 * it is downloaded and waits for a restart.
 */
export function TitleBar({folderName, workstreamName, open, notice, switchTip, workstreamRef, update, onUpdate, onFolder, onWorkstream}: {
  folderName: string | null; workstreamName: string | null; open: 'folder' | 'workstream' | null; notice?: string | null;
  /** What the workstream's name says when the pointer rests on it, with its shortcut. */
  switchTip?: string; workstreamRef?: RefObject<View | null>;
  update?: UpdateNotice; onUpdate?: () => void;
  onFolder: (anchor: Rect) => void; onWorkstream: (anchor: Rect) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const workstreamButton = <NameButton label={workstreamName ?? 'New workstream'} accessibilityLabel={`Workstream ${workstreamName ?? 'none'}. Choose workstream`}
    open={open === 'workstream'} onOpen={onWorkstream} buttonRef={workstreamRef} />;
  return <View style={styles.bar}>
    <Logo style={styles.logo} />
    {folderName !== null && <>
      <Text selectable={false} style={styles.slash}>/</Text>
      <NameButton label={folderName} accessibilityLabel={`Folder ${folderName}. Choose folder`} open={open === 'folder'} onOpen={onFolder} />
      <Text selectable={false} style={styles.slash}>/</Text>
      {switchTip ? <Tip text={switchTip} style={styles.tip}>{workstreamButton}</Tip> : workstreamButton}
    </>}
    <WindowDragSpace layoutKey={`${folderName}/${workstreamName}/${notice}/${update}`} />
    {notice ? <Text selectable={false} style={styles.notice}>{notice}</Text> : null}
    {update && onUpdate ? <Pressable accessibilityRole="button" accessibilityLabel={`${UPDATE[update]}. Open the update in Settings`} onPress={onUpdate}
      style={({pressed}) => [styles.update, pressed && {opacity: 0.75}]}>
      <View style={[styles.updateDot, {backgroundColor: colors.pass}]} />
      <Text selectable={false} style={styles.updateText}>{UPDATE[update]}</Text>
    </Pressable> : null}
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  bar: {height: TITLE_HEIGHT, flexDirection: 'row', alignItems: 'center', paddingLeft: TITLE_INSET, paddingRight: 16,
    borderBottomWidth: StyleSheet.hairlineWidth, borderBottomColor: colors.hairline, backgroundColor: colors.bg},
  logo: {width: 16, height: 20, marginLeft: TITLE_INSET > 20 ? 39 : 6, marginRight: 14},
  slash: {fontSize: 17, color: colors.faint, marginHorizontal: 3},
  name: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 30, paddingHorizontal: 9, borderRadius: 8, maxWidth: 260, flexShrink: 1},
  nameText: {fontSize: 16, color: colors.title, flexShrink: 1},
  dragSpace: {flex: 1, alignSelf: 'stretch', minWidth: 24},
  notice: {fontSize: 12, color: colors.muted},
  tip: {flexShrink: 1, minWidth: 0},
  update: {flexDirection: 'row', alignItems: 'center', gap: 6, height: 26, paddingHorizontal: 10, marginLeft: 10, borderRadius: 13,
    backgroundColor: colors.fill},
  updateDot: {width: 7, height: 7, borderRadius: 3.5},
  updateText: {fontSize: 12.5, fontWeight: '500', color: colors.text},
}));
