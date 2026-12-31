import React, {useEffect, useMemo, useRef, useState} from 'react';
import {ScrollView, StyleSheet, Text, TextInput, View} from 'react-native';
import {Avatar} from './Avatar';
import {Hoverable} from './controls';
import {macos, noFocusRing, useCursorOver, windows} from './host';
import {Icon} from './Icon';
import {baseName, KIND_LABELS, rank, sectionOf, SECTIONS, type MentionKind, type Offer} from './lookup';
import {MenuRow, MenuRule, Popover, PopoverSheet, type Rect} from './Menu';
import {Portal} from './Portal';
import type {Access, Dictated, DictationDevice, DictationEngine, ProviderId, Skill} from './protocol';
import {ACCESS} from './team';
import {themed, useTheme} from './theme';

/** Dictation engine & microphone selection passed from App. */
export type DictationControls = {
  engine: DictationEngine; device: string | null; localReady: boolean;
  onEngine: (engine: DictationEngine) => void; onDevice: (device: string | null) => void;
  loadDevices: () => Promise<DictationDevice[]>;
};
/** The model that takes dictation, as the message box uses it. */
export type Speech = {
  /** Opens the microphone, and gives the dictation's number; refused when it cannot be opened. It ends a dictation
   * that is going, in whichever message box. */
  start: () => Promise<number>;
  /** Closes the microphone of that dictation, and gives all that was said once the last of it is written. */
  stop: (id: number) => Promise<string>;
  /** Calls `heard` with all that a dictation heard so far as it grows, and when it ends. Returns what stops it. */
  listen: (heard: (dictated: Dictated) => void) => () => void;
};

/** How many skill rows mount initially before expanding on scroll (keeps opening 143+ skills instant). */
const SKILLS_INITIAL = 30;
const SKILLS_STEP = 40;
const OFFER_ROW = 29;
const OFFER_HEAD = 26;
const OFFER_ROWS = 9;
const OFFER_WIDTH = 340;

const OFFER_ICONS = {goal: 'goal', skill: 'slash', command: 'slash', connector: 'plug'} as const;
const OFFER_CATEGORY_ICONS: Record<MentionKind, 'file' | 'folder' | 'slash' | 'users' | 'plug'> = {
  file: 'file', folder: 'folder', skill: 'slash', subagent: 'users', connector: 'plug',
};

export type PlusMenuProps = {
  anchor: Rect; leadName: string; actions: Skill[]; goal?: string | null;
  onPickFiles: () => void; onPickFolder?: () => void; folderLabel: string; onPickGoal: () => void; onPickAction: (name: string) => void; onClose: () => void;
};

