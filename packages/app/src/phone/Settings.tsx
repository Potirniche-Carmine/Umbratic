/**
 * The phone's Settings: the open computer (how it is reached, and the few of its settings a phone may change),
 * the phone's own notifications and appearance, and Unpair.
 */
import React, {useEffect, useMemo, useState, type ReactNode} from 'react';
import {ActionSheetIOS, Alert, AppState, Linking, Pressable, ScrollView, StyleSheet, Switch, Text, View} from 'react-native';
import {Avatar} from '../Avatar';
import {dmModels} from '../dms';
import {Icon} from '../Icon';
import type {NoticeKind} from '../notify';
import type {KeepAwake, Provider, Seat, Settings, Theme} from '../protocol';
import type {RemoteState, StoredPairing} from '../remote/client';
import {relayHost} from '../remote/pairing';
import {themed, useTheme} from '../theme';
import {seatName} from './Lists';
import {noticeStatus, type NoticeStatus} from './native';
import type {PhonePrefs} from './prefs';
import {removeDmModel} from './teamHelpers';
import {Bar, GlyphButton, Heading, WideButton} from './ui';

const KEEP_AWAKE: {id: KeepAwake; label: string}[] = [{id: 'off', label: 'Off'}, {id: 'working', label: 'While working'}, {id: 'always', label: 'Always'}];
const BOARD_HOURS: {hours: number; label: string}[] = [{hours: 12, label: '12 hours'}, {hours: 24, label: '24 hours'}, {hours: 168, label: '7 days'}];
const NOTICES: {id: NoticeKind; label: string}[] = [
  {id: 'questions', label: 'Questions'}, {id: 'tasks', label: 'Tasks'}, {id: 'replies', label: 'Replies'}, {id: 'automations', label: 'Automations'},
];
const THEMES: {id: Theme; label: string}[] = [{id: 'system', label: 'System'}, {id: 'light', label: 'Light'}, {id: 'dark', label: 'Dark'}];

/** How the phone reaches a computer: over Tailscale, where the computer is its own relay, or through a relay. */
export function reachedThrough(pairing: Pick<StoredPairing, 'relay' | 'computerDns'>): string {
  return pairing.computerDns || pairing.relay.startsWith('http://') ? 'Tailscale' : relayHost(pairing.relay);
}

/** Picks one of `choices` from an action sheet, the chosen one ticked. */
function choose<T>(title: string, choices: {label: string; value: T}[], chosen: T, pick: (value: T) => void) {
  const options = [...choices.map(choice => (choice.value === chosen ? `${choice.label} ✓` : choice.label)), 'Cancel'];
  ActionSheetIOS.showActionSheetWithOptions({title, options, cancelButtonIndex: choices.length}, index => {
    if (index < choices.length) pick(choices[index].value);
  });
}

