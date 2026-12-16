import type {BrowserSettings, ProviderId} from './protocol';

export function parseCopyIgnored(raw: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const part of raw.split(/[,\n]/)) {
    const trimmed = part.trim();
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    out.push(trimmed);
  }
  return out;
}

export function formatCopyIgnored(list: string[]): string {
  return list.join(', ');
}

/**
 * Browser access for many CLIs at once: what the switch in Settings › General turns on or off. On, it is on for the
 * `installed` CLIs only (every CLI when not given); off, it is off for all of them.
 */
export function everyBrowser(on: boolean, installed?: readonly ProviderId[]): BrowserSettings {
  const has = (id: ProviderId) => on && (!installed || installed.includes(id));
  return {claude: has('claude'), codex: has('codex'), antigravity: has('antigravity'), grok: has('grok'), opencode: has('opencode')};
}

/** Whether any of the `installed` CLIs (any CLI when not given) has browser access: then the switch in Settings ›
 * General is on and lists them. */
export function anyBrowser(browser: BrowserSettings, installed?: readonly ProviderId[]): boolean {
  return (Object.keys(browser) as ProviderId[]).some(id => browser[id] && (!installed || installed.includes(id)));
}
