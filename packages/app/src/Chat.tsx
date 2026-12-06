import React, {memo, useEffect, useMemo, useRef, useState} from 'react';
import {Animated, Easing, Pressable, ScrollView, StyleSheet, Text, View, useWindowDimensions, type NativeScrollEvent, type NativeSyntheticEvent} from 'react-native';
import {Avatar, AvatarStack} from './Avatar';
import {roleTone} from './colors';
import {themed, useTheme} from './theme';
import {AnimatedChevron, Hoverable, Tip} from './controls';
import {cursorStyle, noFocusRing, useHoverCursor} from './host';
import {Icon} from './Icon';
import {Markdown} from './Markdown';
import type {Activity, Agent, Message, Workstream} from './protocol';
import {groupRuns, pillAnchor, pillText, review, subAgents, type Run} from './runs';
import {authorLabel, roleLabel} from './team';
import {TITLE_HEIGHT} from './TitleBar';

/** The chat's column: spacious across desktop screens while staying comfortable to read. */
export const CHAT_WIDTH = 960;
/** A message's width, its face included: fills the chat column cleanly. */
const TEXT_WIDTH = 920;

/** Colorblind-safe role badge pairing a distinct accent dot, tinted pill, and explicit label. */
export function RoleBadge({handle, label}: {handle: string; label?: string}) {
  const {colors} = useTheme(); const styles = useStyles();
  const tone = roleTone(handle, colors);
  return <View style={[styles.roleBadge, {backgroundColor: tone.tint, borderColor: tone.border}]}>
    <View style={[styles.roleDot, {backgroundColor: tone.accent}]} />
    <Text selectable={false} numberOfLines={1} style={[styles.roleBadgeText, {color: tone.text}]}>{label ?? roleLabel(handle)}</Text>
  </View>;
}

/** Colorblind-safe QA verdict badge pairing an icon, high-contrast tint, and explicit status label. */
export function VerdictBadge({passed, label}: {passed: boolean; label?: string}) {
  const {colors} = useTheme(); const styles = useStyles();
  const tone = passed ? colors.verdict.pass : colors.verdict.fail;
  return <View style={[styles.verdictBadge, {backgroundColor: tone.tint, borderColor: tone.border}]}>
    <Icon name={passed ? 'circleCheck' : 'circleAlert'} color={tone.accent} size={12} stroke={2.1} />
    <Text selectable={false} numberOfLines={1} style={[styles.verdictText, {color: tone.text}]}>
      {label ?? (passed ? 'Passed' : 'Needs rework')}
    </Text>
  </View>;
}

