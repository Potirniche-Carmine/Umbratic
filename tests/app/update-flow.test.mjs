import test from 'node:test';
import assert from 'node:assert/strict';
import {CHECK_INTERVAL_MS, createUpdateController, FIRST_CHECK_MS, updatePresentation} from '../../packages/app/src/updateFlow.ts';

const build = {version: '1.0.0', platform: 'macos', architecture: 'arm64'};
const available = {kind: 'available', version: '1.0.1', tag: 'v1.0.1', asset: 'Umbratic-macos-arm64.tar.gz'};
const deferred = () => { let resolve, reject; const promise = new Promise((a, b) => { resolve = a; reject = b; }); return {promise, resolve, reject}; };
const settle = async () => { for (let index = 0; index < 20; index++) await Promise.resolve(); };

// Timers under the test's control: node:test's mock timers are still experimental on Node 22.
function fakeTimers(t) {
  const names = ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'];
  const real = Object.fromEntries(names.map(name => [name, globalThis[name]]));
  const pending = new Map();
  let now = 0, nextId = 1;
  const schedule = (callback, delay, repeat) => {
    const id = nextId++, wait = Math.max(0, Number(delay) || 0);
    pending.set(id, {at: now + wait, every: repeat ? Math.max(1, wait) : 0, callback});
    return id;
  };
  Object.assign(globalThis, {
    setTimeout: (callback, delay) => schedule(callback, delay, false), clearTimeout: id => pending.delete(id),
    setInterval: (callback, delay) => schedule(callback, delay, true), clearInterval: id => pending.delete(id),
  });
  t.after(() => Object.assign(globalThis, real));
  return {
    async tick(milliseconds) {
      const end = now + milliseconds;
      for (;;) {
        let due;
        for (const [id, timer] of pending) if (timer.at <= end && (!due || timer.at < due.timer.at)) due = {id, timer};
        if (!due) break;
        now = due.timer.at;
        if (due.timer.every) due.timer.at += due.timer.every; else pending.delete(due.id);
        due.timer.callback();
        await settle();
      }
      now = end;
    },
  };
}

function harness(overrides = {}) {
  let native = {status: 'idle'};
  const calls = {build: 0, state: 0, check: 0, prepare: 0, open: 0};
  const controller = createUpdateController({
    build: async () => { calls.build++; return build; },
    state: async () => { calls.state++; return {...native}; },
    check: async () => { calls.check++; return available; },
    prepare: async tag => { calls.prepare++; assert.equal(tag, 'v1.0.1'); native = {status: 'downloading', version: '1.0.1', progress: 0}; },
    open: async tag => { calls.open++; assert.equal(tag, 'v1.0.1'); },
    ...overrides,
  });
  return {controller, calls, state: value => { native = value; }, view: () => updatePresentation(controller.getSnapshot())};
}

test('the first automatic check runs as the app opens, then one runs every ten hours', async t => {
  const timers = fakeTimers(t);
  const h = harness();
  const close = h.controller.subscribe(() => {}); t.after(close); await settle();
  assert.equal(h.calls.state, 1); assert.equal(h.calls.check, 0);
  await timers.tick(FIRST_CHECK_MS - 1); assert.equal(h.calls.check, 0);
  await timers.tick(1); assert.equal(h.calls.check, 1);
  assert.equal(h.view().label, 'Update'); assert.equal(h.controller.hasUpdate(), true); assert.equal(h.controller.isReady(), false);
  await timers.tick(CHECK_INTERVAL_MS); assert.equal(h.calls.check, 2);
  close(); await timers.tick(CHECK_INTERVAL_MS * 3); assert.equal(h.calls.check, 2);
});

test('with automatic checks off nothing is fetched unasked, and a check from Settings still runs', async t => {
  const timers = fakeTimers(t);
  const h = harness();
  h.controller.setAutomatic(false);
  const close = h.controller.subscribe(() => {}); t.after(close);
  await timers.tick(FIRST_CHECK_MS + CHECK_INTERVAL_MS * 2); assert.equal(h.calls.check, 0);
  await h.controller.check(); assert.equal(h.calls.check, 1);
  assert.equal(h.view().label, 'Update');
});

