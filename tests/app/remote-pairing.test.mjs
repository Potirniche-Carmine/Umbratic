import test from 'node:test';
import assert from 'node:assert/strict';
import {isTailscaleOrigin, normalizeRelayAddress, parsePairInput, parsePairLink, relayHost, relayOrigin} from '../../packages/app/src/remote/pairing.ts';
import {encodeLoopbackPhrase, encodeRelayPhrase, encodeTailscalePhrase, parsePhrase, WORDS} from '../../packages/app/src/remote/phrase.ts';
import {toBase64url} from '../../packages/app/src/remote/bytes.ts';

const id = toBase64url(new Uint8Array(16).fill(1));
const key = toBase64url(new Uint8Array(32).fill(2));
const secret = toBase64url(new Uint8Array(32).fill(3));
const link = (r = 'https%3A%2F%2Frelay.example.com', rest = `&p=${id}&k=${key}&s=${secret}`) => `umbratic://pair?v=1&r=${r}${rest}`;

test('the link the computer shows is read', () => {
  const read = parsePairLink(link(), false);
  assert.equal(read.relay, 'https://relay.example.com');
  assert.equal(read.pairingId, id);
  assert.deepEqual(read.computerKey, new Uint8Array(32).fill(2));
  assert.deepEqual(read.secret, new Uint8Array(32).fill(3));
  assert.equal(relayHost(read.relay), 'relay.example.com');
  // Order does not matter, nor a trailing slash, nor case in scheme and host, nor spaces around the text.
  assert.equal(parsePairLink(`umbratic://pair?s=${secret}&k=${key}&p=${id}&r=https%3A%2F%2FRelay.Example.COM%2F&v=1`, false).relay, 'https://relay.example.com');
  assert.equal(parsePairLink(`  ${link('https://relay.example:8443')}\n`, false).relay, 'https://relay.example:8443');
});

test('http only to this computer, and only in a debug build', () => {
  for (const origin of ['http://127.0.0.1:8787', 'http://localhost:8787', 'http://localhost']) {
    assert.equal(parsePairLink(link(encodeURIComponent(origin)), true).relay, origin);
    assert.equal(parsePairLink(link(encodeURIComponent(origin)), false), null, origin);
  }
  for (const origin of ['http://relay.example.com', 'http://192.168.1.2:8787', 'http://localhost.evil.com', 'http://127.0.0.1.evil.com']) {
    assert.equal(parsePairLink(link(encodeURIComponent(origin)), true), null, origin);
  }
});

test('http to a Tailscale address, in any build', () => {
  for (const origin of ['http://100.64.0.1', 'http://100.101.102.103:51820', 'http://100.127.255.255:8787']) {
    assert.equal(relayOrigin(origin, false), origin);
    assert.equal(relayOrigin(`${origin}/`, true), origin);
  }
  const read = parsePairLink(link(encodeURIComponent('http://100.101.102.103:51820')), false);
  assert.equal(read.relay, 'http://100.101.102.103:51820');
  assert.equal(read.pairingId, id);
  assert.equal(relayHost(read.relay), '100.101.102.103:51820');
  for (const origin of ['http://192.168.1.2', 'http://100.63.0.1', 'http://100.128.0.1', 'http://100.64.0.1.evil.com',
    'http://100.64.0', 'http://100.064.0.1', 'http://100.64.0.256', 'http://100.64.0.1:0', 'http://100.64.0.1/path',
    'http://user@100.64.0.1', 'http://tailnet.ts.net', 'http://relay.example.com']) {
    assert.equal(relayOrigin(origin, true), null, origin);
    assert.equal(parsePairLink(link(encodeURIComponent(origin)), false), null, origin);
  }
});

test('anything else is refused', () => {
  const bad = [
    '',
    link().replace('v=1', 'v=2'),
    link().replace('v=1&', ''),
    link().replace('umbratic://pair?', 'umbratic://pairing?'),
    link().replace('umbratic://', 'https://'),
    link().replace('umbratic://', 'UMBRATIC://x'),
    link() + '#x',
    link() + `&p=${id}`,
    link('https%3A%2F%2Frelay.example.com%2Fpath'),
    link('https%3A%2F%2Frelay.example.com%3Fq%3D1'),
    link('https%3A%2F%2Fuser%40relay.example.com'),
    link('https%3A%2F%2Frelay.example.com%3A0'),
    link('https%3A%2F%2Frelay.example.com%3A70000'),
    link('ftp%3A%2F%2Frelay.example.com'),
    link('javascript%3Aalert(1)'),
    link('https%3A%2F%2Frel_ay.umbratic.ai'),
    link('%E0%A4%A'),
    link(undefined, `&p=${id}&k=${key}`),
    link(undefined, `&p=${id}&k=${key}&s=${secret}A`),
    link(undefined, `&p=${toBase64url(new Uint8Array(15))}&k=${key}&s=${secret}`),
    link(undefined, `&p=${id}&k=${toBase64url(new Uint8Array(33))}&s=${secret}`),
    link(undefined, `&p=${id}&k=${key}&s=${secret.replace(/./, '+')}`),
    link(undefined, `&p=${id}&k=${key}&s=${secret}=`),
    link(undefined, `&p=${id}&k=${key}&s=${secret}&`),
    link(undefined, `&p=${id}&k=${key}&s=${secret}&s=${secret}`),
  ];
  for (const text of bad) assert.equal(parsePairLink(text, true), null, text);
  assert.equal(relayOrigin('https://a.b/c', false), null);
});

