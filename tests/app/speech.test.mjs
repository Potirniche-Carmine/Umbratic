import test from 'node:test';
import assert from 'node:assert/strict';
import {joinSpeech, spokenAfter, steadySpeech} from '../../packages/app/src/speech.ts';

test('joinSpeech puts what was said after what the box held, a space between them', () => {
  assert.equal(joinSpeech('', 'Hello there.'), 'Hello there.');
  assert.equal(joinSpeech('Look at', ' the file'), 'Look at the file');
  assert.equal(joinSpeech('Look at ', 'the file'), 'Look at the file');
  assert.equal(joinSpeech('Line one\n', 'two'), 'Line one\ntwo');
  assert.equal(joinSpeech('Kept', ''), 'Kept');
  assert.equal(joinSpeech('Kept', '   '), 'Kept');
});

test('steadySpeech shows more words, and other words, as the model writes them', () => {
  assert.equal(steadySpeech('', 'Hello'), 'Hello');
  assert.equal(steadySpeech('Hello.', 'Hello, how are'), 'Hello, how are');
  assert.equal(steadySpeech('Hello, how are', 'Hello, who are you'), 'Hello, who are you');
  // A word the model takes back for another is shown, even with fewer words.
  assert.equal(steadySpeech('I want to go', 'I went'), 'I went');
});

test('steadySpeech keeps the words shown when the model writes less of them for a moment', () => {
  // Nothing at all: the words do not vanish, and the box does not fall back to its placeholder.
  assert.equal(steadySpeech('Hello there', ''), 'Hello there');
  assert.equal(steadySpeech('Hello there', '  '), 'Hello there');
  // The same words with the last of them missing.
  assert.equal(steadySpeech('Hello there, how are', 'Hello there'), 'Hello there, how are');
  // The same words with other punctuation or case.
  assert.equal(steadySpeech('Hello there, how are', 'hello there how are.'), 'Hello there, how are');
  assert.equal(steadySpeech('Ça va bien', 'ça va'), 'Ça va bien');
  // Nothing shown yet: nothing is kept.
  assert.equal(steadySpeech('', ''), '');
});

test('spokenAfter puts the words heard, then those still changing, after what the field held', () => {
  assert.equal(spokenAfter('', '', ''), '');
  assert.equal(spokenAfter('Use', 'Postgres', ''), 'Use Postgres');
  assert.equal(spokenAfter('Use', 'Postgres', 'with'), 'Use Postgres with');
  assert.equal(spokenAfter('Use ', '', 'Postgres'), 'Use Postgres');
  assert.equal(spokenAfter('Kept', '', '  '), 'Kept');
});
