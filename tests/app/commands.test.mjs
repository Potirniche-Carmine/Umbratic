import assert from 'node:assert/strict';
import test from 'node:test';
import {CONTEXT, commanded, commandsFor} from '../../packages/app/src/commands.ts';

test('a draft that is only an unfinished /name is offered the commands it could become', () => {
  const names = draft => commandsFor(draft).map(command => command.name);
  for (const draft of ['/', '/c', ' /con', '/context']) assert.deepEqual(names(draft), [CONTEXT], draft);
  // Once it is written out and gone on from, or is anything else, nothing is offered.
  for (const draft of ['', '/x', '/context ', '/context continue', 'see /c', '/C', '@op']) assert.deepEqual(names(draft), [], draft);
  assert.equal(commandsFor('/')[0].hint, 'Bring the chat');
});

test('a message that opens with a command shows the command as a chip and the words after it', () => {
  assert.deepEqual(commanded('/context continue the fix'), {command: '/context', rest: 'continue the fix'});
  assert.deepEqual(commanded('  /context\ncontinue the fix'), {command: '/context', rest: 'continue the fix'});
  assert.deepEqual(commanded('/context'), {command: '/context', rest: ''});
  // As the engine takes it: only at the start, and only as a word of its own.
  assert.equal(commanded('/contexts are hard'), null);
  assert.equal(commanded('see /context for more'), null);
  assert.equal(commanded('/Context continue'), null);
  assert.equal(commanded('continue the fix'), null);
});
