// The demo's sample world: the CLIs, the folders on a made-up computer, what was said in them before the visitor came,
// and what the team does with what they write. None of it is real: no model runs and nothing leaves the page.
import type {Automation, LocalModel, LocalModels, Model, Provider, ProviderId, Seat} from '../../../../packages/app/src/protocol';
import {background, ended, finished, looked, output, subAgent, text, tool, under, type Changes, type Script} from './script';

export const HOME = '/Users/you';

const efforts = (...names: string[]) => names;
const model = (id: string, label: string, takes: string[], fast = false, marked = false): Model => ({id, label, efforts: takes, fast, default: marked});

const hours = (count: number) => Math.round(Date.now() / 1000) + count * 3600;

function provider(id: ProviderId, name: string, agent: string, cli: string, models: Model[], limits: Provider['limits']): Provider {
  return {id, name, agent, cli, installed: true, version: null, newer: null, signedIn: true, freeOnly: false, wasConnected: true, models, install: '', signIn: '', canSignIn: true,
    canSignOut: true, account: null, planLink: null, busy: null, link: null, needsCode: false, signInCode: null, error: null, limits, tellsLimits: true,
    goal: id === 'claude' || id === 'grok' ? '/goal' : null, limitedUntil: null};
}

export const PROVIDERS: Provider[] = [
  provider('claude', 'Claude Code', 'Claude', 'claude', [
    model('opus', 'Opus 5.5', efforts('low', 'medium', 'high', 'xhigh', 'max'), true, true),
    model('fable', 'Fable 5.2', efforts('low', 'medium', 'high', 'xhigh', 'max')),
    model('sonnet', 'Sonnet 5.5', efforts('low', 'medium', 'high', 'xhigh', 'max')),
    model('haiku', 'Haiku 5.5', efforts('low', 'medium', 'high', 'xhigh', 'max')),
  ], [{minutes: 300, used: 22, resetsAt: hours(3)}, {minutes: 10080, used: 38, resetsAt: hours(70)},
    {minutes: 10080, used: 17, resetsAt: hours(70), label: 'Fable weekly limit'}]),
  provider('codex', 'Codex', 'Codex', 'codex', [
    model('gpt-6.2-sol', 'GPT-6.2 Sol', efforts('low', 'medium', 'high', 'xhigh'), true),
    model('gpt-6.2-astra', 'GPT-6.2 Astra', efforts('low', 'medium', 'high', 'xhigh')),
  ], [{minutes: 300, used: 9, resetsAt: hours(4)}, {minutes: 10080, used: 26, resetsAt: hours(110)}]),
  provider('antigravity', 'Antigravity', 'Antigravity', 'agy', [
    model('gemini-4-hydrogen', 'Gemini 4 Hydrogen', efforts('low', 'medium', 'high')),
    model('gemini-4-neon', 'Gemini 4 Neon', efforts('low', 'high', 'xhigh')),
  ], [{minutes: 300, used: 31, resetsAt: hours(2)}]),
  provider('grok', 'Grok Build', 'Grok', 'grok', [
    model('grok-4.7', 'grok-4.7', efforts('low', 'medium', 'high'), false, true),
    model('grok-4.7-fast', 'grok-4.7-fast', efforts('low', 'medium', 'high')),
  ], [{minutes: 10080, used: 12, resetsAt: hours(130)}]),
  // OpenCode runs its maker's free hosted models with nothing connected, connects a provider of the person's in its
  // own terminal, and tells no limits.
  {...provider('opencode', 'OpenCode', 'OpenCode', 'opencode', [
    model('opencode/big-pickle', 'opencode/big-pickle', efforts()),
    model('opencode/deepseek-v4.1-flash-free', 'opencode/deepseek-v4.1-flash-free', efforts()),
    {...model('umbratic/qwen4-35b-a3b', 'Qwen4 35B A3B', efforts()), contextWindow: 131_072, local: true},
  ], []), freeOnly: true, signIn: 'opencode auth login', canSignIn: false, canSignOut: false, tellsLimits: false},
];

const GIB = 2 ** 30;
/** The made-up Mac's memory, and what of it a model may take: two thirds of up to 36 GB. */
const MEMORY = 32 * GIB;
const ROOM = MEMORY / 3 * 2;
/** What a model needs at 64K and 8 bits, in GiB, as the engine reckons it. */
const local = (id: string, name: string, size: number, needs: number, done: number, change: Partial<LocalModel> = {}): LocalModel => ({id, name,
  model: `umbratic/${id}`, size, imported: false, detail: null, needs: needs * GIB, fit: needs * GIB <= ROOM ? 'good' : 'none', context: 65_536,
  maxContext: 262_144, contexts: [16_384, 32_768, 65_536, 131_072, 262_144], kv: 8, kvs: [8, 16], output: 16_384,
  state: done >= size ? 'ready' : 'absent', done, total: size, step: null, error: null, loaded: false, inUse: false, subagents: true, ...change});

/** The models that run on the made-up Mac: Splash is there, one model is downloaded, two have too little memory for them,
 * one was stopped part of the way down, and one GGUF was brought into the models folder. */
export const LOCAL: LocalModels = {
  support: {engine: 'splash', supported: true, reason: null, memory: MEMORY, room: ROOM, graphics: 0},
  folder: `${HOME}/Library/Application Support/Umbratic/local/models`,
  engineReady: true,
  engineSize: 125_667_850,
  engine: {version: '1.9.0', tested: '1.9.0', latest: null, newer: false, checking: false, updating: false, done: 0, total: 0, error: null},
  models: [
    local('qwen4-35b-a3b', 'Qwen4 35B A3B', 35_974_913_368, 21, 35_974_913_368, {loaded: true, maxContext: 1_048_576, kvs: [4, 8, 16],
      contexts: [16_384, 32_768, 65_536, 131_072, 262_144, 524_288, 1_048_576]}),
    local('qwen3.6-27b', 'Qwen3.6 27B', 20_666_062_280, 24, 0),
    local('qwen4-35b-a3b-uncensored', 'Qwen4 35B A3B Uncensored', 39_367_040_536, 22, 15_746_816_214, {fit: 'slow', maxContext: 1_048_576, kvs: [4, 8, 16],
      contexts: [16_384, 32_768, 65_536, 131_072, 262_144, 524_288, 1_048_576]}),
    local('muse-glimmer-1.5-30b', 'Muse Glimmer 1.5 30B', 21_230_601_864, 23, 0, {maxContext: 1_048_576,
      contexts: [16_384, 32_768, 65_536, 131_072, 262_144, 524_288, 1_048_576]}),
    local('qwen3.5-9b-q4-k-m', 'Qwen3.5-9B', 5_680_522_464, 7, 5_680_522_464, {imported: true, detail: 'Q4_K_M'}),
  ],
  // Dictation with the model is there to turn on: its two files and llama.cpp are yet to be downloaded.
  dictation: {supported: true, size: 455_459_054, state: 'absent', done: 0, total: 455_459_054, error: null},
};

/** What the made-up person says when they dictate, which the demo writes a few words at a time. */
export const DICTATED = 'Add a retry to the upload queue, and say in Settings when a file is still waiting to be sent.';

/** What a token of each model's context takes at 16 bits, which the demo's estimate follows a change of settings with. */
export const KV_TOKEN: Record<string, number> = {'qwen4-35b-a3b': 20_480, 'qwen4-35b-a3b-uncensored': 20_480, 'qwen3.6-27b': 65_536,
  'muse-glimmer-1.5-30b': 13_312, 'qwen3.5-9b-q4-k-m': 32_768};

/** The folders the folder browser shows, and the files in them that a chat names. */
export const DISK: Record<string, string[]> = {
  [HOME]: ['Desktop/', 'Documents/', 'Downloads/', 'Projects/'],
  [`${HOME}/Desktop`]: [],
  [`${HOME}/Downloads`]: ['Qwen3.5-4B-Q4_K_M.gguf'],
  [`${HOME}/Documents`]: [],
  [`${HOME}/Projects`]: ['umbratic/', 'storefront/', 'trail-app/', 'portfolio/', 'recipe-box/', 'invoice-api/'],
  [`${HOME}/Projects/umbratic`]: ['crates/', 'packages/', 'docs/', 'package.json', 'README.md'],
  [`${HOME}/Projects/storefront`]: ['db/', 'emails/', 'src/', 'tests/', 'package.json', 'README.md'],
  [`${HOME}/Projects/trail-app`]: ['app/', 'tests/', 'package.json', 'README.md'],
  [`${HOME}/Projects/portfolio`]: ['src/', 'public/', 'package.json', 'README.md'],
  [`${HOME}/Projects/recipe-box`]: ['src/', 'tests/', 'package.json', 'README.md'],
  [`${HOME}/Projects/invoice-api`]: ['src/', 'tests/', 'Cargo.toml', 'README.md'],
};

