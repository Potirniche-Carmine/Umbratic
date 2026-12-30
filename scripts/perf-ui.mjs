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

/** 60 chats of 300 messages, 40 steps for each of the last runs, and 20 tasks each. */
function seed(home) {
  const db = new DatabaseSync(join(home, 'umbratic.sqlite'));
  db.exec('pragma foreign_keys = on; begin');
  db.exec("insert or ignore into authors (id, name, role, provider, model, effort) values (901, 'Lead', 0, 0, 'opus', ''), (902, 'Worker', 1, 1, 'gpt', '')");
  db.exec(`insert into projects (id, name, folder, extra_folders, seed, picture, created_at) values ('p1', 'Workbench', '${root.replace(/'/g, "''")}', '[]', '00aa11bb22cc33dd', null, 1750000000000)`);
  const channel = db.prepare("insert into channels (id, project_id, kind, name, read_seq, last_seq, last_task_id, step_count, created_at) values (?, 'p1', 0, ?, 300, 300, 20, 0, ?)");
  const message = db.prepare("insert into messages (id, channel_id, run_id, seq, sender, recipients, kind, main, body, author_id, at) values (?, ?, ?, ?, ?, ?, 0, 1, ?, ?, ?)");
  const step = db.prepare('insert into steps (channel_id, run_id, handle, after_seq, kind, body, detail, at) values (?, ?, ?, ?, ?, ?, ?, ?)');
  const task = db.prepare("insert into tasks (channel_id, id, handle, title, status, writes, request, author_id, root_seq, created_at, updated_at) values (?, ?, ?, ?, 2, 1, 'Do it.', 902, 1, ?, ?)");
  const at = Date.now() - 3_600_000;
  for (let c = 0; c < 60; c++) {
    const id = `chat-${String(c).padStart(2, '0')}`;
    channel.run(id, `Speed chat ${c}`, at + c);
    for (let m = 1; m <= 300; m++) {
      const mine = m % 2 === 1, run = `r-${c}-${Math.ceil(m / 2)}`;
      message.run(`${id}-m${m}`, id, run, m, mine ? 'user' : 'lead', mine ? 'lead' : 'user', mine ? `Please look at part ${m} again and make it faster.` : PROSE + (m % 4 ? CODE : TABLE) + PROSE, mine ? null : 901, at + m * 1000);
      if (!mine && m > 260) for (let s = 0; s < 40; s++) step.run(id, run, 'lead', m - 1, s % 3 === 0 ? 1 : s % 3 === 1 ? 2 : 0, s % 3 === 0 ? 'Reading store.rs' : 'Looked at the plan of each query and what it scans.', s % 3 === 0 ? 'crates/engine/src/store.rs' : null, at + m * 1000 + s);
    }
    for (let t = 1; t <= 20; t++) task.run(id, t, `worker-${(t % 3) + 1}`, `Speed task ${c}.${t}`, at, at + t);
  }
  db.exec("delete from settings where key = 'first_channel'; commit");
  db.close();
}

