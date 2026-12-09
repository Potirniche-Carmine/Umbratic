import React, {memo, useEffect, useMemo, useState} from 'react';
import {ScrollView, StyleSheet, Text, View} from 'react-native';
import {dot, folderInitials, homeNote, homeSections, outstanding, readable, since} from './attention';
import {Logo} from './Connect';
import {Button, Hoverable, Tip} from './controls';
import {hasDraft} from './drafts';
import {hoverProps, noFocusRing} from './host';
import {Icon} from './Icon';
import type {Folder, Provider, Workstream} from './protocol';
import {describe, StatusDot, useDrafts} from './Sidebar';
import {agentModelName, teamMode} from './team';
import {themed, useTheme} from './theme';

/** What a row says of a workstream's team beside its folder: nothing of an automatic one, which most are. */
function teamLabel(workstream: Workstream, providers: Provider[]): string | null {
  const mode = teamMode(workstream.team);
  if (mode === 'auto') return null;
  const lead = workstream.team.agents.find(agent => agent.role === 'lead') ?? workstream.team.agents[0];
  return mode === 'direct' && lead ? agentModelName(lead, providers) : 'Custom';
}

const Row = memo(function Row({workstream, folder, providers, now, onOpen, onMarkRead}: {
  workstream: Workstream; folder: Folder | undefined; providers: Provider[]; now: number;
  onOpen: (id: string) => void; onMarkRead: (workstream: Workstream) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const hover = useMemo(() => hoverProps(setHovered), []);
  const state = dot(workstream);
  const draft = hasDraft(workstream.id);
  const clears = readable(workstream);
  const note = homeNote(workstream);
  const where = [folder?.name, teamLabel(workstream, providers)].filter(Boolean).join(' · ');
  return <View {...hover}>
    <Hoverable accessibilityRole="button" accessibilityLabel={`${describe(workstream, draft)}${note ? `, ${note}` : ''}, in ${folder?.name ?? ''}`}
      onPress={() => onOpen(workstream.id)}
      style={({pressed}) => [styles.row, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.85}]}>
      <View style={styles.tile}><Text selectable={false} style={styles.initials}>{folderInitials(folder?.name ?? '')}</Text></View>
      <View style={styles.copy}>
        <Text selectable={false} numberOfLines={1} style={[styles.name, outstanding(workstream) && styles.bold]}>{workstream.name}</Text>
        <Text selectable={false} numberOfLines={1} style={styles.where}>{where}</Text>
      </View>
      <View style={[styles.status, hovered && clears && styles.hidden]}>
        {note ? <Text selectable={false} numberOfLines={1} style={styles.note}>{note}</Text> : null}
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
 * What the Umbratic logo opens, every folder's workstreams in up to four lists: **Needs you**, those that wait on the
 * person; **Unread**, those with a reply they have not read; **Working**, those whose team is at work; and **Recent**,
 * the ones last replied in. A row names its workstream and folder, the team when it is not an automatic one, why it
 * waits or that its changes are still to be placed, and how long ago its last reply was. A check on an unread row
 * marks it read; a question stays until it is answered. With nothing to list it says so, and with no folder yet it
 * offers to add one.
 */
export const Home = memo(function Home({folders, workstreams, providers, onOpen, onMarkRead, onAddFolder}: {
  folders: Folder[]; workstreams: Workstream[]; providers: Provider[];
  onOpen: (id: string) => void; onMarkRead: (workstreams: Workstream[]) => void; onAddFolder: () => void;
}) {
  const styles = useStyles();
  useDrafts();
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const tick = setInterval(() => setNow(Date.now()), 30000);
    return () => clearInterval(tick);
  }, []);
  const sections = useMemo(() => homeSections(workstreams), [workstreams]);
  const markOne = useMemo(() => (workstream: Workstream) => onMarkRead([workstream]), [onMarkRead]);

  if (!folders.length || !sections.length) {
    return <View style={[styles.page, styles.empty]}>
      <Logo style={styles.logo} />
      {folders.length ? <Text selectable={false} style={styles.caughtUp}>You’re all caught up.</Text>
        : <Button label="Add folder" primary onPress={onAddFolder} style={styles.button} />}
    </View>;
  }
  const caughtUp = !sections.some(section => section.id === 'waiting' || section.id === 'unread');
  return <ScrollView {...noFocusRing} style={styles.page} contentContainerStyle={styles.content}>
    {caughtUp ? <Text selectable={false} style={[styles.caughtUp, styles.lead]}>You’re all caught up.</Text> : null}
    {sections.map(section => <View key={section.id} style={styles.section}>
      <View style={styles.head}>
        <Text selectable={false} accessibilityRole="header" style={styles.title}>{section.title}</Text>
        {section.id === 'unread' ? <Button label="Mark all read" quiet onPress={() => onMarkRead(section.workstreams)} style={styles.markAll} /> : null}
      </View>
      <View style={styles.card}>
        {section.workstreams.map(item => <Row key={item.id} workstream={item} folder={folders.find(folder => folder.id === item.folderId)}
          providers={providers} now={now} onOpen={onOpen} onMarkRead={markOne} />)}
      </View>
    </View>)}
  </ScrollView>;
});

const useStyles = themed(colors => StyleSheet.create({
  page: {flex: 1, backgroundColor: colors.panel},
  content: {width: '100%', maxWidth: 680, alignSelf: 'center', paddingTop: 32, paddingHorizontal: 28, paddingBottom: 64},
  empty: {alignItems: 'center', justifyContent: 'center', gap: 16, paddingBottom: 40},
  logo: {width: 26, height: 32, opacity: 0.22},
  caughtUp: {fontSize: 15, color: colors.muted},
  lead: {marginLeft: 6, marginBottom: 22},
  button: {height: 32, paddingHorizontal: 14},
  section: {marginBottom: 24},
  head: {height: 26, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 6, marginBottom: 6},
  title: {fontSize: 12.5, fontWeight: '600', letterSpacing: 0.3, color: colors.secondary},
  markAll: {height: 26, paddingHorizontal: 8},
  card: {backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, borderRadius: 14, padding: 6, gap: 1,
    shadowColor: colors.shadow, shadowOpacity: 0.04, shadowRadius: 2, shadowOffset: {width: 0, height: 1}},
  row: {height: 54, flexDirection: 'row', alignItems: 'center', gap: 12, paddingLeft: 10, paddingRight: 14, borderRadius: 9},
  tile: {width: 32, height: 32, borderRadius: 9, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.fill},
  initials: {fontSize: 12, fontWeight: '600', color: colors.secondary},
  copy: {flex: 1, minWidth: 0, gap: 1},
  name: {fontSize: 14, fontWeight: '500', color: colors.text},
  bold: {fontWeight: '600'},
  where: {fontSize: 12.5, color: colors.muted},
  status: {flexDirection: 'row', alignItems: 'center', gap: 10, flexShrink: 0},
  note: {fontSize: 12.5, color: colors.secondary},
  time: {fontSize: 12, color: colors.muted, fontVariant: ['tabular-nums']},
  hidden: {opacity: 0},
  clear: {position: 'absolute', top: 14, right: 8},
  clearButton: {width: 26, height: 26, borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
}));
