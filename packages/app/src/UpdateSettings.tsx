import React, {useState, useSyncExternalStore} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {Button} from './controls';
import {ConfirmDialog} from './Dialog';
import {linux} from './host';
import {themed, useTheme} from './theme';
import {installUpdate, selfUpdating, updates} from './updateHost';
import {updatePresentation, type UpdateController} from './updateFlow';

/**
 * The Updates section of Settings: the version, what the last check found, and the one button for the next step:
 * check, download, restart. A restart while a team works asks first, since it stops the team.
 */
export function UpdateSettings({version, working, controller = updates}: {
  version: string; working: boolean; controller?: UpdateController;
}) {
  const styles = useStyles();
  if (!selfUpdating && controller === updates) {
    return <View style={styles.plain}>
      <Text style={styles.title}>Umbratic {version}</Text>
      <Text style={styles.status}>{linux ? 'Update with yay -Syu or the install command.' : 'Updates come with the desktop app.'}</Text>
    </View>;
  }
  return <UpdateFlow version={version} working={working} controller={controller} />;
}

function UpdateFlow({version, working, controller}: {version: string; working: boolean; controller: UpdateController}) {
  const {colors} = useTheme(); const styles = useStyles();
  const snapshot = useSyncExternalStore(controller.subscribe, controller.getSnapshot);
  const view = updatePresentation(snapshot);
  const [asking, setAsking] = useState(false);
  const native = snapshot.native;
  const progress = native.status === 'downloading' && Number.isFinite(native.progress) ? Math.max(0, Math.min(1, native.progress!)) : null;
  const restart = () => { void controller.restart(installUpdate); };
  const press = () => {
    if (view.disabled) return;
    if (view.press === 'restart') { if (working) setAsking(true); else restart(); }
    else void controller[view.press]();
  };
  return <View style={styles.block}>
    <View style={styles.row}>
      <View style={styles.copy}>
        <Text style={styles.title} accessibilityLiveRegion="polite">{view.title === 'Umbratic' ? `Umbratic ${version}` : view.title}</Text>
        {!!view.status && <Text accessibilityRole={view.error ? 'alert' : undefined} accessibilityLiveRegion="polite"
          style={[styles.status, view.error && {color: colors.danger}]}>{view.status}</Text>}
      </View>
      <Button label={view.label} primary={view.primary} disabled={view.disabled} onPress={press} style={styles.action} />
    </View>
    {(native.status === 'downloading' || native.status === 'verifying') && <View accessibilityRole="progressbar"
      accessibilityLabel={native.status === 'verifying' ? 'Verifying the update' : 'Downloading the update'}
      accessibilityValue={progress === null ? undefined : {min: 0, max: 100, now: Math.round(progress * 100)}} style={styles.track}>
      <View style={[styles.fill, {width: `${Math.round((native.status === 'verifying' ? 1 : progress ?? 0.08) * 100)}%`}]} />
    </View>}
    {asking && <ConfirmDialog title="Restart to update?" body="A team is still working. Restarting stops it." confirm="Restart"
      onClose={() => setAsking(false)} onConfirm={restart} />}
  </View>;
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
