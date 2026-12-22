#!/usr/bin/env node
// Reads Send feedback reports: fetches them from the D1 database with Wrangler, opens each with the feedback key's
// private half, and shows them, newest first. The key comes from UMBRATIC_FEEDBACK_KEY (64 hex characters), the macOS
// Keychain item "Umbratic feedback", or the file ~/.umbratic-feedback-key. `node read.mjs --serve` shows them on a page
// at 127.0.0.1 (opened in the browser; --no-open leaves it), `node read.mjs` prints every report, `--since 2026-12-01`
// those from that day on, `--logs` their logs too, and `--delete <id>…` removes reports once read. Reports are opened
// here, in Node: the key goes nowhere, and the page talks only to this computer.
import {execFile, execFileSync, spawn} from 'node:child_process';
import {createDecipheriv, createPrivateKey, createPublicKey, diffieHellman, hkdfSync} from 'node:crypto';
import {existsSync, readFileSync, writeFileSync} from 'node:fs';
import {createServer} from 'node:http';
import {homedir} from 'node:os';
import {dirname, join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {promisify} from 'node:util';

const here = dirname(fileURLToPath(import.meta.url));
const argv = process.argv.slice(2);
const flag = name => argv.includes(name);
const value = name => { const at = argv.indexOf(name); return at >= 0 ? argv[at + 1] : undefined; };
const fail = message => { console.error(message); process.exit(1); };
/** Beside Umbratic's own data; the file in the home folder is where it was before. */
const DATA = process.platform === 'darwin' ? join(homedir(), 'Library/Application Support/Umbratic')
  : process.platform === 'win32' ? join(process.env.APPDATA || join(homedir(), 'AppData/Roaming'), 'Umbratic')
    : join(process.env.XDG_DATA_HOME || join(homedir(), '.local/share'), 'umbratic');
const KEY_FILE = join(DATA, 'feedback-key');
const OLD_KEY_FILE = join(homedir(), '.umbratic-feedback-key');
const ID = /^[0-9a-f-]{36}$/;
/** Rows from a JSON file in place of the database, to try the reader without Cloudflare. */
const FIXTURE = process.env.UMBRATIC_FEEDBACK_FIXTURE;

/** npm's own npx, run by this Node: Windows starts npx.cmd only through a shell, which would mangle the SQL. */
function npx() {
  const cli = join(dirname(process.execPath), 'node_modules', 'npm', 'bin', 'npx-cli.js');
  return process.platform === 'win32' && existsSync(cli) ? [process.execPath, [cli]] : ['npx', []];
}

async function d1(sql) {
  if (FIXTURE) return fixture(sql);
  const [program, first] = npx();
  const args = [...first, '--yes', 'wrangler@4', 'd1', 'execute', 'umbratic-feedback', '--remote', '--json', '--command', sql];
  try {
    // Reports with logs run to a few hundred KB each, far past execFile's 1 MiB default.
    const {stdout} = await promisify(execFile)(program, args, {cwd: here, maxBuffer: 1 << 30, windowsHide: true});
    return JSON.parse(stdout)[0]?.results ?? [];
  } catch (error) {
    const said = `${error.stdout ?? ''}\n${error.stderr ?? ''}\n${error.message}`;
    if (/CLOUDFLARE_API_TOKEN|wrangler login|not (?:logged|signed) in|authenticat/i.test(said)) {
      throw new Error('Wrangler is not signed in to Cloudflare: run `npx wrangler login` once.');
    }
    let text;
    try { text = JSON.parse(error.stdout).error?.text; } catch {}
    throw new Error(`Wrangler could not read the reports: ${text ?? said.trim().split('\n').at(-1)}`);
  }
}

function fixture(sql) {
  const rows = JSON.parse(readFileSync(FIXTURE, 'utf8'));
  if (sql.startsWith('DELETE')) {
    const ids = new Set(sql.match(/[0-9a-f-]{36}/g));
    writeFileSync(FIXTURE, JSON.stringify(rows.filter(row => !ids.has(row.id)), null, 2));
    return [];
  }
  const since = sql.match(/day >= '([^']+)'/)?.[1] ?? '';
  return rows.filter(row => row.day >= since).sort((a, b) => b.day.localeCompare(a.day));
}

