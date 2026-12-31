import React, {useRef, useState} from 'react';
import {StyleSheet, Text, TextInput, View} from 'react-native';
import {Button, Hoverable, Segmented} from './controls';
import {DialogSheet, SingleLineInput} from './Dialog';
import {noFocusRing, windows} from './host';
import {Icon} from './Icon';
import {measure, type Rect} from './Menu';
import {ModelPicker} from './ModelPicker';
import {Portal} from './Portal';
import {ProviderMark} from './ProviderMark';
import type {Automation, Provider, Schedule, Seat, UmbraticSkill} from './protocol';
import {DAY_LETTERS, DAYS, formSchedule, nextHourWords, readTime, scheduleForm, type ScheduleForm} from './schedules';
import {automationRunnerLabel} from './team';
import {themed, useTheme} from './theme';

const KINDS: {id: Schedule['kind']; label: string}[] = [
  {id: 'once', label: 'Once'}, {id: 'daily', label: 'Daily'}, {id: 'weekly', label: 'Weekly'}, {id: 'every', label: 'Every N hours'},
];

export type AutomationChange = {title: string; prompt: string; schedule: Schedule; model: Seat | null};

/** Kept inside the Portal subtree so controlled inputs update synchronously on Windows. */
function AutomationDialogBody({automation, providers, skills, onOpenSkill, onSave, onClose}: {
  automation: Automation; providers: Provider[]; skills?: UmbraticSkill[]; onOpenSkill?: (name: string) => void;
  onSave: (change: AutomationChange) => Promise<unknown>; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [title, setTitle] = useState(automation.title);
  const [prompt, setPrompt] = useState(automation.prompt);
  const [form, setForm] = useState<ScheduleForm>(() => scheduleForm(automation.schedule));
  const [model, setModel] = useState<Seat | null>(automation.model ?? null);
  const [picker, setPicker] = useState<Rect | null>(null);
  const [refused, setRefused] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const runnerRef = useRef<View>(null);

  const change = (part: Partial<ScheduleForm>) => { setForm(was => ({...was, ...part})); setRefused(null); };
  const toggle = (day: string) => change({days: form.days.includes(day) ? form.days.filter(each => each !== day) : [...form.days, day]});
  const toggleWindow = () => {
    if (form.window) { change({window: false}); return; }
    const start = readTime(form.time);
    const end = readTime(form.until);
    change({window: true, until: !end || (start && end === start) ? nextHourWords(form.time) : form.until});
  };
  const parsed = formSchedule(form);
  const valid = !!title.trim() && !!prompt.trim() && typeof parsed !== 'string';

  const save = () => {
    const schedule = formSchedule(form);
    if (typeof schedule === 'string') { setRefused(schedule); return; }
    setBusy(true);
    onSave({title: title.trim(), prompt: prompt.trim(), schedule, model}).then(onClose, reason => { setBusy(false); setRefused(String(reason?.message ?? reason)); });
  };
  const openPicker = () => { measure(runnerRef).then(setPicker); };
  const field = {placeholderTextColor: colors.faint, selectionColor: windows ? undefined : colors.selection};
  const time = <SingleLineInput value={form.time} onChangeText={value => change({time: value})} placeholder="9:00 AM" accessibilityLabel="Time" style={styles.short} />;
  const until = <SingleLineInput value={form.until} onChangeText={value => change({until: value})} placeholder="10:00 AM" accessibilityLabel="End time" style={styles.short} />;

  return <>
    <DialogSheet title="Edit automation" onClose={onClose} style={styles.card} actions={<>
      <Button label="Cancel" onPress={onClose} />
      <Button label="Save" primary disabled={busy || !valid} onPress={save} />
    </>}>
      <View style={styles.group}>
        <Text selectable={false} style={styles.label}>Title</Text>
        <SingleLineInput value={title} onChangeText={setTitle} placeholder="Title" accessibilityLabel="Title" />
      </View>
      <View style={styles.group}>
        <Text selectable={false} style={styles.label}>Prompt</Text>
        <TextInput multiline {...noFocusRing} {...field} value={prompt} onChangeText={setPrompt} textAlignVertical="top"
          placeholder="What to do each time" accessibilityLabel="Prompt" style={styles.prompt} />
      </View>
      <View style={styles.group}>
        <Text selectable={false} style={styles.label}>Schedule</Text>
        <Segmented label="Schedule" value={form.kind} options={KINDS} onChange={kind => change({kind})} />
        {/* One line that reads as a sentence for every kind, so the dialog keeps its height. */}
        <View style={styles.when}>
          {form.kind === 'once' ? <SingleLineInput value={form.date} onChangeText={value => change({date: value})} placeholder="Dec 19" accessibilityLabel="Day" style={styles.short} /> : null}
          {form.kind === 'daily' ? <Text selectable={false} style={styles.words}>Every day</Text> : null}
          {form.kind === 'weekly' ? <View style={styles.days}>
            {DAYS.map((day, index) => {
              const on = form.days.includes(day);
              return <Hoverable key={day} accessibilityRole="checkbox" accessibilityLabel={day} accessibilityState={{checked: on}} onPress={() => toggle(day)}
                style={({hovered, pressed}) => [styles.day, on ? {backgroundColor: colors.ink, borderColor: colors.ink} : hovered && {backgroundColor: colors.fill, borderColor: colors.muted}, pressed && {opacity: 0.78}]}>
                <Text selectable={false} style={[styles.dayText, on && {color: colors.onInk}]}>{DAY_LETTERS[index]}</Text>
              </Hoverable>;
            })}
          </View> : null}
          {form.kind === 'every' ? <>
            <Text selectable={false} style={styles.words}>Every</Text>
            <SingleLineInput value={form.hours} onChangeText={value => change({hours: value})} keyboardType="numeric" accessibilityLabel="Hours" style={styles.hours} />
            <Text selectable={false} style={styles.words}>hours</Text>
          </> : <View style={styles.range}>
            <Hoverable accessibilityRole="button" accessibilityLabel={form.window ? 'Use an exact time' : 'Use a time window'} onPress={toggleWindow}
              style={({hovered, pressed}) => [styles.mode, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
              <Text selectable={false} style={styles.words}>{form.window ? 'between' : 'at'}</Text>
            </Hoverable>
            {time}
            {form.window ? <><Text selectable={false} style={styles.words}>and</Text>{until}</> : null}
          </View>}
        </View>
      </View>
      <View style={styles.group}>
        <Text selectable={false} style={styles.label}>Runs with</Text>
        <View ref={runnerRef} collapsable={false}>
          <Hoverable accessibilityRole="button" accessibilityLabel="Runs with" onPress={openPicker}
            style={({hovered, pressed}) => [styles.runner, hovered && {borderColor: colors.muted}, pressed && {opacity: 0.85}]}>
            {model ? <ProviderMark provider={model.provider} size={14} /> : <Icon name="users" color={colors.secondary} size={14} />}
            <Text selectable={false} numberOfLines={1} style={styles.runnerText}>{automationRunnerLabel(model, providers)}</Text>
            <Icon name="chevronDown" color={colors.secondary} size={14} />
          </Hoverable>
        </View>
      </View>
      {automation.skills.length > 0 ? <View style={styles.group}>
        <Text selectable={false} style={styles.label}>Skills</Text>
        <View style={styles.skills}>
          {automation.skills.map(skillName => {
            const meta = skills?.find(item => item.name === skillName);
            const content = <>
              <View style={styles.skillHead}>
                <Icon name="bookOpen" color={colors.secondary} size={13} />
                <Text selectable={false} numberOfLines={1} style={styles.skillName}>{skillName}</Text>
              </View>
              {meta?.description ? <Text selectable={false} numberOfLines={2} style={styles.skillDesc}>{meta.description}</Text> : null}
            </>;
            return onOpenSkill
              ? <Hoverable key={skillName} accessibilityRole="button" accessibilityLabel={`Open skill ${skillName}`}
                onPress={() => onOpenSkill(skillName)}
                style={({hovered, pressed}) => [styles.skillPill, hovered && {backgroundColor: colors.fill, borderColor: colors.muted}, pressed && {opacity: 0.78}]}>
                {content}
              </Hoverable>
              : <View key={skillName} style={styles.skillPill}>{content}</View>;
          })}
        </View>
      </View> : null}
      {refused ? <Text style={styles.refused}>{refused}</Text> : null}
    </DialogSheet>
    {picker ? <ModelPicker anchor={picker} label="Runs with" providers={providers} value={model} team
      onPick={setModel} onClose={() => setPicker(null)} /> : null}
  </>;
}

/** Edits an automation: its title, prompt, schedule and runner. */
export function AutomationDialog(props: {
  automation: Automation; providers: Provider[]; skills?: UmbraticSkill[]; onOpenSkill?: (name: string) => void;
  onSave: (change: AutomationChange) => Promise<unknown>; onClose: () => void;
}) {
  return <Portal><AutomationDialogBody {...props} /></Portal>;
}

const useStyles = themed(colors => StyleSheet.create({
  card: {width: 480, gap: 16},
  group: {gap: 6},
  label: {fontSize: 12.5, fontWeight: '500', color: colors.secondary},
  prompt: {minHeight: 96, maxHeight: 220, borderRadius: 8, borderWidth: 1, borderColor: colors.inputBorder, paddingHorizontal: 10, paddingTop: 8, paddingBottom: 8,
    fontSize: 14, lineHeight: 20, color: colors.text, backgroundColor: colors.raised},
  days: {flexDirection: 'row', gap: 4},
  day: {width: 30, height: 30, borderRadius: 15, borderWidth: 1, borderColor: colors.inputBorder, alignItems: 'center', justifyContent: 'center'},
  dayText: {fontSize: 13, fontWeight: '500', color: colors.secondary},
  when: {flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', columnGap: 10, rowGap: 8, minHeight: 36, marginTop: 4},
  range: {flexDirection: 'row', alignItems: 'center', gap: 8},
  mode: {paddingHorizontal: 6, paddingVertical: 4, marginHorizontal: -6, borderRadius: 6},
  words: {fontSize: 14, color: colors.secondary},
  short: {width: 96},
  hours: {width: 64},
  skills: {gap: 6},
  skillPill: {borderRadius: 8, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder,
    backgroundColor: colors.bg, paddingHorizontal: 10, paddingVertical: 8, gap: 3},
  skillHead: {flexDirection: 'row', alignItems: 'center', gap: 6},
  skillName: {fontSize: 13, fontWeight: '500', color: colors.text, flexShrink: 1},
  skillDesc: {fontSize: 12, lineHeight: 16, color: colors.muted},
  runner: {height: 36, flexDirection: 'row', alignItems: 'center', gap: 8, borderRadius: 8, borderWidth: 1, borderColor: colors.inputBorder,
    paddingHorizontal: 10, backgroundColor: colors.raised},
  runnerText: {flex: 1, fontSize: 14, color: colors.text},
  refused: {fontSize: 12.5, color: colors.danger},
}));
