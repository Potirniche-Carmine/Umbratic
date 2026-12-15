import React, {memo, useEffect, useMemo, useState} from 'react';
import {ScrollView, StyleSheet, Text, View} from 'react-native';
import {Avatar} from './Avatar';
import {dot, homeNote, homeSections, outstanding, readable, since} from './attention';
import {Logo} from './Connect';
import {Button, Hoverable, Tip} from './controls';
import {folderName} from './dms';
import {hasDraft} from './drafts';
import {hoverProps, noFocusRing} from './host';
import {Icon} from './Icon';
import type {Channel, Provider} from './protocol';
import {describe, StatusDot, useDrafts} from './Sidebar';
import {agentModelName} from './team';
import {themed, useTheme} from './theme';

/** What a row says under a name: a DM's model, then the folder. */
function whereOf(channel: Channel, providers: Provider[]): string {
  const model = channel.model ? agentModelName({...channel.model, name: channel.model.provider}, providers) : null;
  return [model, channel.folder ? folderName(channel.folder) : null].filter(Boolean).join(' · ');
}

const Row = memo(function Row({channel, providers, now, onOpen, onMarkRead}: {
  channel: Channel; providers: Provider[]; now: number;
  onOpen: (id: string) => void; onMarkRead: (channel: Channel) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const hover = useMemo(() => hoverProps(setHovered), []);
  const state = dot(channel);
  const draft = hasDraft(channel.id);
  const clears = readable(channel);
  const note = homeNote(channel);
  const where = whereOf(channel, providers);
  return <View {...hover}>
    <Hoverable accessibilityRole="button" accessibilityLabel={`${describe(channel, draft)}${note ? `, ${note}` : ''}${where ? `, ${where}` : ''}`}
      onPress={() => onOpen(channel.id)}
      style={({pressed}) => [styles.row, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.85}]}>
      {channel.model ? <Avatar provider={channel.model.provider} size={32} />
        : <View style={styles.tile}><Icon name="hash" color={colors.secondary} size={16} /></View>}
      <View style={styles.copy}>
        <Text selectable={false} numberOfLines={1} style={[styles.name, outstanding(channel) && styles.bold]}>{channel.name}</Text>
        {where ? <Text selectable={false} numberOfLines={1} style={styles.where}>{where}</Text> : null}
      </View>
      <View style={[styles.status, hovered && clears && styles.hidden]}>
        {note ? <Text selectable={false} numberOfLines={1} style={styles.note}>{note}</Text> : null}
        {draft ? <Icon name="pencil" color={colors.muted} size={13} /> : null}
        {channel.repliedAt ? <Text selectable={false} style={styles.time}>{since(channel.repliedAt, now)}</Text> : null}
        {state ? <StatusDot state={state} /> : null}
      </View>
    </Hoverable>
    {clears ? <View style={[styles.clear, !hovered && styles.hidden]} pointerEvents={hovered ? 'auto' : 'none'}>
      <Tip text="Mark read">
        <Hoverable accessibilityRole="button" accessibilityLabel={`Mark ${channel.name} read`} onPress={() => onMarkRead(channel)}
          style={({hovered: over, pressed}) => [styles.clearButton, over && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
          <Icon name="check" color={colors.secondary} size={15} />
        </Hoverable>
      </Tip>
    </View> : null}
  </View>;
});

/**
 * Home, at the top of the sidebar: the channels and DMs that need the person, have a reply they have not read, or are
 * at work. A check on an unread row marks it read; a question stays until it is answered.
 */
export const Home = memo(function Home({channels, providers, onOpen, onMarkRead, onNewChannel}: {
  channels: Channel[]; providers: Provider[];
  onOpen: (id: string) => void; onMarkRead: (channels: Channel[]) => void; onNewChannel: () => void;
}) {
  const styles = useStyles();
  useDrafts();
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const tick = setInterval(() => setNow(Date.now()), 30000);
    return () => clearInterval(tick);
  }, []);
  const sections = useMemo(() => homeSections(channels), [channels]);
  const markOne = useMemo(() => (channel: Channel) => onMarkRead([channel]), [onMarkRead]);

  if (!sections.length) {
    return <View style={[styles.page, styles.empty]}>
      <Logo style={styles.logo} />
      {channels.length ? <Text selectable={false} style={styles.caughtUp}>You’re all caught up.</Text>
        : <Button label="New channel" primary onPress={onNewChannel} style={styles.button} />}
    </View>;
  }
  const caughtUp = !sections.some(section => section.id === 'waiting' || section.id === 'unread');
  return <ScrollView {...noFocusRing} style={styles.page} contentContainerStyle={styles.content}>
    {caughtUp ? <Text selectable={false} style={[styles.caughtUp, styles.lead]}>You’re all caught up.</Text> : null}
    {sections.map(section => <View key={section.id} style={styles.section}>
      <View style={styles.head}>
        <Text selectable={false} accessibilityRole="header" style={styles.title}>{section.title}</Text>
        {section.id === 'unread' ? <Button label="Mark all read" quiet onPress={() => onMarkRead(section.channels)} style={styles.markAll} /> : null}
      </View>
      <View style={styles.card}>
        {section.channels.map(item => <Row key={item.id} channel={item} providers={providers} now={now} onOpen={onOpen} onMarkRead={markOne} />)}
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
  tile: {width: 32, height: 32, borderRadius: 16, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.fill},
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
