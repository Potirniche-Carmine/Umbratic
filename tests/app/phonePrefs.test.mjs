import assert from 'node:assert/strict';
import test from 'node:test';
import {DEFAULT_PREFS, parsePrefs} from '../../packages/app/src/phone/prefs.ts';

test("the phone's own settings read as they were kept, and what is missing or wrong has its default", () => {
  assert.deepEqual(parsePrefs(''), DEFAULT_PREFS);
  assert.deepEqual(parsePrefs('not json'), DEFAULT_PREFS);
  const kept = parsePrefs(JSON.stringify({theme: 'dark', notices: {replies: false, sound: false, tasks: 'yes', other: true}}));
  assert.equal(kept.theme, 'dark');
  assert.deepEqual(kept.notices, {questions: true, tasks: true, replies: false, automations: true, sound: false});
  assert.equal(parsePrefs(JSON.stringify({theme: 'sepia'})).theme, 'system');
});
