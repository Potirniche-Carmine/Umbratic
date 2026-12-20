import assert from 'node:assert/strict';
import test from 'node:test';
import {isFirstPairing, PAIRING_WAIT_MAX_MS, pairingWaitLabel} from '../../packages/app/src/phone/pairingStatus.ts';

test('isFirstPairing is true until claimed and secret is cleared', () => {
  assert.equal(isFirstPairing({claimed: false, secret: 'abc'}), true);
  assert.equal(isFirstPairing({claimed: true, secret: 'abc'}), true);
  assert.equal(isFirstPairing({claimed: false, secret: null}), true);
  assert.equal(isFirstPairing({claimed: true, secret: null}), false);
});

test('pairingWaitLabel shows Pairing… or Connecting… until the first snapshot arrives', () => {
  assert.equal(PAIRING_WAIT_MAX_MS, 10_000);
  assert.equal(pairingWaitLabel(true, {kind: 'connecting'}, false), 'Pairing…');
  assert.equal(pairingWaitLabel(true, {kind: 'ready'}, false), 'Pairing…');
  assert.equal(pairingWaitLabel(false, {kind: 'connecting'}, false), 'Connecting…');
  assert.equal(pairingWaitLabel(false, {kind: 'ready'}, false), 'Connecting…');
});

test('pairingWaitLabel clears on snapshot error, claim retry, or wait cap', () => {
  assert.equal(pairingWaitLabel(true, {kind: 'ready'}, false, {hasError: true}), null);
  assert.equal(pairingWaitLabel(false, {kind: 'ready'}, false, {hasError: true}), null);
  assert.equal(pairingWaitLabel(true, {kind: 'connecting', retrying: true}, false), null);
  assert.equal(pairingWaitLabel(true, {kind: 'connecting'}, false, {retried: true}), null);
  assert.equal(pairingWaitLabel(true, {kind: 'connecting'}, false, {elapsed: true}), null);
  assert.equal(pairingWaitLabel(true, {kind: 'ready'}, false, {elapsed: true}), null);
});

test('pairingWaitLabel clears once a snapshot arrives or the link needs its own screen/banner', () => {
  assert.equal(pairingWaitLabel(true, {kind: 'ready'}, true), null);
  assert.equal(pairingWaitLabel(true, {kind: 'connecting'}, true), null);
  assert.equal(pairingWaitLabel(true, {kind: 'connecting', unreachable: true}, false), null);
  assert.equal(pairingWaitLabel(true, {kind: 'offline'}, false), null);
  assert.equal(pairingWaitLabel(true, {kind: 'paused'}, false), null);
  assert.equal(pairingWaitLabel(true, {kind: 'replaced'}, false), null);
  assert.equal(pairingWaitLabel(true, {kind: 'limited'}, false), null);
  assert.equal(pairingWaitLabel(true, {kind: 'unpaired'}, false), null);
  assert.equal(pairingWaitLabel(true, {kind: 'failed', message: 'Expired'}, false), null);
});
