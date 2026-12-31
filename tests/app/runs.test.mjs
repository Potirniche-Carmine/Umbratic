import test from 'node:test';
import assert from 'node:assert/strict';
import {agentLog, answeredOf, caption, chosen, dmLive, dmTurn, firstLines, formatQuestionAnswers, groupRuns, leadLog, matchQuestionAnswers, modelStarts, names, outputEnd, peerOf, question, questionsOf, recommended, review, reviewBody, stepAfter, stepRows, stepsBetween, subAgents, thread, threadBody, took} from '../../packages/app/src/runs.ts';

let seq = 0;
const author = (name, role, provider = 'claude') => ({name, role, provider, model: 'm'});
const message = (runId, from, to, kind, main, extra = {}) => ({
  id: `m${++seq}`, channelId: 'w1', runId, seq, from, to, kind, main, body: `${kind} from ${from}`, verdict: null,
  author: from === 'user' ? null : author(from === 'reviewer' ? 'Codex' : 'Claude', from === 'lead' ? 'lead' : from === 'reviewer' ? 'reviewer' : 'worker', from === 'reviewer' ? 'codex' : 'claude'),
  at: seq, ...extra,
});

test('groups messages into runs in the order the runs started, each in sequence', () => {
  const a1 = message('a', 'user', ['lead'], 'message', true);
  const b1 = message('b', 'user', ['lead'], 'message', true);
  const a2 = message('a', 'lead', ['user'], 'message', true);
  const runs = groupRuns([a2, b1, a1]);
  assert.deepEqual(runs.map(run => run.id), ['a', 'b']);
  assert.deepEqual(runs[0].messages.map(item => item.id), [a1.id, a2.id]);
  assert.deepEqual(groupRuns([]), []);
});

test('a delegated run lists its sub-agents, threads and verdict', () => {
  const list = [
    message('r', 'user', ['lead'], 'message', true),
    message('r', 'lead', ['worker-1'], 'task', false),
    message('r', 'lead', ['worker-2'], 'task', false),
    message('r', 'worker-1', ['reviewer'], 'report', false),
    message('r', 'reviewer', ['worker-1'], 'review', false, {verdict: 'fail'}),
    message('r', 'worker-1', ['reviewer'], 'report', false),
    message('r', 'reviewer', ['worker-1'], 'review', false, {verdict: 'pass'}),
    message('r', 'worker-2', ['reviewer'], 'report', false),
    message('r', 'reviewer', ['worker-2'], 'review', false, {verdict: 'pass'}),
    message('r', 'lead', ['user'], 'message', true),
  ];
  const [run] = groupRuns(list);
  assert.deepEqual(subAgents(run), ['worker-1', 'worker-2', 'reviewer']);
  assert.equal(thread(run, 'worker-1').length, 5);
  assert.deepEqual(review(run), {passed: true, by: 'Codex'});
});

test('a run without delegation has no sub-agents, and names read as a list', () => {
  const direct = groupRuns([message('d', 'user', ['lead'], 'message', true), message('d', 'lead', ['user'], 'message', true)])[0];
  assert.deepEqual(subAgents(direct), []);
  assert.equal(names(['worker-1']), 'Worker 1');
  assert.equal(names(['worker-1', 'worker-2', 'reviewer']), 'Worker 1, Worker 2 and Reviewer');
});

test('an answer that ends with a question and its choices is read as one', () => {
  const plain = (...labels) => labels.map(label => ({label, detail: ''}));
  assert.deepEqual(question('Both would work.\n\nQUESTION: Which database should the export use?\n- SQLite (recommended)\n- Postgres\n'),
    {before: 'Both would work.', ask: 'Which database should the export use?', choices: plain('SQLite (recommended)', 'Postgres')});
  assert.deepEqual(question('**QUESTION:** Ship it now?\n\n1. **Yes**\n2. No, wait for the tests'), {before: '', ask: 'Ship it now?', choices: plain('Yes', 'No, wait for the tests')});
  // No agent is told how to ask: a line that ends in a question mark, in bold or not, with the choices under it.
  assert.deepEqual(question('The question tool is not available here.\n\n**Should the export be CSV or JSON?**\n\n1. CSV\n2. JSON\n'),
    {before: 'The question tool is not available here.', ask: 'Should the export be CSV or JSON?', choices: plain('CSV', 'JSON')});
  assert.deepEqual(question('@You Both would work. Which `database` do you want?\n- SQLite\n- Postgres'),
    {before: '', ask: '@You Both would work. Which `database` do you want?', choices: plain('SQLite', 'Postgres')});
  // What is set in under a choice is the rest of what choosing it means.
  assert.deepEqual(question('Which database?\n- **SQLite**\n  One file in the folder.\n  Nothing to install.\n- Postgres: several machines\n  can share it').choices,
    [{label: 'SQLite', detail: 'One file in the folder. Nothing to install.'}, {label: 'Postgres', detail: 'Several machines can share it'}]);
  // Anything else is an answer like any other: no choices, one choice, more written after them, a list under a
  // title or under a line that asks nothing, and lines between the question and its choices.
  assert.equal(question('QUESTION: Which database?'), null);
  assert.equal(question('QUESTION: Which database?\n- SQLite'), null);
  assert.equal(question('QUESTION: Which database?\n- SQLite\n- Postgres\n\nTell me when you know.'), null);
  assert.equal(question('## What changed?\n- The parser\n- Its tests'), null);
  assert.equal(question('What changed:\n- The parser\n- Its tests'), null);
  assert.equal(question('Done. Want me to commit it?'), null);
  assert.equal(question('Which one?\n    let x = 1;\n- CSV\n- JSON'), null);
  assert.equal(question('- SQLite\n- Postgres'), null);
  assert.equal(chosen('SQLite (recommended)'), 'SQLite');
  assert.equal(chosen('Postgres'), 'Postgres');
  assert.equal(recommended('SQLite (recommended)'), true);
  assert.equal(recommended('Postgres'), false);
});

