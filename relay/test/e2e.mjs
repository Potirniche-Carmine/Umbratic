// End-to-end test of the relay against `npm run dev:test` (test/run.mjs starts it): the signed API, the page, pairing,
// and the rooms, as the engine and a phone would use them (docs/remote.md "The relay").
// Usage: BASE_URL=http://127.0.0.1:8799 node test/e2e.mjs
//
// There is one relay, so the tests share it: its clock only moves forward, and its day's count is set where a test
// needs it. The daily limit and the next day come last.
import { createHash, generateKeyPairSync, hkdfSync, randomBytes, sign } from "node:crypto";
import { request as httpRequest } from "node:http";

const BASE = (process.env.BASE_URL || "http://127.0.0.1:8799").replace(/\/$/, "");
const WS = BASE.replace(/^http/, "ws");
const LIMITS = {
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
};
const DAY_MS = 86_400_000;

let passed = 0;
let failed = 0;
function check(name, condition, detail) {
  if (condition) {
    passed++;
    console.log(`PASS  ${name}`);
  } else {
    failed++;
    console.log(`FAIL  ${name}${detail === undefined ? "" : `  (${typeof detail === "string" ? detail : JSON.stringify(detail)})`}`);
  }
  return condition;
}

// ---------------------------------------------------------------------------
// Helpers

const b64u = (bytes) => Buffer.from(bytes).toString("base64url");
const sha256 = (bytes) => createHash("sha256").update(bytes).digest();
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function keyPair() {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  return { publicKey: publicKey.export({ format: "jwk" }).x, privateKey };
}

async function http(method, path, { headers = {}, body } = {}) {
  const res = await fetch(BASE + path, { method, headers, body });
  const text = await res.text();
  let json = null;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    json = null;
  }
  return { status: res.status, headers: res.headers, json, text };
}
const code = (r) => r.json?.error?.code;

// The /test/ routes (src/test-entry.js).
const test = {
  owner: (owner) => http("POST", "/test/owner", { body: JSON.stringify({ owner }) }),
  advance: async (ms) => (await http("POST", "/test/clock", { body: JSON.stringify({ advanceMs: ms }) })).json.now,
  now: async () => (await http("POST", "/test/clock", { body: JSON.stringify({ advanceMs: 0 }) })).json.now,
  frames: (frames) => http("POST", "/test/frames", { body: JSON.stringify({ frames }) }),
  count: async () => (await http("GET", "/test/count")).json,
  requests: async () => (await http("GET", "/test/stats")).json.objectRequests,
};

/** The Authorization header of a computer's request (docs/remote.md "What a computer asks of it"). */
function authorization(computer, method, path, body = "", time = Date.now()) {
  const text = `umbratic-relay-api-v1\n${method}\n${path}\n${time}\n${b64u(sha256(Buffer.from(body, "utf8")))}`;
  return `Umbratic ${computer.publicKey}.${time}.${b64u(sign(null, Buffer.from(text, "utf8"), computer.privateKey))}`;
}

/** A signed request by `computer`. */
async function api(computer, method, path, body) {
  const text = body === undefined ? "" : JSON.stringify(body);
  const headers = { Authorization: authorization(computer, method, path, text) };
  if (body !== undefined) headers["Content-Type"] = "application/json";
  return http(method, path, { headers, body: body === undefined ? undefined : text });
}

/** A pairing made by `computer`, with its claim, taken from a secret as both ends take it. */
async function pairing(computer) {
  const secret = randomBytes(32);
  const claim = Buffer.from(hkdfSync("sha256", secret, Buffer.alloc(0), "umbratic relay claim", 32));
  const r = await api(computer, "POST", "/api/pairings", { claimHash: b64u(sha256(claim)) });
  if (r.status !== 200) throw new Error(`pairing failed: ${r.status} ${r.text}`);
  return { pairingId: r.json.pairingId, expiresAt: r.json.expiresAt, claim: b64u(claim) };
}

function claim(p, phone, name = "Test iPhone") {
  return http("POST", `/api/pairings/${p.pairingId}/claim`, {
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ claim: p.claim, publicKey: phone.publicKey, name }),
  });
}

/** A pairing of `computer`, claimed by a new phone. */
async function paired(computer) {
  const p = await pairing(computer);
  const phone = keyPair();
  const r = await claim(p, phone);
  if (r.status !== 200) throw new Error(`claim failed: ${r.status} ${r.text}`);
  return { phone, p };
}

/** The status a WebSocket upgrade to `path` is answered with, without opening one. */
function upgradeStatus(path) {
  return new Promise((resolve) => {
    const req = httpRequest(BASE + path, {
      headers: { Connection: "Upgrade", Upgrade: "websocket", "Sec-WebSocket-Version": "13", "Sec-WebSocket-Key": randomBytes(16).toString("base64") },
    });
    req.on("response", (res) => {
      res.resume();
      resolve(res.statusCode);
    });
    req.on("upgrade", (res, socket) => {
      socket.destroy();
      resolve(res.statusCode);
    });
    req.on("error", () => resolve(null));
    req.end();
  });
}