test('the first check waits for the engine and the updater when they are slower than the first moment', async t => {
  const timers = fakeTimers(t);
  // The person's setting comes with the engine: until then the app holds automatic checks off.
  const late = harness();
  late.controller.setAutomatic(false);
  const close = late.controller.subscribe(() => {}); t.after(close);
  await timers.tick(FIRST_CHECK_MS * 3); assert.equal(late.calls.check, 0);
  late.controller.setAutomatic(true); await settle(); assert.equal(late.calls.check, 1);
  assert.equal(late.controller.hasUpdate(), true);
  // Said again, it does not check again before the next one is due.
  late.controller.setAutomatic(true); await settle(); assert.equal(late.calls.check, 1);
  await timers.tick(CHECK_INTERVAL_MS); assert.equal(late.calls.check, 2);

  // The updater has not said what it holds yet.
  const state = deferred();
  const slow = harness({state: () => state.promise});
  const closeSlow = slow.controller.subscribe(() => {}); t.after(closeSlow);
  await timers.tick(FIRST_CHECK_MS * 3); assert.equal(slow.calls.check, 0);
  state.resolve({status: 'idle'}); await settle(); assert.equal(slow.calls.check, 1);

  // Before the first moment has passed nothing is fetched, however early the engine is there.
  const early = harness();
  early.controller.setAutomatic(false);
  const closeEarly = early.controller.subscribe(() => {}); t.after(closeEarly); await settle();
  early.controller.setAutomatic(true); await settle(); assert.equal(early.calls.check, 0);
  await timers.tick(FIRST_CHECK_MS); assert.equal(early.calls.check, 1);
});

test('download progress, verification and a ready update read as the section shows them', async t => {
  const timers = fakeTimers(t);
  const h = harness();
  const close = h.controller.subscribe(() => {}); t.after(close); await settle();
  assert.equal(h.view().title, 'Umbratic', 'nothing is known before the first check');
  await h.controller.check();
  assert.equal(h.view().title, 'Version 1.0.1');
  const preparing = h.controller.prepare(); await h.controller.prepare();
  assert.equal(h.calls.prepare, 1, 'a second press does not start a second download');
  h.state({status: 'downloading', progress: 0.376, version: '1.0.1'});
  await preparing; await timers.tick(500);
  assert.equal(h.view().label, 'Downloading 38%'); assert.equal(h.view().disabled, true);
  h.state({status: 'verifying', version: '1.0.1'}); await timers.tick(500);
  assert.equal(h.view().label, 'Verifying…');
  h.state({status: 'ready', version: '1.0.1'}); await timers.tick(500);
  assert.equal(h.view().label, 'Restart to update'); assert.equal(h.view().primary, true);
  assert.equal(h.controller.isReady(), true);
});

test('a failed download can be tried again, and the error is said', async t => {
  let attempts = 0;
  const h = harness({prepare: async () => { if (++attempts === 1) throw new Error('The download was cut off. Try again.'); h.state({status: 'ready', version: '1.0.1'}); }});
  const close = h.controller.subscribe(() => {}); t.after(close); await settle();
  await h.controller.check(); await h.controller.prepare();
  assert.equal(h.view().label, 'Retry update'); assert.equal(h.view().error, true); assert.match(h.view().status, /cut off/);
  await h.controller.prepare();
  assert.equal(h.view().label, 'Restart to update'); assert.equal(h.view().error, false);
});

test('a restart is single flight, and one that fails leaves the update ready to try again', async t => {
  const h = harness(); h.state({status: 'ready', version: '1.0.1'});
  const close = h.controller.subscribe(() => {}); t.after(close); await settle();
  const install = deferred(); let restarts = 0;
  const pending = h.controller.restart(async () => { restarts++; await install.promise; });
  await h.controller.restart(async () => { restarts++; });
  assert.equal(restarts, 1); assert.equal(h.view().label, 'Saving…');
  install.reject(new Error('The app could not be replaced. Try again.')); await pending;
  assert.equal(h.view().label, 'Restart to update'); assert.match(h.view().status, /could not be replaced/);
  await h.controller.restart(async () => { restarts++; h.state({status: 'installing'}); });
  assert.equal(restarts, 2); assert.equal(h.view().label, 'Restarting…');
});

test('a release without an archive for this Mac offers its page and never starts a download', async t => {
  const h = harness({check: async () => ({...available, asset: null})});
  const close = h.controller.subscribe(() => {}); t.after(close); await settle(); await h.controller.check();
  assert.equal(h.view().label, 'View release');
  await h.controller.prepare(); assert.equal(h.calls.prepare, 0);
  await h.controller.open(); assert.equal(h.calls.open, 1);
});

test('a manual check reports a network failure; up to date and nothing published read plainly', async t => {
  let attempts = 0;
  const h = harness({check: async () => { if (++attempts === 1) throw new Error('Could not reach GitHub. Check your connection and try again.'); return attempts === 2 ? {kind: 'current'} : {kind: 'unpublished'}; }});
  const close = h.controller.subscribe(() => {}); t.after(close); await settle();
  await h.controller.check(); assert.equal(h.view().error, true); assert.match(h.view().status, /Could not reach GitHub/);
  await h.controller.check(); assert.equal(h.view().status, 'No updates available.'); assert.equal(h.view().error, false);
  await h.controller.check(); assert.equal(h.view().status, 'No published release is available yet.');
});