/** For a request the demo has no script for: the file a worker changes and the one its tests go in, by folder. */
export const PLACES: Record<string, {code: string; tests: string}> = {
  storefront: {code: 'src/layout/Header.tsx', tests: 'tests/header.test.ts'},
  'trail-app': {code: 'app/screens/TrailScreen.tsx', tests: 'tests/trail-screen.test.ts'},
  'invoice-api': {code: 'src/invoices.rs', tests: 'tests/invoices.rs'},
};
export const place = (folder: string) => PLACES[folder] ?? {code: 'src/index.ts', tests: 'tests/index.test.ts'};

const file = (lines: string[]) => lines.join('\n') + '\n';

/** What the file viewer shows for a file a chat names, by folder and path. Any other file gets a line saying it is a sample. */
export const FILES: Record<string, Record<string, string>> = {
  storefront: {
    'README.md': file([
      '# Storefront',
      '',
      'The shop: product pages, cart and checkout, on a small Node server with SQLite.',
      '',
      '```sh',
      'npm install',
      'npm run dev     # http://localhost:3000',
      'npm test',
      '```',
    ]),
    'src/checkout/DiscountField.tsx': file([
      "import {useState} from 'react';",
      "import {formatPrice} from '../money';",
      '',
      'type Props = {total: number; onApplied: (percentOff: number) => void};',
      '',
      '/** Under the order summary: a code, Apply, and the new total as soon as the server says the code is good. */',
      'export function DiscountField({total, onApplied}: Props) {',
      "  const [code, setCode] = useState('');",
      '  const [percentOff, setPercentOff] = useState<number | null>(null);',
      '  const [failed, setFailed] = useState(false);',
      '',
      '  async function apply() {',
      "    const response = await fetch('/api/discounts/check', {method: 'POST', body: JSON.stringify({code})});",
      '    const result: {valid: boolean; percentOff: number} = await response.json();',
      '    setFailed(!result.valid);',
      '    setPercentOff(result.valid ? result.percentOff : null);',
      '    if (result.valid) onApplied(result.percentOff);',
      '  }',
      '',
      '  return (',
      '    <div className="discount">',
      '      <input value={code} onChange={event => setCode(event.target.value)} placeholder="Discount code" />',
      '      <button onClick={apply} disabled={!code.trim()}>Apply</button>',
      "      {failed && <p className=\"discount-error\">That code didn't work.</p>}",
      '      {percentOff !== null && <p>New total: {formatPrice(total * (1 - percentOff / 100))}</p>}',
      '    </div>',
      '  );',
      '}',
    ]),
    'src/server/discounts.ts': file([
      "import {db} from './db';",
      '',
      'export type Discount = {code: string; percentOff: number; expiresAt: string | null; usesLeft: number | null};',
      '',
      '/** A code as the customer typed it, if it is one we have and it can still be used. */',
      'export function findDiscount(code: string): Discount | null {',
      "  const row = db.prepare('select * from discounts where code = ? collate nocase').get(code.trim()) as Discount | undefined;",
      '  if (!row) return null;',
      '  if (row.expiresAt && new Date(row.expiresAt) < new Date()) return null;',
      '  if (row.usesLeft !== null && row.usesLeft <= 0) return null;',
      '  return row;',
      '}',
      '',
      '/** POST /api/discounts/check: only says whether a code is good. The price is worked out again when the order is placed. */',
      'export function checkDiscount(body: {code: string}) {',
      '  const discount = findDiscount(body.code);',
      '  return {valid: !!discount, percentOff: discount?.percentOff ?? 0};',
      '}',
    ]),
    'src/server/payments/webhook.ts': file([
      "import {db} from '../db';",
      "import {sendEmail} from '../email';",
      "import {renderReceipt} from '../../../emails/receipt';",
      '',
      '/** The payment provider tells us an order was paid. It may tell us more than once. */',
      'export async function onPaymentEvent(event: {type: string; orderId: string}) {',
      "  if (event.type !== 'payment.succeeded') return;",
      "  const order = db.prepare('select * from orders where id = ?').get(event.orderId) as Order;",
      "  db.prepare(\"update orders set status = 'paid' where id = ?\").run(order.id);",
      '',
      '  // Providers retry: send the receipt once.',
      '  if (order.receiptSentAt) return;',
      "  await sendEmail(order.email, `Your receipt for order ${order.number}`, renderReceipt(order));",
      "  db.prepare(\"update orders set receipt_sent_at = datetime('now') where id = ?\").run(order.id);",
      '}',
    ]),
    'emails/receipt.tsx': file([
      "import {formatPrice} from '../src/money';",
      '',
      '/** One column, so it reads on a phone: the logo, the order, each item, the discount and the total. */',
      'export function renderReceipt(order: Order): string {',
      '  const items = order.items.map(item =>',
      '    `<tr><td>${item.name} × ${item.quantity}</td><td align="right">${formatPrice(item.price * item.quantity)}</td></tr>`).join(\'\');',
      '  return `',
      '    <img src="https://shop.example/logo.png" alt="Storefront" width="120">',
      '    <h1>Thanks for your order</h1>',
      '    <p>Order ${order.number}</p>',
      '    <table width="100%">${items}</table>',
      "    ${order.discount ? `<p>Discount: −${formatPrice(order.discount)}</p>` : ''}",
      '    <p><strong>Total: ${formatPrice(order.total)}</strong></p>`;',
      '}',
    ]),
    'db/migrations/0013_receipt_sent_at.sql': file([
      '-- When the receipt went out, so a repeated payment event does not send it twice.',
      'alter table orders add column receipt_sent_at text;',
    ]),
    'src/cart/total.ts': file([
      'export type Line = {productId: string; name: string; price: number; quantity: number};',
      '',
      '/** Adds a product: one more of a line the cart has, or a new line. */',
      'export function addItem(lines: Line[], item: Omit<Line, \'quantity\'>): Line[] {',
      '  const existing = lines.find(line => line.productId === item.productId);',
      '  if (existing) return lines.map(line => (line === existing ? {...line, quantity: line.quantity + 1} : line));',
      '  return [...lines, {...item, quantity: 1}];',
      '}',
      '',
      'export function cartTotal(lines: Line[]): number {',
      '  return lines.reduce((sum, line) => sum + line.price * line.quantity, 0);',
      '}',
    ]),
    'tests/cart-total.test.ts': file([
      "import {describe, expect, it} from 'vitest';",
      "import {addItem, cartTotal} from '../src/cart/total';",
      '',
      "const mug = {productId: 'mug', name: 'Mug', price: 20};",
      '',
      "describe('cart total', () => {",
      "  it('counts a product added twice once per add', () => {",
      '    const lines = addItem(addItem([], mug), mug);',
      '    expect(lines).toHaveLength(1);',
      '    expect(cartTotal(lines)).toBe(40);',
      '  });',
      '});',
    ]),
    'src/search/SearchBox.tsx': file([
      "import {useEffect, useState} from 'react';",
      '',
      '/** In the header: results under the box after two letters, 150 ms after the last key. */',
      'export function SearchBox() {',
      "  const [query, setQuery] = useState('');",
      '  const [results, setResults] = useState<Product[]>([]);',
      '  useEffect(() => {',
      '    if (query.trim().length < 2) { setResults([]); return; }',
      '    const timer = setTimeout(async () => {',
      '      const response = await fetch(`/api/search?q=${encodeURIComponent(query)}`);',
      '      setResults(await response.json());',
      '    }, 150);',
      '    return () => clearTimeout(timer);',
      '  }, [query]);',
      '  return <Search query={query} onQuery={setQuery} results={results} />;',
      '}',
    ]),
    'src/search/index.ts': file([
      "import {db} from '../server/db';",
      '',
      '/** GET /api/search?q=: the 20 best matches by name, tags and description. */',
      'export function search(query: string) {',
      "  const terms = query.trim().split(/\\s+/).map(term => `\"${term.replace(/\"/g, '')}\"*`).join(' ');",
      '  return db.prepare(`',
      '    select products.id, products.name, products.price, products.photo',
      '    from products_fts join products on products.id = products_fts.rowid',
      '    where products_fts match ? order by rank limit 20`).all(terms);',
      '}',
    ]),
    'db/migrations/0014_products_fts.sql': file([
      'create virtual table products_fts using fts5(name, tags, description, content = products, content_rowid = id);',
      "insert into products_fts(products_fts) values ('rebuild');",
      '',
      'create trigger products_ai after insert on products begin',
      '  insert into products_fts(rowid, name, tags, description) values (new.id, new.name, new.tags, new.description);',
      'end;',
    ]),
  },
  'trail-app': {
    'README.md': file(['# Trail', '', 'A hiking app: find a trail, follow it, and keep its map for when there is no signal.']),
    'app/maps/offline.ts': file([
      "import * as FileSystem from './files';",
      '',
      '/** Saves the tiles that cover a trail, at the zoom levels people hike at, so the map works with no signal. */',
      'export async function saveTrail(trail: Trail) {',
      '  const tiles = tilesFor(trail.bounds, {minZoom: 12, maxZoom: 16});',
      '  for (const tile of tiles) await FileSystem.save(`tiles/${tile.z}/${tile.x}/${tile.y}.png`, await fetchTile(tile));',
      '}',
    ]),
    'app/onboarding/Welcome.tsx': file([
      "import {Pager} from '../ui/Pager';",
      '',
      '/** The first screen: what the app does in three swipes, then the request for location. */',
      'export function Welcome({onDone}: {onDone: () => void}) {',
      '  return (',
      '    <Pager onDone={onDone}>',
      '      <Page title="Find a trail" image="find" />',
      '      <Page title="Follow it, step by step" image="follow" />',
      '      <Page title="No signal? Your map still works" image="offline" />',
      '    </Pager>',
      '  );',
      '}',
    ]),
  },
};