/** A WebSocket with its messages in a queue. */
function connect(pairingId, role) {
  const ws = new WebSocket(`${WS}/v1/rooms/${pairingId}?role=${role}`);
  ws.binaryType = "arraybuffer";
  const queue = [];
  const waiters = [];
  const closed = new Promise((resolve) => {
    ws.addEventListener("close", (e) => resolve({ code: e.code, reason: e.reason }));
  });
  ws.addEventListener("message", (e) => {
    const m = typeof e.data === "string" ? { text: e.data, json: tryJson(e.data) } : { bytes: new Uint8Array(e.data) };
    const i = waiters.findIndex((w) => w.pred(m));
    if (i >= 0) waiters.splice(i, 1)[0].resolve(m);
    else queue.push(m);
  });
  /** The next message that `pred` accepts, or null after `ms`. */
  const next = (pred = () => true, ms = 3000) => {
    const i = queue.findIndex(pred);
    if (i >= 0) return Promise.resolve(queue.splice(i, 1)[0]);
    return new Promise((resolve) => {
      const w = { pred, resolve };
      waiters.push(w);
      setTimeout(() => {
        const j = waiters.indexOf(w);
        if (j >= 0) {
          waiters.splice(j, 1);
          resolve(null);
        }
      }, ms);
    });
  };
  const closedWithin = (ms = 3000) => Promise.race([closed, sleep(ms).then(() => null)]);
  return { ws, next, closed, closedWithin, queue };
}
function tryJson(t) {
  try {
    return JSON.parse(t);
  } catch {
    return null;
  }
}
const ofType = (type) => (m) => m.json?.type === type;
const isBytes = (m) => m.bytes !== undefined;

function proof(privateKey, pairingId, role, nonce) {
  return b64u(sign(null, Buffer.from(`umbratic-relay-v1\n${pairingId}\n${role}\n${nonce}`, "utf8"), privateKey));
}

/** Connects and proves `role` with `privateKey`: the socket and the `joined` message (null if refused). */
async function join(pairingId, role, privateKey) {
  const c = connect(pairingId, role);
  const challenge = await c.next(ofType("challenge"));
  if (!challenge) return { c, joined: null };
  c.ws.send(JSON.stringify({ type: "hello", signature: proof(privateKey, pairingId, role, challenge.json.nonce) }));
  const joined = await c.next(ofType("joined"));
  return { c, joined };
}

/** A computer and phone of one pairing, both joined; the computer's first pace taken. */
async function room(computer) {
  const { phone, p } = await paired(computer);
  const d = await join(p.pairingId, "desktop", computer.privateKey);
  const ph = await join(p.pairingId, "phone", phone.privateKey);
  await d.c.next(ofType("peer"));
  const pace = await d.c.next(ofType("pace"));
  return { phone, p, d, ph, pace };
}

async function remove(computer, p) {
  return api(computer, "DELETE", `/api/pairings/${p.pairingId}`);
}

const frame = (n) => new Uint8Array(randomBytes(n));
const same = (a, b) => a && b && a.length === b.length && Buffer.compare(Buffer.from(a), Buffer.from(b)) === 0;

/** A computer's code, as docs/remote.md "Keys" defines it. */
function codeOf(publicKey) {
  const hash = sha256(Buffer.concat([Buffer.from("umbratic relay code\n", "utf8"), Buffer.from(publicKey, "base64url")]));
  const digits = (hash.readUIntBE(0, 5) % 1e12).toString().padStart(12, "0");
  return `${digits.slice(0, 4)}-${digits.slice(4, 8)}-${digits.slice(8)}`;
}

const A = keyPair();
const B = keyPair();
const stranger = keyPair();

// ---------------------------------------------------------------------------
// OWNER

{
  await test.owner("");
  const page = await http("GET", "/");
  const apiCall = await api(A, "GET", "/api/relay");
  const other = await http("GET", "/nothing");
  check("OWNER empty: everything is 503", page.status === 503 && apiCall.status === 503 && other.status === 503 && code(page) === "unavailable", [page.status, apiCall.status, other.status]);
  await test.owner("not-a-key, AAAA");
  check("OWNER with no key that reads: 503", (await http("GET", "/")).status === 503);
  // Spaces and commas both separate keys.
  await test.owner(` ${A.publicKey},  ${B.publicKey}\n`);
  check("OWNER with keys: the relay answers", (await api(A, "GET", "/api/relay")).status === 200);
}

// ---------------------------------------------------------------------------
// The page

{
  const before = await test.requests();
  const codes = [codeOf(A.publicKey), codeOf(B.publicKey)];
  const root = await http("GET", "/");
  check("GET / is 404: the address alone shows nothing", root.status === 404 && code(root) === "not_found", root.status);
  const res = await fetch(`${BASE}/${codes[0]}`);
  const body = await res.text();
  const h = (n) => res.headers.get(n);
  check("GET /<a computer's code> answers the page", res.status === 200 && (h("content-type") ?? "").startsWith("text/html"), res.status);
  check(
    "the page's headers",
    h("cache-control") === "no-store" &&
      h("x-robots-tag") === "noindex, nofollow" &&
      h("referrer-policy") === "no-referrer" &&
      h("x-content-type-options") === "nosniff" &&
      h("x-frame-options") === "DENY" &&
      h("content-security-policy") === "default-src 'none'; style-src 'unsafe-inline'",
    Object.fromEntries(res.headers),
  );
  check("the page says Umbratic relay and that code, and no other computer's", body.includes("Umbratic relay") && body.includes(codes[0]) && !body.includes(codes[1]), [codes, body]);
  check("the other computer's code has its own page", (await (await fetch(`${BASE}/${codes[1]}`)).text()).includes(codes[1]));
  const wrong = codes[0].replace(/[0-9]$/, (d) => String((Number(d) + 1) % 10));
  const none = await http("GET", `/${wrong}`);
  check("a code of no computer here is 404", none.status === 404 && code(none) === "not_found" && !codes.includes(wrong), none.status);
  check("each code is twelve digits as 0000-0000-0000", codes.every((c) => /^[0-9]{4}-[0-9]{4}-[0-9]{4}$/.test(c)));
  check("the page has no script, no form and no link", !/<script|<form|<a[\s>]|<link|href=|src=/i.test(body), body);
  check("the page has no key on it", !body.includes(A.publicKey) && !body.includes(B.publicKey));
  check("the page does not reach the Durable Object", (await test.requests()) === before);
}

