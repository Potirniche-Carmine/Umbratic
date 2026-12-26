import assert from 'node:assert/strict';
import test from 'node:test';
import {boardColumns, cardChanges, cardStatus, cardTitle, columnHeader, DONE_MOST, mergeTasks} from '../../packages/app/src/boardColumns.ts';

const DAY = 24 * 60 * 60 * 1000;
const NOW = 100 * DAY;
const author = {name: 'Codex', role: 'worker', provider: 'codex', model: 'gpt'};
const task = (id, channelId, more = {}) => ({id, channelId, handle: 'worker-1', title: `Task ${id}`, status: 'working', writes: true, request: '',
  author, replies: 1, rootSeq: 0, landing: null, resumesAt: null, createdAt: NOW - 1000, updatedAt: NOW - 1000, ...more});
const channel = (id, more = {}) => ({id, projectId: 'p1', kind: 'channel', name: id, folder: null, extraFolders: [], model: null, worktree: true, working: false, queued: 0, unread: 0,
  waiting: null, question: null, repliedAt: null, pausedUntil: null, pausedBy: [], archived: false, createdAt: 0, ...more});
const chat = (id, more = {}) => channel(id, {kind: 'dm', model: {provider: 'claude', model: 'opus', effort: 'default', fast: false}, worktree: false, ...more});
const landing = (more = {}) => ({status: 'merged', filesChanged: 3, insertions: 17, deletions: 2, ...more});
const ids = columns => columns.map(column => [column.id, column.cards.map(card => card.key)]);

test('the Board puts every channel’s tasks in the column they belong in, newest first', () => {
  const channels = [channel('a'), channel('b', {waiting: 'question', question: 'Which branch?', repliedAt: NOW - 50}),
    channel('dm', {kind: 'dm'})];
  const tasksById = {
    a: [
      task('1', 'a', {status: 'waiting', updatedAt: NOW - 100}),
      task('2', 'a', {status: 'done', landing: landing({status: 'blocked'}), updatedAt: NOW - 10}),
      task('3', 'a', {status: 'working', createdAt: NOW - 500}),
      task('4', 'a', {status: 'done', updatedAt: NOW - 300}),
      task('5', 'a', {status: 'failed', updatedAt: NOW - 200}),
      task('6', 'a', {status: 'waiting', landing: landing({status: 'blocked', error: 'Landing failed'}), updatedAt: NOW - 20}),
    ],
    b: [
      task('1', 'b', {status: 'paused', resumesAt: NOW + 60000, createdAt: NOW - 400}),
      task('2', 'b', {status: 'stopped', updatedAt: NOW - 8 * DAY}),
    ],
    dm: [task('1', 'dm', {status: 'waiting'})],
    gone: [task('1', 'gone', {status: 'waiting'})],
  };
  assert.deepEqual(ids(boardColumns(tasksById, channels, NOW)), [
    // A task git would not take waits on the person; a lead's question is a card of its own.
    // A task waiting on the lead (no blocked landing) stays in Working instead of Needs you.
    ['needs', ['a/2', 'a/6', 'b/question']],
    ['working', ['b/1', 'a/3', 'a/1']],
    ['scheduled', []],
    // Over a week ago drops off; tasks of DMs and of channels that are gone are left out, and a DM nobody wrote in has no card.
    ['done', ['a/5', 'a/4']],
  ]);
});

test('Done keeps the newest of the week, at most thirty', () => {
  const tasks = Array.from({length: DONE_MOST + 5}, (_, at) => task(String(at), 'a', {status: 'done', updatedAt: NOW - at * 1000}));
  const done = boardColumns({a: tasks}, [channel('a')], NOW)[3];
  assert.equal(done.cards.length, DONE_MOST);
  assert.equal(done.cards[0].key, 'a/0');
});

test('a column’s header counts its cards, and an empty one shows only its title', () => {
  assert.equal(columnHeader({title: 'Needs you', cards: [{}, {}]}), 'Needs you · 2');
  assert.equal(columnHeader({title: 'Done', cards: []}), 'Done');
});

test('a card says where its task stands in the chat’s words, and what it changed', () => {
  const [needs, working] = boardColumns({a: [task('1', 'a', {status: 'paused', resumesAt: NOW + 30 * 60000})]},
    [channel('a', {waiting: 'question', question: 'Ship it now or after the review?'})], NOW);
  assert.match(cardStatus(working.cards[0], NOW), /^Paused until /);
  assert.equal(cardStatus(needs.cards[0], NOW), 'Question');
  assert.equal(cardTitle(needs.cards[0]), 'Ship it now or after the review?');
  assert.equal(cardTitle(working.cards[0]), 'Task 1');
  assert.equal(cardTitle({kind: 'question', channel: channel('a', {waiting: 'question'})}), 'Question');
  assert.equal(cardChanges(null), null);
  assert.equal(cardChanges(landing()), null);
  assert.equal(cardChanges(landing({status: 'blocked', filesChanged: 1, insertions: 4, deletions: 0})), 'Not applied');
});

