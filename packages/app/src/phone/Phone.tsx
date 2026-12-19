/**
 * The iPhone app: pairs with a computer through the relay (`docs/remote.md`), then shows its channels and chats, the
 * Board and each chat through the same `useEngine` as the desktop, over the remote link.
 */
import React, {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {ActivityIndicator, Alert, AppState, KeyboardAvoidingView, Linking, Pressable, SafeAreaView, StatusBar, StyleSheet, Text, View} from 'react-native';
import {summary} from '../attention';
import type {BoardCard} from '../boardColumns';
import type {Channel, Seat} from '../protocol';
import {PortalHost} from '../Portal';
import {newPairing, readPairing, RemoteEngine, type RemoteState, type StoredPairing} from '../remote/client';
import {parsePairInput, relayHost} from '../remote/pairing';
import {ThemeProvider, themed, useTheme} from '../theme';
import {useEngine} from '../useEngine';
import type {StepsSource} from '../Work';
import {ChatScreen, TaskScreen} from './ChatScreen';
import {BoardList, Home, NewChat, PhoneSettings, stateWords} from './Lists';
import {deviceName, forget, installSystemRandom, keep, readKept} from './native';
import {Pair} from './Pair';
import {Stack} from './Stack';
import {WideButton} from './ui';

let randomError: string | null = null;
try { installSystemRandom(); } catch (cause) { randomError = cause instanceof Error ? cause.message : String(cause); }

export default function Phone() {
  return <ThemeProvider theme="system" syncNative={false}>
    <PortalHost><Root /></PortalHost>
  </ThemeProvider>;
}

type Kept = {kind: 'reading'} | {kind: 'locked'; message: string} | {kind: 'none'} | {kind: 'paired'; pairing: StoredPairing};

function Root() {
  const {dark} = useTheme(); const styles = useStyles();
  const [kept, setKept] = useState<Kept>({kind: 'reading'});
  const [error, setError] = useState<string | null>(randomError);

  const read = useCallback(() => {
    setKept({kind: 'reading'});
    readKept().then(text => {
      let pairing: StoredPairing | null = null;
      try { pairing = text ? readPairing(JSON.parse(text)) : null; } catch { pairing = null; }
      setKept(pairing ? {kind: 'paired', pairing} : {kind: 'none'});
    }, cause => setKept({kind: 'locked', message: cause instanceof Error ? cause.message : String(cause)}));
  }, []);
  useEffect(read, [read]);

  /** Pairs with what a QR link or 16-word phrase names once the person confirms. Returns an error message or null. */
  const offer = useCallback((text: string, address?: string): string | null => {
    const parsed = parsePairInput(text, {address, debug: __DEV__});
    if (!parsed.ok) return parsed.error;
    const link = parsed.pairing;
    Alert.alert(`Pair with ${relayHost(link.relay)}?`, undefined, [
      {text: 'Cancel', style: 'cancel'},
      {text: 'Pair', onPress: () => {
        if (randomError) { setError(randomError); return; }
        let pairing: StoredPairing;
        try { pairing = newPairing(link); } catch (cause) { setError(cause instanceof Error ? cause.message : String(cause)); return; }
        keep(JSON.stringify(pairing)).then(() => { setError(null); setKept({kind: 'paired', pairing}); },
          cause => setError(cause instanceof Error ? cause.message : String(cause)));
      }},
    ]);
    return null;
  }, []);

  // umbratic://pair?… from the camera, Safari or another app: asked about, never taken by itself.
  useEffect(() => {
    Linking.getInitialURL().then(url => { if (url) offer(url); }, () => undefined);
    const listening = Linking.addEventListener('url', ({url}) => { offer(url); });
    return () => listening.remove();
  }, [offer]);

  const unpair = useCallback(() => {
    forget().then(() => setKept({kind: 'none'}), cause => setError(cause instanceof Error ? cause.message : String(cause)));
  }, []);

  let body: React.ReactNode;
  if (kept.kind === 'reading') body = <View style={styles.center}><ActivityIndicator /></View>;
  else if (kept.kind === 'locked') body = <View style={[styles.center, styles.padded]}>
    {kept.message ? <Text accessibilityRole="alert" style={styles.why}>{kept.message}</Text> : null}
    <WideButton label="Unlock" onPress={read} />
  </View>;
  else if (kept.kind === 'none') body = <Pair onLink={offer} error={error} />;
  else body = <Paired key={kept.pairing.pairingId} pairing={kept.pairing} onUnpair={unpair}
    onKept={pairing => { if (pairing) keep(JSON.stringify(pairing)).catch(() => undefined); else forget().catch(() => undefined); }} />;
  // Fills the window, so the keyboard's top is where its padding ends.
  return <KeyboardAvoidingView behavior="padding" style={styles.root}>
    <SafeAreaView style={styles.fill}>
      <StatusBar barStyle={dark ? 'light-content' : 'dark-content'} />
      {body}
    </SafeAreaView>
  </KeyboardAvoidingView>;
}

type Screen =
  | {kind: 'chat'}
  | {kind: 'task'; channelId: string; taskId: string}
  | {kind: 'board'}
  | {kind: 'new'}
  | {kind: 'settings'};

/** Everything while paired: the link through the relay, and the screens over it. */
function Paired({pairing, onKept, onUnpair}: {pairing: StoredPairing; onKept: (pairing: StoredPairing | null) => void; onUnpair: () => void}) {
  const styles = useStyles();
  const keptRef = useRef(onKept);
  keptRef.current = onKept;
  // One link for this pairing; what it changes of the pairing is kept, but does not make another.
  const link = useMemo(() => new RemoteEngine({pairing, name: deviceName, onPairing: updated => keptRef.current(updated)}),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [pairing.pairingId]);
  useEffect(() => () => link.close(), [link]);
  const [state, setState] = useState<RemoteState>(link.state);
  useEffect(() => link.onState(setState), [link]);
  useEffect(() => {
    // `inactive` is Control Center or a system question over the app: the room is kept.
    const listening = AppState.addEventListener('change', next => { if (next !== 'inactive') link.setActive(next === 'active'); });
    return () => listening.remove();
  }, [link]);

  const api = useEngine(useMemo(() => ({link}), [link]));
  const {snapshot, actions, settings} = api;
  const [screens, setScreens] = useState<Screen[]>([]);
  // The list is the first screen: nothing is open, so nothing is read by being looked at.
  useEffect(() => { actions.goHome(); }, [actions]);
  const screensRef = useRef(screens);
  screensRef.current = screens;
  const push = useCallback((screen: Screen) => setScreens(current => [...current, screen]), []);
  const pop = useCallback(() => {
    const next = screensRef.current.slice(0, -1);
    if (!next.some(screen => screen.kind === 'chat')) actions.goHome();
    setScreens(next);
  }, [actions]);

  const computer = state.computer?.name ?? pairing.computerName ?? relayHostOf(pairing);
  const words = stateWords(state, computer);
  const channels = snapshot?.channels;
  const providers = snapshot?.providers ?? [];
  const channel = api.channel;
  const openChannel = useCallback((target: Channel) => { actions.open(target.id); push({kind: 'chat'}); }, [actions, push]);
  const openCard = useCallback((card: BoardCard) => {
    if (card.kind === 'task') { actions.open(card.task.channelId); push({kind: 'chat'}); push({kind: 'task', channelId: card.task.channelId, taskId: card.task.id}); return; }
    actions.open(card.kind === 'automation' ? card.automation.channelId : card.channel.id);
    push({kind: 'chat'});
  }, [actions, push]);
  const startChat = useCallback((seat: Seat) => {
    actions.openDm(seat);
    setScreens(current => [...current.filter(screen => screen.kind !== 'new'), {kind: 'chat'}]);
  }, [actions]);
  const steps = useMemo<StepsSource>(() => ({
    load: (runId, handle, options) => actions.loadSteps(runId, handle, options, channel?.id),
    listen: actions.onStep,
    cached: (runId, handle) => actions.cachedSteps(runId, handle, channel?.id),
    cache: (runId, handle, list, hasMore) => actions.cacheSteps(runId, handle, list, hasMore, channel?.id),
    watch: target => actions.watchSteps(target, channel?.id),
  }), [actions, channel?.id, api.reloads]);

  if (state.kind === 'unpaired' || state.kind === 'failed') {
    return <View style={[styles.center, styles.padded]}>
      <Text style={styles.big}>{words}</Text>
      <WideButton label="Pair again" onPress={onUnpair} />
    </View>;
  }

  const render = (screen: Screen): React.ReactNode => {
    if (screen.kind === 'board') {
      return <BoardList tasksById={api.tasksById} channels={channels ?? []} automations={api.automations} settings={settings} onCard={openCard} />;
    }
    if (screen.kind === 'new') return <NewChat providers={providers} onPick={startChat} />;
    if (screen.kind === 'settings') return <PhoneSettings computer={computer} state={state} onUnpair={() => { link.close(); onUnpair(); }} />;
    if (screen.kind === 'task') {
      const task = api.tasksById[screen.channelId]?.find(item => item.id === screen.taskId);
      const owner = channels?.find(item => item.id === screen.channelId);
      if (!task) return <View style={styles.center}><ActivityIndicator /></View>;
      return <TaskScreen task={task} messages={api.messagesById[screen.channelId]} agents={owner?.team?.agents ?? snapshot?.team.agents ?? []}
        providers={providers} onDiff={() => actions.taskDiff(screen.channelId, screen.taskId)} />;
    }
    if (!channel) return <View style={styles.center}><ActivityIndicator /></View>;
    return <ChatScreen channel={channel} teamAgents={channel.team?.agents ?? snapshot?.team.agents ?? []} providers={providers}
      userName={settings.userName} messages={api.messagesById[channel.id]} tasks={api.tasksById[channel.id]} activity={api.activityById[channel.id]}
      loading={!!api.loadingById[channel.id]} hasMoreEarlier={!!api.hasMoreById[channel.id]} loadingEarlier={!!api.loadingEarlierById[channel.id]}
      automations={api.automations} steps={steps} connected={state.kind === 'ready'} error={api.error} onDismissError={actions.dismissError}
      onLoadEarlier={() => actions.loadEarlierMessages(channel.id)}
      onSend={(body, images) => actions.send(body, images, channel.id)} onStop={() => actions.stop(channel.id)}
      onAllow={(id, allow, answers) => actions.allow(channel.id, id, allow, answers)}
      onOpenTask={taskId => push({kind: 'task', channelId: channel.id, taskId})}
      onTranscribe={audio => actions.transcribeDictation(audio)}
      onNewChat={channel.kind === 'dm' ? () => { void actions.newChat(channel.id); } : undefined} />;
  };

  const home = <Home title={computer} channels={channels} providers={providers} boardDot={!!channels && summary(channels) === 'waiting'}
    onOpen={openChannel} onBoard={() => push({kind: 'board'})} onNew={() => push({kind: 'new'})} onSettings={() => push({kind: 'settings'})} />;
  const stacked = [{key: 'home', node: home}, ...screens.map((screen, index) => ({key: `${index}-${screen.kind}`, node: render(screen)}))];
  const waiting = state.kind === 'paused' || state.kind === 'replaced';
  return <View style={styles.fill}>
    {words ? <Pressable accessibilityRole={waiting ? 'button' : undefined} disabled={!waiting} onPress={() => link.resume()}
      style={({pressed}) => [styles.banner, pressed && styles.pressed]}>
      {state.kind === 'connecting' ? <ActivityIndicator size="small" /> : null}
      <Text accessibilityRole="alert" style={styles.bannerText}>{words}</Text>
    </Pressable> : null}
    <Stack screens={stacked} onPop={pop} />
  </View>;
}

function relayHostOf(pairing: StoredPairing): string {
  return relayHost(pairing.relay);
}

const useStyles = themed(colors => StyleSheet.create({
  root: {flex: 1, backgroundColor: colors.bg},
  fill: {flex: 1},
  center: {flex: 1, alignItems: 'center', justifyContent: 'center', gap: 20},
  padded: {paddingHorizontal: 24, alignItems: 'stretch'},
  why: {fontSize: 15, color: colors.secondary, textAlign: 'center'},
  big: {fontSize: 20, fontWeight: '600', color: colors.text, textAlign: 'center'},
  banner: {minHeight: 36, flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 8, paddingHorizontal: 16, paddingVertical: 8, backgroundColor: colors.panel, borderBottomWidth: StyleSheet.hairlineWidth, borderBottomColor: colors.hairline},
  bannerText: {fontSize: 14, color: colors.secondary, textAlign: 'center'},
  pressed: {opacity: 0.6},
}));
