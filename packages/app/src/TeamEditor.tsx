import React, {memo, useCallback, useMemo, useRef, useState} from 'react';
import {ScrollView, StyleSheet, Text, View, type StyleProp, type ViewStyle} from 'react-native';
import {Avatar} from './Avatar';
import {themed, useTheme} from './theme';
import {Button, Hoverable, IconButton, Segmented, Toggle} from './controls';
import {noFocusRing} from './host';
import {Icon} from './Icon';
import {PopoverSheet, measure, type Rect} from './Menu';
import {Portal, useViewport} from './Portal';
import type {Auto, Provider, ProviderId, Seat, Team, TeamChoice} from './protocol';
import {ACCESS, MOST_WORKERS, SPEEDS, effortLabel, effortsOf, preferredEffort, resolvedModel, seatOn, teamChoice} from './team';

type Option = {id: string; label: string; disabled?: boolean; note?: string};

/** How tall a row of a dropdown's list is, and how tall the list gets before it scrolls. */
const OPTION = 28;
const LIST = 224;

/** Option menu rendered inside its own Portal layer so hovering options never churns the host portal stack. */
const SelectMenuBody = memo(function SelectMenuBody({anchor, width, above, label, value, options, onSelect, onClose}: {
  anchor: Rect; width: number; above: boolean; label: string; value: string; options: Option[];
  onSelect: (id: string) => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <PopoverSheet anchor={anchor} above={above} width={width} offset={4} label={label} onClose={onClose} style={styles.options}>
    <ScrollView {...noFocusRing} style={styles.optionsScroll} keyboardShouldPersistTaps="handled">
      {options.map(option => <Hoverable key={option.id} accessibilityRole="menuitem" accessibilityLabel={option.note ? `${option.label}, ${option.note}` : option.label}
        accessibilityState={{disabled: option.disabled, selected: option.id === value}} disabled={option.disabled}
        onPress={() => { onClose(); onSelect(option.id); }}
        style={({hovered, pressed}) => [styles.option, hovered && !option.disabled && {backgroundColor: colors.menuField}, pressed && !option.disabled && {opacity: 0.75}]}>
        <Text selectable={false} numberOfLines={1} style={[styles.optionText, option.disabled && {color: colors.faint}]}>{option.label}</Text>
        {option.note ? <Text selectable={false} numberOfLines={1} style={styles.note}>{option.note}</Text> : null}
        <View style={styles.chosen}>{option.id === value ? <Icon name="check" color={colors.text} size={13} stroke={2} /> : null}</View>
      </Hoverable>)}
    </ScrollView>
  </PopoverSheet>;
});

/**
 * A compact dropdown: its value with a chevron, and its options as a menu of its own under it, or over it when the
 * window has no room under. A click outside the menu or Escape closes the menu and leaves what it is in open.
 */
const Select = memo(function Select({label, value, options, onChange, style, menu = 176}: {
  label: string; value: string; options: Option[]; onChange: (id: string) => void;
  style?: StyleProp<ViewStyle>;
  /** How wide the menu is, when it is wider than the dropdown. */
  menu?: number;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const viewport = useViewport();
  const box = useRef<View>(null);
  /** Where the dropdown is in the window, while its menu is open. */
  const [anchor, setAnchor] = useState<Rect | null>(null);
  const close = useCallback(() => setAnchor(null), []);
  const current = options.find(option => option.id === value);
  const height = Math.min(options.length * OPTION, LIST) + 10;
  return <View ref={box} collapsable={false} style={[styles.select, style]}>
    <Hoverable accessibilityRole="button" accessibilityLabel={`${label}: ${current?.label ?? value}`} accessibilityState={{expanded: !!anchor}}
      onPress={() => { measure(box).then(setAnchor); }}
      style={({hovered, pressed}) => [styles.selectButton, (anchor || hovered) && {backgroundColor: colors.menuSelected}, pressed && {opacity: 0.75}]}>
      <Text selectable={false} numberOfLines={1} style={styles.selectText}>{current?.label ?? value}</Text>
      <Icon name="chevronDown" color={colors.secondary} size={12} stroke={2} />
    </Hoverable>
    {anchor && <Portal><SelectMenuBody anchor={anchor} width={Math.max(anchor.width, menu)}
      above={(anchor.y - viewport.offsetY) + anchor.height + 4 + height > viewport.height - 8}
      label={label} value={value} options={options} onSelect={onChange} onClose={close} /></Portal>}
  </View>;
});

const SeatRow = memo(function SeatRow({label, seat, providers, providerOptions, onSet, onRemove}: {
  label: string; seat: Seat; providers: Provider[]; providerOptions: Option[];
  onSet: (seat: Seat) => void; onRemove?: () => void;
}) {
  const styles = useStyles();
  const activeModel = resolvedModel(seat, providers)?.id ?? seat.model;
  const efforts = useMemo(() => effortsOf(seat, providers), [seat, providers]);
  const activeEffort = efforts.includes(seat.effort) ? seat.effort : preferredEffort(efforts);
  const modelOptions = useMemo<Option[]>(() => {
    const models = providers.find(provider => provider.id === seat.provider)?.models ?? [];
    return models.length ? models.map(model => ({id: model.id, label: model.label})) : [{id: seat.model, label: seat.model || 'Unavailable'}];
  }, [providers, seat.provider, seat.model]);
  const effortOptions = useMemo<Option[]>(() => efforts.map(effort => ({id: effort, label: effortLabel(effort)})), [efforts]);
  const onProvider = useCallback((id: string) => {
    const provider = providers.find(item => item.id === id);
    if (provider) onSet(seatOn(provider));
  }, [providers, onSet]);
  /** A seat on another model keeps its effort when that model takes it too, else chooses a concrete default effort. */
  const onModel = useCallback((model: string) => {
    const next = {...seat, model};
    const nextEfforts = effortsOf(next, providers);
    onSet(nextEfforts.includes(seat.effort) ? next : {...next, effort: preferredEffort(nextEfforts)});
  }, [seat, providers, onSet]);
  const onEffort = useCallback((effort: string) => {
    onSet({...seat, model: activeModel, effort});
  }, [seat, activeModel, onSet]);
  return <View style={styles.row}>
    <Avatar provider={seat.provider} size={20} />
    <Text selectable={false} numberOfLines={1} style={styles.role}>{label}</Text>
    <Select label={`${label} provider`} value={seat.provider} options={providerOptions} onChange={onProvider} style={styles.provider} />
    <Select label={`${label} model`} value={activeModel} options={modelOptions} onChange={onModel} menu={220} />
    {efforts.length
      ? <Select label={`${label} effort`} value={activeEffort} options={effortOptions} onChange={onEffort} style={styles.effort} />
      : <View style={styles.effort} />}
    <View style={styles.remove}>{onRemove && <IconButton icon="close" label={`Remove ${label}`} size={14} onPress={onRemove} style={styles.removeButton} />}</View>
  </View>;
});

const MODES: {id: 'auto' | 'custom'; label: string}[] = [{id: 'auto', label: 'Auto'}, {id: 'custom', label: 'Custom'}];
/** What the person chooses a CLI for on an automatic team, with the role of the agents that have it. */
const ROLES = [{id: 'lead', role: 'lead', label: 'Lead'}, {id: 'workers', role: 'worker', label: 'Workers'}, {id: 'reviewer', role: 'reviewer', label: 'Reviewer'}] as const;

type TeamEditorProps = {
  anchor: Rect; team: Team; providers: Provider[]; onChange: (team: TeamChoice) => void; onClose: () => void;
};

function TeamEditorBody({anchor, team, providers, onChange, onClose}: TeamEditorProps) {
  const styles = useStyles();
  const choice = useMemo(() => teamChoice(team), [team]);
  const connected = useMemo(() => providers.filter(provider => provider.signedIn), [providers]);
  const update = useCallback((next: Partial<TeamChoice>) => onChange({...choice, ...next}), [choice, onChange]);
  const providerOptions = useMemo<Option[]>(() => providers.map(provider => ({
    id: provider.id,
    label: provider.agent,
    disabled: !provider.signedIn,
    note: provider.signedIn ? undefined : 'not connected',
  })), [providers]);
  const firstSeat = (): Seat => (connected[0] ? seatOn(connected[0]) : choice.lead);
  /** The reviewer on another provider than the lead's when one is connected: a second opinion. */
  const reviewerSeat = (): Seat => {
    const other = connected.find(provider => provider.id !== choice.lead.provider);
    return other ? seatOn(other) : firstSeat();
  };

  const auto = choice.auto;
  const setAuto = (next: Partial<Auto>) => auto && update({auto: {...auto, ...next}});

  return <PopoverSheet anchor={anchor} above width={560} offset={10} label="Team" onClose={onClose} style={styles.panel}>
    <Segmented label="Team" value={auto ? 'auto' : 'custom'} options={MODES} style={styles.mode}
      onChange={mode => update({auto: mode === 'auto' ? {lead: null, workers: null, reviewer: null, speed: 'balanced'} : null})} />
    {auto ? <>
      {ROLES.map(({id, role, label}) => {
        const agent = team.agents.find(item => item.role === role);
        return agent && <View key={id} style={styles.row}>
          <Avatar provider={agent.provider} size={20} />
          <Text selectable={false} numberOfLines={1} style={styles.role}>{label}</Text>
          <Select label={`${label} provider`} value={agent.provider} options={providerOptions} onChange={provider => setAuto({[id]: provider as ProviderId})} style={styles.provider} />
          <Text selectable={false} numberOfLines={1} style={styles.model}>{resolvedModel(agent, providers)?.label ?? ''}</Text>
        </View>;
      })}
      <View style={styles.rule} />
      <Text selectable={false} style={styles.heading}>Speed</Text>
      <Segmented label="Speed" value={auto.speed} options={SPEEDS} onChange={speed => setAuto({speed})} />
    </> : <>
      <SeatRow label="Lead" seat={choice.lead} providers={providers} providerOptions={providerOptions}
        onSet={seat => update({lead: seat})} />
      {choice.workers.map((seat, index) => <SeatRow key={`worker-${index}`} label={`Worker ${index + 1}`} seat={seat}
        providers={providers} providerOptions={providerOptions}
        onSet={next => update({workers: choice.workers.map((item, at) => (at === index ? next : item))})}
        onRemove={choice.workers.length > 1 ? () => update({workers: choice.workers.filter((_, at) => at !== index)}) : undefined} />)}
      {/* At the most workers a team can have the button stays, dimmed, so the rows under it keep their place. */}
      <View style={styles.add}>
        <Button label="Add worker" icon="plus" quiet disabled={choice.workers.length >= MOST_WORKERS}
          accessibilityLabel={choice.workers.length >= MOST_WORKERS ? `Add worker. A team has at most ${MOST_WORKERS}` : 'Add worker'}
          onPress={() => update({workers: [...choice.workers, choice.workers[choice.workers.length - 1] ?? firstSeat()]})} />
      </View>
      <View style={styles.rule} />
      <View style={styles.reviewer}>
        <Toggle label="A reviewer checks workers' results" value={!!choice.reviewer} onChange={on => update({reviewer: on ? reviewerSeat() : null})} />
      </View>
      {choice.reviewer && <SeatRow label="Reviewer" seat={choice.reviewer} providers={providers} providerOptions={providerOptions}
        onSet={seat => update({reviewer: seat})} />}
    </>}
    <View style={styles.rule} />
    <Text selectable={false} style={styles.heading}>Access</Text>
    <Segmented label="Access" value={choice.access} options={ACCESS} onChange={access => update({access})} />
  </PopoverSheet>;
}

/**
 * The team of the open workstream, above the team pill, and what it may do on this computer. On **Auto** the person
 * chooses only which of their connected CLIs leads, works and reviews, and how fast the team works: the engine
 * chooses each model, which is named beside its CLI. On **Custom** they choose the lead, the workers and the
 * reviewer, each a provider, a model and an effort. Every change is saved at once.
 */
export const TeamEditor = memo(function TeamEditor(props: TeamEditorProps) {
  return <Portal><TeamEditorBody {...props} /></Portal>;
});

const useStyles = themed(colors => StyleSheet.create({
  panel: {paddingHorizontal: 12, paddingVertical: 12, backgroundColor: colors.raised, borderColor: colors.inputBorder},
  row: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 34},
  role: {width: 86, fontSize: 13, fontWeight: '500', color: colors.text},
  mode: {marginBottom: 8},
  model: {flex: 1, minWidth: 0, marginLeft: 4, fontSize: 13, color: colors.muted},
  remove: {width: 24, alignItems: 'center'},
  removeButton: {width: 22, height: 22},
  add: {flexDirection: 'row', marginLeft: 20, marginTop: 2},
  rule: {height: StyleSheet.hairlineWidth, backgroundColor: colors.hairline, marginVertical: 10},
  reviewer: {paddingVertical: 4},
  heading: {fontSize: 13, fontWeight: '500', color: colors.text, marginBottom: 8},
  select: {flex: 1, minWidth: 0},
  provider: {flex: 0, width: 116},
  effort: {flex: 0, width: 104},
  selectButton: {flexDirection: 'row', alignItems: 'center', gap: 4, height: 26, paddingHorizontal: 8, borderRadius: 6, backgroundColor: colors.fill},
  selectText: {flex: 1, fontSize: 12.5, color: colors.text},
  options: {paddingVertical: 5, borderRadius: 10},
  optionsScroll: {maxHeight: LIST},
  option: {flexDirection: 'row', alignItems: 'center', gap: 8, height: OPTION, paddingLeft: 9, paddingRight: 7, marginHorizontal: 5, borderRadius: 6},
  optionText: {flexShrink: 1, fontSize: 13, color: colors.text},
  note: {flexShrink: 1, fontSize: 11.5, color: colors.faint},
  // The check's place is kept in every row and pushed to the right edge, so the names line up and the check does
  // not sit against its name.
  chosen: {flexGrow: 1, minWidth: 14, alignItems: 'flex-end'},
}));
