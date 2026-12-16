import assert from 'node:assert/strict';
import test from 'node:test';
import {agentEffortLabel, agentModelName, atLimit, agentStatus, autoMatches, memberIdleLine, memberSeatLine, modelsMatching, agentWorkingLabel, authorModelName, effortKey, effortLabel, effortsOf, leadWaitNote, mentionsFor, modelLabel, pickModel, roleLabel, sameSeat, seatSummary, subagentsAtWork, teamPreview, teamSetup} from '../../packages/app/src/team.ts';

const provider = (id, models) => ({id, name: id, agent: id, cli: id, installed: true, version: '1.0.0', newer: null, signedIn: true,
  models: models.map(model => ({fast: false, ...model})),
  install: '', signIn: '', canSignIn: true, busy: null, link: null, needsCode: false, signInCode: null, error: null});
const providers = [
  provider('claude', [{id: 'opus', label: 'Opus 5.5', efforts: ['low', 'medium', 'high', 'xhigh', 'max'], fast: true, default: true}, {id: 'fable', label: 'Fable', efforts: ['low', 'medium', 'high', 'xhigh', 'max']}, {id: 'haiku', label: 'Haiku', efforts: ['low', 'high']}]),
  provider('antigravity', [{id: 'gemini-4-hydrogen', label: 'Gemini 4 Hydrogen', efforts: ['low', 'high', 'xhigh']}, {id: 'gemini-4-neon', label: 'Gemini 4 Neon', efforts: ['low', 'high', 'xhigh']}, {id: 'gemini-4-plain', label: 'Gemini 4 Plain', efforts: []}]),
  provider('codex', [{id: 'gpt-6.2-sol', label: 'GPT-6.2 Sol', efforts: ['medium', 'high']}]),
  provider('grok', [{id: 'grok-4.7', label: 'grok-4.7', efforts: ['low', 'medium', 'high']}]),
];
const agent = (handle, role, provider, model, effort, more = {}) => ({handle, role, name: provider, provider, model, effort, fast: false, auto: false, ...more});
const team = {access: 'auto', agents: [
  agent('lead', 'lead', 'claude', 'fable', 'max'),
  agent('worker-1', 'worker', 'claude', 'haiku', 'high'),
  agent('worker-2', 'worker', 'antigravity', 'gemini-4-neon', 'xhigh'),
  agent('reviewer', 'reviewer', 'antigravity', 'gemini-4-plain', 'default'),
]};
const seat = (provider, model, effort = 'default', fast = false) => ({provider, model, effort, fast});

test('a team goes back to the engine as a setup: pinned seats as they are, Auto seats as null', () => {
  assert.deepEqual(teamSetup(team), {
    lead: seat('claude', 'fable', 'max'),
    workers: [seat('claude', 'haiku', 'high'), seat('antigravity', 'gemini-4-neon', 'xhigh')],
    reviewer: seat('antigravity', 'gemini-4-plain'),
    review: true,
    access: 'auto',
  });
  const auto = {access: 'full', agents: team.agents.map(item => item.role === 'reviewer' ? item : {...item, auto: true})};
  assert.deepEqual(teamSetup(auto), {lead: null, workers: [null, null], reviewer: seat('antigravity', 'gemini-4-plain'), review: true, access: 'full'});
  // With review off the reviewer kept from before it went off stays, ready to turn it back on.
  const noReview = {access: 'auto', agents: team.agents.filter(item => item.role !== 'reviewer')};
  assert.equal(teamSetup(noReview).review, false);
  assert.equal(teamSetup(noReview).reviewer, null);
  assert.deepEqual(teamSetup(noReview, seat('codex', 'gpt-6.2-sol')).reviewer, seat('codex', 'gpt-6.2-sol'));
  // A team with no worker still has one seat for a worker.
  assert.deepEqual(teamSetup({access: 'auto', agents: [team.agents[0]]}).workers, [null]);
});

