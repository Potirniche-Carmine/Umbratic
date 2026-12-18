// Accounts: Better Auth on D1, as Relua's API does it (email code sign-in, bearer tokens, the device flow), without
// Relua's review account. The pages sign in with an emailed code and a cookie; the engine signs in through the device
// flow and holds a bearer token (docs/remote.md "Accounts"). An account holds its email address and nothing else of
// the person.
import { betterAuth } from "better-auth";
import type { BetterAuthOptions } from "better-auth";
import { bearer } from "better-auth/plugins/bearer";
import { deviceAuthorization } from "better-auth/plugins/device-authorization";
import { emailOTP } from "better-auth/plugins/email-otp";
import type { Env } from "./env";
import { nowSeconds, signupCodesPerDay } from "./env";
import type { Rule } from "./limits";
import { DAY, clearLock, connectingIp, connectionKey, forget, fullRule, limitKey, lockUntil, networkKey, release, reserve } from "./limits";
import { HttpError, errorResponse, invalid, isObject, json, normalizeEmail, readJson, unauthorized } from "./http";
import { errorFields, log } from "./log";
import { sendMail } from "./mail";

export const OTP_EXPIRES_IN = 10 * 60;
const OTP_ATTEMPTS = 3;
// A new sign-in code for an address at most every two minutes: until then the code already emailed stays the one to use.
export const CODE_RESEND_AFTER = 120;
// Codes emailed in any 24 hours, per address and connecting address together, per address from every connection
// together, per connecting address and per IPv6 /48 (limits.ts), as in Relua.
const CODES_PER_ADDRESS_DAY = 12;
const CODES_PER_ADDRESS_ALL_DAY = 30;
const CODES_PER_CONNECTION_DAY = 50;
const CODES_PER_NETWORK_DAY = 200;
// Codes for addresses with no account yet, on top of those, so that a few networks cannot use up the day's
// SIGNUP_CODES_PER_DAY for everyone between them.
const SIGNUP_CODES_PER_CONNECTION_DAY = 25;
const SIGNUP_CODES_PER_NETWORK_DAY = 50;
// While a code for an address is being sent, no other is.
const CODE_SENDING_SECONDS = 10;
// The engine, signing in through the device flow. The only client of it.
const ENGINE_CLIENT = "umbratic-engine";
const DEVICE_CODE_RE = /^[A-Za-z0-9_-]{16,200}$/;

/** The code Better Auth made for an address, handed from its hook to requestSignInCode, which sends it (as in Relua). */
const madeCodes = new Map<string, string>();
/** Addresses whose account Better Auth made during a sign-in now in progress, for the log's new_account only. */
const madeAccounts = new Set<string>();

/**
 * Better Auth's rate limit, kept in its own rateLimit table under a keyed hash of its key (limits.ts limitKey, kind
 * "b"), counted in one statement so requests made at the same moment cannot each be told there is room.
 */
function rateLimitStorage(env: Env): NonNullable<NonNullable<BetterAuthOptions["rateLimit"]>["customStorage"]> {
  return {
    consume: async (key, rule) => {
      const who = await limitKey(env, "b", key);
      const now = Date.now();
      const windowMs = rule.window * 1000;
      const counted = await env.DB.prepare(
        `insert into "rateLimit" ("id", "key", "count", "lastRequest") values (?1, ?2, 1, ?3)
         on conflict ("key") do update set
           "count" = case when ?3 - "rateLimit"."lastRequest" >= ?4 then 1 else "rateLimit"."count" + 1 end,
           "lastRequest" = ?3
         where ?3 - "rateLimit"."lastRequest" >= ?4 or "rateLimit"."count" < ?5
         returning "count"`,
      )
        .bind(crypto.randomUUID(), who, now, windowMs, rule.max)
        .first();
      if (counted) return { allowed: true, retryAfter: null };
      const row = await env.DB.prepare(`select "lastRequest" from "rateLimit" where "key" = ?`).bind(who).first<{ lastRequest: number }>();
      const left = row ? Number(row.lastRequest) + windowMs - now : 0;
      return { allowed: false, retryAfter: Math.max(1, Math.ceil(left / 1000)) };
    },
  };
}

