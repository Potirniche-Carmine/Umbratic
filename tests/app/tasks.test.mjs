import assert from 'node:assert/strict';
import test from 'node:test';
import {clockTime, movedLine, needsYou, notesCount, openTaskOf, pausedLine, suggestedReply, taskStatusLabel, placeTasks, repliesLabel, replyPlaceholder, statusWord, stepsByMessage, taskNeedsYou, taskOpen, taskThread,
  withWaitingTasks, workingWho} from '../../packages/app/src/tasks.ts';

const author = {name: 'Codex', role: 'worker', provider: 'codex', model: 'gpt'};
const message = (seq, from, extra = {}) => ({id: `m${seq}`, channelId: 'c', runId: 'r', seq, from, to: [], kind: 'message', main: true, body: '', verdict: null,
  author: from === 'user' ? null : author, thread: null, at: seq, ...extra});
const task = (id, more = {}) => ({id, channelId: 'c', handle: 'worker-1', title: `Task ${id}`, status: 'working', writes: true, request: '', author,
  replies: 1, rootSeq: 0, createdAt: Number(id), updatedAt: Number(id), ...more});
const channel = (id, more = {}) => ({id, projectId: 'p1', kind: 'channel', name: id, folder: null, extraFolders: [], model: null, worktree: true, working: false, unread: 0, waiting: null,
  repliedAt: null, archived: false, createdAt: 0, ...more});

test('a task hangs under the lead message it names, else the newest lead message before it, else the message it was started after', () => {
  const main = [message(1, 'user'), message(2, 'lead'), message(5, 'user'), message(7, 'lead')];
  const placed = placeTasks(main, [task('3', {rootSeq: 7}), task('1', {rootSeq: 2}), task('2', {rootSeq: 2}), task('4', {rootSeq: 6})]);
  assert.deepEqual(Object.fromEntries(Object.entries(placed).map(([id, list]) => [id, list.map(item => item.id)])), {m2: ['1', '2', '4'], m7: ['3']});
  // Before the lead has said anything, its tasks stay under the message they were started after.
  assert.deepEqual(Object.keys(placeTasks([message(1, 'user'), message(3, 'user')], [task('2', {rootSeq: 0})])), ['m1']);
  assert.deepEqual(Object.keys(placeTasks([message(1, 'user')], [task('1', {rootSeq: 0})])), ['m1']);
  assert.deepEqual(placeTasks([], [task('1')]), {});
  assert.deepEqual(placeTasks(main, []), {});
  // Tasks under one message are in the order they were started, by number.
  assert.deepEqual(placeTasks(main, [task('10', {rootSeq: 7}), task('9', {rootSeq: 7})]).m7.map(item => item.id), ['9', '10']);
  // Once the lead is done with a task it has no row, unless its changes wait on the person.
  const over = placeTasks(main, [task('1', {rootSeq: 2, status: 'done'}), task('2', {rootSeq: 2, status: 'stopped'}),
    task('3', {rootSeq: 7, status: 'stopped', landing: {status: 'blocked'}}), task('4', {rootSeq: 7, status: 'queued'})]);
  assert.deepEqual(Object.fromEntries(Object.entries(over).map(([id, list]) => [id, list.map(item => item.id)])), {m7: ['3', '4']});
  assert.deepEqual(placeTasks(main, [task('1', {status: 'done'})]), {});
});

test("a task's thread is its messages, oldest first", () => {
  const list = [message(4, 'worker-1', {thread: '1', main: false}), message(1, 'user'), message(2, 'lead', {thread: '1', main: false, kind: 'task'}),
    message(3, 'worker-2', {thread: '2', main: false})];
  assert.deepEqual(taskThread(list, '1').map(item => item.seq), [2, 4]);
  assert.deepEqual(taskThread(list, '3'), []);
});

test('a status reads as one word, and only a task with a blocked landing needs the person', () => {
  assert.deepEqual(['working', 'waiting', 'done', 'failed', 'stopped'].map(statusWord), ['Working', 'Waiting', 'Done', 'Failed', 'Stopped']);
  assert.deepEqual(['working', 'waiting', 'done', 'failed', 'stopped'].map(status => taskNeedsYou({status})), [false, false, false, false, false]);
  assert.equal(taskNeedsYou({status: 'waiting', landing: {status: 'blocked'}}), true);
  assert.equal(taskNeedsYou({status: 'done', landing: {status: 'blocked'}}), true);
  assert.equal(taskStatusLabel({status: 'waiting', resumesAt: null}), 'Waiting on lead');
  assert.equal(taskStatusLabel({status: 'waiting', resumesAt: null, landing: {status: 'blocked'}}), 'Waiting');
  assert.deepEqual(['working', 'waiting', 'done', 'failed', 'stopped'].map(status => taskOpen({status})), [true, true, false, true, false]);
  assert.equal(replyPlaceholder({status: 'working', handle: 'worker-2'}), 'Reply to Worker 2…');
  assert.equal(replyPlaceholder({status: 'done', handle: 'worker-2'}), 'This task is over');
  assert.equal(repliesLabel(1), '1 reply');
  assert.equal(repliesLabel(3), '3 replies');
});

