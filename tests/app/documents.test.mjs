import test from 'node:test';
import assert from 'node:assert/strict';
import {pageLayout, pagePixels, pagesInView, parseDelimited, previewKind} from '../../packages/app/src/documents.ts';

test('previewKind names the text files that have a preview', () => {
  assert.equal(previewKind('README.MD'), 'markdown');
  assert.equal(previewKind('index.htm'), 'html');
  assert.equal(previewKind('a.tsv'), 'tsv');
  assert.equal(previewKind('logo.svg'), 'svg');
  assert.equal(previewKind('main.rs'), null);
});

test('parseDelimited reads quotes, breaks, semicolons and tabs, and stops at its limits', () => {
  assert.deepEqual(parseDelimited('\ufeffa,b\r\n"x, ""y""","1\n2"\r\n', 'csv').rows, [['a', 'b'], ['x, "y"', '1\n2']]);
  assert.deepEqual(parseDelimited('a;b\n1,5;2', 'csv').rows, [['a', 'b'], ['1,5', '2']]);
  assert.deepEqual(parseDelimited('a\tb c\n', 'tsv').rows, [['a', 'b c']]);
  assert.deepEqual(parseDelimited('', 'csv'), {rows: [], cut: false});
  assert.deepEqual(parseDelimited('1\n2\n3', 'csv', 2), {rows: [['1'], ['2']], cut: true});
  assert.deepEqual(parseDelimited('1,2,3', 'csv', 10, 2), {rows: [['1', '2']], cut: true});
});

test('pages are laid out down the view and only those near it are drawn', () => {
  const layout = pageLayout(Array(10).fill({width: 100, height: 200}), 300, 10);
  assert.equal(layout.tops[1], 620);
  assert.equal(layout.total, 6110);
  assert.deepEqual(pagesInView(layout, 0, 500), [0, 1]);
  assert.deepEqual(pagesInView(layout, 1300, 500), [1, 3]);
  assert.deepEqual(pagesInView(layout, 1e6, 500), [8, 9]);
  assert.equal(pagePixels(601, 2), 1300);
  assert.equal(pagePixels(5000, 2), 2400);
});
