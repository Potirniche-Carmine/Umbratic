import test from 'node:test';
import assert from 'node:assert/strict';
import {existsSync, readFileSync} from 'node:fs';
import {join} from 'node:path';
import {canCall, defaultName, desktopConnectionView, deviceName, environmentLoadingLabel, environmentPresence, isLinuxEngine, namedAfter, RECONNECT_RETRY_MS, REMOTE_METHODS, remoteWords, serverMayAnswer, serverSetup, serverVersionDiffers, sshAddress, thisComputer, viewSettings} from '../../packages/app/src/environments.ts';

const mac = {macos: true, windows: false};
const pc = {macos: false, windows: true};
const other = {macos: false, windows: false};

test('this computer is named for what it is', () => {
  assert.equal(thisComputer(mac), 'This Mac');
  assert.equal(thisComputer(pc), 'This PC');
  assert.equal(thisComputer(other), 'This computer');
  assert.equal(deviceName('Ada', mac), 'Ada’s Mac');
  assert.equal(deviceName('  Ada ', pc), 'Ada’s PC');
  assert.equal(deviceName('', other), 'Computer');
  assert.equal(deviceName('x'.repeat(80), mac).length, 60);
});

test('an environment is called by where it is reached until its computer says its name', () => {
  const pairing = {relay: 'http://100.101.102.103:51820'};
  assert.equal(defaultName(pairing), '100.101.102.103:51820');
  const fresh = {name: '100.101.102.103:51820', pairing};
  assert.equal(namedAfter(fresh, 'Mini PC'), 'Mini PC');
  assert.equal(namedAfter(fresh, '  '), null);
  assert.equal(namedAfter(fresh, null), null);
  assert.equal(namedAfter(fresh, '100.101.102.103:51820'), null);
  // Renamed by the person: their name stays.
  assert.equal(namedAfter({name: 'Office', pairing}, 'Mini PC'), null);
  assert.equal(namedAfter({name: 'x', pairing: null}, 'Mini PC'), null);
});

test('another computer is asked only what it lets a phone ask, unless full computer control is granted', () => {
  assert.equal(canCall(false, 'settings.set'), true);
  // Settings only as narrowed for a phone: your name, the Board, Keep computer awake, Queue messages, DM models and a model's effort.
  assert.equal(canCall(true, 'settings.set'), true);
  assert.equal(canCall(true, 'channels.rename'), true);
  assert.equal(canCall(true, 'team.set'), true);
  assert.equal(canCall(true, 'providers.limits'), true);
  assert.equal(canCall(true, 'channels.clear'), false);
  assert.equal(canCall(true, 'browse'), false);
  assert.equal(canCall(true, 'send'), true);
  assert.equal(canCall(true, 'channels.read'), true);
  assert.equal(canCall(true, 'tasks.diff'), true);
  assert.equal(canCall(true, 'tasks.apply'), false);
  assert.equal(canCall(true, 'skills.list'), true);
  assert.equal(canCall(true, 'skills.get'), true);
  assert.equal(canCall(true, 'skills.save'), false);
  assert.equal(canCall(true, 'skills.remove'), false);
  // Full desktop computer control allows CLIs, channels, team, settings, files and git, but keeps pairing/mic local.
  assert.equal(canCall(true, 'providers.install', true), true);
  assert.equal(canCall(true, 'providers.signIn', true), true);
  assert.equal(canCall(true, 'channels.create', true), true);
  assert.equal(canCall(true, 'browse', true), true);
  assert.equal(canCall(true, 'tasks.apply', true), true);
  assert.equal(canCall(true, 'settings.set', true), true);
  assert.equal(canCall(true, 'local.download', true), true);
  assert.equal(canCall(true, 'remote.pair', true), false);
  assert.equal(canCall(true, 'environments.add', true), false);
  assert.equal(canCall(true, 'environments.serverUpdate', true), false);
  assert.equal(canCall(true, 'dictation.start', true), false);
});

