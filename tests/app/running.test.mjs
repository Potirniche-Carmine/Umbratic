import test from 'node:test';
import assert from 'node:assert/strict';
import {cliRunning, noteSeen, running, shownRunning} from '../../packages/app/src/running.ts';
import {actOf} from '../../packages/app/src/stretches.ts';

let id = 0;
const step = (kind, body, extra = {}) => ({
  id: ++id, channelId: 'c', runId: 'r', handle: 'lead', after: 0, kind, body, detail: null, at: 1000 + id, call: null, within: null, act: null, ...extra,
});
const tool = (act, body, extra = {}) => step('tool', body, {act, ...extra});
const said = (body, extra = {}) => step('text', body, extra);
const agentCall = (call, prompt, extra = {}) => tool('agent', 'Working with a sub-agent', {call, detail: prompt, ...extra});
const names = items => items.map(item => `${item.kind} ${item.name}`);

const providers = [{id: 'claude', name: 'Claude Code', agent: 'Claude', models: []}, {id: 'codex', name: 'Codex', agent: 'Codex', models: []}];
const activity = (...list) => Object.fromEntries(list.map(([handle, working, author]) => [handle, {channelId: 'c', handle, working, note: '', author}]));
const task = (taskId, status, extra = {}) => ({id: taskId, channelId: 'c', handle: 'worker-1', title: `Task ${taskId}`, status, writes: true, request: '',
  author: {name: 'Codex', role: 'worker', provider: 'codex', model: ''}, replies: 0, rootSeq: 1, landing: null, resumesAt: null,
  createdAt: Number(taskId) * 10, updatedAt: 0, ...extra});

test('a sub-agent of the CLI is running until the agent that started it takes a step of its own again', () => {
  const call = agentCall('t1', 'Find every place that sends an email.\nThen say what sets each off.');
  const inside = [tool('search', 'Searching the folder', {within: 't1'}), said('Found two.', {within: 't1'})];
  const going = cliRunning([tool('read', 'Reading a.ts'), call, ...inside]);
  assert.deepEqual(names(going), ['subagent Find every place that sends an email.']);
  assert.equal(going[0].at, call.at);
  assert.equal(going[0].open, undefined);
  assert.deepEqual(cliRunning([call, ...inside, said('Both are fine.')]), []);
  // Several started at once run side by side, and each one's steps leave the others going.
  const second = agentCall('t2', 'Check the tests.');
  assert.equal(cliRunning([call, second, tool('read', 'Reading b.ts', {within: 't2'})]).length, 2);
  // One with no prompt is still named.
  assert.deepEqual(names(cliRunning([agentCall('t3', null)])), ['subagent Sub-agent']);
});

test('a sub-agent started inside another ends with it', () => {
  const outer = agentCall('o', 'Outer');
  const inner = agentCall('i', 'Inner', {within: 'o'});
  assert.deepEqual(names(cliRunning([outer, inner])), ['subagent Outer', 'subagent Inner']);
  assert.deepEqual(names(cliRunning([outer, inner, tool('read', 'Reading c.ts', {within: 'o'})])), ['subagent Outer']);
  assert.deepEqual(cliRunning([outer, inner, said('Done.')]), []);
});

test('a to-do is going from its start until it is completed, and a sub-agent’s to-dos end with the sub-agent', () => {
  const steps = [tool('taskAdded', 'Added task Write tests'), tool('taskStarted', 'Started task Write tests'), tool('taskAdded', 'Added task Ship it')];
  assert.deepEqual(names(cliRunning(steps)), ['task Write tests']);
  assert.deepEqual(cliRunning([...steps, tool('taskCompleted', 'Completed task Write tests')]), []);
  // Started again after it was completed, it is going again.
  assert.deepEqual(names(cliRunning([...steps, tool('taskCompleted', 'Completed task Write tests'), tool('taskStarted', 'Started task Write tests')])),
    ['task Write tests']);
  const call = agentCall('s', 'Look around');
  const inside = tool('taskStarted', 'Started task Look in src', {within: 's'});
  assert.deepEqual(names(cliRunning([call, inside])), ['subagent Look around', 'task Look in src']);
  assert.deepEqual(cliRunning([call, inside, said('Back.')]), []);
  // A step kept before steps said what they did is read by its words.
  assert.deepEqual(names(cliRunning([step('tool', 'Started task Old one')])), ['task Old one']);
  assert.equal(actOf({step: step('tool', 'Completed task Old one')}), 'taskCompleted');
});

test('first seen at work is kept while an agent works and forgotten once it stops', () => {
  const seen = new Map();
  noteSeen(seen, activity(['subagent-1', true], ['lead', false]), 100);
  assert.deepEqual([...seen], [['subagent-1', 100]]);
  noteSeen(seen, activity(['subagent-1', true], ['subagent-2', true]), 200);
  assert.deepEqual([...seen], [['subagent-1', 100], ['subagent-2', 200]]);
  noteSeen(seen, activity(['subagent-1', false], ['subagent-2', true]), 300);
  assert.deepEqual([...seen], [['subagent-2', 200]]);
});

test('what runs in a chat: agents at work but the lead, tasks being worked on, and the CLIs’ own, subagents first and oldest first', () => {
  const author = {name: 'Codex', role: 'worker', provider: 'codex', model: 'gpt-6'};
  const now = 5000;
  const items = running({
    activity: activity(['lead', true], ['subagent-2', true, author], ['subagent-1', true], ['worker-3', false]),
    tasks: [task('2', 'working'), task('1', 'working'), task('3', 'done'), task('4', 'waiting')],
    logs: [[tool('taskStarted', 'Started task Fix it', {at: 5}), agentCall('t', 'Explore', {at: 50})]],
    seen: new Map([['subagent-2', 40]]), agents: [], providers, now,
  });
  assert.deepEqual(names(items), ['subagent Subagent 2', 'subagent Explore', 'subagent Subagent 1', 'task Fix it', 'task Task 1', 'task Task 2']);
  assert.match(items[0].model, /6/);
  assert.equal(items[2].model, undefined);
  assert.deepEqual(items[0].open, {handle: 'subagent-2'});
  assert.equal(items[2].at, now);
  assert.deepEqual(items[4].open, {task: '1'});
  assert.equal(items[1].open, undefined);
  assert.deepEqual(running({activity: {}, tasks: [], logs: [], seen: new Map(), agents: [], providers, now}), []);
});

test('a channel’s worker is named by its seat and its model', () => {
  const agents = [{handle: 'worker-1', role: 'worker', provider: 'codex', model: 'default', effort: 'default', fast: false, name: 'Codex', auto: true}];
  const [worker] = running({activity: activity(['worker-1', true]), tasks: [], logs: [], seen: new Map(), agents, providers, now: 1});
  assert.equal(worker.name, 'Worker 1');
  assert.equal(worker.model, 'Codex');
  assert.deepEqual(worker.open, {handle: 'worker-1'});
});

test('the card shows five rows at most, the last saying how many more', () => {
  const list = n => Array.from({length: n}, (_, index) => index);
  assert.deepEqual(shownRunning(list(5)), {rows: list(5), more: 0});
  assert.deepEqual(shownRunning(list(8)), {rows: list(4), more: 4});
  assert.deepEqual(shownRunning([]), {rows: [], more: 0});
});