test('a setup shows at once as the team it makes, Auto seats on the agent that sat there', () => {
  const setup = {...teamSetup(team), lead: seat('codex', 'gpt-6.2-sol', 'high'), workers: [null, null, seat('grok', 'grok-4.7')], review: false};
  const preview = teamPreview(setup, team, providers);
  assert.deepEqual(preview.agents.map(item => [item.handle, item.provider, item.model, item.auto]), [
    ['lead', 'codex', 'gpt-6.2-sol', false],
    ['worker-1', 'claude', 'haiku', true],
    ['worker-2', 'antigravity', 'gemini-4-neon', true],
    ['worker-3', 'grok', 'grok-4.7', false],
  ]);
  assert.equal(preview.agents[0].name, 'codex');
  // A worker added on Auto looks like the last worker until the engine seats it.
  const added = teamPreview({...teamSetup(team), workers: [...teamSetup(team).workers, null]}, team, providers);
  assert.deepEqual(added.agents.filter(item => item.role === 'worker').map(item => [item.handle, item.model]),
    [['worker-1', 'haiku'], ['worker-2', 'gemini-4-neon'], ['worker-3', 'gemini-4-neon']]);
  assert.equal(added.agents[added.agents.length - 1].handle, 'reviewer');
  // A seat on Auto with no agent before it is not shown on a CLI with free models alone.
  const free = {...provider('opencode', [{id: 'opencode/big-pickle', label: 'opencode/big-pickle', efforts: []}]), freeOnly: true};
  const fresh = teamPreview({lead: null, workers: [null], reviewer: null, review: false, access: 'auto'}, {access: 'auto', agents: []}, [free, providers[0]]);
  assert.deepEqual(fresh.agents.map(item => item.provider), ['claude', 'claude']);
});

test('picking a model keeps the effort and fast mode where the model takes them', () => {
  const [opus, fable, haiku] = providers[0].models;
  assert.deepEqual(pickModel(seat('claude', 'fable', 'max', false), 'claude', opus), seat('claude', 'opus', 'max', false));
  assert.deepEqual(pickModel(seat('claude', 'opus', 'xhigh', true), 'claude', haiku), seat('claude', 'haiku', 'default', false));
  assert.deepEqual(pickModel(seat('claude', 'haiku', 'high', true), 'claude', opus), seat('claude', 'opus', 'high', true));
  assert.deepEqual(pickModel(null, 'claude', fable), seat('claude', 'fable'));
  assert.ok(sameSeat(seat('claude', 'opus'), seat('claude', 'opus')));
  assert.ok(!sameSeat(seat('claude', 'opus'), seat('claude', 'opus', 'default', true)));
  assert.ok(sameSeat(null, undefined));
  assert.ok(!sameSeat(null, seat('claude', 'opus')));
  assert.equal(seatSummary(seat('claude', 'opus', 'high', true), providers), 'Claude Opus 5.5 · High · Fast');
  assert.equal(seatSummary(seat('claude', 'fable', 'default', true), providers), 'Claude Fable');
  assert.equal(seatSummary(seat('codex', 'gpt-6.2-sol', 'medium'), providers), 'GPT-6.2 Sol · Medium');
  assert.equal(effortKey(seat('claude', 'opus')), 'claude/opus');
});

test('a seat offers the efforts its model takes, and models read by their names', () => {
  assert.deepEqual(effortsOf({provider: 'claude', model: 'haiku', effort: 'high'}, providers), ['low', 'high']);
  assert.deepEqual(effortsOf({provider: 'antigravity', model: 'gemini-4-plain', effort: 'default'}, providers), []);
  assert.deepEqual(effortsOf({provider: 'codex', model: 'gpt-5', effort: 'default'}, providers), []);
  assert.equal(modelLabel({id: 'opus', label: 'Opus 5.5', efforts: [], fast: false}), 'Opus 5.5');
  assert.equal(modelLabel({id: 'grok-4.7', label: 'grok-4.7', efforts: [], fast: false}), 'Grok 4.7');
  assert.equal(modelLabel({id: 'grok-4.7-fast', label: '', efforts: [], fast: false}), 'Grok 4.7 Fast');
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
  // A subagent has no seat on the team, and is named by the model it ran on.
  assert.equal(authorModelName({role: 'worker', name: 'Grok Build', provider: 'grok', model: 'grok-4.7'}, 'subagent-1', [team.agents[0]], providers), 'Grok 4.7');
  assert.equal(authorModelName({role: 'worker', name: 'Grok Build', provider: 'grok', model: 'default'}, 'subagent-3', [team.agents[0]], []), 'Grok Build');
  assert.equal(agentEffortLabel({...agent('lead', 'lead', 'claude', 'fable', 'xhigh'), name: 'Claude'}, providers), 'Extra high');
  assert.equal(agentEffortLabel({...agent('reviewer', 'reviewer', 'antigravity', 'gemini-4-plain', 'default'), name: 'Antigravity'}, providers), null);
});

