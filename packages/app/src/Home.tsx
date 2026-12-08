import React, {memo, useEffect, useMemo, useState} from 'react';
import {ScrollView, StyleSheet, Text, View} from 'react-native';
import {dot, folderInitials, homeOrder, readable, since} from './attention';
import {Logo} from './Connect';
import {Button, Hoverable, Tip} from './controls';
import {hasDraft} from './drafts';
import {hoverProps, noFocusRing} from './host';
import {Icon} from './Icon';
import type {Folder, Workstream} from './protocol';
import {describe, StatusDot, useDrafts} from './Sidebar';
import {themed, useTheme} from './theme';

const Row = memo(function Row({workstream, folder, now, onOpen, onMarkRead}: {
  workstream: Workstream; folder: Folder | undefined; now: number; onOpen: (id: string) => void; onMarkRead: (workstream: Workstream) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const hover = useMemo(() => hoverProps(setHovered), []);
  const state = dot(workstream);
  const draft = hasDraft(workstream.id);
  const clears = readable(workstream);
  return <View {...hover}>
    <Hoverable accessibilityRole="button" accessibilityLabel={`${describe(workstream, draft)}, in ${folder?.name ?? ''}`} onPress={() => onOpen(workstream.id)}
      style={({pressed}) => [styles.row, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.85}]}>
      <View style={styles.tile}><Text selectable={false} style={styles.initials}>{folderInitials(folder?.name ?? '')}</Text></View>
      <View style={styles.nameWrap}>
        <Text selectable={false} style={styles.hash}>#</Text>
        <Text selectable={false} numberOfLines={1} style={styles.name}>{workstream.name}</Text>
      </View>
      <Text selectable={false} numberOfLines={1} style={styles.folder}>{folder?.name ?? ''}</Text>
      <View style={[styles.status, hovered && clears && styles.hidden]}>
        {draft ? <Icon name="pencil" color={colors.muted} size={13} /> : null}
        {workstream.repliedAt ? <Text selectable={false} style={styles.time}>{since(workstream.repliedAt, now)}</Text> : null}
        {state ? <StatusDot state={state} /> : null}
      </View>
    </Hoverable>
    {clears ? <View style={[styles.clear, !hovered && styles.hidden]} pointerEvents={hovered ? 'auto' : 'none'}>
      <Tip text="Mark read">
        <Hoverable accessibilityRole="button" accessibilityLabel={`Mark ${workstream.name} read`} onPress={() => onMarkRead(workstream)}
          style={({hovered: over, pressed}) => [styles.clearButton, over && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
          <Icon name="check" color={colors.secondary} size={15} />
        </Hoverable>
      </Tip>
    </View> : null}
  </View>;
});

/**
 * What the Umbratic logo opens: one list of every workstream that waits on the person, then of every one with a reply
 * they have not read, the newest first. A check on a blue row marks it read; a question stays until it is answered.
 * With nothing left it says so, and with no folder yet it offers to add one.
 */
export const Home = memo(function Home({folders, workstreams, onOpen, onMarkRead, onAddFolder}: {
  folders: Folder[]; workstreams: Workstream[];
  onOpen: (id: string) => void; onMarkRead: (workstreams: Workstream[]) => void; onAddFolder: () => void;
}) {
  const styles = useStyles();
  useDrafts();
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const tick = setInterval(() => setNow(Date.now()), 30000);
    return () => clearInterval(tick);
  }, []);
  const listed = useMemo(() => homeOrder(workstreams), [workstreams]);
  const toRead = listed.filter(readable);
  const markOne = useMemo(() => (workstream: Workstream) => onMarkRead([workstream]), [onMarkRead]);

  if (!folders.length || !listed.length) {
    return <View style={[styles.page, styles.empty]}>
      <Logo style={styles.logo} />
      {folders.length ? <Text selectable={false} style={styles.caughtUp}>You’re all caught up.</Text>
        : <Button label="Add folder" primary onPress={onAddFolder} style={styles.button} />}
    </View>;
  }
  return <ScrollView {...noFocusRing} style={styles.page} contentContainerStyle={styles.content}>
    <View style={styles.top}>
      {toRead.length ? <Button label="Mark all read" onPress={() => onMarkRead(toRead)} style={styles.button} /> : null}
    </View>
    <View style={styles.card}>
      {listed.map(item => <Row key={item.id} workstream={item} folder={folders.find(folder => folder.id === item.folderId)} now={now}
        onOpen={onOpen} onMarkRead={markOne} />)}
    </View>
  </ScrollView>;
});

const useStyles = themed(colors => StyleSheet.create({
  page: {flex: 1, backgroundColor: colors.panel},
  content: {width: '100%', maxWidth: 640, alignSelf: 'center', paddingTop: 36, paddingHorizontal: 28, paddingBottom: 64},
  empty: {alignItems: 'center', justifyContent: 'center', gap: 16, paddingBottom: 40},
  logo: {width: 26, height: 32, opacity: 0.22},
  caughtUp: {fontSize: 15, color: colors.muted},
  top: {height: 32, marginBottom: 10, flexDirection: 'row', justifyContent: 'flex-end'},
  button: {height: 32, paddingHorizontal: 14},
  card: {backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, borderRadius: 14, padding: 6, gap: 1,
    shadowColor: colors.shadow, shadowOpacity: 0.04, shadowRadius: 2, shadowOffset: {width: 0, height: 1}},
  row: {height: 42, flexDirection: 'row', alignItems: 'center', gap: 10, paddingLeft: 9, paddingRight: 12, borderRadius: 9},
  tile: {width: 24, height: 24, borderRadius: 7, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.fill},
  initials: {fontSize: 10, fontWeight: '600', color: colors.secondary},
  nameWrap: {flexShrink: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 3},
  hash: {fontSize: 14, fontWeight: '500', color: colors.muted, flexShrink: 0},
  name: {flexShrink: 1, minWidth: 0, fontSize: 14, fontWeight: '600', color: colors.text},
  folder: {flex: 1, minWidth: 0, fontSize: 13, color: colors.muted},
  status: {flexDirection: 'row', alignItems: 'center', gap: 10, flexShrink: 0},
  time: {fontSize: 12, color: colors.muted, fontVariant: ['tabular-nums']},
  hidden: {opacity: 0},
  clear: {position: 'absolute', top: 8, right: 6},
  clearButton: {width: 26, height: 26, borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
}));
