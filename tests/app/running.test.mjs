import test from 'node:test';
import assert from 'node:assert/strict';
import {cliRunning, noteSeen, running, shownRunning, subAgentName, subAgentSteps} from '../../packages/app/src/running.ts';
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

const ended = call => tool('agentDone', 'Sub-agent finished', {within: call});

test('a sub-agent of the CLI is running until a step under its call says it ended, whatever the agent does meanwhile', () => {
  const call = agentCall('t1', 'Find every place that sends an email.\nThen say what sets each off.');
  const inside = [tool('search', 'Searching the folder', {within: 't1'}), said('Found two.', {within: 't1'})];
  const going = cliRunning([tool('read', 'Reading a.ts'), call, ...inside]);
  assert.deepEqual(names(going), ['subagent Find every place that sends an email.']);
  assert.equal(going[0].at, call.at);
  // It opens what it did, in the log of the agent that started it.
  assert.deepEqual(going[0].open, {handle: 'lead', runId: 'r', call: 't1'});
  // One started in the background goes on while the agent that started it writes and works.
  assert.equal(cliRunning([call, said('I started a sub-agent.'), tool('read', 'Reading b.ts'), ...inside]).length, 1);
  assert.deepEqual(cliRunning([call, ...inside, ended('t1'), said('Both are fine.')]), []);
  // Several started at once run side by side, and each ends by itself.
  const second = agentCall('t2', 'Check the tests.');
  assert.equal(cliRunning([call, second, tool('read', 'Reading b.ts', {within: 't2'})]).length, 2);
  assert.deepEqual(names(cliRunning([call, second, ended('t1')])), ['subagent Check the tests.']);
  // One with no prompt is still named.
  assert.deepEqual(names(cliRunning([agentCall('t3', null)])), ['subagent Sub-agent']);
});

test('a sub-agent is named by its description when its CLI gave one, else by the start of what it was asked', () => {
  assert.equal(subAgentName(tool('agent', 'Short titles for DM chats', {call: 'a', detail: 'You are working in the Umbratic repo. Read AGENTS.md.'})),
    'Short titles for DM chats');
  assert.equal(subAgentName(agentCall('b', 'You are working in the Umbratic repo.\nRead AGENTS.md.')), 'You are working in the Umbratic repo.');
  assert.equal(subAgentName(agentCall('c', `${'word '.repeat(30)}`)).length, 80);
  assert.equal(subAgentName(agentCall('d', null)), 'Sub-agent');
});

test('a sub-agent started inside another ends with it', () => {
  const outer = agentCall('o', 'Outer');
  const inner = agentCall('i', 'Inner', {within: 'o'});
  assert.deepEqual(names(cliRunning([outer, inner])), ['subagent Outer', 'subagent Inner']);
  assert.deepEqual(names(cliRunning([outer, inner, ended('i'), tool('read', 'Reading c.ts', {within: 'o'})])), ['subagent Outer']);
  assert.deepEqual(cliRunning([outer, inner, ended('o')]), []);
});

test('a sub-agent’s own log: what it was asked, then its steps and those of one it started, live until it ends', () => {
  const call = agentCall('s', 'Look around');
  const inner = agentCall('n', 'Look deeper', {within: 's'});
  const steps = [tool('read', 'Reading a.ts'), call, said('Started it.'), tool('search', 'Searching the folder', {within: 's'}),
    inner, tool('read', 'Reading deep.ts', {within: 'n'}), tool('read', 'Reading other.ts', {within: 'x'})];
  const mine = subAgentSteps(steps, 's');
  assert.deepEqual(mine.steps.map(item => item.body), ['Working with a sub-agent', 'Searching the folder', 'Working with a sub-agent', 'Reading deep.ts']);
  // The step that started it stands as its first line, not with its steps folded under it.
  assert.equal(mine.steps[0].call, null);
  assert.equal(mine.started, call);
  assert.equal(mine.going, true);
  const over = subAgentSteps([...steps, said('Nothing else.', {within: 's'}), ended('s')], 's');
  assert.equal(over.going, false);
  assert.equal(over.steps.at(-2).body, 'Nothing else.');
  // On a page of a long log that does not reach back to its start, its steps there are all there is.
  const page = subAgentSteps(steps.slice(3), 's');
  assert.equal(page.started, null);
  assert.deepEqual(page.steps.map(item => item.body), ['Searching the folder', 'Working with a sub-agent', 'Reading deep.ts']);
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
  assert.deepEqual(cliRunning([call, inside, ended('s')]), []);
  // A step kept before steps said what they did is read by its words.
  assert.deepEqual(names(cliRunning([step('tool', 'Started task Old one')])), ['task Old one']);
  assert.equal(actOf({step: step('tool', 'Completed task Old one')}), 'taskCompleted');
});