test('a seat kept by a model\'s short name is on the model its CLI lists by the whole one', () => {
  const listed = [provider('claude', [{id: 'opus', label: 'Opus 5.5', efforts: ['low', 'high']}, {id: 'claude-fable-5-2[1m]', label: 'Fable 5.2', efforts: ['low', 'max']},
    {id: 'claude-mythos-5-2', label: 'Mythos 5.2', efforts: ['max']}])];
  const on = model => ({...agent('lead', 'lead', 'claude', model, 'max'), name: 'Claude'});
  assert.equal(agentModelName(on('fable'), listed), 'Claude Fable 5.2');
  assert.equal(agentModelName(on('claude-fable-5-2[1m]'), listed), 'Claude Fable 5.2');
  assert.equal(agentModelName(on('claude-mythos-5-2'), listed), 'Claude Mythos 5.2');
  assert.deepEqual(effortsOf({provider: 'claude', model: 'fable', effort: 'max'}, listed), ['low', 'max']);
  // A name no listed model has stays as it was kept.
  assert.equal(agentModelName(on('sonnet'), listed), 'Claude sonnet');
  assert.deepEqual(effortsOf({provider: 'claude', model: 'sonnet', effort: 'max'}, listed), []);
});

test('efforts read as words, also one a CLI adds later', () => {
  assert.deepEqual(['default', 'low', 'xhigh', 'max', 'turbo'].map(effortLabel), ['Default', 'Low', 'Extra high', 'Max', 'Turbo']);
});

