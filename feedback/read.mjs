#!/usr/bin/env node
// Reads Send feedback reports: fetches them from the D1 database with Wrangler, opens each with the feedback key's
// private half, and prints them, newest first. The key comes from UMBRATIC_FEEDBACK_KEY (64 hex characters) or the
// macOS Keychain item "Umbratic feedback". `node read.mjs` prints every report, `--since 2026-12-01` those from that
// day on, `--logs` their logs too, and `--delete <id>…` removes reports once read.
import {execFileSync} from 'node:child_process';
import {createDecipheriv, createPrivateKey, createPublicKey, diffieHellman, hkdfSync} from 'node:crypto';
import {dirname} from 'node:path';
import {fileURLToPath} from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const argv = process.argv.slice(2);
const flag = name => argv.includes(name);
const value = name => { const at = argv.indexOf(name); return at >= 0 ? argv[at + 1] : undefined; };

function d1(sql) {
  const out = execFileSync('npx', ['--yes', 'wrangler@4', 'd1', 'execute', 'umbratic-feedback', '--remote', '--json', '--command', sql], {cwd: here, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit']});
  return JSON.parse(out)[0]?.results ?? [];
}

if (flag('--delete')) {
  const ids = argv.slice(argv.indexOf('--delete') + 1).filter(id => /^[0-9a-f-]{36}$/.test(id));
  if (!ids.length) { console.error('Name the reports to delete by id.'); process.exit(1); }
  d1(`DELETE FROM reports WHERE id IN (${ids.map(id => `'${id}'`).join(', ')})`);
  console.log(`Deleted ${ids.length}.`);
  process.exit(0);
}

const hex = process.env.UMBRATIC_FEEDBACK_KEY?.trim()
  || execFileSync('security', ['find-generic-password', '-s', 'Umbratic feedback', '-a', 'feedback', '-w'], {encoding: 'utf8'}).trim();
if (!/^[0-9a-f]{64}$/i.test(hex)) { console.error('The feedback key is not 64 hex characters.'); process.exit(1); }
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

const since = value('--since');
if (since && !/^\d{4}-\d{2}-\d{2}$/.test(since)) { console.error('--since takes a day: 2026-12-01.'); process.exit(1); }
const rows = d1(`SELECT id, day, kind, app, sealed FROM reports${since ? ` WHERE day >= '${since}'` : ''} ORDER BY day DESC, rowid DESC`);
for (const row of rows) {
  console.log(`\n── ${row.day} · ${row.kind} · ${row.app} · ${row.id}`);
  try {
    const report = open(row.sealed, `${row.kind}\n${row.app}`);
    console.log(report.message);
    if (report.logs !== undefined) console.log(flag('--logs') ? `\n${report.logs}` : `\n(logs included: ${report.logs.length} characters, --logs prints them)`);
  } catch {
    console.log('(could not be opened with this key)');
  }
}
console.log(`\n${rows.length} report${rows.length === 1 ? '' : 's'}.`);
