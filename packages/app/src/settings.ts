import type {Browser, BrowserSettings, BrowserState, ComputerSettings, ProviderId} from './protocol';

export type SettingsSection = 'general' | 'dms' | 'skills' | 'connections' | 'local' | 'remote' | 'keyboard' | 'updates' | 'about';

const ALL_SECTIONS: readonly SettingsSection[] = ['general', 'dms', 'skills', 'connections', 'local', 'remote', 'keyboard', 'updates', 'about'];

/** Which Settings sections show: all for this computer; for another computer, Remote only when wired (SSH servers). */
export function settingsSections({awayName, hasLocal, hasRemote, hasUpdates}: {
  awayName?: string; hasLocal: boolean; hasRemote: boolean; hasUpdates: boolean;
}): SettingsSection[] {
  if (!awayName) return [...ALL_SECTIONS];
  return ALL_SECTIONS.filter(id =>
    id === 'general' ||
    id === 'dms' ||
    id === 'skills' ||
    id === 'connections' ||
    (id === 'local' && hasLocal) ||
    (id === 'remote' && hasRemote) ||
    (id === 'updates' && hasUpdates),
  );
}

const CLIS: ProviderId[] = ['claude', 'codex', 'antigravity', 'grok', 'opencode'];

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
export function everyBrowser(on: boolean, installed?: readonly ProviderId[]): Omit<BrowserSettings, 'chosen'> {
  const has = (id: ProviderId) => on && (!installed || installed.includes(id));
  return {claude: has('claude'), codex: has('codex'), antigravity: has('antigravity'), grok: has('grok'), opencode: has('opencode')};
}

/** Whether any of the `installed` CLIs (any CLI when not given) has browser access: then the switch in Settings ›
 * General is on and lists them. */
export function anyBrowser(browser: BrowserSettings, installed?: readonly ProviderId[]): boolean {
  return CLIS.some(id => browser[id] && (!installed || installed.includes(id)));
}

/**
 * Computer use for many CLIs at once: what the switch in Settings › General turns on or off. On, it is on for the
 * `installed` CLIs only (every CLI when not given); off, it is off for all of them.
 */
export function everyComputer(on: boolean, installed?: readonly ProviderId[]): ComputerSettings {
  const has = (id: ProviderId) => on && (!installed || installed.includes(id));
  return {claude: has('claude'), codex: has('codex'), antigravity: has('antigravity'), grok: has('grok'), opencode: has('opencode')};
}

/** Whether any of the `installed` CLIs (any CLI when not given) has computer use: then the switch in Settings ›
 * General is on and lists them. */
export function anyComputer(computer: ComputerSettings, installed?: readonly ProviderId[]): boolean {
  return CLIS.some(id => computer[id] && (!installed || installed.includes(id)));
}

/** Each browser by the name it has on screen. */
export const BROWSER_NAMES: Record<Browser, string> = {chromium: 'Chromium', chrome: 'Google Chrome', edge: 'Microsoft Edge'};

/** What the Browser picker offers: Chromium always, which is downloaded when it is not, and Google Chrome and
 * Microsoft Edge where they are installed. */
export function browserChoices(state: BrowserState): {id: Browser; label: string}[] {
  return (['chromium', 'chrome', 'edge'] as Browser[])
    .filter(id => id === 'chromium' || state.installed.includes(id))
    .map(id => ({id, label: BROWSER_NAMES[id]}));
}

/** What the Browser row in Settings shows at its right: Chromium's download when Chromium is in effect and not
 * downloaded (`offer`, or how far it has come), and the choice of browser, or with only one, that browser's name,
 * as a choice of one offers nothing. */
export function browserRow(state: BrowserState): {download: 'offer' | number | null; choices: {id: Browser; label: string}[]; only: string | null} {
  const choices = browserChoices(state);
  const download = state.current === 'chromium' && !state.downloaded ? state.download.progress ?? 'offer' : null;
  return {download, choices, only: choices.length === 1 ? choices[0].label : null};
}

/** Whether `next` Browser access, from `before`, has to download Chromium first: it turns access on for a CLI or
 * chooses Chromium, and Chromium is then the browser in effect, not downloaded, and not downloading. */
export function needsDownload(before: BrowserSettings, next: BrowserSettings, state: BrowserState): boolean {
  const browser = next.chosen !== before.chosen && next.chosen ? next.chosen : state.current;
  const asked = CLIS.some(id => next[id] && !before[id]) || (next.chosen !== before.chosen && anyBrowser(next));
  return asked && browser === 'chromium' && !state.downloaded && state.download.progress === null;
}
