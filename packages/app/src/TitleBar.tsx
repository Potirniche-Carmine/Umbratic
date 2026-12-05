import React, {useEffect, useRef, useState} from 'react';
import {Image, Pressable, StyleSheet, Text, View, useWindowDimensions} from 'react-native';
import {themed, useTheme} from './theme';
import {setDragRegion, TITLE_INSET} from './host';
import {Icon} from './Icon';
import {measure, type Rect} from './Menu';

export const TITLE_HEIGHT = 58;

const logo = require('../assets/umbratic.png');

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
function NameButton({label, accessibilityLabel, open, onOpen}: {label: string; accessibilityLabel: string; open: boolean; onOpen: (anchor: Rect) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const ref = useRef<View>(null);
  const [hovered, setHovered] = useState(false);
  return <Pressable ref={ref} accessibilityRole="button" accessibilityLabel={accessibilityLabel} accessibilityState={{expanded: open}}
    onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
    onPress={() => { measure(ref).then(onOpen); }}
    style={[styles.name, (open || hovered) && {backgroundColor: colors.fill}]}>
    <Text selectable={false} numberOfLines={1} style={styles.nameText}>{label}</Text>
    <Icon name="chevronDown" color={colors.secondary} size={13} stroke={2} />
  </Pressable>;
}

/** The logo, then the folder's name and the workstream's name, each opening its menu; the rest drags the window. */
export function TitleBar({folderName, workstreamName, open, notice, onFolder, onWorkstream}: {
  folderName: string | null; workstreamName: string | null; open: 'folder' | 'workstream' | null; notice?: string | null;
  onFolder: (anchor: Rect) => void; onWorkstream: (anchor: Rect) => void;
}) {
  const styles = useStyles();
  return <View style={styles.bar}>
    <Image source={logo} accessibilityLabel="Umbratic" style={styles.logo} resizeMode="contain" />
    {folderName !== null && <>
      <Text selectable={false} style={styles.slash}>/</Text>
      <NameButton label={folderName} accessibilityLabel={`Folder ${folderName}. Choose folder`} open={open === 'folder'} onOpen={onFolder} />
      <Text selectable={false} style={styles.slash}>/</Text>
      <NameButton label={workstreamName ?? 'New workstream'} accessibilityLabel={`Workstream ${workstreamName ?? 'none'}. Choose workstream`}
        open={open === 'workstream'} onOpen={onWorkstream} />
    </>}
    <WindowDragSpace layoutKey={`${folderName}/${workstreamName}`} />
    {notice ? <Text selectable={false} style={styles.notice}>{notice}</Text> : null}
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
}));