function takeNewAccount(email: string): boolean {
  return madeAccounts.delete(email.toLowerCase());
}

function createAuth(env: Env) {
  return betterAuth({
    appName: "Umbratic",
    baseURL: env.PUBLIC_URL,
    basePath: "/api/auth",
    secret: env.BETTER_AUTH_SECRET,
    trustedOrigins: [env.PUBLIC_URL],
    database: env.DB,
    emailAndPassword: { enabled: false },
    session: { expiresIn: 30 * DAY, updateAge: DAY },
    rateLimit: {
      enabled: true,
      customStorage: rateLimitStorage(env),
      window: 60,
      max: 100,
      customRules: {
        "/email-otp/send-verification-otp": { window: 600, max: 20 },
        "/sign-in/email-otp": { window: 600, max: 30 },
        "/email-otp/check-verification-otp": { window: 600, max: 10 },
        "/device/code": { window: 600, max: 20 },
        // One request every five seconds for the ten minutes a sign-in lasts, with room for a second computer.
        "/device/token": { window: 600, max: 300 },
        "/device/approve": { window: 600, max: 20 },
        "/device/deny": { window: 600, max: 20 },
      },
    },
    advanced: {
      ipAddress: { ipAddressHeaders: ["cf-connecting-ip"], ipv6Subnet: 64 },
      database: { joins: true, validateSchema: false },
    },
    telemetry: { enabled: false },
    // Better Auth's own messages can quote an address or a token: only that it wrote one, and how serious, is logged.
    logger: { level: "warn", log: (level) => log("error", { where: "better-auth", level }) },
    databaseHooks: {
      user: {
        create: {
          after: async (user) => {
            madeAccounts.add(user.email.toLowerCase());
          },
        },
      },
      // A session never keeps the IP address or the User-Agent it was made from.
      session: {
        create: { before: async () => ({ data: { ipAddress: null, userAgent: null } }) },
        update: {
          before: async (session) =>
            "ipAddress" in session || "userAgent" in session ? { data: { ipAddress: null, userAgent: null } } : undefined,
        },
      },
    },
    plugins: [
      emailOTP({
        otpLength: 6,
        expiresIn: OTP_EXPIRES_IN,
        allowedAttempts: OTP_ATTEMPTS,
        storeOTP: "hashed",
        disableSignUp: false,
        // Nothing is sent here: requestSignInCode sends the code once Better Auth has stored it.
        sendVerificationOTP: async ({ email, otp, type }) => {
          if (type !== "sign-in") return;
          madeCodes.set(email.toLowerCase(), otp);
        },
      }),
      bearer(),
      // RFC 8628: the engine shows a short code and opens /device, where the signed-in person compares and approves it.
      deviceAuthorization({
        expiresIn: "10m",
        interval: "5s",
        userCodeLength: 8,
        verificationUri: "/device",
        validateClient: (clientId) => clientId === ENGINE_CLIENT,
      }),
    ],
  });
}

type Auth = ReturnType<typeof createAuth>;
let cached: { env: Env; auth: Auth } | null = null;

/** One Better Auth instance per isolate (rebuilt only if the env object changes). */
export function getAuth(env: Env): Auth {
  if (!cached || cached.env !== env) cached = { env, auth: createAuth(env) };
  return cached.auth;
}

export function parseAddress(from: string): { email: string; name: string } | string {
  const m = /^\s*(.*?)\s*<([^>]+)>\s*$/.exec(from);
  if (m && m[1]) return { name: m[1], email: m[2]! };
  return m ? m[2]! : from.trim();
}

async function capture(env: Env, to: string, subject: string, text: string): Promise<void> {
  await env.DB.prepare("insert into outbox (recipient, subject, body, created_at) values (?, ?, ?, ?)")
    .bind(to, subject, text, nowSeconds())
    .run();
}

