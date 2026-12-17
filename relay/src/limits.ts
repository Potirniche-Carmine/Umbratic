// Limits counted over seconds, minutes, hours and a day, taken from Relua's API. The Workers rate limiters
// (wrangler.jsonc) only count 10 or 60 seconds and only roughly, so anything that sends an email or writes rows that
// pile up is also counted here, exactly:
//   - limit_lock: O(1) short cooldown locks (rules with seconds < 3600, max = 1), such as code_sending (10s) and
//     code_recent (120s).
//   - limit_bucket: hourly buckets (Math.floor(now / 3600)) for longer windows (rules with seconds >= 3600), so a 24h
//     check sums at most 25 rows instead of scanning thousands of per-event rows.
//
// `who` is never an email address or a connecting address itself: it is a kind, a colon, and the base64url HMAC-SHA256,
// keyed with BETTER_AUTH_SECRET, of what is counted. The kinds:
//   e  a sign-in code emailed to this address            a  a sign-in code asked from this connecting address
//   n  the same, for the IPv6 /48 the address is in      g  a sign-in code emailed to an address with no account yet
//   l  a sign-in code being sent to this address right now
//   A  a sign-in code emailed to an address with no account yet, asked from this connecting address
//   N  the same, for the IPv6 /48 the connecting address is in
//   i  a sign-in code emailed to this address, asked from this connecting address
//   w  a sign-in code emailed to this address in the last two minutes, forgotten once a code for it signs in
//   p  a pairing made by this account (api.ts createPairing)
//   d  a computer registered by this account (api.ts putDesktop)
//   b  Better Auth's own count of requests to one of its routes from this connecting address (not in limit_bucket:
//      the key of its row in the rateLimit table, auth.ts rateLimitStorage)
import type { Env } from "./env";
import { base64url } from "./http";
import { errorFields, log } from "./log";

export const MINUTE = 60;
export const HOUR = 60 * MINUTE;
export const DAY = 24 * HOUR;

/** Hourly bucket index for a Unix timestamp in seconds. */
export const hourBucket = (seconds: number): number => Math.floor(seconds / HOUR);

export type LimitKind = "e" | "a" | "n" | "g" | "A" | "N" | "l" | "i" | "w" | "p" | "d" | "b";

let hmacCache: { secret: string; key: Promise<CryptoKey> } | null = null;

function hmacKey(env: Env): Promise<CryptoKey> {
  const secret = env.BETTER_AUTH_SECRET;
  if (hmacCache && hmacCache.secret === secret) return hmacCache.key;
  const key = crypto.subtle.importKey("raw", new TextEncoder().encode(secret), { name: "HMAC", hash: "SHA-256" }, false, [
    "sign",
  ]);
  hmacCache = { secret, key };
  key.catch(() => {
    if (hmacCache?.key === key) hmacCache = null;
  });
  return key;
}

/** The key an event is counted under: the kind and a keyed hash of `value`, never `value` itself. */
export async function limitKey(env: Env, kind: LimitKind, value: string): Promise<string> {
  const mac = await crypto.subtle.sign("HMAC", await hmacKey(env), new TextEncoder().encode(value));
  return `${kind}:${base64url(new Uint8Array(mac))}`;
}

/** The eight groups of an IPv6 address in lowercase hex without leading zeros, or null for anything else. */
function ipv6Groups(ip: string): string[] | null {
  const value = ip.trim().toLowerCase();
  if (!value.includes(":")) return null;
  const address = value.replace(/%.*$/, "");
  const halves = address.split("::");
  if (halves.length > 2) return null;
  const groups = (part: string): string[] | null => {
    if (part === "") return [];
    const out: string[] = [];
    const items = part.split(":");
    for (let i = 0; i < items.length; i++) {
      const g = items[i]!;
      if (i === items.length - 1 && g.includes(".")) {
        // An IPv4 address in the last 32 bits counts as two groups.
        const v4 = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(g);
        if (!v4 || v4.slice(1).some((n) => Number(n) > 255)) return null;
        const b = v4.slice(1).map(Number);
        out.push(((b[0]! << 8) | b[1]!).toString(16), ((b[2]! << 8) | b[3]!).toString(16));
      } else if (/^[0-9a-f]{1,4}$/.test(g)) {
        out.push(parseInt(g, 16).toString(16));
      } else {
        return null;
      }
    }
    return out;
  };
  const head = groups(halves[0]!);
  const tail = halves.length === 2 ? groups(halves[1]!) : [];
  if (!head || !tail) return null;
  const missing = 8 - head.length - tail.length;
  if (halves.length === 2 ? missing < 1 : missing !== 0) return null;
  return [...head, ...Array<string>(missing).fill("0"), ...tail];
}

