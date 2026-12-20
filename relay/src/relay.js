// @ts-check
// The relay of remote control (docs/remote.md "The relay"): one Worker and one Durable Object, `Relay`, of which there is
// a single instance. This file is the whole of it and is deployed as it is written, with no build: `npx wrangler deploy`
// uploads it to Cloudflare from here, and `npm start` runs it on a server of your own. It imports nothing but `cloudflare:workers`.
//
// The Worker serves the page, checks a computer's signature, and passes what is left to the object; anything else it
// answers itself. The object keeps the pairings in its storage and each pairing's room as sockets tagged with the
// pairing's id. It uses the hibernation API and sets no timer and no alarm: everything it decides, it decides when a
// frame or a request arrives. Binary frames are the devices' own, sealed end to end, and are passed on as they came.
// The relay never reads them, and holds nothing that opens them or speaks for a device: what it is set up with,
// `OWNER`, is public keys. To anyone without a computer's signature, a pairing id it made, or a computer's code, it
// answers 404, and what they ask never reaches the object.
import { DurableObject } from "cloudflare:workers";

/**
 * @typedef {{ RELAY: DurableObjectNamespace<Relay>, OWNER?: string }} Env
 * @typedef {"desktop" | "phone"} Role
 * @typedef {{ status: number, body: unknown }} Answer
 */

/**
 * A pairing, as storage keeps it under `pairing:<id>`.
 * @typedef {object} Pairing
 * @property {string} owner The Ed25519 public key of the computer that made it, base64url.
 * @property {string} claimHash SHA-256 of the claim, base64url.
 * @property {number} createdAt
 * @property {number} expiresAt Until then a phone may claim it.
 * @property {string | null} phoneKey The Ed25519 public key of the phone that claimed it.
 * @property {string | null} phoneName
 * @property {number | null} pairedAt
 */

/**
 * What the object keeps of one socket, with the socket (serializeAttachment), so it outlives hibernation.
 * @typedef {object} Att
 * @property {string} id The pairing.
 * @property {Role} role
 * @property {string | null} nonce The challenge's nonce until it is answered; null after. A socket gets one try.
 * @property {boolean} proved
 * @property {boolean} gone Closed by the room, or replaced by a newer socket of its device: its own close is not news.
 * @property {number} at When it was accepted, to find the oldest waiting one.
 * @property {number} n Frames counted on this socket and not yet written to storage.
 * @property {number} phoneAt On the phone's socket: its last frame, or when it joined.
 * @property {number} told On the computer's socket: the pace it was last told, 0 for none yet.
 */

/** @typedef {{ ws: WebSocket, att: Att }} Sock */

/** The relay's version, in `GET /api/relay`. */
const VERSION = "1";

/** The relay's limits (docs/remote.md "Limits"): constants, the same on every relay. */
const LIMITS = Object.freeze({
  maxFrameBytes: 65536,
  maxPhones: 3,
  dailyFrames: 1_600_000,
  fastFrames: 800_000,
  fastEveryMs: 250,
  slowFrames: 1_400_000,
  slowEveryMs: 1000,
  lastEveryMs: 5000,
  idleAfterSeconds: 120,
  idleEveryMs: 5000,
  pauseAfterSeconds: 600,
});

const DAY_MS = 86_400_000;
/** A request that reaches the object is counted as this many frames: Cloudflare counts twenty frames as one request. */
const REQUEST_FRAMES = 20;
/** The day's count is written to storage once this many frames were counted since the last write. */
const FLUSH_FRAMES = 2000;
/** How long a pairing waits to be claimed. */
const PAIRING_TTL_MS = 24 * 60 * 60 * 1000;
/** Pairings waiting to be claimed, at most; the oldest makes way. */
const MAX_UNCLAIMED = 8;
/** Removed pairings remembered, so a later socket for one is closed with 4403 rather than answered 404. */
const REMOVED_KEPT = 256;
/** Sockets of a pairing waiting to be proved, at most; the next closes the oldest. */
const MAX_WAITING = 4;
/** A text frame before joining longer than this is not a hello. */
const MAX_HELLO = 512;
/** Frames a socket may send at once, and per second after that, before it is closed as a flood (4429). */
const BURST_FRAMES = 2048;
const FRAMES_PER_SECOND = 512;
/** A "peer is not here" for frames dropped is said at most this often to one socket. */
const ABSENT_NOTICE_MS = 1000;
/** A computer's request may be this far from the relay's time. */
const CLOCK_SKEW_MS = 5 * 60 * 1000;
/** The largest request body read. */
const MAX_BODY = 16 * 1024;
/** Names are cut to this many characters. */
const MAX_NAME = 60;

const CLOSE = { notProved: 4401, removed: 4403, paused: 4408, elsewhere: 4409, tooLong: 4413, limit: 4429, policy: 1008 };

/**
 * A pairing id is 16 bytes (`ID_RANDOM` at random + `ID_MARK` HMAC bytes), or 8 bytes when `short: true`
 * (`SHORT_ID_RANDOM` + `SHORT_ID_MARK`) for 16-word pairing phrases. The Worker tells by the mark that the
 * relay made an id, so a made-up one never reaches the object.
 */
