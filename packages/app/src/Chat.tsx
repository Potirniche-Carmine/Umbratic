import React, {memo, useEffect, useMemo, useRef, useState} from 'react';
import {Animated, Easing, Pressable, ScrollView, StyleSheet, Text, View, type NativeScrollEvent, type NativeSyntheticEvent} from 'react-native';
import {Avatar, AvatarStack} from './Avatar';
import {themed, useTheme} from './theme';
import {Tip} from './controls';
import {Icon} from './Icon';
import {Markdown} from './Markdown';
import type {Activity, Agent, Message, Workstream} from './protocol';
import {groupRuns, pillAnchor, pillText, subAgents, type Run} from './runs';
import {authorLabel, roleLabel} from './team';

/** The chat's column: wide enough for a long answer, centred in the window. */
export const CHAT_WIDTH = 822;
/** A message's width, its face included: a long line wraps well before the column's edge. */
const TEXT_WIDTH = 680;

/** A name, with the role tag after it for an agent. */
export function NameLine({name, tag}: {name: string; tag?: string}) {
  const styles = useStyles();
  return <View style={styles.header}>
    <Text selectable={false} style={styles.name}>{name}</Text>
    {tag ? <View style={styles.tag}><Text selectable={false} style={styles.tagText}>{tag}</Text></View> : null}
  </View>;
}

/** One message of the main chat: the face, the name, and under the name the body. */
export const ChatMessage = memo(function ChatMessage({message}: {message: Message}) {
  const styles = useStyles();
  const author = message.author;
  return <View style={styles.message}>
    <Avatar provider={author?.provider ?? null} />
    <View style={styles.content}>
      <NameLine name={author?.name ?? 'You'} tag={author ? authorLabel(author, message.from) : undefined} />
      <View style={message.kind === 'error' && styles.error}>
        <Markdown body={message.body} style={message.kind === 'error' && styles.errorText} />
      </View>
    </View>
  </View>;
});