const ago = (minutes: number) => Date.now() - minutes * 60_000;

/** One file's part of a task's diff, as git writes it: its header, then its hunks. */
const patch = (path: string, ...lines: string[]) => [`diff --git a/${path} b/${path}`, `--- a/${path}`, `+++ b/${path}`, ...lines].join('\n');
const changed = (...files: string[]): Changes => ({diff: `${files.join('\n')}\n`});

/** What happened before the visitor came: a request, the script it set off, and when. `skill` names a skill the lead
 * saved while it answered, and `scheduled` an automation it made; `automation` names the automation that asked, in
 * place of the person. */
export type Past = {body: string; script: Script; at: number; skill?: string; scheduled?: string; automation?: string};

/** A project as the demo starts with it. `folder` is the name of a folder in `~/Projects`, or null. */
export type StartProject = {id: string; name: string; folder: string | null; seed: string; notes?: string};

/** A chat or direct chat as the demo starts with it. `folder` is the name of a folder in `~/Projects`, or null. */
export type Start = {id: string; projectId: string; name: string; folder: string | null; past: Past[]; unread?: number;
  /** The next message its last reply suggests to the person. */
  suggests?: string; model?: Seat; worktree?: boolean;
  /** A lead paused at these CLIs' usage limits, going on this many minutes from now. */
  paused?: {by: ProviderId[]; minutes: number};
  /** A run that is under way as the page opens, started this many milliseconds before. */
  live?: {body: string; script: Script; started: number};
  /** Epoch ms when this sample chat was archived; sets `archived: true` when present. */
  archivedAt?: number};

/** The checkout page with its new discount field, as a browser's screenshot of it. */
const CHECKOUT_SHOT = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" width="480" height="300" viewBox="0 0 480 300">
<rect width="480" height="300" fill="#f6f6f4"/><rect x="40" y="28" width="400" height="244" rx="12" fill="#fff" stroke="#e2e2de"/>
<text x="64" y="68" font-family="Helvetica,Arial" font-size="18" font-weight="600" fill="#1d1d1b">Order summary</text>
<text x="64" y="102" font-family="Helvetica,Arial" font-size="14" fill="#55554f">Linen shirt</text><text x="416" y="102" font-family="Helvetica,Arial" font-size="14" fill="#55554f" text-anchor="end">$68.00</text>
<text x="64" y="128" font-family="Helvetica,Arial" font-size="14" fill="#55554f">Canvas tote</text><text x="416" y="128" font-family="Helvetica,Arial" font-size="14" fill="#55554f" text-anchor="end">$24.00</text>
<rect x="64" y="150" width="256" height="38" rx="8" fill="#fff" stroke="#c9c9c3"/><text x="78" y="174" font-family="Helvetica,Arial" font-size="14" fill="#1d1d1b">SPRING20</text>
<rect x="332" y="150" width="84" height="38" rx="8" fill="#1d1d1b"/><text x="374" y="174" font-family="Helvetica,Arial" font-size="14" fill="#fff" text-anchor="middle">Apply</text>
<text x="64" y="214" font-family="Helvetica,Arial" font-size="13" fill="#2e7d4f">20% off applied</text>
<line x1="64" y1="230" x2="416" y2="230" stroke="#ecece8"/><text x="64" y="256" font-family="Helvetica,Arial" font-size="16" font-weight="600" fill="#1d1d1b">Total</text>
<text x="416" y="256" font-family="Helvetica,Arial" font-size="16" font-weight="600" fill="#1d1d1b" text-anchor="end">$73.60</text></svg>`)}`;

