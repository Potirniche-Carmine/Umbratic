export const JSON_BODY_LIMIT = 256 * 1024;

export class HttpError extends Error {
  constructor(
    public status: number,
    public code: string,
    message: string,
  ) {
    super(message);
  }
}

export const invalid = (message: string) => new HttpError(400, "invalid", message);
export const unauthorized = () => new HttpError(401, "unauthorized", "Sign in first.");
export const notFound = (message = "Not found.") => new HttpError(404, "not_found", message);

export function json(data: unknown, status = 200, headers?: HeadersInit): Response {
  const h = new Headers(headers);
  h.set("Content-Type", "application/json; charset=utf-8");
  return new Response(JSON.stringify(data), { status, headers: h });
}

/** The error code of each error response made here, for the request's log line (index.ts), without reading its body. */
export const errorCodes = new WeakMap<Response, string>();

export function errorResponse(status: number, code: string, message: string, headers?: HeadersInit): Response {
  const res = json({ error: { code, message } }, status, headers);
  errorCodes.set(res, code);
  return res;
}

/** The JSON error response for an HttpError. */
export function httpErrorResponse(e: HttpError): Response {
  return errorResponse(e.status, e.code, e.message);
}

export function noContent(): Response {
  return new Response(null, { status: 204 });
}

// The pages' security headers (pages.ts). Scripts, styles and everything else come from the relay alone; with Turnstile
// switched on (TURNSTILE_SITE_KEY), its one origin is added for its script and frame, as Relua does it.
export const CSP =
  "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; object-src 'none'; " +
  "base-uri 'none'; frame-ancestors 'none'; form-action 'none'";
export const TURNSTILE_CSP =
  "default-src 'none'; script-src 'self' https://challenges.cloudflare.com; style-src 'self'; img-src 'self'; " +
  "connect-src 'self' https://challenges.cloudflare.com; frame-src https://challenges.cloudflare.com; object-src 'none'; " +
  "base-uri 'none'; frame-ancestors 'none'; form-action 'none'";
export const PERMISSIONS_POLICY = "camera=(), microphone=(), geolocation=()";
export const HSTS = "max-age=31536000";

/** Applies the headers every /api response carries and drops any CORS header: no other origin may call the API. */
export function finalize(res: Response): Response {
  const headers = new Headers(res.headers);
  for (const name of [...headers.keys()]) {
    if (name.toLowerCase().startsWith("access-control-")) headers.delete(name);
  }
  headers.set("Cache-Control", "no-store");
  headers.set("X-Content-Type-Options", "nosniff");
  headers.set("Referrer-Policy", "no-referrer");
  headers.set("Strict-Transport-Security", HSTS);
  const out = new Response(res.body, { status: res.status, statusText: res.statusText, headers });
  const code = errorCodes.get(res);
  if (code !== undefined) errorCodes.set(out, code);
  return out;
}

/** Reads at most `max` bytes of a request body; larger bodies are rejected without buffering them. */
export async function readBody(request: Request, max = JSON_BODY_LIMIT): Promise<Uint8Array> {
  const declared = request.headers.get("content-length");
  if (declared !== null && Number(declared) > max) throw new HttpError(413, "too_large", "Request body too large.");
  if (!request.body) return new Uint8Array(0);
  const reader = request.body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    total += value.byteLength;
    if (total > max) {
      await reader.cancel().catch(() => {});
      throw new HttpError(413, "too_large", "Request body too large.");
    }
    chunks.push(value);
  }
  if (chunks.length === 1) return chunks[0]!;
  const out = new Uint8Array(total);
  let offset = 0;
  for (const c of chunks) {
    out.set(c, offset);
    offset += c.byteLength;
  }
  return out;
}

export async function readJson(request: Request, max = JSON_BODY_LIMIT): Promise<unknown> {
  const bytes = await readBody(request, max);
  if (bytes.byteLength === 0) throw invalid("Expected a JSON body.");
  try {
    return JSON.parse(new TextDecoder().decode(bytes));
  } catch {
    throw invalid("Malformed JSON.");
  }
}

export function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

// ASCII controls, C1 controls, line/paragraph separators, and invisible zero-width format characters.
const CONTROL_RE = /[\u0000-\u001f\u007f-\u009f\u200b-\u200d\u2028\u2029\u2060-\u2065\u206a-\u206f\ufeff]/;

/** Plain single-line text: trimmed, 1..max characters, no control characters. */
export function plainText(v: unknown, field: string, max: number): string {
  if (typeof v !== "string") throw invalid(`${field} must be text.`);
  const s = v.trim();
  const length = [...s].length;
  if (length < 1 || length > max) throw invalid(`${field} must be 1 to ${max} characters.`);
  if (CONTROL_RE.test(s)) throw invalid(`${field} cannot contain control characters.`);
  return s;
}

// Strict ASCII email validation (lowercased): 1..64 char local-part with no leading/trailing/consecutive dots,
// ASCII domain labels 1..63 chars (no leading/trailing hyphen), at least 2 labels, alphabetic or xn-- TLD, <= 254 total.
export const EMAIL_RE =
  /^(?=.{3,254}$)(?=[a-z0-9!#$%&'*+/=?^_`{|}~.-]{1,64}@)[a-z0-9!#$%&'*+/=?^_`{|}~-]+(?:\.[a-z0-9!#$%&'*+/=?^_`{|}~-]+)*@(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+(?:[a-z]{2,63}|xn--[a-z0-9](?:[a-z0-9-]{0,57}[a-z0-9])?)$/;

export function normalizeEmail(v: unknown): string | null {
  if (typeof v !== "string") return null;
  const email = v.trim().toLowerCase();
  if (email.length > 254 || !EMAIL_RE.test(email)) return null;
  return email;
}

export function base64url(bytes: Uint8Array): string {
  let s = "";
  for (const b of bytes) s += String.fromCharCode(b);
  return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function randomId(byteLength: number): string {
  return base64url(crypto.getRandomValues(new Uint8Array(byteLength)));
}

/** The bytes of canonical unpadded base64url text of exactly `length` bytes, or null for anything else. */
export function fromBase64url(text: unknown, length: number): Uint8Array | null {
  if (typeof text !== "string" || text.length !== Math.ceil((length * 4) / 3) || !/^[A-Za-z0-9_-]+$/.test(text)) return null;
  let bin: string;
  try {
    bin = atob(text.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - (text.length % 4)) % 4));
  } catch {
    return null;
  }
  if (bin.length !== length) return null;
  const out = Uint8Array.from(bin, (c) => c.charCodeAt(0));
  // Only the one spelling of these bytes: spare bits in the last character would let one key have several.
  return base64url(out) === text ? out : null;
}

/** A pairing id: 16 random bytes in base64url (docs/remote.md), whose last character carries two spare bits. */
export const PAIRING_ID_RE = /^[A-Za-z0-9_-]{21}[AQgw]$/;
/** A device id, made the same way. */
export const DEVICE_ID_RE = PAIRING_ID_RE;

/** A device's name as docs/remote.md says: plain text, trimmed, without control characters, cut to 60 characters. */
export function deviceName(v: unknown): string {
  if (typeof v !== "string") throw invalid("name must be text.");
  const s = [...v.replace(new RegExp(CONTROL_RE.source, "g"), " ").replace(/\s+/g, " ").trim()].slice(0, 60).join("").trim();
  if (s.length === 0) throw invalid("name must not be empty.");
  return s;
}
