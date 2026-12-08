import React, {memo, useEffect, useRef, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {CircleDot} from './Avatar';
import {Hoverable, Tip} from './controls';
import {setDragRegion, TITLE_INSET, useWindowMaximized, windowCommand, windows} from './host';
import {Icon, type IconName} from './Icon';
import {useViewport} from './Portal';
import {themed, useTheme} from './theme';
import type {UpdateNotice} from './updateHost';

const UPDATE = {available: 'Update available', ready: 'Update ready'};

export const TITLE_HEIGHT = 40;

/** The empty stretch of the title bar. The native host treats it as the title bar: drag to move, double-click to zoom. */
export function WindowDragSpace({layoutKey}: {layoutKey?: unknown}) {
  const styles = useStyles();
  const space = useRef<View>(null);
  const lastRect = useRef<string>('');
  const {width, height} = useViewport();
  const report = () => {
    space.current?.measureInWindow((x, y, measuredWidth, measuredHeight) => {
      const rx = Math.round(x);
      const ry = Math.round(y);
      const rw = Math.round(measuredWidth);
      const rh = Math.round(measuredHeight);
      const sig = `${rx},${ry},${rw},${rh}`;
      if (sig === lastRect.current) return;
      lastRect.current = sig;
      setDragRegion(rx, ry, rw, rh);
    });
  };
  useEffect(() => { const frame = requestAnimationFrame(report); return () => cancelAnimationFrame(frame); }, [width, height, layoutKey]);
  useEffect(() => () => { lastRect.current = ''; setDragRegion(0, 0, 0, 0); }, []);
  return <View ref={space} collapsable={false} style={styles.dragSpace} onLayout={report} />;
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
      <Icon name="close" color={closeHovered ? colors.onCloseHover : colors.text} size={13} stroke={1.8} />
    </Hoverable>
  </View>;
}

/** Compact toolbar icon button used for navigation, search, and sidebar toggles. */
function BarButton({icon, label, tip, active, disabled, size = 16, onPress}: {
  icon: IconName; label: string; tip?: string; active?: boolean; disabled?: boolean; size?: number; onPress?: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const btn = <Hoverable accessibilityRole="button" accessibilityLabel={label}
    accessibilityState={{disabled: !!disabled, selected: !!active}}
    disabled={disabled} hitSlop={4} onPress={onPress}
    style={({hovered, pressed}) => [
      styles.barButton,
      !disabled && hovered && {backgroundColor: colors.fill},
      !disabled && pressed && {opacity: 0.72},
    ]}>
    {({hovered}) => <Icon name={icon} size={size} stroke={1.6}
      color={disabled ? colors.faint : (hovered || active) ? colors.text : colors.secondary} />}
  </Hoverable>;
  return tip && !disabled ? <Tip text={tip}>{btn}</Tip> : btn;
}

/**
 * Compact top bar: left sidebar toggle, back/forward history, quick search, clean `Project / Chat` breadcrumb,
 * draggable empty span, notices, and the right team-sidebar toggle.
 */
export const TitleBar = memo(function TitleBar({
  crumbs, notice, update, onUpdate,
  sidebarOpen, onToggleSidebar, sidebarTip,
  canBack = false, canForward = false, onBack, onForward,
  onSearch, searchTip,
  splitOpen, onToggleSplit, splitTip,
  panelOpen, onTogglePanel, panelTip,
}: {
  crumbs: string[];
  notice?: string | null;
  update?: UpdateNotice; onUpdate?: () => void;
  sidebarOpen?: boolean; onToggleSidebar?: () => void; sidebarTip?: string;
  canBack?: boolean; canForward?: boolean; onBack?: () => void; onForward?: () => void;
  onSearch?: () => void; searchTip?: string;
  splitOpen?: boolean; onToggleSplit?: () => void; splitTip?: string;
  panelOpen?: boolean; onTogglePanel?: () => void; panelTip?: string;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const hasNav = !!(onToggleSidebar || onBack || onForward || onSearch);
  return <View style={styles.bar}>
    {hasNav ? <View style={styles.leftControls}>
      {onToggleSidebar ? <BarButton icon={sidebarOpen ? 'panelLeftOpen' : 'panelLeft'} label={sidebarOpen ? 'Hide chats' : 'Show chats'}
        tip={sidebarTip ?? (sidebarOpen ? 'Hide chats' : 'Show chats')} active={sidebarOpen} onPress={onToggleSidebar} /> : null}
      {onBack ? <BarButton icon="arrowLeft" label="Back" tip="Back" disabled={!canBack} onPress={onBack} /> : null}
      {onForward ? <BarButton icon="arrowRight" label="Forward" tip="Forward" disabled={!canForward} onPress={onForward} /> : null}
      {onSearch ? <BarButton icon="search" label="Search chats" tip={searchTip ?? 'Search chats'} onPress={onSearch} /> : null}
    </View> : null}
    {crumbs.length > 0 ? <View style={[styles.crumbs, hasNav && styles.crumbsAfterNav]}>
      {crumbs.map((crumb, index) => <React.Fragment key={index}>
        {index > 0 ? <Text selectable={false} style={styles.slash}>/</Text> : null}
        <Text selectable={false} numberOfLines={1} style={[styles.crumb, index < crumbs.length - 1 && styles.crumbParent]}>
          {crumb}
        </Text>
      </React.Fragment>)}
    </View> : null}
    <WindowDragSpace layoutKey={`${crumbs.join('/')}/${notice}/${update}/${!!onToggleSidebar}/${!!onToggleSplit}/${!!onTogglePanel}/${!!onSearch}`} />
    {notice ? <Text selectable={false} style={styles.notice}>{notice}</Text> : null}
    {update && onUpdate ? <Hoverable accessibilityRole="button" accessibilityLabel={`${UPDATE[update]}. Open the update in Settings`} onPress={onUpdate}
      style={({hovered, pressed}) => [styles.update, hovered && {backgroundColor: colors.menuSelected}, pressed && {opacity: 0.75}]}>
      <CircleDot size={7} color={colors.unread} />
      <Text selectable={false} style={styles.updateText}>{UPDATE[update]}</Text>
    </Hoverable> : null}
    {onToggleSplit || onTogglePanel ? <View style={styles.rightControls}>
      {onToggleSplit ? <BarButton icon={splitOpen ? 'splitViewOpen' : 'splitView'} label={splitOpen ? 'Close split view' : 'Split view'}
        tip={splitTip ?? (splitOpen ? 'Close split view' : 'Split view')} active={splitOpen} onPress={onToggleSplit} /> : null}
      {onTogglePanel ? <BarButton icon={panelOpen ? 'panelRightOpen' : 'panelRight'} label={panelOpen ? 'Hide the team' : 'Show the team'}
        tip={panelTip ?? (panelOpen ? 'Hide the team' : 'Show the team')} active={panelOpen} onPress={onTogglePanel} /> : null}
    </View> : null}
    {windows ? <WindowControls /> : null}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  bar: {height: TITLE_HEIGHT, flexDirection: 'row', alignItems: 'center', paddingLeft: TITLE_INSET, paddingRight: windows ? 0 : 14,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, backgroundColor: colors.bg},
  leftControls: {flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 0},
  barButton: {width: 30, height: 28, borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
  crumbs: {flexDirection: 'row', alignItems: 'center', minWidth: 0, flexShrink: 1},
  crumbsAfterNav: {marginLeft: 18},
  slash: {fontSize: 13.5, color: colors.faint, marginHorizontal: 6, flexShrink: 0},
  crumb: {fontSize: 13.5, fontWeight: '500', color: colors.title, maxWidth: 280, flexShrink: 1},
  crumbParent: {color: colors.secondary, fontWeight: '400'},
  dragSpace: {flex: 1, alignSelf: 'stretch', minWidth: 24},
  notice: {fontSize: 12, color: colors.muted},
  update: {flexDirection: 'row', alignItems: 'center', gap: 6, height: 24, paddingHorizontal: 9, marginLeft: 8, borderRadius: 12,
    backgroundColor: colors.fill},
  updateText: {fontSize: 12, fontWeight: '500', color: colors.text},
  rightControls: {flexDirection: 'row', alignItems: 'center', gap: 4, marginLeft: 8, marginRight: windows ? 6 : 0},
  captionGroup: {flexDirection: 'row', alignItems: 'stretch', height: TITLE_HEIGHT},
  captionButton: {width: 44, height: TITLE_HEIGHT, alignItems: 'center', justifyContent: 'center'},
  closeHover: {backgroundColor: colors.closeHover},
  minGlyph: {width: 10, height: 1},
  maxGlyph: {width: 9, height: 9, borderWidth: 1},
  restoreGlyph: {width: 10, height: 10},
  restoreBack: {position: 'absolute', top: 0, right: 0, width: 8, height: 8, borderWidth: 1},
  restoreFront: {position: 'absolute', bottom: 0, left: 0, width: 8, height: 8, borderWidth: 1},
}));
