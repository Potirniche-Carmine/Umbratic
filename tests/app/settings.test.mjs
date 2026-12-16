import assert from 'node:assert/strict';
import test from 'node:test';
import {anyBrowser, browserChoices, everyBrowser, formatCopyIgnored, needsDownload, parseCopyIgnored} from '../../packages/app/src/settings.ts';

test('parseCopyIgnored and formatCopyIgnored trim, split commas or lines, and deduplicate cleanly', () => {
  assert.deepEqual(parseCopyIgnored('.env, .env.local , , .env.development\n.env, config/local.json'), [
    '.env',
    '.env.local',
    '.env.development',
    'config/local.json',
  ]);
  assert.deepEqual(parseCopyIgnored('   ,  \n '), []);
  assert.equal(formatCopyIgnored(['.env', '.env.local']), '.env, .env.local');
  assert.equal(formatCopyIgnored([]), '');
});

test('the Browser access switch in General turns every CLI on or off, and is on while any CLI has it', () => {
  assert.deepEqual(everyBrowser(true), {claude: true, codex: true, antigravity: true, grok: true, opencode: true});
  assert.equal(anyBrowser(everyBrowser(false)), false);
  assert.equal(anyBrowser({...everyBrowser(false), grok: true}), true);
});

test('the Browser access switch turns it on only for installed CLIs, reflects only them, and turns every CLI off', () => {
  const installed = ['claude', 'codex'];
  assert.deepEqual(everyBrowser(true, installed), {claude: true, codex: true, antigravity: false, grok: false, opencode: false});
  assert.deepEqual(everyBrowser(false, installed), everyBrowser(false));
  assert.deepEqual(everyBrowser(true, []), everyBrowser(false));
  assert.equal(anyBrowser({...everyBrowser(false), grok: true}, installed), false);
  assert.equal(anyBrowser({...everyBrowser(false), codex: true}, installed), true);
  assert.equal(anyBrowser(everyBrowser(true), []), false);
});

test('the browser chosen is not a CLI with browser access', () => {
  assert.equal(anyBrowser({...everyBrowser(false), chosen: 'chromium'}), false);
});

const state = (current, installed, downloaded = false, progress = null) => ({current, installed, downloaded, download: {progress, error: null}, megabytes: 110});

test('the Browser picker offers Chromium, and Google Chrome and Microsoft Edge where installed', () => {
  assert.deepEqual(browserChoices(state('chromium', [])), [{id: 'chromium', label: 'Chromium'}]);
  assert.deepEqual(browserChoices(state('chrome', ['chrome', 'edge'])).map(item => item.label), ['Chromium', 'Google Chrome', 'Microsoft Edge']);
  assert.deepEqual(browserChoices(state('edge', ['edge'])).map(item => item.id), ['chromium', 'edge']);
});

test('Browser access asks to download Chromium only when it turns on or picks Chromium, and Chromium is not there yet', () => {
  const off = {...everyBrowser(false), chosen: null};
  const on = {...off, claude: true};
  // Turning it on with Chromium in effect, not downloaded and not downloading: asked.
  assert.equal(needsDownload(off, on, state('chromium', [])), true);
  assert.equal(needsDownload(on, {...on, codex: true}, state('chromium', [])), true);
  // Downloaded, downloading, or another browser in effect: not asked.
  assert.equal(needsDownload(off, on, state('chromium', [], true)), false);
  assert.equal(needsDownload(off, on, state('chromium', [], false, 40)), false);
  assert.equal(needsDownload(off, on, state('chrome', ['chrome'])), false);
  // Turning it off never asks.
  assert.equal(needsDownload(on, off, state('chromium', [])), false);
  // Picking Chromium in place of Google Chrome asks; picking Google Chrome does not.
  assert.equal(needsDownload(on, {...on, chosen: 'chromium'}, state('chrome', ['chrome'])), true);
  assert.equal(needsDownload({...on, chosen: 'chromium'}, {...on, chosen: 'chrome'}, state('chromium', ['chrome'])), false);
  assert.equal(needsDownload(on, {...on, chosen: 'chromium'}, state('chrome', ['chrome'], true)), false);
});
