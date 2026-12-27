/** Every archived chat across all projects on the phone, grouped with the open project first. */
import React, {memo, useCallback, useEffect, useMemo, useState} from 'react';
import {ActionSheetIOS, Alert, FlatList, StyleSheet, Text, TextInput, View} from 'react-native';
import {archivedGroups, ARCHIVED_FILTER_MIN, deletedInLabel, flattenArchivedGroups, type ArchivedRowEntry} from '../archive';
import {Avatar} from '../Avatar';
import {useNow} from '../Chat';
import {Icon} from '../Icon';
import type {Channel, Project} from '../protocol';
import {themed, useTheme} from '../theme';
import {Bar, Heading, Row} from './ui';

export const ArchivedScreen = memo(function ArchivedScreen({
  channels, projects, openProjectId, onOpen, onUnarchive, onDelete,
}: {
  channels: Channel[];
  projects: Project[];
  openProjectId: string | null;
  onOpen: (channel: Channel) => void;
  onUnarchive: (channel: Channel) => void;
  onDelete: (channel: Channel) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const now = useNow();
  const [query, setQuery] = useState('');

  const totalArchived = useMemo(() => channels.reduce((sum, item) => sum + (item.archived ? 1 : 0), 0), [channels]);
  const showFilter = totalArchived >= ARCHIVED_FILTER_MIN;
  useEffect(() => { if (!showFilter && query) setQuery(''); }, [showFilter, query]);

  const groups = useMemo(
    () => archivedGroups(channels, projects, openProjectId, showFilter ? query : ''),
    [channels, projects, openProjectId, showFilter, query],
  );
  const rows = useMemo(() => flattenArchivedGroups(groups), [groups]);

  const openMenu = useCallback((channel: Channel) => {
    ActionSheetIOS.showActionSheetWithOptions(
      {title: channel.name, options: ['Unarchive', 'Delete…', 'Cancel'], destructiveButtonIndex: 1, cancelButtonIndex: 2},
      index => {
        if (index === 0) onUnarchive(channel);
        else if (index === 1) {
          Alert.alert(`Delete "${channel.name}"?`, undefined, [
            {text: 'Cancel', style: 'cancel'},
            {text: 'Delete', style: 'destructive', onPress: () => onDelete(channel)},
          ]);
        }
      },
    );
  }, [onUnarchive, onDelete]);

  const renderItem = useCallback(({item}: {item: ArchivedRowEntry}) => {
    if (item.kind === 'header') return <Heading text={item.projectName} />;
    const {channel} = item;
    const remaining = deletedInLabel(channel.archivedAt, now);
    return <Row label={remaining ? `${channel.name}, ${remaining}` : channel.name}
      onPress={() => onOpen(channel)} onLongPress={() => openMenu(channel)}>
      <View style={styles.face}>
        {channel.kind === 'dm'
          ? <Avatar provider={channel.model?.provider ?? null} size={30} />
          : <Icon name="chatDots" size={18} color={colors.muted} />}
      </View>
      <Text numberOfLines={1} style={[styles.name, styles.grow]}>{channel.name}</Text>
      {remaining ? <Text style={styles.meta}>{remaining}</Text> : null}
    </Row>;
  }, [now, onOpen, openMenu, styles.face, styles.name, styles.grow, styles.meta, colors.muted]);

  return <View style={styles.screen}>
    <Bar back title="Archived" />
    {showFilter ? <View style={styles.filterWrap}>
      <TextInput
        value={query}
        onChangeText={setQuery}
        placeholder="Filter archived chats"
        placeholderTextColor={colors.placeholder}
        accessibilityLabel="Filter archived chats"
        autoCorrect={false}
        autoCapitalize="none"
        clearButtonMode="while-editing"
        style={styles.filter}
      />
    </View> : null}
    {rows.length === 0 ? <View style={styles.empty}>
      <Text style={styles.emptyText}>No archived chats</Text>
    </View> : <FlatList
      data={rows}
      keyExtractor={item => item.key}
      renderItem={renderItem}
      initialNumToRender={30}
      contentContainerStyle={styles.list}
      keyboardShouldPersistTaps="handled"
    />}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  screen: {flex: 1, backgroundColor: colors.bg},
  filterWrap: {paddingHorizontal: 16, paddingTop: 10, paddingBottom: 4},
  filter: {height: 36, borderRadius: 10, paddingHorizontal: 12, fontSize: 16, color: colors.text, backgroundColor: colors.fill},
  list: {paddingBottom: 32},
  face: {width: 30, alignItems: 'center'},
  name: {fontSize: 17, color: colors.text},
  grow: {flex: 1},
  meta: {fontSize: 13, color: colors.muted},
  empty: {flex: 1, paddingHorizontal: 20, paddingTop: 28},
  emptyText: {fontSize: 16, color: colors.muted},
}));
