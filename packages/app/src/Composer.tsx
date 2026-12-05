import React, {forwardRef, useEffect, useImperativeHandle, useRef, useState} from 'react';
import {Pressable, StyleSheet, Text, TextInput, View, type NativeSyntheticEvent, type TextInputKeyPressEventData} from 'react-native';
import {Avatar, AvatarStack} from './Avatar';
import {themed, useTheme} from './theme';
import {pressEscape} from './escape';
import {keyProps, macos, pressedKey, type KeyInfo, type WantedKey} from './host';
import {Tip} from './controls';
import {Icon} from './Icon';
import {measure, Popover, type Rect} from './Menu';
import type {Agent, Provider, TeamChoice, Workstream} from './protocol';
import {roleLabel, teamLabel, teamProviders} from './team';
import {TeamEditor} from './TeamEditor';

export const COMPOSER_WIDTH = 616;
const LINE = 22;
const MAX_LINES = 8;

/** The word being typed at the caret, when it starts with @: what the mention list filters on. */
function mentionAt(text: string, caret: number): {start: number; query: string} | null {
  const match = /(^|\s)@([\w-]*)$/.exec(text.slice(0, caret));
  return match ? {start: caret - match[2].length - 1, query: match[2].toLowerCase()} : null;
}

/** The team's agents that a mention being typed can mean. */
function candidates(agents: Agent[], query: string): Agent[] {
  return agents.filter(agent => agent.handle.startsWith(query) || agent.name.toLowerCase().startsWith(query) || roleLabel(agent.handle).toLowerCase().startsWith(query));
}

/** Drafts kept per workstream while the window is open, so switching away does not lose one. The composer is drawn
 * afresh for each workstream (its `key`), and starts from that workstream's draft. */
const drafts = new Map<string, string>();

/** What the shortcuts do to the composer from outside it. */
export type ComposerHandle = {focus: () => void; toggleTeam: () => void};

/**
 * Where the person writes to the team. With Send with Enter on, Enter sends and Shift-Enter starts a new line; off,
 * Enter starts a new line and Mod-Enter sends. @ at the start of a word lists the team's agents; + puts a file's path
 * in; the team pill opens the team editor. While the team works, the send button stops it, and Enter still sends (the
 * message waits for the orchestrator). On macOS the field hands over only the keys it is told of (`keyDownEvents`),
 * with exactly their modifiers, so the others stay the field's own.
 */
