import test from 'node:test';
import assert from 'node:assert/strict';
import {hkdfSync} from 'node:crypto';
import {Engine} from '../../packages/app/src/engine.ts';

/** A socket to a tunnel: it says nothing until the test makes it. */
class Socket {
  static OPEN = 1;
  static made = [];
  readyState = 0;
  closed = false;
  constructor() { Socket.made.push(this); }
  send(text) { this.said ??= JSON.parse(text); }
  close() { this.closed = true; this.readyState = 3; this.onclose?.(); }
  answer() {
    this.readyState = 1;
    this.onopen();
    const salt = '33'.repeat(32);
    const proof = Buffer.from(hkdfSync('sha256', Buffer.from('11'.repeat(32), 'hex'), Buffer.from(this.said.salt + salt, 'hex'), 'umbratic engine', 32)).toString('hex');
    this.onmessage({data: JSON.stringify({umbratic: 2, salt, proof})});
  }
}

const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
const until = async done => { for (let i = 0; i < 200 && !done(); i++) await wait(5); assert.ok(done()); };

test('a connection that is never answered is given up and tried again; an answered one is kept', async () => {
  const before = globalThis.WebSocket;
  globalThis.WebSocket = Socket;
  const engine = new Engine('ws://127.0.0.1:1/ws', '11'.repeat(32), {answerWithinMs: 40});
  try {
    await until(() => Socket.made.length === 2);
    assert.equal(Socket.made[0].closed, true);
    assert.equal(engine.status, 'connecting');

    Socket.made[1].answer();
    await until(() => engine.status === 'open');
    await wait(100);
    assert.equal(Socket.made[1].closed, false, 'an answered connection stays past the limit');
    assert.equal(Socket.made.length, 2);

    // The link drops, and what takes its place never answers: what was asked of it fails, and it is tried again.
    Socket.made[1].close();
    assert.equal(engine.status, 'reconnecting');
    await until(() => Socket.made.length === 4);
    assert.equal(Socket.made[2].closed, true);
    assert.equal(engine.status, 'reconnecting');
    await assert.rejects(engine.call('snapshot', {}), /not reachable/);
  } finally {
    engine.close();
    globalThis.WebSocket = before;
  }
});
