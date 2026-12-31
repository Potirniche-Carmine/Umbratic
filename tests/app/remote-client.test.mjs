import test from 'node:test';
import assert from 'node:assert/strict';
import {RemoteEngine, newPairing, readPairing} from '../../packages/app/src/remote/client.ts';
import {followLink} from '../../packages/app/src/remote/useLinkState.ts';
import {responder, responderPhrase} from '../../packages/app/src/remote/noise.ts';
import {Assembler, chunksOf, CHUNK} from '../../packages/app/src/remote/chunks.ts';
import {claimOf, devicePublic, sessionPublic, verify} from '../../packages/app/src/remote/keys.ts';
import {fromBase64url, fromUtf8, toBase64url, utf8} from '../../packages/app/src/remote/bytes.ts';
import {randomBytes} from '../../packages/app/src/remote/random.ts';

const flush = () => new Promise(resolve => setImmediate(resolve));

class FakeTimers {
  time = 1_000_000;
  now = () => this.time;
  items = [];
  seq = 0;
  set = (run, ms) => { const id = ++this.seq; this.items.push({id, at: this.time + ms, run, ms}); return id; };
  clear = id => { this.items = this.items.filter(item => item.id !== id); };
  next() { return this.items.slice().sort((a, b) => a.at - b.at)[0]; }
  advance(ms) {
    const end = this.time + ms;
    for (;;) {
      const item = this.next();
      if (!item || item.at > end) break;
      this.clear(item.id);
      this.time = item.at;
      item.run();
    }
    this.time = end;
  }
}

class FakeSocket {
  constructor(url, room) {
    this.url = url;
    this.room = room;
    this.readyState = 1;
    this.closedWith = null;
    this.binaryType = 'blob';
    this.onmessage = this.onclose = this.onopen = this.onerror = null;
    queueMicrotask(() => room.accept(this));
  }
  send(data) { if (this.closedWith === null) queueMicrotask(() => this.room.fromPhone(this, data)); }
  close(code) { this.closedWith = code ?? 1000; this.readyState = 3; this.room.left(this); }
  say(data) { if (this.closedWith === null) this.onmessage?.({data}); }
  shut(code, reason = '') { this.closedWith = code; this.readyState = 3; this.room.left(this); this.onclose?.({code, reason}); }
}

/** The relay's room and the engine on the computer together, scripted from docs/remote.md. */
class Room {
  constructor({computerHere = true} = {}) {
    this.computerSecret = randomBytes(32);
    this.computerKey = sessionPublic(this.computerSecret);
    this.pairingId = toBase64url(randomBytes(16));
    this.secret = randomBytes(32);
    this.computerHere = computerHere;
    this.sockets = [];
    this.phoneKey = null;
    this.phoneStatic = null;
    this.kinds = [];
    this.requests = [];
    this.answers = {};
  }
  link() { return {relay: 'https://relay.example', pairingId: this.pairingId, computerKey: this.computerKey, secret: this.secret}; }
  fetch = async (url, init) => {
    this.claimUrl = url;
    const body = JSON.parse(init.body);
    assert.equal(body.claim, toBase64url(claimOf(this.secret)));
    this.phoneKey = fromBase64url(body.publicKey);
    this.phoneName = body.name;
    return {ok: true, status: 200, text: async () => '{}'};
  };
  socket = url => { const socket = new FakeSocket(url, this); this.sockets.push(socket); return socket; };
  get current() { return this.sockets[this.sockets.length - 1]; }
  accept(socket) {
    socket.nonce = toBase64url(randomBytes(32));
    socket.say(JSON.stringify({type: 'challenge', nonce: socket.nonce}));
  }
  left() {}
  fromPhone(socket, data) {
    if (typeof data === 'string') {
      if (data === 'ping') { socket.say('pong'); return; }
      const said = JSON.parse(data);
      assert.equal(said.type, 'hello');
      const proof = utf8(`umbratic-relay-v1\n${this.pairingId}\nphone\n${socket.nonce}`);
      if (!verify(this.phoneKey, proof, fromBase64url(said.signature))) { socket.shut(4401); return; }
      socket.joined = true;
      socket.say(JSON.stringify({type: 'joined', peer: this.computerHere, limits: {}, framesLeft: 1_600_000}));
      return;
    }
    const frame = new Uint8Array(data);
    const kind = frame[0], body = frame.subarray(1);
    this.kinds.push(kind);
    if (kind === 1 || kind === 2) {
      const handshake = responder({prologue: utf8(`umbratic-remote-v1\n${this.pairingId}`), s: this.computerSecret, psk: kind === 1 ? this.secret : null});
      const said = JSON.parse(fromUtf8(handshake.readMessage(body)));
      assert.deepEqual(said, {v: 1, name: 'Phone', batch: true});
      if (kind === 2) assert.deepEqual(handshake.remoteStatic, this.phoneStatic);
      this.phoneStatic = handshake.remoteStatic;
      const answer = handshake.writeMessage(utf8(JSON.stringify({v: 1, name: 'Mac', version: '0.3.0'})));
      const {send, receive} = handshake.split();
      socket.session = {send, receive, assembler: new Assembler(24 * 1024 * 1024)};
      socket.say(Uint8Array.of(3, ...answer).buffer);
      return;
    }
    assert.equal(kind, 4);
    const message = socket.session.assembler.take(socket.session.receive.decryptWithAd(new Uint8Array(0), body));
    if (!message) return;
    const request = JSON.parse(fromUtf8(message));
    this.requests.push(request);
    const answer = this.answers[request.method];
    if (answer !== undefined) this.send(socket, {id: request.id, ok: true, result: answer});
  }
  send(socket, value) {
    for (const chunk of chunksOf(utf8(JSON.stringify(value)), 32 * 1024 * 1024)) {
      const sealed = socket.session.send.encryptWithAd(new Uint8Array(0), chunk);
      socket.say(new Uint8Array([4, ...sealed]).buffer);
    }
  }
  peer(here) { this.computerHere = here; this.current.say(JSON.stringify({type: 'peer', here})); }
}