async function connect(port) {
  let target;
  for (let i = 0; i < 100 && !target; i++) {
    try { target = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find(item => item.type === 'page'); } catch { /* Not listening yet. */ }
    if (!target) await wait(50);
  }
  const socket = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise(resolve => { socket.onopen = resolve; });
  let next = 1; const waiting = new Map();
  socket.onmessage = event => {
    const said = JSON.parse(event.data), item = waiting.get(said.id);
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
  return {send, run};
}

// In the page: finds what is pressed by its label or its words, and times until `shown` holds and is painted.
const HELPERS = `
window.perf = {
  long: 0, moved: 0,
  find(name, last) {
    const seen = item => { const box = item.getBoundingClientRect(); return box.width > 0 && box.height > 0; };
    const labelled = [...document.querySelectorAll('[aria-label]')].filter(item => item.getAttribute('aria-label').startsWith(name) && seen(item));
    const texts = labelled.length ? labelled : [...document.querySelectorAll('div,span')].filter(item => !item.children.length && item.textContent.trim() === name && seen(item));
    return last ? texts[texts.length - 1] : texts[0];
  },
  place(name, last) { const item = this.find(name, last); if (!item) return null; const box = item.getBoundingClientRect(); return {x: box.x + box.width / 2, y: box.y + box.height / 2}; },
  arm(kind, shown) {
    this.long = 0;
    this.done = new Promise((resolve, reject) => {
      const give = setTimeout(() => reject(new Error('It never showed: ' + shown)), 4000);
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

  const actions = [
    ...['Board', 'Artifacts', 'Notes', 'Archived'].map(name => ({name: `open ${name}`, press: () => name, shown: name === 'Board' ? 'Speed task' : name})),
  ];
  const measure = async (name, places, kind, shownOf, act, before) => {
    if (only && !name.includes(only)) return;
    const times = [];
    let summary = null;
    try {
      for (let round = 0; round < rounds; round++) {
        const target = places(round);
        if (before) await before(round);
        const at = target === null ? null : await page.run(`perf.place(${JSON.stringify(target)})`);
        if (target !== null && !at) throw new Error(`"${target}" is not on screen`);
        await page.run(`perf.arm(${JSON.stringify(kind)}, ${shownOf(round)})`);
        if (profiling && round === 1) { await page.send('Profiler.enable'); await page.send('Profiler.start'); }
        await act(at, round);
        times.push(await page.run('perf.done'));
        if (profiling && round === 1) summary = hottest((await page.send('Profiler.stop')).profile);
        await wait(120);
      }
      record(name, times);
      if (summary) { console.log(`\n${name}`); console.table(summary); }
    } catch (error) { results.push({action: name, 'median ms': `failed: ${error.message}`}); }
    if (shots) { mkdirSync(shots, {recursive: true}); writeFileSync(join(shots, `${name.replace(/\W+/g, '-')}.png`), Buffer.from((await page.send('Page.captureScreenshot')).data, 'base64')); }
  };
  const press = at => click(page, at);
  const has = text => `() => document.body.innerText.includes(${JSON.stringify(text)})`;
  const chat = n => `Speed chat ${n}`;
  const composerIs = `() => document.querySelector('textarea') && document.body.innerText.includes('make it faster')`;
  const titled = n => `() => { const items = [...document.querySelectorAll('div,span')].filter(item => !item.children.length && item.textContent.trim() === ${JSON.stringify(chat(n))}); return items.some(item => item.getBoundingClientRect().x > 260) && (${composerIs})(); }`;
  await measure('open a chat first time', round => chat(59 - round), 'mousedown', round => titled(59 - round), press);
  await measure('go back to a chat', round => chat(59 - (round % 2)), 'mousedown', round => titled(59 - (round % 2)), press);
  await measure('type a letter', () => null, 'keydown', round => `() => document.querySelector('textarea').value.length >= ${round + 1}`, async (_at, round) => {
    const key = 'speed'[round % 5];
    await page.send('Input.dispatchKeyEvent', {type: 'keyDown', key, text: key});
    await page.send('Input.dispatchKeyEvent', {type: 'keyUp', key});
  }, round => (round === 0 ? page.run("document.querySelector('textarea').focus()") : undefined));
  await measure('open the + menu', () => 'Add files, folder', 'mousedown', () => has('Add folder…'), press, round => (round ? escape(page) : undefined));
  await escape(page);
  await measure('open the access menu', () => 'Access:', 'mousedown', () => `() => !!document.querySelector('[aria-label="Access"]')`, press, round => (round ? escape(page) : undefined));
  await escape(page);
  await measure('letter in 5000-char draft', () => null, 'keydown', round => `() => document.querySelector('textarea').value.length >= ${5000 + round + 1}`, async (_at, round) => {
    const key = 'speed'[round % 5];
    await page.send('Input.dispatchKeyEvent', {type: 'keyDown', key, text: key});
    await page.send('Input.dispatchKeyEvent', {type: 'keyUp', key});
  }, async round => {
    if (round === 0) {
      await page.run(`(() => {
        const el = document.querySelector('textarea');
        el.focus();
        const filler = 'The quick brown fox jumps over the lazy dog. '.repeat(112).slice(0, 5000);
        const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
        setter.call(el, filler);
        el.setSelectionRange(filler.length, filler.length);
        el.dispatchEvent(new Event('input', {bubbles: true}));
      })()`);
      await wait(120);
    }
  });
  await page.run(`(() => {
    const el = document.querySelector('textarea');
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    setter.call(el, '');
    el.dispatchEvent(new Event('input', {bubbles: true}));
  })()`);
  await wait(100);
  await measure('open @ lookup', () => null, 'keydown', () => `() => !!document.querySelector('[aria-label="Mention"]')`, async () => {
    await page.send('Input.dispatchKeyEvent', {type: 'keyDown', key: '@', text: '@'});
    await page.send('Input.dispatchKeyEvent', {type: 'keyUp', key: '@'});
  }, async () => {
    await page.run(`(() => {
      const el = document.querySelector('textarea');
      el.focus();
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
      setter.call(el, '');
      el.dispatchEvent(new Event('input', {bubbles: true}));
    })()`);
    await wait(80);
  });
  await escape(page);
  await measure('open / skills lookup', () => 'Add files, folder', 'mousedown', () => `() => !!document.querySelector('[aria-label="Filter skills"]') || document.body.innerText.includes('No enabled skills')`, async at => {
    await press(at);
    const skillsAt = await page.run(`new Promise(resolve => { const end = Date.now() + 2000; const look = () => { const p = perf.place('Skills'); if (p || Date.now() > end) resolve(p); else setTimeout(look, 20); }; look(); })`);
    if (skillsAt) await press(skillsAt);
  }, round => (round ? escape(page) : undefined));
  await escape(page);
  await measure('open Members panel', () => 'Members', 'mousedown', () => has('Hide members'), press, round => (round ? press2(page, 'Hide members') : undefined));
  await measure('close Members panel', () => 'Hide members', 'mousedown', () => `() => !document.querySelector('[aria-label="Hide members"]')`, press, async round => {
    if (round) await press2(page, 'Members');
  });
  await press2(page, 'Members');
  await wait(150);
  await measure('open model menu in Members', () => 'Change the model of', 'mousedown', () => `() => !!document.querySelector('[aria-label="Search models"]')`, press, round => (round ? escape(page) : undefined));
  await measure('open effort submenu', () => null, 'mousedown', () => `() => [...document.querySelectorAll('[role="menuitem"]')].some(item => item.textContent.trim() === 'Default')`, async () => {
    const pos = await page.run(`(() => {
      const menu = document.querySelector('[aria-label$="model"]');
      if (!menu) return null;
      const items = [...menu.querySelectorAll('[role="menuitem"]')].filter(item => item.getAttribute('aria-expanded') !== null);
      if (!items.length) return null;
      const r = items[0].getBoundingClientRect();
      return {x: r.x + r.width / 2, y: r.y + r.height / 2};
    })()`);
    if (pos) await click(page, pos);
  }, async () => {
    await escape(page);
    await press2(page, 'Change the model of');
  });
  await escape(page);
  await press2(page, 'Hide members').catch(() => undefined);
  await measure('open run steps', () => 'Worked for', 'mousedown', () => `() => document.body.innerText.includes('Reading store.rs') || document.body.innerText.includes('Read ')`, press, async round => {
    if (round) {
      const at = await page.run(`perf.place('Worked for')`);
      if (at) { await click(page, at); await wait(120); }
    }
  });
  await measure('open Settings', () => 'Settings', 'mousedown', () => has('Shortcuts'), press, round => (round ? press2(page, chat(59)) : undefined));
  await press2(page, chat(59)).catch(() => undefined);
  for (const {name, press: target, shown} of actions) await measure(name, target, 'mousedown', () => has(shown), press, () => press2(page, chat(58)));
  console.table(results);
}

async function click(page, {x, y}) {
  await page.send('Input.dispatchMouseEvent', {type: 'mouseMoved', x, y});
  await page.send('Input.dispatchMouseEvent', {type: 'mousePressed', x, y, button: 'left', clickCount: 1});
  await page.send('Input.dispatchMouseEvent', {type: 'mouseReleased', x, y, button: 'left', clickCount: 1});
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

const limit = setTimeout(() => { console.error('Took longer than two minutes.'); process.exitCode = 1; void stop(); }, 120_000);
async function stop() {
  clearTimeout(limit);
  for (const child of running) if (child.exitCode === null) child.kill('SIGKILL');
  await wait(200);
  if (running.home) rmSync(running.home, {recursive: true, force: true, maxRetries: 5, retryDelay: 100});
}
try { await main(); } catch (error) { console.error(error); process.exitCode = 1; } finally { await stop(); process.exit(); }
