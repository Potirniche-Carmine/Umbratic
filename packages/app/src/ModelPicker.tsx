import React, {memo, useRef, useState} from 'react';
import {ScrollView, StyleSheet, Text, TextInput, View, type StyleProp, type ViewStyle} from 'react-native';
import {CircleFill} from './Avatar';
import {Hoverable} from './controls';
import {macos, noFocusRing, useCursorOver, windows} from './host';
import {Icon} from './Icon';
import {measure, MenuRow, MenuRule, Popover, type Rect} from './Menu';
import {useViewport} from './Portal';
import {ProviderMark} from './ProviderMark';
import type {Model, Provider, Seat} from './protocol';
import {autoMatches, DEFAULT, effortLabel, modelLabel, modelsMatching, pickModel} from './team';
import {themed, useTheme} from './theme';

export type PickerAction = {label: string; danger?: boolean; onPress: () => void};

const WIDTH = 300;
const MAX_HEIGHT = 460;
/** A menu row, as Menu draws it. */
const ACTION_HEIGHT = 29;
/** The search field and the space around it. */
const SEARCH_HEIGHT = 30 + 8 + 2;

/** The round ⇄ itself, drawn and nothing more: the face it sits on is what is pressed. */
export function SwapGlyph({ring, size, hovered}: {ring: string; size: number; hovered?: boolean}) {
  const {colors} = useTheme();
  return <CircleFill size={size + 4} fill={ring}>
    <CircleFill size={size} fill={hovered ? colors.menuSelected : colors.menuField} stroke={colors.hairline} strokeWidth={StyleSheet.hairlineWidth}>
      <Icon name="swap" color={hovered ? colors.text : colors.secondary} size={Math.max(8, Math.round(size * 0.72))} stroke={2} />
    </CircleFill>
  </CircleFill>;
}

/** The small round ⇄ at the bottom-right of a face, or beside a group's name: it opens the model picker there. */
export const SwapBadge = memo(function SwapBadge({label, ring, size = 16, style, onOpen}: {
  label: string; ring: string; size?: number; style?: StyleProp<ViewStyle>; onOpen: (anchor: Rect) => void;
}) {
  const ref = useRef<View>(null);
  return <Hoverable ref={ref} accessibilityRole="button" accessibilityLabel={label} hitSlop={4} collapsable={false}
    onPress={() => { measure(ref).then(onOpen); }} style={({pressed}) => [style, pressed && {opacity: 0.7}]}>
    {({hovered}) => <SwapGlyph ring={ring} size={size} hovered={hovered} />}
  </Hoverable>;
});

