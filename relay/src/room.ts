// The room: one Durable Object for each pairing, where its computer and its phone meet (docs/remote.md "The room").
//
// It uses the hibernation API and sets no timer and no alarm: everything it decides, it decides when a frame or a
// request arrives. Text frames are between a device and the room; binary frames are the devices' own, sealed end to
// end, and are passed on as they came. The room never reads them.
//
// What must outlive hibernation is kept with the sockets (serializeAttachment), which costs no storage write: each
// socket's role, key and proof, and, on the phone's socket, the live time and when the phone last sent. Live time is
// also written to storage and added to the account's day in D1 once a minute of it, and when an end leaves, so an
// eviction (which drops the sockets too) loses at most that minute.
import { DurableObject } from "cloudflare:workers";
import type { Env, Limits } from "./env";
import { limits as readLimits } from "./env";
import { base64url, fromBase64url } from "./http";
import { errorFields, log } from "./log";

type Role = "desktop" | "phone";

/** What the room keeps of one socket, with the socket. */
interface Socket {
  role: Role;
  /** The device's Ed25519 public key, base64url, as the Worker read it from D1 for this role. */
  key: string;
  /** The challenge's nonce until it is answered; null after. Each socket has its own, used once. */
  nonce: string | null;
  proved: boolean;
  /** Closed by the room, or replaced by a newer socket of its role: its own close is not news to the peer. */
  gone: boolean;
  /** When it was accepted, to find the oldest waiting one. */
  at: number;
  /** On the phone's socket while it is joined: the room's state that changes with every frame. */
  live?: Live;
  /** On the computer's socket: the pace it was last told, 0 for as it likes. */
  told?: number;
}

/** The free plan's counting, for this pairing on the current UTC day (docs/remote.md "Limits on the free plan"). */
interface Live {
  day: number;
  /** Live ms this room counted today. */
  usedMs: number;
  /** Of `usedMs`, what is already added to the account's day in D1. */
  reportedMs: number;
  /** Live ms the account's other rooms had used today when the phone joined (D1). */
  othersMs: number;
  /** The last binary frame while both ends were joined, or when they last both became joined. */
  lastAt: number | null;
  /** The phone's last binary frame, or when it joined. */
  phoneAt: number;
  /** The computer was told to slow down, and when. */
  slowSince: number | null;
  /** Counting of the computer's sends while slowed (see `desktopSends`). */
  windowAt: number;
  sends: number;
  sendAt: number;
  lastDesktopAt: number;
}

/** What storage keeps: whether the pairing was revoked, whose it is, and the live time as of the last write. */
interface Stored {
  day: number;
  usedMs: number;
  reportedMs: number;
}

const DAY_MS = 86_400_000;
/** A gap between two frames counts as live time up to this. */
const GAP_MS = 30_000;
/** Live time is written down once this much of it was counted since the last write. */
const FLUSH_MS = 60_000;
/** Sockets waiting to be proved, at most; the next closes the oldest. */
const MAX_WAITING = 4;
/** A text frame before joining longer than this is not a hello. */
const MAX_HELLO = 512;
/** Frames a socket may send at once, and per second after that, before it is closed as a flood (4429). */
const BURST_FRAMES = 2048;
const FRAMES_PER_SECOND = 512;
/** Slowed down: frames less than this apart, and within this of the send's first, are one send. */
const SEND_GAP_MS = 250;
const SEND_LONGEST_MS = 1000;
/** Slowed down: the most sends in one interval; one more is "far more often than it was told". */
const SENDS_PER_INTERVAL = 3;
/** Slowed down: the first moment counted, so frames already on their way when the computer was told do not count. */
const PACE_GRACE_MS = 1000;
/** A "peer is not here" for frames dropped is said at most this often to one socket. */
const ABSENT_NOTICE_MS = 1000;

const CLOSE = { notProved: 4401, revoked: 4403, paused: 4408, elsewhere: 4409, tooLong: 4413, limit: 4429, policy: 1008 } as const;

const textEncoder = new TextEncoder();