test('a channel needs the person when its lead asked or a task landing was blocked, not when a worker waits on the lead', () => {
  assert.equal(needsYou(channel('a'), undefined), false);
  assert.equal(needsYou(channel('a'), [task('1'), task('2', {status: 'done'})]), false);
  assert.equal(needsYou(channel('a'), [task('1', {status: 'waiting'})]), false);
  assert.equal(needsYou(channel('a'), [task('1', {status: 'waiting', landing: {status: 'blocked'}})]), true);
  assert.equal(needsYou(channel('a', {waiting: 'stopped'}), []), true);
  // An agent that asks before it uses a tool waits on the person too.
  assert.equal(needsYou(channel('a', {asking: {id: 'r-1', agent: 'Worker 1', tool: 'Bash', detail: 'make'}}), []), true);
  const list = [channel('a'), channel('b'), channel('c', {waiting: 'stopped'})];
  const shown = withWaitingTasks(list, {b: [task('1', {status: 'waiting', landing: {status: 'blocked'}})], c: [task('1', {status: 'waiting'})]});
  assert.deepEqual(shown.map(item => item.waiting), [null, 'question', 'stopped']);
  assert.equal(shown[0], list[0]);
  // Re-running with an unchanged waiting channel keeps the same derived object reference.
  const shownAgain = withWaitingTasks(list, {a: [task('2')], b: [task('1', {status: 'waiting', landing: {status: 'blocked'}})], c: [task('1', {status: 'waiting'})]});
  assert.equal(shownAgain[1], shown[1]);
  // A worker waiting on the lead leaves the list unchanged, so nothing draws again.
  assert.equal(withWaitingTasks(list, {a: [task('1', {status: 'waiting'})]}), list);
});

test("a worker's open task is its newest one still working or waiting", () => {
  const list = [task('1', {status: 'done'}), task('2', {status: 'waiting'}), task('3', {handle: 'worker-2'}), task('4', {status: 'stopped'})];
  assert.equal(openTaskOf(list, 'worker-1')?.id, '2');
  assert.equal(openTaskOf(list, 'worker-2')?.id, '3');
  assert.equal(openTaskOf(list, 'worker-3'), null);
  assert.equal(openTaskOf(undefined, 'worker-1'), null);
});

test("an agent's steps in a task go with the message they led to, and the rest with the turn it is in", () => {
  const thread = [message(2, 'lead', {kind: 'task'}), message(5, 'worker-1', {kind: 'report'}), message(6, 'reviewer', {kind: 'review'}), message(9, 'worker-1', {kind: 'report'})];
  const step = (id, handle, after) => ({id, channelId: 'c', runId: 'task-1', handle, after, kind: 'tool', body: `step ${id}`, detail: null, at: id});
  const steps = [step(1, 'worker-1', 2), step(2, 'worker-1', 2), step(3, 'reviewer', 5), step(4, 'worker-1', 6), step(5, 'worker-1', 9)];
  const worker = stepsByMessage(thread, 'worker-1', steps);
  assert.deepEqual(Object.fromEntries(Object.entries(worker.byMessage).map(([id, list]) => [id, list.map(item => item.id)])), {m5: [1, 2], m9: [4]});
  assert.deepEqual(worker.rest.map(item => item.id), [5]);
  const reviewer = stepsByMessage(thread, 'reviewer', steps);
  assert.deepEqual(reviewer.byMessage.m6.map(item => item.id), [3]);
  assert.deepEqual(reviewer.rest, []);
});

test('the working line names the lead while it works, else only its team', () => {
  assert.deepEqual(workingWho([]), {text: 'Lead', handle: 'lead'});
  assert.deepEqual(workingWho(['worker-1', 'lead']), {text: 'Lead', handle: 'lead'});
  assert.deepEqual(workingWho(['worker-2']), {text: 'Team', handle: null});
  assert.deepEqual(workingWho(['worker-1', 'reviewer']), {text: 'Team', handle: null});
});

test('a time reads as a clock says it, with its weekday when it is not today', () => {
  const today = new Date(2026, 11, 15, 9, 0).getTime();
  assert.equal(clockTime(new Date(2026, 11, 15, 15, 40).getTime(), today), '3:40 PM');
  assert.equal(clockTime(new Date(2026, 11, 15, 0, 5).getTime(), today), '12:05 AM');
  assert.equal(clockTime(new Date(2026, 11, 15, 12, 0).getTime(), today), '12:00 PM');
  assert.equal(clockTime(new Date(2026, 11, 16, 9, 5).getTime(), today), 'Wednesday 9:05 AM');
});