// ---------------------------------------------------------------------------
// Anything else is 404, from the Worker

{
  const before = await test.requests();
  const id = b64u(randomBytes(16));
  const answers = await Promise.all([
    http("GET", "/nothing"),
    http("GET", "/"),
    http("POST", "/"),
    http("POST", `/${codeOf(A.publicKey)}`),
    http("GET", "/api"),
    http("POST", "/api/relay"),
    http("PUT", "/api/pairings"),
    http("GET", `/api/pairings/${id}`),
    http("GET", `/api/pairings/${id}/claim`),
    http("GET", "/api/me"),
    http("GET", "/test-not"),
    http("GET", `/v1/rooms/${id}?role=phone`),
  ]);
  check("unknown paths and methods are 404", answers.every((r) => r.status === 404 && code(r) === "not_found"), answers.map((r) => r.status));
  check("a room with another role is 404", (await upgradeStatus(`/v1/rooms/${id}?role=admin`)) === 404);
  check("a room id that is not one is 404", (await upgradeStatus("/v1/rooms/not-an-id?role=phone")) === 404);
  check("a claim on an id that is not one is 404", (await http("POST", "/api/pairings/xyz/claim", { body: "{}" })).status === 404);
  check("none of them reached the Durable Object", (await test.requests()) === before);
}

// ---------------------------------------------------------------------------
// The signature

{
  const before = await test.requests();
  const none = await http("GET", "/api/relay");
  check("no signature: 404, as anything else a stranger asks", none.status === 404 && code(none) === "not_found", none.json);
  const unknown = await api(stranger, "GET", "/api/relay");
  check("a key not in OWNER: unauthorized", unknown.status === 401 && code(unknown) === "unauthorized", unknown.json);
  const otherPath = await http("GET", "/api/pairings", { headers: { Authorization: authorization(A, "GET", "/api/relay") } });
  check("a signature over another path: unauthorized", otherPath.status === 401 && code(otherPath) === "unauthorized");
  const otherMethod = await http("DELETE", `/api/pairings/${b64u(randomBytes(16))}`, {
    headers: { Authorization: authorization(A, "GET", "/api/relay") },
  });
  check("a signature over another method: unauthorized", otherMethod.status === 401);
  const signedBody = JSON.stringify({ claimHash: b64u(randomBytes(32)) });
  const tampered = await http("POST", "/api/pairings", {
    headers: { Authorization: authorization(A, "POST", "/api/pairings", signedBody), "Content-Type": "application/json" },
    body: JSON.stringify({ claimHash: b64u(randomBytes(32)) }),
  });
  check("a body other than the one signed: unauthorized", tampered.status === 401 && code(tampered) === "unauthorized");
  const asOther = authorization(A, "GET", "/api/relay").replace(A.publicKey, B.publicKey);
  const swapped = await http("GET", "/api/relay", { headers: { Authorization: asOther } });
  check("A's signature under B's key: unauthorized", swapped.status === 401);
  const withQuery = await http("GET", "/api/relay?x=1", { headers: { Authorization: authorization(A, "GET", "/api/relay") } });
  check("the query is signed too", withQuery.status === 401);
  const garbled = await http("GET", "/api/relay", { headers: { Authorization: `Umbratic ${A.publicKey}.${Date.now()}.xyz` } });
  check("a header that is not a computer's: 404", garbled.status === 404 && code(garbled) === "not_found");

  const stale = Date.now() - 5 * 60_000 - 5_000;
  const old = await http("GET", "/api/relay", { headers: { Authorization: authorization(A, "GET", "/api/relay", "", stale) } });
  check(
    "a time more than five minutes off: clock, with the relay's time as now",
    old.status === 401 && code(old) === "clock" && typeof old.json.error.message === "string" && Math.abs(old.json.now - Date.now()) < 10_000,
    old.json,
  );
  const ahead = await http("GET", "/api/relay", { headers: { Authorization: authorization(A, "GET", "/api/relay", "", Date.now() + 6 * 60_000) } });
  check("ahead by more than five minutes: clock too", ahead.status === 401 && code(ahead) === "clock");
  const staleWrong = await http("GET", "/api/relay", { headers: { Authorization: authorization(stranger, "GET", "/api/relay", "", stale) } });
  check("a stale time from a key not in OWNER: unauthorized, not clock", staleWrong.status === 401 && code(staleWrong) === "unauthorized");
  check("none of these reached the Durable Object", (await test.requests()) === before);

  const near = Date.now() - 4 * 60_000;
  const nearAnswer = await http("GET", "/api/relay", { headers: { Authorization: authorization(A, "GET", "/api/relay", "", near) } });
  check("four minutes off is still within the window", nearAnswer.status === 200);
  const header = authorization(A, "GET", "/api/pairings");
  const first = await http("GET", "/api/pairings", { headers: { Authorization: header } });
  const replay = await http("GET", "/api/pairings", { headers: { Authorization: header } });
  check("a request sent again within the window does it again", first.status === 200 && replay.status === 200 && replay.text === first.text);
}

// ---------------------------------------------------------------------------
// GET /api/relay

{
  const a = await api(A, "GET", "/api/relay");
  check(
    "GET /api/relay: version, limits and frames",
    a.status === 200 && typeof a.json.version === "string" && JSON.stringify(a.json.limits) === JSON.stringify(LIMITS) && Number.isInteger(a.json.frames),
    a.json,
  );
  const b = await api(B, "GET", "/api/relay");
  check("a request that reaches the Durable Object counts as 20 frames", b.json.frames - a.json.frames === 20, [a.json.frames, b.json.frames]);
  const counted = await test.count();
  check("and is written down at once", counted.stored.frames === counted.frames, counted);
  check("answers carry no-store", a.headers.get("cache-control") === "no-store" && a.headers.get("x-content-type-options") === "nosniff");
}

