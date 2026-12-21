import assert from 'node:assert/strict';
import test from 'node:test';
import {anyBrowser, anyComputer, browserChoices, browserRow, everyBrowser, everyComputer, formatCopyIgnored, needsDownload, parseCopyIgnored, settingsSections} from '../../packages/app/src/settings.ts';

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

test('the Computer use switch in General turns installed CLIs on or off and reflects only them', () => {
  assert.deepEqual(everyComputer(true), {claude: true, codex: true, antigravity: true, grok: true, opencode: true});
  assert.equal(anyComputer(everyComputer(false)), false);
  assert.equal(anyComputer({...everyComputer(false), grok: true}), true);
  const installed = ['claude', 'codex'];
  assert.deepEqual(everyComputer(true, installed), {claude: true, codex: true, antigravity: false, grok: false, opencode: false});
  assert.deepEqual(everyComputer(false, installed), everyComputer(false));
  assert.deepEqual(everyComputer(true, []), everyComputer(false));
  assert.equal(anyComputer({...everyComputer(false), grok: true}, installed), false);
  assert.equal(anyComputer({...everyComputer(false), codex: true}, installed), true);
  assert.equal(anyComputer(everyComputer(true), []), false);
});

const state = (current, installed, downloaded = false, progress = null) => ({current, installed, downloaded, download: {progress, error: null}, megabytes: 110});

test('the Browser picker offers Chromium, and Google Chrome and Microsoft Edge where installed', () => {
  assert.deepEqual(browserChoices(state('chromium', [])), [{id: 'chromium', label: 'Chromium'}]);
  assert.deepEqual(browserChoices(state('chrome', ['chrome', 'edge'])).map(item => item.label), ['Chromium', 'Google Chrome', 'Microsoft Edge']);
  assert.deepEqual(browserChoices(state('edge', ['edge'])).map(item => item.id), ['chromium', 'edge']);
});

test('the Browser row names the only browser there is, and offers a choice only between two or three', () => {
  const withError = {...state('chromium', []), download: {progress: null, error: 'The download failed.'}};
  // Neither Google Chrome nor Microsoft Edge: Chromium by name, beside its download or how far it has come.
  assert.deepEqual(browserRow(state('chromium', [])), {download: 'offer', choices: [{id: 'chromium', label: 'Chromium'}], only: 'Chromium'});
  assert.equal(browserRow(state('chromium', [], false, 40)).download, 40);
  assert.equal(browserRow(state('chromium', [], false, 0)).download, 0);
  assert.equal(browserRow(withError).download, 'offer');
  assert.deepEqual(browserRow(state('chromium', [], true)), {download: null, choices: [{id: 'chromium', label: 'Chromium'}], only: 'Chromium'});
  // Google Chrome there: a choice of two, nothing to download while it is the one in effect.
  assert.deepEqual(browserRow(state('chrome', ['chrome'])).only, null);
  assert.equal(browserRow(state('chrome', ['chrome'])).download, null);
  assert.equal(browserRow(state('chrome', ['chrome', 'edge'])).choices.length, 3);
  // Chromium picked over Google Chrome and not downloaded yet: both the download and the choice.
  assert.deepEqual(browserRow(state('chromium', ['chrome'])).download, 'offer');
  assert.equal(browserRow(state('chromium', ['chrome'])).only, null);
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

test('settingsSections shows Remote for this computer and SSH servers, but not for paired computers', () => {
  assert.deepEqual(
    settingsSections({hasLocal: true, hasRemote: true, hasUpdates: true}),
    ['general', 'dms', 'skills', 'connections', 'local', 'remote', 'keyboard', 'updates', 'about'],
  );
  // SSH server: remote is wired, so Remote appears.
  assert.deepEqual(
    settingsSections({awayName: 'prod', hasLocal: true, hasRemote: true, hasUpdates: true}),
    ['general', 'dms', 'skills', 'connections', 'local', 'remote', 'updates'],
  );
  // Paired computer over Tailscale or relay: remote is not wired, so Remote is hidden.
  assert.deepEqual(
    settingsSections({awayName: 'Mini PC', hasLocal: true, hasRemote: false, hasUpdates: true}),
    ['general', 'dms', 'skills', 'connections', 'local', 'updates'],
  );
  // Without optional local/updates props.
  assert.deepEqual(
    settingsSections({awayName: 'Mini PC', hasLocal: false, hasRemote: false, hasUpdates: false}),
    ['general', 'dms', 'skills', 'connections'],
  );
});
