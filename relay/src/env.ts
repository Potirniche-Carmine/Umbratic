import type { Room } from "./room";

export interface Env {
  DB: D1Database;
  /** One room for each pairing, named by the pairing id (room.ts). */
  ROOM: DurableObjectNamespace<Room>;
  /** The pages' scripts and styles (public/). */
  ASSETS: Fetcher;
  /** Cloudflare Email Sending, used while EMAIL_PROVIDER is "cloudflare" (mail.ts). */
  EMAIL: SendEmail;
  /** 120 requests a minute per connecting address to signing in: /api/auth and /api/app (index.ts). */
  AUTH_LIMITER: RateLimit;
  /** 600 requests a minute per account to the signed-in API (auth.ts requireAccount). */
  API_LIMITER: RateLimit;
  /** 60 room connections a minute per connecting address, before the database is asked (index.ts). */
  ROOM_LIMITER: RateLimit;
  /** 20 claims a minute per connecting address (api.ts claimPairing). */
  CLAIM_LIMITER: RateLimit;

  PUBLIC_URL: string;
  EMAIL_MODE: string; // "send" | "capture"
  EMAIL_FROM: string;
  /** Who delivers email when EMAIL_MODE is "send": "cloudflare" (Email Sending, as deployed) or "ses" (Amazon SES, when unset); mail.ts. */
  EMAIL_PROVIDER?: string;
  /** The SES region the sending domain is verified in; us-east-1 unless set. */
  AWS_REGION?: string;
  /** Sign-in codes emailed in any 24 hours to addresses that have no account yet, from everyone together (auth.ts). */
  SIGNUP_CODES_PER_DAY?: string;
  /** Cloudflare Turnstile site key for signing in on the pages (pages.ts). When unset, Turnstile is off. */
  TURNSTILE_SITE_KEY?: string;

  // The free plan's limits (docs/remote.md "Limits on the free plan"), read only through `limits` below.
  DAILY_LIVE_SECONDS: string;
  SLOW_AFTER_SECONDS: string;
  SLOW_EVERY_MS: string;
  PAUSE_AFTER_SECONDS: string;
  MAX_FRAME_BYTES: string;
  MAX_PHONES: string;

  // Secrets
  BETTER_AUTH_SECRET: string;
  /** Cloudflare Turnstile secret key, verified before a sign-in code is emailed (auth.ts). */
  TURNSTILE_SECRET_KEY?: string;
  /** The IAM user that may only send email through SES (mail.ts, README.md "Email"). Needed while EMAIL_PROVIDER is "ses". */
  AWS_ACCESS_KEY_ID?: string;
  AWS_SECRET_ACCESS_KEY?: string;
}

/** `Limits` in docs/remote.md, in its order. */
export interface Limits {
  dailyLiveSeconds: number;
  slowAfterSeconds: number;
  slowEveryMs: number;
  pauseAfterSeconds: number;
  maxFrameBytes: number;
  maxPhones: number;
}

let parsed: { env: Env; limits: Limits | null } | null = null;

/**
 * The free plan's limits from the Worker's vars, the one place they are read. Null when any is missing or is not a
 * whole number above zero: the relay then answers nothing (index.ts), rather than run without a limit.
 */
export function limits(env: Env): Limits | null {
  if (parsed && parsed.env === env) return parsed.limits;
  const n = (v: string | undefined) => {
    const x = Number(v);
    return Number.isSafeInteger(x) && x > 0 ? x : null;
  };
  const values = {
    dailyLiveSeconds: n(env.DAILY_LIVE_SECONDS),
    slowAfterSeconds: n(env.SLOW_AFTER_SECONDS),
    slowEveryMs: n(env.SLOW_EVERY_MS),
    pauseAfterSeconds: n(env.PAUSE_AFTER_SECONDS),
    maxFrameBytes: n(env.MAX_FRAME_BYTES),
    maxPhones: n(env.MAX_PHONES),
  };
  const ok = Object.values(values).every((v) => v !== null);
  parsed = { env, limits: ok ? (values as Limits) : null };
  return parsed.limits;
}

/** The day's sign-in codes for addresses with no account yet (auth.ts requestSignInCode); 1000 unless the Worker says otherwise. */
export function signupCodesPerDay(env: Env): number {
  const n = Number(env.SIGNUP_CODES_PER_DAY);
  return Number.isInteger(n) && n > 0 ? n : 1000;
}

export function nowSeconds(): number {
  return Math.floor(Date.now() / 1000);
}
