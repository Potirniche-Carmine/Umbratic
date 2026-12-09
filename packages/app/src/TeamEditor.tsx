import React, {memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode, type RefObject} from 'react';
import {Animated, ScrollView, StyleSheet, Text, View, type GestureResponderEvent, type LayoutChangeEvent, type StyleProp, type ViewStyle} from 'react-native';
import {Avatar} from './Avatar';
import {themed, useTheme} from './theme';
import {Button, Hoverable, IconButton, Segmented, Toggle} from './controls';
import {noFocusRing} from './host';
import {Icon} from './Icon';
import {PopoverSheet, measure, type Rect} from './Menu';
import {EASE_OUT, useReducedMotion} from './motion';
import {Portal, useViewport} from './Portal';
import type {Auto, Provider, ProviderId, Seat, Team, TeamChoice, TeamMode} from './protocol';
import {teamEditorCapabilities} from './settings';
import {ACCESS, MOST_WORKERS, SPEEDS, effortLabel, effortsOf, modelLabel, preferredEffort, resolvedModel, seatOn, seatOnModel, teamChoice, teamMode} from './team';

type Option = {id: string; label: string; disabled?: boolean; note?: string};

/** How tall a row of a dropdown's list is, and how tall the list gets before it scrolls. */
const OPTION = 28;
const LIST = 224;
/** Fixed height of every seat row in the team editor, used for smooth accordion transitions. */
const ROW_HEIGHT = 34;
/** Shared minimum height of the Auto/Custom body so switching between Auto and default Custom has zero layout shift. */
const MIN_MODE_HEIGHT = 188;

/** Keeps Portal children stable across prop updates so editing a team never re-renders the root PortalHost. */
class PropsStore<T> {
  current: T;
  private listeners = new Set<() => void>();
  constructor(initial: T) {
    this.current = initial;
  }
  get = (): T => this.current;
  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };
  set(next: T) {
    this.current = next;
    this.listeners.forEach(listener => listener());
  }
}

/**
 * Accordion wrapper for a fixed-height seat row (`0 <-> 34px`): glides height, opacity, and a subtle vertical nudge
 * together on one JS-driven clock (safe on Windows Paper) so rows enter and exit without teleporting the popover or
 * flashing freshly rasterized SVGs.
 */
function CollapsibleRow({open, enterFromZero, onCollapsed, children}: {
  open: boolean;
  enterFromZero: boolean;
  onCollapsed?: () => void;
  children: ReactNode;
}) {
  const reduce = useReducedMotion();
  const initial = open && (!enterFromZero || reduce) ? 1 : 0;
  const progress = useRef(new Animated.Value(initial)).current;
  const [rendered, setRendered] = useState(open || initial > 0);
  const onCollapsedRef = useRef(onCollapsed);
  onCollapsedRef.current = onCollapsed;

  if (open && !rendered) setRendered(true);

  useEffect(() => {
    if (reduce) {
      progress.setValue(open ? 1 : 0);
      if (!open) {
        setRendered(false);
        onCollapsedRef.current?.();
      }
      return;
    }
    const anim = Animated.timing(progress, {
      toValue: open ? 1 : 0,
      duration: open ? 180 : 150,
      easing: EASE_OUT,
      useNativeDriver: false,
    });
    anim.start(({finished}) => {
      if (finished && !open) {
        setRendered(false);
        onCollapsedRef.current?.();
      }
    });
    return () => anim.stop();
  }, [open, reduce, progress]);

  if (!rendered) return null;
  const height = progress.interpolate({inputRange: [0, 1], outputRange: [0, ROW_HEIGHT]});
  const translateY = reduce ? 0 : progress.interpolate({inputRange: [0, 1], outputRange: [-4, 0]});
  const opacity = progress.interpolate({inputRange: [0, 0.25, 1], outputRange: [0, 0.2, 1], extrapolate: 'clamp'});
  return <Animated.View pointerEvents={open ? 'auto' : 'none'} style={{height, opacity, overflow: 'hidden'}}>
    <Animated.View style={reduce ? undefined : {transform: [{translateY}]}}>
      {children}
    </Animated.View>
  </Animated.View>;
}

