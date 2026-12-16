import test from 'node:test';
import assert from 'node:assert/strict';
import {caretAfter, continueMarkdownList} from '../../packages/app/src/listEdit.ts';

test('continueMarkdownList continues ordered lists with dot or parenthesis markers', () => {
  const dotPrev = '1. First item';
  const dotNext = `${dotPrev}\n`;
  assert.deepEqual(continueMarkdownList(dotPrev, dotNext, dotPrev.length), {
    text: '1. First item\n2. ',
    cursor: '1. First item\n2. '.length,
  });

  const parenPrev = '2) Second item';
  const parenNext = `${parenPrev}\n`;
  assert.deepEqual(continueMarkdownList(parenPrev, parenNext, parenPrev.length), {
    text: '2) Second item\n3) ',
    cursor: '2) Second item\n3) '.length,
  });
});

test('continueMarkdownList continues bullet lists for -, *, +, and bullet markers', () => {
  for (const marker of ['-', '*', '+', '•']) {
    const prev = `${marker} Item`;
    const next = `${prev}\n`;
    assert.deepEqual(continueMarkdownList(prev, next, prev.length), {
      text: `${marker} Item\n${marker} `,
      cursor: `${marker} Item\n${marker} `.length,
    });
  }
});

test('continueMarkdownList preserves leading indentation and marker spacing', () => {
  const bulletPrev = '  -  Nested item';
  assert.deepEqual(continueMarkdownList(bulletPrev, `${bulletPrev}\n`, bulletPrev.length), {
    text: '  -  Nested item\n  -  ',
    cursor: '  -  Nested item\n  -  '.length,
  });

  const orderedPrev = '\t4. Tabbed item';
  assert.deepEqual(continueMarkdownList(orderedPrev, `${orderedPrev}\n`, orderedPrev.length), {
    text: '\t4. Tabbed item\n\t5. ',
    cursor: '\t4. Tabbed item\n\t5. '.length,
  });
});

test('continueMarkdownList clears empty list markers to exit the list', () => {
  const orderedPrev = '1. First\n2. ';
  assert.deepEqual(continueMarkdownList(orderedPrev, `${orderedPrev}\n`, orderedPrev.length), {
    text: '1. First\n',
    cursor: '1. First\n'.length,
  });

  const bulletPrev = '  - ';
  assert.deepEqual(continueMarkdownList(bulletPrev, `${bulletPrev}\n`, bulletPrev.length), {
    text: '',
    cursor: 0,
  });

  const midEmptyPrev = '1. First\n2. \nAfter';
  const midEmptyNext = '1. First\n2. \n\nAfter';
  assert.deepEqual(continueMarkdownList(midEmptyPrev, midEmptyNext, '1. First\n2. '.length), {
    text: '1. First\n\nAfter',
    cursor: '1. First\n'.length,
  });
});

test('continueMarkdownList handles mid-text insertion, caret inference, and carriage returns', () => {
  const midPrev = '- alpha beta\n- gamma';
  const caret = '- alpha'.length;
  const midNext = '- alpha\n beta\n- gamma';
  assert.deepEqual(continueMarkdownList(midPrev, midNext, caret), {
    text: '- alpha\n-  beta\n- gamma',
    cursor: '- alpha\n- '.length,
  });

  // Without an explicit caret, the inserted newline position is inferred.
  const inferredPrev = '1. One';
  assert.deepEqual(continueMarkdownList(inferredPrev, `${inferredPrev}\n`), {
    text: '1. One\n2. ',
    cursor: '1. One\n2. '.length,
  });

  // WinUI TextBox uses \r for newlines and preserves \r on continuation and exit.
  const winPrev = '1. First\r2. Second';
  assert.deepEqual(continueMarkdownList(winPrev, `${winPrev}\r`, winPrev.length), {
    text: '1. First\r2. Second\r3. ',
    cursor: '1. First\r2. Second\r3. '.length,
  });

  const winEmpty = '1. First\r2. ';
  assert.deepEqual(continueMarkdownList(winEmpty, `${winEmpty}\r`, winEmpty.length), {
    text: '1. First\r',
    cursor: '1. First\r'.length,
  });
});

test('continueMarkdownList leaves non-list lines and non-single-newline edits untouched', () => {
  assert.equal(continueMarkdownList('Plain paragraph', 'Plain paragraph\n', 'Plain paragraph'.length), null);
  assert.equal(continueMarkdownList('-no space', '-no space\n', '-no space'.length), null);
  assert.equal(continueMarkdownList('1.no space', '1.no space\n', '1.no space'.length), null);
  assert.equal(continueMarkdownList('- item', '- item\n\n', '- item'.length), null);
  assert.equal(continueMarkdownList('- item', '- ite', 5), null);
  assert.equal(continueMarkdownList('- item', '- itemx', 6), null);
});

test('continueMarkdownList finds the newline from a caret the field already moved past it', () => {
  // The field put the newline in itself and said where its caret went first: just after the newline.
  const prev = '- one';
  assert.deepEqual(continueMarkdownList(prev, `${prev}\n`, prev.length + 1), {text: '- one\n- ', cursor: '- one\n- '.length});
  const mid = '- alpha beta';
  assert.deepEqual(continueMarkdownList(mid, '- alpha\n beta', '- alpha\n'.length), {text: '- alpha\n-  beta', cursor: '- alpha\n- '.length});
  // A new line put in at the start of a line continues nothing, whichever caret is known.
  const lines = '- a\n- b';
  const blank = '- a\n\n- b';
  assert.equal(continueMarkdownList(lines, blank, '- a\n'.length), null);
  assert.equal(continueMarkdownList(lines, blank, '- a\n\n'.length), null);
  // One that matches neither is left alone.
  assert.equal(continueMarkdownList(lines, blank, 0), null);
});

test('caretAfter puts the caret after what the field typed, from the caret before or after it', () => {
  // A new line in the middle, at the end, and in place of a selection.
  assert.equal(caretAfter('abcd', 'ab\ncd', {start: 2, end: 2}), 3);
  assert.equal(caretAfter('abcd', 'abcd\n', {start: 4, end: 4}), 5);
  assert.equal(caretAfter('abcd', 'a\nd', {start: 1, end: 3}), 2);
  // A caret already moved past the edit finds the edit.
  assert.equal(caretAfter('abcd', 'ab\ncd', {start: 3, end: 3}), 3);
  assert.equal(caretAfter('ab', 'ab\n', {start: 3, end: 3}), 3);
  // Pasted text, and a character taken away before and after the caret.
  assert.equal(caretAfter('one two', 'one big two', {start: 4, end: 4}), 8);
  assert.equal(caretAfter('abcd', 'acd', {start: 2, end: 2}), 1);
  assert.equal(caretAfter('abcd', 'abd', {start: 2, end: 2}), 2);
});