async function sendCode(env: Env, to: string, code: string): Promise<void> {
  const subject = `Your Umbratic sign-in code: ${code}`;
  const text = `Enter this code to sign in to Umbratic: ${code}\n\nIt expires in 10 minutes. If you did not ask for it, ignore this email.\n`;
  if (env.EMAIL_MODE !== "send") return capture(env, to, subject, text);
  const html =
    `<!doctype html><html><body style="font-family:-apple-system,Segoe UI,Helvetica,Arial,sans-serif;font-size:16px;line-height:1.5;color:#111">` +
    `<p>Enter this code to sign in to Umbratic:</p>` +
    `<p style="font-size:28px;font-weight:600;letter-spacing:4px">${code}</p>` +
    `<p>It expires in 10 minutes. If you did not ask for it, ignore this email.</p>` +
    `</body></html>`;
  await sendMail(env, { to, from: parseAddress(env.EMAIL_FROM), subject, text, html });
}

/** Says, once, that the account is gone, so a deletion its owner did not ask for does not pass unnoticed. */
export async function sendDeleted(env: Env, to: string): Promise<void> {
  const subject = "Your Umbratic account was deleted";
  const text =
    `Your Umbratic account for remote control was deleted, and every phone paired with it was removed.\n\n` +
    `This cannot be undone. If it was not you, sign in again and pair your phones again.\n`;
  if (env.EMAIL_MODE !== "send") return capture(env, to, subject, text);
  await sendMail(env, { to, from: parseAddress(env.EMAIL_FROM), subject, text });
}

export interface SignedInUser {
  id: string;
  email: string;
  /** Whether the request was signed in with a bearer token (the engine) rather than a cookie (the pages). */
  bearer: boolean;
}

/** The signed-in user (session cookie or Authorization: Bearer), or null. */
export async function getUser(request: Request, env: Env): Promise<SignedInUser | null> {
  const cookie = request.headers.get("cookie");
  const authz = request.headers.get("authorization");
  if (!cookie && !authz) return null;
  try {
    const result = await getAuth(env).api.getSession({ headers: request.headers });
    if (!result) return null;
    return { id: result.user.id, email: result.user.email, bearer: authz !== null };
  } catch {
    return null;
  }
}

/** The signed-in user of a request to the signed-in API: 600 requests a minute per account. */
export async function requireAccount(request: Request, env: Env): Promise<SignedInUser> {
  const user = await getUser(request, env);
  if (!user) throw unauthorized();
  if (!(await env.API_LIMITER.limit({ key: user.id })).success) {
    log("limit_hit", { limiter: "api" });
    throw new HttpError(429, "rate_limited", "Too many requests. Wait a minute and try again.");
  }
  return user;
}

/** Clones `request` with `cf-connecting-ip` normalized to its /64 network address, so rotating IPv6 host bits cannot bypass Better Auth's rate limits. */
export function withNormalizedIp(request: Request): Request {
  const raw = request.headers.get("cf-connecting-ip");
  if (!raw) return request;
  const ip = connectionKey(raw).replace(/\/64$/, "");
  if (ip === raw) return request;
  const headers = new Headers(request.headers);
  headers.set("cf-connecting-ip", ip);
  return new Request(request, { headers });
}

/** Calls one of Better Auth's own routes through its handler, so its rate limits apply. */
function callAuthRoute(env: Env, request: Request, path: string, body: unknown): Promise<Response> {
  const headers = new Headers({ "Content-Type": "application/json" });
  const ip = request.headers.get("cf-connecting-ip");
  if (ip) headers.set("cf-connecting-ip", ip);
  const url = new URL(`/api/auth${path}`, env.PUBLIC_URL);
  return getAuth(env).handler(withNormalizedIp(new Request(url, { method: "POST", headers, body: JSON.stringify(body) })));
}

const rateLimited = () => errorResponse(429, "rate_limited", "Too many attempts. Wait a few minutes and try again.");

/** Seconds until a new code may be sent for `email`, or 0 when one may be sent now. */
async function resendWait(env: Env, email: string): Promise<number> {
  const ctx = await getAuth(env).$context;
  const row = await ctx.internalAdapter.findVerificationValue(`sign-in-otp-${email}`);
  if (!row) return 0;
  const now = Date.now();
  const expires = new Date(row.expiresAt).getTime();
  const created = new Date(row.createdAt).getTime();
  if (!(expires > now) || !Number.isFinite(created)) return 0;
  const left = created + CODE_RESEND_AFTER * 1000 - now;
  return left > 0 ? Math.max(1, Math.ceil(left / 1000)) : 0;
}