/** The pill under an answer that delegated: who worked on it and what QA said. Opens the run's threads. */
function ThreadsPill({run, agents, tip, onPress}: {run: Run; agents: Agent[]; tip?: string; onPress: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const handles = subAgents(run);
  const providers = handles.map(handle => {
    const written = run.messages.find(message => message.from === handle)?.author?.provider;
    return written ?? agents.find(agent => agent.handle === handle)?.provider ?? null;
  });
  const text = pillText(run);
  const pill = <Pressable accessibilityRole="button" accessibilityLabel={`Open ${text}`} onPress={onPress}
    onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
    style={[styles.pill, hovered && {backgroundColor: colors.fill}]}>
    <AvatarStack providers={providers} ring={hovered ? colors.fill : colors.pill} />
    <Text selectable={false} numberOfLines={1} style={styles.pillText}>{text}</Text>
    <Icon name="chevronRight" color={colors.muted} size={13} stroke={2} />
  </Pressable>;
  return tip ? <Tip text={tip}>{pill}</Tip> : pill;
}

/** A dot that breathes while the team works. */
function Pulse() {
  const styles = useStyles();
  const value = useRef(new Animated.Value(0.3)).current;
  useEffect(() => {
    const loop = Animated.loop(Animated.sequence([
      Animated.timing(value, {toValue: 1, duration: 700, easing: Easing.inOut(Easing.ease), useNativeDriver: false}),
      Animated.timing(value, {toValue: 0.3, duration: 700, easing: Easing.inOut(Easing.ease), useNativeDriver: false}),
    ]));
    loop.start();
    return () => loop.stop();
  }, [value]);
  return <Animated.View style={[styles.pulse, {opacity: value}]} />;
}

/** Under the newest message while the team works: who is at work and on what. */
function LiveRow({activity, agents}: {activity: Activity[]; agents: Agent[]}) {
  const styles = useStyles();
  const working = activity.filter(item => item.working);
  const rows = working.length ? working : [{handle: 'orchestrator', note: 'Thinking', working: true, workstreamId: ''}];
  const provider = (handle: string) => agents.find(agent => agent.handle === handle)?.provider ?? null;
  return <View accessibilityRole="summary" accessibilityLabel="The team is working" style={styles.live}>
    {rows.map(item => <View key={item.handle} style={styles.liveRow}>
      <Avatar provider={provider(item.handle)} size={20} />
      <Text selectable={false} numberOfLines={1} style={styles.liveText}>
        <Text style={styles.liveWho}>{roleLabel(item.handle)}</Text>{` · ${item.note || 'Working'}`}
      </Text>
      <Pulse />
    </View>)}
  </View>;
}

/**
 * The main chat of the open workstream, newest at the bottom. It follows new messages while the person is at the
 * bottom, and leaves them where they are when they have scrolled up to read.
 */
export function Chat({workstream, messages, activity, threadsTip, onOpenThreads}: {
  workstream: Workstream | null; messages: Message[]; activity: Record<string, Activity>; threadsTip?: string; onOpenThreads: (runId: string) => void;
}) {
  const styles = useStyles();
  const scroll = useRef<ScrollView>(null);
  const atBottom = useRef(true);
  const runs = useMemo(() => groupRuns(messages), [messages]);
  const agents = workstream?.team.agents ?? [];
  const working = !!workstream?.working;
  const live = Object.values(activity);

  useEffect(() => { atBottom.current = true; }, [workstream?.id]);
  const onScroll = (event: NativeSyntheticEvent<NativeScrollEvent>) => {
    const {contentOffset, layoutMeasurement, contentSize} = event.nativeEvent;
    atBottom.current = contentOffset.y + layoutMeasurement.height >= contentSize.height - 40;
  };

  if (!messages.length && !working) {
    return <View style={styles.empty}><Text style={styles.emptyText}>Tell the team what to do.</Text></View>;
  }
  return <ScrollView ref={scroll} style={styles.scroll} contentContainerStyle={styles.scrollContent}
    onScroll={onScroll} scrollEventThrottle={32}
    onContentSizeChange={() => { if (atBottom.current) scroll.current?.scrollToEnd({animated: false}); }}>
    <View style={styles.column}>
      {runs.map((run, index) => {
        const anchor = pillAnchor(run);
        const newest = index === runs.length - 1;
        return run.messages.filter(message => message.main).map(message => <View key={message.id}>
          <ChatMessage message={message} />
          {message.id === anchor && !(working && newest) && <View style={styles.pillRow}>
            <ThreadsPill run={run} agents={agents} tip={threadsTip} onPress={() => onOpenThreads(run.id)} />
          </View>}
        </View>);
      })}
      {working && <LiveRow activity={live} agents={agents} />}
    </View>
  </ScrollView>;
}

const useStyles = themed(colors => StyleSheet.create({
  scroll: {flex: 1},
  scrollContent: {flexGrow: 1, justifyContent: 'flex-end', paddingTop: 24, paddingBottom: 74},
  column: {width: '100%', maxWidth: CHAT_WIDTH + 40, paddingHorizontal: 20, alignSelf: 'center'},
  message: {flexDirection: 'row', gap: 9, maxWidth: TEXT_WIDTH, marginTop: 15},
  content: {flex: 1, minWidth: 0},
  header: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 26},
  name: {fontSize: 16, fontWeight: '600', color: colors.text},
  tag: {backgroundColor: colors.tag, borderRadius: 5, paddingHorizontal: 5, height: 19, justifyContent: 'center'},
  tagText: {fontSize: 11.5, color: colors.tagText},
  error: {backgroundColor: colors.dangerTint, borderRadius: 8, paddingHorizontal: 10, paddingVertical: 6, marginTop: 2},
  errorText: {color: colors.danger},
  pillRow: {flexDirection: 'row', paddingLeft: 35, marginTop: 12},
  pill: {flexDirection: 'row', alignItems: 'center', gap: 5, height: 32, borderRadius: 16, paddingLeft: 3, paddingRight: 12,
    backgroundColor: colors.pill, borderWidth: 1, borderColor: colors.pillBorder},
  pillText: {fontSize: 13, color: colors.tagText, marginRight: 3},
  live: {paddingLeft: 35, marginTop: 14, gap: 6},
  liveRow: {flexDirection: 'row', alignItems: 'center', gap: 8},
  liveText: {fontSize: 13, color: colors.muted, flexShrink: 1},
  liveWho: {color: colors.secondary, fontWeight: '500'},
  pulse: {width: 6, height: 6, borderRadius: 3, backgroundColor: colors.working},
  empty: {flex: 1, alignItems: 'center', justifyContent: 'center', paddingBottom: 40},
  emptyText: {fontSize: 15, color: colors.muted},
}));
