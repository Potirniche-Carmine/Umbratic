// The account's computers and pairings (docs/remote.md "Accounts"). Every query names the signed-in account, so one
// account never reaches another's device or pairing: an id that is someone else's is answered as one that does not exist.
import type { SignedInUser } from "./auth";
import { requireAccount } from "./auth";
import type { Env, Limits } from "./env";
import { limits as readLimits } from "./env";
import { DAY, limitKey, reserve } from "./limits";
import { HttpError, DEVICE_ID_RE, deviceName, errorResponse, fromBase64url, invalid, isObject, json, notFound, randomId, readJson, base64url } from "./http";
import { errorFields, log } from "./log";

/** How long a pairing may wait to be claimed. */
export const PAIRING_TTL_MS = 5 * 60 * 1000;
// Pairings an account makes in any 24 hours, and computers it registers: far above what a person does, low enough
// that rows cannot be piled up.
const PAIRINGS_PER_DAY = 50;
const DESKTOPS_PER_DAY = 20;
const MAX_DESKTOPS = 20;

const limitsOf = (env: Env): Limits => {
  const l = readLimits(env);
  if (!l) throw new HttpError(503, "unavailable", "Remote control is not available right now.");
  return l;
};

// GET /api/me
export async function me(request: Request, env: Env): Promise<Response> {
  const user = await requireAccount(request, env);
  return json({ email: user.email, plan: "free", limits: limitsOf(env) });
}

// PUT /api/desktop
export async function putDesktop(request: Request, env: Env): Promise<Response> {
  const user = await requireAccount(request, env);
  const body = await readJson(request);
  if (!isObject(body)) throw invalid("Expected an object.");
  const key = fromBase64url(body.publicKey, 32);
  if (!key) throw invalid("publicKey must be 32 bytes in base64url.");
  const name = deviceName(body.name);
  const publicKey = base64url(key);
  const known = await env.DB.prepare("update device set name = ? where user_id = ? and public_key = ? returning id")
    .bind(name, user.id, publicKey)
    .first<{ id: string }>();
  if (known) return json({ deviceId: known.id });
  const counted = await reserve(env, [{ who: await limitKey(env, "d", user.id), max: DESKTOPS_PER_DAY, seconds: DAY }], Math.floor(Date.now() / 1000));
  if (!counted) {
    log("limit_hit", { limiter: "desktops_per_day" });
    throw new HttpError(429, "rate_limited", "Too many computers were added today. Try again tomorrow.");
  }
  const id = randomId(16);
  // The same key put twice at the same moment makes one row: the second insert does nothing and the row is read back.
  const row = await env.DB.prepare(
    `insert into device (id, user_id, public_key, name, created_at)
     select ?1, ?2, ?3, ?4, ?5 where (select count(*) from device where user_id = ?2) < ?6
     on conflict (user_id, public_key) do update set name = excluded.name
     returning id`,
  )
    .bind(id, user.id, publicKey, name, Date.now(), MAX_DESKTOPS)
    .first<{ id: string }>();
  if (!row) throw new HttpError(409, "too_many_computers", `An account can have at most ${MAX_DESKTOPS} computers.`);
  log("desktop_added");
  return json({ deviceId: row.id });
}

/** SQL for the phones an account has paired: claimed and not revoked. `user` is a placeholder such as "?1". */
const phonesOf = (user: string) =>
  `(select count(*) from pairing q where q.user_id = ${user} and q.phone_key is not null and q.revoked_at is null)`;

// POST /api/pairings
export async function createPairing(request: Request, env: Env): Promise<Response> {
  const user = await requireAccount(request, env);
  const max = limitsOf(env).maxPhones;
  const body = await readJson(request);
  if (!isObject(body)) throw invalid("Expected an object.");
  const deviceId = typeof body.deviceId === "string" && DEVICE_ID_RE.test(body.deviceId) ? body.deviceId : null;
  const hash = fromBase64url(body.claimHash, 32);
  if (!deviceId) throw notFound("No such computer.");
  if (!hash) throw invalid("claimHash must be 32 bytes in base64url.");
  const device = await env.DB.prepare("select 1 from device where id = ? and user_id = ?").bind(deviceId, user.id).first();
  if (!device) throw notFound("No such computer.");
  const phones = await env.DB.prepare(`select ${phonesOf("?1")} as n`).bind(user.id).first<{ n: number }>();
  if ((phones?.n ?? 0) >= max) return tooManyPhones(max);
  const counted = await reserve(env, [{ who: await limitKey(env, "p", user.id), max: PAIRINGS_PER_DAY, seconds: DAY }], Math.floor(Date.now() / 1000));
  if (!counted) {
    log("limit_hit", { limiter: "pairings_per_day" });
    throw new HttpError(429, "rate_limited", "Too many pairings were started today. Try again tomorrow.");
  }
  const pairingId = randomId(16);
  const expiresAt = Date.now() + PAIRING_TTL_MS;
  await env.DB.prepare("insert into pairing (id, user_id, device_id, claim_hash, expires_at) values (?, ?, ?, ?, ?)")
    .bind(pairingId, user.id, deviceId, base64url(hash), expiresAt)
    .run();
  log("pairing_started");
  return json({ pairingId, expiresAt });
}