function start(room, {timers = new FakeTimers(), pairing} = {}) {
  const kept = [];
  const jitters = [];
  const engine = new RemoteEngine({
    pairing: pairing ?? newPairing(room.link()), name: 'Phone', socket: room.socket, fetch: room.fetch, timers,
    jitter: () => { const value = 0.5; jitters.push(value); return value; },
    onPairing: updated => kept.push(updated),
  });
  const states = [];
  engine.onState(state => states.push(state.kind));
  return {engine, timers, kept, states};
}

test('pairing: claim, hello, the first handshake with the secret, then a later session without it', async () => {
  const room = new Room();
  const {engine, kept, states} = start(room);
  const opened = [];
  engine.onStatus(status => opened.push(status));
  await flush(); await flush(); await flush(); await flush();
  assert.equal(room.claimUrl, `https://relay.example/api/pairings/${room.pairingId}/claim`);
  assert.equal(room.current.url, `wss://relay.example/v1/rooms/${room.pairingId}?role=phone`);
  assert.equal(room.current.binaryType, 'arraybuffer');
  assert.deepEqual(room.kinds, [1]);
  assert.equal(engine.status, 'open');
  assert.equal(engine.state.kind, 'ready');
  assert.deepEqual(engine.state.computer, {name: 'Mac', version: '0.3.0'});
  assert.equal(kept[0].claimed, true);
  const paired = kept[kept.length - 1];
  assert.equal(paired.secret, null);
  assert.equal(paired.computerName, 'Mac');
  assert.ok(readPairing(JSON.parse(JSON.stringify(paired))));
  assert.deepEqual(room.phoneKey, devicePublic(fromBase64url(paired.deviceKey)));
  // The computer leaves and comes back: a new session, now plain IK.
  room.peer(false);
  assert.equal(engine.state.kind, 'connecting');
  assert.equal(engine.status, 'reconnecting');
  room.peer(true);
  await flush(); await flush();
  assert.deepEqual(room.kinds, [1, 2]);
  assert.equal(engine.status, 'open');
  assert.deepEqual(opened, ['open', 'reconnecting', 'open']);
  assert.ok(states.includes('ready'));
  engine.close();
});

test('requests, chunked answers, events and behind', async () => {
  const room = new Room();
  const {engine, timers} = start(room);
  for (let i = 0; i < 4; i++) await flush();
  const big = 'x'.repeat(CHUNK * 2 + 10);
  room.answers.snapshot = {big};
  const answer = engine.call('snapshot', {fast: true});
  const events = [];
  engine.on('message', data => events.push(data));
  let behind = 0;
  engine.onBehind(() => behind++);
  assert.deepEqual((await answer), {big});
  assert.deepEqual(room.requests[0], {id: 1, method: 'snapshot', params: {fast: true}});
  room.send(room.current, {event: 'message', data: {id: 'm', body: 'hé \u{1f600}'}});
  room.send(room.current, {event: 'behind', data: null});
  assert.deepEqual(events, [{id: 'm', body: 'hé \u{1f600}'}]);
  assert.equal(behind, 1);
  room.send(room.current, {id: 99, ok: false, error: 'nope'});
  const refused = engine.call('board', {});
  room.send(room.current, {id: 2, ok: false, error: 'Not available from another device.'});
  await assert.rejects(refused, /Not available from another device/);
  // A request when the computer leaves fails once it is said to be offline; one made after that fails at once.
  const waiting = engine.call('board', {});
  room.peer(false);
  timers.advance(5_000);
  await assert.rejects(waiting, /not reachable/);
  await assert.rejects(engine.call('board', {}), /not reachable/);
  engine.close();
});

