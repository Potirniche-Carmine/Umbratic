import test from 'node:test';
import assert from 'node:assert/strict';
import {agentLog, caption, chosen, groupRuns, names, outputEnd, question, recommended, review, reviewBody, subAgents, thread, threadBody, timeline} from '../../packages/app/src/runs.ts';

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

test('a delegated run lists its sub-agents, threads, verdict and the steps the chat shows', () => {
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
  const shown = timeline(run);
  assert.deepEqual(shown.map(moment => (moment.type === 'message' ? moment.message.from : moment.text)), [
    'user',
    'Worker 1 and Worker 2 started',
    'Worker 1 sent its work to QA',
    "QA sent Worker 1's work back",
    'Worker 1 sent its work to QA',
    "QA passed Worker 1's work",
    'Worker 2 sent its work to QA',
    "QA passed Worker 2's work",
    'orchestrator',
  ]);
  // The tasks of a round are one line, about every worker that was handed one; any other line is about one agent.
  assert.deepEqual(shown[1].handles, ['worker-1', 'worker-2']);
  assert.deepEqual(shown[3].handles, ['worker-1']);
  assert.equal(shown[1].key, list[1].id);
});

test('the steps say when there is no QA, when a worker is blocked or fails, and nothing without delegation', () => {
  const text = list => timeline(groupRuns(list)[0]).filter(moment => moment.type === 'step').map(moment => moment.text);
  assert.deepEqual(text([
    message('n', 'orchestrator', ['worker-1'], 'task', false),
    message('n', 'worker-1', ['orchestrator'], 'report', false),
    message('n', 'orchestrator', ['worker-1'], 'task', false),
    message('n', 'worker-1', ['orchestrator'], 'report', false, {body: 'BLOCKED: the task has to change.'}),
    message('n', 'orchestrator', ['worker-2'], 'task', false),
    message('n', 'worker-2', ['orchestrator'], 'error', false),
    message('n', 'orchestrator', ['worker-3'], 'task', false),
    message('n', 'worker-3', ['qa'], 'report', false),
    message('n', 'qa', ['worker-3'], 'error', false),
  ]), ['Worker 1 started', 'Worker 1 finished', 'Worker 1 started', 'Worker 1 says the task has to change', 'Worker 2 started', 'Worker 2 could not finish',
    'Worker 3 started', 'Worker 3 sent its work to QA', "QA could not check Worker 3's work"]);
  const direct = groupRuns([message('d', 'user', ['orchestrator'], 'message', true), message('d', 'orchestrator', ['user'], 'message', true)])[0];
  assert.deepEqual(timeline(direct).map(moment => moment.type), ['message', 'message']);
  assert.deepEqual(subAgents(direct), []);
  assert.equal(names(['worker-1']), 'Worker 1');
  assert.equal(names(['worker-1', 'worker-2', 'qa']), 'Worker 1, Worker 2 and QA');
});

test('an answer that ends with a question and its choices is read as one', () => {
  const plain = (...labels) => labels.map(label => ({label, detail: ''}));
  assert.deepEqual(question('Both would work.\n\nQUESTION: Which database should the export use?\n- SQLite (recommended)\n- Postgres\n'),
    {before: 'Both would work.', ask: 'Which database should the export use?', choices: plain('SQLite (recommended)', 'Postgres')});
  assert.deepEqual(question('**QUESTION:** Ship it now?\n\n1. **Yes**\n2. No, wait for the tests'), {before: '', ask: 'Ship it now?', choices: plain('Yes', 'No, wait for the tests')});
  // Anything else is an answer like any other: no choices, one choice, or more written after them.
  assert.equal(question('QUESTION: Which database?'), null);
  assert.equal(question('QUESTION: Which database?\n- SQLite'), null);
  assert.equal(question('QUESTION: Which database?\n- SQLite\n- Postgres\n\nTell me when you know.'), null);
  assert.equal(question('The question: which database?\n- SQLite\n- Postgres'), null);
  assert.equal(chosen('SQLite (recommended)'), 'SQLite');
  assert.equal(chosen('Postgres'), 'Postgres');
  assert.equal(recommended('SQLite (recommended)'), true);
  assert.equal(recommended('Postgres'), false);
});

test('a choice carries what choosing it means, however the orchestrator set it off', () => {
  const asked = question('QUESTION: Which database?\n- SQLite (recommended): one file, nothing to install\n- **Postgres** \u2014 when several machines share it\n- **Neither:** keep it in memory\n- Ask me later');
  assert.deepEqual(asked.choices, [
    {label: 'SQLite (recommended)', detail: 'One file, nothing to install'},
    {label: 'Postgres', detail: 'When several machines share it'},
    {label: 'Neither', detail: 'Keep it in memory'},
    {label: 'Ask me later', detail: ''},
  ]);
  // A colon inside an address or a time is not where the label ends.
  assert.deepEqual(question('QUESTION: Where?\n- http://localhost:3000\n- At 10:30 tomorrow').choices, [{label: 'http://localhost:3000', detail: ''}, {label: 'At 10:30 tomorrow', detail: ''}]);
});