const discountCode: Script = {
  lead: {
    does: [tool('Reading src/checkout/Checkout.tsx'), tool('Searching for "discount"', 'rg -n "discount" src'), output('src/server/orders.ts:42:  // TODO: discounts')],
    says: '@You Two parts, so two workers: @worker-1 builds the field in checkout, and @worker-2 checks the code on the server so nobody can make one up. The reviewer checks both before I come back to you.',
  },
  tasks: {
    'worker-1': 'Add a discount code field to the checkout page, under the order summary. Show the new total as soon as a valid code is applied, and a short message when it is not. Call `POST /api/discounts/check`, which @worker-2 is writing: it takes `{code}` and answers `{valid, percentOff}`.',
    'worker-2': 'Add `POST /api/discounts/check`: it takes `{code}` and answers `{valid, percentOff}` from the `discounts` table. Apply the discount again when the order is placed, so the price the customer pays never comes from the browser. Add tests.',
  },
  titles: {'worker-1': 'Discount field in checkout', 'worker-2': 'Check discount codes on the server'},
  moves: {'worker-2': {from: 'claude', to: 'codex'}},
  workers: {
    'worker-1': [{
      does: [tool('Reading src/checkout/Checkout.tsx'), tool('Writing src/checkout/DiscountField.tsx'), tool('Editing src/checkout/Checkout.tsx'),
        tool('Running npm run typecheck', 'npm run typecheck'), output('> tsc --noEmit\n\nNo errors.'),
        looked(tool('Using browser_take_screenshot'), CHECKOUT_SHOT)],
      says: 'Added `src/checkout/DiscountField.tsx` under the order summary in `src/checkout/Checkout.tsx`. Apply calls `POST /api/discounts/check`, the new total shows at once, and a code that does not work says **That code didn\'t work.** Typecheck passes.',
    }],
    'worker-2': [{
      does: [tool('Reading src/server/orders.ts'), tool('Writing src/server/discounts.ts'), tool('Editing src/server/orders.ts'), tool('Writing tests/discounts.test.ts'),
        tool('Running npm test -- discounts', 'npm test -- discounts'), output(' ✓ tests/discounts.test.ts (6 tests) 41ms\n\n Test Files  1 passed (1)\n      Tests  6 passed (6)')],
      says: 'Added `src/server/discounts.ts` with `POST /api/discounts/check`, and `src/server/orders.ts` applies the code again when the order is placed. Six tests cover a valid, an expired, an unknown and a used-up code. All pass.',
    }],
  },
  reviews: {
    'worker-1': [{pass: true, does: [tool('Reading src/checkout/DiscountField.tsx'), tool('Running npm run typecheck', 'npm run typecheck'), output('No errors.')],
      says: 'The field is where the task says, the total updates on Apply, and a bad code gets a message. Minor: Apply could be disabled while the check runs. Not blocking.\n\nVERDICT: PASS'}],
    'worker-2': [{pass: true, does: [tool('Reading src/server/discounts.ts'), tool('Running npm test', 'npm test'), output(' Test Files  14 passed (14)\n      Tests  58 passed (58)')],
      says: 'The price is worked out on the server when the order is placed, so a code cannot be faked from the browser. The tests cover what matters and the whole suite passes.\n\nVERDICT: PASS'}],
  },
  changes: {
    'worker-1': changed(
      patch('src/checkout/DiscountField.tsx', '@@ -0,0 +1,22 @@',
        "+import {useState} from 'react';",
        "+import {checkDiscount} from '../api';",
        '+',
        '+export function DiscountField({onApply}: {onApply: (percentOff: number) => void}) {',
        "+  const [code, setCode] = useState('');",
        '+  const [failed, setFailed] = useState(false);',
        '+  const apply = async () => {',
        '+    const {valid, percentOff} = await checkDiscount(code.trim());',
        '+    setFailed(!valid);',
        '+    if (valid) onApply(percentOff);',
        '+  };',
        '+  return <div className="discount">',
        '+    <input value={code} onChange={event => setCode(event.target.value)} placeholder="Discount code" />',
        '+    <button onClick={apply}>Apply</button>',
        "+    {failed ? <p className=\"hint\">That code didn't work.</p> : null}",
        '+  </div>;',
        '+}'),
      patch('src/checkout/Checkout.tsx', '@@ -18,6 +18,8 @@ export function Checkout({order}: {order: Order}) {',
        '   const [percentOff, setPercentOff] = useState(0);',
        '-  const total = order.subtotal;',
        '+  const total = Math.round(order.subtotal * (100 - percentOff)) / 100;',
        '   return <section>',
        '     <OrderSummary order={order} />',
        '+    <DiscountField onApply={setPercentOff} />',
        '     <Total value={total} />')),
    'worker-2': changed(
      patch('src/server/discounts.ts', '@@ -0,0 +1,14 @@',
        "+import {db} from './db';",
        '+',
        '+export async function checkDiscount(code: string): Promise<{valid: boolean; percentOff: number}> {',
        "+  const row = await db.get('select percent_off, expires_at, uses_left from discounts where code = ?', code);",
        '+  if (!row || row.uses_left <= 0 || row.expires_at < Date.now()) return {valid: false, percentOff: 0};',
        '+  return {valid: true, percentOff: row.percent_off};',
        '+}'),
      patch('src/server/orders.ts', '@@ -40,7 +40,9 @@ export async function placeOrder(cart: Cart, code?: string) {',
        '   const subtotal = sum(cart.items.map(item => item.price * item.quantity));',
        '-  // TODO: discounts',
        '-  const total = subtotal;',
        '+  const {percentOff} = code ? await checkDiscount(code) : {percentOff: 0};',
        '+  const total = Math.floor(subtotal * (100 - percentOff)) / 100;',
        '   return db.insert(\'orders\', {subtotal, total, code: code ?? null});'),
      patch('tests/discounts.test.ts', '@@ -0,0 +1,6 @@',
        "+import {checkDiscount} from '../src/server/discounts';",
        '+',
        "+test('a valid code takes its percent off', async () => {",
        "+  expect(await checkDiscount('SPRING15')).toEqual({valid: true, percentOff: 15});",
        '+});')),
  },
  answer: {
    does: [],
    says: '@You Done. Checkout has a discount code field.\n\n- **In checkout:** the field sits under the order summary and the total changes as soon as a code applies (`src/checkout/DiscountField.tsx`).\n- **On the server:** the discount is applied again when the order is placed, so the price never comes from the browser (`src/server/discounts.ts`).\n- **Checked:** the reviewer ran all 58 tests. They pass.\n\n![The checkout with a code applied](shots/checkout.png)',
    shows: [{path: CHECKOUT_SHOT, mediaType: 'image/svg+xml', source: 'shots/checkout.png'}],
  },
};

/** What the composer of Checkout holds as the page opens: the visitor only has to send it. */
export const DRAFT = {channel: 'storefront', body: 'Email the customer a receipt when their order is paid.'};

export const receipt: Script = {
  lead: {
    does: [tool('Reading src/server/payments/webhook.ts'), tool('Searching for "sendEmail"', 'rg -n "sendEmail" src'),
      output('src/server/email.ts:8:export async function sendEmail(to: string, subject: string, html: string) {')],
    says: '@You There is already a `sendEmail` helper, so this is two small tasks. @worker-1 designs the receipt and @worker-2 sends it when the payment comes in.',
  },
  tasks: {
    'worker-1': 'Create the receipt email in `emails/receipt.tsx`: the logo, the order number, each item with its quantity and price, the discount when there is one, and the total. Plain, and easy to read on a phone.',
    'worker-2': 'When `src/server/payments/webhook.ts` hears that an order is paid, send the customer the receipt from `emails/receipt.tsx` with `sendEmail`. Add a test.',
  },
  titles: {'worker-1': 'Receipt email', 'worker-2': 'Send the receipt when an order is paid'},
  workers: {
    'worker-1': [{
      does: [tool('Reading emails/welcome.tsx'), tool('Writing emails/receipt.tsx'), tool('Running npm run email:preview -- receipt', 'npm run email:preview -- receipt'),
        output('Rendered receipt.html (14.2 kB)')],
      says: 'Added `emails/receipt.tsx`: the logo, the order number, each item with its quantity and price, a discount line when there is one, and the total. One column, so it reads well on a phone.',
    }],
    'worker-2': [{
      does: [tool('Reading src/server/payments/webhook.ts'), tool('Editing src/server/payments/webhook.ts'), tool('Writing tests/receipt.test.ts'),
        tool('Running npm test -- receipt', 'npm test -- receipt'), output(' ✓ tests/receipt.test.ts (3 tests) 22ms\n\n      Tests  3 passed (3)')],
      says: 'The webhook sends the receipt when an order is paid. Three tests pass.',
    }, {
      does: [tool('Writing db/migrations/0013_receipt_sent_at.sql'), tool('Editing src/server/payments/webhook.ts'), tool('Editing tests/receipt.test.ts'),
        tool('Running npm test -- receipt', 'npm test -- receipt'), output(' ✓ tests/receipt.test.ts (4 tests) 25ms\n\n      Tests  4 passed (4)')],
      says: 'Orders now keep `receipt_sent_at` (`db/migrations/0013_receipt_sent_at.sql`), and the webhook sends the receipt only while it is empty. A new test sends the same event twice and checks that one email goes out. Four tests pass.',
    }],
  },
  reviews: {
    'worker-1': [{pass: true, does: [tool('Reading emails/receipt.tsx')],
      says: 'Clear, the numbers add up, and it reads well at phone width.\n\nVERDICT: PASS'}],
    'worker-2': [{pass: false, does: [tool('Reading src/server/payments/webhook.ts'), text('Payment providers retry a webhook until it answers in time, so the same event can come twice.')],
      says: 'Payment providers retry webhooks, so the same "paid" event can arrive twice and the customer would get two receipts. Record when the receipt was sent, skip it when that is already set, and add a test that sends the event twice.\n\nVERDICT: FAIL'},
    {pass: true, does: [tool('Reading src/server/payments/webhook.ts'), tool('Running npm test', 'npm test'), output(' Test Files  15 passed (15)\n      Tests  62 passed (62)')],
      says: 'One receipt even when the event repeats, and the new test proves it. The whole suite passes.\n\nVERDICT: PASS'}],
  },
  changes: {
    'worker-1': changed(patch('emails/receipt.tsx', '@@ -0,0 +1,12 @@',
      "+import {Email, Logo, Row, Total} from './parts';",
      '+',
      '+export function Receipt({order}: {order: PaidOrder}) {',
      '+  return <Email title={`Order ${order.number}`}>',
      '+    <Logo />',
      '+    {order.items.map(item => <Row key={item.sku} name={item.name} quantity={item.quantity} price={item.price} />)}',
      "+    {order.discount ? <Row name=\"Discount\" price={-order.discount} /> : null}",
      '+    <Total value={order.total} />',
      '+  </Email>;',
      '+}')),
    'worker-2': changed(
      patch('src/server/payments/webhook.ts', '@@ -21,5 +21,9 @@ export async function onPaymentEvent(event: PaymentEvent) {',
        "   if (event.type !== 'payment.succeeded') return;",
        '   const order = await markPaid(event.orderId);',
        '+  if (order.receipt_sent_at) return;',
        "+  await sendEmail(order.email, `Your receipt for order ${order.number}`, render(<Receipt order={order} />));",
        "+  await db.update('orders', order.id, {receipt_sent_at: Date.now()});",
        ' }'),
      patch('db/migrations/0013_receipt_sent_at.sql', '@@ -0,0 +1 @@', '+alter table orders add column receipt_sent_at integer;')),
  },
  answer: {
    does: [],
    says: '@You Done. Customers get a receipt by email as soon as their payment goes through.\n\n- **The email:** `emails/receipt.tsx` lists each item, the discount and the total, in one column for phones.\n- **When it goes out:** as the payment comes in (`src/server/payments/webhook.ts`).\n- **Caught in review:** payment providers can send the same event twice, which would have sent two receipts. Worker 2 made it send once, with a test that proves it.\n\nAll 62 tests pass.',
  },
};