async function remove(ids) {
  await d1(`DELETE FROM reports WHERE id IN (${ids.map(id => `'${id}'`).join(', ')})`);
}

if (flag('--delete')) {
  const ids = argv.slice(argv.indexOf('--delete') + 1).filter(id => ID.test(id));
  if (!ids.length) fail('Name the reports to delete by id.');
  try { await remove(ids); } catch (error) { fail(error.message); }
  console.log(`Deleted ${ids.length}.`);
  process.exit(0);
}

function stored() {
  if (process.platform === 'darwin') {
    try { return execFileSync('security', ['find-generic-password', '-s', 'Umbratic feedback', '-a', 'feedback', '-w'], {encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore']}); } catch {}
  }
  for (const file of [KEY_FILE, OLD_KEY_FILE]) try { return readFileSync(file, 'utf8'); } catch {}
  return undefined;
}

const hex = (process.env.UMBRATIC_FEEDBACK_KEY || stored())?.trim();
if (!hex) fail(`No feedback key: put its 64 hex characters in ${KEY_FILE}${process.platform === 'darwin' ? ', the Keychain item "Umbratic feedback"' : ''} or UMBRATIC_FEEDBACK_KEY.`);
if (!/^[0-9a-f]{64}$/i.test(hex)) fail('The feedback key is not 64 hex characters.');
const raw = Buffer.from(hex, 'hex');
// PKCS #8 for an X25519 key is this fixed prefix and the key's 32 bytes.
const privateKey = createPrivateKey({key: Buffer.concat([Buffer.from('302e020100300506032b656e04220420', 'hex'), raw]), format: 'der', type: 'pkcs8'});
const recipient = Buffer.from(createPublicKey(privateKey).export({format: 'jwk'}).x, 'base64url');

/** The steps of crates/umbratic-engine/src/feedback.rs `seal`, the other way. */
function open(sealed, clear) {
  const bytes = Buffer.from(sealed, 'base64url');
  const theirs = bytes.subarray(0, 32);
  const publicKey = createPublicKey({key: {kty: 'OKP', crv: 'X25519', x: theirs.toString('base64url')}, format: 'jwk'});
  const shared = diffieHellman({privateKey, publicKey});
  const key = Buffer.from(hkdfSync('sha256', shared, Buffer.concat([theirs, recipient]), 'umbratic feedback v1', 32));
  const decipher = createDecipheriv('aes-256-gcm', key, Buffer.alloc(12));
  decipher.setAAD(Buffer.from(clear));
  decipher.setAuthTag(bytes.subarray(bytes.length - 16));
  return JSON.parse(Buffer.concat([decipher.update(bytes.subarray(32, bytes.length - 16)), decipher.final()]).toString('utf8'));
}

/** Every report from `since` on, newest first, opened: `message` is undefined when this key does not open it. */
async function reports(since) {
  const rows = await d1(`SELECT id, day, kind, app, sealed FROM reports${since ? ` WHERE day >= '${since}'` : ''} ORDER BY day DESC, rowid DESC`);
  return rows.map(({id, day, kind, app, sealed}) => {
    try {
      const {message, logs} = open(sealed, `${kind}\n${app}`);
      return {id, day, kind, app, message, logs};
    } catch {
      return {id, day, kind, app};
    }
  });
}

const KIND = {bug: 'Bug', idea: 'Idea', feedback: 'Feedback'};
const escape = text => String(text).replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`);

function page(list, error) {
  const items = error ? `<p class="note">${escape(error)}</p>`
    : !list.length ? '<p class="note">No reports.</p>'
    : list.map(report => `<article>
  <header><span>${escape(report.day)} · ${escape(KIND[report.kind] ?? report.kind)} · ${escape(report.app)}</span>
    <form method="post" action="/delete" onsubmit="return confirm('Delete this report?')"><input type="hidden" name="id" value="${escape(report.id)}"><button>Delete</button></form></header>
  ${report.message === undefined ? '<p class="note">Could not be opened with this key.</p>' : `<p class="message">${escape(report.message)}</p>`}
  ${report.logs === undefined ? '' : `<details><summary>Logs</summary><pre>${escape(report.logs)}</pre></details>`}
</article>`).join('\n');
  return `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Feedback</title>
<style>
:root { color-scheme: light dark; font: 14px/1.5 system-ui, sans-serif; }
body { max-width: 760px; margin: 32px auto; padding: 0 20px; }
h1 { font-size: 20px; margin: 0; }
.top { display: flex; align-items: center; justify-content: space-between; margin-bottom: 16px; }
article { border-top: 1px solid color-mix(in srgb, currentColor 15%, transparent); padding: 14px 0; }
article header { display: flex; align-items: center; justify-content: space-between; gap: 12px; opacity: .65; font-size: 13px; }
form { margin: 0; }
.message { white-space: pre-wrap; margin: 6px 0 0; }
.note { opacity: .65; }
details { margin-top: 8px; }
summary { cursor: pointer; opacity: .65; font-size: 13px; }
pre { font-size: 12px; overflow: auto; max-height: 420px; padding: 10px; border-radius: 6px; background: color-mix(in srgb, currentColor 6%, transparent); }
button, a.button { font: inherit; font-size: 13px; color: inherit; text-decoration: none; cursor: pointer; padding: 3px 10px; border-radius: 6px; border: 1px solid color-mix(in srgb, currentColor 25%, transparent); background: none; }
</style></head>
<body><div class="top"><h1>Feedback</h1><a class="button" href="/">Refresh</a></div>
${items}
</body></html>`;
}

function serve() {
  const server = createServer(async (request, response) => {
    const {port} = server.address();
    const host = request.headers.host;
    // Only this computer's own address: a page elsewhere that rebinds its name to 127.0.0.1 is turned away.
    if (host !== `127.0.0.1:${port}` && host !== `localhost:${port}`) { response.writeHead(403).end(); return; }
    const path = new URL(request.url, `http://${host}`).pathname;
    try {
      if (request.method === 'GET' && path === '/') {
        let list, error;
        try { list = await reports(); } catch (problem) { error = problem.message; }
        response.writeHead(200, {'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store'}).end(page(list, error));
      } else if (request.method === 'POST' && path === '/delete' && request.headers.origin === `http://${host}`) {
        let body = '';
        for await (const chunk of request) { body += chunk; if (body.length > 1000) break; }
        const id = new URLSearchParams(body).get('id') ?? '';
        if (ID.test(id)) await remove([id]);
        response.writeHead(303, {Location: '/'}).end();
      } else {
        response.writeHead(404).end();
      }
    } catch (problem) {
      response.writeHead(500, {'Content-Type': 'text/html; charset=utf-8'}).end(page([], problem.message));
    }
  });
  const ready = () => {
    const url = `http://127.0.0.1:${server.address().port}/`;
    console.log(`Feedback at ${url} (Ctrl+C stops it).`);
    if (flag('--no-open')) return;
    const [program, args] = process.platform === 'win32' ? ['cmd', ['/c', 'start', '', url]] : [process.platform === 'darwin' ? 'open' : 'xdg-open', [url]];
    spawn(program, args, {detached: true, stdio: 'ignore', windowsHide: true}).on('error', () => {}).unref();
  };
  // 4180 when it is free, so the address stays the same; any free port when it is not.
  server.once('error', error => {
    if (error.code !== 'EADDRINUSE') fail(error.message);
    server.listen(0, '127.0.0.1', ready);
  });
  server.listen(4180, '127.0.0.1', ready);
}

if (flag('--serve')) {
  serve();
} else {
  const since = value('--since');
  if (since && !/^\d{4}-\d{2}-\d{2}$/.test(since)) fail('--since takes a day: 2026-12-01.');
  let list;
  try { list = await reports(since); } catch (error) { fail(error.message); }
  for (const report of list) {
    console.log(`\n── ${report.day} · ${report.kind} · ${report.app} · ${report.id}`);
    if (report.message === undefined) { console.log('(could not be opened with this key)'); continue; }
    console.log(report.message);
    if (report.logs !== undefined) console.log(flag('--logs') ? `\n${report.logs}` : `\n(logs included: ${report.logs.length} characters, --logs prints them)`);
  }
  console.log(`\n${list.length} report${list.length === 1 ? '' : 's'}.`);
}
