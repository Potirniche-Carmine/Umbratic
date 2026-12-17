// The relay's Worker: accounts and the API (docs/remote.md "Accounts"), the two pages, and the way into each pairing's
// room (room.ts). A room is reached only through here, and only for a pairing that exists, is not revoked and has a
// key for the role asked: anything else is refused before a room is woken or made.
import { createPairing, claimPairing, deletePairing, listPairings, me, putDesktop } from "./api";
import { deviceCode, deviceToken, engineSignOut, getAuth, sendSignInCode, signInWithCode, withNormalizedIp } from "./auth";
import { runCron } from "./cron";
import { deleteAccount } from "./deletion";
import type { Env } from "./env";
import { limits } from "./env";
import { HttpError, PAIRING_ID_RE, errorCodes, errorResponse, finalize, httpErrorResponse } from "./http";
import { connectingIp, connectionKey } from "./limits";
import { errorFields, log } from "./log";
import { page } from "./pages";

export { Room } from "./room";

const STATE_CHANGING = new Set(["POST", "PUT", "PATCH", "DELETE"]);
const METHODS = new Set(["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"]);

/** The route a request took, for its log line, with every part a caller chooses as a placeholder. */
interface Seen {
  route: string;
}

const notFoundResponse = () => errorResponse(404, "not_found", "Not found.");

/** Better Auth's routes that are reached from outside, besides the two auth.ts answers itself. */
const AUTH_ROUTES = new Set([
  "GET /api/auth/get-session",
  "POST /api/auth/sign-out",
  "GET /api/auth/device",
  "POST /api/auth/device/approve",
  "POST /api/auth/device/deny",
]);

/** The secret that signs sessions is long enough to be one, and every limit is set. */
const configured = (env: Env) =>
  typeof env.BETTER_AUTH_SECRET === "string" && env.BETTER_AUTH_SECRET.length >= 32 && limits(env) !== null;

async function route(request: Request, env: Env, url: URL, seen: Seen): Promise<Response> {
  const path = url.pathname;
  const method = request.method;

  if (path.startsWith("/api/auth/") || path.startsWith("/api/app/")) {
    if (!(await env.AUTH_LIMITER.limit({ key: connectionKey(connectingIp(request)) })).success) {
      log("limit_hit", { limiter: "auth" });
      return errorResponse(429, "rate_limited", "Too many attempts. Wait a minute and try again.");
    }
  }
  if (path === "/api/auth/email-otp/send-verification-otp" && method === "POST") {
    seen.route = path;
    return sendSignInCode(request, env);
  }
  if (path === "/api/auth/sign-in/email-otp" && method === "POST") {
    seen.route = path;
    return signInWithCode(request, env);
  }
  if (path.startsWith("/api/auth/")) {
    if (!AUTH_ROUTES.has(`${method} ${path}`)) return notFoundResponse();
    seen.route = path;
    const res = await getAuth(env).handler(withNormalizedIp(request));
    if (path === "/api/auth/sign-out" && res.ok) log("signout");
    if (path === "/api/auth/device/approve" && res.ok) log("engine_approved");
    return res;
  }

  // A state change with a cookie must come from the relay's own pages (a missing Origin is refused too). A bearer
  // request (the engine) carries no ambient credential; one with neither refuses other origins.
  if (STATE_CHANGING.has(method) && !request.headers.has("authorization")) {
    const expected = new URL(env.PUBLIC_URL).origin;
    const origin = request.headers.get("origin");
    if (request.headers.has("cookie") ? origin !== expected : origin !== null && origin !== expected) {
      return errorResponse(403, "invalid", "Cross-origin request refused.");
    }
  }

  switch (`${method} ${path}`) {
    case "POST /api/app/device/code":
      seen.route = path;
      return deviceCode(request, env);
    case "POST /api/app/device/token":
      seen.route = path;
      return deviceToken(request, env);
    case "POST /api/app/sign-out":
      seen.route = path;
      return engineSignOut(request, env);
    case "GET /api/me":
      seen.route = path;
      return me(request, env);
    case "PUT /api/desktop":
      seen.route = path;
      return putDesktop(request, env);
    case "GET /api/pairings":
      seen.route = path;
      return listPairings(request, env);
    case "POST /api/pairings":
      seen.route = path;
      return createPairing(request, env);
    case "DELETE /api/account":
      seen.route = path;
      return deleteAccount(request, env);
  }

  const m = /^\/api\/pairings\/([^/]+)(\/claim)?$/.exec(path);
  if (m) {
    seen.route = m[2] ? "/api/pairings/:id/claim" : "/api/pairings/:id";
    const id = m[1]!;
    if (m[2]) {
      if (method !== "POST") return notFoundResponse();
      if (!(await env.CLAIM_LIMITER.limit({ key: connectionKey(connectingIp(request)) })).success) {
        log("limit_hit", { limiter: "claim" });
        return errorResponse(429, "rate_limited", "Too many attempts. Wait a minute and try again.");
      }
      if (!PAIRING_ID_RE.test(id)) throw new HttpError(404, "not_found", "This pairing code is not valid. Show a new code on your computer.");
      return claimPairing(request, env, id);
    }
    if (method !== "DELETE") return notFoundResponse();
    if (!PAIRING_ID_RE.test(id)) return errorResponse(404, "not_found", "No such pairing.");
    return deletePairing(request, env, id);
  }
  return notFoundResponse();
}