const searchTasks: Script = {
  lead: {
    does: [tool('Reading src/products/list.ts'), tool('Running sqlite3 db/shop.db "select count(*) from products"', 'sqlite3 db/shop.db "select count(*) from products"'), output('2140')],
    says: '@You On it: @worker-1 builds a full-text index over the 2,140 products and @worker-2 the search box in the header.',
  },
  tasks: {
    'worker-1': 'Add a full-text index over product names, tags and descriptions in `db/migrations/0014_products_fts.sql`, keep it current when products change, and add `GET /api/search?q=` that returns the 20 best matches. Add tests.',
    'worker-2': 'Add a search box to the header in `src/search/SearchBox.tsx`. Show results as the customer types, after two letters, with the photo, name and price. Use `GET /api/search?q=` from @worker-1.',
  },
  titles: {'worker-1': 'Full-text index for products', 'worker-2': 'Search box in the header'},
  workers: {
    'worker-1': [{
      does: [tool('Reading db/migrations/0012_products.sql'), tool('Searching for "tags"', 'rg -n "tags" src db'),
        output('db/migrations/0012_products.sql:9:  tags text,\nsrc/products/legacy.ts:14:  legacy_tags: string[];')],
      says: 'Products keep tags in two places: `tags`, and an older `legacy_tags` that 312 products still use and nothing writes any more.\n\nQUESTION: Should search look at `legacy_tags` too?\n- **Yes (recommended):** those 312 products stay findable by their old tags\n- **No:** only `tags`, and I leave a note to move the old ones over',
    }],
    'worker-2': [{
      does: [tool('Reading src/layout/Header.tsx'), tool('Writing src/search/SearchBox.tsx'), tool('Editing src/layout/Header.tsx'),
        tool('Running npm run typecheck', 'npm run typecheck'), output('No errors.')],
      says: 'The search box is in the header (`src/search/SearchBox.tsx`). Results show after two letters, 150 ms after the last key, with the photo, name and price. The arrow keys and Enter work.',
    }],
  },
  reviews: {
    'worker-2': [{pass: true, does: [tool('Reading src/search/SearchBox.tsx')],
      says: 'Matches the task, waits for two letters, and does not ask the server on every key.\n\nVERDICT: PASS'}],
  },
  waits: ['worker-1'],
  changes: {
    'worker-2': {
      diff:`${[
        patch('src/search/SearchBox.tsx', '@@ -0,0 +1,9 @@',
          "+import {useSearch} from './useSearch';",
          '+',
          '+export function SearchBox() {',
          '+  const {query, setQuery, results} = useSearch({minLength: 2, wait: 150});',
          '+  return <div role="search">',
          '+    <input value={query} onChange={event => setQuery(event.target.value)} placeholder="Search the shop" />',
          '+    {results.length ? <Results items={results} /> : null}',
          '+  </div>;',
          '+}'),
        patch('src/layout/Header.tsx', '@@ -12,4 +12,5 @@ export function Header() {',
          '     <Logo />',
          '+    <SearchBox />',
          '     <CartButton />'),
      ].join('\n')}\n`,
    },
  },
};

/** Claude Code's own sub-agent that Worker 2 starts in Pin, while it works on a to-do of its own. */
const PIN_EXPLORE = 'toolu_demo_pins';
const pinChannels: Script = {
  lead: {
    does: [tool('Reading packages/app/src/Sidebar.tsx'), tool('Searching for "sidebarOrder"', 'rg -n "sidebarOrder" packages crates'),
      output('packages/app/src/attention.ts:63:export function sidebarOrder(channels: Channel[]): Channel[] {')],
    says: '@You Two tasks: @worker-1 adds pinning to the sidebar and @worker-2 keeps the pin with the chat in the engine.',
  },
  tasks: {
    'worker-1': 'Let the person pin a chat from its menu in the sidebar. Pinned chats go first, in the order they were pinned, and Unpin takes one back to where it was. Order them in `sidebarOrder` in `packages/app/src/attention.ts` and cover it in `tests/app/attention.test.mjs`.',
    'worker-2': 'Keep whether a chat is pinned with the chat: a `pinned` field on `Channel` in `crates/umbratic-engine/src/model.rs` and `packages/app/src/protocol.ts`, stored in `store.rs`, and a `channels.pin` method. Add tests.',
  },
  titles: {'worker-1': 'Pin chats in the sidebar', 'worker-2': 'Keep a chat’s pin in the engine'},
  workers: {
    'worker-1': [{
      does: [tool('Reading packages/app/src/attention.ts'), tool('Editing packages/app/src/attention.ts'), tool('Editing packages/app/src/Sidebar.tsx'),
        tool('Editing tests/app/attention.test.mjs'), tool('Running npm run test:ui', 'npm run test:ui'), output('# tests 118\n# pass 118\n# fail 0')],
      says: 'Channels have **Pin** and **Unpin** in their menu. Pinned ones go first in the order they were pinned (`packages/app/src/attention.ts`), and two new tests cover it. All 118 pass.',
    }],
    'worker-2': [{
      does: [tool('Started task Keep the pin in the store'),
        subAgent(PIN_EXPLORE, 'Find the channel row', 'Find where store.rs reads and writes a channel row.'),
        under(PIN_EXPLORE, tool('Searching the folder', 'fn (save|load)_channel')),
        under(PIN_EXPLORE, tool('Reading crates/umbratic-engine/src/store.rs')),
        under(PIN_EXPLORE, text('Channels are read in `channel_of` and written in `save_channel`.')),
        ended(PIN_EXPLORE),
        tool('Reading crates/umbratic-engine/src/model.rs'), tool('Editing crates/umbratic-engine/src/model.rs'), tool('Editing crates/umbratic-engine/src/store.rs'),
        tool('Completed task Keep the pin in the store'),
        tool('Editing crates/umbratic-engine/src/engine.rs'), tool('Editing packages/app/src/protocol.ts'), tool('Writing crates/umbratic-engine/tests/pins.rs'),
        tool('Running cargo test -p umbratic-engine pins', 'cargo test -p umbratic-engine pins'), output('running 4 tests\ntest result: ok. 4 passed; 0 failed'),
        tool('Running npm run check:architecture', 'npm run check:architecture'), output('Architecture invariants OK')],
      says: 'Channels keep `pinned` in the engine and `channels.pin` sets it. Four new tests pass, and the protocol still matches.',
    }],
  },
  reviews: {
    'worker-1': [{pass: true, does: [tool('Reading packages/app/src/attention.ts'), tool('Running npm run test:ui', 'npm run test:ui'), output('# pass 118')],
      says: 'Pinned chats come first and Unpin puts one back where it was. The tests cover both.\n\nVERDICT: PASS'}],
    'worker-2': [{pass: true, does: [tool('Running cargo test --workspace', 'cargo test --workspace'), output('test result: ok. 212 passed; 0 failed')],
      says: 'The pin is kept and read back, and the protocol matches.\n\nVERDICT: PASS'}],
  },
  slow: {'worker-2': 14},
  changes: {
    'worker-1': changed(
      patch('packages/app/src/attention.ts', '@@ -60,9 +60,14 @@ export function needsYou(channel: Channel): boolean {',
        ' ',
        '-/** Channels in the order the sidebar lists them: the newest reply first. */',
        '+/** Channels in the order the sidebar lists them: pinned ones first, in the order they were pinned, then the newest',
        '+ * reply first. */',
        ' export function sidebarOrder(channels: Channel[]): Channel[] {',
        '-  return [...channels].sort((a, b) => (b.repliedAt ?? b.createdAt) - (a.repliedAt ?? a.createdAt));',
        '+  const pinned = channels.filter(channel => channel.pinned !== null).sort((a, b) => a.pinned! - b.pinned!);',
        '+  const rest = channels.filter(channel => channel.pinned === null)',
        '+    .sort((a, b) => (b.repliedAt ?? b.createdAt) - (a.repliedAt ?? a.createdAt));',
        '+  return [...pinned, ...rest];',
        ' }'),
      patch('packages/app/src/Sidebar.tsx', '@@ -212,6 +212,8 @@ function ChannelMenu({channel, onRename, onRemove}: ChannelMenuProps) {',
        '   const items: MenuItem[] = [',
        "+    channel.pinned === null ? {label: 'Pin', onPress: () => onPin(channel.id, true)}",
        "+      : {label: 'Unpin', onPress: () => onPin(channel.id, false)},",
        "     {label: 'Rename…', onPress: () => onRename(channel)},",
        "     {label: 'Remove', danger: true, onPress: () => onRemove(channel)},",
        '   ];'),
      patch('tests/app/attention.test.mjs', '@@ -88,3 +88,12 @@ test(\'a channel waits on the person\', () => {',
        ' });',
        '+',
        "+test('pinned channels go first, in the order they were pinned', () => {",
        "+  const list = [channel('a', {repliedAt: 9}), channel('b', {pinned: 2}), channel('c', {pinned: 1})];",
        "+  assert.deepEqual(sidebarOrder(list).map(item => item.id), ['c', 'b', 'a']);",
        '+});',
        '+',
        "+test('unpinned, a channel goes back to where its replies put it', () => {",
        "+  assert.deepEqual(sidebarOrder([channel('a', {repliedAt: 1}), channel('b', {repliedAt: 2})]).map(item => item.id), ['b', 'a']);",
        '+});')),
    'worker-2': changed(
      patch('crates/umbratic-engine/src/model.rs', '@@ -151,6 +151,8 @@ pub struct Channel {',
        '     pub notes: String,',
        '+    /// When it was pinned to the top of the sidebar, in milliseconds since 1970; None while it is not.',
        '+    pub pinned: Option<i64>,',
        '     pub created_at: i64,',
        ' }'),
      patch('packages/app/src/protocol.ts', '@@ -262,6 +262,8 @@ export type Channel = {',
        '   notes: string;',
        '+  /** When it was pinned to the top of the sidebar; null while it is not. */',
        '+  pinned: number | null;',
        '   createdAt: number;',
        ' };')),
  },
  answer: {does: [], says: '@You Done: chats can be pinned to the top of the sidebar, and the pin stays with the chat. All tests pass.'},
};