async function recentWait(env: Env, recent: string, now: number): Promise<number> {
  const until = await lockUntil(env, recent);
  return Math.min(CODE_RESEND_AFTER, Math.max(1, (until ?? now + CODE_RESEND_AFTER) - now));
}

const TURNSTILE_VERIFY_URL = "https://challenges.cloudflare.com/turnstile/v0/siteverify";
const TURNSTILE_TIMEOUT_MS = 5000;
const TURNSTILE_TOKEN_MAX = 4096;
const TURNSTILE_FAILED = "Please complete the verification check and try again.";

/** Verifies a Cloudflare Turnstile token before a sign-in code is emailed. Null when verified or when Turnstile is off. */
async function verifyTurnstile(env: Env, request: Request, token: unknown): Promise<Response | null> {
  const secret = env.TURNSTILE_SECRET_KEY?.trim();
  if (!secret) return null;
  if (typeof token !== "string" || token.length < 1 || token.length > TURNSTILE_TOKEN_MAX) {
    return errorResponse(400, "invalid", TURNSTILE_FAILED);
  }
  const form = new URLSearchParams({ secret, response: token });
  const ip = request.headers.get("cf-connecting-ip")?.trim();
  if (ip) form.set("remoteip", ip);
  const unavailable = () => errorResponse(503, "unavailable", "Verification is not available right now. Try again in a moment.");
  let res: Response;
  try {
    res = await fetch(TURNSTILE_VERIFY_URL, {
      method: "POST",
      headers: { "Content-Type": "application/x-www-form-urlencoded" },
      body: form.toString(),
      signal: AbortSignal.timeout(TURNSTILE_TIMEOUT_MS),
    });
  } catch (e) {
    log("error", { where: "turnstile", ...errorFields(e) });
    return unavailable();
  }
  if (!res.ok) {
    await res.body?.cancel().catch(() => {});
    log("error", { where: "turnstile", status: res.status });
    return unavailable();
  }
  let data: unknown;
  try {
    data = await res.json();
  } catch (e) {
    log("error", { where: "turnstile", ...errorFields(e) });
    return unavailable();
  }
  if (!isObject(data) || data.success !== true) {
    log("limit_hit", { limiter: "turnstile" });
    return errorResponse(400, "invalid", TURNSTILE_FAILED);
  }
  return null;
}

type CodeRequest =
  | { kind: "sent" }
  | { kind: "waiting"; resendIn: number }
  | { kind: "limited"; response: Response }
  | { kind: "failed" }
  | { kind: "unavailable" };

/**
 * Asks for a sign-in code for `email` (normalized), as Relua does: nothing within two minutes of the last code; else the
 * code is counted before it is sent, per address, per connecting address and, for an address with no account yet,
 * against the day's cap for new addresses (SIGNUP_CODES_PER_DAY). A code that was not sent after all is not counted.
 */
