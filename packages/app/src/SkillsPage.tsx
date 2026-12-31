import React, {memo, useEffect, useMemo, useState} from 'react';
import {ScrollView, StyleSheet, Text, TextInput, View} from 'react-native';
import {Button, Hoverable, IconButton} from './controls';
import {ConfirmDialog, DialogSheet, SingleLineInput} from './Dialog';
import {noFocusRing, windows} from './host';
import {Markdown} from './Markdown';
import {Portal} from './Portal';
import type {Automation, SkillText, UmbraticSkill} from './protocol';
import {themed, useTheme} from './theme';

type SkillDialogProps = {
  name: string;
  load: (name: string) => Promise<SkillText>;
  onSave?: (name: string, description: string, body: string) => Promise<SkillText>;
  onRemove?: (name: string) => Promise<unknown>;
  onClose: () => void;
};

const errMsg = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause));

/** Kept inside the Portal subtree so controlled inputs update synchronously on Windows. */
function SkillDialogBody({name, load, onSave, onRemove, onClose}: SkillDialogProps) {
  const {colors} = useTheme();
  const styles = useStyles();
  const [skill, setSkill] = useState<SkillText | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [editing, setEditing] = useState(false);
  const [description, setDescription] = useState('');
  const [body, setBody] = useState('');
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState(false);

  useEffect(() => {
    let current = true;
    setLoading(true);
    setError(null);
    void load(name).then(
      loaded => { if (current) {
        setSkill(loaded);
        setDescription(loaded.description);
        setBody(loaded.body);
        setLoading(false);
      } },
      cause => { if (current) {
        setError(errMsg(cause));
        setLoading(false);
      } },
    );
    return () => { current = false; };
  }, [name, load]);

  const save = () => {
    if (!onSave || busy) return;
    setBusy(true);
    setError(null);
    void onSave(name, description.trim(), body).then(
      updated => {
        setSkill(updated);
        setDescription(updated.description);
        setBody(updated.body);
        setEditing(false);
        setBusy(false);
      },
      cause => {
        setBusy(false);
        setError(errMsg(cause));
      },
    );
  };
  const remove = () => {
    if (!onRemove || busy) return;
    setBusy(true);
    setError(null);
    void onRemove(name).then(() => onClose(), cause => {
      setBusy(false);
      setError(errMsg(cause));
    });
  };

  const actions = editing ? <>
    <Button label="Cancel" disabled={busy} onPress={() => {
      setEditing(false);
      setError(null);
    }} />
    <Button label="Save" primary disabled={busy || !body.trim()} onPress={save} />
  </> : <>
    {onRemove ? <Button label="Delete…" danger disabled={busy} onPress={() => setConfirming(true)} style={styles.lead} /> : null}
    {onSave && skill ? <Button label="Edit" disabled={busy} onPress={() => {
      setDescription(skill.description);
      setBody(skill.body);
      setError(null);
      setEditing(true);
    }} /> : null}
    <Button label="Close" primary onPress={onClose} />
  </>;

  const content = editing ? <>
    <SingleLineInput value={description} onChangeText={setDescription} placeholder="Description" accessibilityLabel="Description" />
    <TextInput multiline {...noFocusRing} placeholderTextColor={colors.faint} selectionColor={windows ? undefined : colors.selection}
      value={body} onChangeText={setBody} textAlignVertical="top" placeholder="Instructions" accessibilityLabel="Instructions" style={styles.bodyInput} />
  </> : <SkillPreview loading={loading} skill={skill} />;

  return <>
    <DialogSheet title={name} onClose={onClose} style={styles.dialog} actions={actions}>
      {content}
      {error ? <Text selectable accessibilityRole="alert" style={styles.error}>{error}</Text> : null}
    </DialogSheet>
    {confirming
      ? <ConfirmDialog title={`Delete ${name}?`} body="Saved instructions will be removed."
      confirm="Delete" onClose={() => setConfirming(false)} onConfirm={remove} />
      : null}
  </>;
}

function SkillPreview({loading, skill}: {loading: boolean; skill: SkillText | null}) {
  const {colors} = useTheme();
  const styles = useStyles();
  return <ScrollView {...noFocusRing} style={styles.scroll} contentContainerStyle={styles.scrollContent}>
    {loading ? <Text style={styles.empty}>Loading…</Text> : null}
    {!loading && skill?.description ? <Text selectable {...noFocusRing} style={styles.description}>{skill.description}</Text> : null}
    {!loading && skill ? <Markdown body={skill.body} surface={colors.raised} /> : null}
  </ScrollView>;
}

