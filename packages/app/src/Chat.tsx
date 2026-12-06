import React, {memo, useEffect, useMemo, useRef, useState} from 'react';
import {Animated, Easing, Pressable, ScrollView, StyleSheet, Text, View, useWindowDimensions, type NativeScrollEvent, type NativeSyntheticEvent} from 'react-native';
import {Avatar, AvatarStack} from './Avatar';
import {themed, useTheme} from './theme';
import {Tip} from './controls';
import {noFocusRing} from './host';
import {Icon} from './Icon';
import {Markdown} from './Markdown';
import type {Activity, Agent, Message, Workstream} from './protocol';
import {groupRuns, pillAnchor, pillText, subAgents, type Run} from './runs';
import {authorLabel, roleLabel} from './team';
import {TITLE_HEIGHT} from './TitleBar';

/** The chat's column: spacious across desktop screens while staying comfortable to read. */
export const CHAT_WIDTH = 960;
/** A message's width, its face included: fills the chat column cleanly. */
const TEXT_WIDTH = 920;

/** A name, with the role tag after it for an agent. */
export function NameLine({name, tag}: {name: string; tag?: string}) {
  const styles = useStyles();
  return <View style={styles.header}>
    <Text selectable={false} style={styles.name}>{name}</Text>
    {tag ? <View style={styles.tag}><Text selectable={false} style={styles.tagText}>{tag}</Text></View> : null}
  </View>;
}