const clis = [{id: 'claude', name: 'Claude Code'}, {id: 'codex', name: 'Codex'}, {id: 'grok', name: 'Grok Build'}];

test('a task paused at a usage limit says until when; any other says its word', () => {
  const now = new Date(2026, 11, 15, 9, 0).getTime();
  const at = new Date(2026, 11, 15, 15, 40).getTime();
  assert.equal(taskStatusLabel({status: 'paused', resumesAt: at}, now), 'Paused until 3:40 PM');
  assert.equal(taskStatusLabel({status: 'paused', resumesAt: null}, now), 'Paused');
  assert.equal(taskStatusLabel({status: 'working', resumesAt: null}, now), 'Working');
  assert.equal(statusWord('paused'), 'Paused');
  // A paused task is still open, and its worker is still on it.
  assert.equal(taskOpen({status: 'paused'}), true);
  assert.equal(openTaskOf([task('1', {status: 'paused'})], 'worker-1')?.id, '1');
  assert.equal(taskNeedsYou({status: 'paused'}), false);
});

test('a paused channel says until when, and whose limits', () => {
  const now = new Date(2026, 11, 15, 9, 0).getTime();
  const at = new Date(2026, 11, 15, 15, 40).getTime();
  assert.equal(pausedLine({pausedUntil: at, pausedBy: ['claude', 'codex']}, clis, [], now), 'Paused until 3:40 PM · Claude Code and Codex limits');
  assert.equal(pausedLine({pausedUntil: at, pausedBy: ['codex']}, clis, [], now), 'Paused until 3:40 PM · Codex limit');
  assert.equal(pausedLine({pausedUntil: at, pausedBy: ['claude', 'codex', 'grok']}, clis, [], now), 'Paused until 3:40 PM · Claude Code, Codex and Grok Build limits');
  assert.equal(pausedLine({pausedUntil: null, pausedBy: []}, clis, [], now), null);
  // It waits on no one: no needs-you dot for a task that waits in it either.
  const paused = channel('a', {pausedUntil: at, pausedBy: ['claude']});
  assert.equal(withWaitingTasks([paused], {a: [task('1', {status: 'waiting'})]})[0].waiting, null);
});

test('a moved line names where the work went and until when the CLI it left is at its limit', () => {
  const now = new Date(2026, 11, 15, 9, 0).getTime();
  const until = new Date(2026, 11, 15, 15, 40).getTime();
  assert.equal(movedLine(JSON.stringify({from: 'claude', to: 'codex', until}), clis, now), 'Moved to Codex: Claude Code is at its limit until 3:40 PM.');
  assert.equal(movedLine(JSON.stringify({from: 'codex', to: 'grok', until: null}), clis, now), 'Moved to Grok Build: Codex is at its limit.');
});

test('a chat paused only by its tasks, and one whose limit has reset, say so', () => {
  const now = new Date(2026, 11, 15, 9, 0).getTime();
  const at = new Date(2026, 11, 15, 15, 40).getTime();
  const tasks = [task('1', {status: 'paused', resumesAt: at + 60_000}), task('2', {status: 'paused', resumesAt: at}), task('3', {status: 'working'})];
  const idle = {pausedUntil: null, pausedBy: [], waiting: null};
  assert.equal(pausedLine({...idle, tasksPaused: true}, clis, tasks, now), 'Paused until 3:40 PM');
  assert.equal(pausedLine({...idle, tasksPaused: false}, clis, tasks, now), null);
  assert.equal(pausedLine({pausedUntil: at, pausedBy: ['codex'], waiting: 'limit'}, clis, [], at + 1), 'Limit reset');
  assert.equal(pausedLine({pausedUntil: at, pausedBy: ['codex'], waiting: null}, clis, [], at + 1), 'Limit reset');
  assert.equal(taskStatusLabel(tasks[1], at + 1), 'Limit reset');
});

test('notes say how long they are only near the most they hold', () => {
  assert.equal(notesCount('x'.repeat(18_000)), null);
  assert.equal(notesCount('x'.repeat(18_412)), '18,412 / 20,000');
});

test('a suggested reply is offered only while the chat waits for nothing but a message', () => {
  const chat = {suggestion: 'Run the tests', working: false, pausedUntil: null, asking: null, waiting: null};
  assert.equal(suggestedReply(chat, true), 'Run the tests');
  assert.equal(suggestedReply({...chat, waiting: 'question'}, true), 'Run the tests');
  assert.equal(suggestedReply(chat, false), null);
  for (const busy of [{working: true}, {pausedUntil: 1}, {asking: {}}, {waiting: 'limit'}, {waiting: 'stopped'}, {suggestion: null}, {suggestion: undefined}]) {
    assert.equal(suggestedReply({...chat, ...busy}, true), null);
  }
});