async function requestSignInCode(env: Env, request: Request, email: string): Promise<CodeRequest> {
  const wait = await resendWait(env, email);
  if (wait > 0) return { kind: "waiting", resendIn: wait };
  const ip = connectingIp(request);
  const network = networkKey(ip);
  const sending = await limitKey(env, "l", email);
  const recent = await limitKey(env, "w", email);
  const rules: Rule[] = [
    { who: sending, max: 1, seconds: CODE_SENDING_SECONDS, name: "code_sending" },
    { who: recent, max: 1, seconds: CODE_RESEND_AFTER, name: "code_recent" },
    {
      who: await limitKey(env, "i", `${email} ${connectionKey(ip)}`),
      max: CODES_PER_ADDRESS_DAY,
      seconds: DAY,
      name: "codes_per_address_and_connection",
    },
    { who: await limitKey(env, "e", email), max: CODES_PER_ADDRESS_ALL_DAY, seconds: DAY, name: "codes_per_address" },
    { who: await limitKey(env, "a", connectionKey(ip)), max: CODES_PER_CONNECTION_DAY, seconds: DAY, name: "codes_per_connection" },
  ];
  if (network) rules.push({ who: await limitKey(env, "n", network), max: CODES_PER_NETWORK_DAY, seconds: DAY, name: "codes_per_network" });
  const known = await env.DB.prepare(`select 1 from "user" where lower(email) = ?`).bind(email).first();
  if (!known) {
    rules.push({
      who: await limitKey(env, "A", connectionKey(ip)),
      max: SIGNUP_CODES_PER_CONNECTION_DAY,
      seconds: DAY,
      name: "signup_codes_per_connection",
    });
    if (network) rules.push({ who: await limitKey(env, "N", network), max: SIGNUP_CODES_PER_NETWORK_DAY, seconds: DAY, name: "signup_codes_per_network" });
    rules.push({ who: await limitKey(env, "g", "new"), max: signupCodesPerDay(env), seconds: DAY, name: "signup_codes_per_day" });
  }
  const now = nowSeconds();
  const reserved = await reserve(env, rules, now);
  const since = reserved ? await resendWait(env, email) : 0;
  if (reserved && since > 0) {
    await release(env, reserved);
    return { kind: "waiting", resendIn: since };
  }
  if (!reserved) {
    const full = await fullRule(env, rules, now);
    if (full <= 0) return { kind: "waiting", resendIn: CODE_RESEND_AFTER };
    if (rules[full]!.who === recent) return { kind: "waiting", resendIn: await recentWait(env, recent, now) };
    log("limit_hit", { limiter: rules[full]!.name });
    // One wording for every daily limit, so a caller cannot tell whether an address has an account.
    return { kind: "limited", response: errorResponse(429, "rate_limited", "Too many codes were sent today. Try again tomorrow.") };
  }
  let res: Response;
  let otp: string | undefined;
  try {
    res = await callAuthRoute(env, request, "/email-otp/send-verification-otp", { email, type: "sign-in" });
  } finally {
    otp = madeCodes.get(email);
    madeCodes.delete(email);
  }
  if (res.status === 429) {
    await release(env, reserved);
    log("limit_hit", { limiter: "better_auth" });
    return { kind: "limited", response: rateLimited() };
  }
  if (!res.ok) {
    await release(env, reserved);
    let error: unknown;
    try {
      error = ((await res.json()) as { code?: unknown }).code;
    } catch {
      error = undefined;
    }
    log("error", { where: "send-verification-otp", status: res.status, ...errorFields({ code: error }) });
    return { kind: "failed" };
  }
  try {
    if (otp === undefined) throw { code: "no_code" };
    await sendCode(env, email, otp);
  } catch (e) {
    log("error", { where: "sign-in email", ...errorFields(e) });
    await release(env, reserved);
    try {
      await env.DB.prepare(`delete from "verification" where "identifier" = ?`).bind(`sign-in-otp-${email}`).run();
    } catch (e2) {
      log("error", { where: "removing an unsent code", ...errorFields(e2) });
    }
    return { kind: "unavailable" };
  }
  await forget(env, sending, reserved);
  log("signin_code_sent");
  return { kind: "sent" };
}

// POST /api/auth/email-otp/send-verification-otp, taken before Better Auth's handler (index.ts): a sign-in code is
// asked for through requestSignInCode and nothing else is.
export async function sendSignInCode(request: Request, env: Env): Promise<Response> {
  const origin = request.headers.get("origin");
  if (origin !== null && origin !== new URL(env.PUBLIC_URL).origin) {
    return errorResponse(403, "invalid", "Cross-origin request refused.");
  }
  const body = await readJson(request);
  if (!isObject(body) || body.type !== "sign-in") throw invalid("Only sign-in codes are sent.");
  const email = normalizeEmail(body.email);
  if (!email) throw invalid("Enter a valid email address.");
  const turnstileFailure = await verifyTurnstile(env, request, body.turnstile_token);
  if (turnstileFailure) return turnstileFailure;
  const result = await requestSignInCode(env, request, email);
  switch (result.kind) {
    case "waiting":
      return json({ success: true, sent: false, resend_in: result.resendIn });
    case "limited":
      return result.response;
    case "failed":
      return errorResponse(400, "invalid", "The code could not be sent.");
    case "unavailable":
      return errorResponse(503, "unavailable", "The code could not be sent. Try again in a moment.");
    case "sent":
      return json({ success: true, sent: true, resend_in: CODE_RESEND_AFTER });
  }
}

