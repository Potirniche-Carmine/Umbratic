import assert from 'node:assert/strict';
import test from 'node:test';
import {dictating, finishDictating, homeDictation, onDictated, startDictating, stopDictating} from '../../packages/app/src/dictating.ts';
import {draftOf, keepDraft} from '../../packages/app/src/drafts.ts';

/** The model as the message box has it: `say` tells what it heard so far, `stop` gives all of it. */
function model() {
  const heard = new Set();
  let id = 0;
  const speech = {
    start: () => Promise.resolve(++id),
    stop: () => Promise.resolve('Hello there, world.'),
    listen: fn => { heard.add(fn); return () => heard.delete(fn); },
  };
  const say = (text, done = false) => heard.forEach(fn => fn({id, text, loading: false, done}));
  return {speech, say};
}

const tick = () => new Promise(resolve => setTimeout(resolve, 0));

test('dictation goes on in the chat it began in while another is open, and ends from anywhere with its last words', async () => {
  const {speech, say} = model();
  keepDraft('a', 'Note:');
  const wrote = [];
  const off = onDictated((id, text) => wrote.push([id, text]));
  startDictating(speech, 'a');
  assert.deepEqual(dictating(), {channelId: 'a', starting: true, loading: false});
  await tick();
  assert.equal(dictating()?.starting, false);
  // Another chat is opened: its draft is not touched, the first one's grows.
  keepDraft('b', 'Other');
  say('Hello');
  say('Hello there');
  assert.equal(draftOf('a'), 'Note: Hello there');
  assert.equal(draftOf('b'), 'Other');
  // A second start while one goes does nothing.
  startDictating(speech, 'b');
  assert.equal(dictating()?.channelId, 'a');
  finishDictating();
  await tick();
  assert.equal(dictating(), null);
  assert.equal(draftOf('a'), 'Note: Hello there, world.');
  assert.deepEqual(wrote.at(-1), ['a', 'Note: Hello there, world.']);
  off();
  stopDictating();
  keepDraft('a', '');
  keepDraft('b', '');
});

test('stopped before the microphone opened, it closes it again and writes nothing', async () => {
  const {speech} = model();
  let closed = 0;
  speech.stop = () => { closed++; return Promise.resolve(''); };
  startDictating(speech, 'c');
  stopDictating();
  await tick();
  assert.equal(dictating(), null);
  assert.equal(closed, 1);
  assert.equal(draftOf('c'), '');
});

test('homeDictation uses only this computer’s actions and hides speech when not ready or on system dictation', async () => {
  const makeActions = (tag) => {
    const calls = [];
    const actions = {
      startDictation: () => { calls.push(`${tag}:start`); return Promise.resolve(7); },
      stopDictation: id => { calls.push(`${tag}:stop:${id}`); return Promise.resolve(`${tag}-said`); },
      onDictation: () => { calls.push(`${tag}:listen`); return () => {}; },
      dictationDevices: () => { calls.push(`${tag}:devices`); return Promise.resolve([]); },
      setSettings: change => { calls.push([`${tag}:set`, change]); },
    };
    return {actions, calls};
  };
  const home = makeActions('home');
  const shown = makeActions('shown');
  const homeEnv = {actions: home.actions, settings: {dictationEngine: 'local', dictationDevice: 'mic-1'}};
  const {controls, speech} = homeDictation(homeEnv, true);

  assert.equal(controls.engine, 'local');
  assert.equal(controls.device, 'mic-1');
  assert.equal(controls.localReady, true);
  assert.ok(speech);

  assert.equal(await speech.start(), 7);
  assert.equal(await speech.stop(7), 'home-said');
  speech.listen(() => {});
  controls.onEngine('system');
  controls.onDevice('mic-2');
  await controls.loadDevices();

  assert.deepEqual(home.calls, [
    'home:start',
    'home:stop:7',
    'home:listen',
    ['home:set', {dictationEngine: 'system'}],
    ['home:set', {dictationDevice: 'mic-2'}],
    'home:devices',
  ]);
  assert.deepEqual(shown.calls, []);

  assert.equal(homeDictation(homeEnv, false).speech, undefined);
  assert.equal(homeDictation({actions: home.actions, settings: {dictationEngine: 'system', dictationDevice: null}}, true).speech, undefined);
});

test('dictation started in a remote chat keeps writing into it across an environment switch and finishes cleanly', async () => {
  const {speech, say} = model();
  keepDraft('remote-chat', 'From laptop:');
  keepDraft('other-env-chat', 'Other computer');
  const wrote = [];
  const off = onDictated((id, text) => wrote.push([id, text]));

  startDictating(speech, 'remote-chat');
  await tick();
  assert.equal(dictating()?.channelId, 'remote-chat');

  // Switch to another environment and open a different chat there while dictating.
  say('Hello from home mic');
  assert.equal(draftOf('remote-chat'), 'From laptop: Hello from home mic');
  assert.equal(draftOf('other-env-chat'), 'Other computer');

  finishDictating();
  await tick();
  assert.equal(dictating(), null);
  assert.equal(draftOf('remote-chat'), 'From laptop: Hello there, world.');
  assert.equal(draftOf('other-env-chat'), 'Other computer');
  assert.deepEqual(wrote.at(-1), ['remote-chat', 'From laptop: Hello there, world.']);

  off();
  stopDictating();
  keepDraft('remote-chat', '');
  keepDraft('other-env-chat', '');
});
