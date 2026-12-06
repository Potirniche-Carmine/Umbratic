import React, {useEffect, useRef, useState, type RefObject} from 'react';
import {Pressable, StyleSheet, Text, View, useWindowDimensions} from 'react-native';
import {Avatar} from './Avatar';
import {themed, useTheme} from './theme';
import {noFocusRing, setDragRegion, TITLE_INSET, useWindowMaximized, windowCommand, windows} from './host';
import {Logo} from './Connect';
import {Hoverable, IconButton, Tip} from './controls';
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
  return <Pressable ref={ref} {...noFocusRing} accessibilityRole="button" accessibilityLabel={accessibilityLabel} accessibilityState={{expanded: open}}
    onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
    onPress={() => { measure(ref).then(onOpen); }}
    style={({pressed}) => [styles.name, (open || hovered) && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
    <Text selectable={false} numberOfLines={1} style={styles.nameText}>{label}</Text>
    <Icon name="chevronDown" color={colors.secondary} size={13} stroke={2} />
  </Pressable>;
}

function WindowControls() {
  const {colors} = useTheme(); const styles = useStyles();
  const maximized = useWindowMaximized();
  const [closeHovered, setCloseHovered] = useState(false);
  return <View style={styles.captionGroup}>
    <Hoverable accessibilityRole="button" accessibilityLabel="Minimize" onPress={() => windowCommand('minimize')}
      style={({hovered, pressed}) => [styles.captionButton, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
      <View style={[styles.minGlyph, {backgroundColor: colors.text}]} />
    </Hoverable>
    <Hoverable accessibilityRole="button" accessibilityLabel={maximized ? 'Restore' : 'Maximize'} onPress={() => windowCommand('maximize')}
      style={({hovered, pressed}) => [styles.captionButton, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
      {maximized ? <View style={styles.restoreGlyph}>
        <View style={[styles.restoreBack, {borderColor: colors.text}]} />
        <View style={[styles.restoreFront, {borderColor: colors.text, backgroundColor: colors.bg}]} />
      </View> : <View style={[styles.maxGlyph, {borderColor: colors.text}]} />}
    </Hoverable>
    <Hoverable accessibilityRole="button" accessibilityLabel="Close" onPress={() => windowCommand('close')}
      onHoverIn={() => setCloseHovered(true)} onHoverOut={() => setCloseHovered(false)}
      style={({hovered, pressed}) => [styles.captionButton, hovered && styles.closeHover, pressed && {opacity: 0.8}]}>
      <Icon name="close" color={closeHovered ? '#ffffff' : colors.text} size={13} stroke={1.8} />
    </Hoverable>
  </View>;
}

/**
 * The logo, then the folder's name and the workstream's name, each opening its menu; the rest drags the window. At the
 * right end: notices, the team panel toggle, Settings, and the person's profile initials badge.
 */
export function TitleBar({folderName, workstreamName, open, notice, switchTip, settingsTip, panelTip, panelOpen, settingsOpen, userName,
  workstreamRef, update, onUpdate, onFolder, onWorkstream, onTogglePanel, onSettings, onProfile}: {
  folderName: string | null; workstreamName: string | null; open: 'folder' | 'workstream' | null; notice?: string | null;
  /** What the workstream's name says when the pointer rests on it, with its shortcut. */
  switchTip?: string; settingsTip?: string; panelTip?: string;
  panelOpen?: boolean; settingsOpen?: boolean; userName?: string;
  workstreamRef?: RefObject<View | null>;
  update?: UpdateNotice; onUpdate?: () => void;
  onFolder: (anchor: Rect) => void; onWorkstream: (anchor: Rect) => void;
  onTogglePanel?: () => void; onSettings?: () => void; onProfile?: () => void;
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
    <WindowDragSpace layoutKey={`${folderName}/${workstreamName}/${notice}/${update}/${panelOpen}/${settingsOpen}/${userName}`} />
    {notice ? <Text selectable={false} style={styles.notice}>{notice}</Text> : null}
    {update && onUpdate ? <Hoverable accessibilityRole="button" accessibilityLabel={`${UPDATE[update]}. Open the update in Settings`} onPress={onUpdate}
      style={({hovered, pressed}) => [styles.update, hovered && {backgroundColor: colors.menuSelected}, pressed && {opacity: 0.75}]}>
      <View style={[styles.updateDot, {backgroundColor: colors.pass}]} />
      <Text selectable={false} style={styles.updateText}>{UPDATE[update]}</Text>
    </Hoverable> : null}
    <View style={styles.rightControls}>
      {onTogglePanel && !panelOpen && folderName !== null ? <Tip text={panelTip ?? 'Show team panel'}>
        <IconButton icon="panelRight" label="Show team panel" onPress={onTogglePanel} />
      </Tip> : null}
      {onSettings ? <Tip text={settingsTip ?? 'Settings'}>
        <IconButton icon="settings" label="Settings" active={settingsOpen} onPress={onSettings} />
      </Tip> : null}
      {onProfile ? <Tip text={userName?.trim() ? `Profile: ${userName.trim()}` : 'Set your name'}>
        <Hoverable accessibilityRole="button" accessibilityLabel={userName?.trim() ? `Profile: ${userName.trim()}` : 'Set your name'} hitSlop={4} onPress={onProfile}
          style={({hovered, pressed}) => [styles.profileButton, hovered && {opacity: 0.85}, pressed && {opacity: 0.7, transform: [{scale: 0.94}]}]}>
          <Avatar userName={userName} size={28} />
        </Hoverable>
      </Tip> : null}
    </View>
    {windows ? <WindowControls /> : null}
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  bar: {height: TITLE_HEIGHT, flexDirection: 'row', alignItems: 'center', paddingLeft: TITLE_INSET, paddingRight: windows ? 0 : 14,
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
  rightControls: {flexDirection: 'row', alignItems: 'center', gap: 6, marginLeft: 10, marginRight: windows ? 6 : 0},
  profileButton: {width: 28, height: 28, borderRadius: 14, alignItems: 'center', justifyContent: 'center'},
  captionGroup: {flexDirection: 'row', alignItems: 'stretch', height: TITLE_HEIGHT},
  captionButton: {width: 44, height: TITLE_HEIGHT, alignItems: 'center', justifyContent: 'center'},
  closeHover: {backgroundColor: '#c42b1c'},
  minGlyph: {width: 10, height: 1},
  maxGlyph: {width: 9, height: 9, borderWidth: 1},
  restoreGlyph: {width: 10, height: 10},
  restoreBack: {position: 'absolute', top: 0, right: 0, width: 8, height: 8, borderWidth: 1},
  restoreFront: {position: 'absolute', bottom: 0, left: 0, width: 8, height: 8, borderWidth: 1},
}));
