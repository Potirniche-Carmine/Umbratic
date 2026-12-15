import React, {memo, useRef} from 'react';
import {ScrollView, StyleSheet, Text, View, type StyleProp, type ViewStyle} from 'react-native';
import {CircleFill} from './Avatar';
import {Hoverable} from './controls';
import {noFocusRing} from './host';
import {Icon} from './Icon';
import {measure, MenuRow, MenuRule, Popover, type Rect} from './Menu';
import {useViewport} from './Portal';
import {ProviderMark} from './ProviderMark';
import type {Model, Provider, Seat} from './protocol';
import {DEFAULT, effortLabel, modelLabel, pickModel} from './team';
import {themed, useTheme} from './theme';

export type PickerAction = {label: string; danger?: boolean; onPress: () => void};

const WIDTH = 300;
const MAX_HEIGHT = 460;
/** A menu row, as Menu draws it. */
const ACTION_HEIGHT = 29;

/** The small round ⇄ at the bottom-right of a face, or beside a group's name: it opens the model picker there. */
export const SwapBadge = memo(function SwapBadge({label, ring, size = 16, style, onOpen}: {
  label: string; ring: string; size?: number; style?: StyleProp<ViewStyle>; onOpen: (anchor: Rect) => void;
}) {
  const {colors} = useTheme();
  const ref = useRef<View>(null);
  return <Hoverable ref={ref} accessibilityRole="button" accessibilityLabel={label} hitSlop={4} collapsable={false}
    onPress={() => { measure(ref).then(onOpen); }} style={({pressed}) => [style, pressed && {opacity: 0.7}]}>
    {({hovered}) => <CircleFill size={size + 4} fill={ring}>
      <CircleFill size={size} fill={hovered ? colors.menuSelected : colors.menuField}>
        <Icon name="swap" color={hovered ? colors.text : colors.secondary} size={Math.round(size * 0.6)} stroke={2.2} />
      </CircleFill>
    </CircleFill>}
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
 * The models of every signed-in CLI, with Auto first when `auto`: a pick applies at once. Under the model that is on,
 * its efforts and Fast. `actions` are rows at the foot, such as Remove or Off. With `unset` nothing is checked: seats
 * that differ, or a reviewer that is off; `value` is then only where a model's effort comes from.
 */
export const ModelPicker = memo(function ModelPicker({anchor, label, providers, value, auto, unset, actions, onPick, onClose}: {
  anchor: Rect; label: string; providers: Provider[]; value: Seat | null; auto?: boolean; unset?: boolean; actions?: PickerAction[];
  onPick: (seat: Seat | null) => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const signedIn = providers.filter(provider => provider.signedIn && provider.models.length);
  const close = (action: () => void) => () => { onClose(); action(); };
  // It opens below the badge, or above it when there is more room there, and scrolls within what the window has.
  const viewport = useViewport();
  const below = viewport.height - (anchor.y + anchor.height) - 6 - 8;
  const roomAbove = anchor.y - 6 - 8;
  const above = below < 360 && roomAbove > below;
  const maxHeight = Math.min(MAX_HEIGHT, above ? roomAbove : below) - (actions?.length ? actions.length * ACTION_HEIGHT + 9 : 0);
  return <Popover anchor={anchor} width={WIDTH} offset={6} above={above} label={label} onClose={onClose} style={styles.panel}>
    <ScrollView {...noFocusRing} style={{maxHeight}} contentContainerStyle={styles.list} keyboardShouldPersistTaps="handled">
      {auto ? <MenuRow label="Auto" selected={!unset && !value} right={!unset && !value ? <Icon name="check" color={colors.text} size={14} /> : null}
        onPress={close(() => { if (unset || value) onPick(null); })} /> : null}
      {signedIn.map((provider, index) => <View key={provider.id}>
        {auto || index > 0 ? <MenuRule /> : null}
        <View style={styles.section}>
          <ProviderMark provider={provider.id} size={12} />
          <Text selectable={false} style={styles.sectionTitle}>{provider.name}</Text>
        </View>
        {provider.models.map(model => {
          const on = !unset && !!value && value.provider === provider.id && value.model === model.id;
          return <View key={model.id}>
            <MenuRow label={modelLabel(model)} selected={on} right={on ? <Icon name="check" color={colors.text} size={14} /> : null}
              onPress={() => { if (!on) onPick(pickModel(value, provider.id, model)); }} />
            {on && value ? <Tuning seat={value} model={model} onPick={onPick} /> : null}
          </View>;
        })}
      </View>)}
    </ScrollView>
    {actions?.length ? <View style={styles.foot}>
      {actions.map(action => <MenuRow key={action.label} label={action.label} danger={action.danger} onPress={close(action.onPress)} />)}
    </View> : null}
  </Popover>;
});

const useStyles = themed(colors => StyleSheet.create({
  panel: {paddingVertical: 0, overflow: 'hidden'},
  list: {paddingVertical: 8},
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
