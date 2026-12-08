import React, {memo, useEffect, useRef, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {CircleDot} from './Avatar';
import {themed, useTheme} from './theme';
import {setDragRegion, TITLE_INSET, useWindowMaximized, windowCommand, windows} from './host';
import {Logo} from './Connect';
import {Hoverable, Tip} from './controls';
import {Icon} from './Icon';
import {useViewport} from './Portal';
import type {UpdateNotice} from './updateHost';

const UPDATE = {available: 'Update available', ready: 'Update ready'};

export const TITLE_HEIGHT = 58;

/** The empty stretch of the title bar. The native host treats it as the title bar: drag to move, double-click to zoom. */
export function WindowDragSpace({layoutKey}: {layoutKey?: unknown}) {
  const styles = useStyles();
  const space = useRef<View>(null);
  const {width, height} = useViewport();
  const report = () => space.current?.measureInWindow((x, y, measuredWidth, measuredHeight) => setDragRegion(x, y, measuredWidth, measuredHeight));
  useEffect(() => { const frame = requestAnimationFrame(report); return () => cancelAnimationFrame(frame); }, [width, height, layoutKey]);
  useEffect(() => () => setDragRegion(0, 0, 0, 0), []);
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
      <Icon name="close" color={closeHovered ? '#ffffff' : colors.text} size={13} stroke={1.8} />
    </Hoverable>
  </View>;
}

/** The logo, which opens Home, with a dot while anything waits on the person (yellow) or is unread (blue). */
function HomeButton({dot, count, on, tip, onPress}: {
  dot: 'waiting' | 'unread' | null; count: number; on: boolean; tip: string; onPress?: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const mark = <>
    <Logo style={styles.logo} />
    {dot ? <CircleDot size={12} ring={colors.bg} ringWidth={2} color={dot === 'waiting' ? colors.waiting : colors.unread} style={styles.homeDot} /> : null}
  </>;
  if (!onPress) return <View style={styles.home}>{mark}</View>;
  return <Tip text={tip}>
    <Hoverable accessibilityRole="button" accessibilityLabel={`Home${count ? `, ${count} waiting` : ''}`} accessibilityState={{selected: on}} onPress={onPress}
      style={({hovered, pressed}) => [styles.home, (hovered || on) && {backgroundColor: colors.fill}, pressed && {opacity: 0.8}]}>
      {mark}
    </Hoverable>
  </Tip>;
}

/**
 * The logo, which opens Home, then where the window is: Settings, Home, or the folder and the workstream. The rest
 * drags the window. At the right end: notices, and the button that shows the team panel while it is hidden.
 */
export const TitleBar = memo(function TitleBar({crumbs, dot = null, count = 0, home = false, notice, homeTip = 'Home', panelTip, update, onUpdate, onHome, onTogglePanel}: {
  crumbs: string[]; dot?: 'waiting' | 'unread' | null;
  /** How many workstreams wait on the person or have a reply they have not read. */
  count?: number;
  /** Home is on screen. */
  home?: boolean;
  notice?: string | null; homeTip?: string; panelTip?: string;
  update?: UpdateNotice; onUpdate?: () => void;
  onHome?: () => void; onTogglePanel?: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View style={styles.bar}>
    <HomeButton dot={dot} count={count} on={home} tip={homeTip} onPress={onHome} />
    {crumbs.map((crumb, index) => <React.Fragment key={index}>
      <Text selectable={false} style={styles.slash}>/</Text>
      {index === 1 ? <View style={styles.workstreamCrumb}>
        <Text selectable={false} style={styles.hash}>#</Text>
        <Text selectable={false} numberOfLines={1} style={styles.crumb}>{crumb}</Text>
      </View> : <Text selectable={false} numberOfLines={1} style={styles.crumb}>{crumb}</Text>}
    </React.Fragment>)}
    <WindowDragSpace layoutKey={`${crumbs.join('/')}/${notice}/${update}/${!!onTogglePanel}/${dot}`} />
    {notice ? <Text selectable={false} style={styles.notice}>{notice}</Text> : null}
    {update && onUpdate ? <Hoverable accessibilityRole="button" accessibilityLabel={`${UPDATE[update]}. Open the update in Settings`} onPress={onUpdate}
      style={({hovered, pressed}) => [styles.update, hovered && {backgroundColor: colors.menuSelected}, pressed && {opacity: 0.75}]}>
      <CircleDot size={7} color={colors.unread} />
      <Text selectable={false} style={styles.updateText}>{UPDATE[update]}</Text>
    </Hoverable> : null}
    {onTogglePanel ? <View style={styles.rightControls}>
      <Tip text={panelTip ?? 'Show the team'}>
        <Hoverable accessibilityRole="button" accessibilityLabel="Show the team" hitSlop={8} onPress={onTogglePanel}
          style={({hovered, pressed}) => [styles.panelButton, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
          {({hovered}) => <Icon name="panelRight" color={hovered ? colors.text : colors.muted} size={16} />}
        </Hoverable>
      </Tip>
    </View> : null}
    {windows ? <WindowControls /> : null}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  bar: {height: TITLE_HEIGHT, flexDirection: 'row', alignItems: 'center', paddingLeft: TITLE_INSET, paddingRight: windows ? 0 : 14,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, backgroundColor: colors.bg},
  // On a Mac the logo sits after the window's buttons; elsewhere it is over the folders' rail.
  home: {width: 40, height: 32, borderRadius: 8, alignItems: 'center', justifyContent: 'center', marginLeft: TITLE_INSET > 20 ? 6 : -2},
  logo: {width: 15, height: 19},
  homeDot: {position: 'absolute', top: 2, right: 6},
  slash: {fontSize: 17, color: colors.faint, marginHorizontal: 6},
  workstreamCrumb: {flexDirection: 'row', alignItems: 'center', gap: 2, maxWidth: 300, flexShrink: 1},
  hash: {fontSize: 15, color: colors.muted, flexShrink: 0},
  crumb: {fontSize: 15, color: colors.title, maxWidth: 300, flexShrink: 1},
  dragSpace: {flex: 1, alignSelf: 'stretch', minWidth: 24},
  notice: {fontSize: 12, color: colors.muted},
  update: {flexDirection: 'row', alignItems: 'center', gap: 6, height: 26, paddingHorizontal: 10, marginLeft: 10, borderRadius: 13,
    backgroundColor: colors.fill},
  updateText: {fontSize: 12.5, fontWeight: '500', color: colors.text},
  rightControls: {flexDirection: 'row', alignItems: 'center', gap: 6, marginLeft: 10, marginRight: windows ? 6 : 0},
  panelButton: {width: 32, height: 32, borderRadius: 8, alignItems: 'center', justifyContent: 'center'},
  captionGroup: {flexDirection: 'row', alignItems: 'stretch', height: TITLE_HEIGHT},
  captionButton: {width: 44, height: TITLE_HEIGHT, alignItems: 'center', justifyContent: 'center'},
  closeHover: {backgroundColor: '#c42b1c'},
  minGlyph: {width: 10, height: 1},
  maxGlyph: {width: 9, height: 9, borderWidth: 1},
  restoreGlyph: {width: 10, height: 10},
  restoreBack: {position: 'absolute', top: 0, right: 0, width: 8, height: 8, borderWidth: 1},
  restoreFront: {position: 'absolute', bottom: 0, left: 0, width: 8, height: 8, borderWidth: 1},
}));