/** How long before the page opened each live run began: Pin has one task done and one at work; Search's question
 * for the person comes a moment after the page opens. */
const PIN_STARTED = 14_000;
const SEARCH_STARTED = 4_000;

const offlineQuestion: Script = {
  lead: {
    does: [tool('Reading app/maps/offline.ts'), tool('Searching for "saveTrail"', 'rg -n "saveTrail" app'), output('app/screens/TrailScreen.tsx:88:        onPress={() => saveTrail(trail)}')],
    says: '@You When someone taps **Save for offline** on a trail, `app/maps/offline.ts` downloads the map tiles that cover it, at zoom 12 to 16, and keeps them on the phone. With no signal the map draws from those.\n\nTwo gaps: nothing removes old trails, so the tiles add up, and there is no progress while it saves. Say the word and the team will take either.',
  },
};

const onboarding: Script = {
  lead: {
    does: [tool('Reading app/App.tsx'), tool('Reading app/permissions.ts')],
    says: '@You Starting two workers: @worker-1 builds the three screens and @worker-2 asks for location after the last one, with a way on if the person says no.',
  },
  tasks: {
    'worker-1': 'Build the first-run screens in `app/onboarding/Welcome.tsx`: three swipes that say what the app does (find a trail, follow it, the map works with no signal), with dots and a Skip. Show them once.',
    'worker-2': 'After the last onboarding screen, explain why the app wants location and then ask for it. If the person says no, the app still works and the trail screen offers to ask again.',
  },
  titles: {'worker-1': 'Three onboarding screens', 'worker-2': 'Ask for location after onboarding'},
  workers: {
    'worker-1': [{
      does: [tool('Reading app/ui/Pager.tsx'), tool('Writing app/onboarding/Welcome.tsx'), tool('Editing app/App.tsx'), tool('Running npm test -- onboarding', 'npm test -- onboarding'),
        output('      Tests  4 passed (4)')],
      says: 'Added `app/onboarding/Welcome.tsx`: three screens with dots and Skip, shown once on first launch. Four tests pass.',
    }],
    'worker-2': [{
      does: [tool('Reading app/permissions.ts'), tool('Writing app/onboarding/Location.tsx'), tool('Editing app/screens/TrailScreen.tsx'),
        tool('Running npm test -- location', 'npm test -- location'), output('      Tests  3 passed (3)')],
      says: 'After the last screen, a short page says the app uses location to show where you are on the trail, then asks. Saying no is fine: the trail screen shows **Turn on location** to ask again.',
    }],
  },
  reviews: {
    'worker-1': [{pass: true, does: [tool('Reading app/onboarding/Welcome.tsx')], says: 'Three screens, Skip works, and it shows only once.\n\nVERDICT: PASS'}],
    'worker-2': [{pass: true, does: [tool('Reading app/onboarding/Location.tsx'), tool('Running npm test', 'npm test'), output('      Tests  41 passed (41)')],
      says: 'Asks after explaining, and the app works when the answer is no.\n\nVERDICT: PASS'}],
  },
  answer: {
    does: [],
    says: '@You Done. New hikers see three screens (find a trail, follow it, the map works with no signal) and then a short page that asks for location (`app/onboarding/Welcome.tsx`).\n\nIf they say no, the app still works, and the trail screen offers **Turn on location** later. All 41 tests pass.',
  },
};

const lateFees: Script = {
  lead: {
    does: [tool('Reading src/invoices.rs'), tool('Searching for "due_date"', 'rg -n "due_date" src')],
    says: '@You On it: @worker-1 adds the late fee to overdue invoices, with tests.',
  },
  tasks: {'worker-1': 'Add a late fee of 1.5% a month to invoices 30 days past `due_date`, in `src/invoices.rs`. Show it as its own line on the invoice. Add tests in `tests/invoices.rs`.'},
  titles: {'worker-1': 'Late fees on overdue invoices'},
  workers: {'worker-1': [{
    does: [tool('Reading src/invoices.rs'), tool('Editing src/invoices.rs'), tool('Writing tests/invoices.rs')],
    says: '',
  }]},
  pauses: {'worker-1': 38},
};

const said = (says: string, ...does: ReturnType<typeof tool>[]): Script => ({lead: {does, says}});

/** Claude Code's own sub-agent, started by the call `EXPLORE`, a command it leaves running in the background, started
 * by `TESTS`, and a subagent handed work through Umbratic. */
const EXPLORE = 'toolu_demo_explore';
const TESTS = 'toolu_demo_tests';
const receiptsAnswer: Script = {
  lead: {
    does: [
      tool('Reading src/server/payments/webhook.ts'),
      background(TESTS, 'Run the payment tests', 'npm test -- payments'),
      subAgent(EXPLORE, 'Find customer emails', 'Find every place that emails a customer, and say what sets each one off.'),
      under(EXPLORE, tool('Searching the folder', 'sendEmail\\(')),
      under(EXPLORE, tool('Reading src/server/email.ts')),
      under(EXPLORE, tool('Running rg -n "sendEmail(" src')),
      under(EXPLORE, output('src/server/auth/reset.ts:41:  await sendEmail(user.email, resetLink(token));')),
      under(EXPLORE, text('Only the password reset sends an email. Nothing emails the customer when an order is paid.')),
      ended(EXPLORE),
      tool('Searching for "sendEmail"', 'rg -n "sendEmail" src'),
      under(TESTS, output(' ✓ tests/payments.test.ts (11)\n      Tests  11 passed (11)')),
      finished(TESTS),
    ],
    says: 'When the payment provider calls `src/server/payments/webhook.ts`, the order is marked paid. No email goes out yet: there is a `sendEmail` helper in `src/server/email.ts`, but nothing calls it for receipts. The provider can send the same payment twice, and `markPaid` already ignores the second, so a receipt sent from there would go out once.',
  },
  helpers: [{
    author: {name: 'Codex', role: 'worker', provider: 'codex', model: 'gpt-6.2-sol'},
    task: 'Check whether the payment provider sends the paid webhook more than once, and what happens to the order when it does.',
    does: [tool('Reading src/server/payments/webhook.ts'), tool('Running npm test -- webhook', 'npm test -- webhook'), output(' ✓ tests/webhook.test.ts (6)\n      Tests  6 passed (6)')],
    says: 'The provider retries the webhook up to three times. `markPaid` is safe to call twice: the second call finds the order already paid and returns.',
  }],
};
const roundingAnswer = said('Discounts are worked out in cents and rounded down once, at the end, in `src/server/orders.ts`. A 15% code on $9.99 comes to $8.49.',
  tool('Reading src/server/orders.ts'));