test('16-word pairing phrases round-trip for Tailscale, Relay, and debug loopback with typo checks', () => {
  assert.equal(WORDS.length, 1024);
  const raw14 = new Uint8Array(14).map((_, i) => i + 1);
  const tsPhrase = encodeTailscalePhrase('100.99.42.7', 24512, raw14);
  assert.equal(tsPhrase.split(' ').length, 16);
  const parsedTs = parsePairInput(tsPhrase.toUpperCase().replace(/ /g, ' - '), {debug: false});
  assert.equal(parsedTs.ok, true);
  if (parsedTs.ok) {
    assert.equal(parsedTs.pairing.relay, 'http://100.99.42.7:24512');
    assert.equal(parsedTs.pairing.computerKey, null);
    assert.equal(parsedTs.pairing.secret.length, 32);
    assert.equal(isTailscaleOrigin(parsedTs.pairing.relay), true);
  }

  // Custom Tailscale IP override preserves the phrase port.
  const customIp = parsePairInput(tsPhrase, {address: '100.88.1.2', debug: false});
  assert.equal(customIp.ok, true);
  if (customIp.ok) assert.equal(customIp.pairing.relay, 'http://100.88.1.2:24512');

  // Custom MagicDNS hostname requests host resolution, then stores computerDns.
  const needsDns = parsePairInput(tsPhrase, {address: 'work-pc.tailnet.ts.net', debug: false});
  assert.equal(needsDns.ok, false);
  if (!needsDns.ok) assert.deepEqual(needsDns.needsResolve, {host: 'work-pc.tailnet.ts.net', port: 24512});
  const withDns = parsePairInput(tsPhrase, {address: 'work-pc.tailnet.ts.net', resolvedIp: '100.88.1.9', debug: false});
  assert.equal(withDns.ok, true);
  if (withDns.ok) {
    assert.equal(withDns.pairing.relay, 'http://100.88.1.9:24512');
    assert.equal(withDns.pairing.computerDns, 'work-pc.tailnet.ts.net');
  }

  // Relay phrase asks for relay address and accepts bare hostname.
  const shortId = new Uint8Array(8).fill(7);
  const raw10 = new Uint8Array(10).fill(9);
  const relayPhrase = encodeRelayPhrase(shortId, raw10);
  const missingAddr = parsePairInput(relayPhrase, {debug: false});
  assert.equal(missingAddr.ok, false);
  if (!missingAddr.ok) assert.equal(missingAddr.needsAddress, true);
  const parsedRelay = parsePairInput(relayPhrase, {address: 'relay.example.com', debug: false});
  assert.equal(parsedRelay.ok, true);
  if (parsedRelay.ok) {
    assert.equal(parsedRelay.pairing.relay, 'https://relay.example.com');
    assert.equal(parsedRelay.pairing.pairingId, toBase64url(shortId));
    assert.equal(isTailscaleOrigin(parsedRelay.pairing.relay), false);
  }
  assert.equal(normalizeRelayAddress('relay.example.com', false), 'https://relay.example.com');

  // Debug loopback phrase works only when debug is true.
  const loop = encodeLoopbackPhrase(25000, raw14);
  assert.equal(parsePhrase(loop, false).ok, false);
  assert.equal(parsePhrase(loop, true).ok, true);

  // Unknown word and wrong order give crisp feedback.
  const badWord = parsePhrase('notaword ' + tsPhrase.split(' ').slice(1).join(' '), false);
  assert.equal(badWord.ok, false);
  if (!badWord.ok) assert.match(badWord.error, /notaword/);
  const swapped = tsPhrase.split(' ');
  [swapped[0], swapped[1]] = [swapped[1], swapped[0]];
  const badCheck = parsePhrase(swapped.join(' '), false);
  assert.equal(badCheck.ok, false);
  if (!badCheck.ok) assert.match(badCheck.error, /does not check out/);
});
