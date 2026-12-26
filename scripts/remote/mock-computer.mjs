#!/usr/bin/env node
// Plays the relay and a computer together, from docs/remote.md, so the iPhone app can be run before a real relay
// exists: the claim, the room (challenge, hello, joined, peer, close codes), the Noise sessions and sealed chunks, and
// an engine with a canned state (mock-snapshot.mjs) that answers what a phone may call. To a phone that said `batch`,
// events go as batches at the relay's fast pace.
//   node scripts/remote/mock-computer.mjs [--port 8787] [--host 127.0.0.1] [--link-file <path>]
// It prints a pairing link; open it in the Simulator: xcrun simctl openurl booted "<link>". Type `help` for commands.
import {createServer} from 'node:http';
import {mkdtempSync, readFileSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {createInterface} from 'node:readline';
import {createRequire} from 'node:module';
import {fileURLToPath, pathToFileURL} from 'node:url';
import {mockState} from './mock-snapshot.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const require = createRequire(join(root, 'package.json'));
const esbuild = require('esbuild');
const WebSocket = require('ws');

const args = process.argv.slice(2);
const option = (name, fallback) => { const at = args.indexOf(`--${name}`); return at >= 0 ? args[at + 1] : fallback; };
const port = Number(option('port', '8787'));
const host = option('host', '127.0.0.1');
const linkFile = option('link-file', null);

// The phone's own transport, bundled from TypeScript once.
const out = join(mkdtempSync(join(tmpdir(), 'umbratic-mock-')), 'remote.mjs');
await esbuild.build({
  stdin: {
    contents: `export * from './noise'; export * from './chunks'; export * from './keys'; export * from './bytes'; export * from './random';`,
    resolveDir: join(root, 'packages/app/src/remote'), loader: 'ts',
  },
  bundle: true, format: 'esm', platform: 'node', outfile: out, logLevel: 'error',
});
const {responder, Assembler, chunksOf, MAX_FROM_PHONE, MAX_FROM_COMPUTER, claimOf, verify, sessionPublic,
  toBase64url, fromBase64url, utf8, fromUtf8, equal, randomBytes} = await import(pathToFileURL(out).href);

const NO_AD = new Uint8Array(0);
const LIMITS = {maxFrameBytes: 65536, dailyFrames: 1_600_000, fastFrames: 800_000, fastEveryMs: 250, slowFrames: 1_400_000,
  slowEveryMs: 1000, lastEveryMs: 5000, idleAfterSeconds: 120, idleEveryMs: 5000, pauseAfterSeconds: 600};
/** Events of which a batch keeps only the newest of each subject. */
const LATEST = new Set(['stream', 'activity', 'snapshot', 'channel', 'context']);
const ALLOWED = new Set(['snapshot', 'board', 'automations.list', 'channels.open', 'channels.earlier', 'channels.read', 'steps',
  'steps.watch', 'projects.create', 'projects.update', 'channels.create', 'channels.autoContinue', 'channels.continue', 'dms.create', 'dms.setModel', 'send', 'send.now', 'send.cancel', 'stop', 'channels.allow',
  'images.read', 'tasks.diff']);
// A grey 1x1 PNG, for any picture a message names.
const PIXEL = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mN8+P9/PQAJYwPNh0V1JAAAAABJRU5ErkJggg==';

const computerSecret = randomBytes(32);
const computerKey = sessionPublic(computerSecret);
const pairingId = toBase64url(randomBytes(16));
let secret = randomBytes(32);
const relay = `http://${host === '0.0.0.0' ? '127.0.0.1' : host}:${port}`;
const link = `umbratic://pair?v=1&r=${encodeURIComponent(relay)}&p=${pairingId}&k=${toBase64url(computerKey)}&s=${toBase64url(secret)}`;

/** The pairing as the relay and the computer keep it. */
let phoneDevice = null, phoneName = null, phoneStatic = null;
let computerHere = true;
/** The phone's socket in the room, and its session once message 1 came. */
let phone = null;

const state = mockState();
// What a reply of the canned state shows: the app's icon, or the PNG `MOCK_PICTURE` names.
const shown = process.env.MOCK_PICTURE ?? new URL('../../packages/app/assets/umbratic.png', import.meta.url);
const pictures = new Map([['mock/privacy.png', `data:image/png;base64,${readFileSync(shown).toString('base64')}`]]);
const log = (...parts) => console.log(new Date().toISOString().slice(11, 19), ...parts);

// ---- Relay: the claim, and the room ----

function json(response, status, body) {
  response.writeHead(status, {'content-type': 'application/json'});
  response.end(JSON.stringify(body));
}
const refuse = (response, status, code, message) => json(response, status, {error: {code, message}});

const server = createServer((request, response) => {
  const claim = request.method === 'POST' && request.url.match(/^\/api\/pairings\/([^/]+)\/claim$/);
  if (!claim) { refuse(response, 404, 'not_found', 'Nothing is here.'); return; }
  let text = '';
  request.on('data', part => { text += part; });
  request.on('end', () => {
    let body;
    try { body = JSON.parse(text); } catch { refuse(response, 400, 'bad_request', 'That is not JSON.'); return; }
    if (claim[1] !== pairingId) { refuse(response, 404, 'not_found', 'This pairing is not known.'); return; }
    const key = typeof body.publicKey === 'string' ? fromBase64url(body.publicKey) : null;
    const said = typeof body.claim === 'string' ? fromBase64url(body.claim) : null;
    if (!key || key.length !== 32 || !said) { refuse(response, 400, 'bad_request', 'The claim is incomplete.'); return; }
    if (phoneDevice) {
      if (equal(phoneDevice, key)) { json(response, 200, {}); return; }
      refuse(response, 409, 'claimed', 'Another phone has claimed this pairing.'); return;
    }
    if (!secret || !equal(said, claimOf(secret))) { refuse(response, 403, 'bad_claim', 'This pairing link is not valid.'); return; }
    phoneDevice = key;
    phoneName = String(body.name ?? '').slice(0, 60);
    log(`claimed by "${phoneName}"`);
    json(response, 200, {});
  });
});

const rooms = new WebSocket.Server({noServer: true});
server.on('upgrade', (request, socket, head) => {
  const match = request.url.match(/^\/v1\/rooms\/([^/?]+)\?role=(desktop|phone)$/);
  if (!match || match[1] !== pairingId || match[2] !== 'phone') { socket.destroy(); return; }
  rooms.handleUpgrade(request, socket, head, ws => enter(ws));
});

function say(ws, value) { if (ws.readyState === WebSocket.OPEN) ws.send(typeof value === 'string' ? value : JSON.stringify(value)); }

function enter(ws) {
  const nonce = toBase64url(randomBytes(32));
  const conn = {ws, joined: false, session: null};
  say(ws, {type: 'challenge', nonce});
  ws.on('message', data => {
    if (typeof data === 'string') {
      if (data === 'ping') { ws.send('pong'); return; }
      if (conn.joined) { ws.close(4401); return; }
      let hello;
      try { hello = JSON.parse(data); } catch { ws.close(4401); return; }
      const signature = hello?.type === 'hello' && typeof hello.signature === 'string' ? fromBase64url(hello.signature) : null;
      const proof = utf8(`umbratic-relay-v1\n${pairingId}\nphone\n${nonce}`);
      if (!phoneDevice || !signature || signature.length !== 64 || !verify(phoneDevice, proof, signature)) { log('hello refused: 4401'); ws.close(4401); return; }
      conn.joined = true;
      if (phone && phone.ws !== ws) { log('joined again: the earlier socket closes with 4409'); phone.ws.close(4409); }
      phone = conn;
      say(ws, {type: 'joined', peer: computerHere, limits: LIMITS, framesLeft: LIMITS.dailyFrames});
      log('phone joined');
      return;
    }
    if (!conn.joined) { ws.close(4401); return; }
    const frame = new Uint8Array(data);
    if (frame.length > LIMITS.maxFrameBytes) { ws.close(4413); return; }
    if (!computerHere) { say(ws, {type: 'peer', here: false}); return; }
    computer(conn, frame);
  });
  ws.on('close', code => { if (phone === conn) { phone = null; log(`phone left (${code})`); } });
}

// ---- Computer: Noise sessions and sealed chunks ----

function computer(conn, frame) {
  const kind = frame[0], body = frame.subarray(1);
  if (kind === 1 || kind === 2) {
    if (kind === 1 && !secret) { log('a pairing hello after pairing: refused'); conn.ws.close(1008); return; }
    try {
      const handshake = responder({prologue: utf8(`umbratic-remote-v1\n${pairingId}`), s: computerSecret, psk: kind === 1 ? secret : null});
      const hello = JSON.parse(fromUtf8(handshake.readMessage(body)));
      if (kind === 2 && !(phoneStatic && equal(handshake.remoteStatic, phoneStatic))) { log('a session from an unknown key: refused'); conn.ws.close(1008); return; }
      const answer = handshake.writeMessage(utf8(JSON.stringify({v: 1, name: 'Studio Mac', version: '0.3.0'})));
      const {send, receive} = handshake.split();
      if (conn.session?.flush) clearTimeout(conn.session.flush);
      conn.session = {send, receive, assembler: new Assembler(MAX_FROM_PHONE), open: false, pairing: kind === 1, key: handshake.remoteStatic, watch: [],
        batch: hello.batch === true, held: [], flush: null};
      conn.ws.send(Buffer.from([3, ...answer]));
      log(`${kind === 1 ? 'pairing' : 'session'} handshake from "${hello.name}"${hello.batch === true ? ', in batches' : ''}`);
    } catch (error) {
      log('handshake failed:', error.message);
      conn.ws.close(1008);
    }
    return;
  }
  const session = conn.session;
  if (kind !== 4 || !session) { conn.ws.close(1008); return; }
  let message;
  try { message = session.assembler.take(session.receive.decryptWithAd(NO_AD, body)); } catch { log('a chunk did not open: 1008'); conn.ws.close(1008); return; }
  if (!session.open) {
    session.open = true;
    // The pairing holds only once a chunk of the first session opens: the secret is forgotten.
    if (session.pairing) { phoneStatic = session.key; secret = null; log('paired'); }
  }
  if (!message) return;
  let request;
  try { request = JSON.parse(fromUtf8(message)); } catch { conn.ws.close(1008); return; }
  handle(request);
}

function sendTo(value) {
  const session = phone?.session;
  if (!session?.open) return;
  for (const chunk of chunksOf(utf8(JSON.stringify(value)), MAX_FROM_COMPUTER)) {
    phone.ws.send(Buffer.from([4, ...session.send.encryptWithAd(NO_AD, chunk)]));
  }
}
/** An event: as a message of its own, or, to a phone that reads batches, held and sent with the others at the pace. */
function event(name, data) {
  const session = phone?.session;
  if (!session?.open || !session.batch) { sendTo({event: name, data}); return; }
  if (LATEST.has(name)) {
    const subject = `${name}\n${data?.channelId ?? data?.id ?? ''}\n${data?.handle ?? ''}`;
    session.held = session.held.filter(item => item.subject !== subject);
    session.held.push({subject, value: {event: name, data}});
  } else session.held.push({subject: null, value: {event: name, data}});
  session.flush ??= setTimeout(() => {
    session.flush = null;
    const held = session.held;
    session.held = [];
    if (phone?.session === session && held.length) sendTo({batch: held.map(item => item.value)});
  }, LIMITS.fastEveryMs);
}

// ---- Engine: what a phone may call, over the canned state ----

const channelOf = id => state.channels.find(item => item.id === id);
function changed(channel) { event('channel', channel); }

function handle({id, method, params = {}}) {
  log('→', method);
  const answer = result => sendTo({id, ok: true, result});
  const fail = error => sendTo({id, ok: false, error});
  if (!ALLOWED.has(method)) { fail('Not available from another device.'); return; }
  try {
    const result = answerTo(method, params);
    if (result instanceof Error) fail(result.message); else answer(result);
  } catch (error) { fail(error.message); }
}

function answerTo(method, params) {
  switch (method) {
    case 'snapshot': return state.snapshot();
    case 'board': return {tasks: Object.values(state.tasks).flat()};
    case 'automations.list': return state.automations;
    case 'channels.open': {
      const channel = channelOf(params.id);
      if (!channel) return new Error('There is no such chat.');
      const all = state.messages[channel.id] ?? [];
      const after = typeof params.afterSeq === 'number' ? all.filter(item => item.seq > params.afterSeq) : all;
      const limit = params.limit ?? 120;
      const messages = after.slice(-limit);
      return {messages, hasMore: after.length > messages.length, activity: [], last: [], tasks: state.tasks[channel.id] ?? []};
    }
    case 'channels.earlier': {
      const all = (state.messages[params.id] ?? []).filter(item => item.seq < params.beforeSeq);
      const messages = all.slice(-(params.limit ?? 120));
      return {messages, hasMore: all.length > messages.length};
    }
    case 'channels.read': {
      const channel = channelOf(params.id);
      if (channel && channel.unread) { channel.unread = 0; changed(channel); }
      return null;
    }
    case 'steps': return state.steps(params.channelId, params.runId, params.handle);
    case 'steps.watch': return null;
    case 'projects.create': {
      if (!params.name?.trim()) return new Error('Give the project a name.');
      const project = {id: `p-${Date.now().toString(36)}`, name: params.name.trim(), folder: params.folder ?? null, extraFolders: [], seed: `${Date.now()}`, picture: null, notes: '', createdAt: Date.now()};
      state.projects.push(project);
      return project;
    }
    case 'projects.update': {
      const project = state.projects.find(item => item.id === params.id);
      if (!project) return new Error('There is no such project.');
      if (params.name !== undefined) project.name = params.name;
      if (params.notes !== undefined) project.notes = params.notes;
      return project;
    }
    case 'channels.autoContinue': case 'channels.continue': {
      const channel = channelOf(params.id);
      if (!channel) return new Error('There is no such chat.');
      if (method === 'channels.autoContinue') channel.autoContinue = params.on;
      else Object.assign(channel, {pausedUntil: null, pausedBy: [], waiting: null});
      changed(channel);
      return null;
    }
    case 'channels.create': return newChat('c', params.projectId, {});
    case 'dms.create': {
      const last = newest(state.channels.filter(item => item.kind === 'dm' && item.projectId === params.projectId)) ?? channelOf('d-gpt');
      return newChat('d', params.projectId, params.model ? {model: seatOf(params)} : {model: last.model});
    }
    case 'dms.setModel': {
      const channel = channelOf(params.id);
      if (!channel) return new Error('There is no such chat.');
      channel.model = seatOf(params);
      changed(channel);
      return channel;
    }
    case 'send': return send(params);
    case 'send.now': return null;
    case 'send.cancel': return null;
    case 'stop': {
      const channel = channelOf(params.channelId);
      if (channel) { channel.working = false; changed(channel); }
      return null;
    }
    case 'channels.allow': {
      const channel = channelOf(params.channelId);
      if (channel?.asking?.id === params.id) {
        log(params.allow ? 'allowed' : 'not allowed', channel.asking.tool);
        channel.asking = null;
        changed(channel);
      }
      return null;
    }
    case 'images.read': return pictures.get(params.path) ?? PIXEL;
    case 'tasks.diff': return [
      'diff --git a/packages/app/src/Board.tsx b/packages/app/src/Board.tsx',
      '--- a/packages/app/src/Board.tsx', '+++ b/packages/app/src/Board.tsx', '@@ -40,6 +40,8 @@',
      ' const columns = boardColumns(tasks);', '-const shown = cards;', '+const shown = settings.boardWorkers', '+  ? cards : cards.filter(card => card.needsYou);', '',
    ].join('\n');
  }
  return new Error('Not available from another device.');
}

const newest = chats => chats.reduce((last, item) => (!last || item.createdAt > last.createdAt ? item : last), null);
const seatOf = ({provider, model, effort, fast}) => ({provider, model, effort: effort ?? 'default', fast: !!fast});

/** A new chat in a project: with the lead ('c'), or a direct one ('d'). */
function newChat(kind, projectId, extra) {
  const project = state.projects.find(item => item.id === projectId);
  if (!project) return new Error('There is no such project.');
  const channel = {...channelOf(kind === 'c' ? 'c-website' : 'd-gpt'), id: `${kind}-${Date.now().toString(36)}`, projectId, folder: project.folder,
    name: 'New chat', unread: 0, repliedAt: null, createdAt: Date.now(), ...extra};
  state.channels.push(channel);
  state.messages[channel.id] = [];
  state.tasks[channel.id] = [];
  changed(channel);
  return channel;
}

function send({channelId, body, images}) {
  const channel = channelOf(channelId);
  if (!channel) return new Error('There is no such chat.');
  channel.suggestion = null;
  const runId = `r${Date.now().toString(36)}`;
  const kept = (images ?? []).map(image => {
    const path = `mock/${pictures.size + 1}.jpg`;
    pictures.set(path, image.uri);
    return {path, mediaType: image.mediaType ?? 'image/jpeg'};
  });
  const message = {
    id: `m${Date.now().toString(36)}`, channelId, runId, seq: state.seq(), from: 'user', to: ['lead'], kind: 'message', main: true,
    body, ...(kept.length ? {images: kept} : null), verdict: null, author: null, thread: null, at: Date.now(),
  };
  (state.messages[channelId] ??= []).push(message);
  setTimeout(() => reply(channel, runId, body), 300);
  return message;
}

/** The lead's answer: thinking, its words as they stream, then the message. */
function reply(channel, runId, asked) {
  const author = channel.kind === 'dm'
    ? {name: channel.name, role: 'lead', provider: channel.model.provider, model: channel.model.model, effort: channel.model.effort}
    : state.lead;
  const words = (asked
    ? `You asked: "${asked.slice(0, 80)}". Here is what I found. The phone and the computer agree on keys with **Noise IK**, and the relay only forwards sealed frames.`
    : 'A note from the computer: the tests pass again after the last change, **251 of 251**.').split(' ');
  channel.working = true;
  changed(channel);
  event('activity', {channelId: channel.id, handle: 'lead', working: true, note: 'Thinking'});
  let index = 0;
  const tick = setInterval(() => {
    index = Math.min(words.length, index + 5);
    event('stream', {channelId: channel.id, handle: 'lead', text: words.slice(0, index).join(' ')});
    if (index < words.length) return;
    clearInterval(tick);
    const message = {
      id: `m${Date.now().toString(36)}l`, channelId: channel.id, runId, seq: state.seq(), from: 'lead', to: ['user'], kind: 'message',
      main: true, body: words.join(' '), verdict: null, author, thread: null, at: Date.now(),
    };
    (state.messages[channel.id] ??= []).push(message);
    event('message', message);
    event('stream', {channelId: channel.id, handle: 'lead', text: ''});
    event('activity', {channelId: channel.id, handle: 'lead', working: false, note: ''});
    channel.working = false;
    channel.repliedAt = message.at;
    changed(channel);
  }, 250);
}

// ---- Commands ----

const HELP = `Commands:
  ask      a tool's permission question on "umbratic"
  stream   a reply from the lead of "umbratic" without a prompt
  task     a new task on "umbratic"
  reset    the limit "Privacy page" paused at resets: it goes on, or waits for Continue
  offline  the computer leaves the room          online   it comes back
  pause    close the phone 4408 (idle pause)     limit    close 4429 until two hours from now
  revoke   close 4403 (pairing revoked)          replace  close 4409 (joined from elsewhere)
  unpair   close 4401 (not proved)               behind   tell the phone it missed events
  link     print the pairing link again          help`;

const commands = {
  ask() {
    const channel = channelOf('c-umbratic');
    channel.asking = {id: `q${Date.now().toString(36)}`, agent: 'Claude Opus 5.5', tool: 'Bash', detail: 'npm run test:ui'};
    changed(channel);
  },
  stream() { reply(channelOf('c-umbratic'), `r${Date.now().toString(36)}`, null); },
  task() {
    const list = state.tasks['c-umbratic'];
    const task = {...list[1], id: String(list.length + 1), title: 'Check the phone layout on a small iPhone', status: 'working', replies: 0,
      createdAt: Date.now(), updatedAt: Date.now()};
    list.push(task);
    event('task', task);
  },
  reset() {
    const channel = channelOf('c-website');
    changed(Object.assign(channel, {pausedUntil: null, pausedBy: [], waiting: channel.autoContinue ? null : 'limit'}));
  },
  offline() { computerHere = false; if (phone) { phone.session = null; say(phone.ws, {type: 'peer', here: false}); } },
  online() { computerHere = true; if (phone) say(phone.ws, {type: 'peer', here: true}); },
  pause() { phone?.ws.close(4408); },
  limit() { phone?.ws.close(4429, JSON.stringify({until: Date.now() + 2 * 60 * MIN_MS})); },
  revoke() { phone?.ws.close(4403); },
  replace() { phone?.ws.close(4409); },
  unpair() { phone?.ws.close(4401); },
  behind() { event('behind', null); },
  link() { console.log(link); },
  help() { console.log(HELP); },
};
const MIN_MS = 60_000;

server.listen(port, host, () => {
  console.log(`Relay and computer at ${relay}. Pairing link:\n\n${link}\n\nIn the Simulator: xcrun simctl openurl booted "${link}"\n`);
  if (linkFile) writeFileSync(linkFile, `${link}\n`);
  console.log(HELP);
});
createInterface({input: process.stdin}).on('line', line => {
  const name = line.trim();
  if (!name) return;
  const run = commands[name];
  if (!run) { console.log(`Unknown command "${name}". Type help.`); return; }
  run();
});