test('a command left in the background runs until a step under its call says it ended, and opens what it printed', () => {
  const started = tool('run', 'Watch GitHub until the release is published', {call: 'b1', detail: 'gh run watch 123 --exit-status'});
  const foreground = tool('run', 'Running npm test');
  const steps = [started, said('I will wait for it.'), foreground, step('output', 'ok')];
  const going = cliRunning(steps);
  assert.deepEqual(names(going), ['command Watch GitHub until the release is published']);
  assert.equal(going[0].at, started.at);
  assert.deepEqual(going[0].open, {handle: 'lead', runId: 'r', call: 'b1'});
  // It ends with the step its CLI tells when it does, whether it finished, failed or was stopped.
  const done = [...steps, step('output', 'release published', {within: 'b1'}), tool('agentDone', 'Command finished', {within: 'b1'})];
  assert.deepEqual(cliRunning(done), []);
  assert.deepEqual(cliRunning([...steps, tool('agentDone', 'Command stopped', {within: 'b1'})]), []);
  // What a click opens: the command, what it printed, and that it ended.
  const mine = subAgentSteps(done, 'b1');
  assert.deepEqual(mine.steps.map(item => item.body), ['Watch GitHub until the release is published', 'release published', 'Command finished']);
  assert.equal(mine.going, false);
  // One started by a sub-agent ends with that sub-agent.
  const call = agentCall('s', 'Look around');
  const inner = tool('run', 'Serve the docs', {call: 'b2', within: 's', detail: 'npm run docs'});
  assert.deepEqual(names(cliRunning([call, inner])), ['subagent Look around', 'command Serve the docs']);
  assert.deepEqual(cliRunning([call, inner, ended('s')]), []);
});