test('a batch delivers each event in order, as if it came alone, and skips what is not an event', async () => {
  const room = new Room();
  const {engine} = start(room);
  for (let i = 0; i < 4; i++) await flush();
  const heard = [];
  engine.on('message', data => heard.push(['message', data]));
  engine.on('activity', data => heard.push(['activity', data]));
  let behind = 0;
  engine.onBehind(() => { behind++; heard.push(['behind']); });
  room.send(room.current, {batch: [
    {event: 'message', data: {id: 'a'}},
    7, null, 'text', {id: 5, ok: true, result: 'not an event'}, {batch: [{event: 'message', data: {id: 'nested'}}]},
    {event: 'behind', data: null},
    {event: 'activity', data: {channelId: 'c'}},
    {event: 'message', data: {id: 'b'}},
  ]});
  assert.deepEqual(heard, [['message', {id: 'a'}], ['behind'], ['activity', {channelId: 'c'}], ['message', {id: 'b'}]]);
  assert.equal(behind, 1);
  // A single event still comes as it did.
  room.send(room.current, {event: 'message', data: {id: 'c'}});
  assert.deepEqual(heard.at(-1), ['message', {id: 'c'}]);
  engine.close();
});

test('a tampered chunk closes the socket with 1008 and joins again at once', async () => {
  const room = new Room();
  const {engine} = start(room);
  for (let i = 0; i < 4; i++) await flush();
  const first = room.current;
  const sealed = first.session.send.encryptWithAd(new Uint8Array(0), chunksOf(utf8('{"event":"x","data":1}'))[0]);
  sealed[3] ^= 1;
  first.say(new Uint8Array([4, ...sealed]).buffer);
  assert.equal(first.closedWith, 1008);
  assert.equal(engine.status, 'reconnecting');
  for (let i = 0; i < 4; i++) await flush();
  assert.equal(room.sockets.length, 2);
  assert.equal(engine.status, 'open');
  engine.close();
});

test('what the computer sent for the session before is dropped while a new one begins', async () => {
  const room = new Room();
  const {engine, timers} = start(room);
  for (let i = 0; i < 4; i++) await flush();
  const socket = room.current;
  const heard = [];
  engine.on('x', data => heard.push(data));
  // The phone is told the computer is back, and what was under way arrives before the answer to its hello.
  room.peer(true);
  room.send(socket, {event: 'x', data: 1});
  for (let i = 0; i < 4; i++) await flush();
  assert.equal(socket.closedWith, null);
  assert.equal(room.sockets.length, 1);
  assert.equal(engine.status, 'open');
  room.send(socket, {event: 'x', data: 2});
  timers.advance(16);
  assert.deepEqual(heard, [2]);
  engine.close();
});

test('each close code does what the page says', async () => {
  // 4401: stops, no longer paired.
  {
    const room = new Room();
    const {engine, timers, kept} = start(room);
    for (let i = 0; i < 4; i++) await flush();
    room.current.shut(4401);
    assert.equal(engine.state.kind, 'unpaired');
    timers.advance(120_000);
    assert.equal(room.sockets.length, 1);
    assert.ok(!kept.includes(null));
  }
  // 4403: forgets the pairing.
  {
    const room = new Room();
    const {engine, timers, kept} = start(room);
    for (let i = 0; i < 4; i++) await flush();
    room.current.shut(4403);
    assert.equal(engine.state.kind, 'unpaired');
    assert.equal(kept[kept.length - 1], null);
    timers.advance(120_000);
    engine.setActive(false); engine.setActive(true); engine.resume();
    assert.equal(room.sockets.length, 1);
  }
  // 4408 and 4409: wait for the person; coming back to the app goes on after a pause, but does not take a room back.
  for (const [code, kind] of [[4408, 'paused'], [4409, 'replaced']]) {
    const room = new Room();
    const {engine, timers} = start(room);
    for (let i = 0; i < 4; i++) await flush();
    room.current.shut(code);
    assert.equal(engine.state.kind, kind);
    timers.advance(120_000);
    assert.equal(room.sockets.length, 1);
    engine.setActive(false); engine.setActive(true);
    assert.equal(room.sockets.length, code === 4408 ? 2 : 1);
    engine.resume();
    for (let i = 0; i < 4; i++) await flush();
    assert.equal(room.sockets.length, 2);
    assert.equal(engine.state.kind, 'ready');
    engine.close();
  }
  // 4429 with a time: waits until then.
  {
    const room = new Room();
    const {engine, timers} = start(room);
    for (let i = 0; i < 4; i++) await flush();
    room.current.shut(4429, JSON.stringify({until: timers.time + 3_600_000}));
    assert.equal(engine.state.kind, 'limited');
    assert.equal(engine.state.until, timers.time + 3_600_000);
    timers.advance(3_599_000);
    assert.equal(room.sockets.length, 1);
    timers.advance(2_000);
    assert.equal(room.sockets.length, 2);
    engine.close();
  }
  // 4413 and a network drop: join again with backoff.
  for (const code of [4413, 1006]) {
    const room = new Room();
    const {engine, timers} = start(room);
    for (let i = 0; i < 4; i++) await flush();
    room.current.shut(code);
    assert.equal(engine.state.kind, 'connecting');
    timers.advance(249);
    assert.equal(room.sockets.length, 1);
    timers.advance(200);
    assert.equal(room.sockets.length, 2);
    engine.close();
  }
});

