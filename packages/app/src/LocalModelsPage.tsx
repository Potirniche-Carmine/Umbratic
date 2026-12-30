import React, {memo, useCallback, useEffect, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {CircleDot} from './Avatar';
import {RefreshButton} from './Connect';
import {Button, CommandBox, Hoverable, IconButton, Segmented, Switch} from './controls';
import {ConfirmDialog, Dialog} from './Dialog';
import {canOpenFolder, copyText, macos, openFolder} from './host';
import {asksFirst, contextLabel, deleteAsksFirst, deleteConfirm, downloadConfirm, engineRow, kvLabel, localRow, needsWords, sizeLabel, verdict, type LocalVerdict} from './localModels';
import type {LocalModel, LocalModels, LocalModelSettings, LocalSupport} from './protocol';
import {themed, useTheme} from './theme';

/** How Settings › Local models lists, downloads, brings in and deletes the models that run on this computer. */
export type LocalActions = {
  list: () => Promise<LocalModels>;
  /** Where the models stand whenever that changes, and as a download goes. Returns what stops it. */
  listen: (heard: (local: LocalModels) => void) => () => void;
  download: (id: string) => Promise<LocalModels>;
  cancel: (id: string) => Promise<LocalModels>;
  remove: (id: string) => Promise<LocalModels>;
  /** Stops the server of a model that is loaded (or, without `id`, the running inference engine), freeing its memory. */
  unload: (id?: string) => Promise<LocalModels>;
  /** Brings a GGUF file into the models folder. */
  import: (path: string) => Promise<LocalModels>;
  /** Asks the engine's makers for their newest release, brings the engine up to it, and goes back to the version
   * Umbratic comes with. */
  checkEngine: () => Promise<LocalModels>;
  updateEngine: () => Promise<LocalModels>;
  resetEngine: () => Promise<LocalModels>;
  /** Has the person choose a file, then calls `choose` with its path. */
  pick: (choose: (path: string) => void) => void;
  /** Turns dictation with the model on this computer on, which downloads it, or off, which removes it. */
  dictation: (on: boolean) => Promise<LocalModels>;
};

/**
 * Settings › Local models: each model with its size and whether it is recommended for this computer, Download (or Resume), how far
 * a download is with Cancel, or Delete once it is here, and Unload while it is in memory; pressing a model opens its settings. Under the list Import…
 * and Refresh, then the engine with its version and Check for updates (Update to the newest once there is one), the models folder
 * with Open folder, and on a Mac the Internet access switch. The list is asked for
 * as the section opens, which looks at the folder again, and follows the engine while it is open.
 */
export function LocalModelsPage({actions, internet, onInternet, chosen, onChoose, onError}: {
  actions: LocalActions;
  internet: boolean; onInternet: (on: boolean) => void;
  /** How each model runs, by its id, and how a change is kept. */
  chosen: Record<string, LocalModelSettings>; onChoose: (next: Record<string, LocalModelSettings>) => void;
  onError: (error: string | null) => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const [local, setLocal] = useState<LocalModels | null>(null);
  const [asking, setAsking] = useState<{model: LocalModel; kind: 'download' | 'delete'} | null>(null);
  /** The model whose settings are open. */
  const [open, setOpen] = useState<string | null>(null);
  /** The model a call is out for: its buttons wait for the answer. */
  const [busy, setBusy] = useState<string | null>(null);
  const refresh = useCallback(() => actions.list().then(setLocal, cause => onError(said(cause))), [actions, onError]);
  useEffect(() => {
    let heard = false;
    const off = actions.listen(next => { heard = true; setLocal(next); });
    actions.list().then(listed => { if (!heard) setLocal(listed); }, cause => onError(said(cause)));
    return off;
  }, [actions, onError]);
  const run = (id: string, call: (id: string) => Promise<LocalModels>) => {
    setBusy(id);
    onError(null);
    call(id).then(next => { setBusy(null); setLocal(next); }, cause => { setBusy(null); onError(said(cause)); });
  };
  const download = (model: LocalModel) => {
    if (asksFirst(model)) setAsking({model, kind: 'download'});
    else run(model.id, actions.download);
  };
  const remove = (model: LocalModel) => {
    if (deleteAsksFirst(model)) setAsking({model, kind: 'delete'});
    else run(model.id, actions.remove);
  };
  const bringIn = () => actions.pick(path => {
    onError(null);
    actions.import(path).then(setLocal, cause => onError(said(cause)));
  });
  if (!local) return null;
  if (!local.support.supported) {
    return <View style={styles.list}><Note>{local.support.reason ?? 'This computer cannot run local models.'}</Note></View>;
  }
  const asked = asking ? (asking.kind === 'download' ? downloadConfirm(asking.model, local) : deleteConfirm(asking.model)) : null;
  const engine = engineRow(local);
  const loadedModel = local.models.find(model => model.loaded) ?? null;
  const opened = open ? local.models.find(model => model.id === open) ?? null : null;
  return <>
    <View style={styles.list}>
      {local.models.map(model => <LocalRow key={model.id} model={model} support={local.support} busy={busy === model.id}
        onOpen={item => setOpen(item.id)} onDownload={download} onCancel={item => run(item.id, actions.cancel)} onDelete={remove}
        onUnload={item => run(item.id, actions.unload)} />)}
    </View>
    <View style={styles.footer}>
      <Button label="Import…" icon="plus" onPress={bringIn} accessibilityLabel="Import a GGUF model file" />
      <RefreshButton onRefresh={refresh} accessibilityLabel="Look at the models folder again" />
    </View>
    <View style={styles.group}>
      {engine ? <View style={styles.setting}>
        <View style={styles.settingTop}>
          <Text numberOfLines={1} style={styles.label}>{engine.name}</Text>
          <View style={styles.engine}>
            {loadedModel ? <View accessibilityLiveRegion="polite" style={styles.loaded}>
              <CircleDot size={7} color={colors.pass} />
              <Text selectable={false} numberOfLines={1} style={styles.fetching}>Loaded</Text>
            </View> : null}
            {loadedModel ? <Button label="Unload" disabled={busy === ENGINE || busy === loadedModel.id || loadedModel.inUse}
              onPress={() => run(ENGINE, () => actions.unload())}
              accessibilityLabel={`Unload ${engine.name} from memory`} /> : null}
            {engine.status ? <Text accessibilityLiveRegion="polite" numberOfLines={1} style={styles.fetching}>{engine.status}</Text> : null}
            {engine.back ? <Button label={engine.back} disabled={busy === ENGINE} onPress={() => run(ENGINE, actions.resetEngine)} /> : null}
            {engine.update ? <Button label={engine.update} primary disabled={busy === ENGINE} onPress={() => run(ENGINE, actions.updateEngine)} /> : null}
            {engine.check ? <Button label="Check for updates" disabled={busy === ENGINE} onPress={() => run(ENGINE, actions.checkEngine)} /> : null}
          </View>
        </View>
        {local.engine?.error ? <Text selectable accessibilityRole="alert" style={styles.failed}>{local.engine.error}</Text> : null}
      </View> : null}
      <View style={[styles.setting, !macos && styles.last]}>
        <View style={styles.settingTop}>
          <Text style={styles.label}>Models folder</Text>
          {canOpenFolder ? <Button label="Open folder" icon="folder" onPress={() => openFolder(local.folder)} /> : null}
        </View>
        <View style={styles.below}><CommandBox command={local.folder} onCopy={() => copyText(local.folder)} label="the models folder's path" /></View>
      </View>
      {/* Only a Mac has the sandbox that keeps agents on local models off the internet. */}
      {macos ? <View style={[styles.setting, styles.last]}>
        <View style={styles.settingTop}>
          <View style={styles.copy}>
            <Text style={styles.label}>Internet access</Text>
            <Text style={styles.caption}>Let agents on local models use the internet.</Text>
          </View>
          <Switch label="Internet access for agents on local models" value={internet} onChange={onInternet} />
        </View>
      </View> : null}
    </View>
    {opened ? <ModelSettings model={opened} support={local.support} chosen={chosen[opened.id]} onClose={() => setOpen(null)}
      onChange={next => onChoose({...chosen, [opened.id]: next})} /> : null}
    {asking && asked ? <ConfirmDialog title={asked.title} body={asked.body} confirm={asking.kind === 'download' ? 'Download' : 'Delete'}
      onClose={() => setAsking(null)} onConfirm={() => run(asking.model.id, asking.kind === 'download' ? actions.download : actions.remove)} /> : null}
  </>;
}

const said = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause));