const moneyAnswer = said('`formatPrice` and `toCents` were each written twice. I kept the ones in `src/money.ts` and pointed everything at them. Nothing else changed.',
  tool('Searching for "formatPrice"', 'rg -n "formatPrice" src'), tool('Editing src/money.ts'));
const retryAnswer = said('`fetchTrail` in `app/api/trails.ts` tries once and gives up. Wrapping it in `withRetry` from `app/api/retry.ts` (three tries, 250 ms apart, doubling) would cover a dropped connection on the trail.',
  tool('Reading app/api/trails.ts'), tool('Searching for "withRetry"', 'rg -n "withRetry" app'));
const tilesAnswer = said('Each saved trail keeps about 4 MB of tiles at zoom 12 to 16. Twenty trails is about 80 MB.', tool('Reading app/maps/offline.ts'));
const skuAnswer = said('`^[A-Z]{3}-\\d{4}(-[A-Z0-9]{2})?$` takes `ABC-1234` and `ABC-1234-X2`, and nothing else.');
const shortcutsAnswer = said('Keyboard shortcuts live in `packages/app/src/shortcuts.ts`, and `deliverChord` in `packages/app/src/keys.ts` dispatches them to whichever screen is open.',
  tool('Reading packages/app/src/shortcuts.ts'));

const releaseNotesSaved = said('@You Saved as the skill **release-notes**. Next release, ask for the notes and I will hand it to whoever writes them: one bullet per change a person would notice, buttons named as they read on screen, and the changelog and the release page kept in step.',
  tool('Reading CHANGELOG.md'), tool('Reading docs/releases/0.1.4.md'));

const darkModeQuestion = said('The colors are written straight into 14 files under `src/styles`, so the first step is to move them into variables either way. Then it depends on how people turn it on.\n\nQUESTION: Should dark mode follow the system setting, or have its own switch?\n- **Follow the system (recommended):** no new control, and it matches the rest of the visitor’s screen\n- **A switch in the header:** visitors choose, and the choice is remembered',
  tool('Searching for "#fff"', 'rg -c "#fff|#000" src/styles'), output('src/styles/base.css:31\nsrc/styles/nav.css:12\nsrc/styles/cards.css:9'));

/** The last time before now, or the next after it, that a day of the week (0 is Sunday) reached this local time. */
function weekday(day: number, hour: number, minute: number, next: boolean): number {
  const at = new Date();
  at.setHours(hour, minute, 0, 0);
  at.setDate(at.getDate() + ((day - at.getDay() + 7) % 7));
  if (at.getTime() <= Date.now()) at.setDate(at.getDate() + 7);
  if (!next) at.setDate(at.getDate() - 7);
  return at.getTime();
}

const LAST_UPDATE = weekday(5, 9, 0, false);

/** The channels' automations as the demo starts with them. */
export const AUTOMATIONS: Automation[] = [
  {id: 'weekly', channelId: 'team-updates', title: 'Weekly update', prompt: 'Write this week’s update for the team: what shipped, what is in progress, and what is blocked.',
    schedule: {kind: 'weekly', days: ['fri'], time: '09:00'}, skills: ['weekly-update'], nextRun: weekday(5, 9, 0, true), lastRun: LAST_UPDATE, paused: false,
    createdAt: LAST_UPDATE - 60 * 60_000 * 24 * 14},
  {id: 'nightly', channelId: 'umbratic', title: 'Nightly dependency check', prompt: 'Check for outdated or vulnerable dependencies with `npm outdated` and `cargo audit`. Tell me only when something needs updating.',
    schedule: {kind: 'daily', time: '02:00'}, skills: [], nextRun: weekday((new Date().getDay() + 1) % 7, 2, 0, true), lastRun: null, paused: true,
    createdAt: ago(60 * 24 * 6)},
];

const weeklyScheduled = said('@You Every Friday at 9:00 AM I will have this week’s update written here, with the skill **weekly-update**.');

export const weeklyUpdate: Script = {
  lead: {
    does: [tool('Reading the skill weekly-update')],
    says: '@worker-1 is writing this week’s update with the **weekly-update** skill.',
  },
  tasks: {'worker-1': 'Write this week’s update for the team: what shipped, what is in progress, and what is blocked. Follow the skill **weekly-update**.'},
  titles: {'worker-1': 'This week’s update'},
  workers: {'worker-1': [{
    does: [tool('Reading the skill weekly-update'), tool('Reading the merges since Monday', 'git log --since="last monday" --merges --oneline'),
      output('4f3dc45 Merge pull request #212 from feature/new-chats\n91be0a7 Merge pull request #209 from bugfix/sidebar-order\nc03d1e2 Merge pull request #207 from feature/usage-limits')],
    says: 'Wrote the update from the three merges since Monday, under 200 words.',
  }]},
  reviews: {'worker-1': [{pass: true, does: [tool('Reading the pull requests')], says: 'Every item links its pull request, and nothing is left out.\n\nVERDICT: PASS'}]},
  answer: {
    does: [],
    says: '@You This week’s update:\n\n**Shipped**\n- New chats with any model, from the sidebar (#212)\n- Channels that need you sort to the top (#209)\n\n**In progress**\n- Moving work to another CLI at a usage limit (#207)\n\n**Blocked**\n- Nothing.\n\nNext week: automations, and the Windows tray.',
  },
};

const opus: Seat = {provider: 'claude', model: 'opus', effort: 'high', fast: false};
const sol: Seat = {provider: 'codex', model: 'gpt-6.2-sol', effort: 'default', fast: false};
const pickle: Seat = {provider: 'opencode', model: 'opencode/big-pickle', effort: 'default', fast: false};

/** The projects the demo opens with, in rail order. */
export const PROJECTS: StartProject[] = [
  {id: 'proj-umbratic', name: 'Umbratic', folder: 'umbratic', seed: 'umbratic-studio-1'},
  {id: 'proj-storefront', name: 'Storefront', folder: 'storefront', seed: 'storefront-shop-2',
    notes: '## Storefront\n\n- Prices are kept in cents. Round only when showing them.\n- Run `npm test` before saying a change is done.\n- **Never** touch `src/server/payments` without asking first.\n\n## Words\n\nWe say *basket*, not cart.'},
  {id: 'proj-trail', name: 'Trail', folder: 'trail-app', seed: 'trail-maps-3'},
  {id: 'proj-invoice', name: 'Invoice API', folder: 'invoice-api', seed: 'invoice-api-4'},
];

