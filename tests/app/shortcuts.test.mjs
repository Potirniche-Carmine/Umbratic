import test from 'node:test';
import assert from 'node:assert/strict';
import {
  activeChords, anyChanged, binding, bindingError, changed, chordKeys, chordOf, chordsOf, rebind, referenceRows, resetOne, shortcutAction,
  shortcutLabel, shortcuts, withShortcut, worksWhileTyping,
} from '../../packages/app/src/shortcuts.ts';

const press = (key, code, modifiers = {}) => ({key, code, metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, ...modifiers});

test('the registry has unique ids and chords, and every rebindable default holds Mod or Alt', () => {
  const ids = shortcuts.map(item => item.id);
  assert.equal(new Set(ids).size, ids.length);
  const chords = activeChords({});
  assert.equal(new Set(chords).size, chords.length);
  for (const item of shortcuts) assert.match(item.key, /(^|\+)(Mod|Alt)\+/, item.id);
  assert.deepEqual(ids, ['home.open', 'channel.switch', 'waiting.next', 'waiting.previous', 'channel.new', 'channel.jump', 'channel.remove',
    'threads.toggle', 'composer.focus', 'run.stop', 'settings.open', 'shortcuts.open']);
  assert.equal(binding('home.open', {}), 'Mod+Shift+H');
  assert.equal(binding('waiting.next', {}), 'Alt+Shift+ArrowDown');
  assert.equal(binding('waiting.previous', {}), 'Alt+Shift+ArrowUp');
  assert.equal(binding('channel.new', {}), 'Mod+N');
  assert.equal(binding('channel.remove', {}), 'Mod+Shift+Backspace');
  assert.equal(binding('threads.toggle', {}), 'Mod+Shift+T');
  assert.equal(binding('nonsense', {}), null);
});

test('a chord sets off its shortcut; the jump knows which channel; held keys do nothing', () => {
  assert.deepEqual(shortcutAction({chord: 'Mod+K', repeat: false}, {}), {id: 'channel.switch'});
  assert.deepEqual(shortcutAction({chord: 'Mod+3', repeat: false}, {}), {id: 'channel.jump', index: 2});
  assert.deepEqual(chordsOf('channel.jump', {}), ['Mod+1', 'Mod+2', 'Mod+3', 'Mod+4', 'Mod+5', 'Mod+6', 'Mod+7', 'Mod+8', 'Mod+9']);
  assert.equal(shortcutAction({chord: 'Mod+K', repeat: true}, {}), null);
  assert.equal(shortcutAction({chord: 'Mod+J', repeat: false}, {}), null);
  // A moved shortcut answers to its new chord only; one turned off answers to none.
  assert.deepEqual(shortcutAction({chord: 'Mod+J', repeat: false}, {'channel.switch': 'Mod+J'}), {id: 'channel.switch'});
  assert.equal(shortcutAction({chord: 'Mod+K', repeat: false}, {'channel.switch': 'Mod+J'}), null);
  assert.equal(shortcutAction({chord: 'Mod+K', repeat: false}, {'channel.switch': null}), null);
  assert.ok(!activeChords({'channel.switch': null}).includes('Mod+K'));
  // Only the ids asked for.
  assert.deepEqual(activeChords({}, ['settings.open', 'shortcuts.open']), ['Mod+,', 'Mod+/']);
});

test('a chord that types nothing also works from a text field', () => {
  assert.ok(worksWhileTyping('Mod+K'));
  assert.ok(worksWhileTyping('Alt+Shift+ArrowDown'));
  assert.ok(!worksWhileTyping('Alt+K'));
  assert.ok(!worksWhileTyping('Alt+Shift+H'));
});

test('names key presses as the Mac host does', () => {
  assert.equal(chordOf(press('n', 'KeyN', {metaKey: true}), true), 'Mod+N');
  assert.equal(chordOf(press('n', 'KeyN', {ctrlKey: true}), false), 'Mod+N');
  assert.equal(chordOf(press('n', 'KeyN', {ctrlKey: true}), true), null, 'Control on a Mac is left to text editing');
  assert.equal(chordOf(press('T', 'KeyT', {metaKey: true, shiftKey: true}), true), 'Mod+Shift+T');
  assert.equal(chordOf(press('?', 'Slash', {metaKey: true, shiftKey: true}), true), 'Mod+Shift+/');
  assert.equal(chordOf(press('∂', 'KeyD', {altKey: true}), true), 'Alt+D');
  assert.equal(chordOf(press(',', 'Comma', {metaKey: true}), true), 'Mod+,');
  assert.equal(chordOf(press('Backspace', 'Backspace', {metaKey: true, shiftKey: true}), true), 'Mod+Shift+Backspace');
  assert.equal(chordOf(press('Escape', 'Escape'), true), 'Escape');
  assert.equal(chordOf(press('Tab', 'Tab', {metaKey: true}), true), null);
  assert.equal(chordOf(press('1', 'Digit1', {metaKey: true}), true), 'Mod+1');
  assert.equal(chordOf(press('\\', 'Backslash', {metaKey: true}), true), 'Mod+\\');
  assert.equal(chordOf(press('\\', 'Backslash', {ctrlKey: true}), false), 'Mod+\\');
});