test('a command is named by what the agent called it, else by the start of the command', () => {
  assert.equal(subAgentName(tool('run', 'Sleep then say done', {call: 'a', detail: 'sleep 20; echo done'})), 'Sleep then say done');
  assert.equal(subAgentName(tool('run', 'Running sleep 20; echo done', {call: 'b'})), 'sleep 20; echo done');
  // A long command the step cut short is named by the start of the whole of it.
  const long = `npm run build && ${'x'.repeat(80)}`;
  assert.equal(subAgentName(tool('run', `Running ${long.slice(0, 60)}…`, {call: 'c', detail: long})), `${long.slice(0, 79)}…`);
  assert.equal(subAgentName(tool('run', '', {call: 'd'})), 'Command');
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

test('what runs in a chat: agents at work but the lead, tasks being worked on, and the CLIs’ own, subagents first, then commands, each oldest first', () => {
  const author = {name: 'Codex', role: 'worker', provider: 'codex', model: 'gpt-6'};
  const now = 5000;
  const items = running({
    activity: activity(['lead', true], ['subagent-2', true, author], ['subagent-1', true], ['worker-3', false]),
    tasks: [task('2', 'working'), task('1', 'working'), task('3', 'done'), task('4', 'waiting')],
    logs: [[tool('taskStarted', 'Started task Fix it', {at: 5}), agentCall('t', 'Explore', {at: 50}),
      tool('run', 'Poll the release', {at: 7, call: 'b', detail: 'gh release view'})]],
    seen: new Map([['subagent-2', 40]]), agents: [], providers, now,
  });
  assert.deepEqual(names(items),
    ['subagent Worker 1', 'subagent Worker 1', 'subagent Subagent 2', 'subagent Explore', 'subagent Subagent 1', 'command Poll the release', 'task Fix it']);
  assert.equal(items[0].model, 'Codex');
  assert.match(items[2].model, /6/);
  assert.equal(items[4].model, undefined);
  assert.deepEqual(items[0].open, {task: '1'});
  assert.deepEqual(items[1].open, {task: '2'});
  assert.deepEqual(items[2].open, {handle: 'subagent-2'});
  assert.equal(items[4].at, now);
  assert.deepEqual(items[5].open, {handle: 'lead', runId: 'r', call: 'b'});
  assert.deepEqual(items[3].open, {handle: 'lead', runId: 'r', call: 't'});
  assert.deepEqual(running({activity: {}, tasks: [], logs: [], seen: new Map(), agents: [], providers, now}), []);
});

test('a channel’s worker is named by its seat and its model', () => {
  const agents = [{handle: 'worker-1', role: 'worker', provider: 'codex', model: 'default', effort: 'default', fast: false, name: 'Codex', auto: true}];
  const [worker] = running({activity: activity(['worker-1', true]), tasks: [], logs: [], seen: new Map(), agents, providers, now: 1});
  assert.equal(worker.name, 'Worker 1');
  assert.equal(worker.model, 'Codex');
  assert.deepEqual(worker.open, {handle: 'worker-1'});
});

test('the card shows four rows at most when collapsed, the last saying how many more', () => {
  const list = n => Array.from({length: n}, (_, index) => index);
  assert.deepEqual(shownRunning(list(4)), {rows: list(4), more: 0});
  assert.deepEqual(shownRunning(list(8)), {rows: list(3), more: 5});
  assert.deepEqual(shownRunning([]), {rows: [], more: 0});
  // A short chat has room for fewer lines, and none for no line.
  assert.deepEqual(shownRunning(list(8), 3), {rows: list(2), more: 6});
  assert.deepEqual(shownRunning(list(8), 0), {rows: [], more: 0});
  assert.deepEqual(shownRunning(list(8), -2), {rows: [], more: 0});
});

test('a worker running an active task is shown once as that task row instead of twice', () => {
  const items = running({
    activity: activity(['worker-1', true], ['worker-2', true], ['reviewer', true]),
    tasks: [task('1', 'working', {handle: 'worker-1', title: 'Deep read: installer'}), task('2', 'working', {handle: 'worker-2', title: 'Deep read: core'})],
    logs: [],
    seen: new Map([['worker-1', 10], ['worker-2', 20], ['reviewer', 30]]),
    agents: [],
    providers,
    now: 1000,
  });
  assert.deepEqual(names(items), ['subagent Worker 1', 'subagent Worker 2', 'subagent Reviewer']);
  assert.match(items[0].tip, /Worker 1.*Deep read: installer/);
  assert.deepEqual(items[0].open, {task: '1'});
  assert.deepEqual(items[1].open, {task: '2'});
});

test('open browsers appear first, labeled Browser when alone and by agent when several are open', () => {
  const browser = (id, handle, url, startedAt) => ({id, channelId: 'c', handle, title: 'App', url, startedAt});
  const single = running({
    activity: activity(['worker-1', true]),
    tasks: [task('1', 'working')],
    logs: [],
    seen: new Map([['worker-1', 10]]),
    agents: [],
    providers,
    now: 1000,
    browsers: [browser('b1', 'lead', 'https://localhost:3000/login/', 200)],
  });
  assert.deepEqual(names(single), ['browser Browser', 'subagent Worker 1']);
  assert.deepEqual(single[1].open, {task: '1'});
  assert.deepEqual(single[0].open, {browser: 'b1'});
  assert.equal(single[0].tip, 'Browser \u2014 localhost:3000/login');

  const multi = running({
    activity: {},
    tasks: [],
    logs: [],
    seen: new Map(),
    agents: [],
    providers,
    now: 1000,
    browsers: [
      browser('b2', 'worker-2', 'about:blank', 300),
      browser('b1', 'lead', 'http://127.0.0.1:8080', 100),
    ],
  });
  assert.deepEqual(names(multi), ['browser Browser', 'browser Worker 2']);
  assert.equal(multi[1].tip, 'Worker 2 \u00b7 Browser \u2014 App');
});

test('open computer-use windows appear after browsers and before subagents, oldest first', () => {
  const computer = (id, handle, app, title, startedAt) => ({
    id, channelId: 'c', handle, app, title, width: 1280, height: 720, startedAt, background: true,
  });
  const browser = (id, handle, url, startedAt) => ({id, channelId: 'c', handle, title: 'App', url, startedAt});
  const items = running({
    activity: activity(['worker-1', true]),
    tasks: [task('1', 'working')],
    logs: [],
    seen: new Map([['worker-1', 10]]),
    agents: [],
    providers,
    now: 1000,
    browsers: [browser('b1', 'lead', 'https://localhost:3000', 500)],
    computers: [
      computer('cu2', 'worker-2', 'Umbratic', 'Settings', 300),
      computer('cu1', 'lead', 'Calculator', 'Calculator', 100),
      computer('cu3', 'lead', '   ', '', 400),
    ],
  });
  assert.deepEqual(names(items), ['browser Browser', 'computer Calculator', 'computer Umbratic', 'computer App', 'subagent Worker 1']);
  assert.deepEqual(items[1].open, {computer: 'cu1'});
  assert.equal(items[1].tip, 'Calculator');
  assert.deepEqual(items[2].open, {computer: 'cu2'});
  assert.equal(items[2].tip, 'Worker 2 \u00b7 Umbratic \u2014 Settings');
  assert.deepEqual(items[3].open, {computer: 'cu3'});
  assert.equal(items[3].tip, 'App');
});
