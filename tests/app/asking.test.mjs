import assert from 'node:assert/strict';
import test from 'node:test';
import {approvalGroups, answersAtOnce, answersOf, askDetail, askHead, askIsClipped, askIsLong, askLine, askLines, moreBelow, nextUnanswered, ready, stepOf} from '../../packages/app/src/asking.ts';

const options = [{label: 'Postgres', description: 'A server'}, {label: 'SQLite', description: 'A file'}];
const one = {question: 'Which database?', header: 'Database', options, multiSelect: false};
const many = {question: 'Which checks?', header: 'Checks', options: [{label: 'Lint', description: ''}, {label: 'Tests', description: ''}], multiSelect: true};
const asking = (more = {}) => ({id: 'a1', agent: 'Claude', tool: 'Write', detail: 'src/main.rs', ...more});

test('a tool permission reads as before, collapsing newlines only in the single-line summary', () => {
  assert.equal(askLine(asking()), 'Claude asks to use Write: src/main.rs');
  assert.equal(askLine(asking({detail: ''})), 'Claude asks to use Write');
  assert.equal(askHead(asking()), 'Claude asks to use Write');
  const multi = asking({tool: 'run_command', detail: '  git add .\n  git commit -m "hi"  '});
  assert.equal(askDetail(multi), 'git add .\n  git commit -m "hi"');
  assert.equal(askLine(multi), 'Claude asks to use run_command: git add . ↵ git commit -m "hi"');
});

test('an app to open is asked about by its name, with its command only when that says more', () => {
  const open = app => asking({tool: 'Open app', detail: '/usr/bin/foot\nFolder: /home/me', app});
  assert.equal(askLine(open({name: 'Foot'})), 'Claude wants to open Foot');
  assert.equal(askLine(open({name: 'foot', command: 'A=1 /tmp/foot -e top'})), 'Claude wants to open foot: A=1 /tmp/foot -e top');
  assert.equal(askLine({...open({name: 'foot', command: '~/notes'}), tool: 'Use app'}), 'Claude wants to use foot: ~/notes');
});

test('clipped or multi-line permission commands offer expansion', () => {
  const short = asking({tool: 'run_command', detail: 'git push origin v0.4.1'});
  assert.equal(askIsClipped(short, 320, 540), false);
  assert.equal(askIsClipped(short, 536, 540), true);
  assert.equal(askIsClipped(asking({detail: ''}), 540, 540), false);

  const multi = asking({tool: 'run_command', detail: 'echo a\necho b'});
  assert.equal(askIsClipped(multi, 200, 540), true);
  assert.equal(askIsLong(multi), true);

  const longCmd = asking({tool: 'run_command', detail: `git branch -D ${'branch-name '.repeat(20)}`});
  assert.equal(askIsClipped(longCmd, 0, 0), true);
  assert.equal(askIsLong(longCmd), true);
  assert.equal(askIsLong(short), false);
});

test('a command of several lines is marked as such wherever not all of it shows', () => {
  const hidden = asking({tool: 'Bash', detail: `echo hi\n\n\nrm -rf build`});
  assert.equal(askLine(hidden), 'Claude asks to use Bash: echo hi ↵ rm -rf build');
  assert.equal(askLines(hidden), '4 lines');
  assert.equal(askDetail(hidden), 'echo hi\n\n\nrm -rf build');
  assert.equal(askLines(asking()), '');
  // The expanded view says there is more until it is scrolled to the end.
  assert.equal(moreBelow(0, 220, 600), true);
  assert.equal(moreBelow(380, 220, 600), false);
  assert.equal(moreBelow(0, 220, 120), false);
  assert.equal(moreBelow(0, 0, 600), false);
});

test('a question reads as the question, never as a tool to allow', () => {
  const line = askLine(asking({tool: 'AskUserQuestion', detail: '{"questions":[]}', questions: [one, many]}));
  assert.equal(line, 'Claude asks: Which database?');
  assert.doesNotMatch(line, /AskUserQuestion/);
});

