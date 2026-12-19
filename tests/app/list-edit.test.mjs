import test from 'node:test';
import assert from 'node:assert/strict';
import {
  caretAfter,
  continueMarkdownList,
  indentMarkdownList,
  isMarkdownListLine,
  normalizeMarkdownLists,
  startMarkdownList,
} from '../../packages/app/src/listEdit.ts';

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

test('startMarkdownList indents bulleted and numbered lists when started at column 0', () => {
  for (const marker of ['-', '*', '+', '•']) {
    assert.deepEqual(startMarkdownList(marker, `${marker} `, marker.length), {
      text: `  ${marker} `,
      cursor: `  ${marker} `.length,
    });
  }
  assert.deepEqual(startMarkdownList('1.', '1. ', 2), {text: '  1. ', cursor: 5});
  assert.deepEqual(startMarkdownList('1)', '1) ', 2), {text: '  1) ', cursor: 5});
  // Second line after paragraph
  assert.deepEqual(startMarkdownList('Intro\n-', 'Intro\n- ', 7), {
    text: 'Intro\n  - ',
    cursor: 'Intro\n  - '.length,
  });
  // Prefixing existing text on the line
  assert.deepEqual(startMarkdownList('-hello', '- hello', 1), {
    text: '  - hello',
    cursor: '  - '.length,
  });
  // Already indented or non-marker text is untouched
  assert.equal(startMarkdownList('  -', '  - ', 3), null);
  assert.equal(startMarkdownList('word', 'word ', 4), null);
  assert.equal(startMarkdownList('--', '-- ', 2), null);
});

test('indentMarkdownList indents and outdents list lines and resets nested empty ordered markers', () => {
  assert.equal(isMarkdownListLine('  - item', 4), true);
  assert.equal(isMarkdownListLine('  1. item', 4), true);
  assert.equal(isMarkdownListLine('plain text', 4), false);

  assert.deepEqual(indentMarkdownList('  - item', 5, false), {text: '    - item', cursor: 7});
  assert.deepEqual(indentMarkdownList('    - item', 7, true), {text: '  - item', cursor: 5});
  assert.deepEqual(indentMarkdownList('  - item', 4, true), {text: '- item', cursor: 2});
  assert.equal(indentMarkdownList('- item', 2, true), null);

  // Empty ordered item past 1 resets to 1 when nested
  assert.deepEqual(indentMarkdownList('  1. First\n  2. ', '  1. First\n  2. '.length, false), {
    text: '  1. First\n    1. ',
    cursor: '  1. First\n    1. '.length,
  });
  // Nested empty item outdents one level on Enter instead of exiting the whole list
  assert.deepEqual(continueMarkdownList('  - a\n    - ', '  - a\n    - \n', '  - a\n    - '.length), {
    text: '  - a\n  - ',
    cursor: '  - a\n  - '.length,
  });
});

test('normalizeMarkdownLists strips uniform base indent from list blocks without touching code blocks', () => {
  assert.equal(
    normalizeMarkdownLists('  1. First\n  2. Second\n    - Nested'),
    '1. First\n2. Second\n  - Nested',
  );
  assert.equal(
    normalizeMarkdownLists('Intro:\n  - A\n  - B\n    - C'),
    'Intro:\n- A\n- B\n  - C',
  );
  // Already flush lists keep their nested indentation
  assert.equal(
    normalizeMarkdownLists('1. First\n  - Nested'),
    '1. First\n  - Nested',
  );
  // Fenced code blocks are preserved verbatim
  assert.equal(
    normalizeMarkdownLists('```md\n  - keep me\n```'),
    '```md\n  - keep me\n```',
  );
});
