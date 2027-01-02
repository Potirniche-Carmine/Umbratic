/**
 * The iPhone app: pairs with one computer or more through the relay (`docs/remote.md`), then shows the open one's
 * projects, their chats and direct chats, the Board and each chat through the same `useEngine` as the desktop, over
 * the remote link. One computer is open at a time; the others wait under Environments.
 */
import React, {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {ActionSheetIOS, ActivityIndicator, Alert, Animated, AppState, KeyboardAvoidingView, Linking, Pressable, SafeAreaView, StatusBar, StyleSheet, Text, View} from 'react-native';
import {summary} from '../attention';
import type {BoardCard} from '../boardColumns';
import type {Artifact, Automation, Channel, Project, Seat} from '../protocol';
import {PortalHost} from '../Portal';
import {EASE_OUT, useReducedMotion} from '../motion';
import {dmModels} from '../dms';
import {newSeed} from '../projectArt';
import {automationTargetChannel} from '../projects';
import {deletingWords} from '../schedules';
import {newPairing, RemoteEngine, type RemoteState, type StoredPairing} from '../remote/client';
import {parsePairInput, relayHost} from '../remote/pairing';
import {useLinkState} from '../remote/useLinkState';
import {onNotificationClick, type NotificationTarget} from '../host';
import {chooseNotices} from '../notify';
import {ThemeProvider, themed, useTheme} from '../theme';
import {DEFAULT, effortKey, teamSetup} from '../team';
import {useEngine} from '../useEngine';
import {stepsOf, usePerChat} from '../perChat';
import {ChatScreen, TaskScreen} from './ChatScreen';
import {addComputer, type Computer, computerName, type Computers, openComputer, readComputers, removeComputer, renameComputer,
  switchComputer, updateComputer} from './computers';
import {LimitsScreen} from './LimitsScreen';
import {BoardList, DmChats, Home, ProjectScreen, stateWords} from './Lists';
import {ModelSelectScreen, type ModelSelectProps} from './ModelSelect';
import {askToNotify, deviceName, endAwhile, forget, installSystemRandom, keep, keepAwhile, keepPrefs, keptPrefs, noticeStatus, readKept} from './native';
import {ArchivedScreen} from './ArchivedScreen';
import {ArtifactScreen, ArtifactsScreen} from './ArtifactsScreen';
import {AutomationScreen} from './AutomationScreen';
import {NotesScreen} from './NotesScreen';
import {Pair} from './Pair';
import {isFirstPairing, PAIRING_WAIT_MAX_MS, pairingWaitLabel, phoneConnectingLabel, phoneConnectionBanner, type PhoneBanner} from './pairingStatus';
import {parsePrefs, type PhonePrefs} from './prefs';
import {PhoneSettings} from './Settings';
import {Stack} from './Stack';
import {NewProjectScreen, TeamScreen} from './TeamScreen';
import {pruneScreens} from './teamHelpers';
import {BAR, Bar, WideButton} from './ui';

let randomError: string | null = null;
try { installSystemRandom(); } catch (cause) { randomError = cause instanceof Error ? cause.message : String(cause); }

/** How long the link stays up after the app is left, so what finishes meanwhile is told: less than the half minute iOS
 * gives an app that was left. */
const LINGER_MS = 25_000;
/** Brief window after closing the WebSocket so iOS flushes the close frame before ending its background task. */
const FLUSH_CLOSE_MS = 250;

export default function Phone() {
  // The phone's own settings: the same for every computer, kept on the phone.
  const [prefs, setPrefs] = useState<PhonePrefs>(() => parsePrefs(keptPrefs));
  const changePrefs = (next: PhonePrefs) => { setPrefs(next); keepPrefs(JSON.stringify(next)); };
  useEffect(() => { chooseNotices(prefs.notices); }, [prefs.notices]);
  return <ThemeProvider theme={prefs.theme} syncNative={false}>
    <PortalHost><Root prefs={prefs} onPrefs={changePrefs} /></PortalHost>
  </ThemeProvider>;
}

type Kept = {kind: 'reading'} | {kind: 'locked'; message: string} | {kind: 'kept'; computers: Computers};
/** A paired computer's link, where it stands, and the engine on it. */
type Linked = {link: RemoteEngine; state: RemoteState; api: ReturnType<typeof useEngine>};

function Root({prefs, onPrefs}: {prefs: PhonePrefs; onPrefs: (prefs: PhonePrefs) => void}) {
  const {dark} = useTheme(); const styles = useStyles();
  const [kept, setKept] = useState<Kept>({kind: 'reading'});
  const [error, setError] = useState<string | null>(randomError);
  const [pairingNow, setPairingNow] = useState(false);
  const [pendingTap, setPendingTap] = useState<NotificationTarget | null>(null);
  // Null until the Keychain was read: nothing is written over what it holds before then.
  const computersRef = useRef<Computers | null>(null);
  const linksRef = useRef<Map<string, RemoteEngine>>(new Map());
  const pendingUrlRef = useRef<string | null>(null);
  const pairTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(() => () => { if (pairTimerRef.current) clearTimeout(pairTimerRef.current); }, []);

  const read = useCallback(() => {
    setKept({kind: 'reading'});
    readKept().then(text => {
      computersRef.current = readComputers(text);
      setKept({kind: 'kept', computers: computersRef.current});
    }, cause => setKept({kind: 'locked', message: cause instanceof Error ? cause.message : String(cause)}));
  }, []);
  useEffect(read, [read]);

  /** Changes the list of computers, on screen and in the Keychain. */
  const change = useCallback((next: (computers: Computers) => Computers, after?: () => void) => {
    if (!computersRef.current) return;
    const computers = next(computersRef.current);
    if (computers === computersRef.current) return;
    computersRef.current = computers;
    setKept({kind: 'kept', computers});
    (computers.list.length ? keep(JSON.stringify(computers)) : forget()).then(after, cause => setError(cause instanceof Error ? cause.message : String(cause)));
  }, []);

  /** Pairs with what a QR link or 16-word phrase names once the person confirms, beside the computers already paired
   * with, and opens it. Returns an error message or null. */
  const offer = useCallback((text: string, address?: string): string | null => {
    const parsed = parsePairInput(text, {address, debug: __DEV__});
    if (!parsed.ok) return parsed.error;
    const link = parsed.pairing;
    Alert.alert(`Pair with ${relayHost(link.relay)}?`, undefined, [
      {text: 'Cancel', style: 'cancel'},
      {text: 'Pair', onPress: () => {
        if (randomError) { setError(randomError); return; }
        if (!computersRef.current) { Alert.alert('Unlock Umbratic, then pair again'); return; }
        // Let the spinner paint before key generation, Keychain write and the first claim/handshake.
        setPairingNow(true);
        if (pairTimerRef.current) clearTimeout(pairTimerRef.current);
        pairTimerRef.current = setTimeout(() => {
          pairTimerRef.current = null;
          let pairing: StoredPairing;
          try { pairing = newPairing(link); } catch (cause) {
            setPairingNow(false);
            setError(cause instanceof Error ? cause.message : String(cause));
            return;
          }
          change(computers => addComputer(computers, pairing), () => setError(null));
          setPairingNow(false);
        }, 0);
      }},
    ]);
    return null;
  }, [change]);

  // umbratic://pair?… from the camera, Safari or another app: asked about, never taken by itself.
  // If a cold launch opens via a pairing link while Face ID is still unlocking the Keychain, wait until unlocked.
  useEffect(() => {
    const incoming = (url: string) => {
      if (computersRef.current) offer(url);
      else pendingUrlRef.current = url;
    };
    Linking.getInitialURL().then(url => { if (url) incoming(url); }, () => undefined);
    const listening = Linking.addEventListener('url', ({url}) => { incoming(url); });
    return () => listening.remove();
  }, [offer]);

  useEffect(() => {
    if (kept.kind !== 'kept' || !pendingUrlRef.current) return;
    const url = pendingUrlRef.current;
    pendingUrlRef.current = null;
    offer(url);
  }, [kept.kind, offer]);

  const remove = useCallback((id: string) => change(computers => removeComputer(computers, id)), [change]);
  const rename = useCallback((id: string) => {
    const computer = computersRef.current?.list.find(item => item.pairing.pairingId === id);
    if (!computer) return;
    Alert.prompt('Rename', undefined, [
      {text: 'Cancel', style: 'cancel'},
      {text: 'Rename', onPress: (name?: string) => change(computers => renameComputer(computers, id, name ?? ''))},
    ], 'plain-text', computerName(computer));
  }, [change]);
  const menu = useCallback((id: string) => {
    const computer = computersRef.current?.list.find(item => item.pairing.pairingId === id);
    if (!computer) return;
    const name = computerName(computer);
    ActionSheetIOS.showActionSheetWithOptions({title: name, options: ['Rename…', 'Remove…', 'Cancel'], destructiveButtonIndex: 1, cancelButtonIndex: 2}, index => {
      if (index === 0) rename(id);
      else if (index === 1) Alert.alert(`Remove ${name}?`, undefined, [
        {text: 'Cancel', style: 'cancel'},
        {text: 'Remove', style: 'destructive', onPress: () => remove(id)},
      ]);
    });
  }, [rename, remove]);

  // With a notification wanted, paired links stay up a short while after the app is left, so what finishes meanwhile is told.
  const notices = prefs.notices;
  const linger = notices.questions || notices.tasks || notices.replies || notices.automations;
  const lingerRef = useRef(linger);
  lingerRef.current = linger;
  const hasComputers = kept.kind === 'kept' && kept.computers.list.length > 0;
  useEffect(() => {
    if (!hasComputers) return;
    let away = false;
    let gen = 0;
    let lingerTimer: ReturnType<typeof setTimeout> | null = null;
    let flushTimer: ReturnType<typeof setTimeout> | null = null;
    const clearTimers = () => {
      if (lingerTimer !== null) { clearTimeout(lingerTimer); lingerTimer = null; }
      if (flushTimer !== null) { clearTimeout(flushTimer); flushTimer = null; }
    };
    const setAllActive = (active: boolean) => {
      for (const link of linksRef.current.values()) link.setActive(active);
    };
    const disconnectAndEnd = (token: number, releaseAfterFlush: boolean) => {
      if (token !== gen || !away || AppState.currentState === 'active') return;
      clearTimers();
      setAllActive(false);
      if (!releaseAfterFlush) return;
      flushTimer = setTimeout(() => {
        flushTimer = null;
        if (token === gen) endAwhile();
      }, FLUSH_CLOSE_MS);
    };
    // `inactive` is Control Center or a system question over the app: the rooms are kept.
    const listening = AppState.addEventListener('change', next => {
      if (next === 'inactive') return;
      if (next === 'active') {
        gen++;
        away = false;
        clearTimers();
        endAwhile();
        setAllActive(true);
        return;
      }
      if (away) return;
      const token = ++gen;
      away = true;
      clearTimers();
      const expiring = keepAwhile();
      if (!lingerRef.current) {
        // Hold the background task briefly so iOS flushes the WebSocket close frames before suspending.
        disconnectAndEnd(token, true);
        return;
      }
      lingerTimer = setTimeout(() => {
        lingerTimer = null;
        disconnectAndEnd(token, true);
      }, LINGER_MS);
      void expiring.then(() => {
        // Native expirationHandler already ended its background task: only close if still away in this generation.
        disconnectAndEnd(token, false);
      });
    });
    return () => {
      gen++;
      clearTimers();
      listening.remove();
      endAwhile();
    };
  }, [hasComputers]);

  // Asked once, the first time a computer is paired with a notification wanted; iOS remembers the answer.
  useEffect(() => {
    if (!linger || !hasComputers) return;
    noticeStatus().then(status => { if (status === 'undetermined') void askToNotify(); }, () => undefined);
  }, [linger, hasComputers]);

  // A tap on a notification switches to its computer (when paired with more than one) and opens its chat or task.
  useEffect(() => onNotificationClick(target => {
    const comp = target.computer;
    if (comp && computersRef.current?.list.some(item => item.pairing.pairingId === comp)) {
      change(computers => switchComputer(computers, comp));
    }
    setPendingTap(target);
  }), [change]);
  const clearTap = useCallback(() => setPendingTap(null), []);

  const registerLink = useCallback((id: string, link: RemoteEngine | null) => {
    if (link) linksRef.current.set(id, link);
    else linksRef.current.delete(id);
  }, []);

  const onKeptPairing = useCallback((pairing: StoredPairing) => {
    change(computers => updateComputer(computers, pairing));
  }, [change]);

  const onRevokedComputer = useCallback((id: string, name: string) => {
    change(computers => removeComputer(computers, id));
    if (computersRef.current?.list.length) Alert.alert(`No longer paired with ${name}`); else setError(`No longer paired with ${name}`);
  }, [change]);

  const open = kept.kind === 'kept' ? openComputer(kept.computers) : null;
  const activeTap = open && pendingTap && (!pendingTap.computer || pendingTap.computer === open.pairing.pairingId) ? pendingTap : null;
  let body: React.ReactNode = null;
  if (kept.kind === 'reading') body = <View style={styles.center}><ActivityIndicator /></View>;
  else if (pairingNow) body = <View style={styles.center}><ActivityIndicator size="large" /><Text style={styles.why}>Pairing…</Text></View>;
  else if (kept.kind === 'locked') body = <View style={[styles.center, styles.padded]}>
    {kept.message ? <Text accessibilityRole="alert" style={styles.why}>{kept.message}</Text> : null}
    <WideButton label="Unlock" onPress={read} />
  </View>;
  else if (!open) body = <Pair onLink={offer} error={error} />;
  const screens = (computers: Computers, computer: Computer, linked: Linked) => <Paired computer={computer} linked={linked} computers={computers} error={error} onLink={offer}
    prefs={prefs} onPrefs={onPrefs} onRename={() => rename(computer.pairing.pairingId)}
    pendingTap={activeTap} onClearTap={clearTap}
    onSwitch={id => change(list => switchComputer(list, id))} onMenu={menu} onRemove={() => remove(computer.pairing.pairingId)} />;
  // Fills the window, so the keyboard's top is where its padding ends.
  return <KeyboardAvoidingView behavior="padding" style={styles.root}>
    <SafeAreaView style={styles.fill}>
      <StatusBar barStyle={dark ? 'light-content' : 'dark-content'} />
      {kept.kind === 'kept' ? kept.computers.list.map(item => <PhoneComputer
        key={item.pairing.pairingId}
        computer={item}
        active={open?.pairing.pairingId === item.pairing.pairingId}
        multi={kept.computers.list.length > 1}
        registerLink={registerLink}
        onKept={onKeptPairing}
        onRevoked={onRevokedComputer}
      >{!body && item === open ? linked => screens(kept.computers, item, linked) : null}</PhoneComputer>) : null}
      {body}
    </SafeAreaView>
  </KeyboardAvoidingView>;
}

/** One paired computer's link, kept up while another is open so that it still notifies and opens at once, and the
 * screens over it while it is the open one. They are drawn here, with the engine they act on: told of it by a parent
 * they would be a render behind, and a chat just opened would look like one that is gone. */
function PhoneComputer({computer, active, multi, registerLink, onKept, onRevoked, children}: {
  computer: Computer; active: boolean; multi: boolean;
  registerLink: (id: string, link: RemoteEngine | null) => void;
  onKept: (pairing: StoredPairing) => void;
  onRevoked: (id: string, name: string) => void;
  children: ((linked: Linked) => React.ReactNode) | null;
}) {
  const id = computer.pairing.pairingId;
  const nameRef = useRef(computerName(computer));
  nameRef.current = computerName(computer);
  const keptRef = useRef({onKept, onRevoked, registerLink});
  keptRef.current = {onKept, onRevoked, registerLink};
  // One link for this pairing; what it changes of the pairing is kept, but does not make another.
  const [link] = useState(() => new RemoteEngine({
    pairing: computer.pairing,
    name: deviceName,
    onPairing: updated => {
      if (updated) keptRef.current.onKept(updated);
      else keptRef.current.onRevoked(id, nameRef.current);
    },
  }));
  useEffect(() => {
    keptRef.current.registerLink(id, link);
    return () => {
      keptRef.current.registerLink(id, null);
      link.close();
    };
  }, [id, link]);
  const state = useLinkState(link);
  const label = computer.name ?? state.computer?.name ?? computerName(computer);
  nameRef.current = label;
  const api = useEngine(useMemo(() => ({link}), [link]), active, {computer: id, name: multi ? label : undefined});
  return children?.({link, state, api}) ?? null;
}

type Screen =
  | {kind: 'project'; projectId: string}
  | {kind: 'dmChats'; projectId: string; seat: Seat}
  | {kind: 'notes'; projectId: string}
  | {kind: 'artifacts'; projectId: string}
  | {kind: 'artifact'; projectId: string; artifact: Artifact}
  | {kind: 'archived'; projectId: string}
  | {kind: 'chat'}
  | {kind: 'team'; channelId: string}
  | {kind: 'newProject'}
  | {kind: 'limits'}
  | {kind: 'model'; props: ModelSelectProps}
  | {kind: 'task'; channelId: string; taskId: string}
  | {kind: 'board'}
  | {kind: 'automation'; automationId: string}
  | {kind: 'pair'}
  | {kind: 'settings'};

/** Everything while a computer is open: the screens over its warm link. */
function Paired({computer: open, linked, computers, error, onLink, onSwitch, onMenu, onRemove, prefs, onPrefs, onRename, pendingTap, onClearTap}: {
  computer: Computer; linked: Linked; computers: Computers; error: string | null; onLink: (text: string, address?: string) => string | null;
  prefs: PhonePrefs; onPrefs: (prefs: PhonePrefs) => void; onRename: () => void;
  pendingTap: NotificationTarget | null; onClearTap: () => void;
  onSwitch: (id: string) => void; onMenu: (id: string) => void; onRemove: () => void;
}) {
  const styles = useStyles();
  const pairing = open.pairing;
  const {link, state, api} = linked;
  // Captured on mount so the label does not flip from Pairing… to Connecting… right before the first snapshot arrives.
  const firstPairingRef = useRef(isFirstPairing(pairing));
  const {snapshot, actions, settings} = api;
  const [waitElapsed, setWaitElapsed] = useState(false);
  const [waitHadError, setWaitHadError] = useState(false);
  useEffect(() => {
    const timer = setTimeout(() => setWaitElapsed(true), PAIRING_WAIT_MAX_MS);
    return () => clearTimeout(timer);
  }, []);
  useEffect(() => {
    if (api.error || state.retrying || state.unreachable || state.kind === 'failed' || state.kind === 'unpaired') {
      setWaitHadError(true);
    }
  }, [api.error, state.retrying, state.unreachable, state.kind]);
  const [screens, setScreens] = useState<Screen[]>([]);
  const [pendingChat, setPendingChat] = useState(0);
  const pendingCreateRef = useRef<{prevChannelId: string | null} | null>(null);
  const pendingTapRef = useRef(pendingTap);
  pendingTapRef.current = pendingTap;
  // The list is the first screen: nothing is open, so nothing is read by being looked at.
  useEffect(() => { if (!pendingTapRef.current) actions.goHome(); }, [actions]);
  const screensRef = useRef(screens);
  screensRef.current = screens;
  const push = (screen: Screen) => setScreens(current => [...current, screen]);
  const pop = useCallback(() => {
    const next = screensRef.current.slice(0, -1);
    if (!next.some(screen => screen.kind === 'chat')) actions.goHome();
    setScreens(next);
  }, [actions]);
  const lastReviewerRef = useRef<Seat | null>(null);
  const rememberReviewer = (seat: Seat) => { lastReviewerRef.current = seat; };

  // A tap on a notification opens its chat, or its task, once the computer's channels are known.
  useEffect(() => {
    const channelId = pendingTap?.channelId;
    if (!channelId || !snapshot) return;
    onClearTap();
    if (!snapshot.channels.some(item => item.id === channelId)) return;
    actions.open(channelId);
    setScreens(pendingTap.taskId ? [{kind: 'chat'}, {kind: 'task', channelId, taskId: pendingTap.taskId}] : [{kind: 'chat'}]);
  }, [pendingTap, snapshot, actions, onClearTap]);

  const computer = open.name ?? state.computer?.name ?? computerName(open);
  const words = stateWords(state, computer, !!snapshot);
  const projects = snapshot?.projects;
  const channels = snapshot?.channels;
  const providers = snapshot?.providers ?? [];
  const channel = api.channel;

  // Once a new project's first chat is open, move from NewProjectScreen to it; if creation failed, stay put.
  useEffect(() => {
    if (pendingChat > 0 || !pendingCreateRef.current) return;
    const {prevChannelId} = pendingCreateRef.current;
    pendingCreateRef.current = null;
    if (!channel || channel.id === prevChannelId) return;
    setScreens(current => (current.some(screen => screen.kind === 'newProject')
      ? [...current.filter(screen => screen.kind !== 'newProject'), {kind: 'chat'}]
      : current));
  }, [pendingChat, channel]);

  // Drop screens whose project, chat or automation is gone once the snapshot is loaded.
  useEffect(() => {
    if (!snapshot) return;
    const projectIds = new Set(snapshot.projects.map(item => item.id));
    const channelIds = new Set(snapshot.channels.map(item => item.id));
    const next = pruneScreens(screens, {
      projectIds,
      channelIds,
      automationIds: new Set(api.automations.map(item => item.id)),
      hasOpenChannel: !!channel,
      creatingChat: pendingChat > 0,
    });
    if (next === screens) return;
    if (!next.some(screen => screen.kind === 'chat')) actions.goHome();
    setScreens(next);
  }, [snapshot, screens, channel, pendingChat, actions, api.automations]);

  const environments = computers.list.map(item => ({id: item.pairing.pairingId, name: computerName(item), open: item === open}));
  const openChannel = (target: Channel) => { actions.open(target.id); push({kind: 'chat'}); };
  const openCard = (card: BoardCard) => {
    if (card.kind === 'task') { actions.open(card.task.channelId); push({kind: 'chat'}); push({kind: 'task', channelId: card.task.channelId, taskId: card.task.id}); return; }
    const targetId = card.kind === 'automation' ? automationTargetChannel(card.automation, channels ?? []) : card.channel.id;
    if (!targetId) return;
    actions.open(targetId);
    push({kind: 'chat'});
  };
  /** A model at the effort last chosen for it, as on the desktop. */
  const withEffort = (seat: Seat): Seat => ({...seat, effort: settings.efforts[effortKey(seat)] ?? seat.effort});
  /** The open direct chat's effort and Fast; the effort is kept as where a new direct chat with its model starts. */
  const setEffort = (change: {effort?: string; fast?: boolean}) => {
    if (channel?.kind !== 'dm' || !channel.model) return;
    actions.setEffort(channel.id, change);
    if (change.effort && change.effort !== DEFAULT) actions.setSettings({efforts: {...settings.efforts, [effortKey(channel.model)]: change.effort}});
  };
  /** Another model for the open direct chat: switches this chat before its first message, or starts a new direct chat after it. */
  const pickModel = (seat: Seat) => {
    if (channel?.kind !== 'dm') return;
    const next = withEffort(seat);
    const started = (api.chats.get(channel.id)?.messages.length ?? 0) > 0 || channel.repliedAt !== null;
    if (started) void actions.newDirectChat(channel.projectId, next);
    else actions.setModel(channel.id, next);
  };
  const openModelPicker = (props: ModelSelectProps) => push({kind: 'model', props});
  const projectMenu = (target: Project) => {
    ActionSheetIOS.showActionSheetWithOptions(
      {title: target.name, options: ['Rename…', 'Remove…', 'Cancel'], destructiveButtonIndex: 1, cancelButtonIndex: 2},
      index => {
        if (index === 0) {
          Alert.prompt('Rename project', undefined, [
            {text: 'Cancel', style: 'cancel'},
            {text: 'Rename', onPress: (name?: string) => { const trimmed = (name ?? '').trim(); if (trimmed) actions.updateProject(target.id, {name: trimmed}); }},
          ], 'plain-text', target.name);
        } else if (index === 1) {
          Alert.alert(`Remove ${target.name}?`, 'Its chats go with it. Nothing in its folders is touched.', [
            {text: 'Cancel', style: 'cancel'},
            {text: 'Remove', style: 'destructive', onPress: () => actions.removeProject(target.id)},
          ]);
        }
      },
    );
  };
  const chatMenu = (target: Channel) => {
    ActionSheetIOS.showActionSheetWithOptions(
      {title: target.name, options: ['Rename…', target.archived ? 'Unarchive' : 'Archive', 'Delete…', 'Cancel'], destructiveButtonIndex: 2, cancelButtonIndex: 3},
      index => {
        if (index === 0) {
          Alert.prompt('Rename chat', undefined, [
            {text: 'Cancel', style: 'cancel'},
            {text: 'Rename', onPress: (name?: string) => { const trimmed = (name ?? '').trim(); if (trimmed) actions.renameChannel(target.id, trimmed); }},
          ], 'plain-text', target.name);
        } else if (index === 1) {
          void actions.archiveChats([target.id], !target.archived);
        } else if (index === 2) {
          Alert.alert(`Delete "${target.name}"?`, undefined, [
            {text: 'Cancel', style: 'cancel'},
            {text: 'Delete', style: 'destructive', onPress: () => actions.removeChats([target.id])},
          ]);
        }
      },
    );
  };
  const editAutomation = (target: Automation) => push({kind: 'automation', automationId: target.id});
  const automationMenu = (target: Automation) => {
    ActionSheetIOS.showActionSheetWithOptions(
      {title: target.title, options: ['Run now', target.paused ? 'Resume' : 'Pause', 'Edit…', 'Delete…', 'Cancel'], destructiveButtonIndex: 3, cancelButtonIndex: 4},
      index => {
        if (index === 0) actions.runAutomation(target.id);
        else if (index === 1) actions.setAutomation(target.id, {paused: !target.paused}).catch(() => undefined);
        else if (index === 2) editAutomation(target);
        else if (index === 3) {
          Alert.alert(`Delete ${target.title}?`, deletingWords(target, api.automations, api.skills), [
            {text: 'Cancel', style: 'cancel'},
            {text: 'Delete', style: 'destructive', onPress: () => actions.removeAutomation(target.id)},
          ]);
        }
      },
    );
  };
  const withPending = (work: Promise<unknown>) => {
    setPendingChat(count => count + 1);
    void work.finally(() => setPendingChat(count => Math.max(0, count - 1)));
  };
  const createProject = (name: string, folder: string | null) => {
    pendingCreateRef.current = {prevChannelId: channel?.id ?? null};
    withPending(actions.createProject({name, folder, extraFolders: [], seed: newSeed(), picture: null}));
  };
  const startTeamChat = (projectId: string) => { push({kind: 'chat'}); withPending(actions.newChat(projectId)); };
  const startDirectChat = (projectId: string, seat?: Seat) => {
    push({kind: 'chat'});
    withPending(actions.newDirectChat(projectId, seat ? withEffort(seat) : undefined));
  };
  const steps = usePerChat(channel?.id ?? '', chatId => stepsOf(actions, chatId), [actions, api.reloads]);

  if (state.kind === 'unpaired' || state.kind === 'failed') {
    return <View style={[styles.center, styles.padded]}>
      <Text style={styles.big}>{words}</Text>
      <WideButton label="Pair again" onPress={onRemove} />
    </View>;
  }

  const waitLabel = pairingWaitLabel(firstPairingRef.current, state, !!snapshot, {
    hasError: waitHadError || !!api.error,
    retried: !!state.retrying,
    elapsed: waitElapsed,
  });
  if (waitLabel) {
    const label = waitLabel === 'Pairing…' ? 'Pairing…' : phoneConnectingLabel(firstPairingRef.current, computer);
    return <View style={styles.center}>
      <ActivityIndicator size="large" />
      <Text style={styles.why}>{label}</Text>
    </View>;
  }

  const renderChat = (): React.ReactNode => {
    if (!channel) return <MissingFallback />;
    const chat = api.chats.get(channel.id);
    return <ChatScreen channel={channel} teamAgents={channel.team?.agents ?? snapshot?.team.agents ?? []} providers={providers}
      userName={settings.userName} suggestReplies={settings.suggestReplies} messages={chat?.messages} tasks={api.tasksById[channel.id]} activity={chat?.activity}
      loading={chat?.loading === 'chat'} hasMoreEarlier={chat?.hasMore ?? false} loadingEarlier={chat?.loading === 'earlier'}
      automations={api.automations} onOpenAutomation={editAutomation} steps={steps} connected={state.kind === 'ready'} error={api.error} onDismissError={actions.dismissError}
      onAutoContinue={actions.setAutoContinue} onContinue={actions.continueChat}
      onLoadEarlier={() => actions.loadEarlierMessages(channel.id)}
      onSend={(body, images) => actions.send({channelId: channel.id, body, images})} onStop={() => actions.stop(channel.id)}
      onAllow={(id, allow, answers) => actions.allow({channelId: channel.id, id, allow, answers})}
      onOpenTask={taskId => push({kind: 'task', channelId: channel.id, taskId})}
      onFeed={snapshot?.dictation !== false ? actions.feedDictation : undefined} loadGit={actions.gitState}
      onOpenTeam={channel.kind === 'channel' ? () => push({kind: 'team', channelId: channel.id}) : undefined}
      onPickModel={channel.kind === 'dm' ? pickModel : undefined}
      onPickModelScreen={channel.kind === 'dm' && channel.model ? () => openModelPicker({
        title: 'Model', providers, value: channel.model, current: channel.model, tuning: false, onPick: pickModel,
      }) : undefined}
      onEffort={channel.kind === 'dm' ? setEffort : undefined}
      onNewChat={() => {
        if (channel.kind === 'dm') void actions.newDirectChat(channel.projectId);
        else void actions.newChat(channel.projectId);
      }} />;
  };

  const renderSettings = () => (
    <PhoneSettings computer={computer} pairing={pairing} state={state} settings={snapshot ? settings : null} providers={providers}
      connected={state.kind === 'ready'} prefs={prefs} onPrefs={onPrefs} onSet={actions.setSettings} onRename={onRename}
      onUnpair={() => { link.close(); onRemove(); }} onLimits={() => push({kind: 'limits'})}
      onAddDmModel={() => openModelPicker({
        title: 'Add a model',
        providers,
        value: null,
        tuning: false,
        onPick: seat => {
          const listed = dmModels(settings.dmModels, providers);
          if (!listed.some(item => item.provider === seat.provider && item.model === seat.model)) {
            actions.setSettings({dmModels: [...listed, {...seat, effort: 'default', fast: false}]});
          }
        },
      })} />
  );

  const renderTeam = (channelId: string) => {
    const target = channels?.find(item => item.id === channelId);
    if (!target) return <MissingFallback />;
    const globalTeam = snapshot?.team;
    return <TeamScreen channel={target} providers={providers} messages={api.chats.get(target.id)?.messages} tasks={api.tasksById[target.id]}
      activity={api.chats.get(target.id)?.activity} lastReviewer={lastReviewerRef.current} onRememberReviewer={rememberReviewer}
      access={globalTeam?.access ?? target.team?.access ?? 'auto'}
      onSetAccess={access => { if (globalTeam) actions.setTeam({...teamSetup(globalTeam), access}); }}
      onSetTeam={setup => actions.setTeam(setup, target.id)} onPickModel={openModelPicker}
      onOpenTask={taskId => push({kind: 'task', channelId: target.id, taskId})} />;
  };

  const renderTask = (channelId: string, taskId: string) => {
    const taskList = channelId in api.tasksById ? api.tasksById[channelId] : undefined;
    const task = taskList?.find(item => item.id === taskId);
    const owner = channels?.find(item => item.id === channelId);
    if (!task) return <MissingFallback />;
    return <TaskScreen task={task} messages={api.chats.get(channelId)?.messages} agents={owner?.team?.agents ?? snapshot?.team.agents ?? []}
      providers={providers} onDiff={() => actions.taskDiff(channelId, taskId)} />;
  };

  const render = (screen: Screen): React.ReactNode => {
    switch (screen.kind) {
      case 'chat': return renderChat();
      case 'board': return <BoardList tasksById={api.tasksById} channels={channels ?? []} automations={api.automations} settings={settings}
        onCard={openCard} onAutomationMenu={automationMenu} />;
      case 'automation': {
        const target = api.automations.find(item => item.id === screen.automationId);
        return target ? <AutomationScreen automation={target} providers={providers} connected={state.kind === 'ready'}
          onSave={change => actions.setAutomation(target.id, change)} onPickModel={openModelPicker} /> : <MissingFallback />;
      }
      case 'project': {
        const target = projects?.find(item => item.id === screen.projectId);
        return target ? <ProjectScreen project={target} channels={channels} providers={providers} settings={settings}
          onOpen={openChannel} onNotes={() => push({kind: 'notes', projectId: target.id})}
          onArtifacts={() => push({kind: 'artifacts', projectId: target.id})}
          onArchived={() => push({kind: 'archived', projectId: target.id})}
          onNewChat={() => startTeamChat(target.id)}
          onOpenDmModel={seat => push({kind: 'dmChats', projectId: target.id, seat})}
          onManageDms={() => push({kind: 'settings'})} onChatMenu={chatMenu} /> : <MissingFallback />;
      }
      case 'dmChats': {
        const target = projects?.find(item => item.id === screen.projectId);
        return target ? <DmChats project={target} seat={screen.seat} channels={channels} providers={providers}
          onOpen={openChannel} onNew={() => startDirectChat(target.id, screen.seat)} onChatMenu={chatMenu} /> : <MissingFallback />;
      }
      case 'notes': {
        const target = projects?.find(item => item.id === screen.projectId);
        return target ? <NotesScreen project={target} onSave={actions.saveNotes} /> : <MissingFallback />;
      }
      case 'artifacts': {
        const target = projects?.find(item => item.id === screen.projectId);
        return target ? <ArtifactsScreen project={target} actions={actions}
          onOpen={artifact => push({kind: 'artifact', projectId: target.id, artifact})} /> : <MissingFallback />;
      }
      case 'artifact': return <ArtifactScreen artifact={screen.artifact} actions={actions} />;
      case 'archived':
        return <ArchivedScreen channels={channels ?? []} projects={projects ?? []} openProjectId={screen.projectId}
          onOpen={openChannel} onUnarchive={target => actions.archiveChats([target.id], false)}
          onDelete={target => actions.removeChats([target.id])} />;
      case 'newProject': return <NewProjectScreen projects={projects ?? []} channels={channels ?? []} onCreate={createProject} />;
      case 'limits': return <LimitsScreen providers={providers} onAskLimits={actions.askLimits} />;
      case 'model': return <ModelSelectScreen {...screen.props} providers={providers} />;
      case 'pair': return <Pair back onLink={onLink} error={error} />;
      case 'settings': return renderSettings();
      case 'team': return renderTeam(screen.channelId);
      case 'task': return renderTask(screen.channelId, screen.taskId);
    }
  };

  const home = <Home title={computer} projects={projects} channels={channels} providers={providers} boardDot={!!channels && summary(channels) === 'waiting'}
    environments={environments} onProject={project => push({kind: 'project', projectId: project.id})} onProjectMenu={projectMenu}
    onNewProject={() => push({kind: 'newProject'})} onBoard={() => push({kind: 'board'})} onSettings={() => push({kind: 'settings'})}
    onLimits={() => push({kind: 'limits'})}
    onEnvironment={id => { if (id !== pairing.pairingId) onSwitch(id); }} onEnvironmentMenu={onMenu} onAddEnvironment={() => push({kind: 'pair'})} />;
  const stacked = [{key: 'home', node: home}, ...screens.map((screen, index) => ({key: `${index}-${screen.kind}`, node: render(screen)}))];
  const banner = phoneConnectionBanner(state, words, !!snapshot, api.error, screens.at(-1)?.kind === 'chat');
  return <View style={styles.fill}>
    <Stack screens={stacked} onPop={pop} />
    <ConnectionBanner banner={banner} onResume={() => link.resume()} />
  </View>;
}

/** Loading fallback with a back button so a missing or slow screen is never a dead end. */
function MissingFallback() {
  const styles = useStyles();
  return <View style={styles.root}>
    <Bar back />
    <View style={styles.center}><ActivityIndicator /></View>
  </View>;
}

/** Animated status banner overlaid under the title bar, so the screen underneath never jumps and Back stays in reach. */
function ConnectionBanner({banner, onResume}: {banner: PhoneBanner | null; onResume: () => void}) {
  const styles = useStyles();
  const reduce = useReducedMotion();
  const shown = useRef(new Animated.Value(banner ? 1 : 0)).current;
  const [rendered, setRendered] = useState<PhoneBanner | null>(banner);

  useEffect(() => {
    if (banner) {
      setRendered(banner);
      const enter = Animated.timing(shown, {
        toValue: 1,
        duration: reduce ? 120 : 180,
        easing: EASE_OUT,
        useNativeDriver: true,
      });
      enter.start();
      return () => enter.stop();
    }
    const exit = Animated.timing(shown, {
      toValue: 0,
      duration: reduce ? 100 : 160,
      easing: EASE_OUT,
      useNativeDriver: true,
    });
    exit.start(({finished}) => {
      if (finished) setRendered(null);
    });
    return () => exit.stop();
  }, [banner, reduce, shown]);

  if (!rendered) return null;
  const translateY = reduce ? 0 : shown.interpolate({inputRange: [0, 1], outputRange: [-8, 0]});
  return <Animated.View pointerEvents={banner ? 'auto' : 'none'} style={[styles.bannerOverlay, {opacity: shown, transform: [{translateY}]}]}>
    <Pressable accessibilityRole={rendered.tappable ? 'button' : undefined} disabled={!rendered.tappable} onPress={onResume}
      style={({pressed}) => [styles.banner, pressed && styles.pressed]}>
      {rendered.spinning ? <ActivityIndicator size="small" /> : null}
      <Text accessibilityRole="alert" style={styles.bannerText}>{rendered.text}</Text>
    </Pressable>
  </Animated.View>;
}

const useStyles = themed(colors => StyleSheet.create({
  root: {flex: 1, backgroundColor: colors.bg},
  fill: {flex: 1},
  center: {flex: 1, alignItems: 'center', justifyContent: 'center', gap: 20},
  padded: {paddingHorizontal: 24, alignItems: 'stretch'},
  why: {fontSize: 15, color: colors.secondary, textAlign: 'center'},
  big: {fontSize: 20, fontWeight: '600', color: colors.text, textAlign: 'center'},
  bannerOverlay: {position: 'absolute', top: BAR, left: 0, right: 0, zIndex: 10},
  banner: {minHeight: 36, flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 8, paddingHorizontal: 16, paddingVertical: 8, backgroundColor: colors.panel, borderBottomWidth: StyleSheet.hairlineWidth, borderBottomColor: colors.hairline},
  bannerText: {fontSize: 14, color: colors.secondary, textAlign: 'center'},
  pressed: {opacity: 0.6},
}));