/** A WebSocket the Worker answers itself and closes at once with `code`, so no room is woken or made. */
function refuse(code: number): Response {
  const pair = new WebSocketPair();
  pair[1].accept();
  pair[1].close(code, "");
  return new Response(null, { status: 101, webSocket: pair[0] });
}

/** GET /v1/rooms/:id?role=desktop|phone (docs/remote.md "The room"). */
async function openRoom(request: Request, env: Env, url: URL, id: string): Promise<Response> {
  const role = url.searchParams.get("role");
  if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") return errorResponse(426, "upgrade_required", "Expected a WebSocket.");
  if (role !== "desktop" && role !== "phone") return errorResponse(400, "invalid", "role must be desktop or phone.");
  if (!(await env.ROOM_LIMITER.limit({ key: connectionKey(connectingIp(request)) })).success) {
    log("limit_hit", { limiter: "room" });
    return errorResponse(429, "rate_limited", "Too many connections. Wait a minute and try again.");
  }
  // An id that is not one, one that does not exist and one that was revoked are refused alike.
  if (!PAIRING_ID_RE.test(id)) return refuse(4403);
  const row = await env.DB.prepare(
    `select p.user_id, p.expires_at, p.phone_key, p.revoked_at, d.public_key as desktop_key
     from pairing p join device d on d.id = p.device_id where p.id = ?`,
  )
    .bind(id)
    .first<{ user_id: string; expires_at: number; phone_key: string | null; revoked_at: number | null; desktop_key: string }>();
  if (!row || row.revoked_at !== null || (row.phone_key === null && row.expires_at <= Date.now())) {
    log("room_refused", { reason: "pairing" });
    return refuse(4403);
  }
  const key = role === "desktop" ? row.desktop_key : row.phone_key;
  if (key === null) {
    log("room_refused", { reason: "unclaimed" });
    return refuse(4401);
  }
  // A new request, so nothing the caller sent reaches the room but the upgrade.
  return env.ROOM.getByName(id).fetch(
    new Request("https://room.internal/", {
      headers: { upgrade: "websocket", "x-role": role, "x-key": key, "x-pairing": id, "x-account": row.user_id },
    }),
  );
}

function logRequest(request: Request, route: string, res: Response, ms: number): void {
  const agent = request.headers.get("user-agent") ?? "";
  const app = /^Umbratic\/([0-9]{1,4}(?:\.[0-9]{1,4}){0,3})(?![0-9.])/.exec(agent);
  const country = (request.cf as { country?: unknown } | undefined)?.country;
  log("request", {
    method: METHODS.has(request.method) ? request.method : "other",
    route,
    status: res.status,
    ms,
    code: errorCodes.get(res),
    client: agent.startsWith("Umbratic/") ? "app" : "browser",
    app_version: app ? app[1] : undefined,
    country: typeof country === "string" && /^[A-Z0-9]{2}$/.test(country) ? country : undefined,
  });
}

export default {
  async fetch(request: Request, env: Env, _ctx: ExecutionContext): Promise<Response> {
    const url = new URL(request.url);
    if (request.method === "GET" && (url.pathname === "/" || url.pathname === "/device")) return page(request, env);
    const room = /^\/v1\/rooms\/([^/]+)$/.exec(url.pathname);
    if (url.pathname !== "/api" && !url.pathname.startsWith("/api/") && !room) return env.ASSETS.fetch(request);
    const started = Date.now();
    const seen: Seen = { route: room ? "/v1/rooms/:id" : "other" };
    let res: Response;
    try {
      if (!configured(env)) {
        log("error", { where: "BETTER_AUTH_SECRET or a limit is not set" });
        res = errorResponse(503, "unavailable", "Remote control is not available right now.");
      } else if (room) {
        res = await openRoom(request, env, url, room[1]!);
        // A WebSocket's answer goes out as it is: rebuilt, it would lose its socket.
        if (res.status === 101) {
          logRequest(request, seen.route, res, Date.now() - started);
          return res;
        }
      } else {
        res = await route(request, env, url, seen);
      }
    } catch (e) {
      if (e instanceof HttpError) {
        res = httpErrorResponse(e);
      } else {
        log("error", { where: "unhandled", method: METHODS.has(request.method) ? request.method : "other", route: seen.route, ...errorFields(e) });
        res = errorResponse(500, "internal", "Something went wrong.");
      }
    }
    const out = finalize(res);
    logRequest(request, seen.route, out, Date.now() - started);
    return out;
  },

  async scheduled(_controller: ScheduledController, env: Env, _ctx: ExecutionContext): Promise<void> {
    try {
      await runCron(env);
    } catch (e) {
      log("error", { where: "cron", ...errorFields(e) });
      throw e;
    }
  },
} satisfies ExportedHandler<Env>;