test('captions say what a thread message is', () => {
  assert.deepEqual(caption(message('c', 'orchestrator', ['worker-1'], 'task', false)), {text: 'Task from Orchestrator', tone: 'plain'});
  assert.deepEqual(caption(message('c', 'worker-2', ['qa'], 'report', false)), {text: 'Report to QA', tone: 'plain'});
  assert.deepEqual(caption(message('c', 'qa', ['worker-1'], 'review', false, {verdict: 'pass'})), {text: 'QA review · Passed', tone: 'pass'});
  assert.deepEqual(caption(message('c', 'qa', ['worker-1'], 'review', false, {verdict: 'fail'})), {text: 'QA review · Sent back', tone: 'fail'});
  assert.deepEqual(caption(message('c', 'worker-1', ['orchestrator'], 'error', false)), {text: 'Error', tone: 'error'});
  // In QA's own thread, where the reports of every worker meet, each says whose it is.
  assert.equal(caption(message('c', 'worker-2', ['qa'], 'report', false), 'qa').text, 'Report from Worker 2');
  assert.equal(caption(message('c', 'worker-2', ['qa'], 'report', false), 'worker-2').text, 'Report to QA');
  assert.deepEqual(caption(message('c', 'qa', ['worker-1'], 'review', false, {verdict: 'fail'}), 'qa'), {text: 'Review of Worker 1 · Sent back', tone: 'fail'});
  assert.equal(caption(message('c', 'qa', ['worker-1'], 'review', false, {verdict: 'pass'}), 'worker-1').text, 'QA review · Passed');
});

test("an agent's log is its thread with what it did in each turn between the messages", () => {
  const list = [
    message('r', 'user', ['orchestrator'], 'message', true),
    message('r', 'orchestrator', ['worker-1'], 'task', false),
    message('r', 'orchestrator', ['worker-2'], 'task', false),
    message('r', 'worker-1', ['qa'], 'report', false),
    message('r', 'qa', ['worker-1'], 'review', false, {verdict: 'fail'}),
    message('r', 'worker-1', ['qa'], 'report', false),
    message('r', 'qa', ['worker-1'], 'review', false, {verdict: 'pass'}),
  ];
  const [run] = groupRuns(list);
  const [task, other, first, sentBack, second, passed] = list.slice(1).map(item => item.seq);
  let id = 0;
  const step = (handle, after, kind, body, runId = 'r') => ({id: ++id, workstreamId: 'w1', runId, handle, after, kind, body, detail: null, at: id});
  const steps = [
    step('worker-1', other, 'tool', 'Reading a.ts'),
    step('worker-2', other, 'tool', 'Reading b.ts'),
    step('worker-1', other, 'output', 'ok'),
    step('qa', first, 'tool', 'Running npm test'),
    step('worker-1', sentBack, 'text', 'Adding the tests.'),
    step('worker-1', sentBack, 'tool', 'Editing a.test.ts'),
    step('worker-1', passed, 'tool', 'Another run', 'other'),
  ];
  const shape = handle => agentLog(run, handle, steps).map(item => (item.type === 'message' ? item.message.seq : item.steps.map(one => one.body)));
  assert.deepEqual(shape('worker-1'), [task, ['Reading a.ts', 'ok'], first, sentBack, ['Adding the tests.', 'Editing a.test.ts'], second, passed]);
  assert.deepEqual(shape('qa'), [first, ['Running npm test'], sentBack, second, passed]);
  // Steps that arrive out of order, or before the message that ends their turn, still land in their place.
  assert.deepEqual(agentLog(run, 'worker-1', [...steps].reverse()).map(item => item.type), shape('worker-1').map(item => (Array.isArray(item) ? 'work' : 'message')));
  assert.deepEqual(agentLog({id: 'r', messages: list.slice(0, 2)}, 'worker-1', steps.slice(0, 3)).map(item => item.type), ['message', 'work']);
  // What was done keeps its key as the log grows, so what is open in it stays open.
  const keys = messages => agentLog({id: 'r', messages}, 'worker-1', steps).filter(item => item.type === 'work').map(item => item.key);
  assert.deepEqual(keys(list.slice(0, 2)), [`after-${list[1].id}`]);
  assert.deepEqual(keys(list), [`after-${list[1].id}`, `after-${list[4].id}`]);
});

test('a review is shown without its verdict line, and a long output by its end', () => {
  assert.equal(reviewBody('The tests are missing.\nVERDICT: FAIL'), 'The tests are missing.');
  assert.equal(reviewBody('Looks fine.\n\n**Verdict: pass**\n'), 'Looks fine.');
  assert.equal(reviewBody('VERDICT: PASS'), '');
  assert.equal(reviewBody('The verdict is in.\nAll good.'), 'The verdict is in.\nAll good.');
  assert.equal(reviewBody('Good.\n## VERDICT: PASS'), 'Good.');
  // Only the last such line is the verdict, and one that says why keeps its reason.
  assert.equal(reviewBody('VERDICT: FAIL was last time.\nFixed now.\nVERDICT: PASS'), 'VERDICT: FAIL was last time.\nFixed now.');
  assert.equal(reviewBody('**VERDICT: FAIL** - the tests break'), '**VERDICT: FAIL** - the tests break');
  assert.deepEqual(outputEnd('a\nb\nc', 3), {text: 'a\nb\nc', lines: 3, cut: false});
  assert.deepEqual(outputEnd('a\nb\nc\nd', 3), {text: 'b\nc\nd', lines: 4, cut: true});
});

test('threadBody strips redundant routing mentions on reports and tasks while preserving inline content', () => {
  assert.equal(threadBody(message('t', 'worker-1', ['qa'], 'report', false, {body: '@qa\n\nAdded farewell export.'})), 'Added farewell export.');
  assert.equal(threadBody(message('t', 'worker-1', ['qa'], 'report', false, {body: '@qa: All checks pass.'})), 'All checks pass.');
  assert.equal(threadBody(message('t', 'worker-1', ['qa'], 'report', false, {body: 'Checked @worker-2 output.'})), 'Checked @worker-2 output.');
  assert.equal(threadBody(message('t', 'qa', ['worker-1'], 'review', false, {body: 'Looks good.\nVERDICT: PASS', verdict: 'pass'})), 'Looks good.');
});
