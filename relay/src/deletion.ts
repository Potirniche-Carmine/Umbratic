import { requireAccount, sendDeleted } from "./auth";
import { tellRoom } from "./api";
import type { Env } from "./env";
import { HttpError } from "./http";
import { errorFields, log } from "./log";

/** Expires the sign-in cookies the request carried, so the browser stops sending a session that is gone. */
function expiredCookies(request: Request): Headers {
  const headers = new Headers({ "Content-Type": "application/json; charset=utf-8" });
  for (const part of (request.headers.get("cookie") ?? "").split(";")) {
    const name = part.split("=")[0]!.trim();
    if (!/^(__Secure-|__Host-)?better-auth\.[A-Za-z0-9_.-]+$/.test(name)) continue;
    headers.append("Set-Cookie", `${name}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax${name.startsWith("__") ? "; Secure" : ""}`);
  }
  return headers;
}

// DELETE /api/account, from the account page only (a cookie): every session, device and pairing goes with it.
export async function deleteAccount(request: Request, env: Env): Promise<Response> {
  const user = await requireAccount(request, env);
  if (user.bearer) throw new HttpError(403, "forbidden", "An account is deleted from its page in the browser.");
  const email = user.email.toLowerCase();
  const now = Date.now();
  // One batch: the rooms of its pairings are written down to be told, then the user goes, and with it (on delete
  // cascade) its sessions, computers, pairings and live time. Its sign-in code and device codes go too.
  const { results: pairings } = await env.DB.prepare("select id from pairing where user_id = ? and revoked_at is null")
    .bind(user.id)
    .all<{ id: string }>();
  await env.DB.batch([
    env.DB.prepare(
      "insert into room_revoke (pairing_id, created_at) select id, ?1 from pairing where user_id = ?2 on conflict do nothing",
    ).bind(now, user.id),
    env.DB.prepare(`delete from "verification" where "identifier" = ?`).bind(`sign-in-otp-${email}`),
    env.DB.prepare(`delete from "deviceCode" where "userId" = ?`).bind(user.id),
    env.DB.prepare("delete from outbox where recipient = ?").bind(email),
    env.DB.prepare(`delete from "user" where id = ?`).bind(user.id),
  ]);
  log("account_deleted");
  // Both ends of every pairing are cut off now; a room that cannot be reached is told by the hourly clean-up (cron.ts).
  await Promise.all(pairings.map((p) => tellRoom(env, p.id)));
  try {
    await sendDeleted(env, email);
  } catch (e) {
    log("error", { where: "deletion email", ...errorFields(e) });
  }
  return new Response("{}", { status: 200, headers: expiredCookies(request) });
}
