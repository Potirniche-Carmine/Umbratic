import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Animated, Pressable, ScrollView, StyleSheet, View, type GestureResponderEvent} from 'react-native';
import {readable, summary, type Dot} from './attention';
import {CircleFill} from './Avatar';
import {INSTANT_PRESS, Tip} from './controls';
import {DragList} from './DragList';
import {cursorStyle, hoverProps, noFocusRing, pressedAt, secondaryProps, useHoverCursor} from './host';
import {Icon} from './Icon';
import {isControlClick, measure, MenuRow, MenuRule, pointed, Popover, type Rect} from './Menu';
import {SPRING, useReducedMotion, useSpring} from './motion';
import {ProjectIcon} from './ProjectIcon';
import {projectDot} from './projects';
import type {Channel, Project} from './protocol';
import {StatusDot} from './Sidebar';
import {themed, useTheme} from './theme';

export const RAIL_WIDTH = 68;
const TILE = 44;
const ROUND = TILE / 2;
const SQUARED = 14;
const WORDS: Record<Dot, string> = {waiting: 'needs you', unread: 'unread', working: 'working'};

/** One 44-point tile in the rail, with Discord-style left-edge pill, corner tightening on open/hover, and corner dot badge. */
const RailTile = memo(function RailTile({
  label, tip, selected, state, paused, onPress, onContextMenu, children, backgroundColor,
}: {
  label: string;
  tip: string;
  selected: boolean;
  state: Dot | null;
  paused?: boolean;
  onPress: () => void;
  onContextMenu?: (anchor: Rect) => void;
  backgroundColor?: string;
  children: (hovered: boolean) => React.ReactNode;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const ref = useRef<View>(null);
  const [hovered, setHovered] = useState(false);
  const hover = useMemo(() => hoverProps(setHovered), []);
  useHoverCursor('pointer', hovered);
  const reduced = useReducedMotion();

  const targetRadius = selected || hovered ? SQUARED : ROUND;
  const targetPill = selected ? 34 : hovered ? 20 : (state === 'waiting' || state === 'unread') ? 8 : 0;
  // Layout properties (`borderRadius`, `height`) animate in JS; `useSpring` settles immediately under Reduce Motion.
  const radius = useSpring(targetRadius, SPRING.pressOut, false);
  const pill = useSpring(targetPill, SPRING.pressOut, false);
  const pillOpacity = reduced
    ? (targetPill > 0 ? 1 : 0)
    : pill.interpolate({inputRange: [0, 4], outputRange: [0, 1], extrapolate: 'clamp'});

  const menuAt = useMemo(() => (onContextMenu ? (at: {x: number; y: number} | null) => {
    (at ? pointed(at) : measure(ref)).then(onContextMenu);
  } : undefined), [onContextMenu]);

  const handlePress = useCallback((event: GestureResponderEvent) => {
    if (menuAt && isControlClick(event)) menuAt(pressedAt(event));
    else onPress();
  }, [menuAt, onPress]);

  const accessible = `${label}${state ? `, ${WORDS[state]}` : ''}`;

  return <View style={styles.slot}>
    <Animated.View pointerEvents="none" style={[styles.pill, {height: reduced ? targetPill : pill, opacity: pillOpacity}]} />
    <Tip text={tip} right>
      <View ref={ref} collapsable={false} {...hover} style={styles.tileWrap}>
        <Pressable {...noFocusRing} {...INSTANT_PRESS} accessibilityRole="button" accessibilityLabel={accessible}
          accessibilityState={{selected}} onPress={handlePress} {...secondaryProps(menuAt)}
          style={({pressed}) => [cursorStyle('pointer'), pressed && {opacity: 0.85}]}>
          <Animated.View style={[
            styles.tile,
            backgroundColor ? {backgroundColor} : null,
            {borderRadius: reduced ? targetRadius : radius},
          ]}>
            {children(hovered)}
          </Animated.View>
        </Pressable>
        {state ? <View pointerEvents="none" style={styles.dotBadge}>
          <CircleFill size={15} fill={colors.menu}>
            <StatusDot state={state} size={9} paused={paused} />
          </CircleFill>
        </View> : null}
      </View>
    </Tip>
  </View>;
});

const ProjectRailTile = memo(function ProjectRailTile({
  project, selected, state, paused, canMenu, onSelect, onOpenMenu,
}: {
  project: Project;
  selected: boolean;
  state: Dot | null;
  paused?: boolean;
  canMenu: boolean;
  onSelect: (project: Project) => void;
  onOpenMenu: (projectId: string, anchor: Rect) => void;
}) {
  const handlePress = useCallback(() => onSelect(project), [onSelect, project]);
  const handleMenu = useCallback((anchor: Rect) => onOpenMenu(project.id, anchor), [onOpenMenu, project.id]);
  const renderIcon = useCallback(() => <ProjectIcon project={project} size={TILE} radius={0} />, [project]);
  return <RailTile
    label={project.name}
    tip={project.name}
    selected={selected}
    state={state}
    paused={paused}
    onPress={handlePress}
    onContextMenu={canMenu ? handleMenu : undefined}
  >
    {renderIcon}
  </RailTile>;
});

/**
 * Far-left 68-point project rail: the Board tile, a short hairline, each project as a 44-point ProjectIcon (draggable to
 * reorder, right-click for Edit / Mark as read / Remove), and a + tile for a new project.
 */
export const ProjectRail = memo(function ProjectRail({
  projects, channels, openProjectId, homeOpen, homeTip, paused,
  onHome, onSelect, onCreate, onEdit, onMarkRead, onRemove, onReorder, onMenu,
}: {
  projects: Project[];
  channels: Channel[];
  openProjectId: string | null;
  homeOpen: boolean;
  homeTip: string;
  paused?: boolean;
  onHome: () => void;
  onSelect: (project: Project) => void;
  onCreate?: () => void;
  onEdit?: (project: Project) => void;
  onMarkRead?: (project: Project) => void;
  onRemove?: (project: Project) => void;
  onReorder?: (ids: string[]) => void;
  onMenu?: (open: boolean) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [menu, setMenu] = useState<{projectId: string; anchor: Rect} | null>(null);
  const openProjectMenu = useCallback((projectId: string, anchor: Rect) => setMenu({projectId, anchor}), []);

  const homeDot = useMemo(() => summary(channels), [channels]);
  const projectIds = useMemo(() => projects.map(item => item.id), [projects]);
  const dots = useMemo(() => {
    const map = new Map<string, Dot | null>();
    for (const project of projects) map.set(project.id, projectDot(channels, project.id));
    return map;
  }, [projects, channels]);
  const readableProjects = useMemo(() => {
    const set = new Set<string>();
    for (const c of channels) if (!c.archived && readable(c)) set.add(c.projectId);
    return set;
  }, [channels]);

  const shown = menu ? projects.find(item => item.id === menu.projectId) ?? null : null;
  const shownReadable = !!shown && readableProjects.has(shown.id);
  const menuOpen = !!(shown && menu && (onEdit || onRemove || (onMarkRead && shownReadable)));
  useEffect(() => { onMenu?.(menuOpen); }, [menuOpen, onMenu]);
  useEffect(() => () => onMenu?.(false), [onMenu]);
  useEffect(() => { if (menu && !menuOpen) setMenu(null); }, [menu, menuOpen]);
  const run = (action: () => void) => () => { setMenu(null); action(); };

  return <View accessibilityLabel="Projects" style={styles.rail}>
    <ScrollView {...noFocusRing} showsVerticalScrollIndicator={false} style={styles.scroll} contentContainerStyle={styles.content} keyboardShouldPersistTaps="handled">
      <RailTile
        label="Board"
        tip={homeTip}
        selected={homeOpen}
        state={homeDot}
        paused={paused}
        onPress={onHome}
        backgroundColor={homeOpen ? colors.ink : colors.fill}
      >
        {hovered => <Icon name="board" size={20} color={homeOpen ? colors.onInk : hovered ? colors.text : colors.secondary} />}
      </RailTile>
      <View style={styles.hairline} />
      {projects.length > 0 ? <DragList keys={projectIds} gap={8} lifted={styles.lifted} onReorder={onReorder}>{index => {
        const project = projects[index];
        const state = dots.get(project.id) ?? null;
        const selected = !homeOpen && project.id === openProjectId;
        const canMenu = !!(onEdit || onRemove || (onMarkRead && readableProjects.has(project.id)));
        return <ProjectRailTile
          project={project}
          selected={selected}
          state={state}
          paused={paused}
          canMenu={canMenu}
          onSelect={onSelect}
          onOpenMenu={openProjectMenu}
        />;
      }}</DragList> : null}
      {onCreate ? <View style={projects.length > 0 ? styles.addGap : undefined}>
        <RailTile
          label="New project"
          tip="New project"
          selected={false}
          state={null}
          paused={paused}
          onPress={onCreate}
          backgroundColor={colors.fill}
        >
          {hovered => <Icon name="plus" size={20} color={hovered ? colors.text : colors.secondary} />}
        </RailTile>
      </View> : null}
    </ScrollView>
    {menuOpen && shown && menu ? <Popover anchor={menu.anchor} width={190} offset={4}
      label={`Options for ${shown.name}`} onClose={() => setMenu(null)} style={styles.menu}>
      {onEdit ? <MenuRow label="Edit project…" icon="pencil" onPress={run(() => onEdit(shown))} /> : null}
      {onMarkRead && shownReadable ? <MenuRow label="Mark as read" icon="check" onPress={run(() => onMarkRead(shown))} /> : null}
      {onRemove && (onEdit || (onMarkRead && shownReadable)) ? <MenuRule /> : null}
      {onRemove ? <MenuRow label="Remove…" icon="trash" danger onPress={run(() => onRemove(shown))} /> : null}
    </Popover> : null}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  rail: {width: RAIL_WIDTH, flexShrink: 0, backgroundColor: colors.menu, borderRightWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, zIndex: 2},
  scroll: {flex: 1},
  content: {alignItems: 'center', paddingVertical: 10},
  slot: {width: RAIL_WIDTH, height: TILE, alignItems: 'center', justifyContent: 'center'},
  pill: {position: 'absolute', left: 0, width: 4, borderTopRightRadius: 4, borderBottomRightRadius: 4, backgroundColor: colors.text},
  tileWrap: {width: TILE, height: TILE, alignItems: 'center', justifyContent: 'center'},
  tile: {width: TILE, height: TILE, alignItems: 'center', justifyContent: 'center', overflow: 'hidden'},
  dotBadge: {position: 'absolute', right: -3, bottom: -3, alignItems: 'center', justifyContent: 'center'},
  hairline: {width: 32, height: StyleSheet.hairlineWidth, backgroundColor: colors.hairline, marginVertical: 10},
  addGap: {marginTop: 8},
  lifted: {zIndex: 1, opacity: 0.92},
  menu: {paddingVertical: 6},
}));