const ID_RANDOM = 10;
const ID_MARK = 6;
const SHORT_ID_RANDOM = 4;
const SHORT_ID_MARK = 4;
/** A pairing id: 16 bytes (22 base64url chars) or 8 bytes (11 base64url chars), canonical unpadded form. */
const PAIRING_ID_RE = /^(?:[A-Za-z0-9_-]{21}[AQgw]|[A-Za-z0-9_-]{10}[AEIMQUYcgkosw048])$/;
// ASCII and C1 controls, line and paragraph separators, and invisible format characters.
const CONTROL_RE = /[\u0000-\u001f\u007f-\u009f\u200b-\u200d\u2028\u2029\u2060-\u2065\u206a-\u206f\ufeff]/g;

const encoder = new TextEncoder();

// ---------------------------------------------------------------------------------------------------------------------
// The Worker

/** An answer the Worker gives at once, thrown from wherever it is found. */
class Refusal extends Error {
  /**
   * @param {number} status
   * @param {string} code
   * @param {string} message
   * @param {Record<string, unknown>} [extra] Fields beside `error`.
   */
  constructor(status, code, message, extra) {
    super(message);
    this.status = status;
    this.code = code;
    this.extra = extra;
  }
}

/** @type {ExportedHandler<Env>} */
export default {
  async fetch(request, env) {
    try {
      return await route(request, env);
    } catch (e) {
      if (e instanceof Refusal) return errorResponse(e.status, e.code, e.message, e.extra);
      return errorResponse(500, "internal", "Something went wrong.");
    }
  },
};

/**
 * @param {Request} request
 * @param {Env} env
 * @returns {Promise<Response>}
 */
async function route(request, env) {
  const owners = ownersOf(env);
  if (owners.length === 0) return errorResponse(503, "unavailable", "This relay has no computer's key in OWNER.");
  const url = new URL(request.url);
  const path = url.pathname;
  const method = request.method;

  const shown = /^\/([0-9]{4}-[0-9]{4}-[0-9]{4})$/.exec(path);
  if (shown && method === "GET") return page(owners, shown[1]);

  const room = /^\/v1\/rooms\/([^/]+)$/.exec(path);
  if (room && method === "GET") return openRoom(request, env, owners, room[1], url.searchParams.get("role"));

  if (path === "/api/relay" && method === "GET") {
    await signed(request, url, owners);
    return answer(await relay(env).about());
  }
  if (path === "/api/pairings" && method === "GET") {
    const { key } = await signed(request, url, owners);
    return answer(await relay(env).listPairings(key));
  }
  if (path === "/api/pairings" && method === "POST") {
    const { key, body } = await signed(request, url, owners);
    const json = parseJson(body);
    const claimHash = fromBase64url(json.claimHash, 32);
    if (!claimHash) throw new Refusal(400, "invalid", "claimHash must be 32 bytes in base64url.");
    return answer(await relay(env).createPairing(key, base64url(claimHash), json.short === true));
  }
  const one = /^\/api\/pairings\/([^/]+)$/.exec(path);
  if (one && method === "DELETE") {
    const { key } = await signed(request, url, owners);
    if (!PAIRING_ID_RE.test(one[1])) return errorResponse(404, "not_found", "No such pairing.");
    return answer(await relay(env).removePairing(key, one[1]));
  }
  const claim = /^\/api\/pairings\/([^/]+)\/claim$/.exec(path);
  if (claim && method === "POST") {
    const refused = "This pairing code is not valid. Show a new code on your computer.";
    if (!PAIRING_ID_RE.test(claim[1]) || !(await ours(env, claim[1]))) return errorResponse(404, "not_found", refused);
    const json = parseJson(await readBody(request));
    const secret = fromBase64url(json.claim, 32);
    if (!secret) return errorResponse(404, "not_found", refused);
    const publicKey = fromBase64url(json.publicKey, 32);
    if (!publicKey) throw new Refusal(400, "invalid", "publicKey must be 32 bytes in base64url.");
    const name = deviceName(json.name);
    const claimHash = base64url(new Uint8Array(await crypto.subtle.digest("SHA-256", secret)));
    return answer(await relay(env).claimPairing(owners, claim[1], claimHash, base64url(publicKey), name));
  }
  return errorResponse(404, "not_found", "Not found.");
}

/** @param {Env} env */
function relay(env) {
  return env.RELAY.getByName("relay");
}

/**
 * The relay's mark key, asked of the object once for each isolate and kept.
 * @type {Promise<CryptoKey> | null}
 */
let markKey = null;

/**
 * Whether the relay made this pairing id: its mark holds.
 * @param {Env} env
 * @param {string} id
 */
async function ours(env, id) {
  const raw = fromBase64url(id, ID_RANDOM + ID_MARK) ?? fromBase64url(id, SHORT_ID_RANDOM + SHORT_ID_MARK);
  if (!raw) return false;
  const [randLen, markLen] = raw.length === ID_RANDOM + ID_MARK ? [ID_RANDOM, ID_MARK] : [SHORT_ID_RANDOM, SHORT_ID_MARK];
  markKey ??= relay(env)
    .markKey()
    .then(importMarkKey);
  let key;
  try {
    key = await markKey;
  } catch (e) {
    // Asked again next time.
    markKey = null;
    throw e;
  }
  const mark = await markOf(key, raw.subarray(0, randLen), markLen);
  let diff = 0;
  for (let i = 0; i < markLen; i++) diff |= mark[i] ^ raw[randLen + i];
  return diff === 0;
}

