import test from 'node:test';
import assert from 'node:assert/strict';
import {existsSync, readFileSync} from 'node:fs';
import {join} from 'node:path';
import {canCall, defaultName, deviceName, environmentPresence, isTailscaleEnvironment, namedAfter, REMOTE_METHODS, remoteWords, thisComputer, viewSettings} from '../../packages/app/src/environments.ts';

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
  assert.equal(canCall(true, 'settings.set'), false);
  assert.equal(canCall(true, 'channels.rename'), false);
  assert.equal(canCall(true, 'browse'), false);
  assert.equal(canCall(true, 'send'), true);
  assert.equal(canCall(true, 'channels.read'), true);
  assert.equal(canCall(true, 'tasks.diff'), true);
  assert.equal(canCall(true, 'tasks.apply'), false);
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
  const remote = {theme: 'dark', sendWithEnter: false, userName: 'Ada', sidebarWidth: 300, dmModels: ['x']};
  const merged = viewSettings(remote, {theme: 'light', sendWithEnter: true, userName: 'Bo', sidebarWidth: undefined});
  assert.equal(merged.theme, 'light');
  assert.equal(merged.sendWithEnter, true);
  assert.equal(merged.sidebarWidth, 300);
  assert.equal(merged.userName, 'Ada');
  assert.deepEqual(merged.dmModels, ['x']);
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

test('tailscale environments are distinguished from external relays for background warming', () => {
  assert.equal(isTailscaleEnvironment({pairing: {relay: 'http://100.101.102.103:24512'}}), true);
  assert.equal(isTailscaleEnvironment({pairing: {relay: 'http://127.0.0.1:24512'}}), true);
  assert.equal(isTailscaleEnvironment({pairing: {relay: 'https://relay.example.com'}}), false);
  assert.equal(isTailscaleEnvironment({pairing: null}), false);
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
