import test from 'node:test';
import assert from 'node:assert/strict';
import {isVideo, pageLayout, pagePixels, pagesInView, parseDelimited, previewKind, videoPage, videoParts, videoType, withPlayableMedia} from '../../packages/app/src/documents.ts';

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

test('a video is read a piece at a time, and stops when the viewer is closed or nothing more comes', async () => {
  assert.deepEqual(['a.MP4', 'b.mov', 'c.webm', 'd.mp4.txt', 'mp4'].map(isVideo), [true, true, true, false, false]);
  assert.deepEqual(['a.mov', 'b.webm'].map(videoType), ['video/mp4', 'video/webm']);
  const whole = Buffer.from('0123456789');
  const load = async at => whole.subarray(at, at + 4).toString('base64');
  const told = [];
  const parts = await videoParts(10, load, done => told.push(done), () => false);
  assert.equal(Buffer.concat(parts.map(part => Buffer.from(part, 'base64'))).toString(), '0123456789');
  assert.deepEqual(told, [0.4, 0.8, 1]);
  assert.equal(await videoParts(10, load, () => undefined, () => true), null);
  await assert.rejects(videoParts(12, load, () => undefined, () => false), /could not be read/);
  assert.match(videoPage(parts, 'video/mp4', '#000000', '#ffffff'), /\["MDEyMw==","NDU2Nw==","ODk="\]/);
});

test('a video written into a page is handed over as a Blob, and any other page stays as it is', () => {
  const plain = '<p>src="data:image/png;base64,AA=="</p><video src="film.mp4"></video>';
  assert.equal(withPlayableMedia(plain), plain);
  const page = '<video controls src="data:video/mp4;base64,AQID#t=0.1"></video>';
  const shown = withPlayableMedia(page);
  assert.ok(shown.startsWith(page));
  const media = {src: '', loads: 0, getAttribute: () => 'data:video/mp4;base64,AQID#t=0.1', querySelectorAll: () => [], load() { this.loads++; }};
  const blobs = [];
  new Function('document', 'URL', 'Blob', shown.slice(page.length).replace(/<\/?script>/g, ''))(
    {querySelectorAll: () => [media]}, {createObjectURL: blob => `blob:${blobs.push(blob)}`},
    function Blob(parts, options) { return {bytes: [...parts[0]], type: options.type}; });
  assert.deepEqual([media.src, media.loads, blobs], ['blob:1#t=0.1', 1, [{bytes: [1, 2, 3], type: 'video/mp4'}]]);
});
