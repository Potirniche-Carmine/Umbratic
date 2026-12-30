// Times what a person does in the interface, on a large made-up database and a slowed processor.
//   node scripts/perf-ui.mjs [--only <text>] [--throttle 6] [--rounds 5] [--profile] [--shots <folder>] [--no-build]
// Needs a built engine (UMBRATIC_ENGINE, or target/debug or target/release/umbratic-engine) and a Chromium
// (UMBRATIC_CHROMIUM, or Playwright's headless shell). Everything it makes is in a temporary folder.
// For each action it says how long from the press to the frame that shows its result, and the longest stretch the
// page could not answer in. `--profile` builds unminified and lists the functions that took the time.
import {spawn, spawnSync} from 'node:child_process';
import {existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, statSync, writeFileSync} from 'node:fs';
import {createServer} from 'node:net';
import {homedir, tmpdir} from 'node:os';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {DatabaseSync} from 'node:sqlite';
import {deflateSync} from 'node:zlib';

const root = fileURLToPath(new URL('../', import.meta.url));
const args = process.argv.slice(2);
const flag = name => args.includes(`--${name}`);
const option = (name, fallback) => (flag(name) ? args[args.indexOf(`--${name}`) + 1] : fallback);
const only = option('only', ''), throttle = Number(option('throttle', 6)), rounds = Number(option('rounds', 5)), shots = option('shots', '');
const profiling = flag('profile');
const wait = ms => new Promise(resolve => setTimeout(resolve, ms));

function engineProgram() {
  const built = ['debug', 'release'].map(kind => join(process.env.CARGO_TARGET_DIR || join(root, 'target'), kind, 'umbratic-engine')).filter(existsSync);
  const found = process.env.UMBRATIC_ENGINE || built.sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs)[0];
  if (!found) throw new Error('Build the engine first: cargo build -p umbratic-engine');
  return found;
}
function chromium() {
  if (process.env.UMBRATIC_CHROMIUM) return process.env.UMBRATIC_CHROMIUM;
  const kept = join(homedir(), process.platform === 'darwin' ? 'Library/Caches/ms-playwright' : '.cache/ms-playwright');
  for (const name of existsSync(kept) ? readdirSync(kept).filter(item => item.startsWith('chromium_headless_shell')).sort().reverse() : []) {
    for (const folder of readdirSync(join(kept, name))) {
      const program = join(kept, name, folder, 'chrome-headless-shell');
      if (existsSync(program)) return program;
    }
  }
  throw new Error('No Chromium was found: set UMBRATIC_CHROMIUM.');
}
const freePort = () => new Promise(resolve => { const server = createServer().listen(0, '127.0.0.1', () => { const {port} = server.address(); server.close(() => resolve(port)); }); });

const running = [];
function startEngine(home, port) {
  const child = spawn(engineProgram(), ['--port', String(port), '--web', join(root, 'build/web')], {env: {...process.env, UMBRATIC_HOME: home}, stdio: ['ignore', 'pipe', 'ignore']});
  running.push(child);
  return new Promise((resolve, reject) => {
    let said = '';
    child.stdout.on('data', data => { said += data; const end = said.indexOf('\n'); if (end > 0) resolve({child, ...JSON.parse(said.slice(0, end))}); });
    child.on('exit', code => reject(new Error(`The engine ended (${code}).`)));
  });
}
const ended = child => new Promise(resolve => { child.once('exit', resolve); child.kill('SIGTERM'); });

const PROSE = 'I moved the storage layer onto the new queries and checked **every** caller. The change is in `crates/engine/src/store.rs` and [notes](docs/notes.md).\n\n- `open_channel` reads one page\n- `steps_page` uses the covering index\n- the board no longer sorts\n\n';
const CODE = '```rust\npub fn open(file: &Path) -> Result<Store> {\n    let db = Self::connect(file)?;\n    Self::ready(db)\n}\n```\n\n';
const TABLE = '| Query | Before | After |\n| --- | ---: | ---: |\n| open | 14 ms | 2 ms |\n| board | 31 ms | 3 ms |\n\n';

