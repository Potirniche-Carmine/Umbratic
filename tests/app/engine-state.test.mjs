import test from 'node:test';
import assert from 'node:assert/strict';
import Module, {createRequire} from 'node:module';

const require = createRequire(import.meta.url);
const quiet = new Proxy({ios: false}, {get: (own, name) => (name in own ? own[name] : () => () => undefined)});
const originalLoad = Module._load;
// What draws or belongs to a platform is not run here.
Module._load = function (request, parent, isMain) {
  if (['react', './host', './Thumb'].includes(request)) return quiet;
  return originalLoad.apply(this, arguments);
};
const {EngineState} = require('../../packages/app/src/engineState.js');
const {engineActions} = require('../../packages/app/src/engineActions.js');
const {DEFAULT_SETTINGS} = require('../../packages/app/src/defaultSettings.js');

const chat = (id, more = {}) => ({id, projectId: 'p', kind: 'channel', name: id, archived: false, unread: 0, createdAt: 0, repliedAt: null, ...more});
const message = (seq, channelId = 'a') => ({id: `m${seq}`, seq, channelId, from: 'lead', main: true, body: `${seq}`});
const snapshot = (more = {}) => ({
  providers: [], looked: true, projects: [{id: 'p', name: 'P'}], channels: [chat('a'), chat('b')], team: {agents: [], access: 'auto'}, current: 'a',
  settings: DEFAULT_SETTINGS, browser: {installed: []}, drafts: {}, draftImages: [], version: '1', ...more,
});

/** An engine that answers when the test says so. */
function engine() {
  const asked = [], listeners = {};
  const link = {
    status: 'connecting',
    call(method, params) { return new Promise((take, refuse) => { asked.push({method, params, take, refuse: why => refuse(new Error(why))}); }); },
    on(event, heard) { (listeners[event] ??= []).push(heard); return () => undefined; },
    onStatus: () => () => undefined, onBehind: () => () => undefined, close: () => undefined,
  };
  const state = new EngineState(link, true, false);
  state.start();
  const settle = () => new Promise(resolve => setImmediate(resolve));
  return {
    state, actions: engineActions(state), settle,
    tell: (event, data) => listeners[event].forEach(heard => heard(structuredClone(data))),
    asked: method => asked.filter(call => call.method === method),
    async answer(method, result) { asked.findLast(call => call.method === method).take(structuredClone(result)); await settle(); },
    async refuse(method, why) { asked.findLast(call => call.method === method).refuse(why); await settle(); },
  };
}
const opened = (messages, more = {}) => ({messages, hasMore: false, activity: [], last: [], tasks: [], ...more});
const shown = state => state.view.chats.get(state.view.openId).messages.map(item => item.seq);

test('the same snapshot again draws nothing, and a change draws only what changed', () => {
  const {state, tell} = engine();
  tell('snapshot', snapshot());
  const before = state.view;
  let draws = 0;
  state.subscribe(() => { draws++; });
  tell('snapshot', snapshot());
  assert.equal(draws, 0);
  assert.equal(state.view, before);
  tell('snapshot', snapshot({channels: [chat('a'), chat('b', {unread: 2})]}));
  assert.equal(state.view.snapshot.channels[0], before.snapshot.channels[0]);
  assert.equal(state.view.snapshot.channels[1].unread, 2);
  assert.equal(state.view.snapshot.settings, before.snapshot.settings);
});

test('a chat read before asks only for what is new, and keeps what arrived meanwhile', async () => {
  const {state, tell, answer, asked} = engine();
  tell('snapshot', snapshot());
  assert.equal(state.view.openId, 'a');
  assert.equal(state.view.chats.get('a').loading, 'chat');
  tell('message', message(3));
  await answer('channels.open', opened([message(1), message(2)], {hasMore: true}));
  assert.deepEqual(shown(state), [1, 2, 3]);
  assert.equal(state.view.chats.get('a').hasMore, true);
  state.open('b');
  tell('message', message(4));
  state.open('a');
  assert.deepEqual(asked('channels.open').at(-1).params, {id: 'a', includeLast: false, afterSeq: 4});
  await answer('channels.open', opened([message(5)]));
  assert.deepEqual(shown(state), [1, 2, 3, 4, 5]);
  assert.equal(state.view.chats.get('a').hasMore, true);
});

test('an answer for a chat asked for again since is dropped', async () => {
  const {state, tell, asked, settle} = engine();
  tell('snapshot', snapshot());
  state.open('a');
  const [first, second] = asked('channels.open');
  second.take(opened([message(1), message(2)]));
  await settle();
  first.take(opened([message(1)]));
  await settle();
  assert.deepEqual(shown(state), [1, 2]);
});

test('a chat that goes while it is open gives way to another of its project, and the Board stays when it is open', () => {
  const {state, tell} = engine();
  tell('snapshot', snapshot());
  tell('snapshot', snapshot({channels: [chat('b')], current: null}));
  assert.equal(state.view.openId, 'b');
  assert.equal(state.view.chats.has('a'), false);
  state.goHome();
  tell('snapshot', snapshot());
  assert.equal(state.view.openId, null);
  assert.equal(state.view.home, true);
});

test('a refused setting goes back and says why, and a later one stands', async () => {
  const {state, actions, tell, asked, settle} = engine();
  tell('snapshot', snapshot());
  actions.setSettings({theme: 'dark'});
  actions.setSettings({userName: 'Ada', browser: {claude: true}});
  assert.equal(state.view.snapshot.settings.theme, 'dark');
  asked('settings.set')[0].refuse('No.');
  await settle();
  assert.equal(state.view.snapshot.settings.theme, 'system');
  assert.equal(state.view.snapshot.settings.userName, 'Ada');
  assert.deepEqual(state.view.snapshot.settings.browser, {...DEFAULT_SETTINGS.browser, claude: true});
  assert.equal(state.view.settingsError, 'No.');
});

test('chats removed stay off the list whatever the engine says meanwhile, and refused are back', async () => {
  const {state, actions, tell, refuse} = engine();
  tell('snapshot', snapshot());
  const done = actions.removeChats(['b']);
  tell('channel', chat('b', {unread: 1}));
  assert.deepEqual(state.view.snapshot.channels.map(item => item.id), ['a']);
  await refuse('channels.remove', 'Busy.');
  assert.deepEqual(state.view.snapshot.channels.map(item => item.id), ['a', 'b']);
  assert.equal(state.view.error, 'Busy.');
  await refuse('snapshot', 'Gone.');
  assert.equal(await done, false);
});

test('two views of one log share one request, and the log hears its steps once each', async () => {
  const {actions, tell, asked, answer} = engine();
  const first = actions.loadSteps('r', 'lead', {}, 'a'), second = actions.loadSteps('r', 'lead', {}, 'a');
  assert.equal(asked('steps').length, 1);
  await answer('steps', [{id: 1}]);
  assert.deepEqual(await first, await second);
  actions.cacheSteps({runId: 'r', handle: 'lead'}, {steps: [{id: 1}], hasMore: false}, 'a');
  for (const id of [3, 2, 3]) tell('step', {id, channelId: 'a', runId: 'r', handle: 'lead'});
  assert.deepEqual(actions.cachedSteps('r', 'lead', 'a').steps.map(step => step.id), [1, 2, 3]);
});
