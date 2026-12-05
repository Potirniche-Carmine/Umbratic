import React, {useState} from 'react';
import {Pressable, StyleSheet, Text, View} from 'react-native';
import {Avatar} from './Avatar';
import {themed, useTheme} from './theme';
import {Button, Hoverable, IconButton, Toggle} from './controls';
import {Icon} from './Icon';
import {Popover, type Rect} from './Menu';
import type {Access, Provider, Seat, Team, TeamChoice} from './protocol';
import {MAX_WORKERS, seatOn, teamChoice} from './team';

type Option = {id: string; label: string; disabled?: boolean; note?: string};

/** A compact dropdown: its value with a chevron, and the options under it when pressed. */
function Select({label, value, options, open, onOpen, onChange}: {
  label: string; value: string; options: Option[]; open: boolean; onOpen: (open: boolean) => void; onChange: (id: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const current = options.find(option => option.id === value);
  return <View style={styles.select}>
    <Pressable accessibilityRole="button" accessibilityLabel={`${label}: ${current?.label ?? value}`} accessibilityState={{expanded: open}}
      onPress={() => onOpen(!open)} style={[styles.selectButton, open && {backgroundColor: colors.menuSelected}]}>
      <Text selectable={false} numberOfLines={1} style={styles.selectText}>{current?.label ?? value}</Text>
      <Icon name="chevronDown" color={colors.secondary} size={12} stroke={2} />
    </Pressable>
    {open && <View accessibilityRole="menu" accessibilityLabel={label} style={styles.options}>
      {options.map(option => <Hoverable key={option.id} accessibilityRole="menuitem" accessibilityLabel={option.note ? `${option.label}, ${option.note}` : option.label}
        accessibilityState={{disabled: option.disabled, selected: option.id === value}} disabled={option.disabled}
        onPress={() => { onOpen(false); onChange(option.id); }}
        style={({hovered}) => [styles.option, hovered && !option.disabled && {backgroundColor: colors.menuField}]}>
        <Text selectable={false} numberOfLines={1} style={[styles.optionText, option.disabled && {color: colors.faint}]}>{option.label}</Text>
        {option.note ? <Text selectable={false} style={styles.note}>{option.note}</Text> : null}
        {option.id === value && <Icon name="check" color={colors.text} size={13} stroke={2} />}
      </Hoverable>)}
    </View>}
  </View>;
}

const ACCESS: {id: Access; label: string; means: string}[] = [
  {id: 'read', label: 'Read only', means: 'Agents may only read.'},
  {id: 'auto', label: 'Auto', means: 'Agents may edit files and run commands in this folder under each CLI\'s own safety mode.'},
  {id: 'full', label: 'Full access', means: 'Nothing is blocked. Agents can change anything on this computer.'},
];

/**
 * The team of the open workstream, above the team pill: the orchestrator, the workers, QA, each a provider and a
 * model, and what the team may do on this computer. Every change is saved at once.
 */
export function TeamEditor({anchor, team, providers, onChange, onClose}: {
  anchor: Rect; team: Team; providers: Provider[]; onChange: (team: TeamChoice) => void; onClose: () => void;
}) {
  const styles = useStyles();
  const [openSelect, setOpenSelect] = useState<string | null>(null);
  const choice = teamChoice(team);
  const connected = providers.filter(provider => provider.signedIn);
  const update = (next: Partial<TeamChoice>) => onChange({...choice, ...next});
  const providerOptions: Option[] = providers.map(provider => ({id: provider.id, label: provider.agent,
    disabled: !provider.signedIn, note: provider.signedIn ? undefined : 'not connected'}));
  const modelOptions = (seat: Seat): Option[] => {
    const models = providers.find(provider => provider.id === seat.provider)?.models ?? [];
    return models.length ? models.map(model => ({id: model.id, label: model.label})) : [{id: seat.model, label: seat.model || 'Default'}];
  };
  const firstSeat = (): Seat => (connected[0] ? seatOn(connected[0]) : choice.orchestrator);
  /** QA on another provider than the orchestrator's when one is connected: a second opinion. */
  const qaSeat = (): Seat => {
    const other = connected.find(provider => provider.id !== choice.orchestrator.provider);
    return other ? seatOn(other) : firstSeat();
  };

  const row = (key: string, label: string, seat: Seat, set: (seat: Seat) => void, remove?: () => void) => {
    const open = openSelect?.startsWith(`${key}:`) ?? false;
    const toggle = (part: string) => (value: boolean) => setOpenSelect(value ? `${key}:${part}` : null);
    return <View key={key} style={[styles.row, open && styles.rowOpen]}>
      <Avatar provider={seat.provider} size={20} />
      <Text selectable={false} numberOfLines={1} style={styles.role}>{label}</Text>
      <Select label={`${label} provider`} value={seat.provider} options={providerOptions} open={openSelect === `${key}:provider`} onOpen={toggle('provider')}
        onChange={id => { const provider = providers.find(item => item.id === id); if (provider) set(seatOn(provider)); }} />
      <Select label={`${label} model`} value={seat.model} options={modelOptions(seat)} open={openSelect === `${key}:model`} onOpen={toggle('model')}
        onChange={model => set({...seat, model})} />
      <View style={styles.remove}>{remove && <IconButton icon="close" label={`Remove ${label}`} size={14} onPress={remove} style={styles.removeButton} />}</View>
    </View>;
  };

  const access = ACCESS.find(item => item.id === choice.access) ?? ACCESS[1];
  return <Popover anchor={anchor} above width={430} offset={10} label="Team" onClose={onClose} style={styles.panel}>
    {row('orchestrator', 'Orchestrator', choice.orchestrator, seat => update({orchestrator: seat}))}
    {choice.workers.map((seat, index) => row(`worker-${index}`, `Worker ${index + 1}`, seat,
      next => update({workers: choice.workers.map((item, at) => (at === index ? next : item))}),
      choice.workers.length > 1 ? () => update({workers: choice.workers.filter((_, at) => at !== index)}) : undefined))}
    {choice.workers.length < MAX_WORKERS && <View style={styles.add}>
      <Button label="Add worker" icon="plus" quiet onPress={() => update({workers: [...choice.workers, choice.workers[choice.workers.length - 1] ?? firstSeat()]})} />
    </View>}
    <View style={styles.rule} />
    <View style={styles.qa}>
      <Toggle label="QA checks workers' results" value={!!choice.qa} onChange={on => update({qa: on ? qaSeat() : null})} />
    </View>
    {choice.qa && row('qa', 'QA', choice.qa, seat => update({qa: seat}))}
    <View style={styles.rule} />
    <Text selectable={false} style={styles.heading}>Access</Text>
    <View accessibilityRole="radiogroup" accessibilityLabel="Access" style={styles.segments}>
      {ACCESS.map(item => <Pressable key={item.id} accessibilityRole="radio" accessibilityLabel={item.label} accessibilityState={{checked: item.id === choice.access}}
        onPress={() => update({access: item.id})} style={[styles.segment, item.id === choice.access && styles.segmentOn]}>
        <Text selectable={false} style={[styles.segmentText, item.id === choice.access && styles.segmentTextOn]}>{item.label}</Text>
      </Pressable>)}
    </View>
    <Text style={styles.means}>{access.means}</Text>
  </Popover>;
}

const useStyles = themed(colors => StyleSheet.create({
  panel: {paddingHorizontal: 12, paddingVertical: 12, backgroundColor: colors.raised, borderColor: colors.inputBorder},
  row: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 34, zIndex: 0},
  rowOpen: {zIndex: 10},
  role: {width: 86, fontSize: 13, fontWeight: '500', color: colors.text},
  remove: {width: 24, alignItems: 'center'},
  removeButton: {width: 22, height: 22},
  add: {flexDirection: 'row', marginLeft: 20, marginTop: 2},
  rule: {height: StyleSheet.hairlineWidth, backgroundColor: colors.hairline, marginVertical: 10},
  qa: {paddingVertical: 4},
  heading: {fontSize: 13, fontWeight: '500', color: colors.text, marginBottom: 8},
  segments: {flexDirection: 'row', backgroundColor: colors.fill, borderRadius: 8, padding: 2},
  segment: {flex: 1, height: 26, alignItems: 'center', justifyContent: 'center', borderRadius: 6},
  segmentOn: {backgroundColor: colors.raised, shadowColor: colors.shadow, shadowOpacity: 0.08, shadowRadius: 2, shadowOffset: {width: 0, height: 1}},
  segmentText: {fontSize: 12.5, color: colors.secondary},
  segmentTextOn: {color: colors.text, fontWeight: '500'},
  means: {fontSize: 12, lineHeight: 17, color: colors.muted, marginTop: 8},
  select: {flex: 1, minWidth: 0},
  selectButton: {flexDirection: 'row', alignItems: 'center', gap: 4, height: 26, paddingHorizontal: 8, borderRadius: 6, backgroundColor: colors.fill},
  selectText: {flex: 1, fontSize: 12.5, color: colors.text},
  options: {position: 'absolute', top: 29, left: 0, minWidth: '100%', width: 190, backgroundColor: colors.menu, borderRadius: 8, paddingVertical: 4,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.menuBorder,
    shadowColor: colors.shadow, shadowOpacity: 0.14, shadowRadius: 14, shadowOffset: {width: 0, height: 6}},
  option: {flexDirection: 'row', alignItems: 'center', gap: 6, height: 26, paddingHorizontal: 8, marginHorizontal: 4, borderRadius: 5},
  optionText: {flexShrink: 1, fontSize: 12.5, color: colors.text},
  note: {flex: 1, fontSize: 11, color: colors.faint},
}));