export const Composer = forwardRef<ComposerHandle, {
  workstream: Workstream; providers: Provider[]; sendWithEnter: boolean;
  /** How many workers Settings lets a team have. */
  maxWorkers: number;
  /** Tooltips, with the shortcuts as they are now. */
  tips: {send: string; stop: string; team: string};
  onSend: (body: string) => void; onStop: () => void; onSetTeam: (team: TeamChoice) => void;
  /** Opens the folder browser on files; `insert` puts the chosen path in the draft. */
  onPickFile: (insert: (relative: string) => void) => void;
  /** The team editor opened or closed: while it is open, shortcuts are held. */
  onTeamEditor?: (open: boolean) => void;
}>(function Composer({workstream, providers, sendWithEnter, maxWorkers, tips, onSend, onStop, onSetTeam, onPickFile, onTeamEditor}, ref) {
  const {colors} = useTheme(); const styles = useStyles();
  const [draft, setDraft] = useState(() => drafts.get(workstream.id) ?? '');
  const [caret, setCaret] = useState(0);
  const [selection, setSelection] = useState<{start: number; end: number} | undefined>(undefined);
  const [height, setHeight] = useState(LINE);
  const [width, setWidth] = useState(0);
  const [highlight, setHighlight] = useState(0);
  const [dismissed, setDismissed] = useState<number | null>(null);
  const [teamAnchor, setTeamAnchor] = useState<Rect | null>(null);
  const [mentionAnchor, setMentionAnchor] = useState<Rect | null>(null);
  const input = useRef<TextInput>(null);
  const box = useRef<View>(null);
  const pill = useRef<View>(null);
  /** Set when Enter has sent, so the newline a native field may still insert after it is dropped. */
  const sent = useRef(false);

  useEffect(() => { drafts.set(workstream.id, draft); }, [workstream.id, draft]);
  useEffect(() => { onTeamEditor?.(!!teamAnchor); }, [teamAnchor, onTeamEditor]);
  useEffect(() => () => onTeamEditor?.(false), [onTeamEditor]);
  useImperativeHandle(ref, () => ({
    focus: () => input.current?.focus(),
    toggleTeam: () => { if (teamAnchor) setTeamAnchor(null); else measure(pill).then(setTeamAnchor); },
  }), [teamAnchor]);

  const agents = workstream.team.agents;
  const mention = mentionAt(draft, caret);
  const options = mention && dismissed !== mention.start ? candidates(agents, mention.query) : [];
  const listing = options.length > 0;
  useEffect(() => { setHighlight(0); }, [mention?.query, listing]);
  useEffect(() => {
    if (listing) measure(box).then(setMentionAnchor); else setMentionAnchor(null);
  }, [listing]);

  const change = (text: string) => {
    if (sent.current) { sent.current = false; if (!text.trim()) { setDraft(''); return; } }
    setDraft(text);
  };
  const send = () => {
    const body = draft.trim();
    if (!body) return;
    sent.current = true;
    setDraft('');
    setHeight(LINE);
    onSend(body);
    setTimeout(() => { sent.current = false; }, 100);
  };
  const insertMention = (agent: Agent) => {
    if (!mention) return;
    const before = draft.slice(0, mention.start), after = draft.slice(caret);
    const text = `${before}@${agent.handle} ${after.replace(/^\s+/, '')}`;
    const at = before.length + agent.handle.length + 2;
    setDraft(text);
    setCaret(at);
    setSelection({start: at, end: at});
    input.current?.focus();
  };
  const insertPath = (relative: string) => {
    setDraft(text => `${text}${text && !/\s$/.test(text) ? ' ' : ''}\`${relative}\` `);
    input.current?.focus();
  };

  /** Returns true for a key it used. */
  const onKey = ({key, shift, mod}: KeyInfo): boolean => {
    if (listing) {
      if (key === 'ArrowDown') { setHighlight(index => (index + 1) % options.length); return true; }
      if (key === 'ArrowUp') { setHighlight(index => (index - 1 + options.length) % options.length); return true; }
      if (key === 'Enter' || key === 'Tab') { insertMention(options[Math.min(highlight, options.length - 1)]); return true; }
      if (key === 'Escape') { setDismissed(mention!.start); return true; }
    }
    if (key === 'Enter' && (sendWithEnter ? !shift && !mod : mod)) { send(); return true; }
    if (key === 'Escape') return pressEscape();
    return false;
  };
  const onKeyPress = (event: NativeSyntheticEvent<TextInputKeyPressEventData>) => {
    if (macos) return;
    if (onKey(pressedKey(event as unknown as {nativeEvent: {key: string; shiftKey?: boolean}}))) event.preventDefault();
  };
  // Arrows and Tab are taken from the field only while the mention list is up, so they still move the caret.
  const enter: WantedKey = sendWithEnter ? 'Enter' : {key: 'Enter', mod: true};
  const macKeys = macos ? keyProps(listing ? ['ArrowDown', 'ArrowUp', 'Tab', 'Escape', 'Enter'] : ['Escape', enter], onKey) : {};

  const working = workstream.working;
  const empty = !draft.trim();
  return <View style={styles.wrap}>
    <View ref={box} style={styles.box} collapsable={false}>
      {/* The draft again, unseen, at the field's width: its height is the field's, up to eight lines. */}
      <View style={[styles.mirror, {width}]} pointerEvents="none" accessibilityElementsHidden importantForAccessibility="no-hide-descendants">
        <Text style={styles.text} onLayout={event => setHeight(Math.min(LINE * MAX_LINES, Math.max(LINE, event.nativeEvent.layout.height)))}>
          {`${draft}\u200b`}
        </Text>
      </View>
      <TextInput ref={input} multiline value={draft} onChangeText={change} placeholder="Direct the team, or @mention an agent…"
        placeholderTextColor={colors.placeholder} accessibilityLabel="Message to the team"
        onSelectionChange={event => { setCaret(event.nativeEvent.selection.end); setSelection(undefined); }} selection={selection}
        onKeyPress={onKeyPress} {...macKeys}
        onLayout={event => setWidth(event.nativeEvent.layout.width)}
        scrollEnabled={height >= LINE * MAX_LINES}
        style={[styles.text, styles.input, {height}]} />
      <View style={styles.row}>
        <Pressable accessibilityRole="button" accessibilityLabel="Add a file's path" onPress={() => onPickFile(insertPath)}
          style={({pressed}) => [styles.plus, pressed && {opacity: 0.6}]}>
          <Icon name="plus" color={colors.muted} size={17} stroke={1.6} />
        </Pressable>
        <Tip text={tips.team} style={styles.teamTip}>
          <Pressable ref={pill} accessibilityRole="button" accessibilityLabel={`Team: ${teamLabel(workstream.team)}. Edit team`}
            onPress={() => measure(pill).then(setTeamAnchor)} style={({pressed}) => [styles.team, (pressed || teamAnchor) && {backgroundColor: colors.menuSelected}]}>
            <AvatarStack providers={teamProviders(workstream.team)} ring={teamAnchor ? colors.menuSelected : colors.fill} />
            <Text selectable={false} numberOfLines={1} style={styles.teamText}>{teamLabel(workstream.team)}</Text>
            <Icon name="chevronDown" color={colors.secondary} size={13} stroke={2} />
          </Pressable>
        </Tip>
        <View style={styles.spacer} />
        {working
          ? <Tip text={tips.stop}><Pressable accessibilityRole="button" accessibilityLabel="Stop the team" onPress={onStop} style={({pressed}) => [styles.send, pressed && {opacity: 0.7}]}>
            <View style={styles.stopSquare} />
          </Pressable></Tip>
          : <Tip text={tips.send}><Pressable accessibilityRole="button" accessibilityLabel="Send" accessibilityState={{disabled: empty}} onPress={send}
            style={({pressed}) => [styles.send, pressed && {opacity: 0.7}]}>
            <Icon name="arrowUp" color={colors.onInk} size={15} stroke={2.2} />
          </Pressable></Tip>}
      </View>
    </View>
    {listing && mentionAnchor && <Popover anchor={{...mentionAnchor, x: mentionAnchor.x + 8}} above passive offset={6} width={280} label="Mention an agent"
      onClose={() => setDismissed(mention!.start)} style={styles.mentions}>
      {options.map((agent, index) => <Pressable key={agent.handle} accessibilityRole="menuitem" accessibilityLabel={`Mention ${agent.handle}`}
        onHoverIn={() => setHighlight(index)} onPress={() => insertMention(agent)}
        style={[styles.option, index === highlight && {backgroundColor: colors.menuSelected}]}>
        <Avatar provider={agent.provider} size={20} />
        <Text selectable={false} style={styles.handle}>@{agent.handle}</Text>
        <Text selectable={false} numberOfLines={1} style={styles.who}>{agent.name} · {roleLabel(agent.handle)}</Text>
      </Pressable>)}
    </Popover>}
    {teamAnchor && <TeamEditor anchor={teamAnchor} team={workstream.team} providers={providers} most={maxWorkers} onChange={onSetTeam} onClose={() => setTeamAnchor(null)} />}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  wrap: {paddingHorizontal: 16, paddingBottom: 14},
  box: {width: '100%', maxWidth: COMPOSER_WIDTH, alignSelf: 'center', backgroundColor: colors.raised, borderRadius: 16,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder,
    shadowColor: colors.shadow, shadowOpacity: 0.13, shadowRadius: 16, shadowOffset: {width: 0, height: 6}},
  text: {fontSize: 15, lineHeight: LINE, color: colors.text},
  mirror: {position: 'absolute', opacity: 0, left: 12, top: 12},
  input: {marginTop: 12, marginHorizontal: 12, padding: 0, paddingTop: 0, paddingBottom: 0, textAlignVertical: 'top'},
  row: {flexDirection: 'row', alignItems: 'center', height: 28, marginTop: 17, marginBottom: 7, paddingLeft: 7, paddingRight: 7},
  plus: {width: 28, height: 28, borderRadius: 14, alignItems: 'center', justifyContent: 'center', marginRight: 10},
  team: {flexDirection: 'row', alignItems: 'center', gap: 7, height: 28, borderRadius: 14, paddingLeft: 3, paddingRight: 10, backgroundColor: colors.fill, flexShrink: 1},
  teamText: {fontSize: 15, color: colors.text, flexShrink: 1},
  teamTip: {flexShrink: 1, minWidth: 0},
  spacer: {flex: 1},
  send: {width: 28, height: 28, borderRadius: 14, backgroundColor: colors.ink, alignItems: 'center', justifyContent: 'center'},
  stopSquare: {width: 9, height: 9, borderRadius: 2, backgroundColor: colors.onInk},
  mentions: {paddingVertical: 6},
  option: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 32, marginHorizontal: 6, paddingHorizontal: 8, borderRadius: 6},
  handle: {fontSize: 14, fontWeight: '500', color: colors.text},
  who: {flex: 1, fontSize: 13, color: colors.muted},
}));
