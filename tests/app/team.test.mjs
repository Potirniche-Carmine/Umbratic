import assert from 'node:assert/strict';
import test from 'node:test';
import {effortLabel, effortsOf, seatOn, teamChoice, teamLabel} from '../../packages/app/src/team.ts';

const provider = (id, models) => ({id, name: id, agent: id, cli: id, installed: true, version: '1.0.0', newer: null, signedIn: true, models,
  install: '', signIn: '', canSignIn: true, busy: null, link: null, error: null});
const providers = [
  provider('claude', [{id: 'default', label: 'Default', efforts: ['low', 'high', 'max']}, {id: 'haiku', label: 'Haiku', efforts: ['low', 'high']}]),
  provider('antigravity', [{id: 'default', label: 'Default', efforts: []}, {id: 'gemini-4-neon-high', label: 'Gemini 4 Neon (High)', efforts: []}]),
];
const agent = (handle, role, provider, model, effort) => ({handle, role, name: provider, provider, model, effort});
const team = {access: 'auto', agents: [
  agent('orchestrator', 'orchestrator', 'claude', 'default', 'max'),
  agent('worker-1', 'worker', 'claude', 'haiku', 'high'),
  agent('worker-2', 'worker', 'antigravity', 'gemini-4-neon-high', 'default'),
  agent('qa', 'qa', 'antigravity', 'default', 'default'),
]};

test('a team goes back to the engine with each seat\'s model and effort', () => {
  assert.deepEqual(teamChoice(team), {
    orchestrator: {provider: 'claude', model: 'default', effort: 'max'},
    workers: [{provider: 'claude', model: 'haiku', effort: 'high'}, {provider: 'antigravity', model: 'gemini-4-neon-high', effort: 'default'}],
    qa: {provider: 'antigravity', model: 'default', effort: 'default'},
    access: 'auto',
  });
  assert.equal(teamLabel(team), 'claude · 2 Workers · QA');
});

test('a seat offers the efforts its model takes, and a new seat leaves the effort to the CLI', () => {
  assert.deepEqual(effortsOf({provider: 'claude', model: 'haiku', effort: 'default'}, providers), ['low', 'high']);
  assert.deepEqual(effortsOf({provider: 'antigravity', model: 'gemini-4-neon-high', effort: 'default'}, providers), []);
  assert.deepEqual(effortsOf({provider: 'codex', model: 'gpt', effort: 'default'}, providers), []);
  assert.deepEqual(seatOn(providers[0]), {provider: 'claude', model: 'default', effort: 'default'});
});

test('efforts read as words, also one a CLI adds later', () => {
  assert.deepEqual(['default', 'low', 'xhigh', 'max', 'turbo'].map(effortLabel), ['Default', 'Low', 'Extra high', 'Max', 'Turbo']);
});