// POST /api/auth/sign-in/email-otp, taken before Better Auth's handler only to log the sign-in and to forget the two
// minutes since its code was sent. The request goes to Better Auth unchanged.
export async function signInWithCode(request: Request, env: Env): Promise<Response> {
  const body = await readJson(request.clone());
  const email = isObject(body) ? normalizeEmail(body.email) : null;
  let res: Response;
  let fresh = false;
  try {
    res = await getAuth(env).handler(withNormalizedIp(request));
  } finally {
    fresh = email !== null && takeNewAccount(email);
  }
  if (res.ok) log("signin", { new_account: fresh });
  if (res.ok && email !== null) await clearLock(env, await limitKey(env, "w", email));
  if (res.status === 429) log("limit_hit", { limiter: "better_auth" });
  return res;
}

// POST /api/app/device/code
export async function deviceCode(request: Request, env: Env): Promise<Response> {
  const res = await callAuthRoute(env, request, "/device/code", { client_id: ENGINE_CLIENT });
  if (res.status === 429) {
    log("limit_hit", { limiter: "better_auth" });
    return rateLimited();
  }
  if (!res.ok) {
    log("error", { where: "device/code", status: res.status });
    throw new HttpError(500, "internal", "Something went wrong.");
  }
  const data = (await res.json()) as { device_code: string; user_code: string; expires_in: number; interval: number };
  // The page shows the code beside the computer's request, to be compared with what the computer shows; approving
  // still needs the person signed in on that page.
  const url = new URL("/device", env.PUBLIC_URL);
  url.searchParams.set("code", data.user_code);
  return json({
    deviceCode: data.device_code,
    userCode: data.user_code,
    verificationUrl: url.toString(),
    expiresIn: data.expires_in,
    interval: data.interval,
  });
}

// POST /api/app/device/token
export async function deviceToken(request: Request, env: Env): Promise<Response> {
  const body = await readJson(request);
  const code = isObject(body) && typeof body.deviceCode === "string" ? body.deviceCode : "";
  if (!DEVICE_CODE_RE.test(code)) throw invalid("Invalid device code.");
  const res = await callAuthRoute(env, request, "/device/token", {
    grant_type: "urn:ietf:params:oauth:grant-type:device_code",
    device_code: code,
    client_id: ENGINE_CLIENT,
  });
  if (res.status === 429) {
    log("limit_hit", { limiter: "better_auth" });
    return errorResponse(429, "slow_down", "Asked too often. Wait a little longer between tries.");
  }
  if (!res.ok) {
    let error = "";
    try {
      error = ((await res.json()) as { error?: string }).error ?? "";
    } catch {
      // Not JSON: a failure below.
    }
    if (error === "authorization_pending") return errorResponse(400, "authorization_pending", "Waiting for approval in the browser.");
    if (error === "slow_down") return errorResponse(429, "slow_down", "Asked too often. Wait a little longer between tries.");
    if (error === "access_denied") return errorResponse(403, "access_denied", "Signing in was denied in the browser.");
    if (error === "expired_token" || error === "invalid_grant") {
      return errorResponse(410, "expired_token", "That sign-in has expired. Start again.");
    }
    log("error", { where: "device/token", status: res.status, ...errorFields({ code: error }) });
    throw new HttpError(500, "internal", "Something went wrong.");
  }
  const data = (await res.json()) as { access_token: string };
  const session = await getAuth(env).api.getSession({ headers: new Headers({ authorization: `Bearer ${data.access_token}` }) });
  if (!session) throw new HttpError(500, "internal", "Something went wrong.");
  log("engine_signed_in");
  return json({ token: data.access_token, email: session.user.email });
}

// POST /api/app/sign-out
export async function engineSignOut(request: Request, env: Env): Promise<Response> {
  const user = await getUser(request, env);
  if (!user || !user.bearer) throw unauthorized();
  try {
    await getAuth(env).api.signOut({ headers: request.headers });
  } catch {
    throw unauthorized();
  }
  log("signout");
  return json({});
}
