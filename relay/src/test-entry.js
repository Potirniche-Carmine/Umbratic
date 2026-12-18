// @ts-check
// The relay for local tests only (wrangler.test.jsonc, `npm run dev:test`): src/relay.js itself, plus a few routes under
// /test/ that let a test move the relay's clock, set the day's frame count, set OWNER, and see how many requests reached
// the Durable Object. wrangler.jsonc, which is what is deployed, names src/relay.js, which never imports this file, so
// none of it exists in production; `npm test` checks src/relay.js for it too (test/run.mjs).
import relay, { Relay as ProductionRelay } from "./relay.js";

/** @typedef {import("./relay.js").Env} Env */

/** A relay whose clock a test can move forward. The offset is kept in storage, so it outlives hibernation. */
export class Relay extends ProductionRelay {
  now() {
    /** @type {number} */
    const offset = this.ctx.storage.kv.get("test:clock") ?? 0;
    return Date.now() + offset;
  }

  /**
   * Moves the clock forward by `ms`: the relay's time after.
   * @param {number} ms
   */
  testClock(ms) {
    /** @type {number} */
    const offset = this.ctx.storage.kv.get("test:clock") ?? 0;
    this.ctx.storage.kv.put("test:clock", offset + ms);
    return this.now();
  }

  /**
   * Sets the day's frame count, and writes it as the relay would.
   * @param {number} frames
   */
  testFrames(frames) {
    this.roll(this.now());
    this.frames = frames;
    this.closedPhonesDay = -1;
    this.flush();
    return { frames: this.frames };
  }

  /** The day's count in memory and as storage kept it. */
  testCount() {
    return { day: this.day, frames: this.frames, stored: this.stored };
  }
}

/** How many requests the Worker passed to the object, so a test can tell that a refused one never reached it. */
let objectRequests = 0;
/** OWNER as a test set it; undefined for wrangler.test.jsonc's. */
/** @type {string | undefined} */
let owner;

/**
 * The Worker's env with OWNER as the test set it, and the object counting what reaches it.
 * @param {Env} env
 * @returns {Env}
 */
function testEnv(env) {
  const namespace = env.RELAY;
  const RELAY = new Proxy(namespace, {
    get(target, prop) {
      if (prop === "getByName") {
        return (/** @type {string} */ name) =>
          new Proxy(target.getByName(name), {
            get(stub, p) {
              const v = Reflect.get(stub, p);
              if (typeof v !== "function") return v;
              return (/** @type {unknown[]} */ ...args) => {
                objectRequests++;
                // Not v.apply: on an RPC stub that would name a method of the object.
                return Reflect.apply(v, stub, args);
              };
            },
          });
      }
      const v = Reflect.get(target, prop);
      return typeof v === "function" ? v.bind(target) : v;
    },
  });
  return /** @type {Env} */ (new Proxy(env, { get: (t, p) => (p === "RELAY" ? RELAY : p === "OWNER" && owner !== undefined ? owner : Reflect.get(t, p)) }));
}

/**
 * @param {unknown} data
 * @param {number} [status]
 */
const json = (data, status = 200) => new Response(JSON.stringify(data), { status, headers: { "content-type": "application/json" } });

/**
 * @param {Request} request
 * @param {Env} env
 * @param {URL} url
 */
async function testRoute(request, env, url) {
  const stub = /** @type {DurableObjectStub<Relay>} */ (/** @type {unknown} */ (env.RELAY.getByName("relay")));
  const body = request.method === "POST" ? /** @type {Record<string, unknown>} */ (await request.json()) : {};
  switch (`${request.method} ${url.pathname}`) {
    case "POST /test/clock":
      return json({ now: await stub.testClock(Number(body.advanceMs)) });
    case "POST /test/frames":
      return json(await stub.testFrames(Number(body.frames)));
    case "GET /test/count":
      return json(await stub.testCount());
    case "POST /test/owner":
      owner = typeof body.owner === "string" ? body.owner : undefined;
      return json({});
    case "GET /test/stats":
      return json({ objectRequests });
  }
  return json({ error: { code: "not_found", message: "Not found." } }, 404);
}

/** @type {ExportedHandler<Env>} */
export default {
  async fetch(request, env, ctx) {
    const url = new URL(request.url);
    // Only on this computer, whatever config this file is run with.
    const local = url.hostname === "127.0.0.1" || url.hostname === "localhost";
    if (local && url.pathname.startsWith("/test/")) return testRoute(request, env, url);
    return /** @type {NonNullable<ExportedHandler<Env>["fetch"]>} */ (relay.fetch)(request, testEnv(env), ctx);
  },
};
