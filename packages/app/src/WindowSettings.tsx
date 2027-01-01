import React, {useEffect, useMemo, useRef} from 'react';
import {Animated, StyleSheet} from 'react-native';
import type {Elsewhere} from './Computers';
import {isLinuxEngine} from './environments';
import {linux} from './host';
import type {Settings, Snapshot} from './protocol';
import {SettingsPage} from './SettingsPage';
import {themed} from './theme';
import {installUpdate, selfUpdating, updates} from './updateHost';
import type {Actions, EngineApi} from './useEngine';
import {useFade} from './windowMotion';
import type {Moves, Now} from './windowMoves';
import type {ChangeUi, Ui} from './windowUi';

/** This computer's window says where its updater stands, and takes the steps a paired computer asks for. */
export function useSharedUpdater(actions: Actions, on: boolean) {
  useEffect(() => {
    if (!on || !selfUpdating) return;
    let said = '';
    const report = () => {
      const state = updates.getSnapshot();
      const wire = JSON.stringify(state);
      if (wire !== said) { said = wire; actions.reportUpdate(state); }
    };
    const offs = [updates.subscribe(report), actions.onUpdateAsked(step => {
      void (step === 'restart' ? updates.restart(installUpdate) : updates[step]());
    })];
    report();
    return () => offs.forEach(off => off());
  }, [on, actions]);
}

/** What Settings asks of the engine, by the page that asks. */
function settingsActions(actions: Actions, {browse}: Moves) {
  const {remote} = actions;
  return {
    providers: {
      onRefresh: actions.refreshProviders, onInstall: actions.install, onUpdate: actions.update, onSignIn: actions.signIn, onSignOut: actions.signOut,
      onSubmitCode: actions.submitCode, onCancel: actions.cancel,
    },
    extensions: {load: actions.extensions, listen: actions.onExtensions, search: actions.plugins, change: actions.extend, readSkill: actions.readSkill},
    local: {
      list: actions.localModels, listen: actions.onLocal, download: actions.downloadLocal, cancel: actions.cancelLocal, remove: actions.removeLocal,
      unload: actions.unloadLocal, import: actions.importLocal, dictation: actions.setDictationModel,
      checkEngine: actions.checkLocalEngine, updateEngine: actions.updateLocalEngine, resetEngine: actions.resetLocalEngine,
      // A GGUF file is chosen with the folder browser every host has, from the home folder.
      pick: (choose: (path: string) => void) => browse(true, undefined, choose),
    },
    remote: {
      get: () => remote('remote.get', {}), listen: actions.onRemote, set: (on: boolean) => remote('remote.set', {on}),
      tailscale: () => remote('remote.tailscale', {}), relay: (origin: string) => remote('remote.relay', {origin}),
      forget: () => remote('remote.forget', {}), pair: () => remote('remote.pair', {}), revoke: (id: string) => remote('remote.revoke', {id}),
    },
    updates: {onUpdate: actions.onUpdate, askUpdate: actions.askUpdate},
  };
}

/** Settings, over the window. It stays as it was while it fades. */
export function WindowSettings({api, home, now, moves, change, snapshot, elsewhere}: {
  api: EngineApi; home: Actions; now: Now; moves: Moves; change: ChangeUi; snapshot: Snapshot; elsewhere?: Elsewhere;
}) {
  const styles = useStyles();
  const {actions} = api;
  const {may} = now;
  const open = !!now.ui.settings;
  const last = useRef<NonNullable<Ui['settings']>>({section: 'general', provider: null});
  if (now.ui.settings) last.current = now.ui.settings;
  const {section, provider} = last.current;
  const fade = useFade(open);
  const parts = useMemo(() => settingsActions(actions, moves), [actions, moves]);
  const away = !!elsewhere;
  const on = useMemo(() => ({
    section: (next: typeof section) => change(ui => ({settings: {section: next, provider: ui.settings?.provider ?? null}, recording: null})),
    provider: (next: typeof provider) => change(ui => ({settings: ui.settings && {...ui.settings, provider: next}})),
    record: (id: string | null) => change({recording: id ? {id, refusal: null} : null}),
    editProfile: () => change({dialog: {kind: 'profile'}}),
    // Which notifications show is this computer's own, whichever is on screen.
    set: ({notifications, ...rest}: Partial<Settings>) => {
      if (notifications) (away ? home : actions).setSettings({notifications});
      if (Object.keys(rest).length) actions.setSettings(rest);
    },
  }), [change, away, home, actions]);
  // Another computer's Umbratic is updated by its own window: this one sees where it stands and asks it to act. A
  // server over SSH needs none, since it is set up again with this computer's version as it connects.
  const updater = elsewhere && !elsewhere.ssh && elsewhere.fullControl ? parts.updates : undefined;
  const manualProviderUpdate = isLinuxEngine(snapshot, {localLinux: linux, away, ssh: elsewhere?.ssh});
  if (!fade) return null;
  return <Animated.View pointerEvents={open ? 'auto' : 'none'} accessibilityElementsHidden={!open}
    importantForAccessibility={open ? 'auto' : 'no-hide-descendants'} style={[styles.over, fade]}>
    <SettingsPage section={section} onSection={on.section} provider={provider} onProvider={on.provider}
      settings={now.settings} error={api.settingsError} onSet={on.set} active={open} onClose={moves.closeSettings} onEditProfile={on.editProfile}
      extensions={parts.extensions} approvals={actions} local={parts.local} providers={parts.providers}
      remote={!elsewhere || elsewhere.ssh ? parts.remote : undefined} awayName={elsewhere?.name} manualProviderUpdate={manualProviderUpdate} awayUpdates={updater} serverUpdates={elsewhere?.server?.update}
      extensionsByProvider={api.extensionsByProvider} skills={api.skills} automations={api.automations}
      onOpenSkill={may('skills.get', moves.openSkill)} onRemoveSkill={may('skills.remove', actions.removeSkill)}
      onAskLimits={actions.askLimits} onOpenSkillFile={moves.openGiven}
      providerList={snapshot.providers} version={snapshot.version} dataPath={snapshot.data} browser={snapshot.browser} onDownloadBrowser={actions.downloadBrowser}
      readLogs={away ? undefined : actions.readLogs} working={now.channels.some(item => item.working)}
      recording={now.ui.recording} onRecord={on.record} />
  </Animated.View>;
}

const useStyles = themed(colors => StyleSheet.create({over: {...StyleSheet.absoluteFillObject, zIndex: 2, backgroundColor: colors.bg}}));
