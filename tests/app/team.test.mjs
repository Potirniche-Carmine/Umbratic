import assert from 'node:assert/strict';
import test from 'node:test';
import {agentEffortLabel, agentModelName, agentStatus, agentSummary, agentWorkingLabel, authorModelName, effortKey, effortLabel, effortsOf, leadWaitNote, mentionsFor, modelLabel, modelOffers, modelPicks, modelPicksFor, roleLabel, seatOn, seatOnModel, subagentsAtWork, teamChoice, teamMode, teamPillProviders} from '../../packages/app/src/team.ts';

const provider = (id, models) => ({id, name: id, agent: id, cli: id, installed: true, version: '1.0.0', newer: null, signedIn: true, models,
  install: '', signIn: '', canSignIn: true, busy: null, link: null, needsCode: false, signInCode: null, error: null});
const providers = [
  provider('claude', [{id: 'opus', label: 'Opus 5.5', efforts: ['low', 'medium', 'high', 'xhigh', 'max']}, {id: 'fable', label: 'Fable', efforts: ['low', 'medium', 'high', 'xhigh', 'max']}, {id: 'haiku', label: 'Haiku', efforts: ['low', 'high']}]),
  provider('antigravity', [{id: 'gemini-4-hydrogen', label: 'Gemini 4 Hydrogen', efforts: ['low', 'high', 'xhigh']}, {id: 'gemini-4-neon', label: 'Gemini 4 Neon', efforts: ['low', 'high', 'xhigh']}, {id: 'gemini-4-plain', label: 'Gemini 4 Plain', efforts: []}]),
  provider('codex', [{id: 'gpt-6.2-sol', label: 'GPT-6.2 Sol', efforts: ['medium', 'high']}]),
  provider('grok', [{id: 'grok-4.7', label: 'grok-4.7', efforts: ['low', 'medium', 'high']}]),
];
const agent = (handle, role, provider, model, effort) => ({handle, role, name: provider, provider, model, effort});
const team = {access: 'auto', auto: null, mode: 'custom', agents: [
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
    mode: 'custom',
  });
  const auto = {lead: 'codex', workers: null, reviewer: null, speed: 'fast'};
  assert.deepEqual(teamChoice({...team, auto, mode: 'auto'}).auto, auto);
  assert.equal(teamChoice({...team, auto, mode: 'auto'}).mode, 'auto');
  assert.equal(teamMode({auto: null}), 'custom');
  assert.equal(teamMode({auto}), 'auto');
  assert.equal(teamMode({auto: null, mode: 'direct'}), 'direct');
  assert.deepEqual(teamChoice({access: 'auto', auto: null, mode: 'direct', agents: [team.agents[0]]}), {
    lead: {provider: 'claude', model: 'fable', effort: 'max'},
    workers: [],
    reviewer: null,
    access: 'auto',
    auto: null,
    mode: 'direct',
  });
  assert.deepEqual(teamPillProviders(team), ['claude', 'claude', 'antigravity', 'antigravity']);
  assert.deepEqual(teamPillProviders({...team, agents: team.agents.map(item => ({...item, provider: 'grok'}))}), ['grok']);
});

