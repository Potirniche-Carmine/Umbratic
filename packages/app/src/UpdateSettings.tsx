import React, {useEffect, useState, useSyncExternalStore, type ReactNode} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {Button} from './controls';
import {ConfirmDialog} from './Dialog';
import {serverVersionDiffers} from './environments';
import {linux, updateLinux} from './host';
import type {UpdateStep} from './protocol';
import {themed, useTheme} from './theme';
import {updatePresentation, type UpdateController, type UpdateSnapshot} from './updateFlow';
import {installUpdate, selfUpdating, updates} from './updateHost';

/**
 * The Updates section of Settings: the version, what the last check found, and the one button for the next step:
 * check, download, restart. A restart while a team works asks first, since it stops the team.
 */
export function UpdateSettings({version, working, controller = updates}: {
  version: string; working: boolean; controller?: UpdateController;
}) {
  const styles = useStyles();
  if (linux && controller === updates) return <LinuxUpdates version={version} working={working} />;
  if (!selfUpdating && controller === updates) {
    return <View style={styles.plain}>
      <Text style={styles.title}>Umbratic {version}</Text>
      <Text style={styles.status}>Updates come with the desktop app.</Text>
    </View>;
  }
  return <LocalUpdates version={version} working={working} controller={controller} />;
}

function UpdateRow({title, status, error, button, confirm, children}: {
  title: string; status?: string; error?: boolean;
  button?: {label: string; primary?: boolean; disabled?: boolean; onPress: () => void};
  confirm?: {title: string; body: string; label: string; onConfirm: () => void; onClose: () => void};
  children?: ReactNode;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View style={styles.block}>
    <View style={styles.row}>
      <View style={styles.copy}>
        <Text style={styles.title} accessibilityLiveRegion="polite">{title}</Text>
        {status ? <Text accessibilityRole={error ? 'alert' : undefined} accessibilityLiveRegion="polite"
          style={[styles.status, error && {color: colors.danger}]}>{status}</Text> : null}
      </View>
      {button ? <Button label={button.label} primary={button.primary} disabled={button.disabled} onPress={button.onPress} style={styles.action} /> : null}
    </View>
    {children}
    {confirm ? <ConfirmDialog title={confirm.title} body={confirm.body} confirm={confirm.label} onClose={confirm.onClose} onConfirm={confirm.onConfirm} /> : null}
  </View>;
}

/** On Linux, Update runs the install command again and starts Umbratic as the new version. */
function LinuxUpdates({version, working}: {version: string; working: boolean}) {
  const [updating, setUpdating] = useState(false);
  const [said, setSaid] = useState<{text: string; error: boolean} | null>(null);
  const [asking, setAsking] = useState(false);
  const update = () => {
    setUpdating(true);
    setSaid(null);
    void updateLinux().then(
      () => { setUpdating(false); setSaid({text: 'No updates available.', error: false}); },
      cause => { setUpdating(false); setSaid({text: cause instanceof Error ? cause.message : String(cause), error: true}); },
    );
  };
  return <UpdateRow
    title={`Umbratic ${version}`} status={said?.text} error={said?.error}
    button={{label: updating ? 'Updating…' : 'Update', primary: true, disabled: updating, onPress: () => { if (working) setAsking(true); else update(); }}}
    confirm={asking ? {title: 'Update Umbratic?', body: 'A team is still working. Updating restarts Umbratic and stops it.', label: 'Update', onConfirm: update, onClose: () => setAsking(false)} : undefined}
  />;
}

function LocalUpdates({version, working, controller}: {version: string; working: boolean; controller: UpdateController}) {
  const snapshot = useSyncExternalStore(controller.subscribe, controller.getSnapshot);
  const step = (next: UpdateStep) => { void (next === 'restart' ? controller.restart(installUpdate) : controller[next]()); };
  return <UpdateFlow version={version} working={working} snapshot={snapshot} onStep={step} />;
}

/** A paired computer's updater, driven from here: what its window says, and the steps it is asked to take. */
export type RemoteUpdater = {
  onUpdate(heard: (state: UpdateSnapshot | null) => void): () => void;
  askUpdate(step: UpdateStep): Promise<unknown>;
};

/** State and action for Settings › Updates & about on an SSH server, which has no app updater of its own. */
export type ServerUpdater = {version: string; localVersion: string; updating: boolean; error: string; onUpdate: () => void};

/** Settings › Updates & about for a server over SSH: shows its version against this computer's and updates it over SSH. */
export function ServerUpdateSettings({name, working, server}: {name: string; working: boolean; server: ServerUpdater}) {
  const [asking, setAsking] = useState(false);
  const outdated = serverVersionDiffers(server.version, server.localVersion);
  const title = server.version ? `Umbratic ${server.version}` : `Umbratic on ${name}`;
  const status = server.updating ? 'Updating…' : server.error || (outdated ? `This computer has ${server.localVersion}.` : 'Up to date.');
  const showButton = server.updating || outdated || Boolean(server.error);
  return <UpdateRow
    title={title} status={status} error={!server.updating && Boolean(server.error)}
    button={showButton ? {
      label: server.updating ? 'Updating…' : outdated ? 'Update' : 'Try again',
      primary: outdated && !server.error,
      disabled: server.updating,
      onPress: () => { if (!server.updating) { if (working) setAsking(true); else server.onUpdate(); } },
    } : undefined}
    confirm={asking ? {title: 'Update server?', body: "A team is still working. Updating restarts the server's engine and stops it.", label: 'Update', onConfirm: server.onUpdate, onClose: () => setAsking(false)} : undefined}
  />;
}

/** Settings › Updates & about for another computer: its version and the same one button, which its own window acts on. */
export function RemoteUpdateSettings({name, working, updater}: {name: string; working: boolean; updater: RemoteUpdater}) {
  const styles = useStyles();
  const [state, setState] = useState<UpdateSnapshot | null | undefined>(undefined);
  const [error, setError] = useState('');
  useEffect(() => updater.onUpdate(next => { setState(next); setError(''); }), [updater]);
  if (state === undefined) return <View style={styles.plain} />;
  if (!state) {
    return <View style={styles.plain}>
      <Text style={styles.title}>Umbratic on {name}</Text>
      <Text style={styles.status}>Open Umbratic on {name} to update it from here.</Text>
    </View>;
  }
  const step = (next: UpdateStep) => {
    setError('');
    void updater.askUpdate(next).catch(cause => setError(cause instanceof Error ? cause.message : String(cause)));
  };
  return <UpdateFlow version={state.build?.version ?? ''} working={working} snapshot={error ? {...state, error} : state} onStep={step} />;
}

function UpdateFlow({version, working, snapshot, onStep}: {
  version: string; working: boolean; snapshot: UpdateSnapshot; onStep: (step: UpdateStep) => void;
}) {
  const styles = useStyles();
  const view = updatePresentation(snapshot);
  const [asking, setAsking] = useState(false);
  const {native} = snapshot;
  const progress = native.status === 'downloading' && typeof native.progress === 'number' && Number.isFinite(native.progress)
    ? Math.max(0, Math.min(1, native.progress)) : null;
  const restart = () => onStep('restart');
  const press = () => {
    if (view.disabled) return;
    if (view.press === 'restart') { if (working) setAsking(true); else restart(); }
    else onStep(view.press);
  };
  return <UpdateRow
    title={view.title === 'Umbratic' ? `Umbratic ${version}` : view.title}
    status={view.status || undefined} error={view.error}
    button={{label: view.label, primary: view.primary, disabled: view.disabled, onPress: press}}
    confirm={asking ? {title: 'Restart to update?', body: 'A team is still working. Restarting stops it.', label: 'Restart', onConfirm: restart, onClose: () => setAsking(false)} : undefined}>
    {(native.status === 'downloading' || native.status === 'verifying') && <View accessibilityRole="progressbar"
      accessibilityLabel={native.status === 'verifying' ? 'Verifying the update' : 'Downloading the update'}
      accessibilityValue={progress === null ? undefined : {min: 0, max: 100, now: Math.round(progress * 100)}} style={styles.track}>
      <View style={[styles.fill, {width: `${Math.round((native.status === 'verifying' ? 1 : progress ?? 0.08) * 100)}%`}]} />
    </View>}
  </UpdateRow>;
}

const useStyles = themed(colors => StyleSheet.create({
  block: {},
  plain: {minHeight: 44, justifyContent: 'center', gap: 3},
  row: {flexDirection: 'row', alignItems: 'center', gap: 16, minHeight: 44},
  copy: {flex: 1, gap: 3},
  title: {fontSize: 14, fontWeight: '500', color: colors.text},
  status: {fontSize: 13, lineHeight: 18, color: colors.muted},
  action: {minWidth: 150, flexShrink: 0},
  // Over the block's lower edge, in the padding of its frame: it comes and goes without moving a row.
  track: {position: 'absolute', left: 0, right: 0, bottom: -8, height: 4, borderRadius: 2, backgroundColor: colors.fill, overflow: 'hidden'},
  fill: {height: 4, borderRadius: 2, backgroundColor: colors.ink},
}));
