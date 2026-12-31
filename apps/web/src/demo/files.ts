// Sample disk tree and file contents shown by the demo's folder browser and file viewer.
import type {FileView, Found} from '../../../../packages/app/src/protocol';
import {baseName, rank} from '../../../../packages/app/src/lookup';

export const HOME = '/Users/you';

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
const PLACES: Record<string, {code: string; tests: string}> = {
  storefront: {code: 'src/layout/Header.tsx', tests: 'tests/header.test.ts'},
  'trail-app': {code: 'app/screens/TrailScreen.tsx', tests: 'tests/trail-screen.test.ts'},
  'invoice-api': {code: 'src/invoices.rs', tests: 'tests/invoices.rs'},
};
export const place = (folder: string) => PLACES[folder] ?? {code: 'src/index.ts', tests: 'tests/index.test.ts'};

/** What the file viewer shows for a file a chat names, by folder and path. Any other file gets a line saying it is a sample. */
export const FILES: Record<string, Record<string, string> | undefined> = {
  storefront: {
    'README.md': `# Storefront

The shop: product pages, cart and checkout, on a small Node server with SQLite.

\`\`\`sh
npm install
npm run dev     # http://localhost:3000
npm test
\`\`\`
`,
    'src/checkout/DiscountField.tsx': `import {useState} from 'react';
import {formatPrice} from '../money';

type Props = {total: number; onApplied: (percentOff: number) => void};

export function DiscountField({total, onApplied}: Props) {
  const [code, setCode] = useState('');
  const [percentOff, setPercentOff] = useState<number | null>(null);
  const [failed, setFailed] = useState(false);

  async function apply() {
    const response = await fetch('/api/discounts/check', {method: 'POST', body: JSON.stringify({code})});
    const result: {valid: boolean; percentOff: number} = await response.json();
    setFailed(!result.valid);
    setPercentOff(result.valid ? result.percentOff : null);
    if (result.valid) onApplied(result.percentOff);
  }

  return (
    <div className="discount">
      <input value={code} onChange={event => setCode(event.target.value)} placeholder="Discount code" />
      <button onClick={apply} disabled={!code.trim()}>Apply</button>
      {failed && <p className="discount-error">That code didn't work.</p>}
      {percentOff !== null && <p>New total: {formatPrice(total * (1 - percentOff / 100))}</p>}
    </div>
  );
}
`,
    'src/server/discounts.ts': `import {db} from './db';

export type Discount = {code: string; percentOff: number; expiresAt: string | null; usesLeft: number | null};

export function findDiscount(code: string): Discount | null {
  const row = db.prepare('select * from discounts where code = ? collate nocase').get(code.trim()) as Discount | undefined;
  if (!row) return null;
  if (row.expiresAt && new Date(row.expiresAt) < new Date()) return null;
  if (row.usesLeft !== null && row.usesLeft <= 0) return null;
  return row;
}

export function checkDiscount(body: {code: string}) {
  const discount = findDiscount(body.code);
  return {valid: !!discount, percentOff: discount?.percentOff ?? 0};
}
`,
    'src/server/payments/webhook.ts': `import {db} from '../db';
import {sendEmail} from '../email';
import {renderReceipt} from '../../../emails/receipt';

export async function onPaymentEvent(event: {type: string; orderId: string}) {
  if (event.type !== 'payment.succeeded') return;
  const order = db.prepare('select * from orders where id = ?').get(event.orderId) as Order;
  db.prepare("update orders set status = 'paid' where id = ?").run(order.id);
  if (order.receiptSentAt) return;
  await sendEmail(order.email, \`Your receipt for order \${order.number}\`, renderReceipt(order));
  db.prepare("update orders set receipt_sent_at = datetime('now') where id = ?").run(order.id);
}
`,
    'emails/receipt.tsx': `import {formatPrice} from '../src/money';

export function renderReceipt(order: Order): string {
  const items = order.items.map(item =>
    \`<tr><td>\${item.name} × \${item.quantity}</td><td align="right">\${formatPrice(item.price * item.quantity)}</td></tr>\`).join('');
  return \`
    <img src="https://shop.example/logo.png" alt="Storefront" width="120">
    <h1>Thanks for your order</h1>
    <p>Order \${order.number}</p>
    <table width="100%">\${items}</table>
    \${order.discount ? \`<p>Discount: −\${formatPrice(order.discount)}</p>\` : ''}
    <p><strong>Total: \${formatPrice(order.total)}</strong></p>\`;
}
`,
    'db/migrations/0013_receipt_sent_at.sql': `-- When the receipt went out, so a repeated payment event does not send it twice.
alter table orders add column receipt_sent_at text;
`,
    'src/cart/total.ts': `export type Line = {productId: string; name: string; price: number; quantity: number};

export function addItem(lines: Line[], item: Omit<Line, 'quantity'>): Line[] {
  const existing = lines.find(line => line.productId === item.productId);
  if (existing) return lines.map(line => (line === existing ? {...line, quantity: line.quantity + 1} : line));
  return [...lines, {...item, quantity: 1}];
}

export function cartTotal(lines: Line[]): number {
  return lines.reduce((sum, line) => sum + line.price * line.quantity, 0);
}
`,
    'tests/cart-total.test.ts': `import {describe, expect, it} from 'vitest';
import {addItem, cartTotal} from '../src/cart/total';

const mug = {productId: 'mug', name: 'Mug', price: 20};

describe('cart total', () => {
  it('counts a product added twice once per add', () => {
    const lines = addItem(addItem([], mug), mug);
    expect(lines).toHaveLength(1);
    expect(cartTotal(lines)).toBe(40);
  });
});
`,
    'src/search/SearchBox.tsx': `import {useEffect, useState} from 'react';

export function SearchBox() {
  const [query, setQuery] = useState('');
  const [results, setResults] = useState<Product[]>([]);
  useEffect(() => {
    if (query.trim().length < 2) { setResults([]); return; }
    const timer = setTimeout(async () => {
      const response = await fetch(\`/api/search?q=\${encodeURIComponent(query)}\`);
      setResults(await response.json());
    }, 150);
    return () => clearTimeout(timer);
  }, [query]);
  return <Search query={query} onQuery={setQuery} results={results} />;
}
`,
    'src/search/index.ts': `import {db} from '../server/db';

export function search(query: string) {
  const terms = query.trim().split(/\\s+/).map(term => \`"\${term.replace(/"/g, '')}"*\`).join(' ');
  return db.prepare(\`
    select products.id, products.name, products.price, products.photo
    from products_fts join products on products.id = products_fts.rowid
    where products_fts match ? order by rank limit 20\`).all(terms);
}
`,
    'db/migrations/0014_products_fts.sql': `create virtual table products_fts using fts5(name, tags, description, content = products, content_rowid = id);
insert into products_fts(products_fts) values ('rebuild');

create trigger products_ai after insert on products begin
  insert into products_fts(rowid, name, tags, description) values (new.id, new.name, new.tags, new.description);
end;
`,
  },
  'trail-app': {
    'README.md': '# Trail\n\nA hiking app: find a trail, follow it, and keep its map for when there is no signal.\n',
    'app/maps/offline.ts': `import * as FileSystem from './files';

export async function saveTrail(trail: Trail) {
  const tiles = tilesFor(trail.bounds, {minZoom: 12, maxZoom: 16});
  for (const tile of tiles) await FileSystem.save(\`tiles/\${tile.z}/\${tile.x}/\${tile.y}.png\`, await fetchTile(tile));
}
`,
    'app/onboarding/Welcome.tsx': `import {Pager} from '../ui/Pager';

export function Welcome({onDone}: {onDone: () => void}) {
  return (
    <Pager onDone={onDone}>
      <Page title="Find a trail" image="find" />
      <Page title="Follow it, step by step" image="follow" />
      <Page title="No signal? Your map still works" image="offline" />
    </Pager>
  );
}
`,
  },
};