test('the list is the engine’s own', () => {
  const root = process.env.INIT_CWD || process.cwd();
  const path = join(root, 'crates/umbratic-engine/src/remote/role.rs');
  if (!existsSync(path)) return;
  const source = readFileSync(path, 'utf8');
  const block = /const METHODS: &\[\(&str, &\[&str\]\)\] = &\[([\s\S]*?)\n\];/.exec(source)?.[1] ?? '';
  const methods = [...block.matchAll(/\("([^"]+)",/g)].map(match => match[1]);
  assert.ok(methods.length > 5);
  assert.deepEqual([...REMOTE_METHODS].sort(), methods.sort());
});

test('the window keeps its own layout over another computer', () => {
  const remote = {theme: 'dark', sendWithEnter: false, userName: 'Ada', sidebarWidth: 300, lastChats: {p1: 'c1'}};
  const merged = viewSettings(remote, {theme: 'light', sendWithEnter: true, userName: 'Bo', sidebarWidth: undefined});
  assert.equal(merged.theme, 'light');
  assert.equal(merged.sendWithEnter, true);
  assert.equal(merged.sidebarWidth, 300);
  assert.equal(merged.userName, 'Ada');
  assert.deepEqual(merged.lastChats, {p1: 'c1'});
});

test('the link says how it stands until it is up', () => {
  assert.equal(remoteWords({kind: 'ready'}, 'Mini'), null);
  assert.equal(remoteWords({kind: 'connecting'}, 'Mini'), 'Connecting…');
  assert.equal(remoteWords({kind: 'connecting', unreachable: true}, 'Mini'), "Can't reach Mini");
  assert.equal(remoteWords({kind: 'offline'}, 'Mini'), 'Mini is offline');
  assert.equal(remoteWords({kind: 'paused'}, 'Mini'), 'Paused · Click to go on');
  assert.equal(remoteWords({kind: 'unpaired'}, 'Mini'), 'No longer paired');
  assert.equal(remoteWords({kind: 'failed', message: 'Refused.'}, 'Mini'), 'Refused.');
  assert.equal(remoteWords({kind: 'failed'}, 'Mini'), 'Could not pair');
});


test('environment presence maps link states to green/red/connecting sidebar dots', () => {
  assert.equal(environmentPresence(undefined), undefined);
  assert.equal(environmentPresence({kind: 'ready'}), 'online');
  assert.equal(environmentPresence({kind: 'connecting'}), 'connecting');
  assert.equal(environmentPresence({kind: 'connecting', unreachable: true}), 'offline');
  assert.equal(environmentPresence({kind: 'offline'}), 'offline');
  assert.equal(environmentPresence({kind: 'paused'}), 'offline');
  assert.equal(environmentPresence({kind: 'unpaired'}), 'offline');
});

test('environment loading label reflects connecting vs ready status', () => {
  assert.equal(environmentLoadingLabel('Mini', undefined, 'connecting'), 'Connecting to Mini…');
  assert.equal(environmentLoadingLabel('Mini', {kind: 'connecting'}, 'connecting'), 'Connecting to Mini…');
  assert.equal(environmentLoadingLabel('Mini', {kind: 'ready'}, 'connecting'), 'Loading Mini…');
  assert.equal(environmentLoadingLabel('Mini', undefined, 'open'), 'Loading Mini…');
  assert.equal(environmentLoadingLabel('   ', undefined, 'connecting'), 'Connecting to computer…');
  assert.equal(environmentLoadingLabel('', {kind: 'ready'}, 'open'), 'Loading computer…');
});

test('a port given apart goes after the server', () => {
  assert.equal(sshAddress(' pi@raspberrypi ', ''), 'pi@raspberrypi');
  assert.equal(sshAddress('pi@raspberrypi', ' 2222 '), 'pi@raspberrypi:2222');
});

const cli = (id, change = {}) => ({id, installed: true, signedIn: true, busy: null, ...change});

test('a server gets the CLIs signed in here that were never set up there', () => {
  const here = [cli('claude'), cli('codex'), cli('grok', {signedIn: false}), cli('antigravity', {installed: false, signedIn: false})];
  const there = [cli('claude', {installed: false, signedIn: false}), cli('codex', {signedIn: false}), cli('grok', {installed: false}), cli('antigravity', {installed: false})];
  // Claude is installed there; Codex, there already, is only remembered; one not used here is left alone.
  assert.deepEqual(serverSetup(here, there), {install: ['claude'], done: ['claude', 'codex']});
  assert.deepEqual(serverSetup(here, there, []), {install: ['claude'], done: ['claude', 'codex']});
});

test('a CLI set up there once is never installed there again', () => {
  const here = [cli('claude'), cli('codex')];
  const removed = [cli('claude', {installed: false, signedIn: false}), cli('codex', {installed: false, signedIn: false})];
  assert.deepEqual(serverSetup(here, removed, ['claude', 'codex']), {install: [], done: ['claude', 'codex']});
  // One signed in here later is installed there the next time.
  assert.deepEqual(serverSetup([...here, cli('opencode')], [...removed, cli('opencode', {installed: false, signedIn: false})], ['claude', 'codex']),
    {install: ['opencode'], done: ['claude', 'codex', 'opencode']});
});

test('a CLI busy there waits, and one the server does not know is done', () => {
  const here = [cli('claude'), cli('grok')];
  assert.deepEqual(serverSetup(here, [cli('claude', {installed: false, busy: 'installing'})]), {install: [], done: ['grok']});
  assert.deepEqual(serverSetup(here, [cli('claude', {installed: false})], ['grok']), {install: ['claude'], done: ['grok', 'claude']});
});

test('serverVersionDiffers compares normalized versions', () => {
  assert.equal(serverVersionDiffers('0.3.11', '0.3.11'), false);
  assert.equal(serverVersionDiffers('v0.3.11', '0.3.11'), false);
  assert.equal(serverVersionDiffers('0.3.10', '0.3.11'), true);
  assert.equal(serverVersionDiffers('v0.3.10', ' 0.3.11 '), true);
  assert.equal(serverVersionDiffers('0.3.12', '0.3.11'), true);
  assert.equal(serverVersionDiffers('', '0.3.11'), false);
  assert.equal(serverVersionDiffers(undefined, '0.3.11'), false);
  assert.equal(serverVersionDiffers('0.3.10', ''), false);
});

test('desktopConnectionView before snapshot shows connecting label or error with actions', () => {
  assert.equal(RECONNECT_RETRY_MS, 30_000);
  assert.deepEqual(desktopConnectionView(undefined, 'mini-pc', false), {kind: 'connecting', label: 'Connecting to mini-pc…'});
  assert.deepEqual(desktopConnectionView({kind: 'connecting'}, 'mini-pc', false), {kind: 'connecting', label: 'Connecting to mini-pc…'});
  assert.deepEqual(desktopConnectionView({kind: 'connecting'}, '  ', false), {kind: 'connecting', label: 'Connecting…'});
  assert.deepEqual(desktopConnectionView({kind: 'failed', message: 'SSH refused'}, 'mini-pc', false, {server: true}), {
    kind: 'error', message: 'SSH refused', retryLabel: 'Try again', canRemove: true,
  });
  assert.deepEqual(desktopConnectionView({kind: 'failed', message: 'Refused'}, 'mini-pc', false), {
    kind: 'error', message: 'Refused', retryLabel: null, canRemove: true,
  });
  assert.deepEqual(desktopConnectionView({kind: 'paused'}, 'mini-pc', false), {
    kind: 'error', message: 'Paused · Click to go on', retryLabel: 'Go on', canRemove: false,
  });
  assert.deepEqual(desktopConnectionView({kind: 'connecting', unreachable: true}, 'mini-pc', false, {retryElapsed: true}), {
    kind: 'error', message: "Can't reach mini-pc", retryLabel: 'Try again', canRemove: false,
  });
});

test('desktopConnectionView with snapshot keeps screen dimmed and offers Try again after retryElapsed', () => {
  assert.deepEqual(desktopConnectionView({kind: 'ready'}, 'mini-pc', true), {
    kind: 'ready', dimmed: false, notice: null, retry: false, retryLabel: null, composerReason: null,
  });
  assert.deepEqual(desktopConnectionView({kind: 'connecting'}, 'mini-pc', true), {
    kind: 'ready', dimmed: true, notice: 'Reconnecting…', retry: false, retryLabel: null, composerReason: 'Reconnecting…',
  });
  assert.deepEqual(desktopConnectionView({kind: 'connecting'}, 'mini-pc', true, {retryElapsed: true}), {
    kind: 'ready', dimmed: true, notice: 'Reconnecting…', retry: true, retryLabel: 'Try again', composerReason: 'Reconnecting…',
  });
  assert.deepEqual(desktopConnectionView({kind: 'offline'}, 'mini-pc', true, {retryElapsed: true}), {
    kind: 'ready', dimmed: true, notice: 'mini-pc is offline', retry: true, retryLabel: 'Try again', composerReason: 'mini-pc is offline',
  });
  assert.deepEqual(desktopConnectionView({kind: 'paused'}, 'mini-pc', true), {
    kind: 'ready', dimmed: true, notice: 'Paused · Click to go on', retry: true, retryLabel: 'Go on', composerReason: 'Paused · Click to go on',
  });
  assert.deepEqual(desktopConnectionView({kind: 'failed', message: 'Dropped'}, 'mini-pc', true, {server: true}), {
    kind: 'ready', dimmed: true, notice: 'Dropped', retry: true, retryLabel: 'Try again', composerReason: 'Dropped',
  });
});

test('a server is tried again by itself only when nothing refused this computer', () => {
  assert.equal(serverMayAnswer('Could not connect to box over SSH: ssh: connect to host box port 22: Network is unreachable'), true);
  assert.equal(serverMayAnswer('Could not connect to box over SSH: no answer'), true);
  assert.equal(serverMayAnswer('Could not connect to box over SSH: ada@box: Permission denied (publickey).'), false);
  assert.equal(serverMayAnswer('Could not connect to box over SSH: Host key verification failed.'), false);
  assert.equal(serverMayAnswer('box could not start Umbratic.'), false);
  assert.equal(serverMayAnswer('box runs an older Umbratic whose agents are still at work. It updates once they finish.'), true);
});

test('isLinuxEngine identifies local Linux, SSH servers, and paired Linux machines from another OS', () => {
  assert.equal(isLinuxEngine({home: '/Users/ada', data: '/Users/ada/Library/Application Support/Umbratic'}, {localLinux: false, away: false}), false);
  assert.equal(isLinuxEngine({home: '/home/ada', data: '/home/ada/.local/share/umbratic'}, {localLinux: true, away: false}), true);
  assert.equal(isLinuxEngine(null, {localLinux: false, away: true, ssh: true}), true);
  assert.equal(isLinuxEngine({home: '/home/carmine', data: '/home/carmine/.local/share/umbratic'}, {localLinux: false, away: true}), true);
  assert.equal(isLinuxEngine({home: '/root', data: '/srv/umbratic'}, {localLinux: false, away: true}), true);
  assert.equal(isLinuxEngine({home: '/Users/ada', data: '/Users/ada/Library/Application Support/Umbratic'}, {localLinux: false, away: true}), false);
  assert.equal(isLinuxEngine({home: 'C:\\Users\\ada', data: 'C:\\Users\\ada\\AppData\\Roaming\\Umbratic'}, {localLinux: false, away: true}), false);
  assert.equal(isLinuxEngine(null, {localLinux: false, away: true}), false);
});
