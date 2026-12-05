import React, {useState} from 'react';
import {Pressable, StyleSheet, Text, View, type StyleProp, type ViewStyle} from 'react-native';
import {Avatar} from './Avatar';
import {themed, useTheme} from './theme';
import {Button, Hoverable, IconButton, Segmented, Toggle} from './controls';
import {useEscape} from './escape';
import {Icon} from './Icon';
import {Popover, type Rect} from './Menu';
import type {Provider, Seat, Team, TeamChoice} from './protocol';
import {ACCESS, DEFAULT, effortLabel, effortsOf, seatOn, teamChoice} from './team';

type Option = {id: string; label: string; disabled?: boolean; note?: string};

/** A compact dropdown: its value with a chevron, and the options under it when pressed. */
function Select({label, value, options, open, onOpen, onChange, style, menu}: {
  label: string; value: string; options: Option[]; open: boolean; onOpen: (open: boolean) => void; onChange: (id: string) => void;
  style?: StyleProp<ViewStyle>;
  /** How wide the list under it is, when not the usual. */
  menu?: number;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const current = options.find(option => option.id === value);
  // Escape closes the open list before it closes what the list is in.
  useEscape(() => onOpen(false), open);
  return <View style={[styles.select, style]}>
    <Pressable accessibilityRole="button" accessibilityLabel={`${label}: ${current?.label ?? value}`} accessibilityState={{expanded: open}}
      onPress={() => onOpen(!open)} style={[styles.selectButton, open && {backgroundColor: colors.menuSelected}]}>
      <Text selectable={false} numberOfLines={1} style={styles.selectText}>{current?.label ?? value}</Text>
      <Icon name="chevronDown" color={colors.secondary} size={12} stroke={2} />
    </Pressable>
    {open && <View accessibilityRole="menu" accessibilityLabel={label} style={[styles.options, menu ? {width: menu} : null]}>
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


/**
 * The team of the open workstream, above the team pill: the orchestrator, the workers, QA, each a provider, a model
 * and an effort, and what the team may do on this computer. Every change is saved at once. `most` is how many
 * workers Settings lets a team have.
 */
export function TeamEditor({anchor, team, providers, most, onChange, onClose}: {
  anchor: Rect; team: Team; providers: Provider[]; most: number; onChange: (team: TeamChoice) => void; onClose: () => void;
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
  const effortOptions = (seat: Seat): Option[] => [DEFAULT, ...effortsOf(seat, providers)].map(effort => ({id: effort, label: effortLabel(effort)}));
  /** A seat on another model keeps its effort when that model takes it too. */
  const onModel = (seat: Seat, model: string): Seat => {
    const next = {...seat, model};
    return effortsOf(next, providers).includes(seat.effort) ? next : {...next, effort: DEFAULT};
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
        onChange={id => { const provider = providers.find(item => item.id === id); if (provider) set(seatOn(provider)); }} style={styles.provider} />
      <Select label={`${label} model`} value={seat.model} options={modelOptions(seat)} open={openSelect === `${key}:model`} onOpen={toggle('model')}
        onChange={model => set(onModel(seat, model))} />
      {/* A model with no effort to choose, as Antigravity's, whose efforts are models of their own, leaves the place empty. */}
      {effortsOf(seat, providers).length
        ? <Select label={`${label} effort`} value={effortsOf(seat, providers).includes(seat.effort) ? seat.effort : DEFAULT} options={effortOptions(seat)}
          open={openSelect === `${key}:effort`} onOpen={toggle('effort')} onChange={effort => set({...seat, effort})} style={styles.effort} menu={136} />
        : <View style={styles.effort} />}
      <View style={styles.remove}>{remove && <IconButton icon="close" label={`Remove ${label}`} size={14} onPress={remove} style={styles.removeButton} />}</View>
    </View>;
  };

  return <Popover anchor={anchor} above width={560} offset={10} label="Team" onClose={onClose} style={styles.panel}>
    {row('orchestrator', 'Orchestrator', choice.orchestrator, seat => update({orchestrator: seat}))}
    {choice.workers.map((seat, index) => row(`worker-${index}`, `Worker ${index + 1}`, seat,
      next => update({workers: choice.workers.map((item, at) => (at === index ? next : item))}),
      choice.workers.length > 1 ? () => update({workers: choice.workers.filter((_, at) => at !== index)}) : undefined))}
    {/* At the most workers Settings allows the button stays, dimmed, so the rows under it keep their place. */}
    <View style={styles.add}>
      <Button label="Add worker" icon="plus" quiet disabled={choice.workers.length >= most}
        accessibilityLabel={choice.workers.length >= most ? `Add worker. Settings allows a team ${most}` : 'Add worker'}
        onPress={() => update({workers: [...choice.workers, choice.workers[choice.workers.length - 1] ?? firstSeat()]})} />
    </View>
    <View style={styles.rule} />
    <View style={styles.qa}>
      <Toggle label="QA checks workers' results" value={!!choice.qa} onChange={on => update({qa: on ? qaSeat() : null})} />
    </View>
    {choice.qa && row('qa', 'QA', choice.qa, seat => update({qa: seat}))}
    <View style={styles.rule} />
    <Text selectable={false} style={styles.heading}>Access</Text>
    <Segmented label="Access" value={choice.access} options={ACCESS} onChange={access => update({access})} />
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
  select: {flex: 1, minWidth: 0},
  provider: {flex: 0, width: 116},
  effort: {flex: 0, width: 104},
  selectButton: {flexDirection: 'row', alignItems: 'center', gap: 4, height: 26, paddingHorizontal: 8, borderRadius: 6, backgroundColor: colors.fill},
  selectText: {flex: 1, fontSize: 12.5, color: colors.text},
  options: {position: 'absolute', top: 29, left: 0, minWidth: '100%', width: 190, backgroundColor: colors.menu, borderRadius: 8, paddingVertical: 4,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.menuBorder,
    shadowColor: colors.shadow, shadowOpacity: 0.14, shadowRadius: 14, shadowOffset: {width: 0, height: 6}},
  option: {flexDirection: 'row', alignItems: 'center', gap: 6, height: 26, paddingHorizontal: 8, marginHorizontal: 4, borderRadius: 5},
  optionText: {flexShrink: 1, fontSize: 12.5, color: colors.text},
  note: {flex: 1, fontSize: 11, color: colors.faint},
}));