export function readSampleFile(folder: string | null, path: string): FileView {
  const root = folder ? `${folder}/` : '';
  const relativePath = path.startsWith(root) ? path.slice(root.length) : path.replace(/^\.?\//, '');
  const dir = FILES[folder?.split('/').pop() ?? ''];
  const content = (dir ? dir[relativePath] : undefined)
    ?? `// ${relativePath}\n//\n// The demo's folders are samples: this file is only named in the chat.\n`;
  return {
    path: `${root}${relativePath}`,
    relativePath,
    name: relativePath.split('/').pop() ?? relativePath,
    content,
    lines: content.split('\n').length - 1,
    truncated: false,
    binary: false,
    size: content.length,
  };
}

function entriesIn(folder: string, primary: boolean, kind?: 'file' | 'folder'): Found[] {
  const name = folder.split('/').pop() ?? '';
  const disk = DISK[folder] ?? [];
  const files = new Set([...Object.keys(FILES[name] ?? {}), place(name).code, place(name).tests, ...disk.filter(entry => !entry.endsWith('/'))]);
  const folders = new Set(disk.filter(entry => entry.endsWith('/')).map(entry => entry.slice(0, -1)));
  for (const file of files) {
    for (let cut = file.lastIndexOf('/'); cut > 0; cut = file.lastIndexOf('/', cut - 1)) folders.add(file.slice(0, cut));
  }
  const out: Found[] = [];
  if (!kind || kind === 'file') {
    for (const file of files) out.push(primary ? {path: file, folder: false} : {path: `${folder}/${file}`, folder: false, root: name});
  }
  if (!kind || kind === 'folder') {
    for (const dir of folders) out.push(primary ? {path: dir, folder: true} : {path: `${folder}/${dir}`, folder: true, root: name});
  }
  return out;
}

/** The demo folder's files and folders that `query` names: those its chats name and those at its top. */
export function findSampleFiles(folder: string | null, extraFolders: string[], opts: {query: string; most: number; kind?: 'file' | 'folder'}): Found[] {
  const trimmed = opts.query.trim();
  if (!trimmed && !opts.kind) return [];
  const roots = [
    ...(folder ? [{folder, primary: true}] : []),
    ...extraFolders.filter(extra => extra !== folder).map(extra => ({folder: extra, primary: false})),
  ];
  const listed: Found[] = [];
  for (const root of roots) listed.push(...entriesIn(root.folder, root.primary, opts.kind));
  if (!trimmed) {
    if (opts.kind === 'folder') listed.sort((a, b) => (a.path.split('/').length - b.path.split('/').length) || a.path.localeCompare(b.path));
    return listed.slice(0, opts.most);
  }
  return rank(trimmed, listed, item => ({name: baseName(item).replace(/\/$/, ''), more: [item.path]})).slice(0, opts.most);
}