test('waits half a second, then 1 s doubling to 15 s, with jitter within half to all of it', async () => {
  const room = new Room();
  const timers = new FakeTimers();
  const {engine} = start(room, {timers});
  for (let i = 0; i < 4; i++) await flush();
  const delays = [];
  for (let i = 0; i < 9; i++) {
    room.current.shut(1006);
    const retry = timers.next();
    delays.push(retry.ms);
    timers.advance(retry.ms);
    // The socket opens but the room never answers: no join, so the backoff keeps growing.
    room.current.onmessage = null;
  }
  const bases = [500, 1000, 2000, 4000, 8000, 15000, 15000, 15000, 15000];
  delays.forEach((delay, index) => {
    assert.ok(delay >= bases[index] / 2 && delay <= bases[index], `${delay} for ${bases[index]}`);
  });
  engine.close();
});

test('going to the background leaves the room, coming back joins again at once', async () => {
  const room = new Room();
  const {engine, timers} = start(room);
  for (let i = 0; i < 4; i++) await flush();
  const first = room.current;
  engine.setActive(false);
  assert.equal(first.closedWith, 1000);
  assert.equal(engine.status, 'reconnecting');
  timers.advance(600_000);
  assert.equal(room.sockets.length, 1);
  engine.setActive(true);
  for (let i = 0; i < 4; i++) await flush();
  assert.equal(room.sockets.length, 2);
  assert.equal(engine.status, 'open');
  engine.close();
});

test('pings every 15 s, and a missing pong counts as a drop', async () => {
  const room = new Room();
  const {engine, timers} = start(room);
  for (let i = 0; i < 4; i++) await flush();
  timers.advance(15_000);
  await flush();
  timers.advance(8_000);
  assert.equal(room.sockets.length, 1);
  // No more pongs.
  room.fromPhone = (socket, data) => { if (data !== 'ping') Room.prototype.fromPhone.call(room, socket, data); };
  timers.advance(7_000);
  await flush();
  timers.advance(8_000);
  assert.equal(room.sockets[0].closedWith, 1000);
  assert.equal(engine.state.kind, 'connecting');
  engine.close();
});

test('a refused claim fails with the relay\'s words, a gone pairing says so, and a computer that is not here is offline', async () => {
  const room = new Room();
  room.fetch = async () => ({ok: false, status: 409, text: async () => JSON.stringify({error: {code: 'taken', message: 'Another phone already used this pairing code.'}})});
  const {engine} = start(room);
  await flush(); await flush();
  assert.equal(engine.state.kind, 'failed');
  assert.equal(engine.state.message, 'Another phone already used this pairing code.');
  assert.equal(room.sockets.length, 0);
  // Expired, made again, or closed on the computer: whatever the relay words it, the person is told to make a new one.
  for (const status of [404, 410]) {
    const gone = new Room();
    gone.fetch = async () => ({ok: false, status, text: async () => JSON.stringify({error: {code: 'not_found', message: 'Not found.'}})});
    const {engine: refused} = start(gone);
    await flush(); await flush();
    assert.equal(refused.state.kind, 'failed');
    assert.equal(refused.state.message, 'This pairing has expired or was already used. Make a new one on your computer.');
    assert.equal(gone.sockets.length, 0);
  }
  const away = new Room({computerHere: false});
  const second = start(away);
  for (let i = 0; i < 4; i++) await flush();
  // It may only be joining again itself.
  assert.equal(second.engine.state.kind, 'connecting');
  second.timers.advance(5_000);
  assert.equal(second.engine.state.kind, 'offline');
  assert.equal(second.engine.status, 'connecting');
  second.engine.close();
});

