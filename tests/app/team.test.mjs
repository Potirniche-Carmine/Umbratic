import assert from 'node:assert/strict';
import test from 'node:test';
import {agentSummary, effortLabel, effortsOf, leadWaitNote, seatOn, teamChoice, teamPillProviders} from '../../packages/app/src/team.ts';

const provider = (id, models) => ({id, name: id, agent: id, cli: id, installed: true, version: '1.0.0', newer: null, signedIn: true, models,
  install: '', signIn: '', canSignIn: true, busy: null, link: null, needsCode: false, signInCode: null, error: null});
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
  const auto = {lead: 'codex', workers: null, reviewer: null, speed: 'fast'};
  assert.deepEqual(teamChoice({...team, auto}).auto, auto);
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

test('leadWaitNote describes who the lead is waiting on during delegation', () => {
  const active = handle => ({workstreamId: 'w1', handle, working: true, note: 'Working'});
  const singleWorkerAgents = [team.agents[0], team.agents[1], team.agents[3]];
  assert.equal(leadWaitNote(team.agents, {}, false), null);
  assert.equal(leadWaitNote(team.agents, {lead: active('lead'), 'worker-1': active('worker-1')}, true), null);
  assert.equal(leadWaitNote(team.agents, {'worker-1': active('worker-1'), 'worker-2': active('worker-2')}, true), 'Waiting on workers');
  assert.equal(leadWaitNote(team.agents, {'worker-1': active('worker-1')}, true), 'Waiting on Worker 1');
  assert.equal(leadWaitNote(singleWorkerAgents, {'worker-1': active('worker-1')}, true), 'Waiting on worker');
  assert.equal(leadWaitNote(team.agents, {reviewer: active('reviewer')}, true), 'Waiting on reviewer');
  assert.equal(leadWaitNote(team.agents, {'worker-1': active('worker-1'), reviewer: active('reviewer')}, true), 'Waiting on workers and reviewer');
  assert.equal(leadWaitNote(singleWorkerAgents, {'worker-1': active('worker-1'), reviewer: active('reviewer')}, true), 'Waiting on worker and reviewer');
});