test('one single-choice question is answered by the click; anything else waits for Send', () => {
  assert.equal(answersAtOnce([one]), true);
  assert.equal(answersAtOnce([many]), false);
  assert.equal(answersAtOnce([one, one]), false);
});

test('answers are keyed by question text', () => {
  assert.deepEqual(answersOf([one], {0: ['SQLite']}, {}), {'Which database?': 'SQLite'});
});

test('several chosen labels are joined, and Other comes after them', () => {
  assert.deepEqual(answersOf([many], {0: ['Lint', 'Tests']}, {}), {'Which checks?': 'Lint, Tests'});
  assert.deepEqual(answersOf([many], {0: ['Lint']}, {0: ' Fuzzing '}), {'Which checks?': 'Lint, Fuzzing'});
  assert.deepEqual(answersOf([many], {}, {0: 'Fuzzing'}), {'Which checks?': 'Fuzzing'});
});

test('Other is the answer of a single-choice question when written', () => {
  assert.deepEqual(answersOf([one], {0: ['SQLite']}, {0: 'DuckDB'}), {'Which database?': 'DuckDB'});
  assert.deepEqual(answersOf([one], {0: ['SQLite']}, {0: '   '}), {'Which database?': 'SQLite'});
});

test('Send is ready once every question has an answer', () => {
  assert.equal(ready([], {}, {}), false);
  assert.equal(ready([one, many], {0: ['Postgres']}, {}), false);
  assert.equal(ready([one, many], {0: ['Postgres'], 1: []}, {1: ' '}), false);
  assert.equal(ready([one, many], {0: ['Postgres']}, {1: 'Fuzzing'}), true);
  assert.equal(ready([one, many], {0: ['Postgres'], 1: ['Lint']}, {}), true);
  assert.deepEqual(answersOf([one, many], {0: ['Postgres'], 1: ['Lint']}, {}), {'Which database?': 'Postgres', 'Which checks?': 'Lint'});
});

test('the next question without an answer comes after the one answered, going round', () => {
  assert.equal(nextUnanswered([one, many, one], {0: ['Postgres']}, {}, 0), 1);
  assert.equal(nextUnanswered([one, many, one], {0: ['Postgres'], 1: ['Lint']}, {}, 1), 2);
  assert.equal(nextUnanswered([one, many, one], {2: ['SQLite']}, {}, 2), 0);
  assert.equal(nextUnanswered([one, many], {0: ['Postgres']}, {1: 'Fuzzing'}, 0), null);
  assert.equal(nextUnanswered([one], {}, {0: 'DuckDB'}, 0), null);
});

test('the button goes on while another question is open, and sends once none is', () => {
  // The second of three was answered in the person's own words: the third is still open.
  assert.deepEqual(stepOf([true, true, false], 1), {label: 'Next', on: true});
  assert.deepEqual(stepOf([true, true, false], 2), {label: 'Send', on: false});
  assert.deepEqual(stepOf([true, true, true], 2), {label: 'Send', on: true});
  assert.deepEqual(stepOf([false, false], 0), {label: 'Next', on: false});
  assert.deepEqual(stepOf([true], 0), {label: 'Send', on: true});
});

test('what is always allowed lists the apps first, each group by name', () => {
  const kept = [{id: '1', kind: 'command', name: 'npm test'}, {id: '2', kind: 'app', name: 'Notes'}, {id: '3', kind: 'tool', name: 'add'}, {id: '4', kind: 'app', name: 'Calculator'}];
  assert.deepEqual(approvalGroups(kept).map(group => group.map(item => item.id)), [['4', '2'], ['3', '1']]);
  assert.deepEqual(approvalGroups([kept[0]]).map(group => group.length), [1]);
  assert.deepEqual(approvalGroups([]), []);
});