test('a claim that cannot reach the computer says so and tries again until it can', async () => {
  const room = new Room();
  const claim = room.fetch;
  let reachable = false;
  room.fetch = (url, init) => reachable ? claim(url, init) : Promise.reject(new TypeError('Network request failed'));
  const {engine, timers} = start(room);
  await flush(); await flush();
  assert.equal(engine.state.kind, 'connecting');
  assert.equal(engine.state.unreachable, undefined);
  for (let i = 0; i < 6; i++) { timers.advance(2_500); await flush(); await flush(); }
  assert.equal(engine.state.unreachable, true);
  assert.equal(room.sockets.length, 0);
  reachable = true;
  timers.advance(15_000);
  for (let i = 0; i < 4; i++) await flush();
  assert.equal(room.sockets.length, 1);
  assert.equal(engine.status, 'open');
  engine.close();
});

test('a kept pairing is read back only when whole', () => {
  const room = new Room();
  const pairing = newPairing(room.link());
  assert.ok(readPairing(pairing));
  assert.equal(readPairing({...pairing, v: 2}), null);
  assert.equal(readPairing({...pairing, deviceKey: 'short'}), null);
  assert.equal(readPairing({...pairing, secret: null}).secret, null);
  assert.equal(readPairing(null), null);
});

test('16-word phrase pairing uses XXpsk0, learns computerKey + DNS, then reconnects with IK, wake(), and DNS recovery', async () => {
  const room = new Room();
  const baseFromPhone = room.fromPhone.bind(room);
  let phraseHandshake = null;
  room.fromPhone = (socket, data) => {
    if (typeof data !== 'string') {
      const frame = new Uint8Array(data);
      const kind = frame[0], body = frame.subarray(1);
      if (kind === 5) {
        room.kinds.push(kind);
        phraseHandshake = responderPhrase({prologue: utf8(`umbratic-remote-v1\n${room.pairingId}`), s: room.computerSecret, psk: room.secret});
        const said = JSON.parse(fromUtf8(phraseHandshake.readMessage(body)));
        assert.deepEqual(said, {v: 1, name: 'Phone', batch: true});
        const answer = phraseHandshake.writeMessage(utf8(JSON.stringify({v: 1, name: 'Work PC', version: '0.3.3', dns: 'work-pc.tail.ts.net'})));
        socket.say(Uint8Array.of(6, ...answer).buffer);
        return;
      }
      if (kind === 7) {
        room.kinds.push(kind);
        phraseHandshake.readMessage(body);
        room.phoneStatic = phraseHandshake.remoteStatic;
        const {send, receive} = phraseHandshake.split();
        socket.session = {send, receive, assembler: new Assembler(24 * 1024 * 1024)};
        return;
      }
    }
    baseFromPhone(socket, data);
  };

  const phraseLink = {relay: 'http://100.90.1.2:24512', pairingId: room.pairingId, computerKey: null, secret: room.secret};
  const pairing = newPairing(phraseLink);
  assert.equal(pairing.computerKey, null);
  assert.ok(readPairing(pairing));
  assert.equal(readPairing({...pairing, secret: null}), null, 'computerKey null requires secret');

  const kept = [];
  const timers = new FakeTimers();
  let resolvedTo = '100.90.1.99';
  const engine = new RemoteEngine({
    pairing, name: 'Phone', socket: room.socket, fetch: room.fetch, timers, jitter: () => 0.5,
    resolveHost: async host => (host === 'work-pc.tail.ts.net' ? resolvedTo : null),
    onPairing: updated => kept.push(updated),
  });
  for (let i = 0; i < 6; i++) await flush();
  assert.deepEqual(room.kinds, [5, 7]);
  assert.equal(engine.status, 'open');
  assert.equal(engine.state.kind, 'ready');
  const saved = kept[kept.length - 1];
  assert.equal(saved.secret, null);
  assert.equal(saved.computerKey, toBase64url(room.computerKey));
  assert.equal(saved.computerDns, 'work-pc.tail.ts.net');

  // Reconnect after peer leaves uses standard IK (kind 2) with learned computerKey.
  room.peer(false);
  room.peer(true);
  for (let i = 0; i < 4; i++) await flush();
  assert.deepEqual(room.kinds, [5, 7, 2]);
  assert.equal(engine.status, 'open');

  // Two failed connects without joining trigger MagicDNS re-resolution and update relay IP.
  room.accept = socket => { queueMicrotask(() => socket.shut(1006)); };
  room.current.shut(1006);
  timers.advance(2000);
  await flush(); await flush();
  timers.advance(5000);
  await flush(); await flush(); await flush();
  assert.equal(kept[kept.length - 1].relay, 'http://100.90.1.99:24512');

  // wake() reconnects immediately out of backoff.
  const countBefore = room.sockets.length;
  engine.wake();
  assert.equal(room.sockets.length, countBefore + 1);
  engine.close();
});

