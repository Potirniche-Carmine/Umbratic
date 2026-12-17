// Sends one email through the provider the Worker is set to (EMAIL_PROVIDER): Amazon SES ("ses") or the Cloudflare
// Email Sending binding ("cloudflare"). Taken from Relua's API as it is. Callers decide capture vs send (EMAIL_MODE)
// and count their limits (limits.ts) before calling; this only delivers.
//
// SES is called over its v2 HTTPS API (SendEmail), signed with AWS Signature Version 4 through Web Crypto, so the
// Worker needs no AWS SDK. The IAM user behind AWS_ACCESS_KEY_ID may only call ses:SendEmail in AWS_REGION, and only
// from the sending address in wrangler.jsonc (README.md "Email").
import type { Env } from "./env";

export interface Mail {
  to: string;
  from: string | { name: string; email: string };
  replyTo?: string;
  subject: string;
  text: string;
  html?: string;
}

/**
 * A provider's refusal. `code` is SES's error type (MessageRejected, LimitExceededException, …) or the HTTP status,
 * which log.ts errorFields may log; the message never quotes the response, which can name an address.
 */
export class MailError extends Error {
  readonly code: string | number;
  readonly status: number;
  constructor(status: number, code: string | number) {
    super(`email provider refused the message (${status})`);
    this.name = "MailError";
    this.status = status;
    this.code = code;
  }
}

export async function sendMail(env: Env, mail: Mail): Promise<void> {
  if ((env.EMAIL_PROVIDER ?? "ses") === "cloudflare") {
    await env.EMAIL.send(mail);
    return;
  }
  await sendSes(env, mail);
}

// Plain ASCII display names that need no quoting or RFC 2047 encoding (e.g. "Umbratic").
const SAFE_ASCII_NAME_RE = /^[A-Za-z0-9][A-Za-z0-9 _+-]*$/;
// `=?UTF-8?B?` (10) + base64(<=45 bytes -> <=60 chars) + `?=` (2) = <=72 chars (under RFC 2047's 75-char limit).
const MAX_WORD_BYTES = 45;

function encodeWord(bytes: number[]): string {
  let bin = "";
  for (const b of bytes) bin += String.fromCharCode(b);
  return `=?UTF-8?B?${btoa(bin)}?=`;
}

/**
 * `Name <address>`: leaves plain safe ASCII names unencoded and splits UTF-8 or special-character names into
 * RFC 2047 `=?UTF-8?B?...?=` encoded-words of at most 75 characters each, never splitting a multi-byte character.
 */
export function formatAddress(from: Mail["from"]): string {
  if (typeof from === "string") return from;
  const name = from.name.replace(/[\x00-\x1f\x7f]/g, " ").trim();
  if (!name) return from.email;
  if (SAFE_ASCII_NAME_RE.test(name)) return `${name} <${from.email}>`;
  const words: string[] = [];
  let chunk: number[] = [];
  for (const ch of name) {
    const bytes = enc.encode(ch);
    if (chunk.length > 0 && chunk.length + bytes.length > MAX_WORD_BYTES) {
      words.push(encodeWord(chunk));
      chunk = [];
    }
    for (const b of bytes) chunk.push(b);
  }
  if (chunk.length > 0) words.push(encodeWord(chunk));
  return `${words.join(" ")} <${from.email}>`;
}

const SES_TIMEOUT_MS = 8000;
const SES_MAX_ATTEMPTS = 3;
const SES_BACKOFF_MS = [250, 650] as const;

const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
const jitteredBackoff = (attempt: number) => (SES_BACKOFF_MS[attempt] ?? 650) + Math.floor(Math.random() * 100);