/** @type {{ text: string | undefined, keys: string[] } | null} */
let ownersRead = null;

/**
 * The keys in `OWNER` that read as Ed25519 public keys, in their one spelling.
 * @param {Env} env
 * @returns {string[]}
 */
function ownersOf(env) {
  if (ownersRead && ownersRead.text === env.OWNER) return ownersRead.keys;
  /** @type {string[]} */
  const keys = [];
  for (const part of (env.OWNER ?? "").split(/[\s,]+/)) {
    if (fromBase64url(part, 32) && !keys.includes(part)) keys.push(part);
  }
  ownersRead = { text: env.OWNER, keys };
  return keys;
}

/**
 * Checks a computer's signature (docs/remote.md "What a computer asks of it"): the key it signed with, and the body.
 * @param {Request} request
 * @param {URL} url
 * @param {string[]} owners
 * @returns {Promise<{ key: string, body: Uint8Array }>}
 */
async function signed(request, url, owners) {
  const header = request.headers.get("authorization") ?? "";
  const m = /^Umbratic ([A-Za-z0-9_-]{43})\.([0-9]{1,16})\.([A-Za-z0-9_-]{86})$/.exec(header);
  const unauthorized = () => new Refusal(401, "unauthorized", "This relay does not answer to this computer.");
  // Not a computer of Umbratic's asking: to anyone else there is nothing here.
  if (!m) throw new Refusal(404, "not_found", "Not found.");
  if (!owners.includes(m[1])) throw unauthorized();
  const [, key, time, signature] = m;
  const body = await readBody(request);
  const bodyHash = base64url(new Uint8Array(await crypto.subtle.digest("SHA-256", body)));
  const text = `umbratic-relay-api-v1\n${request.method}\n${url.pathname}${url.search}\n${time}\n${bodyHash}`;
  if (!(await verify(key, signature, text))) throw unauthorized();
  // Checked after the signature, so only a computer it answers to learns the relay's time.
  const now = Date.now();
  if (Math.abs(now - Number(time)) > CLOCK_SKEW_MS) {
    throw new Refusal(401, "clock", "This computer's clock is more than five minutes from the relay's.", { now });
  }
  return { key, body };
}

/**
 * GET /v1/rooms/:id?role=desktop|phone: passed to the object as a new request, so nothing the caller sent reaches it
 * but the upgrade.
 * @param {Request} request
 * @param {Env} env
 * @param {string[]} owners
 * @param {string} id
 * @param {string | null} role
 */
async function openRoom(request, env, owners, id, role) {
  if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") return errorResponse(404, "not_found", "Not found.");
  if ((role !== "desktop" && role !== "phone") || !PAIRING_ID_RE.test(id)) return errorResponse(404, "not_found", "Not found.");
  if (!(await ours(env, id))) return errorResponse(404, "not_found", "Not found.");
  return relay(env).fetch(
    new Request(`https://relay.internal/rooms/${id}?role=${role}`, { headers: { upgrade: "websocket", "x-owners": owners.join(",") } }),
  );
}

/**
 * The page (docs/remote.md "The page"), at the code of a computer the relay answers to: the words "Umbratic relay" and
 * that code. At any other code there is nothing.
 * @param {string[]} owners
 * @param {string} asked
 */
async function page(owners, asked) {
  const codes = (await Promise.all(owners.map(code))).filter((c) => sameText(c, asked));
  if (codes.length === 0) return errorResponse(404, "not_found", "Not found.");
  const body =
    `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width">` +
    `<title>Umbratic relay</title><style>body{font:16px/1.5 system-ui,sans-serif;margin:4em auto;max-width:30em;padding:0 1em}` +
    `p{font-variant-numeric:tabular-nums;letter-spacing:.05em}</style></head><body><h1>Umbratic relay</h1>` +
    codes.map((c) => `<p>${c}</p>`).join("") +
    `</body></html>`;
  return new Response(body, {
    headers: {
      "Content-Type": "text/html; charset=utf-8",
      "Cache-Control": "no-store",
      "X-Robots-Tag": "noindex, nofollow",
      "Referrer-Policy": "no-referrer",
      "X-Content-Type-Options": "nosniff",
      "X-Frame-Options": "DENY",
      "Content-Security-Policy": "default-src 'none'; style-src 'unsafe-inline'",
    },
  });
}

/**
 * A computer's code (docs/remote.md "Keys"): the first five bytes of SHA-256("umbratic relay code\n" ‖ key) as a
 * big-endian number, modulo 10^12, as twelve digits written 0000-0000-0000.
 * @param {string} key base64url
 */
async function code(key) {
  const raw = /** @type {Uint8Array} */ (fromBase64url(key, 32));
  const prefix = encoder.encode("umbratic relay code\n");
  const input = new Uint8Array(prefix.length + raw.length);
  input.set(prefix);
  input.set(raw, prefix.length);
  const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", input));
  // Five bytes are at most 2^40, which a number holds exactly.
  let n = 0;
  for (let i = 0; i < 5; i++) n = n * 256 + hash[i];
  const digits = String(n % 1e12).padStart(12, "0");
  return `${digits.slice(0, 4)}-${digits.slice(4, 8)}-${digits.slice(8)}`;
}

/** @param {Answer} a */
function answer(a) {
  return json(a.body, a.status);
}

/**
 * @param {unknown} data
 * @param {number} [status]
 */