test('hung pre-join sockets and stalled Noise handshakes time out and recover via timers or wake()', async () => {
  // 1. Socket opens but never receives challenge/joined: times out after 15 s, marks unreachable, and reconnects.
  {
    const room = new Room();
    let silent = true;
    const origAccept = room.accept.bind(room);
    room.accept = socket => { if (!silent) origAccept(socket); };
    const {engine, timers} = start(room);
    await flush(); await flush();
    assert.equal(room.sockets.length, 1);
    assert.equal(engine.state.kind, 'connecting');
    timers.advance(14_999);
    assert.equal(room.sockets[0].closedWith, null);
    silent = false;
    timers.advance(1);
    assert.equal(room.sockets[0].closedWith, 1000);
    assert.equal(engine.state.unreachable, true);
    timers.advance(1000);
    for (let i = 0; i < 4; i++) await flush();
    assert.equal(room.sockets.length, 2);
    assert.equal(engine.status, 'open');
    assert.equal(engine.state.kind, 'ready');
    engine.close();
  }

  // 2. Peer ignores Noise hello while relay pings still answer pong: handshake times out after 10 s and recovers.
  {
    const room = new Room();
    let dropHello = true;
    const origFromPhone = room.fromPhone.bind(room);
    room.fromPhone = (socket, data) => {
      if (dropHello && typeof data !== 'string') return;
      origFromPhone(socket, data);
    };
    const {engine, timers} = start(room);
    for (let i = 0; i < 4; i++) await flush();
    assert.equal(room.sockets.length, 1);
    assert.equal(engine.state.kind, 'connecting');
    assert.equal(engine.status, 'connecting');
    dropHello = false;
    timers.advance(10_000);
    assert.equal(room.sockets[0].closedWith, 1000);
    timers.advance(1000);
    for (let i = 0; i < 4; i++) await flush();
    assert.equal(room.sockets.length, 2);
    assert.equal(engine.status, 'open');
    assert.equal(engine.state.kind, 'ready');
    engine.close();
  }

  // 3. wake() immediately re-sends a stalled Noise handshake and recycles a hung pre-join socket.
  {
    const room = new Room();
    let dropHello = true;
    const origFromPhone = room.fromPhone.bind(room);
    room.fromPhone = (socket, data) => {
      if (dropHello && typeof data !== 'string') return;
      origFromPhone(socket, data);
    };
    const {engine} = start(room);
    for (let i = 0; i < 4; i++) await flush();
    assert.equal(engine.state.kind, 'connecting');
    dropHello = false;
    engine.wake();
    for (let i = 0; i < 4; i++) await flush();
    assert.equal(engine.status, 'open');
    assert.equal(engine.state.kind, 'ready');
    engine.close();
  }
});

const settle = async () => { for (let i = 0; i < 4; i++) await flush(); };

test('what is asked while the connection comes back waits for it, and what only reads is asked once more', async () => {
  const room = new Room();
  const {engine, timers} = start(room);
  await settle();
  const read = engine.call('channels.open', {id: 'c'});
  const sent = engine.call('send', {channelId: 'c', body: 'Hello'}).then(() => 'sent', error => error.message);
  await settle();
  // Lost before either answer: the message may have arrived already, so only the read is asked again.
  room.current.shut(1006);
  assert.equal(await sent, 'The computer is not reachable.');
  assert.equal(engine.state.kind, 'connecting');
  const late = engine.call('stop', {channelId: 'c'});
  room.answers = {'channels.open': {ok: 'open'}, stop: null};
  const before = room.requests.length;
  timers.advance(500);
  await settle();
  assert.deepEqual(await read, {ok: 'open'});
  assert.equal(await late, null);
  assert.deepEqual(room.requests.slice(before).map(item => item.method), ['channels.open', 'stop']);
  engine.close();
});

test('the computer is out of reach only after 10 s of trying, and then what waits is refused', async () => {
  const room = new Room();
  const {engine, timers} = start(room);
  await settle();
  room.accept = socket => { queueMicrotask(() => socket.shut(1006)); };
  room.current.shut(1006);
  const waits = engine.call('board', {}).then(() => 'answered', error => error.message);
  for (let i = 0; i < 9; i++) { timers.advance(1_000); await flush(); }
  assert.deepEqual([engine.state.kind, engine.state.unreachable], ['connecting', undefined]);
  for (let i = 0; i < 12; i++) { timers.advance(1_000); await flush(); }
  assert.equal(engine.state.unreachable, true);
  assert.equal(await waits, 'The computer is not reachable.');
  await assert.rejects(engine.call('board', {}), /not reachable/);
  engine.close();
});

test('a computer that joins again itself is never said to be offline', async () => {
  const room = new Room();
  const {engine, timers, states} = start(room);
  await settle();
  room.peer(false);
  timers.advance(4_000);
  room.peer(true);
  await settle();
  timers.advance(10_000);
  assert.equal(engine.state.kind, 'ready');
  assert.ok(!states.includes('offline'), states.join());
  engine.close();
});