/** Smoothly glides container height and crossfades content when switching between Auto, Custom, and Direct modes. */
function AnimatedModeBody({mode, children}: {mode: TeamMode; children: ReactNode}) {
  const reduce = useReducedMotion();
  const minHeight = mode === 'direct' ? ROW_HEIGHT : MIN_MODE_HEIGHT;
  const minHeightRef = useRef(minHeight);
  minHeightRef.current = minHeight;
  const prevMode = useRef(mode);
  const measuredHeight = useRef(minHeight);
  const liveHeight = useRef(minHeight);
  const heightAnim = useRef(new Animated.Value(minHeight)).current;
  const opacityAnim = useRef(new Animated.Value(1)).current;
  const [animating, setAnimating] = useState(false);
  const animatingRef = useRef(false);
  const animHandle = useRef<Animated.CompositeAnimation | null>(null);

  useEffect(() => {
    const id = heightAnim.addListener(({value}) => { liveHeight.current = value; });
    return () => {
      heightAnim.removeListener(id);
      animHandle.current?.stop();
    };
  }, [heightAnim]);

  useLayoutEffect(() => {
    if (prevMode.current === mode) return;
    prevMode.current = mode;
    if (reduce) {
      animHandle.current?.stop();
      animatingRef.current = false;
      setAnimating(false);
      opacityAnim.setValue(1);
      return;
    }
    const start = Math.max(ROW_HEIGHT, animatingRef.current ? liveHeight.current : measuredHeight.current);
    animHandle.current?.stop();
    heightAnim.setValue(start);
    liveHeight.current = start;
    animatingRef.current = true;
    setAnimating(true);
    opacityAnim.setValue(0.15);
    Animated.timing(opacityAnim, {toValue: 1, duration: 140, easing: EASE_OUT, useNativeDriver: false}).start();
  }, [mode, reduce, heightAnim, opacityAnim]);

  const onInnerLayout = useCallback((event: LayoutChangeEvent) => {
    const next = Math.max(minHeightRef.current, Math.round(event.nativeEvent.layout.height));
    measuredHeight.current = next;
    if (!animatingRef.current) return;
    animHandle.current?.stop();
    if (Math.abs(liveHeight.current - next) < 2) {
      animatingRef.current = false;
      setAnimating(false);
      return;
    }
    const move = Animated.timing(heightAnim, {
      toValue: next,
      duration: 180,
      easing: EASE_OUT,
      useNativeDriver: false,
    });
    animHandle.current = move;
    move.start(({finished}) => {
      if (finished && animHandle.current === move) {
        animatingRef.current = false;
        setAnimating(false);
      }
    });
  }, [heightAnim]);

  return <Animated.View style={animating ? {height: heightAnim, overflow: 'hidden'} : {minHeight}}>
    <Animated.View
      style={[
        stylesStatic.modeInner,
        {minHeight, justifyContent: mode === 'direct' ? 'flex-start' : 'space-between'},
        {opacity: opacityAnim},
      ]}
      onLayout={onInnerLayout}>
      {children}
    </Animated.View>
  </Animated.View>;
}

const stylesStatic = StyleSheet.create({
  modeInner: {},
});

