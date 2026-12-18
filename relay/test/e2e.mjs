// End-to-end test of the relay against `npm run dev:test` (test/run.mjs starts it): accounts, the API, and the rooms,
// as the engine and a phone would use them (docs/remote.md). Usage: BASE_URL=http://127.0.0.1:8799 node test/e2e.mjs
import { createHash, createHmac, generateKeyPairSync, randomBytes, sign } from "node:crypto";

const BASE = (process.env.BASE_URL || "http://127.0.0.1:8799").replace(/\/$/, "");
const WS = BASE.replace(/^http/, "ws");
// wrangler.test.jsonc
const SECRET = "local-test-secret-not-for-production-0123456789";
const LIMITS = { dailyLiveSeconds: 7200, slowAfterSeconds: 120, slowEveryMs: 5000, pauseAfterSeconds: 600, maxFrameBytes: 65536, maxPhones: 3 };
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
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let seq = 0;
const newEmail = (tag) => `${tag}-${Date.now().toString(36)}-${seq++}@example.test`;

async function api(method, path, { token, cookie, body, origin = BASE, headers = {} } = {}) {
  const h = { ...headers };
  if (token) h.Authorization = `Bearer ${token}`;
  if (cookie) h.Cookie = cookie;
  if (origin) h.Origin = origin;
  let payload;
  if (body !== undefined) {
    h["Content-Type"] = "application/json";
    payload = JSON.stringify(body);
  }
  const res = await fetch(BASE + path, { method, headers: h, body: payload });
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
const sql = async (query, params = []) => (await api("POST", "/test/sql", { body: { sql: query, params } })).json.results;
const roomRequests = async () => (await api("GET", "/test/stats")).json.roomRequests;
const advance = async (pairingId, ms) => api("POST", `/test/rooms/${pairingId}/clock`, { body: { advanceMs: ms } });

/** Signs in on the pages with an emailed code: the session cookie. */
async function webSignIn(email) {
  const sent = await api("POST", "/api/auth/email-otp/send-verification-otp", { body: { email, type: "sign-in" } });
  if (sent.status !== 200) throw new Error(`code not sent: ${sent.status} ${sent.text}`);
  const got = await api("GET", `/test/code?email=${encodeURIComponent(email)}`);
  const res = await fetch(`${BASE}/api/auth/sign-in/email-otp`, {
    method: "POST",
    headers: { "Content-Type": "application/json", Origin: BASE },
    body: JSON.stringify({ email, otp: got.json.code }),
  });
  if (res.status !== 200) throw new Error(`sign-in failed: ${res.status} ${await res.text()}`);
  return res.headers.getSetCookie().map((c) => c.split(";")[0]).join("; ");
}

/** Signs an engine in through the device flow, approved on the page by `cookie`: the bearer token. */
async function engineSignIn(cookie) {
  // Every test signs in from one address: Better Auth's per-address counts are reset so they do not run out.
  await sql(`delete from "rateLimit"`);
  const start = await api("POST", "/api/app/device/code", { body: {}, origin: null });
  const looked = await api("GET", `/api/auth/device?user_code=${start.json.userCode}`, { cookie });
  const approved = await api("POST", "/api/auth/device/approve", { cookie, body: { userCode: start.json.userCode } });
  if (looked.status !== 200 || approved.status !== 200) throw new Error(`approve failed: ${looked.status} ${looked.text} ${approved.status} ${approved.text}`);
  const token = await api("POST", "/api/app/device/token", { body: { deviceCode: start.json.deviceCode }, origin: null });
  if (token.status !== 200) throw new Error(`token failed: ${token.status} ${token.text}`);
  return token.json.token;
}

async function account(tag) {
  const email = newEmail(tag);
  const cookie = await webSignIn(email);
  const token = await engineSignIn(cookie);
  return { email, cookie, token };
}

function keyPair() {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  return { publicKey: publicKey.export({ format: "jwk" }).x, privateKey };
}

async function desktop(acct, name = "Test Mac") {
  const key = keyPair();
  const r = await api("PUT", "/api/desktop", { token: acct.token, body: { publicKey: key.publicKey, name }, origin: null });
  return { ...key, deviceId: r.json.deviceId };
}

/** A pairing of `desk`, with its claim. */
async function pairing(acct, desk) {
  const claim = randomBytes(32);
  const claimHash = b64u(createHash("sha256").update(claim).digest());
  const r = await api("POST", "/api/pairings", { token: acct.token, body: { deviceId: desk.deviceId, claimHash }, origin: null });
  if (r.status !== 200) throw new Error(`pairing failed: ${r.status} ${r.text}`);
  return { pairingId: r.json.pairingId, expiresAt: r.json.expiresAt, claim: b64u(claim) };
}

async function claim(p, phone, name = "Test iPhone") {
  return api("POST", `/api/pairings/${p.pairingId}/claim`, { body: { claim: p.claim, publicKey: phone.publicKey, name }, origin: null });
}

/** A paired computer and phone of a new account. */
async function paired(tag) {
  const acct = await account(tag);
  const desk = await desktop(acct);
  const p = await pairing(acct, desk);
  const phone = keyPair();
  const r = await claim(p, phone);
  if (r.status !== 200) throw new Error(`claim failed: ${r.status} ${r.text}`);
  return { acct, desk, phone, p };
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
  const opened = new Promise((resolve, reject) => {
    ws.addEventListener("open", resolve);
    ws.addEventListener("error", reject);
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
  return { ws, next, closed, closedWithin, opened, queue };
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

const frame = (n) => new Uint8Array(randomBytes(n));
const same = (a, b) => a && b && a.length === b.length && Buffer.compare(Buffer.from(a), Buffer.from(b)) === 0;

// ---------------------------------------------------------------------------
// Accounts

{
  const email = newEmail("web");
  const cookie = await webSignIn(email);
  const me = await api("GET", "/api/me", { cookie });
  check("sign-up: a code by email signs a new address in", me.status === 200 && me.json.email === email && me.json.plan === "free", me.json);
  check("GET /api/me: the free plan's limits, as wrangler sets them", JSON.stringify(me.json.limits) === JSON.stringify(LIMITS), me.json.limits);
  const twice = newEmail("twice");
  const first = await api("POST", "/api/auth/email-otp/send-verification-otp", { body: { email: twice, type: "sign-in" } });
  const again = await api("POST", "/api/auth/email-otp/send-verification-otp", { body: { email: twice, type: "sign-in" } });
  check(
    "a second code within two minutes is not sent",
    first.json?.sent === true && again.status === 200 && again.json.sent === false && again.json.resend_in > 0,
    again.json,
  );
  const foreign = await api("POST", "/api/auth/email-otp/send-verification-otp", { body: { email, type: "sign-in" }, origin: "https://evil.example" });
  check("a code asked from another origin is refused", foreign.status === 403, foreign.status);
  const wrong = await fetch(`${BASE}/api/auth/sign-in/email-otp`, {
    method: "POST",
    headers: { "Content-Type": "application/json", Origin: BASE },
    body: JSON.stringify({ email: newEmail("nobody"), otp: "123456" }),
  });
  check("a wrong code does not sign in", wrong.status >= 400, wrong.status);
  check("nobody signed in: GET /api/me is 401", (await api("GET", "/api/me")).status === 401);
  const closed = await api("GET", "/api/auth/list-sessions", { cookie });
  check("Better Auth's other routes are not reachable", closed.status === 404, closed.status);

  // The daily cap on codes to addresses with no account: filled up, a new address is refused, a known one is not.
  const who = `g:${createHmac("sha256", SECRET).update("new").digest("base64url")}`;
  const hour = Math.floor(Date.now() / 1000 / 3600);
  await sql("insert into limit_bucket (who, bucket, count) values (?, ?, 1000) on conflict (who, bucket) do update set count = 1000", [who, hour]);
  const capped = await api("POST", "/api/auth/email-otp/send-verification-otp", { body: { email: newEmail("capped"), type: "sign-in" } });
  check("signup cap: a new address is refused once the day's codes are used", capped.status === 429 && code(capped) === "rate_limited", capped.json);
  await sql("delete from limit_lock where who like 'w:%'");
  await sql(`delete from "verification"`);
  const known = await api("POST", "/api/auth/email-otp/send-verification-otp", { body: { email, type: "sign-in" } });
  check("signup cap: an address with an account still gets its code", known.status === 200 && known.json.sent === true, known.json);
  await sql("delete from limit_bucket where who = ?", [who]);

  // The device flow.
  const start = await api("POST", "/api/app/device/code", { body: {}, origin: null });
  check(
    "device flow: a code, its page and its timing",
    start.status === 200 && /^[A-Z0-9]{8}$/.test(start.json.userCode) && start.json.verificationUrl === `${BASE}/device?code=${start.json.userCode}` &&
      start.json.expiresIn > 0 && start.json.interval > 0 && typeof start.json.deviceCode === "string",
    start.json,
  );
  const pending = await api("POST", "/api/app/device/token", { body: { deviceCode: start.json.deviceCode }, origin: null });
  check("device flow: before approval, authorization_pending", code(pending) === "authorization_pending", pending.json);
  const page = await fetch(`${BASE}/device?code=${start.json.userCode}`);
  check("device flow: the page to approve on, with its strict CSP", page.status === 200 && /script-src 'self';/.test(page.headers.get("content-security-policy") ?? ""));
  await api("GET", `/api/auth/device?user_code=${start.json.userCode}`, { cookie });
  const approved = await api("POST", "/api/auth/device/approve", { cookie, body: { userCode: start.json.userCode } });
  check("device flow: approved on the page", approved.status === 200, approved.text);
  await sleep(5100);
  const token = await api("POST", "/api/app/device/token", { body: { deviceCode: start.json.deviceCode }, origin: null });
  check("device flow: the engine gets its token and the address", token.status === 200 && token.json.email === email && typeof token.json.token === "string", token.json);
  const bearerMe = await api("GET", "/api/me", { token: token.json.token, origin: null });
  check("device flow: the token signs the engine in", bearerMe.status === 200 && bearerMe.json.email === email);
  const reused = await api("POST", "/api/app/device/token", { body: { deviceCode: start.json.deviceCode }, origin: null });
  check("device flow: a device code gives one token", reused.status !== 200, reused.status);

  const denyStart = await api("POST", "/api/app/device/code", { body: {}, origin: null });
  await api("GET", `/api/auth/device?user_code=${denyStart.json.userCode}`, { cookie });
  await api("POST", "/api/auth/device/deny", { cookie, body: { userCode: denyStart.json.userCode } });
  const denied = await api("POST", "/api/app/device/token", { body: { deviceCode: denyStart.json.deviceCode }, origin: null });
  check("device flow: denied on the page, access_denied", code(denied) === "access_denied" && denied.status === 403, denied.json);

  const oldStart = await api("POST", "/api/app/device/code", { body: {}, origin: null });
  await sql(`update "deviceCode" set "expiresAt" = ? where "deviceCode" = ?`, [new Date(Date.now() - 1000).toISOString(), oldStart.json.deviceCode]);
  const expired = await api("POST", "/api/app/device/token", { body: { deviceCode: oldStart.json.deviceCode }, origin: null });
  check("device flow: past its time, expired_token", code(expired) === "expired_token" && expired.status === 410, expired.json);

  const out = await api("POST", "/api/app/sign-out", { token: token.json.token, body: {}, origin: null });
  check("engine sign-out ends its session", out.status === 200 && (await api("GET", "/api/me", { token: token.json.token, origin: null })).status === 401, out.text);
}

// ---------------------------------------------------------------------------
// Computers and pairings

const A = await account("a");
const B = await account("b");
{
  const key = keyPair();
  const first = await api("PUT", "/api/desktop", { token: A.token, body: { publicKey: key.publicKey, name: "Mac" }, origin: null });
  const second = await api("PUT", "/api/desktop", { token: A.token, body: { publicKey: key.publicKey, name: "x".repeat(80) }, origin: null });
  check("PUT /api/desktop: the same key again is the same device", first.status === 200 && first.json.deviceId === second.json.deviceId, [first.json, second.json]);
  const named = await sql("select name from device where id = ?", [first.json.deviceId]);
  check("a name is cut to 60 characters", named[0]?.name === "x".repeat(60), named);
  const bad = await api("PUT", "/api/desktop", { token: A.token, body: { publicKey: "AAAA", name: "Mac" }, origin: null });
  check("PUT /api/desktop: a key that is not 32 bytes is refused", bad.status === 400);
  const noAuth = await api("PUT", "/api/desktop", { body: { publicKey: key.publicKey, name: "Mac" }, origin: null });
  check("PUT /api/desktop: signed out, 401", noAuth.status === 401);
  const other = await api("PUT", "/api/desktop", { token: B.token, body: { publicKey: key.publicKey, name: "Mac" }, origin: null });
  check("another account putting the same key gets a device of its own", other.status === 200 && other.json.deviceId !== first.json.deviceId);

  const deskA = { ...key, deviceId: first.json.deviceId };
  const p = await pairing(A, deskA);
  check(
    "POST /api/pairings: an id of 16 bytes and five minutes",
    /^[A-Za-z0-9_-]{21}[AQgw]$/.test(p.pairingId) && Math.abs(p.expiresAt - (Date.now() + 300_000)) < 10_000,
    p,
  );
  const phone = keyPair();
  const wrong = await api("POST", `/api/pairings/${p.pairingId}/claim`, { body: { claim: b64u(randomBytes(32)), publicKey: phone.publicKey, name: "iPhone" }, origin: null });
  check("claim: a wrong claim is refused, and says nothing of the pairing", wrong.status === 404 && code(wrong) === "not_found", wrong.json);
  const unknown = await api("POST", `/api/pairings/${b64u(randomBytes(16))}/claim`, { body: { claim: p.claim, publicKey: phone.publicKey, name: "iPhone" }, origin: null });
  check("claim: an unknown pairing is refused the same way", unknown.status === 404 && code(unknown) === "not_found");
  const ok = await claim(p, phone);
  check("claim: the right claim pairs the phone", ok.status === 200 && JSON.stringify(ok.json) === "{}", ok.json);
  const again = await claim(p, phone);
  check("claim: the same key claiming again is answered {}", again.status === 200);
  const thief = await claim(p, keyPair());
  check("claim: once only, another key is refused", thief.status === 409 && code(thief) === "taken", thief.json);

  const late = await pairing(A, deskA);
  await sql("update pairing set expires_at = ? where id = ?", [Date.now() - 1, late.pairingId]);
  const tooLate = await claim(late, keyPair());
  check("claim: past five minutes, expired", tooLate.status === 410 && code(tooLate) === "expired", tooLate.json);

  const race = await pairing(A, deskA);
  const results = await Promise.all([claim(race, keyPair()), claim(race, keyPair()), claim(race, keyPair())]);
  const won = results.filter((r) => r.status === 200).length;
  check("claim: of phones claiming at once, exactly one gets the pairing", won === 1 && results.filter((r) => r.status === 409).length === 2, results.map((r) => r.status));

  const list = await api("GET", "/api/pairings", { token: A.token, origin: null });
  check(
    "GET /api/pairings: the claimed ones",
    list.status === 200 && list.json.pairings.length === 2 && list.json.pairings.every((x) => x.deviceId === deskA.deviceId && typeof x.pairedAt === "number" && x.phoneName),
    list.json,
  );
  const third = await pairing(A, deskA);
  await claim(third, keyPair());
  const fourth = await api("POST", "/api/pairings", { token: A.token, body: { deviceId: deskA.deviceId, claimHash: b64u(randomBytes(32)) }, origin: null });
  check("maxPhones: a fourth phone is refused", fourth.status === 409 && code(fourth) === "too_many_phones", fourth.json);

  // One account never reaches another's.
  const theirs = await api("DELETE", `/api/pairings/${p.pairingId}`, { token: B.token, origin: null });
  check("another account cannot remove a pairing", theirs.status === 404);
  const onTheirs = await api("POST", "/api/pairings", { token: B.token, body: { deviceId: deskA.deviceId, claimHash: b64u(randomBytes(32)) }, origin: null });
  check("another account cannot pair someone else's computer", onTheirs.status === 404);
  const bList = await api("GET", "/api/pairings", { token: B.token, origin: null });
  check("another account sees none of them", bList.status === 200 && bList.json.pairings.length === 0);

  const byCookie = await api("DELETE", `/api/pairings/${p.pairingId}`, { cookie: A.cookie, origin: "https://evil.example" });
  check("a cookie request from another origin cannot remove a pairing", byCookie.status === 403);
  const removed = await api("DELETE", `/api/pairings/${third.pairingId}`, { cookie: A.cookie });
  check("the account page removes a phone", removed.status === 200 && JSON.stringify(removed.json) === "{}");
  const after = await api("GET", "/api/pairings", { token: A.token, origin: null });
  check("a removed phone is no longer listed", after.json.pairings.length === 2 && !after.json.pairings.some((x) => x.pairingId === third.pairingId));
  const delByEngine = await api("DELETE", "/api/account", { token: A.token, origin: null });
  check("an account is not deleted with the engine's token", delByEngine.status === 403);
}

// ---------------------------------------------------------------------------
// The room

{
  const before = await roomRequests();
  const unknown = connect(b64u(randomBytes(16)), "desktop");
  check("an unknown pairing is closed with 4403", (await unknown.closedWithin())?.code === 4403);
  const garbage = connect("not-an-id", "phone");
  check("an id that is not one is closed with 4403", (await garbage.closedWithin())?.code === 4403);
  check("refused without reaching a room", (await roomRequests()) === before);
  const noUpgrade = await api("GET", `/v1/rooms/${b64u(randomBytes(16))}?role=phone`);
  check("a room without a WebSocket upgrade is 426", noUpgrade.status === 426);
}

{
  const acct = await account("room");
  const desk = await desktop(acct);
  const p = await pairing(acct, desk);
  const phone = keyPair();
  const early = connect(p.pairingId, "phone");
  check("a phone before claiming is closed with 4401", (await early.closedWithin())?.code === 4401);

  // The computer joins its new room before the phone claims, as pairing does.
  const d = await join(p.pairingId, "desktop", desk.privateKey);
  check(
    "the computer proves its key and joins",
    d.joined && d.joined.json.peer === false && JSON.stringify(d.joined.json.limits) === JSON.stringify(LIMITS) && d.joined.json.liveLeft === 7200,
    d.joined?.json,
  );
  const challenge = (await connect(p.pairingId, "desktop").next(ofType("challenge"))).json;
  check("a challenge holds a nonce of 32 bytes", Buffer.from(challenge.nonce, "base64url").length === 32);

  await claim(p, phone);
  const ph = await join(p.pairingId, "phone", phone.privateKey);
  check("the phone proves its key and joins, with the computer here", ph.joined?.json.peer === true, ph.joined?.json);
  check("the computer hears the phone came", (await d.c.next(ofType("peer")))?.json.here === true);

  const out = frame(1000);
  ph.c.ws.send(out);
  const got = await d.c.next(isBytes);
  check("a binary frame reaches the computer unchanged", same(got?.bytes, out));
  const back = frame(65536);
  d.c.ws.send(back);
  check("a frame of maxFrameBytes reaches the phone unchanged", same((await ph.c.next(isBytes))?.bytes, back));
  const empty = new Uint8Array([1, 0, 255]);
  d.c.ws.send(empty);
  check("small frames too", same((await ph.c.next(isBytes))?.bytes, empty));

  ph.c.ws.send("ping");
  check("ping is answered pong", (await ph.c.next((m) => m.text === "pong"))?.text === "pong");

  // A phone that joins again takes the place of its earlier socket.
  const ph2 = await join(p.pairingId, "phone", phone.privateKey);
  check("joining again closes the earlier socket with 4409", (await ph.c.closedWithin())?.code === 4409 && ph2.joined?.json.peer === true);
  check("the computer is told the phone is here, not that it left", (await d.c.next(ofType("peer")))?.json.here === true);

  // Text after joining.
  ph2.c.ws.send("hello?");
  check("text other than ping after joining closes with 1008", (await ph2.c.closedWithin())?.code === 1008);
  check("the computer hears the phone left", (await d.c.next(ofType("peer")))?.json.here === false);

  const lonely = frame(10);
  d.c.ws.send(lonely);
  check("a frame with no one there is dropped, and the sender told", (await d.c.next(ofType("peer")))?.json.here === false);

  const big = await join(p.pairingId, "phone", phone.privateKey);
  await d.c.next(ofType("peer"));
  big.c.ws.send(frame(65537));
  check("a frame over maxFrameBytes closes its sender with 4413", (await big.c.closedWithin())?.code === 4413);
  await d.c.next(ofType("peer"));

  // Bad proofs.
  const stranger = keyPair();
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
  c6.ws.send(JSON.stringify({ type: "hello", signature: proof(desk.privateKey, b64u(randomBytes(16)), "desktop", n6) }));
  check("a signature for another pairing closes with 4401", (await c6.closedWithin())?.code === 4401);
  check("the computer heard none of it", (await d.c.next(() => true, 300)) === null);

  // At most four sockets wait to be proved; a fifth closes the oldest.
  const waiting = [];
  for (let i = 0; i < 5; i++) {
    const w = connect(p.pairingId, "phone");
    await w.next(ofType("challenge"));
    waiting.push(w);
  }
  // The local runtime sends the close frame but leaves the connection open (README.md "What the tests do not show"),
  // so the oldest is seen closing rather than closed.
  await sleep(300);
  check(
    "a fifth waiting socket closes the oldest",
    waiting[0].ws.readyState >= WebSocket.CLOSING && waiting.slice(1).every((w) => w.ws.readyState === WebSocket.OPEN),
    waiting.map((w) => w.ws.readyState),
  );
  for (const w of waiting) w.ws.close();

  // Revoking cuts both ends at once, and the room is refused from then on.
  const ph3 = await join(p.pairingId, "phone", phone.privateKey);
  await d.c.next(ofType("peer"));
  const revoked = await api("DELETE", `/api/pairings/${p.pairingId}`, { token: acct.token, origin: null });
  const [dc, pc] = await Promise.all([d.c.closedWithin(), ph3.c.closedWithin()]);
  check("revoking closes both ends with 4403", revoked.status === 200 && dc?.code === 4403 && pc?.code === 4403, [revoked.status, dc, pc]);
  const before = await roomRequests();
  const after = connect(p.pairingId, "desktop");
  check("a revoked pairing is closed with 4403, without reaching its room", (await after.closedWithin())?.code === 4403 && (await roomRequests()) === before);
  const notListed = await api("GET", "/api/pairings", { token: acct.token, origin: null });
  check("a revoked pairing is not listed", notListed.json.pairings.length === 0);
}

// Pace and the idle pause.
{
  const { desk, phone, p } = await paired("pace");
  const d = await join(p.pairingId, "desktop", desk.privateKey);
  let ph = await join(p.pairingId, "phone", phone.privateKey);
  await d.c.next(ofType("peer"));

  await advance(p.pairingId, 121_000);
  d.c.ws.send(frame(8));
  const slow = await d.c.next(ofType("pace"));
  check("after slowAfterSeconds without the phone, the computer is told to slow down", slow?.json.everyMs === 5000, slow?.json);
  check("the frame still reaches the phone", (await ph.c.next(isBytes)) !== null);
  ph.c.ws.send(frame(8));
  const fast = await d.c.next(ofType("pace"));
  check("the phone's next frame ends that", fast?.json.everyMs === 0, fast?.json);

  await advance(p.pairingId, 121_000);
  d.c.ws.send(frame(8));
  await d.c.next(ofType("pace"));
  ph.c.ws.close();
  await d.c.next(ofType("peer"));
  const rejoined = await join(p.pairingId, "phone", phone.privateKey);
  await d.c.next(ofType("peer"));
  const resumed = await d.c.next(ofType("pace"));
  check("a phone joining again ends a slow-down too", rejoined.joined && resumed?.json.everyMs === 0, resumed?.json);
  ph = rejoined;

  // Slowed again, a computer sending far more often than told is closed.
  await advance(p.pairingId, 121_000);
  d.c.ws.send(frame(8));
  await d.c.next(ofType("pace"));
  await advance(p.pairingId, 1_100);
  d.c.ws.send(frame(8));
  await advance(p.pairingId, 5_100);
  d.c.ws.send(frame(8));
  check("one send an interval is fine", (await d.c.closedWithin(300)) === null);
  for (let i = 0; i < 4; i++) {
    await advance(p.pairingId, 300);
    d.c.ws.send(frame(8));
  }
  check("four sends in one interval close the computer with 4429", (await d.c.closedWithin())?.code === 4429);
  check("the phone hears the computer left", (await ph.c.next(ofType("peer")))?.json.here === false);

  const d2 = await join(p.pairingId, "desktop", desk.privateKey);
  check("the computer joins again", d2.joined?.json.peer === true);
  ph.c.ws.send(frame(8));
  await d2.c.next(isBytes);
  await advance(p.pairingId, 601_000);
  ph.c.queue.length = 0;
  d2.c.ws.send(frame(8));
  const paused = await ph.c.closedWithin();
  check("after pauseAfterSeconds without the phone, the computer's next frame pauses it with 4408", paused?.code === 4408, paused);
  check("and the frame is not passed on", (await ph.c.next(isBytes, 200)) === null);
  check("the computer hears the phone left", (await d2.c.next(ofType("peer")))?.json.here === false);
  const back = await join(p.pairingId, "phone", phone.privateKey);
  check("a paused phone joins again when touched", back.joined?.json.peer === true);
  back.c.ws.close();
  d2.c.ws.close();
}

// The daily live budget.
{
  const { acct, desk, phone, p } = await paired("live");
  const userId = (await sql(`select id from "user" where email = ?`, [acct.email]))[0].id;
  const d = await join(p.pairingId, "desktop", desk.privateKey);
  const ph = await join(p.pairingId, "phone", phone.privateKey);
  await d.c.next(ofType("peer"));
  // 90 seconds of live time, counted between frames, a gap at most 30 seconds.
  for (let i = 0; i < 3; i++) {
    await advance(p.pairingId, 30_000);
    ph.c.ws.send(frame(8));
    await d.c.next(isBytes);
  }
  await advance(p.pairingId, 100_000);
  ph.c.ws.send(frame(8));
  await d.c.next(isBytes);
  const day = (await sql("select day, ms from live_day where user_id = ?", [userId]))[0];
  check("live time is added to the account's day about once a minute, not each frame", day && day.ms >= 60_000 && day.ms <= 120_000, day);
  ph.c.ws.close();
  await d.c.next(ofType("peer"));
  await sleep(200);
  const total = (await sql("select ms from live_day where user_id = ?", [userId]))[0].ms;
  check("a gap counts at most 30 seconds, and leaving writes the rest", total >= 120_000 && total < 121_000, total);

  // Another pairing of the same account starts from what the account used, so re-pairing does not reset the day.
  const p2 = await pairing(acct, desk);
  const phone2 = keyPair();
  await claim(p2, phone2);
  const fresh = await join(p2.pairingId, "phone", phone2.privateKey);
  check("another room of the account knows the day's live time", [7079, 7080].includes(fresh.joined?.json.liveLeft), fresh.joined?.json);
  fresh.c.ws.close();

  // Nearly used up: the next frames cross it.
  const roomDay = (await sql("select day from live_day where user_id = ?", [userId]))[0].day;
  await sql("update live_day set ms = ? where user_id = ? and day = ?", [7_200_000 - 5_000, userId, roomDay]);
  const ph2 = await join(p.pairingId, "phone", phone.privateKey);
  check("joined says the live time left", ph2.joined?.json.liveLeft === 5, ph2.joined?.json);
  await d.c.next(ofType("peer"));
  await advance(p.pairingId, 10_000);
  ph2.c.ws.send(frame(8));
  const over = await ph2.c.closedWithin();
  const until = (Math.floor(Date.now() / DAY_MS) + 1) * DAY_MS;
  let reason = null;
  try {
    reason = JSON.parse(over?.reason ?? "");
  } catch {}
  check("past dailyLiveSeconds the phone is closed with 4429 and the day's end", over?.code === 4429 && reason?.until >= until, over);
  const refused = await join(p.pairingId, "phone", phone.privateKey);
  const again = await refused.c.closedWithin();
  check("and cannot join until the day ends", refused.joined === null && again?.code === 4429, again);
  check("the computer may stay", d.c.ws.readyState === WebSocket.OPEN);
  d.c.ws.close();
}

// Frames that arrive while the room writes its minute down.
{
  const { acct, desk, phone, p } = await paired("burst");
  const userId = (await sql(`select id from "user" where email = ?`, [acct.email]))[0].id;
  const d = await join(p.pairingId, "desktop", desk.privateKey);
  const ph = await join(p.pairingId, "phone", phone.privateKey);
  await d.c.next(ofType("peer"));
  for (let i = 0; i < 3; i++) {
    await advance(p.pairingId, 30_000);
    for (let n = 0; n < 100; n++) (n % 2 ? ph : d).c.ws.send(frame(8));
    await sleep(300);
  }
  ph.c.ws.close();
  await sleep(500);
  const total = (await sql("select ms from live_day where user_id = ?", [userId]))[0].ms;
  check("a minute of live time is counted once, however many frames arrive as it is written", total >= 90_000 && total < 95_000, total);
  d.c.ws.close();
}

// A flood from a device with a valid key.
{
  const { desk, phone, p } = await paired("flood");
  const d = await join(p.pairingId, "desktop", desk.privateKey);
  const ph = await join(p.pairingId, "phone", phone.privateKey);
  await d.c.next(ofType("peer"));
  const small = frame(4);
  for (let i = 0; i < 6000; i++) d.c.ws.send(small);
  check("a socket that floods frames is closed with 4429", (await d.c.closedWithin(10_000))?.code === 4429);
  ph.c.ws.close();
}

// The hourly clean-up ends a pairing nobody claimed, and tells its room.
{
  const acct = await account("cron");
  const desk = await desktop(acct);
  const p = await pairing(acct, desk);
  const d = await join(p.pairingId, "desktop", desk.privateKey);
  await sql("update pairing set expires_at = ? where id = ?", [Date.now() - 1, p.pairingId]);
  const ran = await api("POST", "/test/cron", { body: {} });
  const closed = await d.c.closedWithin();
  check("an unclaimed pairing past its time is ended, and its computer closed with 4403", closed?.code === 4403, [d.joined?.json, ran.status, ran.text, closed]);
}

// Deleting the account takes everything with it, and cuts its rooms.
{
  const { acct, desk, phone, p } = await paired("gone");
  const d = await join(p.pairingId, "desktop", desk.privateKey);
  const ph = await join(p.pairingId, "phone", phone.privateKey);
  const foreign = await api("DELETE", "/api/account", { cookie: acct.cookie, origin: "https://evil.example" });
  check("an account cannot be deleted from another origin", foreign.status === 403);
  const del = await api("DELETE", "/api/account", { cookie: acct.cookie });
  const [dc, pc] = await Promise.all([d.c.closedWithin(), ph.c.closedWithin()]);
  check("deleting the account closes its rooms with 4403", del.status === 200 && dc?.code === 4403 && pc?.code === 4403, [del.status, dc, pc]);
  check("and signs the engine out", (await api("GET", "/api/me", { token: acct.token, origin: null })).status === 401);
  const rows = await sql("select (select count(*) from device where public_key = ?) as d, (select count(*) from pairing where id = ?) as p", [desk.publicKey, p.pairingId]);
  check("its computers and pairings are gone", rows[0].d === 0 && rows[0].p === 0, rows);
  const mail = await sql("select count(*) as n from outbox where subject like '%deleted%'");
  check("a last email says so", mail[0].n >= 1);
}

// The pages.
{
  const home = await fetch(`${BASE}/`);
  const csp = home.headers.get("content-security-policy") ?? "";
  check("/ goes out with a strict CSP and no outside script", home.status === 200 && csp.includes("default-src 'none'") && csp.includes("script-src 'self';"), csp);
  check("/ is not stored", home.headers.get("cache-control") === "no-store, no-transform" && home.headers.get("x-frame-options") === "DENY");
  const body = await home.text();
  check("/ loads only its own scripts", [...body.matchAll(/<script[^>]*src="([^"]+)"/g)].every((m) => m[1].startsWith("/")) && !/<script>/.test(body));
}

console.log(`\n${passed} passed, ${failed} failed`);
process.exit(failed ? 1 : 0);