/**
 * What a per-connection count is keyed on: an IPv4 address whole, an IPv6 address by its /64 (the first four groups,
 * with "::" expanded), since one connection is usually given a whole /64. Anything else is used as it is.
 */
export function connectionKey(ip: string): string {
  const all = ipv6Groups(ip);
  return all ? `${all.slice(0, 4).join(":")}::/64` : ip.trim().toLowerCase();
}

/**
 * The /48 an IPv6 address is in, or null for an IPv4 address: one customer is often given a whole /48, which holds
 * 65,536 of the /64s that connectionKey counts by.
 */
export function networkKey(ip: string): string | null {
  const all = ipv6Groups(ip);
  return all ? `${all.slice(0, 3).join(":")}::/48` : null;
}

/** The connecting address of a request, as Cloudflare reports it. */
export const connectingIp = (request: Request) => request.headers.get("cf-connecting-ip") ?? "unknown";

/** At most `max` events under `who` in any `seconds`. Rules with `seconds < 3600` use `limit_lock` (cooldown); `>= 3600` use `limit_bucket`. */
export interface Rule {
  who: string;
  max: number;
  seconds: number;
  /** What the rule is called in the log's limit_hit line, when it refuses (log.ts). */
  name?: string;
}

/** Token returned by `reserve`, identifying the exact lock deadlines and bucket increments to undo on `release` or `forget`. */
export interface Reservation {
  bucket: number;
  buckets: string[];
  locks: { who: string; until: number }[];
}

const isLockRule = (r: Rule): boolean => r.seconds < HOUR;

function bucketConditions(bucketRules: Rule[], now: number, binds: (string | number)[]): string[] {
  return bucketRules.map((r) => {
    binds.push(r.who, hourBucket(now - r.seconds), r.max);
    const n = binds.length;
    return `coalesce((select sum(count) from limit_bucket where who = ?${n - 2} and bucket >= ?${n - 1}), 0) < ?${n}`;
  });
}

function lockConditions(lockRules: Rule[], nowIdx: number, binds: (string | number)[]): string[] {
  return lockRules.map((r) => {
    binds.push(r.who);
    const n = binds.length;
    return `not exists (select 1 from limit_lock where who = ?${n} and until > ?${nowIdx})`;
  });
}

/**
 * Atomically reserves one event under every rule's key if each rule has room, returning a `Reservation` token for
 * `release`/`forget`, or null when any rule is full.
 *
 * When a call has only bucket rules or only lock rules, it executes as a single atomic SQL statement. When a call has
 * both short cooldown locks and daily buckets, locks are acquired first (checking both locks and buckets in one
 * statement) and buckets are then incremented atomically (rolling back the locks if a concurrent request took the last
 * bucket slot in between), so concurrent requests can never race past either kind of limit.
 */
export async function reserve(env: Env, rules: Rule[], now: number): Promise<Reservation | null> {
  const curBucket = hourBucket(now);
  if (rules.length === 0) return { bucket: curBucket, buckets: [], locks: [] };

  const lockRules = rules.filter(isLockRule);
  const bucketRules = rules.filter((r) => !isLockRule(r));

  const lockMap = new Map<string, number>();
  for (const r of lockRules) {
    const until = now + r.seconds;
    const prev = lockMap.get(r.who);
    if (prev === undefined || until > prev) lockMap.set(r.who, until);
  }
  const lockTargets = [...lockMap.entries()].map(([who, until]) => ({ who, until }));
  const bucketKeys = [...new Set(bucketRules.map((r) => r.who))];

  if (lockTargets.length > 0) {
    const binds: (string | number)[] = [now];
    const values = lockTargets.map((l) => {
      binds.push(l.who, l.until);
      return `(?${binds.length - 1}, ?${binds.length})`;
    });
    const where = [...lockConditions(lockRules, 1, binds), ...bucketConditions(bucketRules, now, binds)];
    const { results } = await env.DB.prepare(
      `insert into limit_lock (who, until)
       select column1, column2 from (values ${values.join(", ")})
        where ${where.join(" and ")}
       on conflict (who) do update set until = excluded.until
       returning who`,
    )
      .bind(...binds)
      .all<{ who: string }>();
    if (results.length < lockTargets.length) return null;
  }

  if (bucketKeys.length > 0) {
    const binds: (string | number)[] = [curBucket];
    const values = bucketKeys.map((who) => {
      binds.push(who);
      return `(?${binds.length})`;
    });
    const where = bucketConditions(bucketRules, now, binds);
    const { results } = await env.DB.prepare(
      `insert into limit_bucket (who, bucket, count)
       select column1, ?1, 1 from (values ${values.join(", ")})
        where ${where.join(" and ")}
       on conflict (who, bucket) do update set count = limit_bucket.count + 1
       returning who`,
    )
      .bind(...binds)
      .all<{ who: string }>();
    if (results.length < bucketKeys.length) {
      if (lockTargets.length > 0) await release(env, { bucket: curBucket, buckets: [], locks: lockTargets });
      return null;
    }
  }

  return { bucket: curBucket, buckets: bucketKeys, locks: lockTargets };
}

