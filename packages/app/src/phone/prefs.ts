/**
 * The phone's own settings, kept on the phone (`keptPrefs` in `native.ts`) and the same for every computer it is
 * paired with: which notifications it shows, and its appearance.
 */
import type {NoticeKind} from '../notify';
import type {Theme} from '../protocol';

export type PhoneNotices = Record<NoticeKind, boolean> & {sound: boolean};
export type PhonePrefs = {theme: Theme; notices: PhoneNotices};

export const DEFAULT_PREFS: PhonePrefs = {
  theme: 'system',
  notices: {questions: true, tasks: true, replies: true, automations: true, sound: true},
};

const THEMES: readonly Theme[] = ['system', 'light', 'dark'];
const NOTICE_KEYS: readonly (keyof PhoneNotices)[] = ['questions', 'tasks', 'replies', 'automations', 'sound'];
const isRec = (v: unknown): v is Record<string, unknown> => Boolean(v) && typeof v === 'object';

/** The settings as they were kept: what is missing or cannot be read has its default. */
export function parsePrefs(text: string | null | undefined): PhonePrefs {
  let kept: unknown;
  try { kept = text ? JSON.parse(text) : null; } catch { kept = null; }
  const obj = isRec(kept) ? kept : null;
  const theme = THEMES.find(t => t === obj?.theme) ?? DEFAULT_PREFS.theme;
  const said = isRec(obj?.notices) ? obj.notices : null;
  const notices = {...DEFAULT_PREFS.notices};
  for (const key of NOTICE_KEYS) {
    const val = said?.[key];
    if (typeof val === 'boolean') notices[key] = val;
  }
  return {theme, notices};
}
