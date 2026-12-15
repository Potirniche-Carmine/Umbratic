import React, {useState} from 'react';
import {Pressable, StyleSheet, Text, TextInput, View} from 'react-native';
import {Button, Segmented} from './controls';
import {DialogSheet, SingleLineInput} from './Dialog';
import {noFocusRing, windows} from './host';
import {Portal} from './Portal';
import type {Automation, Schedule} from './protocol';
import {DAY_LETTERS, DAYS, formSchedule, scheduleForm, type ScheduleForm} from './schedules';
import {themed, useTheme} from './theme';

const KINDS: {id: Schedule['kind']; label: string}[] = [
  {id: 'once', label: 'Once'}, {id: 'daily', label: 'Daily'}, {id: 'weekly', label: 'Weekly'}, {id: 'every', label: 'Every N hours'},
];

/** Kept inside the Portal subtree so controlled inputs update synchronously on Windows. */
function AutomationDialogBody({automation, onSave, onClose}: {
  automation: Automation; onSave: (change: {title: string; prompt: string; schedule: Schedule}) => Promise<unknown>; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [title, setTitle] = useState(automation.title);
  const [prompt, setPrompt] = useState(automation.prompt);
  const [form, setForm] = useState<ScheduleForm>(() => scheduleForm(automation.schedule));
  const [refused, setRefused] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const change = (part: Partial<ScheduleForm>) => { setForm(was => ({...was, ...part})); setRefused(null); };
  const toggle = (day: string) => change({days: form.days.includes(day) ? form.days.filter(each => each !== day) : [...form.days, day]});
  const save = () => {
    const schedule = formSchedule(form);
    if (typeof schedule === 'string') { setRefused(schedule); return; }
    setBusy(true);
    onSave({title: title.trim(), prompt: prompt.trim(), schedule}).then(onClose, reason => { setBusy(false); setRefused(String(reason?.message ?? reason)); });
  };
  const field = {placeholderTextColor: colors.faint, selectionColor: windows ? undefined : colors.selection};
  const time = <SingleLineInput value={form.time} onChangeText={value => change({time: value})} placeholder="9:00 AM" accessibilityLabel="Time" style={styles.short} />;
  return <DialogSheet title="Edit automation" onClose={onClose} style={styles.card} actions={<>
    <Button label="Cancel" onPress={onClose} />
    <Button label="Save" primary disabled={busy || !title.trim() || !prompt.trim()} onPress={save} />
  </>}>
    <SingleLineInput value={title} onChangeText={setTitle} placeholder="Title" accessibilityLabel="Title" />
    <TextInput multiline {...noFocusRing} {...field} value={prompt} onChangeText={setPrompt} textAlignVertical="top"
      placeholder="What to do each time" accessibilityLabel="Prompt" style={styles.prompt} />
    <Segmented label="Schedule" value={form.kind} options={KINDS} onChange={kind => change({kind})} />
    {/* As tall for every kind as for Weekly, with its days under the time, so the dialog and the time keep their places. */}
    <View style={styles.schedule}>
      <View style={styles.when}>
        {form.kind === 'once' ? <SingleLineInput value={form.date} onChangeText={value => change({date: value})} placeholder="Dec 19" accessibilityLabel="Day" style={styles.short} /> : null}
        {form.kind === 'every' ? <>
          <Text style={styles.words}>Every</Text>
          <SingleLineInput value={form.hours} onChangeText={value => change({hours: value})} keyboardType="numeric" accessibilityLabel="Hours" style={styles.hours} />
          <Text style={styles.words}>hours</Text>
        </> : <>{form.kind === 'once' ? null : <Text style={styles.words}>At</Text>}{time}</>}
      </View>
      {form.kind === 'weekly' ? <View style={styles.days}>
        {DAYS.map((day, index) => {
          const on = form.days.includes(day);
          return <Pressable key={day} accessibilityRole="checkbox" accessibilityLabel={day} accessibilityState={{checked: on}} onPress={() => toggle(day)}
            style={({pressed}) => [styles.day, on && {backgroundColor: colors.ink, borderColor: colors.ink}, pressed && {opacity: 0.8}]}>
            <Text selectable={false} style={[styles.dayText, on && {color: colors.onInk}]}>{DAY_LETTERS[index]}</Text>
          </Pressable>;
        })}
      </View> : null}
    </View>
    {refused ? <Text style={styles.refused}>{refused}</Text> : null}
  </DialogSheet>;
}

/** Edits an automation: its title, its prompt and when it runs. */
export function AutomationDialog(props: {
  automation: Automation; onSave: (change: {title: string; prompt: string; schedule: Schedule}) => Promise<unknown>; onClose: () => void;
}) {
  return <Portal><AutomationDialogBody {...props} /></Portal>;
}

const useStyles = themed(colors => StyleSheet.create({
  card: {width: 480},
  prompt: {minHeight: 96, maxHeight: 220, borderRadius: 8, borderWidth: 1, borderColor: colors.inputBorder, paddingHorizontal: 10, paddingTop: 8, paddingBottom: 8,
    fontSize: 14, lineHeight: 20, color: colors.text, backgroundColor: colors.raised},
  // A field's height, the dialog's gap and the days' row.
  schedule: {gap: 14, minHeight: 36 + 14 + 32},
  days: {flexDirection: 'row', gap: 6},
  day: {width: 32, height: 32, borderRadius: 16, borderWidth: 1, borderColor: colors.inputBorder, alignItems: 'center', justifyContent: 'center'},
  dayText: {fontSize: 13, fontWeight: '500', color: colors.secondary},
  when: {flexDirection: 'row', alignItems: 'center', gap: 8},
  words: {fontSize: 14, color: colors.secondary},
  short: {width: 120},
  hours: {width: 64},
  refused: {fontSize: 12.5, color: colors.danger},
}));