/** Minimal valid PNG generator (640x400 patterned preview ~20-35 KB) for deterministic cached preview seeding. */
function makePreviewPng(seedByte, dark) {
  const width = 640, height = 400;
  const raw = Buffer.alloc((width * 3 + 1) * height);
  const bg = dark ? 24 : 245;
  for (let y = 0; y < height; y++) {
    const row = y * (width * 3 + 1);
    raw[row] = 0;
    for (let x = 0; x < width; x++) {
      const p = row + 1 + x * 3;
      if (y < 48 || ((x ^ y ^ seedByte) & 31) < 3) {
        raw[p] = (seedByte * 37 + x) & 255;
        raw[p + 1] = (seedByte * 61 + y) & 255;
        raw[p + 2] = (seedByte * 97 + ((x + y) >> 1)) & 255;
      } else {
        raw[p] = bg;
        raw[p + 1] = bg;
        raw[p + 2] = bg + (dark ? 4 : -4);
      }
    }
  }
  const crcTable = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
    crcTable[n] = c >>> 0;
  }
  const crc32 = buf => {
    let c = 0xffffffff;
    for (let i = 0; i < buf.length; i++) c = crcTable[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
    return (c ^ 0xffffffff) >>> 0;
  };
  const chunk = (type, data) => {
    const head = Buffer.alloc(8);
    head.writeUInt32BE(data.length, 0);
    head.write(type, 4, 4, 'ascii');
    const body = Buffer.concat([head.subarray(4), data]);
    const tail = Buffer.alloc(4);
    tail.writeUInt32BE(crc32(body), 0);
    return Buffer.concat([head, data, tail]);
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; ihdr[9] = 2; ihdr[10] = 0; ihdr[11] = 0; ihdr[12] = 0;
  const idat = deflateSync(raw, {level: 1});
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', ihdr), chunk('IDAT', idat), chunk('IEND', Buffer.alloc(0))]);
}

/** Valid multi-page PDF with vector bars so hayro renders real pages. */
function makePdf(pages) {
  const kids = Array.from({length: pages}, (_, i) => `${4 + i} 0 R`).join(' ');
  const stream = '0.12 0.32 0.72 rg 36 620 520 42 re f\n0.88 0.9 0.94 rg 36 420 520 180 re f\n0.15 0.16 0.2 rg 36 320 340 20 re f\n';
  const objects = [
    '<< /Type /Catalog /Pages 2 0 R >>',
    `<< /Type /Pages /Kids [${kids}] /Count ${pages} >>`,
    `<< /Length ${Buffer.byteLength(stream)} >>\nstream\n${stream}endstream`,
    ...Array.from({length: pages}, () => '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 3 0 R >>'),
  ];
  let out = '%PDF-1.4\n';
  const offsets = [];
  objects.forEach((obj, i) => {
    offsets.push(Buffer.byteLength(out));
    out += `${i + 1} 0 obj\n${obj}\nendobj\n`;
  });
  const xref = Buffer.byteLength(out);
  out += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`;
  for (const offset of offsets) out += `${String(offset).padStart(10, '0')} 00000 n \n`;
  out += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return Buffer.from(out, 'ascii');
}

/** Generates a realistic ~250 KB interactive HTML dashboard artifact. */
function makeLargeHtml(title, color) {
  const row = i => `<tr data-row="${i}"><td>service-${i}</td><td>${(i * 17) % 100}%</td><td>${(i * 3.14).toFixed(2)} ms</td><td><span class="pill">healthy</span></td><td>Region ${(i % 5) + 1} cluster metrics and latency rollup</td></tr>`;
  const rows = Array.from({length: 1450}, (_, i) => row(i)).join('\n');
  return `<!doctype html><meta charset="utf-8"><title>${title}</title><style>:root{color-scheme:light dark}body{font:15px/1.5 system-ui;margin:0;padding:36px 48px}h1{font-size:36px;margin:0 0 18px;color:${color}}table{width:100%;border-collapse:collapse}td,th{padding:8px 10px;border-bottom:1px solid #8883;text-align:left}.pill{padding:2px 8px;border-radius:999px;background:${color}22;color:${color}}</style><h1>${title}</h1><p>Interactive performance dashboard (${rows.length} bytes of table markup).</p><table><thead><tr><th>Service</th><th>Load</th><th>P95</th><th>Status</th><th>Notes</th></tr></thead><tbody>${rows}</tbody></table><script>document.querySelectorAll('tr[data-row]').forEach(r => r.dataset.ready = '1');</script>`;
}

/** 60 chats of 300 messages, 40 steps for each of the last runs, 20 tasks each, 24 artifacts (with cached previews), and 120 skills. */
function seed(home) {
  const db = new DatabaseSync(join(home, 'umbratic.sqlite'));
  db.exec('pragma foreign_keys = on; begin');
  db.exec("insert or ignore into authors (id, name, role, provider, model, effort) values (901, 'Lead', 0, 0, 'opus', ''), (902, 'Worker', 1, 1, 'gpt', '')");
  db.exec(`insert into projects (id, name, folder, extra_folders, seed, picture, created_at) values ('p1', 'Workbench', '${root.replace(/'/g, "''")}', '[]', '00aa11bb22cc33dd', null, 1750000000000)`);
  const channel = db.prepare("insert into channels (id, project_id, kind, name, folder, read_seq, last_seq, last_task_id, step_count, created_at) values (?, 'p1', 0, ?, ?, 300, 300, 20, 0, ?)");
  const message = db.prepare("insert into messages (id, channel_id, run_id, seq, sender, recipients, kind, main, body, author_id, at) values (?, ?, ?, ?, ?, ?, 0, 1, ?, ?, ?)");
  const step = db.prepare('insert into steps (channel_id, run_id, handle, after_seq, kind, body, detail, at) values (?, ?, ?, ?, ?, ?, ?, ?)');
  const task = db.prepare("insert into tasks (channel_id, id, handle, title, status, writes, request, author_id, root_seq, created_at, updated_at) values (?, ?, ?, ?, 2, 1, 'Do it.', 902, 1, ?, ?)");
  const at = Date.now() - 3_600_000;
  for (let c = 0; c < 60; c++) {
    const id = `chat-${String(c).padStart(2, '0')}`;
    channel.run(id, `Speed chat ${c}`, root, at + c);
    for (let m = 1; m <= 300; m++) {
      const mine = m % 2 === 1, run = `r-${c}-${Math.ceil(m / 2)}`;
      const extraLink = (!mine && m === 300 && c === 58) ? '\n\nInspect the main store implementation in [store.rs](crates/umbratic-engine/src/store.rs).\n' : '';
      message.run(`${id}-m${m}`, id, run, m, mine ? 'user' : 'lead', mine ? 'lead' : 'user', mine ? `Please look at part ${m} again and make it faster.` : PROSE + (m % 4 ? CODE : TABLE) + PROSE + extraLink, mine ? null : 901, at + m * 1000);
      if (!mine && m > 260) for (let s = 0; s < 40; s++) step.run(id, run, 'lead', m - 1, s % 3 === 0 ? 1 : s % 3 === 1 ? 2 : 0, s % 3 === 0 ? 'Reading store.rs' : 'Looked at the plan of each query and what it scans.', s % 3 === 0 ? 'crates/engine/src/store.rs' : null, at + m * 1000 + s);
    }
    for (let t = 1; t <= 20; t++) task.run(id, t, `worker-${(t % 3) + 1}`, `Speed task ${c}.${t}`, at, at + t);
  }
  db.exec("delete from settings where key = 'first_channel'; commit");
  db.close();

  // Seed 24 realistic artifacts: 3 large ~250 KB interactive HTML reports (newest), 1 4-page PDF, and 20 standard HTML pages,
  // each with pre-rendered light & dark cached preview PNGs so Artifacts grid loading exercises real 24-card preview transfer.
  const allArtifacts = [
    ...Array.from({length: 20}, (_, i) => {
      const [title, color, body] = PAGES[i % PAGES.length];
      return {id: `page-${i + 4}`, title: i < PAGES.length ? title : `${title} ${i + 1}`, file: 'Page.html', color, kind: 'html', body, ts: at + i};
    }),
    {id: 'pdf-0', title: 'Architecture spec', file: 'Architecture-spec.pdf', color: '#2f6fde', kind: 'pdf', ts: at + 100},
    {id: 'report-2', title: 'Report 2', file: 'Report-2.html', color: '#1f8a5b', kind: 'large', ts: at + 200},
    {id: 'report-1', title: 'Report 1', file: 'Report-1.html', color: '#d9532c', kind: 'large', ts: at + 300},
    {id: 'report-0', title: 'Report 0', file: 'Report-0.html', color: '#2f6fde', kind: 'large', ts: at + 400},
  ];
  const pdfBytes = makePdf(4);
  allArtifacts.forEach((item, n) => {
    const folder = join(home, 'artifacts/p1', item.id);
    mkdirSync(folder, {recursive: true});
    writeFileSync(join(folder, 'artifact.json'), JSON.stringify({title: item.title, file: item.file, channelId: 'chat-59', provider: null, createdAt: item.ts, updatedAt: item.ts}));
    if (item.kind === 'pdf') {
      writeFileSync(join(folder, item.file), pdfBytes);
    } else if (item.kind === 'large') {
      writeFileSync(join(folder, item.file), makeLargeHtml(item.title, item.color));
    } else {
      writeFileSync(join(folder, item.file), `<!doctype html><meta charset="utf-8"><style>:root{color-scheme:light dark}body{font:18px system-ui;margin:0;padding:56px 72px}h1{font-size:52px;margin:0 0 20px;color:${item.color}}i{display:block;height:26px;margin:14px 0;border-radius:6px;background:${item.color}}</style><h1>${item.title}</h1>${item.body}`);
    }
    writeFileSync(join(folder, '.preview-light.png'), makePreviewPng(n + 1, false));
    writeFileSync(join(folder, '.preview-dark.png'), makePreviewPng(n + 1, true));
  });

  // Seed 120 Umbratic skills so + -> Skills and @ -> Skills exercise real fuzzy search and list rendering.
  const skillsDir = join(home, 'skills');
  mkdirSync(skillsDir, {recursive: true});
  const verbs = ['deploy', 'audit', 'profile', 'verify', 'migrate', 'release', 'benchmark', 'review', 'inspect', 'format'];
  const nouns = ['database', 'queries', 'artifacts', 'previews', 'menus', 'sidebar', 'board', 'viewer', 'engine', 'server', 'mobile', 'desktop'];
  for (let i = 0; i < 120; i++) {
    const name = `${verbs[i % verbs.length]}-${nouns[Math.floor(i / verbs.length) % nouns.length]}-${String(i).padStart(3, '0')}`;
    const desc = `Run ${verbs[i % verbs.length]} checks across the ${nouns[Math.floor(i / verbs.length) % nouns.length]} subsystem and report metrics.`;
    writeFileSync(join(skillsDir, `${name}.md`), `---\nname: ${name}\ndescription: ${desc}\n---\n\nFollow the checklist for ${name}.\n`);
  }
}

const BARS = [90, 64, 78, 40, 55].map(width => `<i style="width:${width}%"></i>`).join('');
const PAGES = [['Release plan', '#2f6fde', BARS], ['Launch page', '#d9532c', '<p>One chat for every coding agent.</p>'], ['Usage report', '#1f8a5b', BARS],
  ['Pricing table', '#7a4bd1', '<p>Three plans, side by side.</p>'], ['Team dashboard', '#b8860b', BARS]];

async function connect(port) {
  let target;
  for (let i = 0; i < 100 && !target; i++) {
    try { target = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find(item => item.type === 'page'); } catch { /* Not listening yet. */ }
    if (!target) await wait(50);
  }
  const socket = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise(resolve => { socket.onopen = resolve; });
  let next = 1; const waiting = new Map(), heard = new Map();
  socket.onmessage = event => {
    const said = JSON.parse(event.data), item = waiting.get(said.id);
    if (said.method) heard.get(said.method)?.(said.params);
    if (!item) return;
    waiting.delete(said.id);
    if (said.error) item.reject(new Error(said.error.message)); else item.resolve(said.result);
  };
  const send = (method, params = {}) => new Promise((resolve, reject) => { const id = next++; waiting.set(id, {resolve, reject}); socket.send(JSON.stringify({id, method, params})); });
  const run = async expression => {
    const said = await send('Runtime.evaluate', {expression, awaitPromise: true, returnByValue: true});
    if (said.exceptionDetails) throw new Error(said.exceptionDetails.exception?.description ?? said.exceptionDetails.text);
    return said.result.value;
  };
  return {send, run, on: (method, listener) => heard.set(method, listener)};
}

// In the page: finds what is pressed by its label or its words, and times until `shown` holds and is painted.
const HELPERS = `
window.perf = {
  long: 0, moved: 0,
  find(name, last) {
    const seen = item => { const box = item.getBoundingClientRect(); return box.width > 0 && box.height > 0; };
    const labelled = [...document.querySelectorAll('[aria-label]')].filter(item => item.getAttribute('aria-label').startsWith(name) && seen(item));
    const texts = labelled.length ? labelled : [...document.querySelectorAll('div,span,a')].filter(item => !item.children.length && item.textContent.trim() === name && seen(item));
    return last ? texts[texts.length - 1] : texts[0];
  },
  place(name, last) { const item = this.find(name, last); if (!item) return null; const box = item.getBoundingClientRect(); return {x: box.x + box.width / 2, y: box.y + box.height / 2}; },
  arm(kind, shown) {
    this.long = 0;
    this.done = new Promise((resolve, reject) => {
      const give = setTimeout(() => reject(new Error('It never showed: ' + shown)), 6000);
      addEventListener(kind, event => {
        const from = event.timeStamp;
        const look = () => {
          if (!shown()) return requestAnimationFrame(look);
          clearTimeout(give);
          requestAnimationFrame(() => setTimeout(() => resolve({took: performance.now() - from, long: this.long}), 0));
        };
        requestAnimationFrame(look);
      }, {capture: true, once: true});
    });
  },
};
new PerformanceObserver(list => { for (const item of list.getEntries()) perf.long = Math.max(perf.long, item.duration); }).observe({entryTypes: ['longtask']});
`;

async function main() {
  if (!flag('no-build')) {
    const made = spawnSync(process.execPath, ['apps/web/build.mjs', ...(profiling ? ['--names'] : [])], {cwd: root, stdio: 'ignore'});
    if (made.status !== 0) throw new Error('The interface did not build.');
  }
  const home = mkdtempSync(join(tmpdir(), 'umbratic-perf-'));
  running.home = home;
  const first = await startEngine(home, await freePort());
  await wait(300);
  await ended(first.child);
  seed(home);
  const engine = await startEngine(home, await freePort());
  const port = await freePort();
  running.push(spawn(chromium(), [`--remote-debugging-port=${port}`, `--user-data-dir=${join(home, 'chromium')}`, '--window-size=1440,900', '--no-first-run', 'about:blank'], {stdio: 'ignore'}));
  const page = await connect(port);
  await page.send('Page.enable');
  await page.send('Emulation.setCPUThrottlingRate', {rate: throttle});
  // The page's own link to the engine, for feeding it what agents at work would say.
  await page.send('Page.addScriptToEvaluateOnNewDocument', {source: `window.WebSocket = class extends WebSocket { constructor(...given) { super(...given); window.perfLink = this; this.addEventListener('message', event => { if (window.perfFed && event.isTrusted && event.data.startsWith('{"event"')) return event.stopImmediatePropagation(); const chats = event.data.includes('"channels"') && JSON.parse(event.data).result?.channels; if (chats) window.perfChats = chats; }); } };`});
  const address = `http://127.0.0.1:${new URL(engine.url).port}/#${engine.key}`;
  const results = [];
  const record = (name, times) => {
    const sorted = times.map(item => item.took).sort((a, b) => a - b);
    results.push({action: name, 'median ms': Math.round(sorted[sorted.length >> 1]), 'worst ms': Math.round(sorted.at(-1)), 'longest block ms': Math.round(Math.max(...times.map(item => item.long)))});
  };
  const began = performance.now();
  await page.send('Page.navigate', {url: address});
  await page.run(`new Promise(resolve => { const look = () => document.querySelector('[aria-label="Sidebar"]') && document.body.innerText.includes('Speed chat') ? resolve() : setTimeout(look, 10); look(); })`);
  results.push({action: 'start until chats are listed', 'median ms': Math.round(performance.now() - began)});
  await page.run(HELPERS);
  await wait(1500);
  // Whatever a new install asks first.
  for (const name of ['Continue', 'Skip', 'Start']) { const at = await page.run(`perf.place(${JSON.stringify(name)})`); if (at) { await click(page, at); await wait(400); } }

  // Where the page's own work went, by kind, from the press to the frame.
  const traced = [];
  page.on('Tracing.dataCollected', ({value}) => traced.push(...value));
  const measure = async (name, places, kind, shownOf, act, before, last = false) => {
    if (only && !name.includes(only)) return;
    const times = [];
    let summary = null;
    try {
      for (let round = 0; round < rounds; round++) {
        const target = places(round);
        if (before) await before(round);
        const at = target === null ? null : await page.run(`perf.place(${JSON.stringify(target)}, ${Boolean(last)})`);
        if (target !== null && !at) throw new Error(`"${target}" is not on screen`);
        await page.run(`perf.arm(${JSON.stringify(kind)}, ${shownOf(round)})`);
        if (profiling && round === 1) {
          await page.send('Profiler.enable'); await page.send('Profiler.start');
          traced.length = 0;
          await page.send('Tracing.start', {categories: 'devtools.timeline', transferMode: 'ReportEvents'});
        }
        await act(at, round);
        times.push(await page.run('perf.done'));
        if (profiling && round === 1) {
          summary = hottest((await page.send('Profiler.stop')).profile);
          const over = new Promise(resolve => page.on('Tracing.tracingComplete', resolve));
          await page.send('Tracing.end');
          await over;
          const kinds = new Map();
          for (const {name: kind, dur} of traced) if (dur) { const at = kinds.get(kind) ?? {count: 0, ms: 0}; at.count++; at.ms += dur / 1000; kinds.set(kind, at); }
          console.table([...kinds].sort((a, b) => b[1].ms - a[1].ms).slice(0, 14).map(([kind, {count, ms}]) => ({kind, count, ms: Math.round(ms)})));
        }
        await wait(120);
      }
      record(name, times);
      if (summary) { console.log(`\n${name}`); console.table(summary); }
    } catch (error) { results.push({action: name, 'median ms': `failed: ${error.message}`}); }
    if (shots) { mkdirSync(shots, {recursive: true}); writeFileSync(join(shots, `${name.replace(/\W+/g, '-')}.png`), Buffer.from((await page.send('Page.captureScreenshot')).data, 'base64')); }
  };
  const press = at => click(page, at);
  const has = text => `() => document.body.innerText.includes(${JSON.stringify(text)})`;
  const actions = [
    ...['Board', 'Artifacts', 'Notes', 'Archived'].map(name => ({name: `open ${name}`, press: () => name, shown: name === 'Board' ? has('Speed task') : `() => [...document.querySelectorAll('[role="heading"]')].some(item => item.textContent.trim() === '${name}')`})),
  ];
  const chat = n => `Speed chat ${n}`;
  const composerIs = `() => document.querySelector('textarea') && document.body.innerText.includes('make it faster')`;
  const titled = n => `() => { const items = [...document.querySelectorAll('div,span')].filter(item => !item.children.length && item.textContent.trim() === ${JSON.stringify(chat(n))}); return items.some(item => item.getBoundingClientRect().x > 260) && (${composerIs})(); }`;

  // --- Core chat & typing benchmarks ---
  await measure('open a chat first time', round => chat(59 - round), 'mousedown', round => titled(59 - round), press);
  await measure('go back to a chat', round => chat(59 - (round % 2)), 'mousedown', round => titled(59 - (round % 2)), press);
  await measure('open a new chat', () => 'New chat', 'mousedown', () => `() => [...document.querySelectorAll('[role="heading"],div,span')].some(item => !item.children.length && item.textContent.trim() === 'New chat' && item.getBoundingClientRect().x > 260 && item.getBoundingClientRect().y < 92)`, press, round => (round ? press2(page, chat(58)) : undefined));
  await press2(page, chat(58));
  await waitFor(page, composerIs);
  await measure('type a letter', () => null, 'keydown', round => `() => document.querySelector('textarea').value.length >= ${round + 1}`, async (_at, round) => {
    const key = 'speed'[round % 5];
    await page.send('Input.dispatchKeyEvent', {type: 'keyDown', key, text: key});
    await page.send('Input.dispatchKeyEvent', {type: 'keyUp', key});
  }, round => (round === 0 ? page.run("document.querySelector('textarea').focus()") : undefined));

  // --- Heavy concurrent agent streaming ---
  if (!only || 'five agents at work'.includes(only)) {
    await press2(page, chat(58));
  await waitFor(page, composerIs);
    const working = on => page.run(`perfLink.dispatchEvent(new MessageEvent('message', {data: JSON.stringify({event: 'channel', data: {...perfChats.find(item => item.id === 'chat-58'), working: ${on}}})}))`);
    await page.run('perfFed = true');
    await page.run(`perfLink.dispatchEvent(new MessageEvent('message', {data: JSON.stringify({event: 'message', data: {id: 'asked', channelId: 'chat-58', runId: 'r-asked', seq: 301, from: 'user', to: ['lead'], kind: 'message', main: true, body: 'And now all of it.', author: null, images: [], at: Date.now()}})}))`);
    await working(true);
    const said = await page.run(`(async () => {
      const agents = ['lead', 'worker-1', 'worker-2', 'worker-3', 'reviewer'], blocks = [], frames = [];
      const say = (event, data) => perfLink.dispatchEvent(new MessageEvent('message', {data: JSON.stringify({event, data: {channelId: 'chat-58', ...data}})}));
      const watch = new PerformanceObserver(list => { for (const item of list.getEntries()) blocks.push(item.duration); });
      watch.observe({entryTypes: ['longtask']});
      let going = true, last = performance.now(), text = '';
      requestAnimationFrame(function look(now) { frames.push(now - last); last = now; if (going) requestAnimationFrame(look); });
      const from = performance.now();
      for (let n = 0; performance.now() - from < 10000; n++) {
        agents.forEach((handle, i) => setTimeout(() => {
          if (handle !== 'lead' || n % 10 === 0) say('activity', {handle, working: true, note: 'Reading part ' + n + '.rs'});
          else say('stream', {handle, text: text += 'The next **part** reads one page of \`store.rs\`. '});
        }, i * 10));
        await new Promise(resolve => setTimeout(resolve, Math.max(0, from + (n + 1) * 50 - performance.now())));
      }
      going = false; watch.disconnect();
      const shown = document.body.innerText.includes('reads one page of');
      frames.sort((a, b) => a - b);
      return {shown, blocks: blocks.length, blocked: blocks.reduce((sum, item) => sum + item, 0), longest: Math.max(0, ...blocks), frame: frames[frames.length >> 1], worst: frames.at(-1)};
    })()`);
    console.log(`five agents at work for 10 s: ${said.blocks} blocks over 50 ms, ${Math.round(said.blocked)} ms in all${said.shown ? '' : ' (the answer was NOT shown)'}`);
    results.push({action: 'five agents at work (a frame)', 'median ms': Math.round(said.frame), 'worst ms': Math.round(said.worst), 'longest block ms': Math.round(said.longest)});
    results.push({action: 'five agents at work (total blocked)', 'median ms': Math.round(said.blocked), 'worst ms': said.blocks, 'longest block ms': Math.round(said.longest)});
    if (shots) { mkdirSync(shots, {recursive: true}); writeFileSync(join(shots, 'five-agents.png'), Buffer.from((await page.send('Page.captureScreenshot')).data, 'base64')); }
    for (const handle of ['lead', 'worker-1', 'worker-2', 'worker-3', 'reviewer']) await page.run(`perfLink.dispatchEvent(new MessageEvent('message', {data: JSON.stringify({event: 'activity', data: {channelId: 'chat-58', handle: '${handle}', working: false, note: ''}})}))`);
    await working(false);
    await page.run('perfFed = false');
  }

  // --- Composer menus, typing & lookups ---
  await measure('open the + menu', () => 'Add files, folder', 'mousedown', () => has('Add folder…'), press, round => (round ? escape(page) : undefined));
  await escape(page);
  await measure('open + -> Folder browser', () => 'Add folder…', 'mousedown', () => `() => document.body.innerText.includes('Choose a folder') && document.body.innerText.includes('Use this folder')`, press, async () => {
    await escape(page);
    await waitFor(page, `() => !document.querySelector('[aria-label="Add context"]') && !document.body.innerText.includes('Choose a folder')`);
    await press2(page, 'Add files, folder');
    await waitFor(page, has('Add folder…'));
  });
  await escape(page);

  await measure('open the access menu', () => 'Access:', 'mousedown', () => `() => !!document.querySelector('[aria-label="Access"]')`, press, round => (round ? escape(page) : undefined));
  await escape(page);

  const setDraft = async (text, pos = text.length) => {
    await page.run(`(() => {
      const el = document.querySelector('textarea');
      el.focus();
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
      setter.call(el, ${JSON.stringify(text)});
      el.setSelectionRange(${pos}, ${pos});
      el.dispatchEvent(new Event('input', {bubbles: true}));
    })()`);
    await wait(100);
  };
  const draft5k = 'The quick brown fox jumps over the lazy dog. '.repeat(112).slice(0, 5000);
  await measure('letter in 5000-char draft', () => null, 'keydown', round => `() => document.querySelector('textarea').value.length >= ${5000 + round + 1}`, async (_at, round) => {
    const key = 'speed'[round % 5];
    await page.send('Input.dispatchKeyEvent', {type: 'keyDown', key, text: key});
    await page.send('Input.dispatchKeyEvent', {type: 'keyUp', key});
  }, async round => { if (round === 0) await setDraft(draft5k); });
  await measure('letter in middle of 5000-char draft', () => null, 'keydown', round => `() => document.querySelector('textarea').value.length >= ${5000 + round + 1}`, async (_at, round) => {
    const key = 'middle'[round % 6];
    await page.send('Input.dispatchKeyEvent', {type: 'keyDown', key, text: key});
    await page.send('Input.dispatchKeyEvent', {type: 'keyUp', key});
  }, async round => { if (round === 0) await setDraft(draft5k, 2500); });
  await setDraft('');

  await measure('open @ lookup', () => null, 'keydown', () => `() => !!document.querySelector('[aria-label="Mention"]')`, async () => {
    await page.send('Input.dispatchKeyEvent', {type: 'keyDown', key: '@', text: '@'});
    await page.send('Input.dispatchKeyEvent', {type: 'keyUp', key: '@'});
  }, async () => { await escape(page); await setDraft(''); });
  await escape(page);
  await setDraft('');

  await measure('open @ -> Files lookup', () => 'Files', 'mousedown', () => `() => !!document.querySelector('[aria-label="Back from Files"]') && document.querySelectorAll('[aria-label="Mention"] [role="menuitem"]').length > 3`, press, async () => {
    await escape(page);
    await setDraft('');
    await page.send('Input.dispatchKeyEvent', {type: 'keyDown', key: '@', text: '@'});
    await page.send('Input.dispatchKeyEvent', {type: 'keyUp', key: '@'});
    await waitFor(page, `() => !!document.querySelector('[aria-label="Mention"]')`);
  });
  await escape(page);
  await setDraft('');

  await measure('filter @ -> Files (repo search)', () => null, 'keydown', () => `() => [...document.querySelectorAll('[aria-label="Mention"] [role="menuitem"]')].some(el => el.textContent.includes('store.rs'))`, async () => {
    await typeText(page, 'store');
  }, async () => {
    await escape(page);
    await setDraft('');
    await page.send('Input.dispatchKeyEvent', {type: 'keyDown', key: '@', text: '@'});
    await page.send('Input.dispatchKeyEvent', {type: 'keyUp', key: '@'});
    await waitFor(page, `() => !!document.querySelector('[aria-label="Mention"]')`);
    await press2(page, 'Files');
    await waitFor(page, `() => !!document.querySelector('[aria-label="Back from Files"]')`);
  });
  await escape(page);
  await setDraft('');

  // --- Members, ModelPicker, Sidebar menus, Jump, Settings ---
  const membersShown = `() => !!document.querySelector('[aria-label="Hide members"]')`;
  if (await page.run(`(${membersShown})()`)) await press2(page, 'Hide members');
  await measure('open Members', () => 'Show members', 'mousedown', () => membersShown, press, round => (round ? press2(page, 'Hide members') : undefined));
  if (!await page.run(`(${membersShown})()`)) await press2(page, 'Show members');
  await measure('open model menu in Members', () => 'Change the model of', 'mousedown', () => `() => !!document.querySelector('[aria-label="Search models"]')`, press, round => (round ? escape(page) : undefined));
  await escape(page);
  await measure('search models in ModelPicker', () => null, 'keydown', () => `() => { const inp = document.querySelector('[aria-label="Search models"]'); return !!inp && inp.value.length >= 3; }`, async () => {
    await typeText(page, 'cla');
  }, async () => {
    await escape(page);
    await press2(page, 'Change the model of');
    await waitFor(page, `() => !!document.querySelector('[aria-label="Search models"]')`);
    await page.run(`document.querySelector('[aria-label="Search models"]')?.focus()`);
    await wait(60);
  });
  await escape(page);
  await press2(page, 'Hide members');

  await measure('open sidebar chat menu', () => chat(58), 'contextmenu', () => `() => !!document.querySelector('[aria-label="Rename…"]')`, async at => {
    await page.send('Input.dispatchMouseEvent', {type: 'mouseMoved', x: at.x, y: at.y});
    await page.send('Input.dispatchMouseEvent', {type: 'mousePressed', x: at.x, y: at.y, button: 'right', clickCount: 1});
    await page.send('Input.dispatchMouseEvent', {type: 'mouseReleased', x: at.x, y: at.y, button: 'right', clickCount: 1});
  }, round => (round ? escape(page) : undefined));
  await escape(page);

  await measure('open project header menu', () => 'Workbench', 'mousedown', () => has('Edit project'), press, round => (round ? escape(page) : undefined), true);
  await escape(page);

  await measure('open Ctrl+K Jump (60 chats)', () => null, 'keydown', () => `() => !!document.querySelector('[aria-label="Jump to a chat"]') && document.body.innerText.includes('Speed chat 59')`, async () => {
    await page.send('Input.dispatchKeyEvent', {type: 'keyDown', key: 'k', code: 'KeyK', modifiers: 2, windowsVirtualKeyCode: 75});
    await page.send('Input.dispatchKeyEvent', {type: 'keyUp', key: 'k', code: 'KeyK', modifiers: 2, windowsVirtualKeyCode: 75});
  }, async () => { await escape(page); await page.run(`document.body.click()`); await wait(60); });
  await measure('filter Ctrl+K Jump (60 chats)', () => null, 'keydown', () => has('Speed chat 42'), async () => {
    await typeText(page, '42');
  }, async () => {
    await escape(page);
    await page.send('Input.dispatchKeyEvent', {type: 'keyDown', key: 'k', code: 'KeyK', modifiers: 2, windowsVirtualKeyCode: 75});
    await page.send('Input.dispatchKeyEvent', {type: 'keyUp', key: 'k', code: 'KeyK', modifiers: 2, windowsVirtualKeyCode: 75});
    await waitFor(page, `() => !!document.querySelector('input[aria-label="Jump to a chat"]')`);
    await page.run(`document.querySelector('input[aria-label="Jump to a chat"]')?.focus()`);
    await wait(60);
  });
  await escape(page);

  await measure('open Settings', () => 'Settings', 'mousedown', () => has('Shortcuts'), press, round => (round ? press2(page, 'Close Settings') : undefined));
  await measure('switch Settings to Shortcuts', () => 'Shortcuts', 'mousedown', () => has('Jump to a chat'), press, async () => {
    if (!await page.run(`(${has('Shortcuts')})()`)) await press2(page, 'Settings');
    await press2(page, 'General');
    await wait(80);
  });
  await measure('switch Settings to Skills (120 skills)', () => 'Skills', 'mousedown', () => has('deploy-database'), press, async () => {
    if (!await page.run(`(${has('Shortcuts')})()`)) await press2(page, 'Settings');
    await press2(page, 'General');
    await wait(80);
  });
  await press2(page, 'Close Settings');

  // --- Top-level view switches (Board, Artifacts 24-card grid, Notes, Archived) & returning to chat ---
  for (const {name, press: target, shown} of actions) await measure(name, target, 'mousedown', () => shown, press, () => press2(page, chat(58)));

  await measure('return to chat from Board', () => chat(58), 'mousedown', () => titled(58), press, async () => {
    await press2(page, 'Board');
    await waitFor(page, has('Speed task'));
  });
  await measure('return to chat from Artifacts', () => chat(58), 'mousedown', () => titled(58), press, async () => {
    await press2(page, 'Artifacts');
    await waitFor(page, has('Report 0'));
  });

  // --- Artifact & FileViewer opening benchmarks (cold HTML, warm HTML, Source toggle, PDF, large code file) ---
  await press2(page, 'Artifacts');
  await waitFor(page, has('Report 0'));
  await measure('open HTML artifact (cold, 250 KB)', round => `Open Report ${round % 3}`, 'mousedown',
    () => `() => { const f = document.querySelector('iframe'); return !!f && (f.src.startsWith('data:text/html') || f.src.startsWith('blob:')) && !!document.querySelector('[aria-label="Source"]'); }`,
    press,
    async round => {
      if (round > 0) { await escape(page); await waitFor(page, `() => !document.querySelector('iframe')`); }
    });
  await escape(page);
  await waitFor(page, `() => !document.querySelector('iframe')`);

  await measure('reopen HTML artifact (warm, 250 KB)', () => 'Open Report 0', 'mousedown',
    () => `() => { const f = document.querySelector('iframe'); return !!f && (f.src.startsWith('data:text/html') || f.src.startsWith('blob:')) && !!document.querySelector('[aria-label="Source"]'); }`,
    press,
    async round => {
      if (round > 0) { await escape(page); await waitFor(page, `() => !document.querySelector('iframe')`); }
    });

  await measure('switch artifact to Source view', () => 'Source', 'mousedown',
    () => `() => document.body.innerText.includes('<!doctype html>')`,
    press,
    async round => {
      if (round > 0) { await press2(page, 'Preview'); await waitFor(page, `() => !!document.querySelector('iframe')`); }
    });
  await escape(page);
  await waitFor(page, `() => !document.querySelector('[aria-label="Source"]')`);

  await measure('open PDF artifact (4 pages)', () => 'Open Architecture spec', 'mousedown',
    () => `() => [...document.querySelectorAll('[aria-label^="File viewer:"] img')].some(img => img.complete && img.naturalWidth > 80)`,
    press,
    async round => {
      if (round > 0) { await escape(page); await waitFor(page, `() => !document.querySelector('[aria-label^="File viewer:"]')`); }
    });
  await escape(page);
  await waitFor(page, `() => !document.querySelector('[aria-label^="File viewer:"]')`);

  await press2(page, chat(58));
  await waitFor(page, composerIs);
  await waitFor(page, `() => !!document.querySelector('[aria-label="crates/umbratic-engine/src/store.rs"]')`);
  await measure('open large code file from chat', () => 'crates/umbratic-engine/src/store.rs', 'mousedown',
    () => `() => !!document.querySelector('[aria-label="File viewer: store.rs"]') && document.body.innerText.includes('What Umbratic keeps between launches')`,
    press,
    async round => {
      if (round > 0) { await escape(page); await waitFor(page, `() => !document.querySelector('[aria-label="File viewer: store.rs"]')`); }
    }, true);
  await escape(page);

  console.table(results);
}

async function waitFor(page, predicate, timeout = 5000) {
  const start = performance.now();
  while (performance.now() - start < timeout) {
    if (await page.run(`(${predicate})()`)) return;
    await wait(30);
  }
}

async function click(page, {x, y}) {
  await page.send('Input.dispatchMouseEvent', {type: 'mouseMoved', x, y});
  await page.send('Input.dispatchMouseEvent', {type: 'mousePressed', x, y, button: 'left', clickCount: 1});
  await page.send('Input.dispatchMouseEvent', {type: 'mouseReleased', x, y, button: 'left', clickCount: 1});
}
async function typeText(page, text) {
  for (const ch of text) {
    await page.send('Input.dispatchKeyEvent', {type: 'keyDown', key: ch, text: ch});
    await page.send('Input.dispatchKeyEvent', {type: 'keyUp', key: ch});
  }
}
async function press2(page, name) { const at = await page.run(`perf.place(${JSON.stringify(name)})`); if (at) await click(page, at); await wait(350); }
async function escape(page) {
  await page.send('Input.dispatchKeyEvent', {type: 'keyDown', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27});
  await page.send('Input.dispatchKeyEvent', {type: 'keyUp', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27});
  await wait(300);
}

/** The functions a profile spent the most time in themselves. */
function hottest(profile) {
  const byId = new Map(profile.nodes.map(node => [node.id, node])), spent = new Map();
  profile.samples.forEach((id, i) => {
    const {functionName, lineNumber} = byId.get(id).callFrame;
    const name = `${functionName || '(anonymous)'}:${lineNumber + 1}`;
    spent.set(name, (spent.get(name) ?? 0) + profile.timeDeltas[i] / 1000);
  });
  return [...spent].filter(([name]) => !name.startsWith('(idle)')).sort((a, b) => b[1] - a[1]).slice(0, 25).map(([name, ms]) => ({function: name, 'self ms': Math.round(ms)}));
}

process.on('SIGTERM', () => void stop().then(() => process.exit(1)));
const limit = setTimeout(() => { console.error('Took longer than five minutes.'); process.exitCode = 1; void stop(); }, 300_000);
async function stop() {
  clearTimeout(limit);
  for (const child of running) if (child.exitCode === null) child.kill('SIGKILL');
  await wait(200);
  if (running.home) rmSync(running.home, {recursive: true, force: true, maxRetries: 5, retryDelay: 100});
}
try { await main(); } catch (error) { console.error(error); process.exitCode = 1; } finally { await stop(); process.exit(); }