const tooManyPhones = (max: number) =>
  errorResponse(409, "too_many_phones", `An account can have at most ${max} phones. Remove one to pair another.`);

/** The account's paired phones, newest first. */
export async function listPairingsData(env: Env, user: SignedInUser) {
  const { results } = await env.DB.prepare(
    `select p.id, p.device_id, p.phone_name, p.claimed_at, d.name as device_name from pairing p join device d on d.id = p.device_id
     where p.user_id = ? and p.phone_key is not null and p.revoked_at is null order by p.claimed_at desc`,
  )
    .bind(user.id)
    .all<{ id: string; device_id: string; phone_name: string; claimed_at: number; device_name: string }>();
  return results.map((r) => ({
    pairingId: r.id,
    deviceId: r.device_id,
    phoneName: r.phone_name,
    pairedAt: r.claimed_at,
    deviceName: r.device_name,
  }));
}

// GET /api/pairings
export async function listPairings(request: Request, env: Env): Promise<Response> {
  const user = await requireAccount(request, env);
  return json({ pairings: await listPairingsData(env, user) });
}

/** Tells a pairing's room that it is gone, which closes both ends with 4403. True once the room has heard it. */
export async function tellRoom(env: Env, pairingId: string): Promise<boolean> {
  try {
    await env.ROOM.getByName(pairingId).revoke();
    await env.DB.prepare("delete from room_revoke where pairing_id = ?").bind(pairingId).run();
    return true;
  } catch (e) {
    log("error", { where: "telling a room it was revoked", ...errorFields(e) });
    return false;
  }
}

// DELETE /api/pairings/:id
export async function deletePairing(request: Request, env: Env, id: string): Promise<Response> {
  const user = await requireAccount(request, env);
  const now = Date.now();
  // Marked revoked first, so the room is refused at once (index.ts), then the room is told, which closes both ends.
  // Asked again for a pairing already revoked, the room is told again: that is how a revocation the room missed is
  // finished (and the hourly clean-up tries too, cron.ts).
  const [row] = await env.DB.batch([
    env.DB.prepare("update pairing set revoked_at = coalesce(revoked_at, ?1) where id = ?2 and user_id = ?3 returning id").bind(now, id, user.id),
    env.DB.prepare(
      "insert into room_revoke (pairing_id, created_at) select id, ?1 from pairing where id = ?2 and user_id = ?3 on conflict do nothing",
    ).bind(now, id, user.id),
  ]);
  if ((row?.results.length ?? 0) === 0) throw notFound("No such pairing.");
  if (!(await tellRoom(env, id))) {
    throw new HttpError(503, "unavailable", "The phone was removed, but the relay could not reach it yet. Try again.");
  }
  log("pairing_revoked");
  return json({});
}

const CLAIM_REFUSED = "This pairing code is not valid. Show a new code on your computer.";

// POST /api/pairings/:id/claim, by a phone, with no account: the claim proves it read the QR.
export async function claimPairing(request: Request, env: Env, id: string): Promise<Response> {
  const max = limitsOf(env).maxPhones;
  const body = await readJson(request);
  if (!isObject(body)) throw invalid("Expected an object.");
  const claim = fromBase64url(body.claim, 32);
  const key = fromBase64url(body.publicKey, 32);
  if (!claim) throw notFound(CLAIM_REFUSED);
  if (!key) throw invalid("publicKey must be 32 bytes in base64url.");
  const name = deviceName(body.name);
  const claimHash = base64url(new Uint8Array(await crypto.subtle.digest("SHA-256", claim)));
  const phoneKey = base64url(key);
  const now = Date.now();
  // One statement takes the pairing, so of two phones claiming at the same moment exactly one does. It checks the claim,
  // the time, that no phone took it yet, and the account's phones, all at once.
  const taken = await env.DB.prepare(
    `update pairing set phone_key = ?1, phone_name = ?2, claimed_at = ?3
     where id = ?4 and claim_hash = ?5 and expires_at > ?3 and phone_key is null and revoked_at is null
       and ${phonesOf("pairing.user_id")} < ?6
     returning id`,
  )
    .bind(phoneKey, name, now, id, claimHash, max)
    .first();
  if (taken) {
    log("pairing_claimed");
    return json({});
  }
  // Why not: told only to the holder of the right claim, so a wrong one learns nothing of the pairing.
  const row = await env.DB.prepare("select claim_hash, expires_at, phone_key, revoked_at, user_id from pairing where id = ?")
    .bind(id)
    .first<{ claim_hash: string; expires_at: number; phone_key: string | null; revoked_at: number | null; user_id: string }>();
  if (!row || !timingSafeEqual(row.claim_hash, claimHash) || row.revoked_at !== null) {
    log("limit_hit", { limiter: "wrong_claim" });
    throw notFound(CLAIM_REFUSED);
  }
  if (row.phone_key === phoneKey) return json({});
  if (row.phone_key !== null) return errorResponse(409, "taken", "Another phone already used this pairing code.");
  if (row.expires_at <= now) return errorResponse(410, "expired", "This pairing code has expired. Show a new code on your computer.");
  return tooManyPhones(max);
}

function timingSafeEqual(a: string, b: string): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
}

