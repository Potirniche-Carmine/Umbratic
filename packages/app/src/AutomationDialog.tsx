import React, {useRef, useState} from 'react';
import {StyleSheet, Text, TextInput, View} from 'react-native';
import {Hoverable, Segmented} from './controls';
import {DialogField, FormDialog, SingleLineInput} from './Dialog';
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

function ScheduleWhen({form, onChange}: {form: ScheduleForm; onChange: (part: Partial<ScheduleForm>) => void}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const toggleDay = (day: string) => onChange({days: form.days.includes(day) ? form.days.filter(each => each !== day) : [...form.days, day]});
  const toggleWindow = () => {
    if (form.window) {
      onChange({window: false});
      return;
    }
    const start = readTime(form.time), end = readTime(form.until);
    onChange({window: true, until: !end || (start && end === start) ? nextHourWords(form.time) : form.until});
  };
  return <View style={styles.when}>
    {form.kind === 'once'
      ? <SingleLineInput value={form.date} onChangeText={date => onChange({date})}
      placeholder="Dec 19" accessibilityLabel="Day" style={styles.short} />
      : null}
    {form.kind === 'daily' ? <Text selectable={false} style={styles.words}>Every day</Text> : null}
    {form.kind === 'weekly' ? <View style={styles.days}>
      {DAYS.map((day, index) => {
        const on = form.days.includes(day);
        return <Hoverable key={day} accessibilityRole="checkbox" accessibilityLabel={day} accessibilityState={{checked: on}} onPress={() => toggleDay(day)}
          style={({hovered, pressed}) => [styles.day,
            on
            ? {backgroundColor: colors.ink, borderColor: colors.ink}
            : hovered
            && {backgroundColor: colors.fill,
            borderColor: colors.muted},
            pressed
            && {opacity: 0.78}]}>
          <Text selectable={false} style={[styles.dayText, on && {color: colors.onInk}]}>{DAY_LETTERS.at(index)}</Text>
        </Hoverable>;
      })}
    </View> : null}
    {form.kind === 'every' ? <>
      <Text selectable={false} style={styles.words}>Every</Text>
      <SingleLineInput value={form.hours} onChangeText={hours => onChange({hours})} keyboardType="numeric"
        accessibilityLabel="Hours" style={styles.hours} />
      <Text selectable={false} style={styles.words}>hours</Text>
    </> : <View style={styles.range}>
      <Hoverable accessibilityRole="button" accessibilityLabel={form.window ? 'Use an exact time' : 'Use a time window'} onPress={toggleWindow}
        style={({hovered, pressed}) => [styles.mode, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
        <Text selectable={false} style={styles.words}>{form.window ? 'between' : 'at'}</Text>
      </Hoverable>
      <SingleLineInput value={form.time} onChangeText={time => onChange({time})} placeholder="9:00 AM" accessibilityLabel="Time" style={styles.short} />
      {form.window
        ? <><Text selectable={false} style={styles.words}>
        and
      </Text><SingleLineInput value={form.until}
        onChangeText={until => onChange({until})} placeholder="10:00 AM" accessibilityLabel="End time"
        style={styles.short} /></>
        : null}
    </View>}
  </View>;
}

function SkillPills({names, skills, onOpenSkill}: {names: string[]; skills?: UmbraticSkill[]; onOpenSkill?: (name: string) => void}) {
  const {colors} = useTheme();
  const styles = useStyles();
  return <View style={styles.skills}>
    {names.map(skillName => {
      const meta = skills?.find(item => item.name === skillName);
      const content = <>
        <View style={styles.skillHead}>
          <Icon name="bookOpen" color={colors.secondary} size={13} /><Text selectable={false}
          numberOfLines={1} style={styles.skillName}>
          {skillName}
        </Text>
        </View>
        {meta?.description ? <Text selectable={false} numberOfLines={2} style={styles.skillDesc}>{meta.description}</Text> : null}
      </>;
      return onOpenSkill
        ? <Hoverable key={skillName} accessibilityRole="button" accessibilityLabel={`Open skill ${skillName}`} onPress={() => onOpenSkill(skillName)}
          style={({hovered, pressed}) => [styles.skillPill, hovered && {backgroundColor: colors.fill,
            borderColor: colors.muted},
            pressed
            && {opacity: 0.78}]}>{content}</Hoverable>
        : <View key={skillName} style={styles.skillPill}>{content}</View>;
    })}
  </View>;
}

/** Kept inside the Portal subtree so controlled inputs update synchronously on Windows. */
function AutomationDialogBody({automation, providers, skills, onOpenSkill, onSave, onClose}: {
  automation: Automation; providers: Provider[]; skills?: UmbraticSkill[]; onOpenSkill?: (name: string) => void;
  onSave: (change: AutomationChange) => Promise<unknown>; onClose: () => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const [title, setTitle] = useState(automation.title);
  const [prompt, setPrompt] = useState(automation.prompt);
  const [form, setForm] = useState<ScheduleForm>(() => scheduleForm(automation.schedule));
  const [model, setModel] = useState<Seat | null>(automation.model ?? null);
  const [picker, setPicker] = useState<Rect | null>(null);
  /** Why a change on a CLI's page did not take. */
  const [refused, setRefused] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const runnerRef = useRef<View>(null);

  /** Makes one change. Answers with why it did not take, or null. */
  const change = (part: Partial<ScheduleForm>) => {
    setForm(was => ({...was, ...part}));
    setRefused(null);
  };
  const valid = Boolean(title.trim()) && Boolean(prompt.trim()) && typeof formSchedule(form) !== 'string';
  const save = () => {
    const schedule = formSchedule(form);
    if (typeof schedule === 'string') {
      setRefused(schedule);
      return;
    }
    setBusy(true);
    void onSave({title: title.trim(), prompt: prompt.trim(), schedule, model}).then(
      onClose,
      reason => {
        setBusy(false);
        setRefused(reason instanceof Error ? reason.message : String(reason));
      },
    );
  };

  return <>
    <FormDialog title="Edit automation" confirm="Save" canSubmit={!busy && valid} error={refused} onSubmit={save} onClose={onClose} style={styles.card}>
      <DialogField label="Title"><SingleLineInput value={title} onChangeText={setTitle} placeholder="Title" accessibilityLabel="Title" /></DialogField>
      <DialogField label="Prompt">
        <TextInput multiline {...noFocusRing} placeholderTextColor={colors.faint} selectionColor={windows ? undefined : colors.selection}
          value={prompt} onChangeText={setPrompt} textAlignVertical="top" placeholder="What to do each time" accessibilityLabel="Prompt" style={styles.prompt} />
      </DialogField>
      <DialogField label="Schedule">
        <Segmented label="Schedule" value={form.kind} options={KINDS} onChange={kind => change({kind})} />
        <ScheduleWhen form={form} onChange={change} />
      </DialogField>
      <DialogField label="Runs with">
        <View ref={runnerRef} collapsable={false}>
          <Hoverable accessibilityRole="button" accessibilityLabel="Runs with" onPress={() => { void measure(runnerRef).then(setPicker); }}
            style={({hovered, pressed}) => [styles.runner, hovered && {borderColor: colors.muted}, pressed && {opacity: 0.85}]}>
            {model ? <ProviderMark provider={model.provider} size={14} /> : <Icon name="users" color={colors.secondary} size={14} />}
            <Text selectable={false} numberOfLines={1} style={styles.runnerText}>{automationRunnerLabel(model, providers)}</Text>
            <Icon name="chevronDown" color={colors.secondary} size={14} />
          </Hoverable>
        </View>
      </DialogField>
      {automation.skills.length > 0
        ? <DialogField label="Skills">
        <SkillPills names={automation.skills}
        skills={skills} onOpenSkill={onOpenSkill} />
      </DialogField>
        : null}
    </FormDialog>
    {picker
      ? <ModelPicker anchor={picker} label="Runs with" providers={providers} value={model}
      team onPick={setModel} onClose={() => setPicker(null)} />
      : null}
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
  prompt: {minHeight: 96, maxHeight: 220, borderRadius: 8, borderWidth: 1, borderColor: colors.inputBorder,
    paddingHorizontal: 10, paddingVertical: 8, fontSize: 14, lineHeight: 20, color: colors.text, backgroundColor: colors.raised},
  days: {flexDirection: 'row', gap: 4},
  day: {width: 30, height: 30, borderRadius: 15, borderWidth: 1, borderColor: colors.inputBorder, alignItems: 'center', justifyContent: 'center'},
  dayText: {fontSize: 13, fontWeight: '500', color: colors.secondary},
  when: {flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', columnGap: 10, rowGap: 8, minHeight: 36, marginTop: 4},
  range: {flexDirection: 'row', alignItems: 'center', gap: 8}, mode: {paddingHorizontal: 6, paddingVertical: 4, marginHorizontal: -6, borderRadius: 6},
  words: {fontSize: 14, color: colors.secondary}, short: {width: 96}, hours: {width: 64}, skills: {gap: 6},
  skillPill: {borderRadius: 8, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder,
    backgroundColor: colors.bg, paddingHorizontal: 10, paddingVertical: 8, gap: 3},
  skillHead: {flexDirection: 'row', alignItems: 'center', gap: 6}, skillName: {fontSize: 13, fontWeight: '500', color: colors.text, flexShrink: 1},
  skillDesc: {fontSize: 12, lineHeight: 16, color: colors.muted},
  runner: {height: 36, flexDirection: 'row', alignItems: 'center', gap: 8, borderRadius: 8, borderWidth: 1,
    borderColor: colors.inputBorder, paddingHorizontal: 10, backgroundColor: colors.raised},
  runnerText: {flex: 1, fontSize: 14, color: colors.text},
}));