function SkillsSubmenu({leadName, actions, onBack, onPickAction, onClose}: {
  leadName: string; actions: Skill[]; onBack: () => void; onPickAction: (name: string) => void; onClose: () => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const [query, setQuery] = useState('');
  const [shownCount, setShownCount] = useState(SKILLS_INITIAL);
  const fieldOver = useCursorOver('field');
  const needle = query.trim();
  const filtered = useMemo(
    () => rank(needle, actions, a => ({name: a.name.replace(/^\/+/, ''), more: [a.description, a.from]})),
    [actions, needle],
  );
  useEffect(() => { setShownCount(SKILLS_INITIAL); }, [needle]);
  const visible = filtered.length > shownCount ? filtered.slice(0, shownCount) : filtered;
  return <>
    <Hoverable accessibilityRole="button" accessibilityLabel="Back to add context" onPress={onBack}
      style={({hovered, pressed}) => [styles.actionsHeader, hovered && {backgroundColor: colors.menuField}, pressed && {opacity: 0.72}]}>
      <Icon name="chevronLeft" color={colors.secondary} size={14} stroke={2} />
      <Text selectable={false} style={styles.actionsTitle}>Skills</Text>
      <Text selectable={false} numberOfLines={1} style={styles.actionsLead}>{leadName}</Text>
    </Hoverable>
    <MenuRule />
    {actions.length > 6 ? <View {...fieldOver} style={styles.actionsSearch}>
      <TextInput autoFocus {...noFocusRing} spellCheck={false} autoCorrect={false} autoCapitalize="none"
        value={query} onChangeText={setQuery} placeholder="Filter skills…" placeholderTextColor={colors.placeholder}
        selectionColor={windows ? undefined : colors.selection} accessibilityLabel="Filter skills" style={styles.actionsSearchInput} />
      <Icon name="search" color={colors.secondary} size={15} />
    </View> : null}
    <ScrollView {...noFocusRing} style={styles.actionsList} keyboardShouldPersistTaps="handled" scrollEventThrottle={32}
      onScroll={e => {
        if (shownCount >= filtered.length) return;
        const {contentOffset, contentSize, layoutMeasurement} = e.nativeEvent;
        if (contentOffset.y + layoutMeasurement.height >= contentSize.height - 120) setShownCount(p => Math.min(filtered.length, p + SKILLS_STEP));
      }}>
      {visible.map(action => {
        const slug = action.name.replace(/^\/+/, '');
        return <Hoverable key={`${action.from ?? ''}:${action.name}`} accessibilityRole="menuitem"
          accessibilityLabel={`/${slug}${action.description ? `, ${action.description}` : ''}`}
          onPress={() => {
            onClose();
            onPickAction(slug);
          }}
          style={({hovered, pressed}) => [styles.actionRow, hovered && {backgroundColor: colors.menuField}, pressed && {opacity: 0.75}]}>
          <View style={styles.actionHead}>
            <Text selectable={false} numberOfLines={1} style={styles.actionName}>{`/${slug}`}</Text>
            {action.from ? <Text selectable={false} numberOfLines={1} style={styles.actionTag}>{action.from}</Text> : null}
          </View>
          {action.description ? <Text selectable={false} numberOfLines={1} style={styles.actionDesc}>{action.description}</Text> : null}
        </Hoverable>;
      })}
      {!actions.length ? <Text selectable={false} style={styles.actionsEmpty}>{`No enabled skills for ${leadName}.`}</Text> : null}
      {actions.length > 0 && !filtered.length ? <Text selectable={false} style={styles.actionsEmpty}>{`No skills matching “${needle}”.`}</Text> : null}
    </ScrollView>
  </>;
}

export function PlusMenu({anchor, leadName, actions, goal, onPickFiles, onPickFolder, folderLabel, onPickGoal, onPickAction, onClose}: PlusMenuProps) {
  const {colors} = useTheme();
  const styles = useStyles();
  const [screen, setScreen] = useState<'root' | 'skills'>('root');
  const pick = (fn: () => void) => () => { onClose(); fn(); };
  return <Portal><PopoverSheet above anchor={anchor} width={252} offset={8} label="Add context" onClose={onClose} style={styles.plusMenu}>
    {screen === 'root' ? <>
      <MenuRow label="Files" icon="paperclip" onPress={pick(onPickFiles)} />
      {onPickFolder ? <MenuRow label={folderLabel} icon="folder" onPress={pick(onPickFolder)} /> : null}
      {goal ? <MenuRow label="Goal" icon="goal" accessibilityLabel={`Goal: ${leadName} works until it is met`} onPress={pick(onPickGoal)} /> : null}
      <MenuRow label="Skills" icon="slash" onPress={() => setScreen('skills')}
        right={<View style={styles.menuRight}>
          {actions.length > 0 ? <Text selectable={false} style={styles.menuCount}>{actions.length}</Text> : null}
          <Icon name="chevronRight" color={colors.secondary} size={15} stroke={1.8} />
        </View>} />
    </> : <SkillsSubmenu leadName={leadName} actions={actions} onBack={() => setScreen('root')} onPickAction={onPickAction} onClose={onClose} />}
  </PopoverSheet></Portal>;
}

/** How an offer reads: whose face it has, its name, what stands at its right, and what a screen reader says of it. */
function offerRow(offer: Offer): {provider?: ProviderId | null; name: string; detail?: string | null; tag?: string | null; label: string} {
  switch (offer.kind) {
    case 'category': return {name: offer.label, label: offer.label};
    case 'subagent': return {provider: offer.mention.provider, name: offer.mention.name, detail: `#${offer.mention.number}`,
      label: `Write to ${offer.mention.name}, subagent ${offer.mention.number}`};
    case 'goal': return {name: 'Goal', detail: offer.command, label: `Goal: work until it is met, ${offer.command}`};
    case 'file': {
      const cut = offer.found.path.lastIndexOf('/');
      return {name: baseName(offer.found), detail: offer.found.root ?? (cut > 0 ? offer.found.path.slice(0, cut) : null),
        label: `${offer.found.folder ? 'Folder' : 'File'} ${offer.found.path}`};
    }
    case 'skill': case 'command': {
      const slug = offer.skill.name.replace(/^\/+/, '');
      return {name: `/${slug}`, detail: offer.skill.description, tag: offer.skill.from,
        label: `/${slug}${offer.skill.description ? `, ${offer.skill.description}` : ''}`};
    }
    case 'connector': return {name: offer.connector.name, detail: offer.connector.status ?? offer.connector.target,
      label: `Connector ${offer.connector.name}`};
  }
}

function offerIcon(offer: Exclude<Offer, {kind: 'subagent'}>) {
  if (offer.kind === 'category') return OFFER_CATEGORY_ICONS[offer.target];
  if (offer.kind === 'file') return offer.found.folder ? 'folder' : 'file';
  return OFFER_ICONS[offer.kind];
}

function OfferItemRow({offer, selected, onPick}: {offer: Offer; selected: boolean; onPick: (o: Offer) => void}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const row = offerRow(offer);
  return <Hoverable accessibilityRole="menuitem" accessibilityLabel={row.label} accessibilityState={{selected}} onPress={() => onPick(offer)}
    style={({hovered}) => [styles.mention, selected ? {backgroundColor: colors.menuSelected} : (hovered && {backgroundColor: colors.menuField})]}>
    {offer.kind === 'subagent' ? <Avatar provider={row.provider ?? null} size={18} />
      : <Icon name={offerIcon(offer)} color={colors.secondary} size={15} stroke={1.8} />}
    <Text selectable={false} numberOfLines={1} style={styles.mentionName}>{row.name}</Text>
    {row.tag ? <Text selectable={false} numberOfLines={1} style={styles.actionTag}>{row.tag}</Text> : null}
    {row.detail ? <Text selectable={false} numberOfLines={1} style={styles.mentionDetail}>{row.detail}</Text> : null}
    {offer.kind === 'category' ? <View style={styles.mentionArrow}><Icon name="chevronRight" color={colors.secondary} size={14} stroke={1.8} /></View> : null}
  </Hoverable>;
}

/** What the `@token` being typed could be, over the message box. The field keeps the keys: the arrows move `picked`,
 * and Enter or Tab takes it. */
export function OfferMenu({anchor, offers, picked, activeKind, query, loading, onPick, onBack, onClose}: {
  anchor: Rect; offers: Offer[]; picked: number; activeKind: MentionKind | null; query: string; loading: boolean;
  onPick: (offer: Offer) => void; onBack: () => void; onClose: () => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const list = useRef<ScrollView>(null);
  const scrolled = useRef(0);
  const showHeads = !activeKind;
  // Each row and section header has its own fixed height, so where a row sits is known without measuring it.
  const tops = useMemo(() => {
    const out: number[] = [];
    let y = 0;
    let sec: string | null = null;
    for (const offer of offers) {
      const next = sectionOf(offer);
      if (next !== sec) {
        sec = next;
        if (showHeads && sec !== 'category') y += OFFER_HEAD;
      }
      out.push(y);
      y += OFFER_ROW;
    }
    return out;
  }, [offers, showHeads]);

  // A long list scrolls: the arrows keep the one they are on in view, with its section's header at the top.
  useEffect(() => {
    const top = tops.at(picked);
    const current = offers.at(picked);
    if (top === undefined || !current) return;
    const currentSec = sectionOf(current);
    const prevOffer = picked > 0 ? offers.at(picked - 1) : undefined;
    const first = showHeads && currentSec !== 'category' && (!prevOffer || sectionOf(prevOffer) !== currentSec);
    const minTop = top - (first ? OFFER_HEAD : 0);
    const view = OFFER_ROW * OFFER_ROWS;
    let y = scrolled.current;
    if (minTop < y) y = Math.max(0, minTop);
    else if (top + OFFER_ROW > y + view) y = top + OFFER_ROW - view;
    if (y !== scrolled.current) {
      scrolled.current = y;
      list.current?.scrollTo({y, animated: false});
    }
  }, [picked, tops, offers, showHeads]);

  let section: string | null = null;
  const kindLabel = activeKind ? KIND_LABELS[activeKind] : null;
  return <Portal>
    <PopoverSheet above anchor={anchor} width={OFFER_WIDTH} offset={8} label="Mention" onClose={onClose} style={styles.plusMenu}>
      {kindLabel ? <>
        <Hoverable accessibilityRole="button" accessibilityLabel={`Back from ${kindLabel}`} onPress={onBack}
          style={({hovered, pressed}) => [styles.actionsHeader, hovered && {backgroundColor: colors.menuField}, pressed && {opacity: 0.72}]}>
          <Icon name="chevronLeft" color={colors.secondary} size={14} stroke={2} />
          <Text selectable={false} style={styles.actionsTitle}>{kindLabel}</Text>
        </Hoverable>
        <MenuRule />
      </> : null}
      <ScrollView ref={list} {...noFocusRing} style={styles.offers} keyboardShouldPersistTaps="handled" scrollEventThrottle={16}
        onScroll={e => { scrolled.current = e.nativeEvent.contentOffset.y; }}>
        {offers.flatMap((offer, index) => {
          const next = sectionOf(offer);
          const headTitle = showHeads && next !== 'category' && next !== section ? SECTIONS.find(s => s.section === next)?.title : null;
          section = next;
          const item = <OfferItemRow key={offer.key} offer={offer} selected={index === picked} onPick={onPick} />;
          return headTitle ? [<Text key={`head:${next}`} selectable={false} numberOfLines={1} style={styles.offerHead}>{headTitle}</Text>, item] : [item];
        })}
        {kindLabel && offers.length === 0 && !loading ? (
          <Text selectable={false} style={styles.actionsEmpty}>
            {query ? `No ${kindLabel.toLowerCase()} matching “${query}”` : `No ${kindLabel.toLowerCase()}`}
          </Text>
        ) : null}
      </ScrollView>
    </PopoverSheet>
  </Portal>;
}

/** Read, Auto, Full: what agents may do unattended, for the whole team and every DM. */
export function AccessMenu({anchor, access, onPick, onClose}: {anchor: Rect; access: Access; onPick: (access: Access) => void; onClose: () => void}) {
  const {colors} = useTheme();
  const styles = useStyles();
  return <Popover above anchor={anchor} width={180} offset={8} label="Access" onClose={onClose} style={styles.plusMenu}>
    {ACCESS.map(option => <MenuRow key={option.id} label={option.label} icon={null} accessibilityLabel={`${option.label} access`}
      onPress={() => {
        onClose();
        if (option.id !== access) onPick(option.id);
      }}
      right={option.id === access ? <Icon name="check" color={colors.text} size={15} stroke={2} /> : null} />)}
  </Popover>;
}

/** Dictation engine & microphone selector popover opened beside the mic button. */
export function DictationMenu({anchor, controls, devices, onClose}: {
  anchor: Rect; controls: DictationControls; devices: DictationDevice[]; onClose: () => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const check = (on: boolean) => (on ? <Icon name="check" color={colors.text} size={15} stroke={2} /> : null);
  const pickEngine = (engine: DictationEngine) => { onClose(); if (engine !== controls.engine) controls.onEngine(engine); };
  const pickDevice = (device: string | null) => { onClose(); if (device !== controls.device) controls.onDevice(device); };
  const localSelected = controls.localReady && controls.engine === 'local';
  const localRight = controls.localReady ? check(localSelected) : <Text selectable={false} style={styles.menuCount}>Off</Text>;
  return <Popover above anchor={anchor} width={250} offset={8} label="Dictation options" onClose={onClose} style={styles.plusMenu}>
    <MenuRow label="Cohere Transcribe" icon={null} accessibilityLabel="Cohere Transcribe (on-device)"
      onPress={() => { if (controls.localReady) pickEngine('local'); else onClose(); }} right={localRight} />
    <MenuRow label="System dictation" icon={null} accessibilityLabel="System dictation" onPress={() => pickEngine('system')} right={check(!localSelected)} />
    {controls.localReady ? <>
      <MenuRule />
      <MenuRow label="System default microphone" icon={null} onPress={() => pickDevice(null)} right={check(controls.device === null)} />
      {devices.map(dev => <MenuRow key={dev.id} label={dev.default ? `${dev.name} (Default)` : dev.name} icon={null}
        onPress={() => pickDevice(dev.id)} right={check(controls.device === dev.id)} />)}
    </> : null}
  </Popover>;
}

const useStyles = themed(colors => StyleSheet.create({
  plusMenu: {paddingVertical: 6},
  mention: {height: 29, marginHorizontal: 8, borderRadius: 6, flexDirection: 'row', alignItems: 'center', gap: 8, paddingHorizontal: 8},
  mentionName: {flexShrink: 1, maxWidth: '62%', fontSize: 14.5, color: colors.text},
  mentionDetail: {flex: 1, minWidth: 0, fontSize: 12.5, color: colors.muted},
  mentionArrow: {flex: 1, alignItems: 'flex-end'},
  offerHead: {height: OFFER_HEAD, lineHeight: OFFER_HEAD, paddingHorizontal: 16, fontSize: 12, fontWeight: '500', color: colors.secondary},
  offers: {maxHeight: OFFER_ROW * OFFER_ROWS},
  menuRight: {flexDirection: 'row', alignItems: 'center', gap: 4},
  menuCount: {fontSize: 12, color: colors.muted, fontVariant: ['tabular-nums']},
  actionsHeader: {flexDirection: 'row', alignItems: 'center', gap: 6, height: 30, marginHorizontal: 8, paddingHorizontal: 6, borderRadius: 6},
  actionsTitle: {fontSize: 14, fontWeight: '500', color: colors.text},
  actionsLead: {flex: 1, fontSize: 12.5, color: colors.muted, textAlign: 'right'},
  actionsSearch: {flexDirection: 'row', alignItems: 'center', height: 30, marginHorizontal: 8, marginBottom: 6, borderRadius: 7,
    backgroundColor: colors.menuField, paddingHorizontal: 8},
  actionsSearchInput: {flex: 1, minWidth: 0, fontSize: 13.5, color: colors.text, height: macos ? 18 : 22, paddingVertical: 0, paddingHorizontal: 0,
    backgroundColor: 'transparent', borderWidth: 0},
  actionsList: {maxHeight: 240},
  actionRow: {marginHorizontal: 8, paddingHorizontal: 8, paddingVertical: 6, borderRadius: 6},
  actionHead: {flexDirection: 'row', alignItems: 'center', gap: 6},
  actionName: {fontSize: 13.5, fontWeight: '600', color: colors.text, flexShrink: 1},
  actionTag: {fontSize: 11, color: colors.tagText, backgroundColor: colors.tag, paddingHorizontal: 5, paddingVertical: 1, borderRadius: 4,
    overflow: 'hidden', flexShrink: 1},
  actionDesc: {fontSize: 12, color: colors.muted, marginTop: 2},
  actionsEmpty: {fontSize: 12.5, color: colors.muted, paddingHorizontal: 14, paddingVertical: 10},
}));