test('waits start over only after a connection that held for 30 s', async () => {
  const room = new Room();
  const {engine, timers} = start(room);
  await settle();
  const drop = async () => { room.current.shut(1006); const {ms} = timers.next(); timers.advance(ms); await settle(); return ms; };
  assert.deepEqual([await drop(), await drop(), await drop()], [375, 750, 1500]);
  assert.equal(engine.state.kind, 'ready');
  for (let i = 0; i < 31; i++) { timers.advance(1_000); await flush(); }
  assert.equal(await drop(), 375);
  engine.close();
});

test('coming back to an app that never left the room finds a dead socket in 3 s', async () => {
  const room = new Room();
  const {engine, timers} = start(room);
  await settle();
  const real = room.fromPhone;
  room.fromPhone = () => {};
  engine.setActive(true);
  await flush();
  timers.advance(3_000);
  assert.equal(room.sockets[0].closedWith, 1000);
  room.fromPhone = real;
  timers.advance(500);
  await settle();
  assert.equal(engine.state.kind, 'ready');
  engine.close();
});

test('after a sleep the tries and the time without a connection start over', async () => {
  const room = new Room();
  const {engine, timers} = start(room);
  await settle();
  const accept = room.accept;
  room.accept = socket => { queueMicrotask(() => socket.shut(1006)); };
  room.current.shut(1006);
  for (let i = 0; i < 3; i++) { timers.advance(timers.next().ms); await flush(); }
  // The timer that was due fires eight hours late, before the network is back.
  timers.time += 8 * 3_600_000;
  const late = timers.next();
  timers.clear(late.id); late.run();
  await flush();
  assert.equal(engine.state.unreachable, undefined);
  room.accept = accept;
  assert.equal(timers.next().ms, 375);
  timers.advance(375);
  await settle();
  assert.equal(engine.state.kind, 'ready');
  engine.close();
});

test('using a paused link goes on', async () => {
  const room = new Room();
  room.answers = {board: {tasks: []}};
  const {engine} = start(room);
  await settle();
  room.current.shut(4408);
  assert.equal(engine.state.kind, 'paused');
  const asked = engine.call('board', {});
  await settle();
  assert.deepEqual(await asked, {tasks: []});
  engine.close();
});

test('the screen hears of a drop only once it has lasted a second', t => {
  t.mock.timers.enable({apis: ['setTimeout']});
  let hear;
  const link = {state: {kind: 'ready'}, onState: listener => { hear = listener; return () => { hear = null; }; }};
  const shown = [];
  const say = state => { link.state = state; hear(state); };
  const stop = followLink(link, state => shown.push(state.kind));
  say({kind: 'connecting'}); t.mock.timers.tick(900); say({kind: 'ready'}); t.mock.timers.tick(2_000);
  assert.ok(!shown.includes('connecting'), shown.join());
  say({kind: 'connecting'}); t.mock.timers.tick(1_000);
  assert.equal(shown.at(-1), 'connecting');
  say({kind: 'ready'}); say({kind: 'offline'});
  assert.equal(shown.at(-1), 'offline');
  stop();
  assert.equal(hear, null);
});

test('a hung claim times out and recovers, and setActive(false) cancels an in-flight claim', async () => {
  const room = new Room();
  const realFetch = room.fetch;
  let hang = true;
  let calls = 0;
  room.fetch = (url, init) => {
    calls++;
    if (hang) return new Promise(() => undefined);
    return realFetch(url, init);
  };
  const {engine, timers} = start(room);
  assert.equal(calls, 1);
  // Stalling past 15 s cancels the hung claim and retries.
  hang = false;
  timers.advance(15_000);
  assert.equal(engine.state.unreachable, true);
  timers.advance(500);
  await settle();
  assert.equal(calls, 2);
  assert.equal(engine.status, 'open');
  engine.close();

  // Backgrounding during a hung claim cancels it so returning immediately starts a fresh claim.
  const room2 = new Room();
  const realFetch2 = room2.fetch;
  let hang2 = true;
  let calls2 = 0;
  room2.fetch = (url, init) => {
    calls2++;
    if (hang2) return new Promise(() => undefined);
    return realFetch2(url, init);
  };
  const {engine: engine2} = start(room2);
  assert.equal(calls2, 1);
  engine2.setActive(false);
  hang2 = false;
  engine2.setActive(true);
  await settle();
  assert.equal(calls2, 2);
  assert.equal(engine2.status, 'open');
  engine2.close();
});