/** Views, edits, or deletes a saved Umbratic skill. */
export function SkillDialog(props: SkillDialogProps) { return <Portal><SkillDialogBody {...props} /></Portal>; }

const INITIAL_SKILLS = 24, SKILL_CHUNK = 30;

/** Lists saved Umbratic skills in Settings › Skills. */
export const SkillsPage = memo(function SkillsPage({skills, automations, onOpen, onRemove}: {
  skills: UmbraticSkill[]; automations: Automation[]; onOpen: (name: string) => void; onRemove?: (name: string) => Promise<unknown>;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const [removing, setRemoving] = useState<string | null>(null);
  const [mountedCount, setMountedCount] = useState(() => Math.min(skills.length, INITIAL_SKILLS));
  const usedByMap = useMemo(() => {
    const map = new Map<string, string[]>();
    for (const item of automations) {
      for (const name of item.skills) {
        const list = map.get(name);
        if (list) list.push(item.title); else map.set(name, [item.title]);
      }
    }
    return map;
  }, [automations]);
  useEffect(() => {
    if (mountedCount >= skills.length) return;
    const frame = requestAnimationFrame(() => setMountedCount(prev => Math.min(skills.length, prev + SKILL_CHUNK)));
    return () => cancelAnimationFrame(frame);
  }, [mountedCount, skills.length]);

  if (!skills.length) return <View style={styles.group}>
    <View style={[styles.row, styles.rowLast]}>
    <Text style={styles.empty}>
    No saved skills yet.
  </Text>
  </View>
  </View>;
  const visible = mountedCount < skills.length ? skills.slice(0, mountedCount) : skills;
  return <>
    <View style={styles.group}>
      {visible.map((skill, index) => {
        const usedBy = usedByMap.get(skill.name);
        return <Hoverable key={skill.name} accessibilityRole="button" accessibilityLabel={skill.name} onPress={() => onOpen(skill.name)}
          style={({hovered, pressed}) => [styles.row, index === skills.length - 1
            && styles.rowLast,
            hovered
            && {backgroundColor: colors.fill}, pressed
            && {opacity: 0.78}]}>
          <View style={styles.copy}>
            <Text numberOfLines={1} style={styles.name}>{skill.name}</Text>
            {skill.description ? <Text numberOfLines={2} style={styles.caption}>{skill.description}</Text> : null}
            {usedBy?.length ? <Text numberOfLines={1} style={styles.usedBy}>{usedBy.join(' · ')}</Text> : null}
          </View>
          {onRemove ? <IconButton icon="trash" label={`Delete ${skill.name}`} size={14} onPress={() => setRemoving(skill.name)} /> : null}
        </Hoverable>;
      })}
    </View>
    {removing && onRemove ? <ConfirmDialog title={`Delete ${removing}?`} body="Saved instructions will be removed." confirm="Delete"
      onClose={() => setRemoving(null)} onConfirm={() => { void onRemove(removing).catch(() => { /* empty */ }); }} /> : null}
  </>;
});

const useStyles = themed(colors => StyleSheet.create({
  dialog: {width: 560, maxWidth: '100%'}, scroll: {maxHeight: 420}, scrollContent: {gap: 10},
  description: {fontSize: 13.5, lineHeight: 19, color: colors.secondary},
  bodyInput: {minHeight: 220, maxHeight: 400, borderRadius: 8, borderWidth: 1, borderColor: colors.inputBorder,
    paddingHorizontal: 10, paddingTop: 8, paddingBottom: 8, fontSize: 13.5, lineHeight: 20, color: colors.text,
    backgroundColor: colors.raised},
  lead: {marginRight: 'auto'}, error: {fontSize: 12.5, lineHeight: 17, color: colors.danger}, empty: {fontSize: 13.5, lineHeight: 19, color: colors.muted},
  group: {borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, borderRadius: 12, overflow: 'hidden', backgroundColor: colors.raised},
  row: {flexDirection: 'row', alignItems: 'center', gap: 14, minHeight: 52, paddingHorizontal: 16, paddingVertical: 11,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  rowLast: {borderBottomWidth: 0}, copy: {flex: 1, minWidth: 0, gap: 2},
  name: {fontSize: 14, lineHeight: 19, fontWeight: '500', color: colors.text},
  caption: {fontSize: 12.5, lineHeight: 17, color: colors.secondary}, usedBy: {fontSize: 12, lineHeight: 16, color: colors.muted},
}));