function json(data, status = 200) {
  return new Response(JSON.stringify(data), {
    status,
    headers: { "Content-Type": "application/json; charset=utf-8", "Cache-Control": "no-store", "X-Content-Type-Options": "nosniff" },
  });
}

/**
 * @param {number} status
 * @param {string} code
 * @param {string} message
 * @param {Record<string, unknown>} [extra]
 */
function errorResponse(status, code, message, extra) {
  return json({ error: { code, message }, ...extra }, status);
}

/**
 * At most MAX_BODY bytes of a request's body; a longer one is refused without reading it all.
 * @param {Request} request
 * @returns {Promise<Uint8Array>}
 */
async function readBody(request) {
  const tooLarge = () => new Refusal(413, "too_large", "The request's body is too large.");
  if (Number(request.headers.get("content-length") ?? 0) > MAX_BODY) throw tooLarge();
  if (!request.body) return new Uint8Array(0);
  const reader = request.body.getReader();
  /** @type {Uint8Array[]} */
  const chunks = [];
  let total = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    total += value.byteLength;
    if (total > MAX_BODY) {
      await reader.cancel().catch(() => {});
      throw tooLarge();
    }
    chunks.push(value);
  }
  const out = new Uint8Array(total);
  let at = 0;
  for (const c of chunks) {
    out.set(c, at);
    at += c.byteLength;
  }
  return out;
}

/**
 * A JSON object from a body.
 * @param {Uint8Array} body
 * @returns {Record<string, unknown>}
 */
function parseJson(body) {
  let v;
  try {
    v = JSON.parse(new TextDecoder().decode(body));
  } catch {
    throw new Refusal(400, "invalid", "Expected a JSON object.");
  }
  if (typeof v !== "object" || v === null || Array.isArray(v)) throw new Refusal(400, "invalid", "Expected a JSON object.");
  return v;
}

/**
 * A device's name: plain text on one line, cut to MAX_NAME characters.
 * @param {unknown} v
 */
function deviceName(v) {
  if (typeof v !== "string") throw new Refusal(400, "invalid", "name must be text.");
  const s = [...v.replace(CONTROL_RE, " ").replace(/\s+/g, " ").trim()].slice(0, MAX_NAME).join("").trim();
  if (s.length === 0) throw new Refusal(400, "invalid", "name must not be empty.");
  return s;
}

// ---------------------------------------------------------------------------------------------------------------------
// The Durable Object

/** @extends {DurableObject<Env>} */
export class Relay extends DurableObject {
  /**
   * @param {DurableObjectState} ctx
   * @param {Env} env
   */
  constructor(ctx, env) {
    super(ctx, env);
    // `ping` is answered by the runtime without waking the object.
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
    /**
     * The day's count as storage last kept it.
     * @type {{ day: number, frames: number }}
     */
    this.stored = ctx.storage.kv.get("frames") ?? { day: 0, frames: 0 };
    /** The UTC day counted, and its frames so far: what storage kept, and what the sockets still here counted since. */
    this.day = this.stored.day;
    this.frames = this.stored.frames;
    for (const ws of ctx.getWebSockets()) {
      const att = /** @type {Att | null} */ (ws.deserializeAttachment());
      if (att) this.frames += att.n;
    }
    /** A socket closed during this event: the count is written before it ends. */
    this.closedOne = false;
    /** The day whose limit already closed every phone. */
    this.closedPhonesDay = -1;
    /**
     * Each socket's flood count, in memory only: hibernation comes after seconds of quiet, which refill it anyway.
     * @type {WeakMap<WebSocket, { tokens: number, at: number }>}
     */
    this.buckets = new WeakMap();
    /** @type {WeakMap<WebSocket, number>} */
    this.absentToldAt = new WeakMap();
  }

  /** The time. The one place the object reads the clock, so a local test can move it (test-entry.js). */
  now() {
    return Date.now();
  }

  // -------------------------------------------------------------------------------------------------------------------
  // What a computer asks, and a phone's claim. The Worker has checked the computer's signature and passes its key.

  /**
   * GET /api/relay
   * @returns {Answer}
   */
  about() {
    this.request(this.now());
    return { status: 200, body: { version: VERSION, limits: LIMITS, frames: this.frames } };
  }

  /**
   * POST /api/pairings
   * @param {string} owner
   * @param {string} claimHash
   * @param {boolean} [short]
   * @returns {Promise<Answer>}
   */
  async createPairing(owner, claimHash, short = false) {
    const now = this.now();
    this.request(now);
    const all = this.pairings();
    if (all.filter(([, p]) => p.owner === owner && p.phoneKey !== null).length >= LIMITS.maxPhones) return tooManyPhones();
    const waiting = all.filter(([, p]) => p.phoneKey === null).sort((a, b) => a[1].createdAt - b[1].createdAt);
    for (const [id] of waiting.slice(0, Math.max(0, waiting.length - MAX_UNCLAIMED + 1))) this.remove(id, all);
    const [randLen, markLen] = short ? [SHORT_ID_RANDOM, SHORT_ID_MARK] : [ID_RANDOM, ID_MARK];
    const raw = crypto.getRandomValues(new Uint8Array(randLen + markLen));
    raw.set(await markOf(await importMarkKey(this.mark()), raw.subarray(0, randLen), markLen), randLen);
    const pairingId = base64url(raw);
    /** @type {Pairing} */
    const pairing = { owner, claimHash, createdAt: now, expiresAt: now + PAIRING_TTL_MS, phoneKey: null, phoneName: null, pairedAt: null };
    this.ctx.storage.kv.put(`pairing:${pairingId}`, pairing);
    this.settle();
    return { status: 200, body: { pairingId, expiresAt: pairing.expiresAt } };
  }

