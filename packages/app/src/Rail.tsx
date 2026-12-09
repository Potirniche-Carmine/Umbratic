import React, {memo, useCallback, useEffect, useMemo, useRef, useState, type ReactNode} from 'react';
import {ScrollView, StyleSheet, Text, View} from 'react-native';
import {Avatar, CircleDot} from './Avatar';
import {folderInitials, readable, summary} from './attention';
import {Logo} from './Connect';
import {Hoverable, Tip} from './controls';
import {noFocusRing, secondaryProps} from './host';
import {Icon, type IconName} from './Icon';
import {measure, MenuRow, MenuRule, Popover, type Rect} from './Menu';
import type {Folder, Workstream} from './protocol';
import {themed, useTheme} from './theme';

export const RAIL_WIDTH = 64;

const WORDS = {waiting: 'needs you', unread: 'unread'};

/** A square of the rail: the Umbratic dashboard logo, a folder's initials, or an icon on a `ghost` one. */
const Tile = memo(function Tile({id, label, tip, selected, open, ghost, icon, logo, initials, dot, onPress, onPressId, onSecondaryId}: {
  id?: string; label: string; tip: string; selected?: boolean; open?: boolean; ghost?: boolean; icon?: IconName; logo?: boolean; initials?: string;
  dot?: 'waiting' | 'unread' | null; onPress?: () => void; onPressId?: (id: string) => void; onSecondaryId?: (id: string, anchor: Rect) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const ref = useRef<View>(null);
  const press = useCallback(() => {
    if (onPressId && id !== undefined) onPressId(id);
    else onPress?.();
  }, [onPressId, id, onPress]);
  const secondary = useMemo(
    () => (onSecondaryId && id !== undefined ? () => { measure(ref).then(anchor => onSecondaryId(id, anchor)); } : undefined),
    [onSecondaryId, id],
  );
  // The dot sits over the square's corner, half outside it. It is drawn beside the square and not in it, in a box
  // that holds both: Windows cuts off whatever a button draws past its own edge.
  return <View style={styles.slot}>
    <Tip text={tip} right>
      <Hoverable ref={ref} accessibilityRole="button" accessibilityLabel={label} accessibilityState={{selected}} onPress={press} {...secondaryProps(secondary)}
        style={({hovered, pressed}) => [styles.tile, ghost && styles.ghost,
          (hovered || open) && {backgroundColor: ghost ? colors.fill : colors.menuSelected},
          selected && {backgroundColor: colors.ink}, pressed && {opacity: 0.8}]}>
        {({hovered}) => <>
          {logo ? <Logo style={styles.logo} color={selected ? colors.onInk : hovered || open ? colors.text : colors.logo} /> : null}
          {icon ? <Icon name={icon} color={hovered || open ? colors.text : colors.muted} size={icon === 'settings' ? 19 : 18} /> : null}
          {initials ? <Text selectable={false} style={[styles.initials, (hovered || open) && {color: colors.text}, selected && {color: colors.onInk}]}>{initials}</Text> : null}
        </>}
      </Hoverable>
    </Tip>
    {dot ? <CircleDot size={16} ringWidth={2.5} ring={colors.panel} color={dot === 'waiting' ? colors.waiting : colors.unread} style={styles.dot} /> : null}
  </View>;
});

/**
 * Down the left edge: the Umbratic Dashboard tile at the top with its overall status dot, followed by a divider and
 * a square for each folder with its initials, dark for the open one, and a dot when one of its workstreams waits on
 * the person (yellow) or has a reply they have not read (blue). Add folder below the folders, Settings and the
 * person's face at the foot. A secondary click on a folder opens Rename, Mark all read and Remove.
 */
export const Rail = memo(function Rail({folders, workstreams, currentId, homeOpen, homeDot = null, homeCount = 0, homeTip = 'Umbratic', settingsOpen, userName, addTip, settingsTip,
  onHome, onOpen, onAdd, onSettings, onProfile, onRename, onMarkRead, onRemove, onMenu}: {
  folders: Folder[]; workstreams: Workstream[];
  /** The open folder, if one is on screen. */
  currentId: string | null;
  homeOpen: boolean;
  homeDot?: 'waiting' | 'unread' | null;
  homeCount?: number;
  homeTip?: string;
  settingsOpen: boolean; userName: string; addTip: string; settingsTip: string;
  onHome: () => void;
  onOpen: (id: string) => void; onAdd: () => void;
  /** Absent where there is no Settings to open: the website's demo. */
  onSettings?: () => void; onProfile: () => void;
  onRename: (folder: Folder) => void; onMarkRead: (workstreams: Workstream[]) => void; onRemove: (folder: Folder) => void;
  /** Told when a folder's menu opens and closes. */
  onMenu: (open: boolean) => void;
}) {
  const styles = useStyles();
  const [menu, setMenu] = useState<{id: string; anchor: Rect} | null>(null);
  useEffect(() => { onMenu(!!menu); }, [menu, onMenu]);
  useEffect(() => () => onMenu(false), [onMenu]);
  const openMenu = useCallback((id: string, anchor: Rect) => setMenu({id, anchor}), []);
  const dotsByFolder = useMemo(() => {
    const grouped = new Map<string, Workstream[]>();
    for (let i = 0; i < workstreams.length; i++) {
      const ws = workstreams[i];
      let list = grouped.get(ws.folderId);
      if (!list) { list = []; grouped.set(ws.folderId, list); }
      list.push(ws);
    }
    const dots = new Map<string, 'waiting' | 'unread' | null>();
    grouped.forEach((list, folderId) => dots.set(folderId, summary(list)));
    return dots;
  }, [workstreams]);
  const shown = menu && folders.find(folder => folder.id === menu.id);
  const toRead = shown ? workstreams.filter(item => item.folderId === shown.id && readable(item)) : [];
  const run = (action: () => void) => () => { setMenu(null); action(); };
  const person = userName.trim() || 'You';

  let menuSheet: ReactNode = null;
  if (shown && menu) {
    // Beside the square, level with its top.
    const anchor = {x: menu.anchor.x + menu.anchor.width + 4, y: menu.anchor.y, width: 0, height: 0};
    menuSheet = <Popover anchor={anchor} width={190} offset={0} label={`Options for ${shown.name}`} onClose={() => setMenu(null)} style={styles.menu}>
      <MenuRow label="Rename…" icon="pencil" onPress={run(() => onRename(shown))} />
      {toRead.length ? <MenuRow label="Mark all read" icon="check" onPress={run(() => onMarkRead(toRead))} /> : null}
      <MenuRule />
      <MenuRow label="Remove…" icon="trash" danger onPress={run(() => onRemove(shown))} />
    </Popover>;
  }

  return <View accessibilityRole="menubar" accessibilityLabel="Folders" style={styles.rail}>
    <ScrollView {...noFocusRing} style={styles.folders} contentContainerStyle={styles.list} showsVerticalScrollIndicator={false}>
      <Tile label={`Umbratic dashboard${homeCount ? `, ${homeCount} waiting` : ''}`} tip={homeTip}
        logo dot={homeDot} selected={homeOpen} onPress={onHome} />
      <View style={styles.divider} />
      {folders.map(folder => {
        const dot = dotsByFolder.get(folder.id) ?? null;
        return <Tile key={folder.id} id={folder.id} label={`${folder.name}${dot ? `, ${WORDS[dot]}` : ''}`} tip={folder.name}
          initials={folderInitials(folder.name)} dot={dot} selected={folder.id === currentId} open={menu?.id === folder.id}
          onPressId={onOpen} onSecondaryId={openMenu} />;
      })}
      <Tile label="Add folder" tip={addTip} ghost icon="plus" onPress={onAdd} />
    </ScrollView>
    <View style={styles.foot}>
      {onSettings ? <Tile label="Settings" tip={settingsTip} ghost icon="settings" open={settingsOpen} onPress={onSettings} /> : null}
      <Tip text={person} right>
        <Hoverable press={0.94} accessibilityRole="button" accessibilityLabel={userName.trim() ? `Your name: ${person}` : 'Set your name'} onPress={onProfile}
          style={({pressed}) => [styles.face, pressed && {opacity: 0.8}]}>
          <Avatar userName={userName} size={32} />
        </Hoverable>
      </Tip>
    </View>
    {menuSheet}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  rail: {width: RAIL_WIDTH, backgroundColor: colors.panel, borderRightWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  folders: {flex: 1},
  list: {alignItems: 'center', gap: 10, paddingTop: 12, paddingBottom: 10},
  foot: {alignItems: 'center', gap: 10, paddingTop: 10, paddingBottom: 12},
  // Six points wider than the square at its top, left and right, and taking the room of the square alone.
  slot: {width: 52, height: 46, marginTop: -6, marginHorizontal: -6, paddingTop: 6, alignItems: 'center'},
  tile: {width: 40, height: 40, borderRadius: 12, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.fill},
  ghost: {backgroundColor: 'transparent'},
  logo: {width: 17, height: 21},
  divider: {width: 24, height: StyleSheet.hairlineWidth, backgroundColor: colors.hairline, marginVertical: 2},
  initials: {fontSize: 13.5, fontWeight: '600', color: colors.secondary},
  dot: {position: 'absolute', top: 0.5, right: 0.5},
  face: {width: 40, height: 40, borderRadius: 20, alignItems: 'center', justifyContent: 'center'},
  menu: {paddingVertical: 6},
}));
