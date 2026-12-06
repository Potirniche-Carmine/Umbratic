import assert from 'node:assert/strict';
import test from 'node:test';
import {agentSummary, effortLabel, effortsOf, seatOn, seatsOn, teamChoice, teamPillProviders} from '../../packages/app/src/team.ts';

const provider = (id, models) => ({id, name: id, agent: id, cli: id, installed: true, version: '1.0.0', newer: null, signedIn: true, models,
  install: '', signIn: '', canSignIn: true, busy: null, link: null, needsCode: false, error: null});
const providers = [
  provider('claude', [{id: 'fable', label: 'Fable', efforts: ['low', 'medium', 'high', 'xhigh', 'max']}, {id: 'haiku', label: 'Haiku', efforts: ['low', 'high']}]),
  provider('antigravity', [{id: 'gemini-4-neon', label: 'Gemini 4 Neon', efforts: ['low', 'high', 'xhigh']}, {id: 'gemini-4-plain', label: 'Gemini 4 Plain', efforts: []}]),
];
const agent = (handle, role, provider, model, effort) => ({handle, role, name: provider, provider, model, effort});
const team = {access: 'auto', auto: null, agents: [
  agent('lead', 'lead', 'claude', 'fable', 'max'),
  agent('worker-1', 'worker', 'claude', 'haiku', 'high'),
  agent('worker-2', 'worker', 'antigravity', 'gemini-4-neon', 'xhigh'),
  agent('reviewer', 'reviewer', 'antigravity', 'gemini-4-plain', 'default'),
]};

test('a team goes back to the engine with each seat\'s model and effort', () => {
  assert.deepEqual(teamChoice(team), {
    lead: {provider: 'claude', model: 'fable', effort: 'max'},
    workers: [{provider: 'claude', model: 'haiku', effort: 'high'}, {provider: 'antigravity', model: 'gemini-4-neon', effort: 'xhigh'}],
    reviewer: {provider: 'antigravity', model: 'gemini-4-plain', effort: 'default'},
    access: 'auto',
    auto: null,
  });
  assert.deepEqual(teamChoice({...team, auto: {off: ['codex'], speed: 'fast'}}).auto, {off: ['codex'], speed: 'fast'});
  assert.deepEqual(teamPillProviders(team), ['claude', 'claude', 'antigravity', 'antigravity']);
  assert.deepEqual(teamPillProviders({...team, agents: team.agents.map(item => ({...item, provider: 'grok'}))}), ['grok']);
});

test('a seat offers the efforts its model takes, and a new seat picks a concrete model and effort', () => {
  assert.deepEqual(effortsOf({provider: 'claude', model: 'haiku', effort: 'high'}, providers), ['low', 'high']);
  assert.deepEqual(effortsOf({provider: 'antigravity', model: 'gemini-4-plain', effort: 'default'}, providers), []);
  assert.deepEqual(effortsOf({provider: 'codex', model: 'gpt', effort: 'default'}, providers), []);
  assert.deepEqual(seatOn(providers[0]), {provider: 'claude', model: 'fable', effort: 'medium'});
  assert.equal(agentSummary({...agent('lead', 'lead', 'claude', 'fable', 'xhigh'), name: 'Claude'}, providers), 'Claude Fable Extra');
});

test('efforts read as words, also one a CLI adds later', () => {
  assert.deepEqual(['default', 'low', 'xhigh', 'max', 'turbo'].map(effortLabel), ['Default', 'Low', 'Extra high', 'Max', 'Turbo']);
});

test('an automatic team says what each CLI does on it', () => {
  const seated = {access: 'auto', auto: {off: [], speed: 'balanced'}, agents: [
    agent('lead', 'lead', 'claude', 'fable', 'medium'),
    agent('worker-1', 'worker', 'antigravity', 'gemini-4-neon', 'high'),
    agent('worker-2', 'worker', 'antigravity', 'gemini-4-neon', 'high'),
    agent('reviewer', 'reviewer', 'claude', 'fable', 'medium'),
  ]};
  assert.equal(seatsOn(seated, 'claude', providers), 'Lead and reviewer on Fable');
  assert.equal(seatsOn(seated, 'antigravity', providers), 'Workers on Gemini 4 Neon');
  assert.equal(seatsOn(seated, 'codex', providers), '');
  const alone = {...seated, agents: seated.agents.map(item => ({...item, provider: 'claude', model: item.role === 'worker' ? 'haiku' : 'fable'}))};
  assert.equal(seatsOn(alone, 'claude', providers), 'Lead and reviewer on Fable, workers on Haiku');
  const same = {...seated, agents: seated.agents.map(item => ({...item, provider: 'claude', model: 'fable'}))};
  assert.equal(seatsOn(same, 'claude', providers), 'Lead, workers and reviewer on Fable');
});