  /**
   * GET /api/pairings: the claimed pairings of this computer.
   * @param {string} owner
   * @returns {Answer}
   */
  listPairings(owner) {
    this.request(this.now());
    const pairings = this.pairings()
      .filter(([, p]) => p.owner === owner && p.phoneKey !== null)
      .map(([pairingId, p]) => ({ pairingId, phoneName: p.phoneName, pairedAt: p.pairedAt }));
    return { status: 200, body: { pairings } };
  }

  /**
   * DELETE /api/pairings/:id: both ends are cut off at once. Asked again for one this computer removed, it is `{}` again.
   * @param {string} owner
   * @param {string} id
   * @returns {Answer}
   */
  removePairing(owner, id) {
    this.request(this.now());
    /** @type {Pairing | undefined} */
    const pairing = this.ctx.storage.kv.get(`pairing:${id}`);
    if (pairing?.owner === owner) {
      this.remove(id);
    } else if (pairing || !this.removedList().some((r) => r.id === id && r.owner === owner)) {
      return { status: 404, body: { error: { code: "not_found", message: "No such pairing." } } };
    }
    this.settle();
    return { status: 200, body: {} };
  }

  /**
   * POST /api/pairings/:id/claim, by a phone, unsigned: the claim proves it read the QR. Why one is refused is told only
   * to the holder of the right claim, so a wrong one learns nothing of the pairing.
   * @param {string[]} owners
   * @param {string} id
   * @param {string} claimHash
   * @param {string} phoneKey
   * @param {string} name
   * @returns {Answer}
   */
  claimPairing(owners, id, claimHash, phoneKey, name) {
    const now = this.now();
    this.request(now);
    /** @type {Pairing | undefined} */
    const pairing = this.ctx.storage.kv.get(`pairing:${id}`);
    if (!pairing || !owners.includes(pairing.owner) || !sameText(pairing.claimHash, claimHash)) {
      return refusal(404, "not_found", "This pairing code is not valid. Show a new code on your computer.");
    }
    if (pairing.phoneKey === phoneKey) return { status: 200, body: {} };
    if (pairing.phoneKey !== null) return refusal(409, "taken", "Another phone already used this pairing code.");
    if (now >= pairing.expiresAt) return refusal(410, "expired", "This pairing code has expired. Show a new code on your computer.");
    const phones = this.pairings().filter(([, p]) => p.owner === pairing.owner && p.phoneKey !== null).length;
    if (phones >= LIMITS.maxPhones) return tooManyPhones();
    this.ctx.storage.kv.put(`pairing:${id}`, { ...pairing, phoneKey, phoneName: name, pairedAt: now });
    return { status: 200, body: {} };
  }

  /**
   * The mark key: 32 bytes of the relay's own, made the first time they are needed. They open nothing and speak for
   * no one: they only let the Worker tell the pairing ids the relay made from made-up ones.
   * @returns {Uint8Array}
   */
  mark() {
    /** @type {ArrayBuffer | undefined} */
    const kept = this.ctx.storage.kv.get("mark");
    if (kept) return new Uint8Array(kept);
    const made = crypto.getRandomValues(new Uint8Array(32));
    this.ctx.storage.kv.put("mark", made.buffer);
    return made;
  }

  /**
   * The mark key, for the Worker, which asks once for each isolate.
   * @returns {Uint8Array}
   */
  markKey() {
    this.request(this.now());
    return this.mark();
  }

  /** @returns {[string, Pairing][]} */
  pairings() {
    /** @type {[string, Pairing][]} */
    const out = [];
    for (const [k, p] of this.ctx.storage.kv.list({ prefix: "pairing:" })) out.push([k.slice(8), /** @type {Pairing} */ (p)]);
    return out;
  }

  /** @returns {{ id: string, owner: string }[]} */
  removedList() {
    return this.ctx.storage.kv.get("removed") ?? [];
  }

  /**
   * Removes a pairing: its sockets close with 4403, and a later one for it is closed the same way while it is remembered.
   * @param {string} id
   * @param {[string, Pairing][]} [known] The pairings already read, to save a read.
   */
  remove(id, known) {
    const pairing = known?.find(([k]) => k === id)?.[1] ?? this.ctx.storage.kv.get(`pairing:${id}`);
    if (!pairing) return;
    this.ctx.storage.kv.delete(`pairing:${id}`);
    const removed = this.removedList().filter((r) => r.id !== id);
    removed.push({ id, owner: pairing.owner });
    this.ctx.storage.kv.put("removed", removed.slice(-REMOVED_KEPT));
    for (const s of this.sockets(id)) this.close(s, CLOSE.removed, "", false);
  }

  // -------------------------------------------------------------------------------------------------------------------
  // Sockets