test('a seat offers the efforts its model takes, and a new seat picks a concrete model and effort', () => {
  assert.deepEqual(effortsOf({provider: 'claude', model: 'haiku', effort: 'high'}, providers), ['low', 'high']);
  assert.deepEqual(effortsOf({provider: 'antigravity', model: 'gemini-4-plain', effort: 'default'}, providers), []);
  assert.deepEqual(effortsOf({provider: 'codex', model: 'gpt-5', effort: 'default'}, providers), []);
  assert.deepEqual(seatOn(providers[0]), {provider: 'claude', model: 'opus', effort: 'medium'});
  // Picking a model, on the same CLI or another, keeps the effort when the model takes it and else takes a concrete one.
  assert.deepEqual(seatOnModel({provider: 'claude', model: 'opus', effort: 'high'}, 'claude', 'haiku', providers), {provider: 'claude', model: 'haiku', effort: 'high'});
  assert.deepEqual(seatOnModel({provider: 'claude', model: 'opus', effort: 'max'}, 'codex', 'gpt-6.2-sol', providers), {provider: 'codex', model: 'gpt-6.2-sol', effort: 'medium'});
  assert.deepEqual(seatOnModel({provider: 'claude', model: 'opus', effort: 'max'}, 'antigravity', 'gemini-4-plain', providers), {provider: 'antigravity', model: 'gemini-4-plain', effort: 'default'});
  assert.equal(modelLabel({id: 'opus', label: 'Opus 5.5', efforts: []}), 'Opus 5.5');
  assert.equal(modelLabel({id: 'grok-4.7', label: 'grok-4.7', efforts: []}), 'Grok 4.7');
  assert.equal(modelLabel({id: 'grok-4.7-fast', label: '', efforts: []}), 'Grok 4.7 Fast');
  assert.equal(agentModelName({...agent('lead', 'lead', 'claude', 'opus', 'xhigh'), name: 'Claude'}, providers), 'Claude Opus 5.5');
  assert.equal(agentModelName({...agent('worker-1', 'worker', 'antigravity', 'gemini-4-hydrogen', 'high'), name: 'Antigravity'}, providers), 'Gemini 4 Hydrogen');
  assert.equal(agentModelName({...agent('worker-2', 'worker', 'antigravity', 'default', 'default'), name: 'Antigravity'}, []), 'Gemini');
  assert.equal(agentModelName({...agent('worker-3', 'worker', 'codex', 'gpt-6.2-sol', 'high'), name: 'Codex'}, providers), 'GPT-6.2 Sol');
  assert.equal(agentModelName({...agent('reviewer', 'reviewer', 'grok', 'grok-4.7', 'medium'), name: 'Grok'}, providers), 'Grok 4.7');
  assert.equal(authorModelName({role: 'lead', name: 'Claude', provider: 'claude'}, 'lead', team.agents, providers), 'Claude Fable');
  assert.equal(authorModelName({role: 'worker', name: 'Antigravity', provider: 'antigravity'}, 'worker-2', team.agents, providers), 'Gemini 4 Neon');
  // A message keeps the name of the model that wrote it, also once its seat is on another one.
  assert.equal(authorModelName({role: 'lead', name: 'Claude', provider: 'claude', model: 'opus'}, 'lead', team.agents, providers), 'Claude Opus 5.5');
  assert.equal(authorModelName({role: 'lead', name: 'Claude', provider: 'claude', model: 'default'}, 'lead', team.agents, providers), 'Claude Opus 5.5');
  assert.equal(authorModelName({role: 'lead', name: 'Codex', provider: 'codex', model: 'gpt-6.2-sol'}, 'lead', team.agents, providers), 'GPT-6.2 Sol');
  // An agent with no seat on the team, as a Direct agent's subagent, is named by the model it ran on.
  assert.equal(authorModelName({role: 'worker', name: 'Grok Build', provider: 'grok', model: 'grok-4.7'}, 'subagent-1', [team.agents[0]], providers), 'Grok 4.7');
  assert.equal(authorModelName({role: 'worker', name: 'Codex', provider: 'codex', model: 'gpt-6.2-sol'}, 'subagent-2', [team.agents[0]], providers), 'GPT-6.2 Sol');
  assert.equal(authorModelName({role: 'worker', name: 'Grok Build', provider: 'grok', model: 'default'}, 'subagent-3', [team.agents[0]], []), 'Grok Build');
  assert.equal(agentEffortLabel({...agent('lead', 'lead', 'claude', 'fable', 'xhigh'), name: 'Claude'}, providers), 'Extra high');
  assert.equal(agentEffortLabel({...agent('reviewer', 'reviewer', 'antigravity', 'gemini-4-plain', 'default'), name: 'Antigravity'}, providers), null);
  assert.equal(agentSummary({...agent('lead', 'lead', 'claude', 'fable', 'xhigh'), name: 'Claude'}, providers), 'Claude Fable Extra');
  assert.equal(agentSummary({...agent('worker-2', 'worker', 'antigravity', 'gemini-4-neon', 'xhigh'), name: 'Antigravity'}, providers), 'Gemini 4 Neon Extra');
});

