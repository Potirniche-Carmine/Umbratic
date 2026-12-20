import assert from 'node:assert/strict';
import test from 'node:test';
import {addComputer, computerName, NO_COMPUTERS, openComputer, readComputers, removeComputer, renameComputer, switchComputer, updateComputer}
  from '../../packages/app/src/phone/computers.ts';

const key = letter => `${letter.repeat(42)}A`;
const pairing = (id, more = {}) => ({v: 1, relay: 'https://relay.example.com', pairingId: id, computerKey: key('B'), secret: null,
  deviceKey: key('C'), sessionKey: key('D'), claimed: true, ...more});

test('a phone paired before there could be several reads as that one computer, open', () => {
  const mac = pairing('mac', {computerName: 'Studio'});
  const kept = readComputers(JSON.stringify(mac));
  assert.deepEqual(kept, {v: 2, open: 'mac', list: [{pairing: mac}]});
  assert.equal(computerName(openComputer(kept)), 'Studio');
});

test('nothing kept, or what does not read, is no computer', () => {
  assert.deepEqual(readComputers(null), NO_COMPUTERS);
  assert.deepEqual(readComputers('not json'), NO_COMPUTERS);
  assert.deepEqual(readComputers(JSON.stringify({v: 1, relay: 'x'})), NO_COMPUTERS);
  assert.equal(openComputer(NO_COMPUTERS), null);
});

test('the list is read back as it was written, leaving out a pairing that does not read', () => {
  let kept = addComputer(addComputer(NO_COMPUTERS, pairing('mac')), pairing('pc', {computerName: 'Desk PC'}));
  kept = renameComputer(kept, 'mac', ' Work Mac ');
  const written = JSON.parse(JSON.stringify(kept));
  written.list.push({pairing: {v: 1}}, {pairing: pairing('mac')});
  const read = readComputers(JSON.stringify(written));
  assert.equal(read.open, 'pc');
  assert.deepEqual(read.list.map(computerName), ['Work Mac', 'Desk PC']);
  // An open one no longer listed opens the first.
  assert.equal(readComputers(JSON.stringify({...written, open: 'gone'})).open, 'mac');
});

test('pairing again adds a computer and opens it; the same pairing takes its own place', () => {
  let kept = addComputer(NO_COMPUTERS, pairing('mac'));
  kept = addComputer(kept, pairing('pc'));
  assert.deepEqual(kept.list.map(item => item.pairing.pairingId), ['mac', 'pc']);
  assert.equal(kept.open, 'pc');
  kept = renameComputer(kept, 'mac', 'Mine');
  kept = addComputer(kept, pairing('mac', {claimed: false}));
  assert.deepEqual(kept.list.map(item => item.pairing.pairingId), ['mac', 'pc']);
  assert.equal(kept.list[0].name, 'Mine');
  assert.equal(kept.list[0].pairing.claimed, false);
  assert.equal(kept.open, 'mac');
});

test('switching opens a listed computer and nothing else', () => {
  const kept = addComputer(addComputer(NO_COMPUTERS, pairing('mac')), pairing('pc'));
  assert.equal(switchComputer(kept, 'mac').open, 'mac');
  assert.equal(switchComputer(kept, 'nowhere'), kept);
});

test('what the link learns is kept for its own computer only', () => {
  const kept = addComputer(addComputer(NO_COMPUTERS, pairing('mac')), pairing('pc'));
  const learned = updateComputer(kept, pairing('mac', {computerName: 'Studio'}));
  assert.deepEqual(learned.list.map(computerName), ['Studio', 'relay.example.com']);
  assert.equal(updateComputer(kept, pairing('removed')), kept);
});

test('a name left empty, or the computer\'s own, gives it back its own name', () => {
  let kept = addComputer(NO_COMPUTERS, pairing('mac', {computerName: 'Studio'}));
  kept = renameComputer(kept, 'mac', 'Office');
  assert.equal(computerName(kept.list[0]), 'Office');
  assert.equal(renameComputer(kept, 'mac', '  ').list[0].name, undefined);
  assert.equal(renameComputer(kept, 'mac', 'Studio').list[0].name, undefined);
  assert.equal(computerName(renameComputer(kept, 'mac', '').list[0]), 'Studio');
});

test('removing the open computer opens the first one left', () => {
  let kept = addComputer(addComputer(addComputer(NO_COMPUTERS, pairing('a')), pairing('b')), pairing('c'));
  kept = switchComputer(kept, 'b');
  assert.equal(removeComputer(kept, 'c').open, 'b');
  assert.equal(removeComputer(kept, 'b').open, 'a');
  assert.deepEqual(removeComputer(removeComputer(removeComputer(kept, 'a'), 'b'), 'c'), NO_COMPUTERS);
});
