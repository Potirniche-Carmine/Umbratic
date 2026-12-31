/** A searchable model, effort, and Fast picker screen for the iPhone app. */
import React, {memo, useState} from 'react';
import {Pressable, ScrollView, StyleSheet, Text, TextInput, View} from 'react-native';
import {Icon} from '../Icon';
import type {Model, Provider, Seat} from '../protocol';
import {ProviderMark} from '../ProviderMark';
import {DEFAULT, effortLabel, modelLabel, modelsMatching, pickModel, resolvedModel} from '../team';
import {themed, useTheme} from '../theme';
import {useBack} from './Stack';
import {modelEffortOptions} from './teamHelpers';
import {Bar, GlyphButton, Heading, Row, TARGET} from './ui';

export type ModelAction = {label: string; danger?: boolean; onPress: () => void};

export type ModelSelectProps = {
  title: string;
  providers: Provider[];
  /** Current seat. */
  value: Seat | null;
  /** Resolved seat for highlighting the active model. */
  current?: Seat | null;
  /** True when editing multiple seats that do not agree on one model. */
  unset?: boolean;
  /** Show effort and Fast controls for the selected model. */
  tuning?: boolean;
  /** Optional extra actions at the bottom (such as Remove worker, Off, or Open task). */
  actions?: ModelAction[];
  onPick: (seat: Seat) => void;
};