// ---------------------------------------------------------------------------
// Pairing

{
  const bad = await api(A, "POST", "/api/pairings", { claimHash: "AAAA" });
  check("POST /api/pairings: a claimHash that is not 32 bytes is invalid", bad.status === 400 && code(bad) === "invalid", bad.json);
  const notJson = await http("POST", "/api/pairings", { headers: { Authorization: authorization(A, "POST", "/api/pairings", "nope") }, body: "nope" });
  check("POST /api/pairings: a body that is not JSON is invalid", notJson.status === 400 && code(notJson) === "invalid");

  const now = await test.now();
  const p = await pairing(A);
  check(
    "POST /api/pairings: an id of 16 bytes, and five minutes",
    /^[A-Za-z0-9_-]{21}[AQgw]$/.test(p.pairingId) && Buffer.from(p.pairingId, "base64url").length === 16 && Math.abs(p.expiresAt - (now + 300_000)) < 5_000,
    p,
  );
  check("GET /api/pairings: an unclaimed pairing is not listed", (await api(A, "GET", "/api/pairings")).json.pairings.length === 0);

  const phone = keyPair();
  const wrong = await claim({ ...p, claim: b64u(randomBytes(32)) }, phone);
  check("claim: a wrong claim is not_found, and says nothing of the pairing", wrong.status === 404 && code(wrong) === "not_found", wrong.json);
  const unknown = await claim({ ...p, pairingId: b64u(randomBytes(16)) }, phone);
  check("claim: an unknown pairing is answered the same way", unknown.status === 404 && code(unknown) === "not_found" && unknown.text === wrong.text);
  const short = await claim({ ...p, claim: "AAAA" }, phone);
  check("claim: a claim that is not 32 bytes is not_found", short.status === 404 && code(short) === "not_found");
  const badKey = await claim(p, { publicKey: "AAAA" });
  check("claim: a key that is not 32 bytes is invalid", badKey.status === 400 && code(badKey) === "invalid");
  const noName = await claim(p, phone, "  \u0000 ");
  check("claim: an empty name is invalid", noName.status === 400 && code(noName) === "invalid");

  const ok = await claim(p, phone, `Ada's\u0007 ${"x".repeat(80)}`);
  check("claim: the right claim pairs the phone", ok.status === 200 && ok.text === "{}", ok.text);
  const again = await claim(p, phone, "Other name");
  check("claim: the same key claiming again is answered {}", again.status === 200 && again.text === "{}");
  const thief = await claim(p, keyPair());
  check("claim: another key is taken", thief.status === 409 && code(thief) === "taken", thief.json);

  const list = await api(A, "GET", "/api/pairings");
  const row = list.json.pairings[0];
  check(
    "GET /api/pairings: the claimed one, its phone's name and when",
    list.status === 200 && list.json.pairings.length === 1 && row.pairingId === p.pairingId && Math.abs(row.pairedAt - now) < 60_000 && Object.keys(row).sort().join() === "pairedAt,pairingId,phoneName",
    list.json,
  );
  check("a name is plain text cut to 60 characters", row.phoneName === `Ada's ${"x".repeat(54)}` && [...row.phoneName].length === 60, row.phoneName);

  // Two computers on one relay: each sees and removes only its own.
  const bList = await api(B, "GET", "/api/pairings");
  check("another computer of the relay does not see it", bList.status === 200 && bList.json.pairings.length === 0, bList.json);
  const bRemove = await remove(B, p);
  check("another computer cannot remove it", bRemove.status === 404 && code(bRemove) === "not_found");
  check("and it is still there", (await api(A, "GET", "/api/pairings")).json.pairings.length === 1);

  // Expired.
  const late = await pairing(A);
  await test.advance(300_001);
  const tooLate = await claim(late, keyPair());
  check("claim: past five minutes, expired", tooLate.status === 410 && code(tooLate) === "expired", tooLate.json);
  const lateWrong = await claim({ ...late, claim: b64u(randomBytes(32)) }, keyPair());
  check("claim: a wrong claim on an expired pairing is still not_found", lateWrong.status === 404);

  // maxPhones, for one computer.
  const [p2, p3, p4] = [await pairing(A), await pairing(A), await pairing(A)];
  await claim(p2, keyPair());
  await claim(p3, keyPair());
  const fourth = await claim(p4, keyPair());
  check("maxPhones: a fourth phone's claim is too_many_phones", fourth.status === 409 && code(fourth) === "too_many_phones", fourth.json);
  const more = await api(A, "POST", "/api/pairings", { claimHash: b64u(randomBytes(32)) });
  check("maxPhones: and so is a new pairing", more.status === 409 && code(more) === "too_many_phones", more.json);
  const bMore = await api(B, "POST", "/api/pairings", { claimHash: b64u(randomBytes(32)) });
  check("maxPhones is for one computer: the other may still pair", bMore.status === 200, bMore.json);

  // Removing.
  const removed = await remove(A, p3);
  check("DELETE /api/pairings/:id: {}", removed.status === 200 && removed.text === "{}", removed.text);
  const listed = (await api(A, "GET", "/api/pairings")).json.pairings.map((x) => x.pairingId);
  check("a removed pairing is no longer listed", listed.length === 2 && !listed.includes(p3.pairingId), listed);
  const twice = await remove(A, p3);
  check("removing it again is {} again", twice.status === 200 && twice.text === "{}");
  const byB = await remove(B, p3);
  check("another computer removing it is not_found", byB.status === 404);
  const reclaimed = await claim(p3, keyPair());
  check("a removed pairing cannot be claimed", reclaimed.status === 404);
  const never = await api(A, "DELETE", `/api/pairings/${b64u(randomBytes(16))}`);
  check("removing one that never was is not_found", never.status === 404 && code(never) === "not_found");
  const malformed = await api(A, "DELETE", "/api/pairings/nope");
  check("removing an id that is not one is not_found", malformed.status === 404);

  // At most eight wait to be claimed; the oldest makes way.
  await remove(A, p);
  await remove(A, p2);
  const first = await pairing(A);
  const d = await join(first.pairingId, "desktop", A.privateKey);
  check("a computer joins its unclaimed pairing's room", d.joined?.json.peer === false, d.joined?.json);
  const rest = [];
  for (let i = 0; i < 8; i++) rest.push(await pairing(i % 2 ? A : B));
  const pushed = await d.c.closedWithin();
  check("a ninth unclaimed pairing removes the oldest, whose sockets close with 4403", pushed?.code === 4403, pushed);
  const gone = await claim(first, keyPair());
  check("and it cannot be claimed", gone.status === 404 && code(gone) === "not_found", gone.json);
  const kept = await claim(rest[0], keyPair());
  check("the next oldest is still there", kept.status === 200, kept.json);
  for (const [i, x] of rest.entries()) await remove(i % 2 ? A : B, x);
  check("every pairing of this part is removed", (await api(A, "GET", "/api/pairings")).json.pairings.length === 0 && (await api(B, "GET", "/api/pairings")).json.pairings.length === 0);
}