/** The engine's own place among the calls that are out: no model has this id. */
const ENGINE = '.engine';

/** One local model: its name and size, the line under them, and what can be done with it. Pressed, its settings.
 * One that is in memory says Loaded beside a green dot, with Unload, which waits while a turn uses the model. */
const LocalRow = memo(function LocalRow({model, support, busy, onOpen, onDownload, onCancel, onDelete, onUnload}: {
  model: LocalModel; support: LocalSupport; busy: boolean;
  onOpen: (model: LocalModel) => void;
  onDownload: (model: LocalModel) => void; onCancel: (model: LocalModel) => void; onDelete: (model: LocalModel) => void;
  onUnload: (model: LocalModel) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const {status, reason, danger, action} = localRow(model, support);
  const meta = [model.detail, sizeLabel(model.size)].filter(Boolean).join(' · ');
  const mark = verdict(model, support);
  return <Hoverable accessibilityRole="button" accessibilityLabel={`${model.name}, its settings`} onPress={() => onOpen(model)}
    style={({hovered, pressed}) => [styles.row, busy && action === 'delete' && styles.leaving, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.78}]}>
    <View style={styles.copy}>
      <View style={styles.nameRow}>
        <Text numberOfLines={1} style={styles.name}>{model.name}</Text>
        <Text numberOfLines={1} style={styles.meta}>{meta}</Text>
        {mark ? <Mark verdict={mark} /> : null}
      </View>
      {reason ? <Text selectable={danger} accessibilityRole={danger ? 'alert' : undefined} style={[styles.about, danger && {color: colors.danger}]}>{reason}</Text> : null}
    </View>
    {status ? <Text accessibilityLiveRegion="polite" numberOfLines={1} style={styles.fetching}>{status}</Text> : null}
    {model.loaded ? <View accessibilityLiveRegion="polite" style={styles.loaded}>
      <CircleDot size={7} color={colors.pass} />
      <Text selectable={false} numberOfLines={1} style={styles.fetching}>Loaded</Text>
    </View> : null}
    {model.loaded ? <Button label="Unload" disabled={busy || model.inUse} onPress={() => onUnload(model)} accessibilityLabel={`Unload ${model.name} from memory`} /> : null}
    {action === 'cancel' ? <Button label="Cancel" disabled={busy} onPress={() => onCancel(model)} accessibilityLabel={`Cancel ${model.step === 'importing' ? 'importing' : 'downloading'} ${model.name}`} />
      : action === 'delete' ? <IconButton icon="trash" label={`Delete ${model.name}`} size={15} disabled={busy} onPress={() => onDelete(model)} />
      : action ? <Button label={action === 'resume' ? 'Resume' : 'Download'} disabled={busy} style={styles.install} onPress={() => onDownload(model)}
        accessibilityLabel={`${action === 'resume' ? 'Resume downloading' : 'Download'} ${model.name}`} />
      : null}
  </Hoverable>;
});