export const ModelSelectScreen = memo(function ModelSelectScreen({
  title, providers, value, current, unset = false, tuning = true, actions, onPick,
}: ModelSelectProps) {
  const {colors} = useTheme(); const styles = useStyles();
  const goBack = useBack();
  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState<Seat | null>(value ?? current ?? null);
  const [picked, setPicked] = useState(false);

  const isUnset = unset && !picked;
  const groups = modelsMatching(providers, query);
  const activeSeat = isUnset ? null : (selected ?? current ?? null);
  const activeModel = activeSeat ? resolvedModel(activeSeat, providers) : undefined;
  const tuningState = tuning && !isUnset && selected && activeModel && (activeModel.efforts.length > 0 || activeModel.fast)
    ? {seat: selected, model: activeModel}
    : null;

  const commit = (next: Seat) => {
    setPicked(true);
    setSelected(next);
    onPick(next);
  };

  const selectModel = (provider: Provider, model: Model) => {
    const next = pickModel(selected ?? current ?? null, provider.id, model);
    if (!tuning) {
      onPick(next);
      goBack();
      return;
    }
    commit(next);
  };

  const isChosen = (providerId: Provider['id'], model: Model) => {
    if (isUnset || selected === null) return false;
    return selected.provider === providerId && (selected.model === model.id || activeModel?.id === model.id);
  };

  return <View style={styles.screen}>
    <Bar back title={title} right={tuning ? <Pressable accessibilityRole="button" accessibilityLabel="Done" onPress={goBack}
      style={({pressed}) => [styles.done, pressed && styles.pressed]}>
      <Text style={styles.doneLabel}>Done</Text>
    </Pressable> : null} />
    <View style={styles.searchWrap}>
      <Icon name="search" size={16} color={colors.muted} />
      <TextInput value={query} onChangeText={setQuery} placeholder="Search models" placeholderTextColor={colors.placeholder}
        autoCapitalize="none" autoCorrect={false} returnKeyType="search" accessibilityLabel="Search models"
        style={styles.searchField} />
      {query ? <GlyphButton name="close" label="Clear search" size={14} color={colors.muted} onPress={() => setQuery('')} /> : null}
    </View>
    <ScrollView contentContainerStyle={styles.list} keyboardShouldPersistTaps="handled">
      {tuningState ? <View style={styles.tuning}>
        {tuningState.model.efforts.length ? <ScrollView horizontal showsHorizontalScrollIndicator={false} contentContainerStyle={styles.chips}>
          {modelEffortOptions(tuningState.model.efforts).map(effort => {
            const on = tuningState.seat.effort === effort || (!tuningState.seat.effort && effort === DEFAULT);
            return <Pressable key={effort} accessibilityRole="button" accessibilityState={{selected: on}}
              onPress={() => commit({...tuningState.seat, effort})}
              style={({pressed}) => [styles.chip, on ? {backgroundColor: colors.ink} : {backgroundColor: colors.fill}, pressed && styles.pressed]}>
              <Text style={[styles.chipLabel, {color: on ? colors.onInk : colors.text}]}>{effortLabel(effort)}</Text>
            </Pressable>;
          })}
        </ScrollView> : null}
        {tuningState.model.fast ? <Pressable accessibilityRole="switch" accessibilityState={{checked: tuningState.seat.fast}}
          onPress={() => commit({...tuningState.seat, fast: !tuningState.seat.fast})}
          style={({pressed}) => [styles.fastRow, tuningState.seat.fast && {backgroundColor: colors.fill}, pressed && styles.pressed]}>
          <Icon name="zap" size={16} color={tuningState.seat.fast ? colors.text : colors.muted} />
          <Text style={[styles.fastLabel, styles.grow]}>Fast</Text>
          {tuningState.seat.fast ? <Icon name="check" size={17} color={colors.text} /> : null}
        </Pressable> : null}
      </View> : null}

      {groups.map(({provider, models}) => <View key={provider.id}>
        <View style={styles.groupHead}>
          <ProviderMark provider={provider.id} size={15} color={colors.muted} />
          <Text accessibilityRole="header" style={styles.groupTitle}>{provider.name}</Text>
        </View>
        {models.map(model => {
          const checked = isChosen(provider.id, model);
          const label = modelLabel(model);
          return <Row key={`${provider.id}/${model.id}`} label={`${provider.name} ${label}`} onPress={() => selectModel(provider, model)}>
            <Text numberOfLines={1} style={[styles.name, styles.grow]}>{label}</Text>
            {model.local ? <Text style={styles.tag}>Local</Text> : null}
            {checked ? <Icon name="check" size={18} color={colors.text} /> : null}
          </Row>;
        })}
      </View>)}

      {!groups.length ? <Text style={styles.empty}>No models found</Text> : null}

      {actions?.length ? <View style={styles.actions}>
        <Heading text="Actions" />
        <View style={styles.group}>
          {actions.map((action, index) => <Pressable key={action.label} accessibilityRole="button"
            onPress={() => { action.onPress(); goBack(); }}
            style={({pressed}) => [styles.actionRow, index > 0 && styles.rule, pressed && styles.rowPressed]}>
            <Text style={[styles.name, action.danger && {color: colors.danger}]}>{action.label}</Text>
          </Pressable>)}
        </View>
      </View> : null}
    </ScrollView>
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  screen: {flex: 1, backgroundColor: colors.bg},
  done: {minHeight: TARGET, justifyContent: 'center', paddingHorizontal: 12},
  doneLabel: {fontSize: 17, fontWeight: '600', color: colors.text},
  pressed: {opacity: 0.55},
  rowPressed: {backgroundColor: colors.fill},
  searchWrap: {flexDirection: 'row', alignItems: 'center', gap: 8, marginHorizontal: 16, marginTop: 10, marginBottom: 6,
    paddingLeft: 12, paddingRight: 4, minHeight: 40, borderRadius: 12, backgroundColor: colors.fill},
  searchField: {flex: 1, fontSize: 16, color: colors.text, paddingVertical: 8},
  list: {paddingBottom: 32},
  tuning: {paddingHorizontal: 16, paddingTop: 8, paddingBottom: 4, gap: 8, borderBottomWidth: StyleSheet.hairlineWidth, borderBottomColor: colors.hairline},
  chips: {gap: 6, paddingVertical: 2},
  chip: {minHeight: 34, justifyContent: 'center', paddingHorizontal: 12, borderRadius: 17},
  chipLabel: {fontSize: 14, fontWeight: '600'},
  fastRow: {minHeight: 42, flexDirection: 'row', alignItems: 'center', gap: 8, paddingHorizontal: 10, borderRadius: 10, marginBottom: 6},
  fastLabel: {fontSize: 16, color: colors.text},
  groupHead: {flexDirection: 'row', alignItems: 'center', gap: 7, paddingHorizontal: 16, paddingTop: 18, paddingBottom: 4},
  groupTitle: {fontSize: 13, fontWeight: '600', color: colors.muted},
  name: {fontSize: 17, color: colors.text},
  grow: {flex: 1},
  tag: {fontSize: 12, color: colors.muted, paddingHorizontal: 7, paddingVertical: 2, borderRadius: 6, backgroundColor: colors.tag, overflow: 'hidden'},
  empty: {fontSize: 15, color: colors.muted, textAlign: 'center', paddingVertical: 32},
  actions: {marginTop: 12},
  group: {marginHorizontal: 16, borderRadius: 12, backgroundColor: colors.panel, overflow: 'hidden'},
  actionRow: {minHeight: 48, justifyContent: 'center', paddingHorizontal: 16},
  rule: {borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: colors.hairline},
}));
