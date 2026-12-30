import assert from 'node:assert/strict';
import test from 'node:test';
import {chooseNotices, createNotifier, formatNoticeTitle, noticeShown} from '../../packages/app/src/notify.ts';

const author = (name = 'Codex') => ({name, role: 'lead', provider: 'codex', model: 'gpt'});
const channel = (id, more = {}) => ({id, kind: 'channel', name: id, folder: null, model: null, worktree: true, working: false, unread: 0, waiting: null,
  question: null, repliedAt: null, notes: '', pausedUntil: null, pausedBy: [], createdAt: 0, ...more});
const task = (id, more = {}) => ({id, channelId: 'web', handle: 'worker-1', title: `Task ${id}`, status: 'working', writes: true, request: '',
  author: author(), replies: 1, rootSeq: 0, landing: null, resumesAt: null, createdAt: 0, updatedAt: 0, ...more});
const run = JSON.stringify({id: 'a1', title: 'Nightly build', prompt: 'Build and test everything.', skills: []});
const message = (id, more = {}) => ({id, channelId: 'web', runId: 'r', seq: 1, from: 'automation', to: ['lead'], kind: 'automation', main: true,
  body: run, verdict: null, author: null, thread: null, at: 0, ...more});

function setup(quietIn = null) {
  const sent = [];
  const notifier = createNotifier(notice => sent.push(notice), id => id === quietIn);
  notifier.seedChannels([channel('web'), channel('api')]);
  return {sent, notifier};
}

test("a lead's question to the person is told once, with the question as its body", () => {
  const {sent, notifier} = setup();
  notifier.channel(channel('web', {waiting: 'question', question: 'Which database should I use?', repliedAt: 5}));
  notifier.channel(channel('web', {waiting: 'question', question: 'Which database should I use?', repliedAt: 5, unread: 2}));
  assert.deepEqual(sent, [{kind: 'questions', title: 'web', body: 'Which database should I use?', channelId: 'web'}]);
  // Answered, then asked again: a new question.
  notifier.channel(channel('web'));
  notifier.channel(channel('web', {waiting: 'question', question: 'And the port?', repliedAt: 9}));
  assert.equal(sent.length, 2);
  assert.equal(sent[1].body, 'And the port?');
  // A run that stopped is not a question.
  notifier.channel(channel('api', {waiting: 'stopped'}));
  assert.equal(sent.length, 2);
});

test('what a snapshot already shows says nothing', () => {
  const sent = [];
  const notifier = createNotifier(notice => sent.push(notice), () => false);
  notifier.seedChannels([channel('web', {waiting: 'question', question: 'Old?', repliedAt: 1})]);
  notifier.channel(channel('web', {waiting: 'question', question: 'Old?', repliedAt: 1}));
  // A channel heard of for the first time is only known.
  notifier.channel(channel('new', {waiting: 'question', question: 'Hi?'}));
  notifier.seedTasks([task('1', {status: 'done'})]);
  notifier.task(task('1', {status: 'done', replies: 2}));
  assert.deepEqual(sent, []);
});

test('a task that waits, is done or failed is told once, with its title as the body and its task to open', () => {
  const {sent, notifier} = setup();
  notifier.seedTasks([task('1')]);
  notifier.task(task('1', {status: 'waiting', updatedAt: 1}));
  notifier.task(task('1', {status: 'working', updatedAt: 2}));
  notifier.task(task('1', {status: 'done', updatedAt: 3}));
  notifier.task(task('1', {status: 'done', updatedAt: 4, replies: 3}));
  notifier.task(task('2'));
  notifier.task(task('2', {status: 'failed', title: 'Fix the login', updatedAt: 5}));
  notifier.task(task('2', {status: 'stopped', updatedAt: 6}));
  assert.deepEqual(sent, [
    {kind: 'tasks', title: 'web: Task waiting', body: 'Task 1', channelId: 'web', taskId: '1'},
    {kind: 'tasks', title: 'web: Task done', body: 'Task 1', channelId: 'web', taskId: '1'},
    {kind: 'tasks', title: 'web: Task failed', body: 'Fix the login', channelId: 'web', taskId: '2'},
  ]);
});

test("an automation's post in the main chat is told once; other messages are not", () => {
  const {sent, notifier} = setup();
  notifier.message(message('m1'));
  notifier.message(message('m1'));
  notifier.message(message('m2', {kind: 'message', from: 'lead', author: author('Lead'), body: 'Done.'}));
  notifier.message(message('m3', {main: false}));
  notifier.message(message('m4', {kind: 'message', from: 'user', body: 'Hi'}));
  assert.deepEqual(sent, [{kind: 'automations', title: 'web: Nightly build', body: 'Build and test everything.', channelId: 'web'}]);
});

test('nothing is told about the channel the person is looking at, nor later', () => {
  const {sent, notifier} = setup('web');
  notifier.channel(channel('web', {waiting: 'question', question: 'Now?', repliedAt: 1}));
  notifier.message(message('m1'));
  notifier.message(message('m2', {channelId: 'api'}));
  assert.deepEqual(sent.map(notice => notice.channelId), ['api']);
});

test('a long body is clipped to one line', () => {
  const {sent, notifier} = setup();
  notifier.message(message('m1', {body: `first\n\nsecond ${'x'.repeat(400)}`}));
  assert.ok(sent[0].body.startsWith('first second '));
  assert.equal(sent[0].body.length, 200);
  assert.ok(sent[0].body.endsWith('…'));
});