test('a channel with a permission request or AskUserQuestion in asking appears in Needs you', () => {
  const perm = channel('perm', {
    repliedAt: NOW - 100,
    asking: {id: 'r-1', agent: 'Worker 1', tool: 'Bash', detail: 'npm test'},
  });
  const asked = channel('asked', {
    repliedAt: NOW - 50,
    asking: {id: 'r-2', agent: 'Worker 2', tool: 'AskUserQuestion', detail: '', questions: [{question: 'Which env?', header: 'Env', options: [], multiSelect: false}]},
  });
  const both = channel('both', {
    waiting: 'question',
    question: 'Ship it?',
    repliedAt: NOW - 20,
    asking: {id: 'r-3', agent: 'Lead', tool: 'Bash', detail: 'git push'},
  });
  const [needs] = boardColumns({}, [perm, asked, both], NOW);
  assert.deepEqual(needs.cards.map(card => card.key), ['both/question', 'asked/question', 'perm/question']);
  assert.equal(cardTitle(needs.cards[0]), 'Ship it?');
  assert.equal(cardStatus(needs.cards[0], NOW), 'Question');
  assert.equal(cardTitle(needs.cards[1]), 'Which env?');
  assert.equal(cardStatus(needs.cards[1], NOW), 'Question');
  assert.equal(cardTitle(needs.cards[2]), 'npm test');
  assert.equal(cardStatus(needs.cards[2], NOW), 'Approval');
});

test('tasks the Board is sent join those the interface knows', () => {
  const known = {a: [task('1', 'a'), task('2', 'a')]};
  assert.equal(mergeTasks(known, []), known);
  const merged = mergeTasks(known, [task('2', 'a', {status: 'done'}), task('1', 'b')]);
  assert.deepEqual(merged.a.map(item => [item.id, item.status]), [['1', 'working'], ['2', 'done']]);
  assert.deepEqual(merged.b.map(item => item.id), ['1']);
  assert.equal(known.a[1].status, 'working');
});

test('automations are Scheduled, after Working, and the column shows when there are none', () => {
  const automation = (id, channelId, more = {}) => ({id, channelId, title: `Automation ${id}`, prompt: '', schedule: {kind: 'daily', time: '09:00'},
    skills: [], nextRun: NOW + 1000, lastRun: null, paused: false, createdAt: 0, ...more});
  assert.deepEqual(ids(boardColumns({}, [channel('a')], NOW)), [['needs', []], ['working', []], ['scheduled', []], ['done', []]]);
  const columns = boardColumns({}, [channel('a')], NOW, [
    automation('1', 'a', {paused: true, nextRun: NOW + 10}), automation('2', 'a', {nextRun: NOW + 500}), automation('3', 'gone'), automation('4', 'a'),
  ]);
  assert.deepEqual(ids(columns), [['needs', []], ['working', []], ['scheduled', ['automation/2', 'automation/4', 'automation/1']], ['done', []]]);
  assert.equal(columnHeader(columns[2]), 'Scheduled · 3');
  assert.equal(cardTitle(columns[2].cards[0]), 'Automation 2');
  assert.equal(cardStatus(columns[2].cards[2], NOW), 'Paused');
  assert.match(cardStatus(columns[2].cards[0], NOW), /^Next: Today /);
});

test('a DM chat is a card: in Needs you while it waits, Working while it works or is paused, Done once replied this week', () => {
  const channels = [
    channel('a', {waiting: 'question', question: 'Which branch?', repliedAt: NOW - 40}),
    chat('asks', {waiting: 'question', question: 'Keep the old API?', repliedAt: NOW - 30, unread: 1}),
    chat('broke', {waiting: 'stopped', repliedAt: NOW - 20}),
    chat('busy', {working: true, createdAt: NOW - 600, repliedAt: NOW - 500}),
    chat('limit', {pausedUntil: NOW + 30 * 60000, createdAt: NOW - 700}),
    chat('answered', {repliedAt: NOW - 5, unread: 1}),
    chat('older', {repliedAt: NOW - DAY}),
    chat('stale', {repliedAt: NOW - 8 * DAY}),
    chat('fresh', {createdAt: NOW - 1}),
  ];
  const tasksById = {a: [task('1', 'a', {status: 'done', updatedAt: NOW - 10})]};
  const columns = boardColumns(tasksById, channels, NOW);
  assert.deepEqual(ids(columns), [
    ['needs', ['broke/chat', 'asks/chat', 'a/question']],
    ['working', ['busy/chat', 'limit/chat']],
    ['scheduled', []],
    ['done', ['answered/chat', 'a/1', 'older/chat']],
  ]);
  const card = key => columns.flatMap(column => column.cards).find(item => item.key === key);
  assert.equal(cardTitle(card('asks/chat')), 'Keep the old API?');
  assert.equal(cardStatus(card('asks/chat'), NOW), 'Question');
  assert.equal(cardTitle(card('broke/chat')), 'broke');
  assert.equal(cardStatus(card('broke/chat'), NOW), 'Stopped');
  assert.equal(cardTitle({kind: 'chat', channel: chat('blank', {waiting: 'question'})}), 'blank');
  assert.equal(cardStatus(card('busy/chat'), NOW), 'Working');
  assert.match(cardStatus(card('limit/chat'), NOW), /^Paused until /);
  assert.equal(cardStatus(card('answered/chat'), NOW), '');
  assert.equal(card('answered/chat').at, NOW - 5);
});