  /**
   * A device's socket, from the Worker, which checked the role and the id's form.
   * @param {Request} request
   */
  async fetch(request) {
    const url = new URL(request.url);
    const id = url.pathname.slice("/rooms/".length);
    const role = /** @type {Role} */ (url.searchParams.get("role"));
    const owners = (request.headers.get("x-owners") ?? "").split(",");
    const now = this.now();
    this.roll(now);
    /** @type {Pairing | undefined} */
    const pairing = this.ctx.storage.kv.get(`pairing:${id}`);
    if (!pairing || !owners.includes(pairing.owner)) {
      if (!pairing && this.removedList().some((r) => r.id === id)) {
        this.request(now);
        return refuseSocket(CLOSE.removed);
      }
      this.request(now);
      return json({ error: { code: "not_found", message: "Not found." } }, 404);
    }
    if (role === "phone" && pairing.phoneKey === null) {
      // No phone claimed it yet: there is no key a phone could prove.
      this.request(now);
      return refuseSocket(CLOSE.notProved);
    }
    const waiting = this.sockets(id)
      .filter((s) => !s.att.proved && !s.att.gone && s.ws.readyState === WebSocket.OPEN)
      .sort((a, b) => a.att.at - b.att.at);
    const pair = new WebSocketPair();
    const [client, server] = [pair[0], pair[1]];
    const nonce = base64url(crypto.getRandomValues(new Uint8Array(32)));
    this.ctx.acceptWebSocket(server, [id]);
    // The request is counted on the new socket, written with the rest of its frames.
    this.frames += REQUEST_FRAMES;
    /** @type {Att} */
    const att = { id, role, nonce, proved: false, gone: false, at: now, n: REQUEST_FRAMES, phoneAt: now, told: 0 };
    server.serializeAttachment(att);
    server.send(JSON.stringify({ type: "challenge", nonce }));
    for (const s of waiting.slice(0, Math.max(0, waiting.length - MAX_WAITING + 1))) this.close(s, CLOSE.notProved);
    this.overLimit();
    this.settle();
    return new Response(null, { status: 101, webSocket: client });
  }

  /**
   * @param {WebSocket} ws
   * @param {string | ArrayBuffer} message
   */
  async webSocketMessage(ws, message) {
    const now = this.now();
    this.roll(now);
    const att = /** @type {Att} */ (ws.deserializeAttachment());
    // Every frame is counted, whatever becomes of it: Cloudflare counts it.
    att.n += 1;
    this.frames += 1;
    ws.serializeAttachment(att);
    const self = { ws, att };
    if (!att.gone) {
      if (!att.proved) {
        await this.hello(self, message, now);
        return;
      }
      this.frame(self, message, now);
    }
    this.overLimit(self);
    this.settle();
  }

  /**
   * @param {WebSocket} ws
   * @param {number} code
   */
  async webSocketClose(ws, code) {
    try {
      ws.close(code === 1005 || code === 1006 ? 1000 : code, "");
    } catch {
      // Already closed.
    }
    this.left(ws);
  }

  /** @param {WebSocket} ws */
  async webSocketError(ws) {
    this.left(ws);
  }

  /**
   * A socket went away: if it was joined its peer hears it, and the count is written, since its own part of it goes
   * with it.
   * @param {WebSocket} ws
   */
  left(ws) {
    const att = /** @type {Att | null} */ (ws.deserializeAttachment());
    if (att && !att.gone) {
      att.gone = true;
      ws.serializeAttachment(att);
      if (att.proved) this.tellPeerGone(att);
    }
    this.closedOne = true;
    this.settle();
  }

  // -------------------------------------------------------------------------------------------------------------------
  // Joining

  /**
   * @param {Sock} self
   * @param {string | ArrayBuffer} message
   * @param {number} now
   */
  async hello({ ws, att }, message, now) {
    const nonce = att.nonce;
    // The nonce is spent whatever the answer: a socket gets one try.
    att.nonce = null;
    ws.serializeAttachment(att);
    let signature = null;
    if (typeof message === "string" && message.length <= MAX_HELLO && nonce !== null) {
      try {
        const hello = JSON.parse(message);
        if (hello?.type === "hello" && typeof hello.signature === "string") signature = hello.signature;
      } catch {
        // Not a hello.
      }
    }
    /** @type {Pairing | undefined} */
    const pairing = this.ctx.storage.kv.get(`pairing:${att.id}`);
    const key = att.role === "desktop" ? pairing?.owner : pairing?.phoneKey;
    const ok = signature !== null && key && (await verify(key, signature, `umbratic-relay-v1\n${att.id}\n${att.role}\n${nonce}`));
    // Read again after the wait: the socket may have been replaced, closed or counted meanwhile.
    const fresh = /** @type {Att} */ (ws.deserializeAttachment());
    const self = { ws, att: fresh };
    if (fresh.gone) return this.settle();
    if (!ok) {
      this.close(self, CLOSE.notProved);
      return this.settle();
    }
    if (!this.ctx.storage.kv.get(`pairing:${att.id}`)) {
      this.close(self, CLOSE.removed);
      return this.settle();
    }
    if (att.role === "phone" && this.frames >= LIMITS.dailyFrames) {
      this.close(self, CLOSE.limit, JSON.stringify({ until: (this.day + 1) * DAY_MS }));
      return this.settle();
    }
    // A device that joins again takes the place of its earlier socket.
    for (const s of this.sockets(att.id)) {
      if (s.ws !== ws && s.att.proved && !s.att.gone && s.att.role === att.role) this.close(s, CLOSE.elsewhere, "", false);
    }
    fresh.proved = true;
    fresh.phoneAt = now;
    fresh.told = 0;
    ws.serializeAttachment(fresh);
    const peer = this.joined(att.id, other(att.role));
    ws.send(
      JSON.stringify({ type: "joined", peer: peer !== null, limits: LIMITS, framesLeft: Math.max(0, LIMITS.dailyFrames - this.frames) }),
    );
    if (peer) {
      send(peer.ws, JSON.stringify({ type: "peer", here: true }));
      const desktop = att.role === "desktop" ? self : peer;
      const phone = att.role === "phone" ? self : peer;
      this.pace(desktop, phone, now);
    }
    this.overLimit(self);
    this.settle();
  }