/** Option menu rendered inside its own Portal layer so hovering options never churns the host portal stack. */
const SelectMenuBody = memo(function SelectMenuBody({anchor, width, above, label, value, options, panelRef, onSelect, onClose, onCloseOuter}: {
  anchor: Rect; width: number; above: boolean; label: string; value: string; options: Option[];
  panelRef?: RefObject<View | null>;
  onSelect: (id: string) => void; onClose: () => void; onCloseOuter?: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const scrollable = options.length * OPTION > LIST;
  const onBackdropPress = useCallback((event: GestureResponderEvent) => {
    onClose();
    if (!onCloseOuter || !panelRef?.current) return;
    const native = event.nativeEvent as {pageX?: number; pageY?: number; clientX?: number; clientY?: number};
    const px = Number.isFinite(native.pageX) ? native.pageX! : native.clientX;
    const py = Number.isFinite(native.pageY) ? native.pageY! : native.clientY;
    if (px === undefined || py === undefined || !Number.isFinite(px) || !Number.isFinite(py)) return;
    measure(panelRef).then(rect => {
      if (rect.width <= 0 || rect.height <= 0) return;
      const inside = px >= rect.x && px <= rect.x + rect.width && py >= rect.y && py <= rect.y + rect.height;
      if (!inside) onCloseOuter();
    });
  }, [onClose, onCloseOuter, panelRef]);
  const rows = options.map(option => <Hoverable key={option.id} accessibilityRole="menuitem" accessibilityLabel={option.note ? `${option.label}, ${option.note}` : option.label}
    accessibilityState={{disabled: option.disabled, selected: option.id === value}} disabled={option.disabled}
    onPress={() => { onClose(); onSelect(option.id); }}
    style={({hovered, pressed}) => [styles.option, hovered && !option.disabled && {backgroundColor: colors.menuField}, pressed && !option.disabled && {opacity: 0.75}]}>
    <View style={styles.optionCopy}>
      <Text selectable={false} numberOfLines={1} style={[styles.optionText, option.disabled && {color: colors.faint}]}>{option.label}</Text>
      {option.note ? <Text selectable={false} numberOfLines={1} style={styles.note}>{option.note}</Text> : null}
    </View>
    <View style={styles.chosen}>{option.id === value ? <Icon name="check" color={colors.text} size={13} stroke={2} /> : null}</View>
  </Hoverable>);
  return <PopoverSheet anchor={anchor} above={above} width={width} offset={4} label={label} onClose={onClose} onBackdropPress={onBackdropPress} style={styles.options}>
    {scrollable
      ? <ScrollView {...noFocusRing} showsVerticalScrollIndicator={false} style={styles.optionsScroll} keyboardShouldPersistTaps="handled">{rows}</ScrollView>
      : <View>{rows}</View>}
  </PopoverSheet>;
});

/**
 * A compact dropdown: its value with a chevron, and its options as a menu of its own under it, or over it when the
 * window has no room under. Clicking inside the parent panel closes just the dropdown; clicking outside both closes both.
 */
const Select = memo(function Select({label, value, options, onChange, disabled, style, menu = 176, compact = false, panelRef, onCloseOuter}: {
  label: string; value: string; options: Option[]; onChange: (id: string) => void;
  disabled?: boolean;
  style?: StyleProp<ViewStyle>;
  /** How wide the menu is, when it is wider than the dropdown. */
  menu?: number;
  /** Hug the selected label instead of stretching to fill a fixed column. */
  compact?: boolean;
  panelRef?: RefObject<View | null>;
  onCloseOuter?: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const viewport = useViewport();
  const box = useRef<View>(null);
  /** Where the dropdown is in the window, while its menu is open. */
  const [anchor, setAnchor] = useState<Rect | null>(null);
  const close = useCallback(() => setAnchor(null), []);
  useEffect(() => { if (disabled) setAnchor(null); }, [disabled]);
  const current = options.find(option => option.id === value);
  const height = Math.min(options.length * OPTION, LIST) + 10;
  return <View ref={box} collapsable={false} style={[compact ? styles.selectCompact : styles.select, style]}>
    <Hoverable accessibilityRole="button" accessibilityLabel={`${label}: ${current?.label ?? value}`}
      accessibilityState={{expanded: !!anchor, disabled: !!disabled}} disabled={disabled}
      onPress={() => { if (!disabled) measure(box).then(setAnchor); }}
      style={({hovered, pressed}) => [styles.selectButton, !disabled && (anchor || hovered) && {backgroundColor: colors.menuSelected}, pressed && !disabled && {opacity: 0.75}, disabled && styles.disabled]}>
      <Text selectable={false} numberOfLines={1} style={compact ? styles.selectTextCompact : styles.selectText}>{current?.label ?? value}</Text>
      <Icon name="chevronDown" color={colors.secondary} size={12} stroke={2} />
    </Hoverable>
    {anchor && !disabled && <Portal><SelectMenuBody anchor={anchor} width={Math.max(anchor.width, menu)}
      above={anchor.y + anchor.height + 4 + height > viewport.height - 8}
      label={label} value={value} options={options} panelRef={panelRef} onSelect={onChange} onClose={close} onCloseOuter={onCloseOuter} /></Portal>}
  </View>;
});

const SeatRow = memo(function SeatRow({label, seat, providers, providerOptions, providerMenu, removable, disabled, index, panelRef, onCloseOuter, onSet, onSetIndex, onRemoveIndex}: {
  label: string; seat: Seat; providers: Provider[]; providerOptions: Option[]; providerMenu: number;
  removable?: boolean; disabled?: boolean; index?: number;
  panelRef?: RefObject<View | null>; onCloseOuter?: () => void;
  onSet?: (seat: Seat) => void;
  onSetIndex?: (index: number, seat: Seat) => void;
  onRemoveIndex?: (index: number) => void;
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
  const commit = useCallback((next: Seat) => {
    if (onSetIndex && index !== undefined) onSetIndex(index, next);
    else onSet?.(next);
  }, [onSet, onSetIndex, index]);
  const onProvider = useCallback((id: string) => {
    const provider = providers.find(item => item.id === id);
    if (provider) commit(seatOn(provider));
  }, [providers, commit]);
  const onModel = useCallback((model: string) => {
    commit(seatOnModel(seat, seat.provider, model, providers));
  }, [seat, providers, commit]);
  const onEffort = useCallback((effort: string) => {
    commit({...seat, model: activeModel, effort});
  }, [seat, activeModel, commit]);
  const onRemove = useCallback(() => {
    if (index !== undefined) onRemoveIndex?.(index);
  }, [onRemoveIndex, index]);
  return <View style={styles.row}>
    <Avatar provider={seat.provider} size={20} />
    <Text selectable={false} numberOfLines={1} style={styles.role}>{label}</Text>
    <Select label={`${label} provider`} value={seat.provider} options={providerOptions} menu={providerMenu} disabled={disabled} panelRef={panelRef} onCloseOuter={onCloseOuter} onChange={onProvider} style={styles.provider} />
    <Select label={`${label} model`} value={activeModel} options={modelOptions} disabled={disabled} panelRef={panelRef} onCloseOuter={onCloseOuter} onChange={onModel} menu={220} />
    {efforts.length
      ? <Select label={`${label} effort`} value={activeEffort} options={effortOptions} disabled={disabled} panelRef={panelRef} onCloseOuter={onCloseOuter} onChange={onEffort} style={styles.effort} />
      : <View style={styles.effort} />}
    <View style={styles.remove}>{removable && <IconButton icon="close" label={`Remove ${label}`} size={14} disabled={disabled} onPress={onRemove} style={styles.removeButton} />}</View>
  </View>;
});

/**
 * The one agent of a Direct workstream: every model of every connected CLI at once, a row to a CLI, and under them the
 * efforts the chosen model takes. A click chooses, with no menu to open first.
 */
const DirectPicker = memo(function DirectPicker({seat, providers, disabled, onSet}: {
  seat: Seat; providers: Provider[]; disabled?: boolean; onSet: (seat: Seat) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const activeModel = resolvedModel(seat, providers)?.id ?? seat.model;
  const efforts = useMemo(() => effortsOf(seat, providers), [seat, providers]);
  const activeEffort = efforts.includes(seat.effort) ? seat.effort : preferredEffort(efforts);
  const effortOptions = useMemo(() => efforts.map(effort => ({id: effort, label: effortLabel(effort)})), [efforts]);
  return <View>
    {providers.filter(provider => provider.signedIn && provider.models.length > 0).map(provider => (
      <View key={provider.id} style={styles.pickRow}>
        <View style={styles.pickWho}>
          <Avatar provider={provider.id} size={20} />
          <Text selectable={false} numberOfLines={1} style={styles.role}>{provider.agent}</Text>
        </View>
        <View accessibilityRole="radiogroup" accessibilityLabel={`${provider.agent} models`} style={styles.picks}>
          {provider.models.map(model => {
            const chosen = provider.id === seat.provider && model.id === activeModel;
            return <Hoverable key={model.id} accessibilityRole="radio" accessibilityLabel={`${provider.agent} ${modelLabel(model)}`}
              accessibilityState={{checked: chosen, disabled: !!disabled}} disabled={disabled}
              onPress={() => { if (!chosen) onSet(seatOnModel(seat, provider.id, model.id, providers)); }}
              style={({hovered, pressed}) => [
                styles.pick,
                chosen ? {backgroundColor: colors.menuSelected} : hovered && !disabled && {backgroundColor: colors.fill},
                pressed && !disabled && {opacity: 0.75},
                disabled && styles.disabled,
              ]}>
              <Text selectable={false} numberOfLines={1} style={[styles.pickText, chosen && styles.pickTextOn]}>{modelLabel(model)}</Text>
            </Hoverable>;
          })}
        </View>
      </View>
    ))}
    {efforts.length > 0 ? <>
      <View style={styles.rule} />
      <Text selectable={false} style={styles.heading}>Effort</Text>
      <Segmented label="Effort" value={activeEffort} options={effortOptions} disabled={disabled} onChange={effort => onSet({...seat, model: activeModel, effort})} />
    </> : null}
  </View>;
});

const MODES: {id: TeamMode; label: string}[] = [{id: 'auto', label: 'Auto'}, {id: 'custom', label: 'Custom'}, {id: 'direct', label: 'Direct'}];
/** What the person chooses a CLI for on an automatic team, with the role of the agents that have it. */
const ROLES = [{id: 'lead', role: 'lead', label: 'Lead'}, {id: 'workers', role: 'worker', label: 'Workers'}, {id: 'reviewer', role: 'reviewer', label: 'Reviewer'}] as const;

type TeamEditorProps = {
  anchor: Rect; team: Team; providers: Provider[]; working?: boolean; error?: string | null;
  expert?: boolean;
  onChange: (team: TeamChoice) => void; onClose: () => void;
};

type WorkerRowItem = {
  id: number;
  seat: Seat;
  label: string;
  activeIndex: number;
  fresh: boolean;
  exiting: boolean;
};

function TeamEditorBody({anchor, team, providers, working = false, error, expert = false, onChange, onClose}: TeamEditorProps) {
  const styles = useStyles();
  const panelRef = useRef<View>(null);
  const choice = useMemo(() => teamChoice(team), [team]);
  const mode: TeamMode = teamMode(team);
  const choiceRef = useRef(choice);
  choiceRef.current = choice;
  const workingRef = useRef(working);
  workingRef.current = working;
  const lastAuto = useRef<Auto>(choice.auto ?? {lead: null, workers: null, reviewer: null, speed: 'balanced'});
  if (choice.auto) lastAuto.current = choice.auto;
  const update = useCallback((next: Partial<TeamChoice>) => {
    if (workingRef.current) return;
    const merged: TeamChoice = {...choiceRef.current, ...next};
    choiceRef.current = merged;
    if (merged.auto) lastAuto.current = merged.auto;
    onChange(merged);
  }, [onChange]);
  const connected = useMemo(() => providers.filter(provider => provider.signedIn), [providers]);
  const providerOptions = useMemo<Option[]>(() => providers.map(provider => ({
    id: provider.id,
    label: provider.agent,
    disabled: !provider.signedIn,
    note: provider.signedIn ? undefined : 'not connected',
  })), [providers]);
  const providerMenu = useMemo(() => (providerOptions.some(option => option.note) ? 216 : 156), [providerOptions]);
  const firstSeat = (): Seat => (connected[0] ? seatOn(connected[0]) : choiceRef.current.lead);
  /** The reviewer on another provider than the lead's when one is connected: a second opinion. */
  const reviewerSeat = (): Seat => {
    const other = connected.find(provider => provider.id !== choiceRef.current.lead.provider);
    return other ? seatOn(other) : firstSeat();
  };

  // Track stable worker row keys and exiting rows so adding or removing workers glides smoothly without remounting
  // sibling rows or flashing their avatars.
  const nextRowId = useRef(1);
  const prevMode = useRef<TeamMode>(mode);
  const [workerRows, setWorkerRows] = useState<WorkerRowItem[]>(() => (
    mode !== 'custom' ? [] : choice.workers.map((seat, index) => ({
      id: nextRowId.current++,
      seat,
      label: `Worker ${index + 1}`,
      activeIndex: index,
      fresh: false,
      exiting: false,
    }))
  ));

  useLayoutEffect(() => {
    if (mode !== 'custom') {
      prevMode.current = mode;
      setWorkerRows(rows => (rows.length ? [] : rows));
      return;
    }
    const enteringCustom = prevMode.current !== 'custom';
    prevMode.current = 'custom';
    setWorkerRows(prev => {
      if (enteringCustom) {
        return choice.workers.map((seat, index) => ({
          id: nextRowId.current++,
          seat,
          label: `Worker ${index + 1}`,
          activeIndex: index,
          fresh: false,
          exiting: false,
        }));
      }
      const next: WorkerRowItem[] = [];
      let cursor = 0;
      for (const row of prev) {
        if (row.exiting) {
          next.push(row);
          continue;
        }
        if (cursor < choice.workers.length) {
          const seat = choice.workers[cursor];
          const label = `Worker ${cursor + 1}`;
          next.push(row.seat === seat && row.label === label && row.activeIndex === cursor
            ? row
            : {...row, seat, label, activeIndex: cursor});
          cursor++;
        } else {
          next.push({...row, exiting: true, activeIndex: -1});
        }
      }
      while (cursor < choice.workers.length) {
        next.push({
          id: nextRowId.current++,
          seat: choice.workers[cursor],
          label: `Worker ${cursor + 1}`,
          activeIndex: cursor,
          fresh: true,
          exiting: false,
        });
        cursor++;
      }
      return next;
    });
  }, [mode, choice.workers]);

  // Keep the last reviewer seat while the reviewer row collapses out, and avoid animating the row in on initial open.
  const lastReviewer = useRef<Seat | null>(choice.reviewer);
  if (choice.reviewer) lastReviewer.current = choice.reviewer;
  const reviewerFresh = useRef(false);

  const onSetLead = useCallback((seat: Seat) => update({lead: seat}), [update]);
  const onSetReviewer = useCallback((seat: Seat) => update({reviewer: seat}), [update]);
  const onSetWorker = useCallback((index: number, next: Seat) => {
    const current = choiceRef.current.workers;
    update({workers: current.map((item, at) => (at === index ? next : item))});
  }, [update]);
  const onRemoveWorker = useCallback((index: number) => {
    if (workingRef.current) return;
    const current = choiceRef.current.workers;
    if (current.length <= 1) return;
    setWorkerRows(prev => {
      let seen = 0;
      return prev.map(row => {
        if (row.exiting) return row;
        if (seen++ === index) return {...row, exiting: true, activeIndex: -1};
        return row;
      });
    });
    update({workers: current.filter((_, at) => at !== index)});
  }, [update]);
  const dropWorkerRow = useCallback((id: number) => {
    setWorkerRows(prev => prev.filter(row => row.id !== id));
  }, []);

  const auto = choice.auto;
  const setAuto = useCallback((next: Partial<Auto>) => {
    const current = choiceRef.current.auto;
    if (!current) return;
    update({auto: {...current, ...next}});
  }, [update]);
  const {showModeSwitch, showAccess} = teamEditorCapabilities(expert, team);
  const autoBody = auto ? <>
    <View>
      {ROLES.map(({id, role, label}) => {
        const agent = team.agents.find(item => item.role === role);
        return agent && <View key={id} style={styles.row}>
          <Avatar provider={agent.provider} size={20} />
          <Text selectable={false} numberOfLines={1} style={styles.role}>{label}</Text>
          <Select compact label={`${label} provider`} value={agent.provider} options={providerOptions} menu={providerMenu} disabled={working} panelRef={panelRef} onCloseOuter={onClose} onChange={provider => setAuto({[id]: provider as ProviderId})} />
          <Text selectable={false} numberOfLines={1} style={styles.model}>{resolvedModel(agent, providers)?.label ?? ''}</Text>
        </View>;
      })}
    </View>
    <View>
      <View style={styles.rule} />
      <Text selectable={false} style={styles.heading}>Speed</Text>
      <Segmented label="Speed" value={auto.speed} options={SPEEDS} disabled={working} onChange={speed => setAuto({speed})} />
    </View>
  </> : null;

  return <PopoverSheet anchor={anchor} above width={560} offset={10} label="Team" onClose={onClose} style={styles.panel}>
    <View ref={panelRef} collapsable={false}>
    {showModeSwitch ? <>
      <Segmented label="Team" value={mode} options={MODES} disabled={working} style={styles.mode}
        onChange={next => {
          if (next === mode) return;
          reviewerFresh.current = false;
          if (next === 'auto') update({mode: 'auto', auto: lastAuto.current});
          else if (next === 'custom') update({mode: 'custom', auto: null});
          else update({mode: 'direct', auto: null});
        }} />
      <AnimatedModeBody mode={mode}>
        {mode === 'auto' ? autoBody : mode === 'direct' ? (
          <DirectPicker seat={choice.lead} providers={providers} disabled={working} onSet={onSetLead} />
        ) : <>
          <View>
            <SeatRow label="Lead" seat={choice.lead} providers={providers} providerOptions={providerOptions} providerMenu={providerMenu} disabled={working} panelRef={panelRef} onCloseOuter={onClose} onSet={onSetLead} />
            {workerRows.map(row => (
              <CollapsibleRow key={row.id} open={!row.exiting} enterFromZero={row.fresh} onCollapsed={() => dropWorkerRow(row.id)}>
                <SeatRow label={row.label} seat={row.seat} providers={providers} providerOptions={providerOptions} providerMenu={providerMenu}
                  disabled={working} index={row.activeIndex} removable={!row.exiting && choice.workers.length > 1}
                  panelRef={panelRef} onCloseOuter={onClose}
                  onSetIndex={onSetWorker} onRemoveIndex={onRemoveWorker} />
              </CollapsibleRow>
            ))}
            {/* At the most workers a team can have the button stays, dimmed, so the rows under it keep their place. */}
            <View style={styles.add}>
              <Button label="Add worker" icon="plus" quiet disabled={working || choice.workers.length >= MOST_WORKERS}
                accessibilityLabel={choice.workers.length >= MOST_WORKERS ? `Add worker. A team has at most ${MOST_WORKERS}` : 'Add worker'}
                onPress={() => update({workers: [...choiceRef.current.workers, choiceRef.current.workers[choiceRef.current.workers.length - 1] ?? firstSeat()]})} />
            </View>
          </View>
          <View>
            <View style={styles.rule} />
            <View style={styles.reviewer}>
              <Toggle label="A reviewer checks workers' results" value={!!choice.reviewer} disabled={working} onChange={on => {
                reviewerFresh.current = true;
                update({reviewer: on ? reviewerSeat() : null});
              }} />
            </View>
            {lastReviewer.current && <CollapsibleRow open={!!choice.reviewer} enterFromZero={reviewerFresh.current}>
              <SeatRow label="Reviewer" seat={choice.reviewer ?? lastReviewer.current} providers={providers} providerOptions={providerOptions} providerMenu={providerMenu} disabled={working} panelRef={panelRef} onCloseOuter={onClose} onSet={onSetReviewer} />
            </CollapsibleRow>}
          </View>
        </>}
      </AnimatedModeBody>
    </> : autoBody}
    {showAccess ? <>
      <View style={styles.rule} />
      <Text selectable={false} style={styles.heading}>Access</Text>
      <Segmented label="Access" value={choice.access} options={ACCESS} disabled={working} onChange={access => update({access})} />
    </> : null}
    {working ? <Text selectable={false} style={styles.locked}>Available once the team finishes.</Text> : null}
    {error ? <Text accessibilityRole="alert" numberOfLines={2} style={styles.error}>{error}</Text> : null}
    </View>
  </PopoverSheet>;
}

function TeamEditorPortal({store}: {store: PropsStore<TeamEditorProps>}) {
  const props = useSyncExternalStore(store.subscribe, store.get);
  return <TeamEditorBody {...props} />;
}

/**
 * The team of the open workstream, above the team pill, and what it may do on this computer. On **Auto** the person
 * chooses only which of their connected CLIs leads, works and reviews, and how fast the team works: the engine
 * chooses each model, which is named beside its CLI. On **Custom** they choose the lead, the workers and the
 * reviewer, each a provider, a model and an effort. On **Direct** a single agent answers directly without workers
 * or a reviewer. Every change is saved at once when nobody is working.
 */
export const TeamEditor = memo(function TeamEditor(props: TeamEditorProps) {
  const store = useRef<PropsStore<TeamEditorProps> | null>(null);
  if (!store.current) store.current = new PropsStore(props);
  useLayoutEffect(() => { store.current!.set(props); }, [props]);
  const node = useMemo(() => <TeamEditorPortal store={store.current!} />, []);
  return <Portal>{node}</Portal>;
});

const useStyles = themed(colors => StyleSheet.create({
  panel: {paddingHorizontal: 12, paddingVertical: 12, backgroundColor: colors.raised, borderColor: colors.inputBorder},
  row: {flexDirection: 'row', alignItems: 'center', gap: 8, height: ROW_HEIGHT},
  role: {width: 86, fontSize: 13, fontWeight: '500', color: colors.text},
  // A CLI's models wrap under one another beside its name, which stays level with the first of them.
  pickRow: {flexDirection: 'row', alignItems: 'flex-start', gap: 8, minHeight: ROW_HEIGHT, paddingVertical: 4},
  pickWho: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 26},
  picks: {flex: 1, minWidth: 0, flexDirection: 'row', flexWrap: 'wrap', gap: 4},
  pick: {height: 26, paddingHorizontal: 9, borderRadius: 6, justifyContent: 'center'},
  pickText: {fontSize: 12.5, color: colors.secondary},
  pickTextOn: {color: colors.text, fontWeight: '500'},
  mode: {marginBottom: 8},
  model: {flex: 1, minWidth: 0, fontSize: 13, color: colors.muted},
  remove: {width: 24, alignItems: 'center'},
  removeButton: {width: 22, height: 22},
  add: {flexDirection: 'row', marginLeft: 20, marginTop: 2},
  rule: {height: StyleSheet.hairlineWidth, backgroundColor: colors.hairline, marginVertical: 10},
  reviewer: {paddingVertical: 4},
  heading: {fontSize: 13, fontWeight: '500', color: colors.text, marginBottom: 8},
  select: {flex: 1, minWidth: 0},
  selectCompact: {flex: 0, minWidth: 0},
  provider: {flex: 0, width: 116},
  effort: {flex: 0, width: 104},
  selectButton: {flexDirection: 'row', alignItems: 'center', gap: 4, height: 26, paddingHorizontal: 8, borderRadius: 6, backgroundColor: colors.fill},
  selectText: {flex: 1, fontSize: 12.5, color: colors.text},
  selectTextCompact: {flexShrink: 1, fontSize: 12.5, color: colors.text},
  disabled: {opacity: 0.45},
  locked: {marginTop: 8, fontSize: 12, color: colors.muted},
  error: {marginTop: 8, fontSize: 12, color: colors.danger},
  options: {paddingVertical: 5, borderRadius: 10},
  optionsScroll: {maxHeight: LIST},
  option: {flexDirection: 'row', alignItems: 'center', gap: 8, height: OPTION, paddingLeft: 10, paddingRight: 8, marginHorizontal: 5, borderRadius: 6},
  optionCopy: {flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 6},
  optionText: {flexShrink: 1, fontSize: 13, color: colors.text},
  note: {flexShrink: 1, fontSize: 11.5, color: colors.faint},
  chosen: {width: 16, flexShrink: 0, alignItems: 'flex-end'},
}));