export class Room extends DurableObject<Env> {
  private stored: Stored;
  private revoked: boolean;
  /** Each socket's flood count, in memory only: hibernation comes after seconds of quiet, which refill it anyway. */
  private buckets = new WeakMap<WebSocket, { tokens: number; at: number }>();
  private absentToldAt = new WeakMap<WebSocket, number>();

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    // `ping` is answered by the runtime without waking the room.
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
    this.revoked = ctx.storage.kv.get<boolean>("revoked") === true;
    this.stored = ctx.storage.kv.get<Stored>("live") ?? { day: 0, usedMs: 0, reportedMs: 0 };
  }

  /** The time. The one place the room reads the clock, so a local test can move it (test-entry.ts). */
  protected now(): number {
    return Date.now();
  }

  private limits(): Limits {
    const l = readLimits(this.env);
    if (!l) throw new Error("limits are not set");
    return l;
  }

  /**
   * A device's socket, from the Worker (index.ts), which has already checked that the pairing exists, is not revoked
   * and has a key for this role, and passes the role, the key, the pairing id and the account on.
   */
  async fetch(request: Request): Promise<Response> {
    const role = request.headers.get("x-role");
    const key = request.headers.get("x-key") ?? "";
    const pairing = request.headers.get("x-pairing") ?? "";
    const account = request.headers.get("x-account") ?? "";
    if ((role !== "desktop" && role !== "phone") || !fromBase64url(key, 32) || !pairing || !account) {
      return new Response(null, { status: 400 });
    }
    const pair = new WebSocketPair();
    const [client, server] = [pair[0], pair[1]];
    if (this.revoked) {
      // Revoked between the Worker's look and now.
      server.accept();
      server.close(CLOSE.revoked, "");
      return new Response(null, { status: 101, webSocket: client });
    }
    if (this.ctx.storage.kv.get("pairing") !== pairing) this.ctx.storage.kv.put("pairing", pairing);
    if (this.ctx.storage.kv.get("account") !== account) this.ctx.storage.kv.put("account", account);
    const waiting = this.sockets()
      .filter((s) => !s.att.proved && !s.att.gone && s.ws.readyState === WebSocket.OPEN)
      .sort((a, b) => a.att.at - b.att.at);
    const oldest = waiting.slice(0, Math.max(0, waiting.length - MAX_WAITING + 1));
    const nonce = base64url(crypto.getRandomValues(new Uint8Array(32)));
    this.ctx.acceptWebSocket(server);
    const att: Socket = { role, key, nonce, proved: false, gone: false, at: this.now() };
    server.serializeAttachment(att);
    server.send(JSON.stringify({ type: "challenge", nonce }));
    for (const s of oldest) this.close(s.ws, CLOSE.notProved);
    return new Response(null, { status: 101, webSocket: client });
  }

  /** The pairing is gone (api.ts tellRoom): both ends are closed with 4403, and so is anyone who comes later. */
  async revoke(): Promise<void> {
    this.revoked = true;
    this.ctx.storage.kv.put("revoked", true);
    const phone = this.joined("phone");
    if (phone) await this.report(phone.att.live!, true);
    for (const { ws } of this.sockets()) this.close(ws, CLOSE.revoked, "", false);
  }

  async webSocketMessage(ws: WebSocket, message: string | ArrayBuffer): Promise<void> {
    const att = ws.deserializeAttachment() as Socket;
    if (att.gone) return;
    if (!att.proved) return this.hello(ws, att, message);
    if (typeof message === "string") {
      // After joining, the only text a device sends is `ping`, which never reaches here.
      this.close(ws, CLOSE.policy);
      return;
    }
    return this.frame(ws, att, message);
  }

  async webSocketClose(ws: WebSocket, code: number): Promise<void> {
    const att = ws.deserializeAttachment() as Socket;
    try {
      ws.close(code === 1005 || code === 1006 ? 1000 : code, "");
    } catch {
      // Already closed.
    }
    if (!att.gone && att.proved) await this.left(att);
  }

  async webSocketError(ws: WebSocket): Promise<void> {
    const att = ws.deserializeAttachment() as Socket;
    if (!att.gone && att.proved) await this.left(att);
  }

  // ---------------------------------------------------------------------------------------------------------------
  // Joining

  private async hello(ws: WebSocket, att: Socket, message: string | ArrayBuffer): Promise<void> {
    if (typeof message !== "string" || message.length > MAX_HELLO || att.nonce === null) return this.close(ws, CLOSE.notProved);
    let hello: unknown;
    try {
      hello = JSON.parse(message);
    } catch {
      return this.close(ws, CLOSE.notProved);
    }
    const signature = typeof hello === "object" && hello !== null && (hello as { type?: unknown }).type === "hello"
      ? fromBase64url((hello as { signature?: unknown }).signature, 64)
      : null;
    const nonce = att.nonce;
    // The nonce is spent whatever the answer: a socket gets one try.
    att.nonce = null;
    ws.serializeAttachment(att);
    const pairing = this.ctx.storage.kv.get<string>("pairing") ?? "";
    if (!signature || !(await verify(att.key, signature, `umbratic-relay-v1\n${pairing}\n${att.role}\n${nonce}`))) {
      log("room_refused", { reason: "proof" });
      return this.close(ws, CLOSE.notProved);
    }
    if (this.revoked) return this.close(ws, CLOSE.revoked);
    const now = this.now();
    const limits = this.limits();
    const others = await this.accountMs(now);
    if (others === null) {
      // The account's day could not be read: not joined, and the device tries again as after any network fault.
      return this.close(ws, 1011);
    }
    // Asked again after the wait: the socket may have been replaced or closed meanwhile.
    const current = ws.deserializeAttachment() as Socket;
    if (current.gone) return;
    const live = this.liveOf(now);
    live.othersMs = others;
    if (att.role === "phone" && live.othersMs + live.usedMs >= limits.dailyLiveSeconds * 1000) {
      log("limit_hit", { limiter: "daily_live" });
      return this.close(ws, CLOSE.limit, JSON.stringify({ until: (live.day + 1) * DAY_MS }));
    }
    // A device that joins again takes the place of its earlier socket.
    for (const s of this.sockets()) {
      if (s.ws !== ws && s.att.proved && s.att.role === att.role) this.close(s.ws, CLOSE.elsewhere, "", false);
    }
    att.proved = true;
    const peer = this.joined(other(att.role));
    if (att.role === "phone") {
      live.phoneAt = now;
      live.slowSince = null;
      att.live = live;
    } else {
      // A new socket of the computer was told nothing yet: it sends as it likes.
      live.slowSince = null;
      att.told = 0;
    }
    if (peer) live.lastAt = now;
    ws.serializeAttachment(att);
    if (att.role === "phone") this.keep(live);
    else if (peer) this.keep(live);
    ws.send(
      JSON.stringify({
        type: "joined",
        peer: peer !== null,
        limits,
        liveLeft: Math.max(0, Math.floor((limits.dailyLiveSeconds * 1000 - live.othersMs - live.usedMs) / 1000)),
      }),
    );
    if (peer) {
      peer.ws.send(JSON.stringify({ type: "peer", here: true }));
      // A computer told to slow down for a phone that has since left may send as it likes again for the new one.
      if (att.role === "phone") this.pace(peer, 0);
    }
    log("room_joined", { role: att.role, peer: peer !== null });
  }

  /** A proved socket went away: the peer hears it, and the live time so far is written down. */
  private async left(att: Socket): Promise<void> {
    const peer = this.joined(other(att.role));
    if (peer) {
      try {
        peer.ws.send(JSON.stringify({ type: "peer", here: false }));
      } catch {
        // The peer is closing too.
      }
    }
    const live = att.role === "phone" ? att.live : peer?.att.live;
    if (live) {
      live.lastAt = null;
      live.slowSince = null;
      if (att.role === "desktop" && peer) this.keep(live);
      await this.report(live, true);
    }
  }

  // ---------------------------------------------------------------------------------------------------------------
  // Frames

  private async frame(ws: WebSocket, att: Socket, data: ArrayBuffer): Promise<void> {
    const limits = this.limits();
    if (data.byteLength > limits.maxFrameBytes) return this.close(ws, CLOSE.tooLong);
    const now = this.now();
    if (!this.take(ws, now)) {
      log("limit_hit", { limiter: "flood", role: att.role });
      return this.close(ws, CLOSE.limit);
    }
    const peer = this.joined(other(att.role));
    if (!peer) {
      const told = this.absentToldAt.get(ws) ?? -Infinity;
      if (now - told >= ABSENT_NOTICE_MS) {
        this.absentToldAt.set(ws, now);
        ws.send(JSON.stringify({ type: "peer", here: false }));
      }
      return;
    }
    const phone = att.role === "phone" ? { ws, att } : peer;
    const desktop = att.role === "desktop" ? { ws, att } : peer;
    const live = this.liveOf(now, phone.att.live);
    phone.att.live = live;

    // Live time: between one frame and the next, at most GAP_MS for a gap.
    if (live.lastAt !== null) live.usedMs += Math.min(Math.max(0, now - live.lastAt), GAP_MS);
    live.lastAt = now;
    if (live.othersMs + live.usedMs >= limits.dailyLiveSeconds * 1000) {
      log("limit_hit", { limiter: "daily_live" });
      phone.ws.serializeAttachment(phone.att);
      this.close(phone.ws, CLOSE.limit, JSON.stringify({ until: (live.day + 1) * DAY_MS }));
      return;
    }

    if (att.role === "phone") {
      live.phoneAt = now;
      live.slowSince = null;
      this.pace(desktop, 0);
    } else {
      const quiet = now - live.phoneAt;
      if (quiet >= limits.pauseAfterSeconds * 1000) {
        // The phone has been idle too long: it is paused, and joins again when touched. The frame goes nowhere.
        phone.ws.serializeAttachment(phone.att);
        this.close(phone.ws, CLOSE.paused);
        log("room_paused");
        return;
      }
      if (live.slowSince === null && quiet >= limits.slowAfterSeconds * 1000) {
        live.slowSince = now;
        live.windowAt = now + PACE_GRACE_MS;
        live.sends = 0;
        live.sendAt = 0;
        live.lastDesktopAt = 0;
        this.pace(desktop, limits.slowEveryMs);
      } else if (live.slowSince !== null && !this.desktopSends(live, now, limits.slowEveryMs)) {
        log("limit_hit", { limiter: "pace" });
        phone.ws.serializeAttachment(phone.att);
        this.close(ws, CLOSE.limit);
        return;
      }
    }

    peer.ws.send(data);
    phone.ws.serializeAttachment(phone.att);
    if (live.usedMs - live.reportedMs >= FLUSH_MS) await this.report(live, false);
  }

  /**
   * Counts a frame from a computer that was told to slow down. A send is frames less than SEND_GAP_MS apart and within
   * SEND_LONGEST_MS of its first; more than SENDS_PER_INTERVAL sends in one interval is far more often than it was told.
   * False when it is.
   */
  private desktopSends(live: Live, now: number, everyMs: number): boolean {
    if (now < live.windowAt) return true;
    const newSend = now - live.lastDesktopAt >= SEND_GAP_MS || now - live.sendAt >= SEND_LONGEST_MS;
    live.lastDesktopAt = now;
    if (!newSend) return true;
    if (now - live.windowAt >= everyMs) {
      live.windowAt = now;
      live.sends = 0;
    }
    live.sendAt = now;
    live.sends += 1;
    return live.sends <= SENDS_PER_INTERVAL;
  }

  /** Tells the computer its pace, if that is not what it was last told. */
  private pace(desktop: { ws: WebSocket; att: Socket }, everyMs: number): void {
    if ((desktop.att.told ?? 0) === everyMs) return;
    desktop.att.told = everyMs;
    desktop.ws.serializeAttachment(desktop.att);
    desktop.ws.send(JSON.stringify({ type: "pace", everyMs }));
  }

  /** One frame from the flood count of `ws`; false when it has none left. */
  private take(ws: WebSocket, now: number): boolean {
    const b = this.buckets.get(ws) ?? { tokens: BURST_FRAMES, at: now };
    b.tokens = Math.min(BURST_FRAMES, b.tokens + ((now - b.at) / 1000) * FRAMES_PER_SECOND);
    b.at = now;
    this.buckets.set(ws, b);
    if (b.tokens < 1) return false;
    b.tokens -= 1;
    return true;
  }

  // ---------------------------------------------------------------------------------------------------------------
  // Live time

  /** The live state for today: the phone's, if it has one for today, else what storage kept. */
  private liveOf(now: number, current?: Live): Live {
    const day = Math.floor(now / DAY_MS);
    const live = current ?? this.joined("phone")?.att.live;
    if (live && live.day === day) return live;
    const kept = this.stored.day === day ? this.stored : { day, usedMs: 0, reportedMs: 0 };
    return {
      day,
      usedMs: kept.usedMs,
      reportedMs: kept.reportedMs,
      // A new day: the account's other rooms are counted afresh too.
      othersMs: live && live.day !== day ? 0 : (live?.othersMs ?? 0),
      lastAt: live?.lastAt ?? null,
      phoneAt: live?.phoneAt ?? now,
      slowSince: live?.slowSince ?? null,
      windowAt: live?.windowAt ?? 0,
      sends: live?.sends ?? 0,
      sendAt: live?.sendAt ?? 0,
      lastDesktopAt: live?.lastDesktopAt ?? 0,
    };
  }

  /** Puts `live` on the phone's socket, where it outlives hibernation. */
  private keep(live: Live): void {
    const phone = this.joined("phone");
    if (!phone) return;
    phone.att.live = live;
    phone.ws.serializeAttachment(phone.att);
  }

  /** Live ms the account's other rooms used today: the account's day in D1 less what this room added to it. */
  private async accountMs(now: number): Promise<number | null> {
    const day = Math.floor(now / DAY_MS);
    const account = this.ctx.storage.kv.get<string>("account") ?? "";
    try {
      const row = await this.env.DB.prepare("select ms from live_day where user_id = ? and day = ?").bind(account, day).first<{ ms: number }>();
      const mine = this.liveOf(now).reportedMs;
      return Math.max(0, (row?.ms ?? 0) - mine);
    } catch (e) {
      log("error", { where: "reading the account's live time", ...errorFields(e) });
      return null;
    }
  }

  /**
   * Adds what this room counted since the last time to the account's day in D1, and keeps it in storage. Called once a
   * minute of live time and when an end leaves (`always`), never for each frame.
   */
  private async report(live: Live, always: boolean): Promise<void> {
    const delta = live.usedMs - live.reportedMs;
    if (delta <= 0 && !always) return;
    // Taken as reported before the write: frames go on arriving while D1 answers, and each reads the state kept here.
    live.reportedMs += delta;
    this.stored = { day: live.day, usedMs: live.usedMs, reportedMs: live.reportedMs };
    this.ctx.storage.kv.put("live", this.stored);
    this.keep(live);
    if (delta <= 0) return;
    try {
      await this.env.DB.prepare(
        "insert into live_day (user_id, day, ms) values (?1, ?2, ?3) on conflict (user_id, day) do update set ms = ms + ?3",
      )
        .bind(this.ctx.storage.kv.get<string>("account") ?? "", live.day, delta)
        .run();
    } catch (e) {
      log("error", { where: "writing the account's live time", ...errorFields(e) });
      // Put back on the state as it is by now, and added with the next report.
      if (this.stored.day === live.day) {
        this.stored = { ...this.stored, reportedMs: this.stored.reportedMs - delta };
        this.ctx.storage.kv.put("live", this.stored);
      }
      const current = this.joined("phone")?.att.live;
      if (current?.day === live.day) {
        current.reportedMs -= delta;
        this.keep(current);
      }
    }
  }

  // ---------------------------------------------------------------------------------------------------------------
  // Sockets

  private sockets(): { ws: WebSocket; att: Socket }[] {
    return this.ctx.getWebSockets().map((ws) => ({ ws, att: ws.deserializeAttachment() as Socket }));
  }

  /** The proved, open socket of `role`, if it is here. */
  private joined(role: Role): { ws: WebSocket; att: Socket } | null {
    return this.sockets().find((s) => s.att.proved && !s.att.gone && s.att.role === role && s.ws.readyState === WebSocket.OPEN) ?? null;
  }

  /**
   * Closes a socket with `code`. When it was joined, its peer hears it left (unless `tellPeer` is false: a socket
   * replaced by its own device, or every socket at once).
   */
  private close(ws: WebSocket, code: number, reason = "", tellPeer = true): void {
    const att = ws.deserializeAttachment() as Socket;
    const wasJoined = att.proved && !att.gone;
    att.gone = true;
    ws.serializeAttachment(att);
    try {
      ws.close(code, reason);
    } catch {
      // Already closed.
    }
    if (wasJoined && tellPeer) {
      const peer = this.joined(other(att.role));
      if (peer) {
        peer.ws.send(JSON.stringify({ type: "peer", here: false }));
        if (att.role === "phone" && att.live) {
          att.live.lastAt = null;
          att.live.slowSince = null;
          // Written down without waiting: the room is busy with the frame that closed it.
          this.ctx.waitUntil(this.report(att.live, true));
        }
      }
    }
    if (code !== CLOSE.policy && code !== CLOSE.notProved && code !== CLOSE.elsewhere) log("room_closed", { code, role: att.role });
  }
}

function other(role: Role): Role {
  return role === "phone" ? "desktop" : "phone";
}

/** Whether `signature` is the Ed25519 signature of `text` by `key` (base64url). */
async function verify(key: string, signature: Uint8Array, text: string): Promise<boolean> {
  const raw = fromBase64url(key, 32);
  if (!raw) return false;
  try {
    const k = await crypto.subtle.importKey("raw", raw, { name: "Ed25519" }, false, ["verify"]);
    return await crypto.subtle.verify({ name: "Ed25519" }, k, signature, textEncoder.encode(text));
  } catch {
    return false;
  }
}