test('a throwing or closed socket on probe/send recovers immediately and periodic ping keeps wake 3 s deadline', async () => {
  // 1. Periodic ping tick shortly after wake() does not stretch wake's 3 s pong deadline to 8 s.
  {
    const room = new Room();
    const {engine, timers} = start(room);
    await settle();
    room.fromPhone = () => {};
    timers.advance(14_000);
    engine.wake();
    // 1 s later, startPing ticks (15 s since join) and would try to probe for 8 s; 3 s deadline must win.
    timers.advance(1_000);
    assert.equal(room.sockets[0].closedWith, null);
    timers.advance(2_000);
    assert.equal(room.sockets[0].closedWith, 1000);
    engine.close();
  }

  // 2. probe() on a socket whose send throws drops it at once without waiting 3 s.
  {
    const room = new Room();
    const {engine} = start(room);
    await settle();
    room.current.send = () => { throw new Error('broken pipe'); };
    engine.wake();
    assert.equal(room.sockets[0].closedWith, 1000);
    engine.close();
  }

  // 3. A send failure inside call() drops cleanly, retries reads on reconnect, and rejects writes.
  {
    const room = new Room();
    room.answers = {board: {tasks: []}};
    const {engine, timers} = start(room);
    await settle();
    room.current.send = () => { throw new Error('socket closed'); };
    const read = engine.call('board', {});
    assert.equal(room.sockets[0].closedWith, 1000);
    timers.advance(500);
    await settle();
    assert.deepEqual(await read, {tasks: []});
    engine.close();
  }
});

test('RemoteEngine rebuilds stream deltas, coalesces within 16 ms, flushes before answers, and resyncs on mismatch', async () => {
  const room = new Room();
  const {engine, timers} = start(room);
  for (let i = 0; i < 4; i++) await flush();
  const heard = [];
  engine.on('stream', data => heard.push(['stream', data]));
  engine.on('message', data => heard.push(['message', data]));
  room.answers['streams.watch'] = null;
  room.answers.board = {tasks: []};

  // Burst of whole + UTF-16 delta frames within 16 ms is reconstructed before coalescing to the newest text.
  room.send(room.current, {event: 'stream', data: {channelId: 'c1', handle: 'lead', text: 'hi 😀'}});
  room.send(room.current, {event: 'stream', data: {channelId: 'c1', handle: 'lead', at: 5, add: ' world'}});
  room.send(room.current, {event: 'stream', data: {channelId: 'c1', handle: 'lead', at: 11, add: '!'}});
  assert.deepEqual(heard, []);
  timers.advance(16);
  assert.deepEqual(heard, [['stream', {channelId: 'c1', handle: 'lead', text: 'hi 😀 world!'}]]);

  // An RPC answer flushes queued stream events first.
  heard.length = 0;
  const req = engine.call('board', {});
  await flush();
  // Send a stream delta before the RPC answer arrives.
  room.send(room.current, {event: 'stream', data: {channelId: 'c1', handle: 'lead', at: 12, add: ' ok'}});
  assert.deepEqual(heard, []);
  // Room already queued answer? No, Room answered synchronously in fromPhone, so send another delta + manual answer.
  await req;
  heard.length = 0;
  delete room.answers.board;
  const pending = engine.call('board', {});
  await flush();
  const reqId = room.requests[room.requests.length - 1].id;
  room.send(room.current, {event: 'stream', data: {channelId: 'c1', handle: 'lead', at: 15, add: '!'}});
  assert.deepEqual(heard, []);
  room.send(room.current, {id: reqId, ok: true, result: {tasks: []}});
  assert.deepEqual(heard, [['stream', {channelId: 'c1', handle: 'lead', text: 'hi 😀 world! ok!'}]]);
  await pending;

  // Mismatched `at` is ignored and triggers `streams.watch` to replay whole.
  heard.length = 0;
  const beforeReqs = room.requests.length;
  room.send(room.current, {event: 'stream', data: {channelId: 'c1', handle: 'lead', at: 999, add: 'bad'}});
  await flush();
  timers.advance(16);
  assert.deepEqual(heard, []);
  assert.equal(room.requests.length, beforeReqs + 1);
  assert.deepEqual(room.requests[room.requests.length - 1].method, 'streams.watch');
  assert.deepEqual(room.requests[room.requests.length - 1].params, {channelId: 'c1', delta: true});

  // `behind` resets held stream state so a non-zero delta after it triggers resync rather than appending to stale text.
  room.send(room.current, {event: 'behind', data: null});
  const afterBehind = room.requests.length;
  room.send(room.current, {event: 'stream', data: {channelId: 'c1', handle: 'lead', at: 16, add: 'stale'}});
  await flush();
  timers.advance(16);
  assert.deepEqual(heard, []);
  assert.equal(room.requests.length, afterBehind + 1);
  engine.close();
});