// ---------------------------------------------------------------------------
// The room

{
  // The Worker has the relay's mark key by now (a pairing was claimed above), so nothing here asks the object for it.
  await upgradeStatus(`/v1/rooms/${b64u(randomBytes(16))}?role=desktop`);
  const before = await test.requests();
  const never = b64u(randomBytes(16));
  check("a socket for an id the relay did not make is answered 404", (await upgradeStatus(`/v1/rooms/${never}?role=desktop`)) === 404);
  const made = await claim({ pairingId: never, claim: b64u(randomBytes(32)) }, keyPair());
  check("and so is a claim on one", made.status === 404 && code(made) === "not_found", made.status);
  // An id with the right random part and a mark that is off by one bit.
  const real = Buffer.from((await pairing(A)).pairingId, "base64url");
  const near = Buffer.from(real);
  near[15] ^= 1;
  const afterPairing = await test.requests();
  check("one bit off a real id's mark is 404 too", (await upgradeStatus(`/v1/rooms/${b64u(near)}?role=phone`)) === 404);
  check("none of them reached the Durable Object", afterPairing === before + 1 && (await test.requests()) === afterPairing, [before, afterPairing]);
  check("the real id reaches it", (await upgradeStatus(`/v1/rooms/${b64u(real)}?role=desktop`)) === 101 && (await test.requests()) === afterPairing + 1);
  const noUpgrade = await http("GET", `/v1/rooms/${never}?role=phone`);
  check("a room without a WebSocket upgrade is 404", noUpgrade.status === 404);
}

