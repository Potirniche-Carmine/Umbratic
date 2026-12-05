import test from 'node:test';
import assert from 'node:assert/strict';
import {caption, groupRuns, pillAnchor, pillText, review, subAgents, thread} from '../../packages/app/src/runs.ts';

let seq = 0;
const author = (name, role, provider = 'claude') => ({name, role, provider, model: 'm'});
const message = (runId, from, to, kind, main, extra = {}) => ({
  id: `m${++seq}`, workstreamId: 'w1', runId, seq, from, to, kind, main, body: `${kind} from ${from}`, verdict: null,
  author: from === 'user' ? null : author(from === 'qa' ? 'Codex' : 'Claude', from === 'orchestrator' ? 'orchestrator' : from === 'qa' ? 'qa' : 'worker', from === 'qa' ? 'codex' : 'claude'),
  at: seq, ...extra,
});

test('groups messages into runs in the order the runs started, each in sequence', () => {
  const a1 = message('a', 'user', ['orchestrator'], 'message', true);
  const b1 = message('b', 'user', ['orchestrator'], 'message', true);
  const a2 = message('a', 'orchestrator', ['user'], 'message', true);
  const runs = groupRuns([a2, b1, a1]);
  assert.deepEqual(runs.map(run => run.id), ['a', 'b']);
  assert.deepEqual(runs[0].messages.map(item => item.id), [a1.id, a2.id]);
  assert.deepEqual(groupRuns([]), []);
});

test('a delegated run lists its sub-agents, threads, verdict and pill', () => {
  const list = [
    message('r', 'user', ['orchestrator'], 'message', true),
    message('r', 'orchestrator', ['worker-1'], 'task', false),
    message('r', 'orchestrator', ['worker-2'], 'task', false),
    message('r', 'worker-1', ['qa'], 'report', false),
    message('r', 'qa', ['worker-1'], 'review', false, {verdict: 'fail'}),
    message('r', 'worker-1', ['qa'], 'report', false),
    message('r', 'qa', ['worker-1'], 'review', false, {verdict: 'pass'}),
    message('r', 'worker-2', ['qa'], 'report', false),
    message('r', 'qa', ['worker-2'], 'review', false, {verdict: 'pass'}),
    message('r', 'orchestrator', ['user'], 'message', true),
  ];
  const [run] = groupRuns(list);
  assert.deepEqual(subAgents(run), ['worker-1', 'worker-2', 'qa']);
  assert.equal(thread(run, 'worker-1').length, 5);
  assert.deepEqual(review(run), {passed: true, by: 'Codex'});
  assert.equal(pillText(run), '3 sub-agent threads · QA passed by Codex');
  assert.equal(pillAnchor(run), list[list.length - 1].id);
});

test('the pill says when QA found problems, counts one thread in the singular, and is absent without delegation', () => {
  const failed = groupRuns([
    message('f', 'orchestrator', ['worker-1'], 'task', false),
    message('f', 'qa', ['worker-1'], 'review', false, {verdict: 'fail'}),
    message('f', 'orchestrator', ['user'], 'message', true),
  ])[0];
  assert.equal(pillText(failed), '2 sub-agent threads · QA found problems');
  const single = groupRuns([message('s', 'orchestrator', ['worker-1'], 'task', false), message('s', 'orchestrator', ['user'], 'message', true)])[0];
  assert.equal(pillText(single), '1 sub-agent thread');
  const direct = groupRuns([message('d', 'user', ['orchestrator'], 'message', true), message('d', 'orchestrator', ['user'], 'message', true)])[0];
  assert.equal(pillAnchor(direct), null);
  assert.deepEqual(subAgents(direct), []);
});

test('captions say what a thread message is', () => {
  assert.deepEqual(caption(message('c', 'orchestrator', ['worker-1'], 'task', false)), {text: 'Task from Orchestrator', tone: 'plain'});
  assert.deepEqual(caption(message('c', 'worker-2', ['qa'], 'report', false)), {text: 'Report to QA', tone: 'plain'});
  assert.deepEqual(caption(message('c', 'qa', ['worker-1'], 'review', false, {verdict: 'pass'})), {text: 'QA review · Passed', tone: 'pass'});
  assert.deepEqual(caption(message('c', 'qa', ['worker-1'], 'review', false, {verdict: 'fail'})), {text: 'QA review · Sent back', tone: 'fail'});
  assert.deepEqual(caption(message('c', 'worker-1', ['orchestrator'], 'error', false)), {text: 'Error', tone: 'error'});
});