/** A small word that is on or off: an effort, or Fast. */
function Chip({label, on, onPress}: {label: string; on: boolean; onPress: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Hoverable accessibilityRole="radio" accessibilityLabel={label} accessibilityState={{checked: on}} onPress={onPress}
    style={({hovered, pressed}) => [styles.chip, on ? styles.chipOn : hovered && {backgroundColor: colors.menuField}, pressed && {opacity: 0.75}]}>
    <Text selectable={false} style={[styles.chipText, on && styles.chipTextOn]}>{label}</Text>
  </Hoverable>;
}

/** The effort and fast mode of the model that is chosen, under its row. */
function Tuning({seat, model, onPick}: {seat: Seat; model: Model; onPick: (seat: Seat) => void}) {
  const styles = useStyles();
  if (!model.efforts.length && !model.fast) return null;
  return <View style={styles.tuning}>
    {model.efforts.length ? [DEFAULT, ...model.efforts].map(effort => <Chip key={effort} label={effortLabel(effort)} on={seat.effort === effort}
      onPress={() => { if (seat.effort !== effort) onPick({...seat, effort}); }} />) : null}
    {model.fast ? <>
      {model.efforts.length ? <View style={styles.chipRule} /> : null}
      <Chip label="Fast" on={seat.fast} onPress={() => onPick({...seat, fast: !seat.fast})} />
    </> : null}
  </View>;
}

/**
 * The models of every signed-in CLI, with Auto first when `auto`, under a search field: a pick applies at once, Enter
 * takes the first model found. Under the model that is on, its efforts and Fast. `actions` are rows at the foot, such
 * as Remove or Off. With `unset` nothing is checked: seats that differ, or a reviewer that is off; `value` is then only
 * where a model's effort comes from.
 */
export const ModelPicker = memo(function ModelPicker({anchor, label, providers, value, auto, unset, actions, onPick, onClose}: {
  anchor: Rect; label: string; providers: Provider[]; value: Seat | null; auto?: boolean; unset?: boolean; actions?: PickerAction[];
  onPick: (seat: Seat | null) => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [query, setQuery] = useState('');
  // While searching, the list keeps the height it had before, so the field does not move as rows go.
  const [listHeight, setListHeight] = useState<number | null>(null);
  const fieldOver = useCursorOver('field');
  const searching = query.trim().length > 0;
  const found = modelsMatching(providers, query);
  const showAuto = !!auto && autoMatches(query);
  const close = (action: () => void) => () => { onClose(); action(); };
  const isOn = (provider: Provider['id'], model: Model) => !unset && !!value && value.provider === provider && value.model === model.id;
  const pickAuto = () => { if (unset || value) onPick(null); };
  // Enter takes the first row the search left, as it is shown: Auto, else the first model found.
  const submit = () => {
    if (!searching) return;
    const first = found[0];
    if (showAuto) close(pickAuto)();
    else if (first) {
      const model = first.models[0];
      onClose();
      if (!isOn(first.provider.id, model)) onPick(pickModel(value, first.provider.id, model));
    }
  };
  // It opens below the badge, or above it when there is more room there, and scrolls within what the window has.
  const viewport = useViewport();
  const below = viewport.height - (anchor.y + anchor.height) - 6 - 8;
  const roomAbove = anchor.y - 6 - 8;
  const above = below < 360 && roomAbove > below;
  const maxHeight = Math.max(80, Math.min(MAX_HEIGHT, above ? roomAbove : below) - SEARCH_HEIGHT - (actions?.length ? actions.length * ACTION_HEIGHT + 9 : 0));
  return <Popover anchor={anchor} width={WIDTH} offset={6} above={above} label={label} onClose={onClose} style={styles.panel}>
    <View {...fieldOver} style={styles.search}>
      <Icon name="search" color={colors.secondary} size={14} />
      <TextInput autoFocus {...noFocusRing} spellCheck={false} autoCorrect={false} autoCapitalize="none"
        value={query} onChangeText={setQuery} onSubmitEditing={submit} placeholder="Search models…" placeholderTextColor={colors.placeholder}
        selectionColor={windows ? undefined : colors.selection} accessibilityLabel="Search models" style={styles.searchInput} />
    </View>
    <ScrollView {...noFocusRing} style={[{maxHeight}, searching && listHeight !== null && {height: Math.min(listHeight, maxHeight)}]}
      contentContainerStyle={styles.list} keyboardShouldPersistTaps="handled"
      onLayout={event => { if (!searching) setListHeight(event.nativeEvent.layout.height); }}>
      {showAuto ? <MenuRow label="Auto" selected={!unset && !value} right={!unset && !value ? <Icon name="check" color={colors.text} size={14} /> : null}
        onPress={close(pickAuto)} /> : null}
      {found.map(({provider, models}, index) => <View key={provider.id}>
        {showAuto || index > 0 ? <MenuRule /> : null}
        <View style={styles.section}>
          <ProviderMark provider={provider.id} size={12} />
          <Text selectable={false} style={styles.sectionTitle}>{provider.name}</Text>
        </View>
        {models.map(model => {
          const on = isOn(provider.id, model);
          return <View key={model.id}>
            <MenuRow label={modelLabel(model)} selected={on} right={on ? <Icon name="check" color={colors.text} size={14} /> : null}
              onPress={() => { if (!on) onPick(pickModel(value, provider.id, model)); }} />
            {on && value ? <Tuning seat={value} model={model} onPick={onPick} /> : null}
          </View>;
        })}
      </View>)}
      {searching && !showAuto && !found.length ?<Text selectable={false} numberOfLines={2} style={styles.empty}>{`No models match “${query.trim()}”`}</Text> : null}
    </ScrollView>
    {actions?.length ? <View style={styles.foot}>
      {actions.map(action => <MenuRow key={action.label} label={action.label} danger={action.danger} onPress={close(action.onPress)} />)}
    </View> : null}
  </Popover>;
});

const useStyles = themed(colors => StyleSheet.create({
  panel: {paddingVertical: 0, overflow: 'hidden'},
  search: {flexDirection: 'row', alignItems: 'center', gap: 7, height: 30, marginHorizontal: 8, marginTop: 8, marginBottom: 2,
    borderRadius: 7, backgroundColor: colors.menuField, paddingHorizontal: 9},
  searchInput: {flex: 1, minWidth: 0, fontSize: 13.5, color: colors.text, height: macos ? 18 : 22, paddingVertical: 0, paddingHorizontal: 0,
    backgroundColor: 'transparent', borderWidth: 0},
  list: {paddingVertical: 6},
  empty: {fontSize: 12.5, color: colors.muted, paddingHorizontal: 14, paddingVertical: 10},
  foot: {paddingVertical: 4, borderTopWidth: StyleSheet.hairlineWidth, borderColor: colors.menuBorder},
  section: {flexDirection: 'row', alignItems: 'center', gap: 7, paddingHorizontal: 18, paddingTop: 4, paddingBottom: 4},
  sectionTitle: {fontSize: 11.5, fontWeight: '600', color: colors.muted},
  tuning: {flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 4, paddingLeft: 38, paddingRight: 14, paddingTop: 4, paddingBottom: 6},
  chip: {height: 22, paddingHorizontal: 8, borderRadius: 11, justifyContent: 'center'},
  chipOn: {backgroundColor: colors.menuSelected},
  chipText: {fontSize: 12, color: colors.secondary},
  // The same weight as the others: a chip that turns on keeps its width and its neighbours their places.
  chipTextOn: {color: colors.text},
  chipRule: {width: StyleSheet.hairlineWidth, height: 14, marginHorizontal: 3, backgroundColor: colors.menuBorder},
}));