{
  const p = await pairing(A);
  const phone = keyPair();
  const early = connect(p.pairingId, "phone");
  check("a phone before any claimed the pairing is closed with 4401", (await early.closedWithin())?.code === 4401);

  // The computer joins its new room before the phone claims, as pairing does.
  const c = connect(p.pairingId, "desktop");
  const challenge = await c.next(ofType("challenge"));
  check("the room sends a challenge with a nonce of 32 bytes", Buffer.from(challenge.json.nonce, "base64url").length === 32, challenge.json);
  const n0 = (await test.count()).frames;
  c.ws.send(JSON.stringify({ type: "hello", signature: proof(A.privateKey, p.pairingId, "desktop", challenge.json.nonce) }));
  const joined = await c.next(ofType("joined"));
  check(
    "the computer proves its key and joins: joined, with the limits and the frames left",
    joined && joined.json.peer === false && JSON.stringify(joined.json.limits) === JSON.stringify(LIMITS) && joined.json.framesLeft === LIMITS.dailyFrames - n0 - 1,
    [joined?.json, n0],
  );
  const d = { c, joined };
  check("nothing more before the phone", (await d.c.next(() => true, 300)) === null);

  await claim(p, phone);
  const ph = await join(p.pairingId, "phone", phone.privateKey);
  check("the phone proves its key and joins, with the computer here", ph.joined?.json.peer === true, ph.joined?.json);
  check("the computer hears the phone came", (await d.c.next(ofType("peer")))?.json.here === true);
  const firstPace = await d.c.next(ofType("pace"));
  check("as soon as both are here the computer is told its pace", firstPace?.json.everyMs === 250, firstPace?.json);
  check("the phone is told no pace", (await ph.c.next(ofType("pace"), 300)) === null);

  const out = frame(1000);
  ph.c.ws.send(out);
  check("a binary frame reaches the computer unchanged", same((await d.c.next(isBytes))?.bytes, out));
  const back = frame(LIMITS.maxFrameBytes);
  d.c.ws.send(back);
  check("a frame of maxFrameBytes reaches the phone unchanged", same((await ph.c.next(isBytes))?.bytes, back));
  const small = new Uint8Array([1, 0, 255]);
  d.c.ws.send(small);
  check("small frames too", same((await ph.c.next(isBytes))?.bytes, small));
  const order = [frame(10), frame(20), frame(30)];
  for (const f of order) ph.c.ws.send(f);
  const got = [await d.c.next(isBytes), await d.c.next(isBytes), await d.c.next(isBytes)];
  check("frames arrive in the order sent", got.every((g, i) => same(g?.bytes, order[i])));

  const beforePing = (await test.count()).frames;
  ph.c.ws.send("ping");
  d.c.ws.send("ping");
  check("ping is answered pong", (await ph.c.next((m) => m.text === "pong"))?.text === "pong" && (await d.c.next((m) => m.text === "pong"))?.text === "pong");
  check("and is not counted", (await test.count()).frames === beforePing);

  // A phone that joins again takes the place of its earlier socket.
  const ph2 = await join(p.pairingId, "phone", phone.privateKey);
  check("joining again closes the earlier socket with 4409", (await ph.c.closedWithin())?.code === 4409 && ph2.joined?.json.peer === true);
  check("the computer is told the phone is here, not that it left", (await d.c.next(ofType("peer")))?.json.here === true);
  check("and nothing else", (await d.c.next(ofType("peer"), 300)) === null);

  ph2.c.ws.send("hello?");
  check("text other than ping after joining closes with 1008", (await ph2.c.closedWithin())?.code === 1008);
  check("the computer hears the phone left", (await d.c.next(ofType("peer")))?.json.here === false);

  d.c.ws.send(frame(10));
  check("a frame with no one there is dropped, and the sender told", (await d.c.next(ofType("peer")))?.json.here === false);
  d.c.ws.send(frame(10));
  check("told at most once a second", (await d.c.next(ofType("peer"), 300)) === null);
  await sleep(1000);
  d.c.ws.send(frame(10));
  check("and again after a second", (await d.c.next(ofType("peer")))?.json.here === false);

  const big = await join(p.pairingId, "phone", phone.privateKey);
  await d.c.next(ofType("peer"));
  big.c.ws.send(frame(LIMITS.maxFrameBytes + 1));
  check("a frame over maxFrameBytes closes its sender with 4413", (await big.c.closedWithin())?.code === 4413);
  check("the computer hears it left", (await d.c.next(ofType("peer")))?.json.here === false);

  // Proofs that do not hold.
  const c1 = connect(p.pairingId, "phone");
  const n1 = (await c1.next(ofType("challenge"))).json.nonce;
  c1.ws.send(JSON.stringify({ type: "hello", signature: proof(stranger.privateKey, p.pairingId, "phone", n1) }));
  check("a signature by another key closes with 4401", (await c1.closedWithin())?.code === 4401);
  const c2 = connect(p.pairingId, "phone");
  const n2 = (await c2.next(ofType("challenge"))).json.nonce;
  c2.ws.send(JSON.stringify({ type: "hello", signature: proof(phone.privateKey, p.pairingId, "desktop", n2) }));
  check("a signature for the other role closes with 4401", (await c2.closedWithin())?.code === 4401);
  const c3 = connect(p.pairingId, "phone");
  await c3.next(ofType("challenge"));
  c3.ws.send(JSON.stringify({ type: "hello", signature: proof(phone.privateKey, p.pairingId, "phone", n1) }));
  check("a signature over another socket's nonce closes with 4401", (await c3.closedWithin())?.code === 4401);
  const c4 = connect(p.pairingId, "phone");
  await c4.next(ofType("challenge"));
  c4.ws.send(frame(32));
  check("a binary frame before joining closes with 4401", (await c4.closedWithin())?.code === 4401);
  const c5 = connect(p.pairingId, "phone");
  await c5.next(ofType("challenge"));
  c5.ws.send("x".repeat(2000));
  check("other text before joining closes with 4401", (await c5.closedWithin())?.code === 4401);
  const c6 = connect(p.pairingId, "desktop");
  const n6 = (await c6.next(ofType("challenge"))).json.nonce;
  c6.ws.send(JSON.stringify({ type: "hello", signature: proof(A.privateKey, b64u(randomBytes(16)), "desktop", n6) }));
  check("a signature for another pairing closes with 4401", (await c6.closedWithin())?.code === 4401);
  const c7 = connect(p.pairingId, "desktop");
  const n7 = (await c7.next(ofType("challenge"))).json.nonce;
  c7.ws.send(JSON.stringify({ type: "hello", signature: proof(B.privateKey, p.pairingId, "desktop", n7) }));
  check("another computer of the relay cannot join this pairing's room", (await c7.closedWithin())?.code === 4401);
  check("the computer heard none of it", (await d.c.next(() => true, 300)) === null);

  // At most four sockets wait to be proved; a fifth closes the oldest.
  const waiting = [];
  for (let i = 0; i < 5; i++) {
    const w = connect(p.pairingId, "phone");
    await w.next(ofType("challenge"));
    waiting.push(w);
  }
  // The local runtime sends the close frame but may leave the connection open (README.md "What the tests do not show"),
  // so the oldest is seen closing rather than closed.
  const oldest = await waiting[0].closedWithin(500);
  await sleep(100);
  check(
    "a fifth waiting socket closes the oldest with 4401",
    (oldest?.code === 4401 || waiting[0].ws.readyState >= WebSocket.CLOSING) && waiting.slice(1).every((w) => w.ws.readyState === WebSocket.OPEN),
    [oldest, waiting.map((w) => w.ws.readyState)],
  );
  for (const w of waiting) w.ws.close();

  // Removing cuts both ends at once; a socket for it later is accepted and closed with 4403.
  const ph3 = await join(p.pairingId, "phone", phone.privateKey);
  await d.c.next(ofType("peer"));
  const removed = await remove(A, p);
  const [dc, pc] = await Promise.all([d.c.closedWithin(), ph3.c.closedWithin()]);
  check("removing closes both ends with 4403", removed.status === 200 && dc?.code === 4403 && pc?.code === 4403, [removed.status, dc, pc]);
  const after = connect(p.pairingId, "desktop");
  check("a later socket for a removed pairing is accepted and closed with 4403", (await after.closedWithin())?.code === 4403);
  check("and is not answered 404", (await upgradeStatus(`/v1/rooms/${p.pairingId}?role=phone`)) === 101);
}