/** A name, with a role-colored tag after it for an agent. */
export function NameLine({name, tag, handle}: {name: string; tag?: string; handle?: string}) {
  const styles = useStyles();
  return <View style={styles.header}>
    <Text selectable={false} numberOfLines={1} style={styles.name}>{name}</Text>
    {tag ? (handle
      ? <RoleBadge handle={handle} label={tag} />
      : <View style={styles.tag}><Text selectable={false} style={styles.tagText}>{tag}</Text></View>) : null}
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
      <NameLine name={sender} tag={author ? authorLabel(author, message.from) : undefined} handle={author ? message.from : undefined} />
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
  useHoverCursor('pointer', hovered);
  const handles = subAgents(run);
  const providers = handles.map(handle => {
    const written = run.messages.find(message => message.from === handle)?.author?.provider;
    return written ?? agents.find(agent => agent.handle === handle)?.provider ?? null;
  });
  const verdict = review(run);
  const count = handles.length;
  const summary = `${count} sub-agent thread${count === 1 ? '' : 's'}`;
  const label = pillText(run);
  const pill = <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel={`Open ${label}`} onPress={onPress}
    onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
    style={({pressed}) => [styles.pill, cursorStyle('pointer'),
      hovered && {backgroundColor: colors.fill, borderColor: colors.muted, transform: [{scale: 1.01}]},
      pressed && {opacity: 0.78, transform: [{scale: 0.985}]}]}>
    <AvatarStack providers={providers} ring={hovered ? colors.fill : colors.pill} />
    <Text selectable={false} numberOfLines={1} style={styles.pillText}>{summary}</Text>
    {verdict && <VerdictBadge passed={verdict.passed} label={verdict.passed ? `QA passed · ${verdict.by}` : 'QA flagged'} />}
    <AnimatedChevron hovered={hovered} color={colors.muted} activeColor={colors.text} size={13} stroke={2} />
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
  const [hoveredHandle, setHoveredHandle] = useState<string | null>(null);
  // Before the engine has said who is at work, the orchestrator is reading the message.
  const started = agents.some(agent => activity[agent.handle]?.working);
  return <View accessibilityRole="summary" accessibilityLabel="The team is working" style={styles.live}>
    {agents.map(agent => {
      const working = started ? !!activity[agent.handle]?.working : agent.handle === 'orchestrator';
      const note = (started && activity[agent.handle]?.note) || (started ? 'Working' : 'Thinking');
      const tone = roleTone(agent.handle, colors);
      const isHovered = hoveredHandle === agent.handle;
      return <Hoverable key={agent.handle} accessibilityRole="button" accessibilityLabel={`Inspect ${roleLabel(agent.handle)}`}
        onHoverIn={() => setHoveredHandle(agent.handle)}
        onHoverOut={() => setHoveredHandle(cur => (cur === agent.handle ? null : cur))}
        onPress={() => onSelectAgent?.(agent.handle)}
        style={({hovered, pressed}) => [styles.liveRow, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
        <View style={working ? undefined : styles.liveFaceIdle}>
          <Avatar provider={agent.provider} size={20} />
          {working ? <View style={styles.badge}><Pulse /></View> : null}
        </View>
        <View style={[styles.roleDot, {backgroundColor: tone.accent, opacity: working ? 1 : 0.45}]} />
        <Text selectable={false} numberOfLines={1} style={[styles.liveText, !working && styles.liveIdle]}>
          <Text style={working ? [styles.liveWho, {color: tone.text}] : undefined}>{roleLabel(agent.handle)}</Text>{working ? ` · ${note}` : ''}
        </Text>
        {isHovered ? <AnimatedChevron hovered={isHovered} color={colors.muted} activeColor={colors.text} size={12} /> : null}
      </Hoverable>;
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
  name: {fontSize: 16, fontWeight: '600', color: colors.text, flexShrink: 1},
  tag: {backgroundColor: colors.tag, borderRadius: 5, paddingHorizontal: 5, height: 19, justifyContent: 'center'},
  tagText: {fontSize: 11.5, color: colors.tagText},
  roleBadge: {flexDirection: 'row', alignItems: 'center', gap: 5, paddingHorizontal: 6, height: 19, borderRadius: 6, borderWidth: StyleSheet.hairlineWidth},
  roleDot: {width: 6, height: 6, borderRadius: 3},
  roleBadgeText: {fontSize: 11, fontWeight: '600'},
  verdictBadge: {flexDirection: 'row', alignItems: 'center', gap: 4, paddingHorizontal: 7, height: 21, borderRadius: 10, borderWidth: StyleSheet.hairlineWidth},
  verdictText: {fontSize: 11.5, fontWeight: '600'},
  error: {backgroundColor: colors.dangerTint, borderRadius: 8, paddingHorizontal: 10, paddingVertical: 6, marginTop: 2},
  errorText: {color: colors.danger},
  pillRow: {flexDirection: 'row', paddingLeft: 35, marginTop: 12},
  pill: {flexDirection: 'row', alignItems: 'center', gap: 8, minHeight: 34, borderRadius: 17, paddingLeft: 4, paddingRight: 11, paddingVertical: 3,
    backgroundColor: colors.pill, borderWidth: 1, borderColor: colors.pillBorder},
  pillText: {fontSize: 13, fontWeight: '500', color: colors.text},
  live: {paddingLeft: 35, marginTop: 14, gap: 6},
  liveRow: {flexDirection: 'row', alignItems: 'center', gap: 7, height: 26, borderRadius: 7, paddingHorizontal: 6, marginLeft: -6, alignSelf: 'flex-start'},
  liveText: {fontSize: 13, lineHeight: 18, color: colors.muted, flexShrink: 1},
  liveWho: {fontWeight: '600'},
  liveIdle: {color: colors.faint},
  liveFaceIdle: {opacity: 0.4},
  badge: {position: 'absolute', right: -2, bottom: -2, width: 10, height: 10, borderRadius: 5, backgroundColor: colors.bg, alignItems: 'center', justifyContent: 'center'},
  pulse: {width: 6, height: 6, borderRadius: 3, backgroundColor: colors.working},
  empty: {flex: 1, alignItems: 'center'},
  emptyText: {fontSize: 15, color: colors.muted},
}));
