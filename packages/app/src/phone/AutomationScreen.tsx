/** Edits an automation on the phone: its title, prompt, schedule and who runs it. */
import React, {memo, useState} from 'react';
import {Pressable, ScrollView, StyleSheet, Text, TextInput, View} from 'react-native';
import type {AutomationChange} from '../AutomationDialog';
import type {Automation, Provider, Seat} from '../protocol';
import {DAY_LETTERS, DAYS, formSchedule, SCHEDULE_KINDS, scheduleForm, withDay, withWindow, type ScheduleForm} from '../schedules';
import {automationRunnerLabel} from '../team';
import {themed, useTheme} from '../theme';
import type {ModelSelectProps} from './ModelSelect';
import {useBack} from './Stack';
import {Bar, choose, Group, Heading, Line, TARGET, Toggle} from './ui';

/** A row whose value is typed at its end. */
function Field({label, value, onChange, placeholder, numeric}: {
  label: string; value: string; onChange: (text: string) => void; placeholder: string; numeric?: boolean;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View style={[styles.field, styles.rule]}>
    <Text style={styles.name}>{label}</Text>
    <TextInput value={value} onChangeText={onChange} placeholder={placeholder} placeholderTextColor={colors.placeholder} accessibilityLabel={label}
      keyboardType={numeric ? 'decimal-pad' : 'default'} autoCorrect={false} selectTextOnFocus returnKeyType="done" style={styles.typed} />
  </View>;
}

function When({form, onChange}: {form: ScheduleForm; onChange: (part: Partial<ScheduleForm>) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Group>
    <Line label="Repeats" value={SCHEDULE_KINDS.find(kind => kind.id === form.kind)?.label} first chevron
      onPress={() => choose('Repeats', SCHEDULE_KINDS.map(kind => ({label: kind.label, value: kind.id})), form.kind, kind => onChange({kind}))} />
    {form.kind === 'weekly' ? <View style={[styles.days, styles.rule]}>
      {DAYS.map((day, index) => {
        const on = form.days.includes(day);
        return <Pressable key={day} accessibilityRole="checkbox" accessibilityLabel={day} accessibilityState={{checked: on}} hitSlop={4}
          onPress={() => onChange(withDay(form, day))}
          style={({pressed}) => [styles.day, {backgroundColor: on ? colors.ink : colors.fill}, pressed && styles.pressed]}>
          <Text maxFontSizeMultiplier={1.2} style={[styles.dayText, {color: on ? colors.onInk : colors.secondary}]}>{DAY_LETTERS.at(index)}</Text>
        </Pressable>;
      })}
    </View> : null}
    {form.kind === 'once' ? <Field label="Day" value={form.date} onChange={date => onChange({date})} placeholder="Dec 19" /> : null}
    {form.kind === 'every'
      ? <Field label="Hours" value={form.hours} onChange={hours => onChange({hours})} placeholder="2" numeric />
      : <>
        <Field label={form.window ? 'From' : 'Time'} value={form.time} onChange={time => onChange({time})} placeholder="9:00 AM" />
        {form.window ? <Field label="To" value={form.until} onChange={until => onChange({until})} placeholder="10:00 AM" /> : null}
        <Toggle label="Between two times" value={form.window} onChange={() => onChange(withWindow(form))} />
      </>}
  </Group>;
}

export const AutomationScreen = memo(function AutomationScreen({automation, providers, connected, onSave, onPickModel}: {
  automation: Automation; providers: Provider[];
  /** Whether the computer can be reached now: a change is saved only then. */
  connected: boolean;
  onSave: (change: AutomationChange) => Promise<unknown>; onPickModel: (props: ModelSelectProps) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const goBack = useBack();
  const [title, setTitle] = useState(automation.title);
  const [prompt, setPrompt] = useState(automation.prompt);
  const [form, setForm] = useState<ScheduleForm>(() => scheduleForm(automation.schedule));
  const [model, setModel] = useState<Seat | null>(automation.model ?? null);
  const [busy, setBusy] = useState(false);
  const schedule = formSchedule(form);
  const wrong = typeof schedule === 'string' ? schedule : null;
  const ready = connected && !busy && !wrong && Boolean(title.trim()) && Boolean(prompt.trim());

  const save = () => {
    if (typeof schedule === 'string') return;
    setBusy(true);
    // What the computer answers when it refuses shows in the banner over every screen.
    void onSave({title: title.trim(), prompt: prompt.trim(), schedule, model}).then(() => goBack(), () => setBusy(false));
  };
  const pickRunner = () => choose('Runs with', [{label: 'Team', value: 'team'}, {label: 'One model…', value: 'model'}], model ? 'model' : 'team', runner => {
    if (runner === 'team') setModel(null);
    else onPickModel({title: 'Runs with', providers, value: model, onPick: setModel});
  });

  return <View style={styles.screen}>
    <Bar back title="Edit automation" right={<Pressable accessibilityRole="button" accessibilityState={{disabled: !ready}} disabled={!ready} onPress={save}
      style={({pressed}) => [styles.save, !ready && styles.dim, pressed && styles.pressed]}>
      <Text maxFontSizeMultiplier={1.4} style={styles.saveText}>Save</Text>
    </Pressable>} />
    <ScrollView contentContainerStyle={styles.list} keyboardShouldPersistTaps="handled">
      <Heading text="Title" />
      <Group><TextInput value={title} onChangeText={setTitle} placeholder="Title" placeholderTextColor={colors.placeholder}
        returnKeyType="done" accessibilityLabel="Title" style={styles.title} /></Group>
      <Heading text="Prompt" />
      <Group><TextInput multiline value={prompt} onChangeText={setPrompt} placeholder="What to do each time" placeholderTextColor={colors.placeholder}
        textAlignVertical="top" accessibilityLabel="Prompt" style={styles.prompt} /></Group>
      <Heading text="Schedule" />
      <When form={form} onChange={part => setForm(was => ({...was, ...part}))} />
      {wrong ? <Text accessibilityRole="alert" style={styles.wrong}>{wrong}</Text> : null}
      <View style={styles.runner}><Group>
        <Line label="Runs with" value={automationRunnerLabel(model, providers)} first chevron onPress={pickRunner} />
      </Group></View>
    </ScrollView>
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  screen: {flex: 1, backgroundColor: colors.bg},
  list: {paddingBottom: 32},
  save: {minHeight: TARGET, justifyContent: 'center', paddingHorizontal: 12},
  saveText: {fontSize: 17, fontWeight: '600', color: colors.text},
  dim: {opacity: 0.35},
  pressed: {opacity: 0.55},
  title: {minHeight: 48, paddingHorizontal: 16, fontSize: 17, color: colors.text},
  prompt: {minHeight: 132, maxHeight: 240, paddingHorizontal: 16, paddingTop: 12, paddingBottom: 12, fontSize: 16, lineHeight: 22, color: colors.text},
  field: {minHeight: 48, flexDirection: 'row', alignItems: 'center', gap: 12, paddingLeft: 16},
  rule: {borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: colors.hairline},
  name: {fontSize: 17, color: colors.text},
  typed: {flex: 1, minHeight: 48, paddingRight: 16, fontSize: 17, color: colors.text, textAlign: 'right'},
  days: {flexDirection: 'row', justifyContent: 'space-between', paddingHorizontal: 16, paddingVertical: 10},
  day: {width: 36, height: 36, borderRadius: 18, alignItems: 'center', justifyContent: 'center'},
  dayText: {fontSize: 15, fontWeight: '600'},
  wrong: {fontSize: 13, lineHeight: 18, color: colors.danger, paddingHorizontal: 32},
  runner: {marginTop: 14},
}));