// A key taken out of OWNER takes its pairings with it.
{
  const { phone, p } = await paired(B);
  await test.owner(A.publicKey);
  const unauth = await api(B, "GET", "/api/pairings");
  check("a computer no longer in OWNER: unauthorized", unauth.status === 401 && code(unauth) === "unauthorized");
  check("its rooms are not found", (await upgradeStatus(`/v1/rooms/${p.pairingId}?role=phone`)) === 404);
  check("its code has no page, and the other's still has", (await http("GET", `/${codeOf(B.publicKey)}`)).status === 404 && (await http("GET", `/${codeOf(A.publicKey)}`)).status === 200);
  await test.owner(`${A.publicKey} ${B.publicKey}`);
  const ph = await join(p.pairingId, "phone", phone.privateKey);
  check("put back, its phone joins again", ph.joined?.json.peer === false, ph.joined?.json);
  ph.c.ws.close();
  await remove(B, p);
}

// A flood from a device with a valid key.
{
  const { p, d, ph } = await room(A);
  const tiny = frame(4);
  for (let i = 0; i < 6000; i++) d.c.ws.send(tiny);
  check("a socket that floods frames is closed with 4429", (await d.c.closedWithin(10_000))?.code === 4429);
  check("the phone hears the computer left", (await ph.c.next(ofType("peer")))?.json.here === false);
  ph.c.ws.close();
  await remove(A, p);
}

// ---------------------------------------------------------------------------
// Pace and the idle pause

{
  await test.frames(0);
  const { phone, p, d, ph, pace } = await room(A);
  check("below fastFrames the pace is fastEveryMs", pace?.json.everyMs === 250, pace?.json);

  await test.advance(121_000);
  d.c.ws.send(frame(8));
  const idle = await d.c.next(ofType("pace"));
  check("the phone sent nothing for idleAfterSeconds: idleEveryMs", idle?.json.everyMs === 5000, idle?.json);
  check("the frame still reaches the phone", (await ph.c.next(isBytes)) !== null);
  d.c.ws.send(frame(8));
  check("a pace is told only when it changes", (await d.c.next(ofType("pace"), 300)) === null);
  ph.c.ws.send(frame(8));
  const awake = await d.c.next(ofType("pace"));
  check("the phone's next frame ends the idle pace", awake?.json.everyMs === 250, awake?.json);

  await test.frames(LIMITS.fastFrames);
  d.c.ws.send(frame(8));
  check("from fastFrames: slowEveryMs", (await d.c.next(ofType("pace")))?.json.everyMs === 1000);
  await test.advance(121_000);
  d.c.ws.send(frame(8));
  check("idle at slowEveryMs: idleEveryMs, the slower", (await d.c.next(ofType("pace")))?.json.everyMs === 5000);
  ph.c.ws.send(frame(8));
  check("awake again: slowEveryMs", (await d.c.next(ofType("pace")))?.json.everyMs === 1000);
  await test.frames(LIMITS.slowFrames);
  ph.c.ws.send(frame(8));
  check("from slowFrames: lastEveryMs, told on the phone's frame too", (await d.c.next(ofType("pace")))?.json.everyMs === 5000);
  await test.frames(0);
  d.c.ws.send(frame(8));
  check("and back to fastEveryMs with the count", (await d.c.next(ofType("pace")))?.json.everyMs === 250);

  // A phone joining ends the idle pace.
  await test.advance(121_000);
  d.c.ws.send(frame(8));
  await d.c.next(ofType("pace"));
  ph.c.ws.close();
  await d.c.next(ofType("peer"));
  const rejoined = await join(p.pairingId, "phone", phone.privateKey);
  await d.c.next(ofType("peer"));
  const resumed = await d.c.next(ofType("pace"));
  check("a phone joining ends the idle pace", rejoined.joined && resumed?.json.everyMs === 250, resumed?.json);

  // A computer joining again is told its pace afresh.
  const d2 = await join(p.pairingId, "desktop", A.privateKey);
  check("the computer joining again replaces its socket with 4409", (await d.c.closedWithin())?.code === 4409 && d2.joined?.json.peer === true);
  check("and its new socket is told the pace", (await d2.c.next(ofType("pace")))?.json.everyMs === 250);

  // The pause.
  rejoined.c.ws.send(frame(8));
  await d2.c.next(isBytes);
  await test.advance(601_000);
  rejoined.c.queue.length = 0;
  d2.c.ws.send(frame(8));
  const paused = await rejoined.c.closedWithin();
  check("after pauseAfterSeconds without the phone, the computer's next frame closes it with 4408", paused?.code === 4408, paused);
  check("and that frame is not passed on", (await rejoined.c.next(isBytes, 200)) === null);
  check("the computer hears the phone left", (await d2.c.next(ofType("peer")))?.json.here === false);
  check("the computer stays", d2.c.ws.readyState === WebSocket.OPEN);
  const back = await join(p.pairingId, "phone", phone.privateKey);
  check("a paused phone joins again when touched", back.joined?.json.peer === true);
  back.c.ws.close();
  d2.c.ws.close();
  await sleep(200);
  await remove(A, p);
}

// ---------------------------------------------------------------------------
// The day's count

