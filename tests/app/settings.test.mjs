import assert from 'node:assert/strict';
import test from 'node:test';
import {anyBrowser, everyBrowser, formatCopyIgnored, parseCopyIgnored} from '../../packages/app/src/settings.ts';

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
