import assert from 'node:assert/strict';
import test from 'node:test';
import {
  LANDING_MODES,
  REVIEW_CADENCES,
  formatCopyIgnored,
  parseCopyIgnored,
  showContextRing,
  teamEditorCapabilities,
} from '../../packages/app/src/settings.ts';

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

test('showContextRing stays hidden in Default mode unless workstream is Direct, and shows in Direct regardless', () => {
  assert.equal(showContextRing({expert: false, showContext: false}), false);
  assert.equal(showContextRing({expert: false, showContext: true}), false);
  assert.equal(showContextRing({expert: true, showContext: false}), false);
  assert.equal(showContextRing({expert: true, showContext: true}), true);

  const directTeam = {auto: null, mode: 'direct'};
  const autoTeam = {auto: {lead: null, workers: null, reviewer: null, speed: 'balanced'}, mode: 'auto'};
  assert.equal(showContextRing({expert: false, showContext: false}, directTeam), true);
  assert.equal(showContextRing({expert: true, showContext: false}, directTeam), true);
  assert.equal(showContextRing({expert: false, showContext: false}, autoTeam), false);
});

test('teamEditorCapabilities hides Custom toggle and Access in Default mode unless already Custom or Direct', () => {
  assert.deepEqual(
    teamEditorCapabilities(false, {auto: {lead: null, workers: null, reviewer: null, speed: 'balanced'}, mode: 'auto'}),
    {showModeSwitch: false, showAccess: false},
  );
  assert.deepEqual(
    teamEditorCapabilities(false, {auto: null, mode: 'custom'}),
    {showModeSwitch: true, showAccess: false},
  );
  assert.deepEqual(
    teamEditorCapabilities(false, {auto: null, mode: 'direct'}),
    {showModeSwitch: true, showAccess: false},
  );
  assert.deepEqual(
    teamEditorCapabilities(true, {auto: {lead: null, workers: null, reviewer: null, speed: 'balanced'}, mode: 'auto'}),
    {showModeSwitch: true, showAccess: true},
  );
});

test('REVIEW_CADENCES and LANDING_MODES define complete options', () => {
  assert.deepEqual(REVIEW_CADENCES.map(item => item.id), ['completion', 'perWorker', 'off']);
  assert.deepEqual(LANDING_MODES.map(item => item.id), ['ask', 'applyLocal', 'applyAndPush']);
});
