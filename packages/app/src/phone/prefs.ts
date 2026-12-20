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

const THEMES: Theme[] = ['system', 'light', 'dark'];

/** The settings as they were kept: what is missing or cannot be read has its default. */
export function parsePrefs(text: string | null | undefined): PhonePrefs {
  let kept: unknown = null;
  try { kept = text ? JSON.parse(text) : null; } catch { kept = null; }
  const object = kept && typeof kept === 'object' ? kept as Partial<Record<keyof PhonePrefs, unknown>> : {};
  const theme = THEMES.includes(object.theme as Theme) ? object.theme as Theme : DEFAULT_PREFS.theme;
  const said = object.notices && typeof object.notices === 'object' ? object.notices as Record<string, unknown> : {};
  const notices = {...DEFAULT_PREFS.notices};
  for (const key of Object.keys(notices) as (keyof PhoneNotices)[]) {
    if (typeof said[key] === 'boolean') notices[key] = said[key] as boolean;
  }
  return {theme, notices};
}
