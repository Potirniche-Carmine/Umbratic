import type {IconName} from './Icon';
import type {Browser, BrowserSettings, BrowserState, ComputerSettings, ProviderId} from './protocol';

export type SettingsSection = 'general' | 'chats' | 'notifications' | 'keyboard' | 'connections' | 'team' | 'dms' | 'tools' | 'approvals' | 'skills' | 'local' | 'remote' | 'updates';

/** The pages of Settings as its sidebar lists them, a gap and a name before each group but the first. */
export const SETTINGS_GROUPS: readonly {name: string | null; pages: readonly {id: SettingsSection; label: string; icon: IconName}[]}[] = [
  {name: null, pages: [
    {id: 'general', label: 'General', icon: 'settings'}, {id: 'chats', label: 'Chats', icon: 'message'},
    {id: 'notifications', label: 'Notifications', icon: 'bell'}, {id: 'keyboard', label: 'Shortcuts', icon: 'keyboard'},
  ]},
  {name: 'Agents', pages: [
    {id: 'connections', label: 'Coding agents', icon: 'plug'}, {id: 'team', label: 'Team', icon: 'users'},
    {id: 'dms', label: 'Direct Messages', icon: 'at'}, {id: 'tools', label: 'Browser & computer', icon: 'globe'},
    {id: 'approvals', label: 'Approvals', icon: 'shieldCheck'},
    {id: 'skills', label: 'Skills', icon: 'bookOpen'}, {id: 'local', label: 'Local models', icon: 'cpu'},
  ]},
  {name: 'Umbratic', pages: [
    {id: 'remote', label: 'Phone & remote', icon: 'phone'}, {id: 'updates', label: 'Updates & about', icon: 'info'},
  ]},
];
const ALL_SECTIONS: readonly SettingsSection[] = SETTINGS_GROUPS.flatMap(group => group.pages.map(page => page.id));
export const sectionLabel = (id: SettingsSection): string => SETTINGS_GROUPS.flatMap(group => group.pages).find(page => page.id === id)!.label;

/** What a search in Settings finds beside the pages: each setting by its name on screen, its page, and other words for it. */
const FINDABLE: readonly {label: string; section: SettingsSection; words?: string}[] = [
  {label: 'Your name', section: 'general', words: 'profile avatar account'},
  {label: 'Theme', section: 'general', words: 'dark light mode appearance color colour'},
  {label: 'Keep computer awake', section: 'general', words: 'sleep screen lid power'},
  {label: 'Launch at login', section: 'general', words: 'startup start boot autostart'},
  {label: 'Send with Enter', section: 'chats', words: 'return new line key'},
  {label: 'Suggest replies', section: 'chats', words: 'suggestion autocomplete tab'},
  {label: 'Dictate with Cohere Transcribe', section: 'chats', words: 'dictation voice microphone mic speech phone'},
  {label: 'Queue messages while the team works', section: 'chats', words: 'steer wait interrupt'},
  {label: 'Archive chats after', section: 'chats', words: 'old clean delete hours'},
  {label: 'Notification sound', section: 'notifications', words: 'mute silent alert'},
  {label: 'Sign in or out', section: 'connections', words: 'login account subscription claude codex antigravity grok opencode install cli connections'},
  {label: 'Usage limits', section: 'connections', words: 'quota plan tokens'},
  {label: 'Plugins and connectors', section: 'connections', words: 'mcp server extension'},
  {label: 'Big jobs', section: 'team', words: 'workers lead tokens video cost save'},
  {label: 'Files to copy for workers', section: 'team', words: 'env worktree ignored local'},
  {label: 'Browser access', section: 'tools', words: 'web playwright chrome chromium edge internet'},
  {label: 'Computer use', section: 'tools', words: 'apps windows control screen'},
  {label: 'Always allowed', section: 'approvals', words: 'permission allow auto approve commands apps ask'},
  {label: 'Models folder', section: 'local', words: 'gguf download llama'},
  {label: 'Pair a device', section: 'remote', words: 'iphone qr tailscale cloudflare relay remote control'},
  {label: 'Check for updates automatically', section: 'updates', words: 'version upgrade'},
  {label: 'Data and logs', section: 'updates', words: 'folder about error log'},
];

/** The settings and pages in `sections` that `query` is in, by name first: every word of it, in the name or in other words for it. */
export function findSettings(query: string, sections: readonly SettingsSection[]): {label: string; section: SettingsSection}[] {
  const asked = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!asked.length) return [];
  const all = [...ALL_SECTIONS.map(section => ({label: sectionLabel(section), section, words: ''})), ...FINDABLE]
    .filter(item => sections.includes(item.section));
  const named = all.filter(item => asked.every(word => item.label.toLowerCase().includes(word)));
  const meant = all.filter(item => !named.includes(item) && asked.every(word => `${item.label} ${item.words ?? ''}`.toLowerCase().includes(word)));
  return [...named, ...meant].map(({label, section}) => ({label, section}));
}

/** Which pages of Settings show: all for this computer (Notifications where the window shows them); for another
 * computer, what is that computer's own, with Phone & remote only when wired (SSH servers). */
export function settingsSections({awayName, hasLocal, hasRemote, hasUpdates, hasNotices}: {
  awayName?: string; hasLocal: boolean; hasRemote: boolean; hasUpdates: boolean; hasNotices: boolean;
}): SettingsSection[] {
  return ALL_SECTIONS.filter(id => {
    if (id === 'notifications') return hasNotices;
    if (!awayName) return true;
    if (id === 'local') return hasLocal;
    if (id === 'remote') return hasRemote;
    if (id === 'updates') return hasUpdates;
    return id !== 'keyboard';
  });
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
 * Browser access for many CLIs at once: what the switch in Settings › Browser & computer turns on or off. On, it is on for the
 * `installed` CLIs only (every CLI when not given); off, it is off for all of them.
 */
export function everyBrowser(on: boolean, installed?: readonly ProviderId[]): Omit<BrowserSettings, 'chosen'> {
  const has = (id: ProviderId) => on && (!installed || installed.includes(id));
  return {claude: has('claude'), codex: has('codex'), antigravity: has('antigravity'), grok: has('grok'), opencode: has('opencode')};
}

/** Whether any of the `installed` CLIs (any CLI when not given) has browser access: then the switch in Settings ›
 * Browser & computer is on and lists them. */
export function anyBrowser(browser: BrowserSettings, installed?: readonly ProviderId[]): boolean {
  return CLIS.some(id => browser[id] && (!installed || installed.includes(id)));
}

/**
 * Computer use for many CLIs at once: what the switch in Settings › Browser & computer turns on or off. On, it is on for the
 * `installed` CLIs only (every CLI when not given); off, it is off for all of them.
 */
export function everyComputer(on: boolean, installed?: readonly ProviderId[]): ComputerSettings {
  const has = (id: ProviderId) => on && (!installed || installed.includes(id));
  return {claude: has('claude'), codex: has('codex'), antigravity: has('antigravity'), grok: has('grok'), opencode: has('opencode')};
}

/** Whether any of the `installed` CLIs (any CLI when not given) has computer use: then the switch in Settings ›
 * Browser & computer is on and lists them. */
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