  // -------------------------------------------------------------------------------------------------------------------
  // Frames: kept cheap, with no wait and no storage read, for the CPU time of one event on the free plan.

  /**
   * @param {Sock} self
   * @param {string | ArrayBuffer} data
   * @param {number} now
   */
  frame(self, data, now) {
    const { ws, att } = self;
    if (typeof data === "string") {
      // After joining, the only text a device sends is `ping`, which never reaches here.
      this.close(self, CLOSE.policy);
      return;
    }
    if (data.byteLength > LIMITS.maxFrameBytes) {
      this.close(self, CLOSE.tooLong);
      return;
    }
    if (!this.take(ws, now)) {
      this.close(self, CLOSE.limit);
      return;
    }
    const peer = this.joined(att.id, other(att.role));
    if (!peer) {
      const told = this.absentToldAt.get(ws) ?? -Infinity;
      if (now - told >= ABSENT_NOTICE_MS) {
        this.absentToldAt.set(ws, now);
        send(ws, JSON.stringify({ type: "peer", here: false }));
      }
      return;
    }
    if (att.role === "phone") {
      att.phoneAt = now;
      ws.serializeAttachment(att);
      send(peer.ws, data);
      this.pace(peer, self, now);
      return;
    }
    if (now - peer.att.phoneAt >= LIMITS.pauseAfterSeconds * 1000) {
      // The phone has been idle too long: it is paused, and joins again when touched. The frame goes nowhere.
      this.close(peer, CLOSE.paused);
      return;
    }
    send(peer.ws, data);
    this.pace(self, peer, now);
  }

  /**
   * Tells the computer its pace, if that is not what it was last told: the day's pace by the frames counted, or the
   * idle pace once the phone has sent nothing for a while, whichever is slower.
   * @param {Sock} desktop
   * @param {Sock} phone
   * @param {number} now
   */
  pace(desktop, phone, now) {
    const f = this.frames;
    /** @type {number} */
    let everyMs = f < LIMITS.fastFrames ? LIMITS.fastEveryMs : f < LIMITS.slowFrames ? LIMITS.slowEveryMs : LIMITS.lastEveryMs;
    if (now - phone.att.phoneAt >= LIMITS.idleAfterSeconds * 1000) everyMs = Math.max(everyMs, LIMITS.idleEveryMs);
    if (desktop.att.told === everyMs) return;
    desktop.att.told = everyMs;
    desktop.ws.serializeAttachment(desktop.att);
    send(desktop.ws, JSON.stringify({ type: "pace", everyMs }));
  }

  /**
   * One frame from the flood count of `ws`; false when it has none left.
   * @param {WebSocket} ws
   * @param {number} now
   */
  take(ws, now) {
    const b = this.buckets.get(ws) ?? { tokens: BURST_FRAMES, at: now };
    b.tokens = Math.min(BURST_FRAMES, b.tokens + ((now - b.at) / 1000) * FRAMES_PER_SECOND);
    b.at = now;
    this.buckets.set(ws, b);
    if (b.tokens < 1) return false;
    b.tokens -= 1;
    return true;
  }

  // -------------------------------------------------------------------------------------------------------------------
  // The day's count

  /**
   * A request that reached the object, counted as REQUEST_FRAMES and written down at once: it has no socket to keep it.
   * @param {number} now
   */
  request(now) {
    this.roll(now);
    this.frames += REQUEST_FRAMES;
    this.overLimit();
    this.flush();
  }

  /**
   * A new UTC day begins the count again.
   * @param {number} now
   */
  roll(now) {
    const day = Math.floor(now / DAY_MS);
    if (day === this.day) return;
    this.day = day;
    this.frames = 0;
    this.stored = { day, frames: 0 };
    this.ctx.storage.kv.put("frames", this.stored);
    this.zeroSockets();
  }

  /**
   * At the day's limit every phone's socket closes with 4429 and when the day ends; the computers stay.
   * @param {Sock} [self] The socket of this event, whose attachment is already in hand.
   */
  overLimit(self) {
    if (this.frames < LIMITS.dailyFrames || this.closedPhonesDay === this.day) return;
    this.closedPhonesDay = this.day;
    const reason = JSON.stringify({ until: (this.day + 1) * DAY_MS });
    for (const s of this.sockets()) {
      const sock = self && s.ws === self.ws ? self : s;
      if (sock.att.role === "phone" && sock.att.proved && !sock.att.gone) this.close(sock, CLOSE.limit, reason);
    }
  }

  /** Ends an event: the count is written when a socket closed, or once FLUSH_FRAMES were counted since the last write. */
  settle() {
    if (this.closedOne || this.frames - this.stored.frames >= FLUSH_FRAMES) this.flush();
    this.closedOne = false;
  }

