import test from 'node:test';
import assert from 'node:assert/strict';
import {looksLikePairPhrase, parsePairLink, relayHost, relayOrigin} from '../../packages/app/src/remote/pairing.ts';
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
  for (const origin of ['http://relay.example.com', 'http://8.8.8.8:8787', 'http://localhost.evil.com', 'http://127.0.0.1.evil.com']) {
    assert.equal(parsePairLink(link(encodeURIComponent(origin)), true), null, origin);
  }
});

test('http to a Tailscale or private LAN address, in any build', () => {
  for (const origin of ['http://100.64.0.1', 'http://100.101.102.103:51820', 'http://100.127.255.255:8787', 'http://192.168.1.2:51820', 'http://10.0.0.5:51820', 'http://172.16.0.9:51820']) {
    assert.equal(relayOrigin(origin, false), origin);
    assert.equal(relayOrigin(`${origin}/`, true), origin);
  }
  const read = parsePairLink(link(encodeURIComponent('http://100.101.102.103:51820')), false);
  assert.equal(read.relay, 'http://100.101.102.103:51820');
  assert.equal(read.pairingId, id);
  assert.equal(relayHost(read.relay), '100.101.102.103:51820');
  for (const origin of ['http://172.32.0.1', 'http://100.63.0.1', 'http://100.128.0.1', 'http://100.64.0.1.evil.com',
    'http://100.64.0', 'http://100.064.0.1', 'http://100.64.0.256', 'http://100.64.0.1:0', 'http://100.64.0.1/path',
    'http://user@100.64.0.1', 'http://tailnet.ts.net', 'http://relay.example.com']) {
    assert.equal(relayOrigin(origin, true), null, origin);
    assert.equal(parsePairLink(link(encodeURIComponent(origin)), false), null, origin);
  }
  assert.equal(looksLikePairPhrase('acorn agate alder amber anchor anise anvil apple apron arbor arrow aspen atlas attic badge baker'), true);
  assert.equal(looksLikePairPhrase('only three words'), false);
  assert.equal(looksLikePairPhrase('umbratic://pair?v=1'), false);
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