test("an archived chat's question is not told", () => {
  const {sent, notifier} = setup();
  notifier.channel(channel('web', {kind: 'dm', archived: true, waiting: 'question', question: 'Which one?', repliedAt: 5}));
  assert.deepEqual(sent, []);
});

test('what an agent asks before it uses a tool is told once, and again for the next thing it asks', () => {
  const {sent, notifier} = setup();
  const asking = {id: 'r-1', agent: 'Worker 2', tool: 'Bash', detail: 'git push --force'};
  notifier.channel(channel('web', {working: true, asking}));
  notifier.channel(channel('web', {working: true, asking, unread: 1}));
  assert.deepEqual(sent, [{kind: 'questions', title: 'web', body: 'Worker 2 asks to use Bash: git push --force', channelId: 'web'}]);
  notifier.channel(channel('web', {working: true}));
  notifier.channel(channel('web', {working: true, asking: {...asking, id: 'r-2', tool: 'Write', detail: ''}}));
  assert.equal(sent[1].body, 'Worker 2 asks to use Write');
  // The channel the person is looking at shows it over the message box, and says nothing more.
  const looking = setup('web');
  looking.notifier.channel(channel('web', {working: true, asking}));
  assert.deepEqual(looking.sent, []);
});

test("a run that ends with a reply is told once, with the agent's last words; one that asks or failed is not", () => {
  const {sent, notifier} = setup();
  notifier.channel(channel('web', {working: true}));
  notifier.message(message('m1', {kind: 'message', from: 'lead', author: author('Lead'), body: 'Looking…'}));
  notifier.message(message('m2', {kind: 'message', from: 'lead', author: author('Lead'), body: 'The tests pass now.'}));
  notifier.message(message('m3', {kind: 'message', from: 'worker-1', author: author('Worker'), main: false, body: 'Inside a thread'}));
  notifier.channel(channel('web', {working: false, repliedAt: 7}));
  notifier.channel(channel('web', {working: false, repliedAt: 7, unread: 1}));
  assert.deepEqual(sent, [{kind: 'replies', title: 'web', body: 'The tests pass now.', channelId: 'web'}]);
  // Asked a question: told as a question, not as a reply.
  notifier.channel(channel('web', {working: true}));
  notifier.message(message('m4', {kind: 'message', from: 'lead', author: author('Lead'), body: 'Which port?'}));
  notifier.channel(channel('web', {working: false, waiting: 'question', question: 'Which port?', repliedAt: 9}));
  assert.deepEqual(sent.map(notice => notice.kind), ['replies', 'questions']);
  // Failed: nothing.
  notifier.channel(channel('api', {working: true}));
  notifier.message(message('m5', {channelId: 'api', kind: 'message', from: 'lead', author: author('Lead'), body: 'Trying'}));
  notifier.channel(channel('api', {working: false, waiting: 'stopped', repliedAt: 3}));
  assert.equal(sent.length, 2);
});

test('only the kinds chosen are shown, with or without sound', () => {
  chooseNotices({questions: true, tasks: false, automations: true, sound: false});
  assert.deepEqual(noticeShown('questions'), {sound: false});
  assert.equal(noticeShown('tasks'), null);
  // The desktop's settings have no replies: they are not shown there.
  assert.equal(noticeShown('replies'), null);
  chooseNotices({questions: true, tasks: true, replies: true, automations: true, sound: true});
  assert.deepEqual(noticeShown('replies'), {sound: true});
});

test('a limit that reset while the chat waits for the person is told once', () => {
  const sent = [];
  const notifier = createNotifier(notice => sent.push(notice), () => false);
  const chat = {id: 'c', name: 'Release', kind: 'channel', waiting: null, asking: null, working: false, archived: false, repliedAt: 1, question: null, pausedUntil: 50};
  notifier.seedChannels([chat]);
  notifier.channel({...chat, waiting: 'limit'});
  notifier.channel({...chat, waiting: 'limit', unread: 1});
  assert.deepEqual(sent, [{kind: 'questions', title: 'Release', body: 'Limit reset', channelId: 'c'}]);
});

test('remote environment names prefix notification titles cleanly', () => {
  assert.equal(formatNoticeTitle('Release'), 'Release');
  assert.equal(formatNoticeTitle('Release', ''), 'Release');
  assert.equal(formatNoticeTitle('Release', 'Home Mac'), 'Home Mac · Release');
  assert.equal(formatNoticeTitle('web: Task done', ' Dev Server '), 'Dev Server · web: Task done');
  assert.equal(formatNoticeTitle('', 'Home Mac'), 'Home Mac');
});

test('channel updates from a live snapshot notify for known channels and stay quiet for new ones', () => {
  const {sent, notifier} = setup();
  // Live snapshot carries a known channel that started asking, plus a brand-new channel already waiting.
  notifier.channel(channel('web', {waiting: 'question', question: 'Deploy now?', repliedAt: 12}));
  notifier.channel(channel('brand-new', {waiting: 'question', question: 'Old?', repliedAt: 1}));
  assert.deepEqual(sent, [{kind: 'questions', title: 'web', body: 'Deploy now?', channelId: 'web'}]);
});