/** The chats and direct chats the demo opens with, oldest first. */
export const CHANNELS: Start[] = [
  {id: 'umbratic', projectId: 'proj-umbratic', name: 'Pin sidebar items', folder: 'umbratic',
    past: [{body: 'Remember how we write release notes: changelog and release page in step, one bullet per change people notice, buttons named as on screen.',
      script: releaseNotesSaved, at: ago(60 * 3), skill: 'release-notes'}],
    live: {body: 'Let me pin chats to the top of the sidebar.', script: pinChannels, started: PIN_STARTED}},
  {id: 'team-updates', projectId: 'proj-umbratic', name: 'Weekly team updates', folder: 'umbratic', suggests: 'What is blocking the release?',
    past: [{body: 'Every Friday at 9, write this week’s update for the team: what shipped, what is in progress, and what is blocked.',
      script: weeklyScheduled, at: AUTOMATIONS[0].createdAt, scheduled: 'weekly'},
    {body: AUTOMATIONS[0].prompt, script: weeklyUpdate, at: LAST_UPDATE, automation: 'weekly'}]},
  {id: 'dm-shortcuts', projectId: 'proj-umbratic', name: 'Keyboard shortcuts', folder: 'umbratic', model: sol,
    past: [{body: 'Where are keyboard shortcuts handled?', script: shortcutsAnswer, at: ago(60 * 5)}]},
  {id: 'storefront', projectId: 'proj-storefront', name: 'Checkout & search', folder: 'storefront',
    past: [{body: 'Add a discount code field to checkout.', script: discountCode, at: ago(140)}],
    live: {body: 'Add search to the shop.', script: searchTasks, started: SEARCH_STARTED}},
  {id: 'portfolio', projectId: 'proj-storefront', name: 'Site dark mode', folder: 'portfolio',
    past: [{body: 'Add a dark mode to the site.', script: darkModeQuestion, at: ago(9)}]},
  {id: 'dm-money', projectId: 'proj-storefront', name: 'Money helpers', folder: 'storefront', model: sol, worktree: true,
    past: [{body: 'Tidy up the money helpers.', script: moneyAnswer, at: ago(50)}]},
  {id: 'dm-receipts', projectId: 'proj-storefront', name: 'Receipt emails', folder: 'storefront', model: opus, suggests: 'Add a test for the receipt email',
    past: [{body: 'Where are receipts sent from?', script: receiptsAnswer, at: ago(35)}]},
  {id: 'trail-app', projectId: 'proj-trail', name: 'Offline maps & onboarding', folder: 'trail-app',
    past: [{body: 'How do offline maps work in this app right now?', script: offlineQuestion, at: ago(60 * 26)}],
    live: {body: 'Make the first screen explain the app in three swipes, then ask for location.', script: onboarding, started: 3000}},
  {id: 'dm-retry', projectId: 'proj-trail', name: 'Retrying trail loads', folder: 'trail-app', model: pickle,
    past: [{body: 'What happens when loading a trail fails?', script: retryAnswer, at: ago(60 * 24 * 4)}]},
  {id: 'dm-tiles', projectId: 'proj-trail', name: 'Tile cache size', folder: 'trail-app', model: opus,
    past: [{body: 'How much space do saved trails take?', script: tilesAnswer, at: ago(60 * 24 * 3)}]},
  {id: 'invoice-api', projectId: 'proj-invoice', name: 'Overdue late fees', folder: 'invoice-api', paused: {by: ['claude'], minutes: 38},
    past: [{body: 'Add late fees to overdue invoices.', script: lateFees, at: ago(20)}]},
  {id: 'dm-skus', projectId: 'proj-invoice', name: 'Regex for SKUs', folder: null, model: opus,
    past: [{body: 'A regex for our SKUs: three capitals, a dash, four digits, and maybe a dash and two more.', script: skuAnswer, at: ago(60 * 24 * 5)}]},
  {id: 'dm-rounding', projectId: 'proj-invoice', name: 'Discount rounding', folder: 'storefront', model: opus, worktree: true,
    past: [{body: 'How are discounts rounded?', script: roundingAnswer, at: ago(60 * 24 * 2)}]},
  {id: 'arch-sidebar-spacing', projectId: 'proj-umbratic', name: 'Sidebar spacing audit', folder: 'umbratic',
    archivedAt: ago(60 * 24 * 2),
    past: [{body: 'Where are sidebar row heights defined?', script: shortcutsAnswer, at: ago(60 * 24 * 4)}]},
  {id: 'arch-dm-release', projectId: 'proj-umbratic', name: 'Release checklist draft', folder: 'umbratic', model: opus,
    archivedAt: ago(60 * 24 * 18),
    past: [{body: 'Draft a short release checklist.', script: releaseNotesSaved, at: ago(60 * 24 * 20)}]},
  {id: 'arch-storefront-tax', projectId: 'proj-storefront', name: 'Tax calculation notes', folder: 'storefront',
    archivedAt: ago(60 * 24 * 12),
    past: [{body: 'How do we round checkout totals?', script: moneyAnswer, at: ago(60 * 24 * 15)}]},
  {id: 'arch-storefront-dm', projectId: 'proj-storefront', name: 'Email subject lines', folder: 'storefront', model: sol,
    archivedAt: ago(60 * 24 * 30),
    past: [{body: 'Tighten the order receipt subject lines.', script: receiptsAnswer, at: ago(60 * 24 * 32)}]},
  {id: 'arch-trail-icons', projectId: 'proj-trail', name: 'Map pin icons', folder: 'trail-app',
    archivedAt: ago(60 * 24 * 29),
    past: [{body: 'List the map pin states we need.', script: retryAnswer, at: ago(60 * 24 * 31)}]},
];

/** What a DM answers when the demo has no script for it. */
export function chatAnswer(body: string): Script {
  const asked = body.trim();
  return said(asked
    ? `In this demo nothing runs, so this is where my answer would be. In Umbratic I would read your folder and answer you here, on my own.`
    : 'Ask me anything about the folder.');
}

const GREETING = /^\s*(hi|hello|hey|yo|thanks|thank you|thx|ok|okay|cool|nice|great)\b[\s!.]*$/i;
const ASKING = /\?\s*$|^\s*(what|how|why|where|when|who|which|can|could|does|do|is|are|should|explain|tell me)\b/i;

/** A request the demo has no script for. A greeting or a question the lead answers itself; anything else the team does. */
export function anything(body: string, folder: {id: string; name: string}): Script {
  const asked = body.trim().replace(/\s+/g, ' ');
  const quoted = asked.length > 90 ? `${asked.slice(0, 87).trimEnd()}…` : asked;
  if (!asked) {
    return {lead: {does: [], says: `@You I have the picture. Tell me what you would like done with it in ${folder.name}, and I will put the team on it.`}};
  }
  if (GREETING.test(asked)) {
    return {lead: {does: [], says: `@You Hi! Tell me what to build or fix in ${folder.name}, and I will put the team on it.`}};
  }
  if (ASKING.test(asked)) {
    return {lead: {
      does: [tool('Reading README.md'), tool('Searching the folder', 'rg --files | head -200')],
      says: `@You A question like this I answer myself, without starting the team: I read the code and reply.\n\n*In this demo the folder is a sample, so there is nothing real to read. In Umbratic, I would answer from your own code.*`,
    }};
  }
  const {code, tests} = place(folder.id);
  return {
    lead: {
      does: [tool('Reading README.md'), tool(`Reading ${code}`)],
      says: '@You @worker-1 makes the change and @worker-2 writes the tests for it. The reviewer checks both before I come back to you.',
    },
    tasks: {
      'worker-1': `${asked}\n\nMake the change in \`${code}\` and whatever it touches, in the style of the code around it. Say what you changed.`,
      'worker-2': `Write tests for this change: ${asked}\n\nPut them in \`${tests}\`, run the whole suite and report the result.`,
    },
    titles: {'worker-1': quoted.length > 60 ? `${quoted.slice(0, 57).trimEnd()}…` : quoted, 'worker-2': 'Tests for the change'},
    workers: {
      'worker-1': [{
        does: [tool(`Reading ${code}`), tool(`Editing ${code}`), tool('Running npm run typecheck', 'npm run typecheck'), output('No errors.')],
        says: `Made the change in \`${code}\`. Typecheck passes.`,
      }],
      'worker-2': [{
        does: [tool(`Writing ${tests}`), tool('Running npm test', 'npm test'), output('      Tests  54 passed (54)')],
        says: `Added tests in \`${tests}\`. All 54 tests pass.`,
      }],
    },
    changes: {
      'worker-1': changed(patch(code, '@@ -1,4 +1,5 @@', ' // The sample change the demo shows.', `+// ${quoted}`, ' export function main() {', '   return run();', ' }')),
      'worker-2': changed(patch(tests, '@@ -0,0 +1,3 @@', "+test('the change works', () => {", '+  expect(main()).toBeTruthy();', '+});')),
    },
    reviews: {
      'worker-1': [{pass: true, does: [tool(`Reading ${code}`)], says: 'Does what was asked and nothing more.\n\nVERDICT: PASS'}],
      'worker-2': [{pass: true, does: [tool('Running npm test', 'npm test'), output('      Tests  54 passed (54)')], says: 'The tests cover the change and pass.\n\nVERDICT: PASS'}],
    },
    answer: {
      does: [],
      says: `@You Done: “${quoted}”\n\n- **The change:** \`${code}\`\n- **The tests:** \`${tests}\`, and all 54 pass.\n- **Checked:** the reviewer read the change and ran the suite.\n\n*In this demo the folder and the work are samples. In Umbratic, the team does this in your own folder, with the CLIs you are signed in to.*`,
    },
  };
}