/** A model's settings: its context length and its KV cache's precision, kept at once; what it needs follows. */
function ModelSettings({model, support, chosen, onChange, onClose}: {
  model: LocalModel; support: LocalSupport; chosen?: LocalModelSettings;
  onChange: (next: LocalModelSettings) => void; onClose: () => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const mark = verdict(model, support);
  return <Dialog title={model.name} onClose={onClose} style={styles.dialog} actions={<Button label="Done" primary onPress={onClose} />}>
    <View style={styles.choice}>
      <Text style={styles.label}>Context length</Text>
      <Segmented label={`Context length of ${model.name}`} value={model.contexts.find(id => id === chosen?.context) ?? model.context} options={model.contexts.map(id => ({id, label: contextLabel(id)}))}
        onChange={context => onChange({...chosen, context})} />
    </View>
    <View style={styles.choice}>
      <Text style={styles.label}>KV cache</Text>
      <Segmented label={`KV cache of ${model.name}`} value={model.kvs.find(id => id === chosen?.kv) ?? model.kv} options={model.kvs.map(id => ({id, label: kvLabel(id)}))}
        onChange={kv => onChange({...chosen, kv})} />
    </View>
    <View style={styles.settingTop}>
      <View style={styles.copy}>
        <Text style={styles.label}>Allow subagents</Text>
        <Text style={styles.caption}>Let this model spawn subagents in direct messages.</Text>
      </View>
      <Switch label={`Allow subagents for ${model.name}`} value={chosen?.subagents ?? model.subagents}
        onChange={subagents => onChange({...chosen, subagents})} />
    </View>
    <View accessibilityLiveRegion="polite" style={styles.copy}>
      <View style={styles.nameRow}>
        <Text style={styles.about}>{needsWords(model)}</Text>
        {mark ? <Mark verdict={mark} /> : null}
      </View>
      {mark?.note ? <Text style={styles.about}>{mark.note}</Text> : null}
    </View>
  </Dialog>;
}

/** Whether a model is recommended for this computer, beside its name: green when it is. */
function Mark({verdict}: {verdict: LocalVerdict}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View style={[styles.mark, {backgroundColor: verdict.recommended ? colors.passTint : colors.failTint}]}>
    <Text selectable={false} numberOfLines={1} style={[styles.markText, {color: verdict.recommended ? colors.pass : colors.fail}]}>{verdict.label}</Text>
  </View>;
}

/** A line in place of the list: why this computer cannot run local models. */
function Note({children}: {children: string}) {
  const {colors} = useTheme();
  const styles = useStyles();
  return <View style={styles.row}><Text style={styles.note}>{children}</Text></View>;
}

const useStyles = themed(colors => StyleSheet.create({
  list: {borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, borderRadius: 12, overflow: 'hidden', backgroundColor: colors.raised},
  // The line under each row is drawn over the frame's own at the last one, where it does not show.
  row: {flexDirection: 'row', alignItems: 'center', gap: 14, minHeight: 52, paddingHorizontal: 16, paddingVertical: 10, marginBottom: -StyleSheet.hairlineWidth,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  leaving: {opacity: 0.45},
  copy: {flex: 1, minWidth: 0, gap: 2},
  nameRow: {flexDirection: 'row', alignItems: 'center', gap: 8},
  name: {flexShrink: 0, maxWidth: '100%', fontSize: 14, lineHeight: 19, fontWeight: '500', color: colors.text},
  meta: {flexShrink: 1, fontSize: 12.5, lineHeight: 19, color: colors.muted},
  about: {fontSize: 12.5, lineHeight: 17, color: colors.secondary},
  mark: {flexShrink: 0, borderRadius: 5, paddingHorizontal: 6, paddingVertical: 1.5},
  markText: {fontSize: 11, lineHeight: 14, fontWeight: '600'},
  fetching: {flexShrink: 0, fontSize: 13, color: colors.secondary, fontVariant: ['tabular-nums']},
  loaded: {flexShrink: 0, flexDirection: 'row', alignItems: 'center', gap: 6},
  note: {flex: 1, fontSize: 13.5, lineHeight: 19, color: colors.muted},
  // Download and Resume take each other's place.
  install: {minWidth: 92},
  footer: {flexDirection: 'row', justifyContent: 'flex-end', gap: 8, marginTop: 12, marginBottom: 18},
  group: {borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, borderRadius: 12, marginBottom: 18, backgroundColor: colors.raised},
  setting: {paddingHorizontal: 16, paddingVertical: 11, borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  last: {borderBottomWidth: 0},
  settingTop: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 16, minHeight: 30},
  label: {fontSize: 14, color: colors.text},
  caption: {fontSize: 12.5, lineHeight: 17, color: colors.muted},
  engine: {flexShrink: 0, flexDirection: 'row', alignItems: 'center', gap: 10},
  failed: {marginTop: 6, fontSize: 12.5, lineHeight: 17, color: colors.danger},
  below: {marginTop: 10},
  dialog: {width: 480, maxWidth: '100%'},
  choice: {gap: 8},
}));