test('a seat kept by a model\'s short name is on the model its CLI lists by the whole one', () => {
  const listed = [provider('claude', [{id: 'opus', label: 'Opus 5.5', efforts: ['low', 'high']}, {id: 'claude-fable-5-2[1m]', label: 'Fable 5.2', efforts: ['low', 'max']},
    {id: 'claude-mythos-5-2', label: 'Mythos 5.2', efforts: ['max']}])];
  const on = model => ({...agent('lead', 'lead', 'claude', model, 'max'), name: 'Claude'});
  assert.equal(agentModelName(on('fable'), listed), 'Claude Fable 5.2');
  assert.equal(agentModelName(on('claude-fable-5-2[1m]'), listed), 'Claude Fable 5.2');
  assert.equal(agentModelName(on('claude-mythos-5-2'), listed), 'Claude Mythos 5.2');
  assert.deepEqual(effortsOf({provider: 'claude', model: 'fable', effort: 'max'}, listed), ['low', 'max']);
  assert.equal(agentSummary(on('fable'), listed), 'Claude Fable 5.2 Max');
  // The model picker marks it as the one the seat is on, and every listed model is offered.
  const picks = modelPicks({provider: 'claude', model: 'fable'}, listed);
  assert.deepEqual(picks.map(item => [item.name, item.current]), [['Claude Opus 5.5', false], ['Claude Fable 5.2', true], ['Claude Mythos 5.2', false]]);
  // A name no listed model has stays as it was kept.
  assert.equal(agentModelName(on('sonnet'), listed), 'Claude sonnet');
  assert.deepEqual(effortsOf({provider: 'claude', model: 'sonnet', effort: 'max'}, listed), []);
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

test('agentStatus abstracts raw tool notes into clean workflow states', () => {
  const lead = {...team.agents[0], name: 'Claude'};
  const worker = {...team.agents[1], name: 'Antigravity'};
  const reviewer = {...team.agents[3], name: 'Antigravity'};
  const active = (handle, note) => ({workstreamId: 'w1', handle, working: true, note});
  const msg = (from, to, kind, body = '', extras = {}) => ({
    id: `${from}-${kind}`, seq: 1, workstreamId: 'w1', runId: 'r1', from, to, kind, body, main: false, createdAt: 0, ...extras,
  });

  // Idle with no messages shows no redundant provider/CLI subtitle under the model name.
  assert.deepEqual(agentStatus(lead, [], {}, false, null), {text: '', active: false});
  assert.deepEqual(agentStatus(worker, [], {}, false, null), {text: '', active: false});

  // Active turns never expose raw shell commands or tool names.
  assert.deepEqual(agentStatus(worker, [], {'worker-1': active('worker-1', 'Running grok --prompt-json ...')}, true, null), {text: 'Working…', active: true});
  assert.deepEqual(agentStatus(reviewer, [], {reviewer: active('reviewer', 'Using read_file')}, true, null), {text: 'Reviewing…', active: true});
  assert.deepEqual(agentStatus(lead, [], {'worker-1': active('worker-1', 'Using edit_file')}, true, 'Waiting on workers'), {text: 'Waiting on workers', active: true});
  assert.equal(agentWorkingLabel('lead', 'Waiting on reviewer'), 'Waiting on reviewer');
  assert.equal(agentWorkingLabel('reviewer'), 'Reviewing…');
  assert.equal(agentWorkingLabel('worker-1'), 'Working…');

  // Workflow transitions from run messages.
  assert.deepEqual(agentStatus(worker, [msg('lead', ['worker-1'], 'task', 'Do it')], {}, true, null), {text: 'Waiting…', active: false});
  assert.deepEqual(agentStatus(worker, [msg('worker-1', ['reviewer'], 'report', 'Ready')], {}, true, null), {text: 'Sent to review', active: false});
  assert.deepEqual(agentStatus(worker, [msg('reviewer', ['worker-1'], 'review', 'Looks good', {verdict: 'pass'})], {}, true, null), {text: 'Done', active: false});
  assert.deepEqual(agentStatus(worker, [msg('reviewer', ['worker-1'], 'review', 'Fix it', {verdict: 'fail'})], {}, true, null), {text: 'Reworking…', active: false});
  assert.deepEqual(agentStatus(worker, [msg('reviewer', ['worker-1'], 'review', 'Fix it', {verdict: 'fail'})], {}, false, null), {text: 'Sent back', active: false});
  assert.deepEqual(agentStatus(worker, [msg('worker-1', ['lead'], 'report', 'QUESTION: Which one?')], {}, true, null), {text: 'Asked lead', active: false});
  assert.deepEqual(agentStatus(worker, [msg('worker-1', ['lead'], 'report', 'BLOCKED: Need API key')], {}, true, null), {text: 'Needs lead', active: false});
  assert.deepEqual(agentStatus(reviewer, [msg('worker-1', ['reviewer'], 'report', 'Ready')], {}, true, null), {text: 'Waiting…', active: false});
  assert.deepEqual(agentStatus(reviewer, [msg('reviewer', ['worker-1'], 'review', 'Good', {verdict: 'pass'})], {}, false, null), {text: 'Done', active: false});
  assert.deepEqual(agentStatus(lead, [msg('lead', ['user'], 'message', 'All done', {main: true})], {}, false, null), {text: 'Done', active: false});
  // A subagent has no seat: its handle and a worker's role say how it stands.
  const subagent = {handle: 'subagent-1', role: 'worker'};
  assert.deepEqual(agentStatus(subagent, [msg('lead', ['subagent-1'], 'task', 'Look it up')], {'subagent-1': active('subagent-1', 'Working on research…')}, true, null), {text: 'Working…', active: true});
  assert.deepEqual(agentStatus(subagent, [msg('lead', ['subagent-1'], 'task', 'Look it up'), msg('subagent-1', ['lead'], 'report', 'Found it')], {}, true, null), {text: 'Done', active: false});
  assert.deepEqual(agentStatus(subagent, [msg('lead', ['subagent-1'], 'task', 'Look it up'), msg('subagent-1', ['lead'], 'error', 'Too many requests')], {}, true, null), {text: 'Could not finish', active: false});
  assert.deepEqual(agentStatus(lead, [msg('lead', ['user'], 'error', 'Stopped.', {main: true})], {}, false, null), {text: 'Stopped', active: false});
  assert.equal(roleLabel('subagent-1'), 'Subagent 1');
  assert.equal(roleLabel('subagent-12'), 'Subagent 12');
});

test('the subagents at work are the ones the message box offers to write to', () => {
  const grok = {name: 'Grok Build', role: 'worker', provider: 'grok', model: 'grok-4.7'};
  const doing = (handle, working, author) => ({workstreamId: 'w1', handle, working, note: '', ...(author ? {author} : null)});
  const atWork = subagentsAtWork({
    lead: doing('lead', true),
    'subagent-10': doing('subagent-10', true, grok),
    'subagent-2': doing('subagent-2', true, {name: 'Codex', role: 'worker', provider: 'codex', model: 'gpt-6.2-sol'}),
    'subagent-1': doing('subagent-1', false, grok),
    'worker-1': doing('worker-1', true),
    'subagent-3': doing('subagent-3', true),
  }, providers);
  // In the order they were started, each by the model it runs on; one whose model is not known yet by its number.
  assert.deepEqual(atWork, [
    {handle: 'subagent-2', number: '2', provider: 'codex', name: 'GPT-6.2 Sol'},
    {handle: 'subagent-3', number: '3', provider: null, name: 'Subagent 3'},
    {handle: 'subagent-10', number: '10', provider: 'grok', name: 'Grok 4.7'},
  ]);
  assert.deepEqual(subagentsAtWork({}, providers), []);
  // What is typed after the @ narrows them by handle, number or model name.
  const handles = typed => mentionsFor(atWork, typed).map(item => item.handle);
  assert.deepEqual(handles(''), ['subagent-2', 'subagent-3', 'subagent-10']);
  assert.deepEqual(handles('Sub'), ['subagent-2', 'subagent-3', 'subagent-10']);
  assert.deepEqual(handles('subagent-1'), ['subagent-10']);
  assert.deepEqual(handles('3'), ['subagent-3']);
  assert.deepEqual(handles('gro'), ['subagent-10']);
  assert.deepEqual(handles('nobody'), []);
});

test('on Direct the message box offers every model of the connected CLIs for @', () => {
  const products = {claude: 'Claude Code', antigravity: 'Antigravity', codex: 'Codex', grok: 'Grok Build'};
  const connected = providers.map(item => ({...item, name: products[item.id], signedIn: item.id !== 'antigravity'}));
  const picks = modelPicks({provider: 'claude', model: 'fable'}, connected);
  // A row to a model, CLI by CLI as the team editor lists them, without the CLI that is not signed in.
  assert.deepEqual(picks.map(item => item.name), ['Claude Opus 5.5', 'Claude Fable', 'Claude Haiku', 'GPT-6.2 Sol', 'Grok 4.7']);
  assert.deepEqual(picks[3], {provider: 'codex', model: 'gpt-6.2-sol', name: 'GPT-6.2 Sol', cli: 'Codex', effort: 'medium', efforts: ['medium', 'high'], current: false});
  assert.deepEqual(picks.filter(item => item.current).map(item => item.model), ['fable']);
  // A seat left on its CLI's default is on the first model listed.
  assert.deepEqual(modelPicks({provider: 'claude', model: 'default'}, connected).filter(item => item.current).map(item => item.model), ['opus']);
  assert.deepEqual(modelPicks({provider: 'claude', model: 'fable'}, []), []);
  // What is typed after the @ narrows them by the model's name, without its spaces, by its id, or by its CLI.
  const names = typed => modelPicksFor(picks, typed).map(item => item.name);
  assert.equal(names('').length, 5);
  assert.deepEqual(names('op'), ['Claude Opus 5.5']);
  assert.deepEqual(names('Claude'), ['Claude Opus 5.5', 'Claude Fable', 'Claude Haiku']);
  assert.deepEqual(names('claudefable'), ['Claude Fable']);
  assert.deepEqual(names('gpt-6.2'), ['GPT-6.2 Sol']);
  assert.deepEqual(names('codex'), ['GPT-6.2 Sol']);
  assert.deepEqual(names('GrokBuild'), ['Grok 4.7']);
  assert.deepEqual(names('gemini'), []);
});

test('@ offers a model at an effort, and at each of its efforts once the name is that model alone', () => {
  const lead = {provider: 'claude', model: 'fable', effort: 'max'};
  const efforts = picks => Object.fromEntries(picks.map(item => [item.model, item.effort]));
  // A model has the effort the agent is on when it takes it, and else a concrete one of its own.
  assert.deepEqual(efforts(modelPicks(lead, providers)), {opus: 'max', fable: 'max', haiku: 'high', 'gemini-4-hydrogen': 'high',
    'gemini-4-neon': 'high', 'gemini-4-plain': 'default', 'gpt-6.2-sol': 'medium', 'grok-4.7': 'medium'});
  // The effort last chosen for a model comes first, while that model still takes it; the open model keeps its own.
  const last = {[effortKey({provider: 'antigravity', model: 'gemini-4-neon'})]: 'xhigh', 'claude/opus': 'low', 'claude/fable': 'low', 'claude/haiku': 'max'};
  const picks = modelPicks(lead, providers, last);
  assert.deepEqual(efforts(picks), {opus: 'low', fable: 'max', haiku: 'high', 'gemini-4-hydrogen': 'high',
    'gemini-4-neon': 'xhigh', 'gemini-4-plain': 'default', 'gpt-6.2-sol': 'medium', 'grok-4.7': 'medium'});
  assert.deepEqual(seatOnModel(lead, 'antigravity', 'gemini-4-neon', providers, last), {provider: 'antigravity', model: 'gemini-4-neon', effort: 'xhigh'});

  // Only `@`: one row to each model. A name typed: a row to each effort of each model it could be, the one each would
  // have had marked, so another match (as Orchestrator (Neon) is beside Gemini 4 Neon) does not hide them.
  assert.equal(modelOffers(picks, '').length, picks.length);
  assert.deepEqual(modelOffers(picks, 'gemini').map(item => `${item.model} ${item.effort}`),
    ['gemini-4-hydrogen low', 'gemini-4-hydrogen high', 'gemini-4-hydrogen xhigh', 'gemini-4-neon low', 'gemini-4-neon high', 'gemini-4-neon xhigh', 'gemini-4-plain default']);
  assert.deepEqual(modelOffers(picks, 'gemini').filter(item => item.preferred).map(item => `${item.model} ${item.effort}`),
    ['gemini-4-hydrogen high', 'gemini-4-neon xhigh']);
  const neon = modelOffers(picks, 'neon');
  assert.deepEqual(neon.map(item => item.effort), ['low', 'high', 'xhigh']);
  assert.deepEqual(neon.map(item => !!item.preferred), [false, false, true]);
  assert.ok(neon.every(item => item.model === 'gemini-4-neon' && !item.current));
  // The model the agent is on: the effort it has there is the one marked, and the only one that is the current.
  const fable = modelOffers(picks, 'fable');
  assert.deepEqual(fable.filter(item => item.current).map(item => item.effort), ['max']);
  assert.deepEqual(fable.filter(item => item.preferred).map(item => item.effort), ['max']);
  // A model with no effort to choose stays one row.
  assert.deepEqual(modelOffers(picks, 'plain').map(item => item.effort), ['default']);
});