export function PhoneSettings({computer, pairing, state, settings, providers = [], connected, prefs, onPrefs, onSet, onRename, onUnpair, onLimits, onAddDmModel}: {
  computer: string; pairing: StoredPairing; state: RemoteState; settings: Settings | null; providers?: Provider[];
  /** Whether the computer can be reached now: its settings are changed only then. */
  connected: boolean;
  prefs: PhonePrefs; onPrefs: (prefs: PhonePrefs) => void;
  onSet: (change: Partial<Settings>) => void; onRename: () => void; onUnpair: () => void;
  onLimits?: () => void; onAddDmModel?: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [allowed, setAllowed] = useState<NoticeStatus | null>(null);
  useEffect(() => {
    const look = () => { noticeStatus().then(setAllowed, () => undefined); };
    look();
    // Back from the system's Settings, where notifications may have been allowed.
    const listening = AppState.addEventListener('change', next => { if (next === 'active') look(); });
    return () => listening.remove();
  }, []);
  const notices = prefs.notices;
  const anyNotice = NOTICES.some(({id}) => notices[id]);
  const setNotice = (change: Partial<PhonePrefs['notices']>) => onPrefs({...prefs, notices: {...notices, ...change}});
  const editable = connected && !!settings;
  const listedDms = useMemo(() => (settings ? dmModels(settings.dmModels, providers) : []), [settings, providers]);

  return <View style={styles.screen}>
    <Bar back title="Settings" />
    <ScrollView contentContainerStyle={styles.list}>
      <Heading text={computer} />
      <Group>
        <Line label="Name" value={computer} onPress={onRename} first />
        <Line label="Connection" value={stateWords(state) ?? 'Connected'} />
        <Line label="Reached through" value={reachedThrough(pairing)} />
        {state.computer?.version ? <Line label="Version" value={state.computer.version} /> : null}
        {onLimits ? <Line label="Usage limits" onPress={onLimits} chevron /> : null}
      </Group>
      {settings ? <Group>
        <Line label="Your name" value={settings.userName.trim() || 'You'} first disabled={!editable}
          onPress={() => Alert.prompt('Your name', undefined, [
            {text: 'Cancel', style: 'cancel'},
            {text: 'Save', onPress: (name?: string) => onSet({userName: (name ?? '').trim()})},
          ], 'plain-text', settings.userName)} />
        <Line label="Keep computer awake" value={KEEP_AWAKE.find(item => item.id === settings.keepAwake)?.label ?? ''} disabled={!editable}
          onPress={() => choose('Keep computer awake', KEEP_AWAKE.map(item => ({label: item.label, value: item.id})), settings.keepAwake, keepAwake => onSet({keepAwake}))} />
        <Toggle label="Queue messages while the team works" value={settings.queueMessages} disabled={!editable} onChange={queueMessages => onSet({queueMessages})} />
        <Toggle label="Show workers' tasks on the Board" value={settings.boardWorkers} disabled={!editable} onChange={boardWorkers => onSet({boardWorkers})} />
        <Line label="Board's Done shows" value={BOARD_HOURS.find(item => item.hours === settings.boardHours)?.label ?? `${settings.boardHours} hours`} disabled={!editable}
          onPress={() => choose("Board's Done shows", BOARD_HOURS.map(item => ({label: item.label, value: item.hours})), settings.boardHours, boardHours => onSet({boardHours}))} />
      </Group> : null}

      {settings ? <>
        <Heading text="Direct Messages" />
        <Group>
          {listedDms.map((seat, index) => {
            const name = seatName(seat, providers);
            return <View key={`${seat.provider}/${seat.model}`} style={[styles.dmRow, index > 0 && styles.rule]}>
              <Avatar provider={seat.provider} size={28} />
              <Text numberOfLines={1} style={[styles.name, styles.grow, !editable && styles.dim]}>{name}</Text>
              <GlyphButton name="close" label={`Remove ${name}`} size={16} color={colors.muted} disabled={!editable}
                onPress={() => onSet({dmModels: removeDmModel(settings.dmModels, providers, seat)})} />
            </View>;
          })}
          {onAddDmModel ? <Line label="Add model…" first={!listedDms.length} disabled={!editable} onPress={onAddDmModel} chevron /> : null}
        </Group>
      </> : null}

      <Heading text="Notifications" />
      <Group>
        {allowed === 'denied' ? <Line label="Allow notifications in Settings" first onPress={() => { void Linking.openSettings(); }} /> : null}
        {NOTICES.map(({id, label}, index) => <Toggle key={id} label={label} value={notices[id]} first={index === 0 && allowed !== 'denied'}
          onChange={on => setNotice({[id]: on})} />)}
        <Toggle label="Sound" value={notices.sound} disabled={!anyNotice} onChange={sound => setNotice({sound})} />
      </Group>

      <Heading text="Appearance" />
      <Group>
        {THEMES.map(({id, label}, index) => <Line key={id} label={label} first={index === 0} checked={prefs.theme === id}
          onPress={() => onPrefs({...prefs, theme: id})} />)}
      </Group>

      <View style={styles.unpair}>
        <WideButton plain danger label="Unpair" onPress={() => Alert.alert(`Unpair from ${computer}?`, undefined, [
          {text: 'Cancel', style: 'cancel'},
          {text: 'Unpair', style: 'destructive', onPress: onUnpair},
        ])} />
      </View>
    </ScrollView>
  </View>;
}

/** What the link's state says in Settings, or null while it is up. */
function stateWords(state: RemoteState): string | null {
  switch (state.kind) {
    case 'ready': return null;
    case 'connecting': return state.unreachable ? "Can't reach" : 'Connecting…';
    case 'offline': return 'Offline';
    case 'paused': return 'Paused';
    case 'replaced': return 'Opened elsewhere';
    case 'limited': return 'Relay limit reached';
    case 'unpaired': return 'No longer paired';
    case 'failed': return state.message || 'Could not pair';
  }
}

function Group({children}: {children: ReactNode}) {
  const styles = useStyles();
  return <View style={styles.group}>{children}</View>;
}

/** A focused screen to manage the models listed under Direct Messages. */
export function DmModelsScreen({settings, providers, connected, onSet, onAddModel}: {
  settings: Settings; providers: Provider[]; connected: boolean;
  onSet: (change: Partial<Settings>) => void; onAddModel: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const listedDms = useMemo(() => dmModels(settings.dmModels, providers), [settings.dmModels, providers]);
  return <View style={styles.screen}>
    <Bar back title="Direct Messages" right={<GlyphButton name="plus" label="Add model" disabled={!connected} onPress={onAddModel} />} />
    <ScrollView contentContainerStyle={styles.list}>
      <Group>
        {listedDms.map((seat, index) => {
          const name = seatName(seat, providers);
          return <View key={`${seat.provider}/${seat.model}`} style={[styles.dmRow, index > 0 && styles.rule]}>
            <Avatar provider={seat.provider} size={28} />
            <Text numberOfLines={1} style={[styles.name, styles.grow, !connected && styles.dim]}>{name}</Text>
            <GlyphButton name="close" label={`Remove ${name}`} size={16} color={colors.muted} disabled={!connected}
              onPress={() => onSet({dmModels: removeDmModel(settings.dmModels, providers, seat)})} />
          </View>;
        })}
        <Line label="Add model…" first={!listedDms.length} disabled={!connected} onPress={onAddModel} chevron />
      </Group>
    </ScrollView>
  </View>;
}

/** A row: its name, and its value or a tick; with `onPress` a button. */
function Line({label, value, checked, chevron, onPress, first, disabled}: {
  label: string; value?: string; checked?: boolean; chevron?: boolean; onPress?: () => void; first?: boolean; disabled?: boolean;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const body = <>
    <Text style={[styles.name, styles.grow, disabled && styles.dim]}>{label}</Text>
    {value !== undefined ? <Text numberOfLines={1} style={styles.value}>{value}</Text> : null}
    {checked ? <Icon name="check" size={18} color={colors.text} /> : null}
    {chevron ? <Icon name="chevronRight" size={16} color={colors.muted} /> : null}
  </>;
  if (!onPress) return <View style={[styles.setting, !first && styles.rule]}>{body}</View>;
  return <Pressable accessibilityRole="button" accessibilityState={{disabled, selected: checked}} disabled={disabled} onPress={onPress}
    style={({pressed}) => [styles.setting, !first && styles.rule, pressed && styles.pressed]}>{body}</Pressable>;
}

function Toggle({label, value, onChange, first, disabled}: {label: string; value: boolean; onChange: (on: boolean) => void; first?: boolean; disabled?: boolean}) {
  const styles = useStyles();
  return <View style={[styles.setting, !first && styles.rule]}>
    <Text style={[styles.name, styles.grow, disabled && styles.dim]}>{label}</Text>
    <Switch accessibilityLabel={label} value={value} disabled={disabled} onValueChange={onChange} />
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  screen: {flex: 1, backgroundColor: colors.bg},
  list: {paddingBottom: 32},
  group: {marginHorizontal: 16, marginBottom: 8, borderRadius: 12, backgroundColor: colors.panel, overflow: 'hidden'},
  setting: {minHeight: 48, flexDirection: 'row', alignItems: 'center', gap: 12, paddingHorizontal: 16, paddingVertical: 10},
  dmRow: {minHeight: 48, flexDirection: 'row', alignItems: 'center', gap: 12, paddingLeft: 16, paddingRight: 4, paddingVertical: 6},
  rule: {borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: colors.hairline},
  name: {fontSize: 17, color: colors.text},
  grow: {flex: 1},
  dim: {opacity: 0.45},
  value: {flexShrink: 1, fontSize: 17, color: colors.muted, textAlign: 'right'},
  pressed: {backgroundColor: colors.fill},
  unpair: {marginTop: 24, marginHorizontal: 16},
}));