test('draws chords as keycaps and in a line, for a Mac and for the rest', () => {
  assert.deepEqual(chordKeys('Mod+Shift+T', true), ['⌘', '⇧', 'T']);
  assert.deepEqual(chordKeys('Mod+Shift+Backspace', false), ['Ctrl', 'Shift', 'Backspace']);
  assert.equal(shortcutLabel('Mod+Alt+K', true), '⌘⌥K');
  assert.equal(shortcutLabel('Mod+.', false), 'Ctrl+.');
  assert.equal(shortcutLabel(null, true), 'Off');
  assert.equal(withShortcut('Members', 'threads.toggle', {}, true), 'Members (⌘⇧T)');
  assert.equal(withShortcut('Members', 'threads.toggle', {'threads.toggle': null}, true), 'Members');
  assert.deepEqual(referenceRows(true).map(row => row.chord), ['Enter', 'Mod+Enter', 'Tab', 'Shift+Enter', '@', 'Escape']);
  assert.deepEqual(referenceRows(false).map(row => row.chord), ['Mod+Enter', 'Mod+Shift+Enter', 'Tab', 'Enter', '@', 'Escape']);
});

test('refuses chords without ⌘/Ctrl or ⌥/Alt, chords another shortcut has, and chords the system keeps', () => {
  assert.equal(bindingError('threads.toggle', 'T', {}, true), 'Hold ⌘ or ⌥ as part of the chord.');
  assert.equal(bindingError('threads.toggle', 'Shift+T', {}, false), 'Hold Ctrl or Alt as part of the chord.');
  assert.equal(bindingError('threads.toggle', 'Mod+N', {}, true), 'That chord already belongs to “New chat”.');
  assert.equal(bindingError('threads.toggle', 'Mod+4', {}, true), 'That chord already belongs to “Go to project 1–9”.');
  assert.equal(bindingError('threads.toggle', 'Mod+Q', {}, true), 'That chord is kept for the system or for editing text.');
  assert.equal(bindingError('threads.toggle', 'Mod+Shift+T', {}, true), null, 'its own chord is no conflict');
  assert.equal(bindingError('threads.toggle', 'Alt+E', {}, true), null);
  // A chord freed by moving its shortcut can be taken; a moved shortcut's new chord cannot.
  assert.equal(bindingError('threads.toggle', 'Mod+N', {'channel.new': 'Mod+Alt+N'}, true), null);
  assert.equal(bindingError('threads.toggle', 'Mod+Alt+N', {'channel.new': 'Mod+Alt+N'}, true), 'That chord already belongs to “New chat”.');
});

test('only differences are stored, and resetting removes them', () => {
  let overrides = rebind('threads.toggle', 'Alt+E', {});
  assert.deepEqual(overrides, {'threads.toggle': 'Alt+E'});
  assert.ok(changed('threads.toggle', overrides));
  assert.ok(anyChanged(overrides));
  overrides = rebind('threads.toggle', 'Mod+Shift+T', overrides);
  assert.deepEqual(overrides, {}, 'the shipped chord is not stored');
  assert.ok(!anyChanged(overrides));
  overrides = rebind('run.stop', null, {});
  assert.deepEqual(overrides, {'run.stop': null}, 'off is stored as null');
  assert.equal(binding('run.stop', overrides), null);
  assert.deepEqual(resetOne('run.stop', overrides), {});
  assert.deepEqual(rebind('channel.jump', 'Mod+J', {}), {}, 'a fixed shortcut cannot be moved');
  assert.equal(binding('channel.jump', {'channel.jump': 'Mod+J'}), 'Mod+1');
  assert.ok(!changed('threads.toggle', {'threads.toggle': 'Mod+Shift+T'}), 'a stored copy of the default is no change');
});
