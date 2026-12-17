import { tellRoom } from "./api";
import type { Env } from "./env";
import { nowSeconds } from "./env";
import { errorFields, log } from "./log";

const HOUR = 60 * 60;
const DAY = 24 * HOUR;
const DAY_MS = DAY * 1000;
// Rooms told in one run; the rest waits for the next hour.
const ROOMS_PER_RUN = 50;
// Housekeeping deletes at most this many rows a statement, and at most HOUSEKEEPING_CHUNKS statements per table a run.
const HOUSEKEEPING_ROWS = 2000;
const HOUSEKEEPING_CHUNKS = 10;
const BUDGET_MS = 20_000;

async function step(label: string, run: () => Promise<void>, failed: { n: number }): Promise<void> {
  try {
    await run();
  } catch (e) {
    failed.n++;
    log("error", { where: label, ...errorFields(e) });
  }
}

/**
 * Hourly clean-up. Pairings nobody claimed in time are ended, rooms that missed their revocation are told again, and
 * expired rows go. Each step is bounded, and one failing does not stop the rest.
 */
export async function runCron(env: Env): Promise<void> {
  const started = Date.now();
  const now = nowSeconds();
  const nowMs = now * 1000;
  const timeLeft = () => Date.now() < started + BUDGET_MS;
  const done: Record<string, number> = { unclaimed: 0, rooms_told: 0 };
  const failed = { n: 0 };
  try {
    // 1. Pairings past their five minutes with no phone: revoked, and their room (where a computer may still wait) told.
    await step("cron: ending unclaimed pairings failed", async () => {
      const [ended] = await env.DB.batch([
        env.DB.prepare(
          "update pairing set revoked_at = ?1 where phone_key is null and revoked_at is null and expires_at <= ?1 returning id",
        ).bind(nowMs),
      ]);
      const ids = (ended?.results ?? []) as { id: string }[];
      done.unclaimed = ids.length;
      if (ids.length > 0) {
        await env.DB.batch(
          ids.map(({ id }) => env.DB.prepare("insert into room_revoke (pairing_id, created_at) values (?, ?) on conflict do nothing").bind(id, nowMs)),
        );
      }
    }, failed);

    // 2. Rooms not yet told that their pairing is gone.
    await step("cron: telling rooms failed", async () => {
      const { results } = await env.DB.prepare("select pairing_id from room_revoke order by created_at limit ?")
        .bind(ROOMS_PER_RUN)
        .all<{ pairing_id: string }>();
      for (const { pairing_id } of results) {
        if (!timeLeft()) return;
        if (await tellRoom(env, pairing_id)) done.rooms_told!++;
      }
    }, failed);

    // 3. Housekeeping, each table on its own, in chunks. Better Auth's dates are ISO 8601 text, which compares as text.
    const isoNow = new Date(now * 1000).toISOString();
    const prunes: [field: string, sql: string, bound: string | number][] = [
      [
        "pruned_pairings",
        `delete from pairing where rowid in (select rowid from pairing where revoked_at is not null and revoked_at <= ?
           and id not in (select pairing_id from room_revoke) limit ${HOUSEKEEPING_ROWS})`,
        nowMs - DAY_MS,
      ],
      ["pruned_live_days", `delete from live_day where (user_id, day) in (select user_id, day from live_day where day < ? limit ${HOUSEKEEPING_ROWS})`, Math.floor(nowMs / DAY_MS) - 2],
      ["pruned_outbox", `delete from outbox where rowid in (select rowid from outbox where created_at <= ? limit ${HOUSEKEEPING_ROWS})`, now - DAY],
      ["pruned_sessions", `delete from "session" where rowid in (select rowid from "session" where "expiresAt" <= ? limit ${HOUSEKEEPING_ROWS})`, isoNow],
      ["pruned_verifications", `delete from "verification" where rowid in (select rowid from "verification" where "expiresAt" <= ? limit ${HOUSEKEEPING_ROWS})`, isoNow],
      ["pruned_device_codes", `delete from "deviceCode" where rowid in (select rowid from "deviceCode" where "expiresAt" <= ? limit ${HOUSEKEEPING_ROWS})`, isoNow],
      ["pruned_rate_limits", `delete from "rateLimit" where rowid in (select rowid from "rateLimit" where "lastRequest" <= ? limit ${HOUSEKEEPING_ROWS})`, (now - DAY) * 1000],
      [
        "pruned_limit_buckets",
        `delete from limit_bucket where (who, bucket) in (select who, bucket from limit_bucket where bucket < ? limit ${HOUSEKEEPING_ROWS})`,
        Math.floor((now - DAY) / HOUR) - 1,
      ],
      ["pruned_limit_locks", `delete from limit_lock where who in (select who from limit_lock where until <= ? limit ${HOUSEKEEPING_ROWS})`, now],
    ];
    for (const [field, sql, bound] of prunes) {
      if (!timeLeft()) break;
      done[field] = 0;
      await step(`cron: ${field} failed`, async () => {
        for (let i = 0; i < HOUSEKEEPING_CHUNKS && timeLeft(); i++) {
          const res = await env.DB.prepare(sql).bind(bound).run();
          done[field] = (done[field] ?? 0) + res.meta.changes;
          if (res.meta.changes < HOUSEKEEPING_ROWS) return;
        }
      }, failed);
    }
  } finally {
    log("cron", { ms: Date.now() - started, ...done, failures: failed.n });
  }
}