  /** Writes the day's count, and clears what each socket kept of it, which is now in storage. */
  flush() {
    if (this.stored.day === this.day && this.stored.frames === this.frames) return;
    this.stored = { day: this.day, frames: this.frames };
    this.ctx.storage.kv.put("frames", this.stored);
    this.zeroSockets();
  }

  zeroSockets() {
    for (const { ws, att } of this.sockets()) {
      if (att.n === 0) continue;
      att.n = 0;
      ws.serializeAttachment(att);
    }
  }

  // -------------------------------------------------------------------------------------------------------------------
  // Sockets

  /**
   * The sockets of one pairing, or of all.
   * @param {string} [id]
   * @returns {Sock[]}
   */
  sockets(id) {
    return this.ctx.getWebSockets(id).map((ws) => ({ ws, att: /** @type {Att} */ (ws.deserializeAttachment()) }));
  }

  /**
   * The proved, open socket of `role` in a pairing, if it is here.
   * @param {string} id
   * @param {Role} role
   * @returns {Sock | null}
   */
  joined(id, role) {
    return this.sockets(id).find((s) => s.att.proved && !s.att.gone && s.att.role === role && s.ws.readyState === WebSocket.OPEN) ?? null;
  }

  /**
   * Closes a socket with `code`. When it was joined, its peer hears it left, unless `tellPeer` is false: a socket replaced
   * by its own device, or every socket of a removed pairing.
   * @param {Sock} s
   * @param {number} code
   * @param {string} [reason]
   * @param {boolean} [tellPeer]
   */
  close({ ws, att }, code, reason = "", tellPeer = true) {
    const wasJoined = att.proved && !att.gone;
    att.gone = true;
    ws.serializeAttachment(att);
    try {
      ws.close(code, reason);
    } catch {
      // Already closed.
    }
    this.closedOne = true;
    if (wasJoined && tellPeer) this.tellPeerGone(att);
  }

  /** @param {Att} att */
  tellPeerGone(att) {
    const peer = this.joined(att.id, other(att.role));
    if (peer) send(peer.ws, JSON.stringify({ type: "peer", here: false }));
  }
}

// ---------------------------------------------------------------------------------------------------------------------
// Helpers

/** @param {Role} role @returns {Role} */
function other(role) {
  return role === "phone" ? "desktop" : "phone";
}

/**
 * @param {WebSocket} ws
 * @param {string | ArrayBuffer} data
 */
function send(ws, data) {
  try {
    ws.send(data);
  } catch {
    // It is closing.
  }
}

/**
 * A WebSocket accepted and closed at once with `code`, kept by no room.
 * @param {number} code
 */
function refuseSocket(code) {
  const pair = new WebSocketPair();
  pair[1].accept();
  pair[1].close(code, "");
  return new Response(null, { status: 101, webSocket: pair[0] });
}

/**
 * @param {number} status
 * @param {string} code
 * @param {string} message
 * @returns {Answer}
 */
function refusal(status, code, message) {
  return { status, body: { error: { code, message } } };
}

function tooManyPhones() {
  return refusal(409, "too_many_phones", `A computer can have at most ${LIMITS.maxPhones} phones. Remove one to pair another.`);
}

/** @param {Uint8Array} raw */
function importMarkKey(raw) {
  return crypto.subtle.importKey("raw", raw, { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
}

/**
 * The mark of a pairing id's random bytes: the first `length` bytes of their HMAC-SHA256.
 * @param {CryptoKey} key
 * @param {Uint8Array} random
 * @param {number} [length]
 */
async function markOf(key, random, length = ID_MARK) {
  return new Uint8Array(await crypto.subtle.sign("HMAC", key, random)).subarray(0, length);
}

/**
 * Whether two strings are the same, taking as long whatever they hold.
 * @param {string} a
 * @param {string} b
 */
function sameText(a, b) {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
}

/**
 * Whether `signature` (base64url) is the Ed25519 signature of `text` by `key` (base64url).
 * @param {string} key
 * @param {string} signature
 * @param {string} text
 */
async function verify(key, signature, text) {
  const raw = fromBase64url(key, 32);
  const sig = fromBase64url(signature, 64);
  if (!raw || !sig) return false;
  try {
    const k = await crypto.subtle.importKey("raw", raw, { name: "Ed25519" }, false, ["verify"]);
    return await crypto.subtle.verify({ name: "Ed25519" }, k, sig, encoder.encode(text));
  } catch {
    return false;
  }
}

/** @param {Uint8Array} bytes */
function base64url(bytes) {
  let s = "";
  for (const b of bytes) s += String.fromCharCode(b);
  return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

/**
 * The bytes of unpadded base64url text of exactly `length` bytes, in its one spelling, or null for anything else.
 * @param {unknown} text
 * @param {number} length
 * @returns {Uint8Array | null}
 */
function fromBase64url(text, length) {
  if (typeof text !== "string" || text.length !== Math.ceil((length * 4) / 3) || !/^[A-Za-z0-9_-]+$/.test(text)) return null;
  let bin;
  try {
    bin = atob(text.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - (text.length % 4)) % 4));
  } catch {
    return null;
  }
  if (bin.length !== length) return null;
  const out = Uint8Array.from(bin, (c) => c.charCodeAt(0));
  // Spare bits in the last character would let one key have several spellings.
  return base64url(out) === text ? out : null;
}