/** One message of the main chat: the face, the name, and under the name the body. */
export const ChatMessage = memo(function ChatMessage({message, userName, onMentionPress}: {
  message: Message; userName?: string; onMentionPress?: (handle: string) => void;
}) {
  const styles = useStyles();
  const author = message.author;
  const sender = author?.name ?? (userName?.trim() || 'You');
  return <View style={styles.message}>
    <Avatar provider={author?.provider ?? null} userName={author ? undefined : userName} />
    <View style={styles.content}>
      <NameLine name={sender} tag={author ? authorLabel(author, message.from) : undefined} />
      <View style={message.kind === 'error' && styles.error}>
        <Markdown body={message.body} style={message.kind === 'error' && styles.errorText} onMentionPress={onMentionPress} />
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
  const pill = <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel={`Open ${text}`} onPress={onPress}
    onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
    style={({pressed}) => [styles.pill, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
    <AvatarStack providers={providers} ring={hovered ? colors.fill : colors.pill} />
    <Text selectable={false} numberOfLines={1} style={styles.pillText}>{text}</Text>
    <Icon name="chevronRight" color={colors.muted} size={13} stroke={2} />
  </Pressable>;
  return tip ? <Tip text={tip}>{pill}</Tip> : pill;
}

/** A dot that breathes while the team works. */
export function Pulse() {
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

/**
 * Under the newest message while the team works: a row for every seat of the team from the first moment, with what
 * the ones at work are doing and the others dimmed. The rows are there for the whole run and the dot of an agent at
 * work is on its face, so the rows and the chat above them hold still while agents start, change what they do and
 * finish.
 */
function LiveRows({activity, agents, onSelectAgent}: {
  activity: Record<string, Activity>; agents: Agent[]; onSelectAgent?: (handle: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  // Before the engine has said who is at work, the orchestrator is reading the message.
  const started = agents.some(agent => activity[agent.handle]?.working);
  return <View accessibilityRole="summary" accessibilityLabel="The team is working" style={styles.live}>
    {agents.map(agent => {
      const working = started ? !!activity[agent.handle]?.working : agent.handle === 'orchestrator';
      const note = (started && activity[agent.handle]?.note) || (started ? 'Working' : 'Thinking');
      return <Pressable key={agent.handle} {...noFocusRing} accessibilityRole="button" accessibilityLabel={`Inspect ${roleLabel(agent.handle)}`}
        onPress={() => onSelectAgent?.(agent.handle)}
        style={({pressed}) => [styles.liveRow, pressed && {opacity: 0.7, backgroundColor: colors.fill}]}>
        <View style={working ? undefined : styles.liveFaceIdle}>
          <Avatar provider={agent.provider} size={20} />
          {working ? <View style={styles.badge}><Pulse /></View> : null}
        </View>
        <Text selectable={false} numberOfLines={1} style={[styles.liveText, !working && styles.liveIdle]}>
          <Text style={working ? styles.liveWho : undefined}>{roleLabel(agent.handle)}</Text>{working ? ` · ${note}` : ''}
        </Text>
      </Pressable>;
    })}
  </View>;
}

/**
 * The main chat of the open workstream, newest at the bottom. It follows new messages while the person is at the
 * bottom, and leaves them where they are when they have scrolled up to read.
 */
export function Chat({workstream, messages, activity, userName, threadsTip, onOpenThreads, onMentionPress}: {
  workstream: Workstream | null; messages: Message[]; activity: Record<string, Activity>; userName?: string;
  threadsTip?: string; onOpenThreads: (runId: string) => void; onMentionPress?: (handle: string, runId?: string) => void;
}) {
  const styles = useStyles();
  const screen = useWindowDimensions();
  const scroll = useRef<ScrollView>(null);
  const atBottom = useRef(true);
  const runs = useMemo(() => groupRuns(messages), [messages]);
  const agents = workstream?.team.agents ?? [];
  const working = !!workstream?.working;

  useEffect(() => { atBottom.current = true; }, [workstream?.id]);
  const onScroll = (event: NativeSyntheticEvent<NativeScrollEvent>) => {
    const {contentOffset, layoutMeasurement, contentSize} = event.nativeEvent;
    atBottom.current = contentOffset.y + layoutMeasurement.height >= contentSize.height - 40;
  };

  if (!messages.length && !working) {
    // Placed from the window's height, not centred in what the composer leaves: it stays put as the composer grows.
    return <View style={[styles.empty, {paddingTop: Math.max(24, Math.round((screen.height - TITLE_HEIGHT) / 2) - 80)}]}>
      <Text style={styles.emptyText}>Tell the team what to do.</Text>
    </View>;
  }
  return <ScrollView ref={scroll} {...noFocusRing} style={styles.scroll} contentContainerStyle={styles.scrollContent} keyboardShouldPersistTaps="handled"
    onScroll={onScroll} scrollEventThrottle={32}
    onContentSizeChange={() => { if (atBottom.current) scroll.current?.scrollToEnd({animated: false}); }}>
    <View style={styles.column}>
      {runs.map((run, index) => {
        const anchor = pillAnchor(run);
        const newest = index === runs.length - 1;
        return run.messages.filter(message => message.main).map(message => <View key={message.id}>
          <ChatMessage message={message} userName={userName} onMentionPress={onMentionPress ? handle => onMentionPress(handle, run.id) : undefined} />
          {message.id === anchor && !(working && newest) && <View style={styles.pillRow}>
            <ThreadsPill run={run} agents={agents} tip={threadsTip} onPress={() => onOpenThreads(run.id)} />
          </View>}
        </View>);
      })}
      {working && <LiveRows activity={activity} agents={agents} onSelectAgent={handle => onMentionPress?.(handle, runs[runs.length - 1]?.id)} />}
    </View>
  </ScrollView>;
}

const useStyles = themed(colors => StyleSheet.create({
  scroll: {flex: 1},
  scrollContent: {flexGrow: 1, justifyContent: 'flex-end', paddingTop: 20, paddingBottom: 24},
  column: {width: '100%', maxWidth: CHAT_WIDTH, paddingHorizontal: 28, alignSelf: 'center'},
  message: {flexDirection: 'row', gap: 10, width: '100%', maxWidth: TEXT_WIDTH, marginTop: 15},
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
  liveRow: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 24, borderRadius: 6, paddingHorizontal: 4, marginLeft: -4, alignSelf: 'flex-start'},
  liveText: {fontSize: 13, lineHeight: 18, color: colors.muted, flexShrink: 1},
  liveWho: {color: colors.secondary, fontWeight: '500'},
  liveIdle: {color: colors.faint},
  liveFaceIdle: {opacity: 0.4},
  badge: {position: 'absolute', right: -2, bottom: -2, width: 10, height: 10, borderRadius: 5, backgroundColor: colors.bg, alignItems: 'center', justifyContent: 'center'},
  pulse: {width: 6, height: 6, borderRadius: 3, backgroundColor: colors.working},
  empty: {flex: 1, alignItems: 'center'},
  emptyText: {fontSize: 15, color: colors.muted},
}));