async function sendSes(env: Env, mail: Mail): Promise<void> {
  const keyId = env.AWS_ACCESS_KEY_ID?.trim();
  const secret = env.AWS_SECRET_ACCESS_KEY?.trim();
  if (!keyId || !secret) throw new MailError(500, "missing_credentials");
  const region = env.AWS_REGION?.trim() || "us-east-1";
  const host = `email.${region}.amazonaws.com`;
  const path = "/v2/email/outbound-emails";

  const body = JSON.stringify({
    FromEmailAddress: formatAddress(mail.from),
    Destination: { ToAddresses: [mail.to] },
    ...(mail.replyTo ? { ReplyToAddresses: [mail.replyTo] } : {}),
    Content: {
      Simple: {
        Subject: { Data: mail.subject, Charset: "UTF-8" },
        Body: {
          Text: { Data: mail.text, Charset: "UTF-8" },
          ...(mail.html ? { Html: { Data: mail.html, Charset: "UTF-8" } } : {}),
        },
      },
    },
  });

  for (let attempt = 0; attempt < SES_MAX_ATTEMPTS; attempt++) {
    const headers = await signV4({ keyId, secret, region, service: "ses", host, path, body, now: new Date() });
    let res: Response;
    try {
      res = await fetch(`https://${host}${path}`, {
        method: "POST",
        headers,
        body,
        signal: AbortSignal.timeout(SES_TIMEOUT_MS),
      });
    } catch (e) {
      if (attempt < SES_MAX_ATTEMPTS - 1) {
        await pause(jitteredBackoff(attempt));
        continue;
      }
      throw e;
    }
    if (res.ok) {
      // Read the body so the connection is released; the MessageId is not kept.
      await res.arrayBuffer();
      return;
    }
    let code: string | number = res.status;
    const type = res.headers.get("x-amzn-ErrorType") ?? "";
    const fromHeader = type.split(":")[0]!.split("#").pop() ?? "";
    if (/^[A-Za-z]{1,64}$/.test(fromHeader)) {
      code = fromHeader;
      await res.body?.cancel().catch(() => {});
    } else {
      try {
        const j = (await res.json()) as { __type?: unknown };
        const t = typeof j.__type === "string" ? j.__type.split("#").pop() ?? "" : "";
        if (/^[A-Za-z]{1,64}$/.test(t)) code = t;
      } catch {
        // No JSON: the status is the code.
        await res.body?.cancel().catch(() => {});
      }
    }
    const retryable =
      res.status === 429 ||
      res.status >= 500 ||
      code === "TooManyRequestsException" ||
      code === "ThrottlingException";
    if (retryable && attempt < SES_MAX_ATTEMPTS - 1) {
      await pause(jitteredBackoff(attempt));
      continue;
    }
    throw new MailError(res.status, code);
  }
}

// --- AWS Signature Version 4 ------------------------------------------------------------------------------------------

const enc = new TextEncoder();

function hex(buf: ArrayBuffer): string {
  return [...new Uint8Array(buf)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

async function sha256Hex(data: string): Promise<string> {
  return hex(await crypto.subtle.digest("SHA-256", enc.encode(data)));
}

async function hmac(key: ArrayBuffer | Uint8Array, data: string): Promise<ArrayBuffer> {
  const k = await crypto.subtle.importKey("raw", key, { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  return crypto.subtle.sign("HMAC", k, enc.encode(data));
}

export interface SignInput {
  keyId: string;
  secret: string;
  region: string;
  service: string;
  host: string;
  path: string;
  body: string;
  now: Date;
}

/** The headers of a signed `POST` with a JSON body (AWS Signature Version 4, no query string). */
export async function signV4(s: SignInput): Promise<Record<string, string>> {
  const amzDate = s.now.toISOString().replace(/[:-]|\.\d{3}/g, ""); // 20261215T021532Z
  const date = amzDate.slice(0, 8);
  const payloadHash = await sha256Hex(s.body);
  const contentType = "application/json";
  const canonicalHeaders =
    `content-type:${contentType}\n` + `host:${s.host}\n` + `x-amz-content-sha256:${payloadHash}\n` + `x-amz-date:${amzDate}\n`;
  const signedHeaders = "content-type;host;x-amz-content-sha256;x-amz-date";
  const canonicalRequest = ["POST", s.path, "", canonicalHeaders, signedHeaders, payloadHash].join("\n");
  const scope = `${date}/${s.region}/${s.service}/aws4_request`;
  const stringToSign = ["AWS4-HMAC-SHA256", amzDate, scope, await sha256Hex(canonicalRequest)].join("\n");
  const kDate = await hmac(enc.encode(`AWS4${s.secret}`), date);
  const kRegion = await hmac(kDate, s.region);
  const kService = await hmac(kRegion, s.service);
  const kSigning = await hmac(kService, "aws4_request");
  const signature = hex(await hmac(kSigning, stringToSign));
  return {
    "content-type": contentType,
    "x-amz-content-sha256": payloadHash,
    "x-amz-date": amzDate,
    authorization: `AWS4-HMAC-SHA256 Credential=${s.keyId}/${scope}, SignedHeaders=${signedHeaders}, Signature=${signature}`,
  };
}
