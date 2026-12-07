import test from 'node:test';
import assert from 'node:assert/strict';
import {continueMarkdownList} from '../../packages/app/src/listEdit.ts';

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