test('leadWaitNote describes who the lead is waiting on during delegation', () => {
  const active = handle => ({channelId: 'w1', handle, working: true, note: 'Working'});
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
  const active = (handle, note) => ({channelId: 'w1', handle, working: true, note});
  const msg = (from, to, kind, body = '', extras = {}) => ({
    id: `${from}-${kind}`, seq: 1, channelId: 'w1', runId: 'r1', from, to, kind, body, main: false, createdAt: 0, ...extras,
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
  const doing = (handle, working, author) => ({channelId: 'w1', handle, working, note: '', ...(author ? {author} : null)});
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

test('a seat on its CLI\'s own default names the model the CLI marks as its default, else the CLI', () => {
  const named = providers.map(item => ({...item, name: {claude: 'Claude Code', codex: 'Codex', antigravity: 'Antigravity', grok: 'Grok Build'}[item.id]}));
  assert.equal(agentModelName({provider: 'codex', model: 'default', name: 'Codex'}, named), 'Codex');
  assert.equal(agentModelName({provider: 'antigravity', model: 'default', name: 'Antigravity'}, named), 'Antigravity');
  assert.equal(agentModelName({provider: 'claude', model: 'opus', name: 'Claude'}, named), 'Claude Opus 5.5');
  const marked = named.map(item => (item.id === 'codex' ? {...item, models: item.models.map(model => ({...model, default: true}))} : item));
  assert.equal(agentModelName({provider: 'codex', model: 'default', name: 'Codex'}, marked), 'GPT-6.2 Sol');
  assert.equal(agentModelName({provider: 'grok', model: 'grok-4.7', name: 'Grok'}, named), 'Grok 4.7');
});

test('a CLI is at its limit until the time it stopped at passes', () => {
  assert.equal(atLimit({limitedUntil: 2000}, 1000), true);
  assert.equal(atLimit({limitedUntil: 1000}, 2000), false);
  assert.equal(atLimit({limitedUntil: null}, 1000), false);
  assert.equal(atLimit(undefined, 1000), false);
});

test('a member at rest says which worker it is, Auto and At limit, and nothing more for a pinned lead or reviewer', () => {
  assert.equal(memberIdleLine({handle: 'worker-1', role: 'worker', auto: true}, false), 'Worker 1 · Auto');
  assert.equal(memberIdleLine({handle: 'worker-2', role: 'worker', auto: false}, true), 'Worker 2 · At limit');
  assert.equal(memberIdleLine({handle: 'lead', role: 'lead', auto: true}, false), 'Auto');
  assert.equal(memberIdleLine({handle: 'reviewer', role: 'reviewer', auto: false}, true), 'At limit');
  assert.equal(memberIdleLine({handle: 'lead', role: 'lead', auto: false}, false), '');
});

test('a member\'s seat line says which worker, Auto or its effort, Fast and At limit, and nothing for a model without efforts', () => {
  assert.equal(memberSeatLine(agent('lead', 'lead', 'claude', 'opus', 'high', {fast: true}), providers, false), 'High · Fast');
  assert.equal(memberSeatLine(agent('lead', 'lead', 'claude', 'opus', 'default'), providers, false), 'Default');
  assert.equal(memberSeatLine(agent('worker-2', 'worker', 'claude', 'haiku', 'high', {auto: true}), providers, true), 'Worker 2 · Auto · At limit');
  assert.equal(memberSeatLine(agent('worker-1', 'worker', 'claude', 'haiku', 'xhigh'), providers, false), 'Worker 1 · Default');
  assert.equal(memberSeatLine(agent('reviewer', 'reviewer', 'antigravity', 'gemini-4-plain', 'default'), providers, false), '');
  assert.equal(memberSeatLine(agent('reviewer', 'reviewer', 'antigravity', 'gemini-4-plain', 'default'), providers, true), 'At limit');
});

test('a model search finds models by name, id or CLI, every word, and leaves out CLIs with none', () => {
  const named = providers.map(item => ({...item, name: {claude: 'Claude Code', codex: 'Codex', antigravity: 'Antigravity', grok: 'Grok Build'}[item.id]}));
  const ids = query => modelsMatching(named, query).map(found => `${found.provider.id}:${found.models.map(model => model.id).join(',')}`);
  assert.equal(ids('').length, 4);
  assert.deepEqual(ids('OPUS'), ['claude:opus']);
  assert.deepEqual(ids('claude h'), ['claude:haiku']);
  assert.deepEqual(ids('gemini-4-n'), ['antigravity:gemini-4-neon']);
  assert.deepEqual(ids('codex'), ['codex:gpt-6.2-sol']);
  assert.deepEqual(ids('grok 4.7'), ['grok:grok-4.7']);
  assert.deepEqual(ids('nothing like it'), []);
  assert.deepEqual(modelsMatching(named.map(item => (item.id === 'claude' ? {...item, signedIn: false} : item)), 'opus'), []);
});

test('a model that runs on this computer is named by its plain name and found by "local"', () => {
  const opencode = {id: 'opencode', name: 'OpenCode', agent: 'OpenCode', signedIn: true, models: [
    {id: 'opencode/big-pickle', label: 'opencode/big-pickle', efforts: [], fast: false, default: false},
    {id: 'umbratic/qwen4-35b-a3b', label: 'Qwen4 35B A3B', efforts: [], contextWindow: 131072, fast: false, default: false, local: true},
  ]};
  assert.equal(modelLabel(opencode.models[1]), 'Qwen4 35B A3B');
  assert.equal(agentModelName({provider: 'opencode', model: 'umbratic/qwen4-35b-a3b', name: 'OpenCode'}, [opencode]), 'Qwen4 35B A3B');
  assert.deepEqual(modelsMatching([opencode], 'local').map(found => found.models.map(model => model.id)), [['umbratic/qwen4-35b-a3b']]);
  assert.deepEqual(modelsMatching([opencode], 'qwen').map(found => found.models.length), [1]);
});

test('Auto stays in a searched picker only while the search spells it', () => {
  assert.equal(autoMatches(''), true);
  assert.equal(autoMatches(' Au '), true);
  assert.equal(autoMatches('auto'), true);
  assert.equal(autoMatches('opus'), false);
  assert.equal(autoMatches('auto opus'), false);
});
