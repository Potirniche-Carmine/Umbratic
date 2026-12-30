import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {FlatList, Pressable, StyleSheet, Text, View, type GestureResponderEvent} from 'react-native';
import {archivedGroups, ARCHIVED_FILTER_MIN, deletedInLabel, flattenArchivedGroups, type ArchivedRowEntry} from './archive';
import {Avatar} from './Avatar';
import {useNow} from './Chat';
import {INSTANT_PRESS, Tip} from './controls';
import {SingleLineInput} from './Dialog';
import {HEADER_HEIGHT} from './Header';
import {cursorStyle, hoverProps, noFocusRing, pressableHover, pressedAt, secondaryProps, useHoverCursor} from './host';
import {Icon, type IconName} from './Icon';
import {isControlClick, measure, MenuRow, MenuRule, pointed, Popover, rowMenu, type Rect} from './Menu';
import type {Channel, Project} from './protocol';
import {themed, useTheme} from './theme';

const MENU_WIDTH = 190;

/**
 * Every archived chat and direct chat across all projects, grouped by project (open project first), newest archived
 * first. Clicking a row opens it to read; hovering or right-clicking offers Unarchive and Delete.
 */
export const ArchivedPage = memo(function ArchivedPage({
  channels, projects, openProjectId, paused = false, onOpen, onUnarchive, onDelete,
}: {
  channels: Channel[];
  projects: Project[];
  openProjectId: string | null;
  paused?: boolean;
  onOpen: (id: string) => void;
  onUnarchive?: (channel: Channel) => void;
  onDelete?: (channel: Channel) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const now = useNow(!paused);
  const [query, setQuery] = useState('');
  const [menu, setMenu] = useState<{channel: Channel; anchor: Rect} | null>(null);

  const totalArchived = useMemo(() => channels.reduce((sum, item) => sum + (item.archived ? 1 : 0), 0), [channels]);
  const showFilter = totalArchived >= ARCHIVED_FILTER_MIN;
  useEffect(() => { if (!showFilter && query) setQuery(''); }, [showFilter, query]);

  const groups = useMemo(
    () => archivedGroups(channels, projects, openProjectId, showFilter ? query : ''),
    [channels, projects, openProjectId, showFilter, query],
  );
  const rows = useMemo(() => flattenArchivedGroups(groups), [groups]);

  const openMenu = useCallback((channel: Channel, anchor: Rect) => setMenu({channel, anchor}), []);
  const hasMenu = !!(onUnarchive || onDelete);
  const shown = menu ? channels.find(item => item.id === menu.channel.id && item.archived) ?? null : null;
  useEffect(() => { if (menu && (!shown || !hasMenu)) setMenu(null); }, [menu, shown, hasMenu]);
  const run = (action: () => void) => () => { setMenu(null); action(); };

  const renderItem = useCallback(({item}: {item: ArchivedRowEntry}) => {
    if (item.kind === 'header') {
      return <View style={styles.column}>
        <View style={styles.section}>
          <Text selectable={false} accessibilityRole="header" numberOfLines={1} style={styles.sectionTitle}>{item.projectName}</Text>
        </View>
      </View>;
    }
    return <View style={styles.column}>
      <ArchivedRow
        channel={item.channel}
        now={now}
        menuOpen={shown?.id === item.channel.id}
        onOpen={onOpen}
        onUnarchive={onUnarchive}
        onDelete={onDelete}
        onOpenMenu={hasMenu ? openMenu : undefined}
      />
    </View>;
  }, [styles.column, styles.section, styles.sectionTitle, now, shown?.id, onOpen, onUnarchive, onDelete, hasMenu, openMenu]);

  return <View style={styles.page}>
    <View style={styles.header}>
      <Text selectable={false} accessibilityRole="header" numberOfLines={1} style={styles.title}>Archived</Text>
    </View>
    {showFilter ? <View style={[styles.column, styles.filterWrap]}>
      <SingleLineInput
        value={query}
        onChangeText={setQuery}
        placeholder="Filter archived chats"
        accessibilityLabel="Filter archived chats"
        autoCorrect={false}
        autoCapitalize="none"
      />
    </View> : null}
    {rows.length === 0 ? <View style={styles.empty}>
      <Text selectable={false} style={styles.emptyText}>No archived chats</Text>
    </View> : <FlatList
      data={rows}
      keyExtractor={item => item.key}
      renderItem={renderItem}
      initialNumToRender={30}
      windowSize={11}
      contentContainerStyle={[styles.list, showFilter && styles.listWithFilter]}
      keyboardShouldPersistTaps="handled"
    />}
    {shown && menu && hasMenu ? <Popover anchor={rowMenu(menu.anchor, MENU_WIDTH)} width={MENU_WIDTH} offset={0}
      label={`Options for ${shown.name}`} onClose={() => setMenu(null)} style={styles.menu}>
      {onUnarchive ? <MenuRow label="Unarchive" icon="unarchive" onPress={run(() => onUnarchive(shown))} /> : null}
      {onUnarchive && onDelete ? <MenuRule /> : null}
      {onDelete ? <MenuRow label="Delete…" icon="trash" danger onPress={run(() => onDelete(shown))} /> : null}
    </Popover> : null}
  </View>;
});

function RowActionButton({icon, label, danger, onPress}: {icon: IconName; label: string; danger?: boolean; onPress: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  useHoverCursor('pointer', hovered);
  return <Tip text={label}>
    <Pressable
      {...noFocusRing}
      {...INSTANT_PRESS}
      hitSlop={1}
      accessibilityRole="button"
      accessibilityLabel={label}
      onPress={event => { event.stopPropagation?.(); onPress(); }}
      {...pressableHover(setHovered)}
      style={({pressed}) => [styles.actionButton, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
      <Icon name={icon} size={15} color={danger ? (hovered ? colors.danger : colors.secondary) : (hovered ? colors.text : colors.secondary)} />
    </Pressable>
  </Tip>;
}

const ArchivedRow = memo(function ArchivedRow({
  channel, now, menuOpen, onOpen, onUnarchive, onDelete, onOpenMenu,
}: {
  channel: Channel;
  now: number;
  menuOpen: boolean;
  onOpen: (id: string) => void;
  onUnarchive?: (channel: Channel) => void;
  onDelete?: (channel: Channel) => void;
  onOpenMenu?: (channel: Channel, anchor: Rect) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const ref = useRef<View>(null);
  const [hovered, setHovered] = useState(false);
  const hover = useMemo(() => hoverProps(setHovered), []);
  const menuAt = useMemo(() => (onOpenMenu ? (at: {x: number; y: number} | null) => {
    (at ? pointed(at) : measure(ref)).then(anchor => onOpenMenu(channel, anchor));
  } : undefined), [onOpenMenu, channel]);
  const handlePress = useCallback((event: GestureResponderEvent) => {
    if (menuAt && isControlClick(event)) menuAt(pressedAt(event));
    else onOpen(channel.id);
  }, [menuAt, onOpen, channel.id]);
  const isDm = channel.kind === 'dm';
  const remaining = deletedInLabel(channel.archivedAt, now);
  const actionsShown = (hovered || menuOpen) && !!(onUnarchive || onDelete);

  return <View ref={ref} collapsable={false} {...hover}>
    <Pressable
      {...noFocusRing}
      {...INSTANT_PRESS}
      accessibilityRole="button"
      accessibilityLabel={remaining ? `${channel.name}, ${remaining}` : channel.name}
      onPress={handlePress}
      {...secondaryProps(menuAt)}
      style={({pressed}) => [styles.row, cursorStyle('pointer'), (hovered || menuOpen) && {backgroundColor: colors.fill}, pressed && {opacity: 0.78}]}>
      <View style={styles.icon}>
        {isDm ? <Avatar provider={channel.model?.provider ?? null} size={20} />
          : <Icon name="chatDots" size={16} color={hovered || menuOpen ? colors.text : colors.secondary} />}
      </View>
      <Text selectable={false} numberOfLines={1} style={[styles.name, (hovered || menuOpen) && {color: colors.text}]}>{channel.name}</Text>
      {remaining && !actionsShown ? <Text selectable={false} numberOfLines={1} style={styles.remaining}>{remaining}</Text> : null}
    </Pressable>
    {actionsShown ? <View style={styles.actions}>
      {onUnarchive ? <RowActionButton icon="unarchive" label={`Unarchive ${channel.name}`} onPress={() => onUnarchive(channel)} /> : null}
      {onDelete ? <RowActionButton icon="trash" label={`Delete ${channel.name}`} danger onPress={() => onDelete(channel)} /> : null}
    </View> : null}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  page: {flex: 1, minWidth: 0, backgroundColor: colors.bg},
  header: {height: HEADER_HEIGHT, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 20, paddingRight: 14,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  title: {fontSize: 15, fontWeight: '600', color: colors.text},
  column: {width: '100%', maxWidth: 800, alignSelf: 'center', paddingHorizontal: 28},
  filterWrap: {paddingTop: 18, paddingBottom: 4},
  list: {paddingTop: 12, paddingBottom: 40},
  listWithFilter: {paddingTop: 8},
  empty: {flex: 1, alignItems: 'center', justifyContent: 'center', padding: 28},
  emptyText: {fontSize: 14, color: colors.muted, textAlign: 'center'},
  section: {paddingTop: 16, paddingBottom: 6, paddingHorizontal: 10},
  sectionTitle: {fontSize: 12.5, fontWeight: '600', color: colors.secondary},
  row: {height: 36, flexDirection: 'row', alignItems: 'center', gap: 10, paddingHorizontal: 10, borderRadius: 8},
  icon: {width: 20, height: 20, alignItems: 'center', justifyContent: 'center'},
  name: {flex: 1, minWidth: 0, fontSize: 14, color: colors.text},
  remaining: {fontSize: 12, color: colors.muted, fontVariant: ['tabular-nums']},
  actions: {position: 'absolute', top: 0, bottom: 0, right: 6, flexDirection: 'row', alignItems: 'center', gap: 2},
  actionButton: {width: 26, height: 26, borderRadius: 6, alignItems: 'center', justifyContent: 'center'},
  menu: {paddingVertical: 6},
}));