{
  await test.frames(0);
  const { p, d, ph } = await room(A);
  const start = await test.count();
  for (let i = 0; i < 1100; i++) {
    d.c.ws.send(frame(1));
    ph.c.ws.send(frame(1));
  }
  // Every frame arrives at the other end before the count is read.
  let seen = 0;
  for (; seen < 2200; seen++) {
    const m = await (seen % 2 ? d : ph).c.next(isBytes, 5000);
    if (!m) break;
  }
  const mid = await test.count();
  check("every frame counted", mid.frames - start.frames === 2200 && seen === 2200, [start, mid, seen]);
  check("written to storage once 2000 frames were counted, not each frame", mid.stored.frames - start.stored.frames >= 2000 && mid.stored.frames < mid.frames, [start, mid]);
  ph.c.ws.close();
  await d.c.next(ofType("peer"));
  await sleep(200);
  const closed = await test.count();
  check("and in full when a socket closes", closed.stored.frames === closed.frames, closed);
  const relayFrames = (await api(A, "GET", "/api/relay")).json.frames;
  check("GET /api/relay tells the same count", relayFrames === closed.frames + 20, [relayFrames, closed]);
  d.c.ws.close();
  await sleep(200);
  await remove(A, p);
}

// The daily limit, and the next day.
{
  await test.frames(0);
  const { phone, p, d, ph } = await room(A);
  const second = await paired(B);
  const dB = await join(second.p.pairingId, "desktop", B.privateKey);
  const phB = await join(second.p.pairingId, "phone", second.phone.privateKey);
  await dB.c.next(ofType("peer"));

  await test.frames(LIMITS.dailyFrames - 3);
  ph.c.ws.send(frame(8));
  ph.c.ws.send(frame(8));
  await d.c.next(isBytes);
  await d.c.next(isBytes);
  check("below dailyFrames the phone stays", ph.c.ws.readyState === WebSocket.OPEN);
  check("past slowFrames the pace is lastEveryMs", (await d.c.next(ofType("pace")))?.json.everyMs === 5000);
  const now = await test.now();
  const until = (Math.floor(now / DAY_MS) + 1) * DAY_MS;
  d.c.ws.send(frame(8));
  const [over, overB] = await Promise.all([ph.c.closedWithin(), phB.c.closedWithin()]);
  let reason = null;
  try {
    reason = JSON.parse(over?.reason ?? "");
  } catch {}
  check("at dailyFrames the phone's socket closes with 4429 and the next UTC day", over?.code === 4429 && reason?.until === until, [over, until]);
  check("every phone's, in every pairing", overB?.code === 4429 && JSON.parse(overB.reason).until === until, overB);
  check("their computers hear the phones left", (await d.c.next(ofType("peer")))?.json.here === false && (await dB.c.next(ofType("peer")))?.json.here === false);
  check("the computers stay", d.c.ws.readyState === WebSocket.OPEN && dB.c.ws.readyState === WebSocket.OPEN);
  const refused = await join(p.pairingId, "phone", phone.privateKey);
  const again = await refused.c.closedWithin();
  check("a phone cannot join until the next day", refused.joined === null && again?.code === 4429 && JSON.parse(again.reason).until === until, again);
  const stillApi = await api(A, "GET", "/api/relay");
  check("the computer can still ask the relay, which tells the count", stillApi.status === 200 && stillApi.json.frames >= LIMITS.dailyFrames, stillApi.json);

  // The next UTC day: the count begins again.
  await test.advance(until - now + 1000);
  const fresh = await join(p.pairingId, "phone", phone.privateKey);
  check("on the next UTC day a phone joins again", fresh.joined?.json.peer === true, fresh.joined?.json);
  check("and the count began again", fresh.joined?.json.framesLeft > LIMITS.dailyFrames - 1000, fresh.joined?.json.framesLeft);
  const today = await api(A, "GET", "/api/relay");
  check("GET /api/relay counts the new day", today.json.frames < 1000, today.json);
  const counted = await test.count();
  check("and storage holds the new day", counted.stored.day === Math.floor((until + 1000) / DAY_MS) && counted.day === counted.stored.day, counted);
  await d.c.next(ofType("peer"));
  const pace = await d.c.next(ofType("pace"));
  check("the computer's pace is fastEveryMs again", pace?.json.everyMs === 250, pace?.json);
  fresh.c.ws.send(frame(16));
  check("and frames pass", (await d.c.next(isBytes)) !== null);
  for (const s of [fresh, d, dB]) s.c.ws.close();
}

// Short 8-byte pairing ids (for 16-word pairing phrases): created with short: true, claimed, and joined.
{
  const secret = randomBytes(32);
  const claimBytes = Buffer.from(hkdfSync("sha256", secret, Buffer.alloc(0), "umbratic relay claim", 32));
  const made = await api(B, "POST", "/api/pairings", { claimHash: b64u(sha256(claimBytes)), short: true });
  check("POST /api/pairings with short: true makes an 8-byte (11-char) pairingId", made.status === 200 && made.json?.pairingId?.length === 11, made.json);
  const phone = keyPair();
  const claimed = await claim({ pairingId: made.json.pairingId, claim: b64u(claimBytes) }, phone, "Laptop");
  check("short pairingId can be claimed", claimed.status === 200, claimed.status);
  const beforeFake = await test.requests();
  const fakeShort = b64u(randomBytes(8));
  const bogus = await claim({ pairingId: fakeShort, claim: b64u(claimBytes) }, phone, "Laptop");
  check("forged 8-byte pairingId is rejected with 404 without reaching the Durable Object", bogus.status === 404 && (await test.requests()) === beforeFake, bogus.status);
  const d = await join(made.json.pairingId, "desktop", B.privateKey);
  const ph = await join(made.json.pairingId, "phone", phone.privateKey);
  check("short pairingId room connects both ends", d.joined?.json.type === "joined" && ph.joined?.json.peer === true, [d.joined?.json, ph.joined?.json]);
  d.c.ws.close();
  ph.c.ws.close();
  const removed = await remove(B, made.json);
  check("short pairingId can be removed", removed.status === 200, removed.status);
}

console.log(`\n${passed} passed, ${failed} failed`);
process.exit(failed ? 1 : 0);
