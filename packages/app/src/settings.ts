import type {BrowserSettings} from './protocol';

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

/** Browser access for every CLI at once: what the switch in Settings › General turns on or off. */
export function everyBrowser(on: boolean): BrowserSettings {
  return {claude: on, codex: on, antigravity: on, grok: on, opencode: on};
}

/** Whether any CLI has browser access: then the switch in Settings › General is on and lists them. */
export function anyBrowser(browser: BrowserSettings): boolean {
  return Object.values(browser).some(Boolean);
}