/** Gives back what `reserve` counted, for something that was not sent after all. Never throws. */
export async function release(env: Env, reservation: Reservation | null): Promise<void> {
  if (!reservation) return;
  const statements: D1PreparedStatement[] = [];
  for (const lock of reservation.locks) {
    statements.push(env.DB.prepare("delete from limit_lock where who = ? and until = ?").bind(lock.who, lock.until));
  }
  for (const who of reservation.buckets) {
    statements.push(
      env.DB.prepare("update limit_bucket set count = count - 1 where who = ? and bucket = ? and count > 0").bind(
        who,
        reservation.bucket,
      ),
      env.DB.prepare("delete from limit_bucket where who = ? and bucket = ? and count <= 0").bind(who, reservation.bucket),
    );
  }
  if (statements.length === 0) return;
  try {
    await env.DB.batch(statements);
  } catch (e) {
    log("error", { where: "limit release", ...errorFields(e) });
  }
}

/** Releases only `who` from `reservation`, leaving the rest counted. Never throws. */
export async function forget(env: Env, who: string, reservation: Reservation): Promise<void> {
  const lock = reservation.locks.find((l) => l.who === who);
  const hasBucket = reservation.buckets.includes(who);
  const statements: D1PreparedStatement[] = [];
  if (lock) {
    statements.push(env.DB.prepare("delete from limit_lock where who = ? and until = ?").bind(lock.who, lock.until));
  }
  if (hasBucket) {
    statements.push(
      env.DB.prepare("update limit_bucket set count = count - 1 where who = ? and bucket = ? and count > 0").bind(
        who,
        reservation.bucket,
      ),
      env.DB.prepare("delete from limit_bucket where who = ? and bucket = ? and count <= 0").bind(who, reservation.bucket),
    );
  }
  if (statements.length === 0) return;
  try {
    await env.DB.batch(statements);
  } catch (e) {
    log("error", { where: "limit release", ...errorFields(e) });
  }
}

/** The Unix second a cooldown lock expires, or null if absent. */
export async function lockUntil(env: Env, who: string): Promise<number | null> {
  const row = await env.DB.prepare("select until from limit_lock where who = ?").bind(who).first<{ until: number }>();
  return row ? row.until : null;
}

/** Clears a specific cooldown lock unconditionally (e.g., forgetting the 2-minute resend wait after a sign-in succeeds). Never throws. */
export async function clearLock(env: Env, who: string): Promise<void> {
  try {
    await env.DB.prepare("delete from limit_lock where who = ?").bind(who).run();
  } catch (e) {
    log("error", { where: "limit release", ...errorFields(e) });
  }
}

/** After `reserve` answered null: the first rule that is full, or -1 when another request released room in between. */
export async function fullRule(env: Env, rules: Rule[], now: number): Promise<number> {
  if (rules.length === 0) return -1;
  const binds: (string | number)[] = [];
  const counts = rules.map((r, i) => {
    if (isLockRule(r)) {
      binds.push(r.who, now);
      return `(select exists(select 1 from limit_lock where who = ?${binds.length - 1} and until > ?${binds.length})) as c${i}`;
    }
    binds.push(r.who, hourBucket(now - r.seconds));
    return `coalesce((select sum(count) from limit_bucket where who = ?${binds.length - 1} and bucket >= ?${binds.length}), 0) as c${i}`;
  });
  const row = await env.DB.prepare(`select ${counts.join(", ")}`)
    .bind(...binds)
    .first<Record<string, number>>();
  return rules.findIndex((r, i) => (row?.[`c${i}`] ?? 0) >= r.max);
}