test('a choice carries what choosing it means, however the lead set it off', () => {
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

test('questionsOf parses multiple consecutive questions, strips [1] and leading (Recommended), and matches card replies', () => {
  const body = [
    'Before prose.',
    '',
    'How much control should a paired desktop Environment have?',
    '- [1] (Recommended) Full desktop control',
    '- [2] CLIs & team only',
    '',
    'Which pairing upgrades should we add?',
    '- [1] (Recommended) Tailscale + Wi-Fi + word phrase',
    '- [2] Tailscale diagnostics only',
  ].join('\n');
  const parsed = questionsOf(body);
  assert.ok(parsed);
  assert.equal(parsed.before, 'Before prose.');
  assert.equal(parsed.questions.length, 2);
  assert.equal(parsed.questions[0].ask, 'How much control should a paired desktop Environment have?');
  assert.equal(recommended(parsed.questions[0].choices[0].label), true);
  assert.equal(chosen(parsed.questions[0].choices[0].label), 'Full desktop control');
  assert.equal(chosen(parsed.questions[0].choices[1].label), 'CLIs & team only');
  assert.equal(parsed.questions[1].ask, 'Which pairing upgrades should we add?');
  assert.equal(chosen(parsed.questions[1].choices[0].label), 'Tailscale + Wi-Fi + word phrase');

  const formatted = formatQuestionAnswers(parsed.questions, {
    0: 'Full desktop control',
    1: 'Tailscale + Wi-Fi + word phrase',
  });
  assert.deepEqual(matchQuestionAnswers(formatted, parsed.questions), {
    answers: {0: 'Full desktop control', 1: 'Tailscale + Wi-Fi + word phrase'},
    fromCard: true,
  });

  // Free-form user message does not suppress the chat bubble
  assert.equal(matchQuestionAnswers('Actually let us discuss this first.', parsed.questions).fromCard, false);

  // Single question click matches cleanly and hides the duplicate bubble
  const single = questionsOf('Pick one?\n- [1] (Recommended) Alpha\n- [2] Beta');
  assert.ok(single);
  assert.deepEqual(matchQuestionAnswers('Alpha', single.questions), {answers: {0: 'Alpha'}, fromCard: true});
  assert.deepEqual(matchQuestionAnswers('[1] (Recommended) Alpha', single.questions), {answers: {0: 'Alpha'}, fromCard: true});
});

test('a note in brackets after a question mark hides neither that question nor the ones above it', () => {
  const body = [
    'Should the daily automation publish each tweet live on X, or save it as a draft?',
    '- [1] (Recommended) Publish automatically on X',
    '- [2] Save as a draft on X for my review',
    '',
    'Which Brave Origin profile should computer use open for X? (Headless browser gets 403 from x.com and has no saved logins.)',
    '- [1] (Recommended) Dedicated Brave Origin profile for X (sign in once; never conflicts with your open browser)',
    '- [2] Main Brave Origin profile (uses existing X login, requires Brave closed during the 7\u20138 AM run)',
    '',
    'What would you like me to do right now alongside creating the automation?',
    '- [1] (Recommended) Set up the automation and render a sample video here for you to preview first',
    '- [2] Set up the automation only',
  ].join('\n');
  const parsed = questionsOf(body);
  assert.equal(parsed.before, '');
  assert.deepEqual(parsed.questions.map(item => item.ask), [
    'Should the daily automation publish each tweet live on X, or save it as a draft?',
    'Which Brave Origin profile should computer use open for X? (Headless browser gets 403 from x.com and has no saved logins.)',
    'What would you like me to do right now alongside creating the automation?',
  ]);
  assert.equal(question('**Which one?** (Both work)\n- A\n- B').ask, 'Which one? (Both work)');
  assert.equal(question('What changed (in short)\n- The parser\n- Its tests'), null);
});

test('captions say what a thread message is', () => {
  assert.deepEqual(caption(message('c', 'lead', ['worker-1'], 'task', false)), {text: 'Task from Lead', tone: 'plain'});
  assert.deepEqual(caption(message('c', 'worker-2', ['reviewer'], 'report', false)), {text: 'Report to Reviewer', tone: 'plain'});
  assert.deepEqual(caption(message('c', 'worker-1', ['lead'], 'report', false, {body: 'QUESTION: JSON or CSV?'})), {text: 'Question for Lead', tone: 'plain'});
  assert.deepEqual(caption(message('c', 'worker-1', ['lead'], 'report', false, {body: '@lead QUESTION: JSON or CSV?'}), 'lead'), {text: 'Question from Worker 1', tone: 'plain'});
  assert.deepEqual(caption(message('c', 'reviewer', ['worker-1'], 'review', false, {verdict: 'pass'})), {text: 'Review · Passed', tone: 'pass'});
  assert.deepEqual(caption(message('c', 'reviewer', ['worker-1'], 'review', false, {verdict: 'fail'})), {text: 'Review · Sent back', tone: 'fail'});
  assert.deepEqual(caption(message('c', 'worker-1', ['lead'], 'error', false)), {text: 'Error', tone: 'error'});
  // In the reviewer's own thread, where the reports of every worker meet, each says whose it is.
  assert.equal(caption(message('c', 'worker-2', ['reviewer'], 'report', false), 'reviewer').text, 'Report from Worker 2');
  assert.equal(caption(message('c', 'worker-2', ['reviewer'], 'report', false), 'worker-2').text, 'Report to Reviewer');
  assert.deepEqual(caption(message('c', 'reviewer', ['worker-1'], 'review', false, {verdict: 'fail'}), 'reviewer'), {text: 'Review of Worker 1 · Sent back', tone: 'fail'});
  assert.equal(caption(message('c', 'reviewer', ['worker-1'], 'review', false, {verdict: 'pass'}), 'worker-1').text, 'Review · Passed');
});

test("an agent's log is its thread with what it did in each turn between the messages", () => {
  const list = [
    message('r', 'user', ['lead'], 'message', true),
    message('r', 'lead', ['worker-1'], 'task', false),
    message('r', 'lead', ['worker-2'], 'task', false),
    message('r', 'worker-1', ['reviewer'], 'report', false),
    message('r', 'reviewer', ['worker-1'], 'review', false, {verdict: 'fail'}),
    message('r', 'worker-1', ['reviewer'], 'report', false),
    message('r', 'reviewer', ['worker-1'], 'review', false, {verdict: 'pass'}),
  ];
  const [run] = groupRuns(list);
  const [task, other, first, sentBack, second, passed] = list.slice(1).map(item => item.seq);
  let id = 0;
  const step = (handle, after, kind, body, runId = 'r') => ({id: ++id, channelId: 'w1', runId, handle, after, kind, body, detail: null, at: id});
  const steps = [
    step('worker-1', other, 'tool', 'Reading a.ts'),
    step('worker-2', other, 'tool', 'Reading b.ts'),
    step('worker-1', other, 'output', 'ok'),
    step('reviewer', first, 'tool', 'Running npm test'),
    step('worker-1', sentBack, 'text', 'Adding the tests.'),
    step('worker-1', sentBack, 'tool', 'Editing a.test.ts'),
    step('worker-1', passed, 'tool', 'Another run', 'other'),
  ];
  const shape = handle => agentLog(run, handle, steps).map(item => (item.type === 'message' ? item.message.seq : item.steps.map(one => one.body)));
  assert.deepEqual(shape('worker-1'), [task, ['Reading a.ts', 'ok'], first, sentBack, ['Adding the tests.', 'Editing a.test.ts'], second, passed]);
  assert.deepEqual(shape('reviewer'), [first, ['Running npm test'], sentBack, second, passed]);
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

test('what a command printed goes with the command in an agent\'s log', () => {
  let id = 0;
  const did = (kind, body, detail) => ({id: ++id, channelId: 'w', runId: 'r', handle: 'lead', after: 1, kind, body, ...(detail ? {detail} : {})});
  const told = steps => stepRows(steps).map(row => (row.output ? `${row.step.body} > ${row.output.body}` : row.step.body));
  // One command, then what it printed; a step that printed nothing stays as it is.
  assert.deepEqual(told([did('text', 'Looking.'), did('tool', 'List the files', 'ls -la'), did('output', 'note.txt'), did('tool', 'Reading note.txt', 'docs/note.txt')]),
    ['Looking.', 'List the files > note.txt', 'Reading note.txt']);
  // Commands run side by side are told together, then what each printed in the same order.
  assert.deepEqual(told([did('tool', 'Show status', 'git status'), did('tool', 'Show diff', 'git diff'), did('output', 'clean'), did('output', 'no diff')]),
    ['Show status > clean', 'Show diff > no diff']);
  // A file read beside a command printed nothing: the output is the command's, whichever was told first.
  assert.deepEqual(told([did('tool', 'Running npm test'), did('tool', 'Reading a.ts', 'src/a.ts'), did('output', '3 passed')]),
    ['Running npm test > 3 passed', 'Reading a.ts']);
  assert.deepEqual(told([did('tool', 'Reading a.ts', 'src/a.ts'), did('tool', 'Run the tests', 'npm test'), did('output', '3 passed')]),
    ['Reading a.ts', 'Run the tests > 3 passed']);
  // A tool this program does not know that printed something keeps it, and what no step in sight printed stands alone.
  assert.deepEqual(told([did('tool', 'Using Sandbox'), did('output', 'ready')]), ['Using Sandbox > ready']);
  assert.deepEqual(told([did('output', 'tail of an earlier page'), did('tool', 'Show status', 'git status'), did('output', 'clean'), did('output', 'extra')]),
    ['tail of an earlier page', 'Show status > clean', 'extra']);
  assert.deepEqual(stepRows([]), []);
});

test('threadBody strips redundant routing mentions on reports and tasks while preserving inline content', () => {
  assert.equal(threadBody(message('t', 'worker-1', ['reviewer'], 'report', false, {body: '@reviewer\n\nAdded farewell export.'})), 'Added farewell export.');
  assert.equal(threadBody(message('t', 'worker-1', ['reviewer'], 'report', false, {body: '@reviewer: All checks pass.'})), 'All checks pass.');
  assert.equal(threadBody(message('t', 'worker-1', ['reviewer'], 'report', false, {body: 'Checked @worker-2 output.'})), 'Checked @worker-2 output.');
  assert.equal(threadBody(message('t', 'reviewer', ['worker-1'], 'review', false, {body: 'Looks good.\nVERDICT: PASS', verdict: 'pass'})), 'Looks good.');
});

test('completion-level reviews targeting lead show clean captions', () => {
  const list = [
    message('c1', 'user', ['lead'], 'message', true),
    message('c1', 'lead', ['worker-1'], 'task', false),
    message('c1', 'worker-1', ['lead'], 'report', false),
    message('c1', 'reviewer', ['lead'], 'review', false, {verdict: 'fail', body: 'Missing test.\nVERDICT: FAIL'}),
    message('c1', 'lead', ['worker-1'], 'task', false),
    message('c1', 'worker-1', ['lead'], 'report', false),
    message('c1', 'reviewer', ['lead'], 'review', false, {verdict: 'pass', body: 'All good.\nVERDICT: PASS'}),
    message('c1', 'reviewer', ['lead'], 'error', false, {body: 'Reviewer failed.'}),
    message('c1', 'lead', ['user'], 'message', true),
  ];
  assert.deepEqual(caption(list[3], 'reviewer'), {text: 'Completion review · Sent back', tone: 'fail'});
  assert.deepEqual(caption(list[6], 'reviewer'), {text: 'Completion review · Passed', tone: 'pass'});
  assert.deepEqual(caption(list[6], 'lead'), {text: 'Review · Passed', tone: 'pass'});
});

test('what the person writes to a subagent in the chat is part of that subagent\'s thread', () => {
  const list = [
    message('d', 'user', ['lead'], 'message', true),
    message('d', 'lead', ['subagent-1'], 'task', false),
    message('d', 'lead', ['subagent-2'], 'task', false),
    message('d', 'user', ['subagent-2'], 'message', true),
    message('d', 'subagent-2', ['lead'], 'report', false),
    message('d', 'lead', ['user'], 'message', true),
  ];
  const [run] = groupRuns(list);
  const ids = messages => messages.map(item => item.id);
  assert.deepEqual(ids(thread(run, 'subagent-2')), [list[2].id, list[3].id, list[4].id]);
  assert.deepEqual(ids(thread(run, 'subagent-1')), [list[1].id]);
  assert.deepEqual(caption(list[3], 'subagent-2'), {text: 'You to Subagent 2', tone: 'plain'});
  // What the person wrote to the agent itself is in no thread.
  assert.deepEqual(subAgents(run), ['subagent-1', 'subagent-2']);
  assert.deepEqual(thread(run, 'lead').filter(item => item.main), []);
  // In its log the message stands between the turn it was written during and the turn that read it.
  const did = (id, after) => ({id, channelId: 'w1', runId: 'd', handle: 'subagent-2', after, kind: 'tool', body: `step ${id}`, detail: null, at: id});
  const log = agentLog(run, 'subagent-2', [did(1, list[2].seq), did(2, list[3].seq)]);
  assert.deepEqual(log.map(item => (item.type === 'message' ? item.message.id : item.steps.map(step => step.body))), [
    list[2].id, ['step 1'], list[3].id, ['step 2'], list[4].id,
  ]);
});

test('how long work took reads in the two largest units that say it', () => {
  assert.equal(took(0), '1s');
  assert.equal(took(41_600), '42s');
  assert.equal(took(60_000), '1m');
  assert.equal(took(134_000), '2m 14s');
  assert.equal(took(3_600_000), '1h');
  assert.equal(took(3_780_000 + 20_000), '1h 3m');
});

test('on Direct a line names the model where it starts in the chat', () => {
  const cli = (id, models) => ({id, name: id, agent: id, cli: id, installed: true, signedIn: true, models});
  const providers = [
    cli('claude', [{id: 'opus', label: 'Opus 5.5', efforts: [], default: true}, {id: 'fable', label: 'Fable', efforts: []}]),
    cli('codex', [{id: 'gpt-6.2-sol', label: 'GPT-6.2 Sol', efforts: []}]),
  ];
  const on = (provider, model) => ({handle: 'lead', role: 'lead', name: provider, provider, model, effort: 'default'});
  const asked = runId => message(runId, 'user', ['lead'], 'message', true);
  const answered = (runId, provider, model, extra = {}) => message(runId, 'lead', ['user'], 'message', true, {author: {name: provider, role: 'lead', provider, model}, ...extra});
  const chat = [
    asked('a'), answered('a', 'claude', 'opus'),
    asked('b'), answered('b', 'claude', 'default'),
    asked('c'), answered('c', 'codex', 'gpt-6.2-sol'),
    asked('d'), answered('d', 'codex', 'gpt-6.2-sol', {kind: 'error'}),
    asked('e'), answered('e', 'claude', 'opus'),
  ];
  // Nothing over the first model, nor where the same model goes on: only where another one starts, also one that was
  // there before. A seat on its CLI's default is on the model the CLI marks as its default.
  assert.deepEqual(modelStarts(groupRuns(chat), on('claude', 'opus'), providers), {runs: {c: 'GPT-6.2 Sol', e: 'Claude Opus 5.5'}, next: null});
  // Put on another model since the last reply: it is named at the end of the chat, before anything is written,
  assert.deepEqual(modelStarts(groupRuns(chat), on('claude', 'fable'), providers), {runs: {c: 'GPT-6.2 Sol', e: 'Claude Opus 5.5'}, next: 'Claude Fable'});
  // and over what the person writes to it, from the moment it is sent.
  const sent = groupRuns([...chat, asked('f')]);
  assert.deepEqual(modelStarts(sent, on('claude', 'fable'), providers), {runs: {c: 'GPT-6.2 Sol', e: 'Claude Opus 5.5', f: 'Claude Fable'}, next: null});
  assert.deepEqual(modelStarts(sent, on('claude', 'opus'), providers).runs.f, undefined);
  // What a subagent or a worker wrote names no model of the chat's.
  const aside = message('g', 'subagent-1', ['lead'], 'report', false, {author: {name: 'codex', role: 'worker', provider: 'codex', model: 'gpt-6.2-sol'}});
  assert.deepEqual(modelStarts(groupRuns([asked('g'), aside, answered('g', 'claude', 'opus')]), on('claude', 'opus'), providers), {runs: {}, next: null});
  assert.deepEqual(modelStarts([], on('claude', 'opus'), providers), {runs: {}, next: null});
  assert.deepEqual(modelStarts(groupRuns([asked('h')]), on('claude', 'opus'), providers), {runs: {}, next: null});
});

test('a long message of a log is cut to its first lines, a short one is whole', () => {
  assert.equal(firstLines('Done.\n\nAll checks pass.'), null);
  assert.equal(firstLines(Array.from({length: 24}, (_, at) => `line ${at}`).join('\n')), null);
  const many = Array.from({length: 40}, (_, at) => `line ${at}`).join('\n');
  assert.equal(firstLines(many), `${Array.from({length: 12}, (_, at) => `line ${at}`).join('\n')}\n\n…`);
  // Few lines, each long: cut at the end of a line, or of a word in a line that is too long by itself.
  const wide = Array.from({length: 5}, (_, at) => `${at} ${'word '.repeat(120)}`.trimEnd()).join('\n');
  const cut = firstLines(wide);
  assert.ok(cut.length <= 1203 && cut.endsWith('word\n\n…'));
  assert.equal(cut.split("\n").length, 3);
  const one = firstLines('word '.repeat(600));
  assert.ok(one.length <= 1203 && one.endsWith('word\n\n…'));
});

test('the agent\'s log has a row for each subagent it handed work to, where it handed it, and keeps its report', () => {
  const list = [
    message('h', 'user', ['lead'], 'message', true),
    message('h', 'lead', ['subagent-1'], 'task', false, {body: '@subagent-1\n\n**Check the webhook retries.**\nThen say what the order looks like.'}),
    message('h', 'lead', ['subagent-2'], 'task', false, {body: 'Read the email helper.'}),
    message('h', 'subagent-1', ['lead'], 'report', false),
    message('h', 'lead', ['subagent-1'], 'task', false, {body: 'Now the refunds.'}),
    message('h', 'lead', ['worker-1'], 'task', false),
    message('h', 'lead', ['reviewer'], 'message', false),
    message('h', 'lead', ['user'], 'message', true),
  ];
  const [run] = groupRuns(list);
  let id = 0;
  const did = (after, body) => ({id: ++id, channelId: 'w1', runId: 'h', handle: 'lead', after, kind: 'tool', body, detail: null, at: id, call: null, within: null});
  const steps = [did(list[0].seq, 'Reading webhook.ts'), did(list[2].seq, 'Searching the folder'), did(list[3].seq, 'Reading the report')];
  const shape = leadLog(run, steps).map(item => (item.type === 'agent' ? `${item.handle}: ${item.asked}`
    : item.type === 'message' ? item.message.id : item.steps.map(step => step.body)));
  assert.deepEqual(shape, [
    ['Reading webhook.ts'],
    'subagent-1: Check the webhook retries.',
    'subagent-2: Read the email helper.',
    ['Searching the folder'],
    list[3].id,
    ['Reading the report'],
  ]);
  // What was done keeps its key as subagents are handed work.
  const keys = leadLog(run, steps).filter(item => item.type === 'work').map(item => item.key);
  assert.deepEqual(keys, ['after-start', `after-${list[2].id}`, `after-${list[3].id}`]);
});

test('what a CLI\'s own sub-agent did goes under the step that started it', () => {
  let id = 0;
  const did = (kind, body, extra = {}) => ({id: ++id, channelId: 'w', runId: 'r', handle: 'lead', after: 1, kind, body, detail: null, at: id, call: null, within: null, ...extra});
  const steps = [
    did('tool', 'Working with a sub-agent', {detail: 'Find the tests.', call: 'a'}),
    did('tool', 'Working with a sub-agent', {detail: 'Find the docs.', call: 'b'}),
    did('tool', 'Running ls tests', {within: 'a'}),
    did('tool', 'Reading README.md', {within: 'b'}),
    did('output', 'app.test.ts', {within: 'a'}),
    did('tool', 'Working with a sub-agent', {call: 'c', within: 'b'}),
    did('text', 'Nothing in docs/.', {within: 'c'}),
    did('text', 'The tests are in tests/.', {within: 'a'}),
    did('tool', 'Running npm test'),
    did('output', '3 passed'),
  ];
  const told = rows => rows.map(row => {
    const line = row.output ? `${row.step.body} > ${row.output.body}` : row.step.body;
    return row.inner ? [line, told(row.inner)] : line;
  });
  assert.deepEqual(told(stepRows(steps)), [
    ['Working with a sub-agent', ['Running ls tests > app.test.ts', 'The tests are in tests/.']],
    ['Working with a sub-agent', ['Reading README.md', ['Working with a sub-agent', ['Nothing in docs/.']]]],
    'Running npm test > 3 passed',
  ]);
  // On a page of a long log without the step that started it, a sub-agent's step stands with the agent's own.
  assert.deepEqual(told(stepRows(steps.slice(2, 5))), ['Running ls tests > app.test.ts', 'Reading README.md']);
});

test('a DM\'s run reads in order: what the person writes while the agent works stands between the work around it', () => {
  const request = message('s', 'user', ['lead'], 'message', true, {at: 1000});
  const task = message('s', 'lead', ['subagent-1'], 'task', false, {at: 1500});
  const steer = message('s', 'user', ['lead'], 'message', true, {at: 3000});
  const skill = message('s', 'lead', ['user'], 'skill', true, {at: 3500});
  const answer = message('s', 'lead', ['user'], 'message', true, {at: 9000});
  const [run] = groupRuns([request, task, steer, skill, answer]);
  const parts = dmTurn(run);
  assert.deepEqual(parts.map(part => (part.type === 'message' ? part.message.id : part.key)), [
    request.id, `work-s-${request.id}`, steer.id, skill.id, `work-s-${steer.id}`, answer.id,
  ]);
  const [first, second] = parts.filter(part => part.type === 'work');
  assert.deepEqual(first, {type: 'work', key: `work-s-${request.id}`, from: {seq: request.seq, at: 1000}, to: {seq: steer.seq, at: 3000}, ms: 2000, agents: ['subagent-1']});
  // An agent's message splits by the turn after it, never by the clock: what its turn told last is still before it.
  assert.deepEqual(second, {type: 'work', key: `work-s-${steer.id}`, from: {seq: steer.seq, at: 3000}, to: {seq: answer.seq}, ms: 6000, agents: []});

  // Steps go where they were taken: before the person wrote, after it, or in the turn that read it.
  let id = 0;
  const did = (after, at) => ({id: ++id, channelId: 'w1', runId: 's', handle: 'lead', after, kind: 'tool', body: `step ${id}`, detail: null, at, call: null, within: null});
  const steps = [did(request.seq, 1200), did(request.seq, 2900), did(request.seq, 3100), did(steer.seq, 4000), did(answer.seq, 9500)];
  const bodies = list => list.map(step => step.body);
  assert.deepEqual(bodies(stepsBetween(steps, first.from, first.to)), ['step 1', 'step 2']);
  assert.deepEqual(bodies(stepsBetween(steps, second.from, second.to)), ['step 3', 'step 4']);
  assert.deepEqual(bodies(stepsBetween(steps, {seq: answer.seq}, null)), ['step 5']);
  assert.equal(stepAfter(steps[2], {seq: steer.seq, at: 3000}), true);
  assert.equal(stepAfter(steps[2], {seq: answer.seq}), false);

  // While the agent works on, its work goes on after the newest message, under the key it keeps when it ends.
  assert.deepEqual(dmLive(run), {key: `work-s-${answer.id}`, from: {seq: answer.seq}});
  const [open] = groupRuns([request]);
  assert.deepEqual(dmLive(open), {key: `work-s-${request.id}`, from: {seq: request.seq, at: 1000}});
  assert.deepEqual(dmTurn(open).map(part => part.type), ['message']);
  // What subagents said after the last message is work of its own, with nothing said there is none.
  const report = message('s', 'subagent-1', ['lead'], 'report', false, {at: 9800});
  const after = dmTurn(groupRuns([request, steer, answer, report])[0]);
  assert.deepEqual(after[after.length - 1], {type: 'work', key: `work-s-${answer.id}`, from: {seq: answer.seq}, to: null, ms: 800, agents: ['subagent-1']});
  // One already shown where it was started is not named again further down.
  const again = dmTurn(groupRuns([request, task, steer, answer, report])[0]);
  assert.deepEqual(again[again.length - 1].agents, []);
});

test('a DM agent that answers more than once in a run has each answer where it gave it, with the work after it under it', () => {
  // The engine posts an answer the turn goes on after as a message of its own, and what is done next comes after it.
  const request = message('m', 'user', ['lead'], 'message', true, {at: 1000});
  const first = message('m', 'lead', ['user'], 'message', true, {at: 5000});
  const second = message('m', 'lead', ['user'], 'message', true, {at: 9000});
  const [run] = groupRuns([request, first, second]);
  const parts = dmTurn(run);
  assert.deepEqual(parts.map(part => (part.type === 'message' ? part.message.id : part.key)), [
    request.id, `work-m-${request.id}`, first.id, `work-m-${first.id}`, second.id,
  ]);
  let id = 0;
  const did = (after, at) => ({id: ++id, channelId: 'w1', runId: 'm', handle: 'lead', after, kind: 'tool', body: `step ${id}`, detail: null, at, call: null, within: null});
  const steps = [did(request.seq, 2000), did(request.seq, 4900), did(first.seq, 6000), did(first.seq, 8900)];
  const [before, between] = parts.filter(part => part.type === 'work');
  const bodies = list => list.map(step => step.body);
  assert.deepEqual(bodies(stepsBetween(steps, before.from, before.to)), ['step 1', 'step 2']);
  assert.deepEqual(bodies(stepsBetween(steps, between.from, between.to)), ['step 3', 'step 4']);
  assert.equal(between.ms, 4000);
});

test('a DM keeps the person\'s answers to its agent\'s questions where they were given, with the work after them under them', () => {
  // What the agent wrote before it asked is a message of its own; the answers come while its turn waits on them.
  const request = message('q', 'user', ['lead'], 'message', true, {at: 1000});
  const said = message('q', 'lead', ['user'], 'message', true, {at: 2000});
  const answers = message('q', 'answers', ['lead'], 'message', true, {at: 5000, author: null,
    body: JSON.stringify({questions: [{question: 'Which database?', answer: 'SQLite'}, {question: 'Which name?', answer: 'umbra'}]})});
  const reply = message('q', 'lead', ['user'], 'message', true, {at: 9000});
  const [run] = groupRuns([request, said, answers, reply]);
  const parts = dmTurn(run);
  assert.deepEqual(parts.map(part => (part.type === 'message' ? part.message.id : part.key)), [
    request.id, `work-q-${request.id}`, said.id, `work-q-${said.id}`, answers.id, `work-q-${answers.id}`, reply.id,
  ]);
  // The turn's steps still come after what the agent said; those taken after the answers go under them.
  let id = 0;
  const did = (after, at) => ({id: ++id, channelId: 'w1', runId: 'q', handle: 'lead', after, kind: 'tool', body: `step ${id}`, detail: null, at, call: null, within: null});
  const steps = [did(request.seq, 1500), did(said.seq, 2500), did(said.seq, 6000)];
  const [, waiting, after] = parts.filter(part => part.type === 'work');
  const bodies = list => list.map(step => step.body);
  assert.deepEqual(bodies(stepsBetween(steps, waiting.from, waiting.to)), ['step 2']);
  assert.deepEqual(bodies(stepsBetween(steps, after.from, after.to)), ['step 3']);
  assert.deepEqual(answeredOf(answers), [{question: 'Which database?', answer: 'SQLite'}, {question: 'Which name?', answer: 'umbra'}]);
  assert.equal(answeredOf(said), null);
  assert.deepEqual(answeredOf({...answers, body: 'not kept as it should be'}), []);
});

test('a DM\'s work keeps the same ends when the chat is built again, so work a new message does not touch is not drawn again', () => {
  const request = message('k', 'user', ['lead'], 'message', true, {at: 1000});
  const answer = message('k', 'lead', ['user'], 'message', true, {at: 5000});
  const work = parts => parts.find(part => part.type === 'work');
  const before = work(dmTurn(groupRuns([request, answer])[0]));
  const later = message('k', 'lead', ['user'], 'message', true, {at: 9000});
  const after = work(dmTurn(groupRuns([request, answer, later])[0]));
  assert.equal(after.from, before.from);
  assert.equal(after.to, before.to);
  assert.equal(dmLive(groupRuns([request, answer])[0]).from, after.to);
});

test('a channel\'s lead has its work between its main messages, workers\' reports and their threads left out', () => {
  const request = message('c', 'user', ['lead'], 'message', true, {at: 1000});
  const started = message('c', 'lead', ['user'], 'message', true, {at: 3000});
  const report = message('c', 'worker-1', ['lead'], 'report', false, {at: 6000});
  const answer = message('c', 'lead', ['user'], 'message', true, {at: 9000});
  const [run] = groupRuns([request, started, report, answer].filter(item => item.main));
  const parts = dmTurn(run);
  assert.deepEqual(parts.map(part => (part.type === 'message' ? part.message.id : part.key)), [
    request.id, `work-c-${request.id}`, started.id, `work-c-${started.id}`, answer.id,
  ]);
  // The turn a report woke the lead for began after the report: its steps still go under what the lead said before it.
  const [first, second] = parts.filter(part => part.type === 'work');
  assert.deepEqual([first.agents, second.agents, second.ms], [[], [], 6000]);
  const step = {id: 1, channelId: 'w1', runId: 'c', handle: 'lead', after: report.seq, kind: 'tool', body: 'step', detail: null, at: 7000, call: null, within: null};
  assert.deepEqual(stepsBetween([step], first.from, first.to), []);
  assert.deepEqual(stepsBetween([step], second.from, second.to), [step]);
});

test('a message from another chat\'s agent names that chat, links to it when it has its id, and keeps its words apart', () => {
  const sent = message('p', 'peer', ['lead', 'c0ffee'], 'message', true, {body: '[From #backend]: Please expose /health.\nThanks.'});
  assert.deepEqual(peerOf(sent), {name: '#backend', chatId: 'c0ffee', body: 'Please expose /health.\nThanks.'});
  const older = message('p', 'peer', ['lead'], 'message', true, {body: '[From Claude Code]: hi'});
  assert.deepEqual(peerOf(older), {name: 'Claude Code', chatId: null, body: 'hi'});
  assert.equal(peerOf(message('p', 'lead', ['user'], 'message', true)), null);
});