test('DM chats share Done’s thirty with tasks', () => {
  const tasks = Array.from({length: DONE_MOST}, (_, at) => task(String(at), 'a', {status: 'done', updatedAt: NOW - (at + 1) * 1000}));
  const done = boardColumns({a: tasks}, [channel('a'), chat('newest', {repliedAt: NOW})], NOW)[3];
  assert.equal(done.cards.length, DONE_MOST);
  assert.equal(done.cards[0].key, 'newest/chat');
  assert.equal(done.cards[DONE_MOST - 1].key, `a/${DONE_MOST - 2}`);
});

test('an archived chat of either kind is no card, whatever it is doing', () => {
  const automation = {id: 'a1', channelId: 'team-arch', title: 'Nightly', prompt: '', schedule: {kind: 'daily', time: '09:00'},
    skills: [], nextRun: NOW + 1000, lastRun: null, paused: false, createdAt: 0};
  const columns = boardColumns({
    'team-arch': [task('1', 'team-arch', {status: 'working'})],
  }, [
    channel('team-arch', {waiting: 'question', question: 'Still here?', archived: true}),
    chat('asks', {waiting: 'question', archived: true}),
    chat('works', {working: true, archived: true}),
    chat('replied', {repliedAt: NOW - 1000, archived: true}),
    chat('shown', {repliedAt: NOW - 1000}),
  ], NOW, [automation]);
  assert.deepEqual(ids(columns), [['needs', []], ['working', []], ['scheduled', []], ['done', ['shown/chat']]]);
});

test('without workers a task has a card only while it needs the person, not while it waits on the lead', () => {
  const channels = [channel('a', {waiting: 'question', question: 'Which?', repliedAt: NOW - 50}), chat('c', {working: true, repliedAt: NOW - 5})];
  const tasksById = {a: [task('1', 'a', {status: 'waiting', updatedAt: NOW - 100}), task('2', 'a'), task('3', 'a', {status: 'done'}),
    task('4', 'a', {status: 'done', landing: landing({status: 'blocked'}), updatedAt: NOW - 200})]};
  assert.deepEqual(ids(boardColumns(tasksById, channels, NOW, [], false)), [
    ['needs', ['a/question', 'a/4']], ['working', ['c/chat']], ['scheduled', []], ['done', []],
  ]);
});

test('the hours chosen cut Done only: what needs the person, works or is scheduled stays, however old', () => {
  const HOUR = DAY / 24;
  const tasksById = {a: [
    task('1', 'a', {status: 'done', updatedAt: NOW - 11 * HOUR}), task('2', 'a', {status: 'done', updatedAt: NOW - 13 * HOUR}),
    task('3', 'a', {status: 'failed', updatedAt: NOW - 3 * DAY}), task('4', 'a', {status: 'waiting', updatedAt: NOW - 9 * DAY}),
    task('5', 'a', {createdAt: NOW - 9 * DAY}),
  ]};
  const channels = [channel('a'), chat('c', {repliedAt: NOW - 20 * HOUR})];
  const at = hours => ids(boardColumns(tasksById, channels, NOW, [], true, hours));
  const kept = [['needs', []], ['working', ['a/4', 'a/5']], ['scheduled', []]];
  assert.deepEqual(at(12), [...kept, ['done', ['a/1']]]);
  assert.deepEqual(at(24), [...kept, ['done', ['a/1', 'a/2', 'c/chat']]]);
  assert.deepEqual(at(168), [...kept, ['done', ['a/1', 'a/2', 'c/chat', 'a/3']]]);
});

test('a chat whose limit has reset waits for the person to continue it', () => {
  const paused = {waiting: 'limit', pausedUntil: NOW - 1000, pausedBy: ['claude'], repliedAt: NOW - 5000};
  const columns = boardColumns({}, [channel('a', paused), chat('b', paused)], NOW);
  assert.deepEqual(columns[0].cards.map(card => [card.kind, cardTitle(card), cardStatus(card, NOW)]), [['question', 'a', 'Limit reset'], ['chat', 'b', 'Limit reset']]);
  const waits = boardColumns({}, [chat('c', {...paused, waiting: null, pausedUntil: NOW + 60_000})], NOW);
  assert.match(cardStatus(waits[1].cards[0], NOW), /^Paused until /);
});
