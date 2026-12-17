// The relay for local tests only (wrangler.test.jsonc, `npm run dev:test`): the relay itself, plus a few routes under
// /test/ that let a test read a sign-in code without email, run SQL on the local database, move a room's clock and
// run the hourly clean-up. wrangler.jsonc, which is what is deployed, names src/index.ts, which never imports this
// file, so none of it exists in production; `npm test` checks the deployed bundle for it too (test/run.mjs).
import relay, { Room as RelayRoom } from "./index";
import type { Env } from "./env";
import { runCron } from "./cron";

/** A room whose clock a test can move forward. The offset is kept in the room's storage, so it outlives hibernation. */
export class Room extends RelayRoom {
  protected override now(): number {
    return Date.now() + (this.ctx.storage.kv.get<number>("test:clock") ?? 0);
  }

  async advanceClock(ms: number): Promise<number> {
    const offset = (this.ctx.storage.kv.get<number>("test:clock") ?? 0) + ms;
    this.ctx.storage.kv.put("test:clock", offset);
    return offset;
  }
}

/** How many requests the Worker passed to a room, so a test can tell that a refused one never reached any. */
let roomRequests = 0;
const wrapped = new WeakMap<Env, Env>();
function counting(env: Env): Env {
  let out = wrapped.get(env);
  if (!out) {
    const rooms = env.ROOM;
    const ROOM = new Proxy(rooms, {
      get(target, prop) {
        if (prop === "getByName") {
          return (name: string) => {
            const stub = target.getByName(name);
            return new Proxy(stub, {
              get(s, p) {
                if (p === "fetch") {
                  return (input: RequestInfo, init?: RequestInit) => {
                    roomRequests++;
                    return s.fetch(input, init);
                  };
                }
                return Reflect.get(s, p);
              },
            });
          };
        }
        const v = Reflect.get(target, prop);
        return typeof v === "function" ? v.bind(target) : v;
      },
    });
    out = new Proxy(env, { get: (t, p) => (p === "ROOM" ? ROOM : Reflect.get(t, p)) });
    wrapped.set(env, out);
  }
  return out;
}

const json = (data: unknown, status = 200) =>
  new Response(JSON.stringify(data), { status, headers: { "content-type": "application/json" } });

async function testRoute(request: Request, env: Env, url: URL): Promise<Response> {
  const path = url.pathname;
  if (path === "/test/code" && request.method === "GET") {
    const email = (url.searchParams.get("email") ?? "").trim().toLowerCase();
    const row = await env.DB.prepare("select subject from outbox where recipient = ? order by id desc limit 1").bind(email).first<{ subject: string }>();
    const code = row ? /([0-9]{6})/.exec(row.subject)?.[1] ?? null : null;
    return code ? json({ code }) : json({ error: { code: "not_found", message: "No code for that address." } }, 404);
  }
  if (path === "/test/sql" && request.method === "POST") {
    const { sql, params = [] } = (await request.json()) as { sql: string; params?: unknown[] };
    const { results } = await env.DB.prepare(sql).bind(...params).all();
    return json({ results });
  }
  const clock = /^\/test\/rooms\/([^/]+)\/clock$/.exec(path);
  if (clock && request.method === "POST") {
    const { advanceMs } = (await request.json()) as { advanceMs: number };
    const stub = env.ROOM.getByName(clock[1]!) as unknown as DurableObjectStub<Room>;
    return json({ offsetMs: await stub.advanceClock(Number(advanceMs)) });
  }
  if (path === "/test/stats" && request.method === "GET") return json({ roomRequests });
  if (path === "/test/cron" && request.method === "POST") {
    await runCron(env);
    return json({});
  }
  return json({ error: { code: "not_found", message: "Not found." } }, 404);
}

export default {
  async fetch(request: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
    const url = new URL(request.url);
    // Only on this computer, whatever config this file is run with.
    const local = url.hostname === "127.0.0.1" || url.hostname === "localhost";
    if (local && url.pathname.startsWith("/test/")) return testRoute(request, env, url);
    return relay.fetch(request, counting(env), ctx);
  },
  scheduled: relay.scheduled,
} satisfies ExportedHandler<Env>;
