// Umbratic's feedback box (feedback.umbratic.ai). The app seals each report on the computer it was written on, to a key
// whose private half only Umbratic's maintainer holds (crates/umbratic-engine/src/feedback.rs), and this keeps it as it
// came: the kind, one line naming Umbratic's version and the system, the day it arrived, and the sealed rest, which it
// cannot read. No address, no exact time and no header is kept. The sender's address only goes, hashed, to Cloudflare's
// rate limiter, which forgets it within a minute.

const KINDS = new Set(['bug', 'idea', 'feedback']);
/** The longest body: a 4000 character message and 160 KiB of logs, sealed and in base64. */
const BODY_MAX = 300_000;
/** Reports kept a day, whoever sends them, so a flood costs nothing. */
const DAY_MAX = 500;
/** "Umbratic 0.3.1 · macOS 15.1 · arm64". */
const APP = /^Umbratic [0-9A-Za-z.+-]{1,32}( · [^\n\r]{1,48}){0,3}$/;
const SEALED = /^[A-Za-z0-9_-]{64,}$/;

const json = (status, body) => new Response(JSON.stringify(body), {status, headers: {'Content-Type': 'application/json', 'Cache-Control': 'no-store'}});
const refuse = (status, message) => json(status, {error: {message}});

async function digest(text) {
  const bytes = new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text)));
  return [...bytes.slice(0, 16)].map(byte => byte.toString(16).padStart(2, '0')).join('');
}

export default {
  async fetch(request, env) {
    if (new URL(request.url).pathname !== '/') return refuse(404, 'Not found.');
    if (request.method !== 'POST') return refuse(405, 'Send a report with POST.');
    if (Number(request.headers.get('Content-Length') ?? 0) > BODY_MAX) return refuse(413, 'This report is too long.');
    const text = await request.text();
    if (text.length > BODY_MAX) return refuse(413, 'This report is too long.');
    let report;
    try { report = JSON.parse(text); } catch { return refuse(400, 'This report could not be read.'); }
    const {v, kind, app, sealed} = report ?? {};
    if (v !== 1 || !KINDS.has(kind) || typeof app !== 'string' || !APP.test(app) || typeof sealed !== 'string' || !SEALED.test(sealed)) {
      return refuse(400, 'This report could not be read. Update Umbratic and try again.');
    }
    const day = new Date().toISOString().slice(0, 10);
    const sender = await digest(`${day} ${request.headers.get('CF-Connecting-IP') ?? ''}`);
    const {success} = await env.LIMIT.limit({key: sender});
    if (!success) return refuse(429, 'Feedback was sent a moment ago. Try again in a minute.');
    const today = await env.DB.prepare('SELECT count(*) AS n FROM reports WHERE day = ?').bind(day).first('n');
    if (today >= DAY_MAX) return refuse(429, 'Feedback is full for today. Try again tomorrow.');
    await env.DB.prepare('INSERT INTO reports (id, day, kind, app, sealed) VALUES (?, ?, ?, ?, ?)')
      .bind(crypto.randomUUID(), day, kind, app, sealed).run();
    return json(200, {ok: true});
  },
};
