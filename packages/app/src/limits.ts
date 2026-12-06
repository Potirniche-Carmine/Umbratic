import type {Limit} from './protocol';

const FIVE_HOURS = 300;
const WEEK = 10080;

/** The limit a CLI's ring shows: the general five-hour one when there is one, else the general weekly one, else the first. */
export function shownLimit(limits: Limit[]): Limit | null {
  const general = limits.filter(limit => !limit.label);
  return general.find(limit => limit.minutes === FIVE_HOURS)
    ?? general.find(limit => limit.minutes === WEEK)
    ?? general[0]
    ?? limits[0]
    ?? null;
}

/** How much of a limit is used at a moment, in percent: a window that has started over since the CLI spoke is unused again. */
export function usedAt(limit: Limit, now: number): number {
  return limit.resetsAt !== null && limit.resetsAt * 1000 <= now ? 0 : Math.max(0, limit.used);
}

/** What a window is called: "5-hour limit", "Weekly limit", "Monthly limit". */
export function limitLabel(minutes: number): string {
  if (minutes === WEEK) return 'Weekly limit';
  if (minutes >= 4 * WEEK) return 'Monthly limit';
  if (minutes % 1440 === 0) return `${minutes / 1440}-day limit`;
  if (minutes % 60 === 0) return `${minutes / 60}-hour limit`;
  return `${minutes}-minute limit`;
}

/** What a limit row shows: the CLI's model-scoped label (such as "Fable weekly limit") or the window's length. */
export function limitTitle(limit: Limit): string {
  return limit.label?.trim() || limitLabel(limit.minutes);
}

/** When a window starts over, as far as the CLI said: "Resets in 2 h 14 min". */
export function resetLabel(limit: Limit, now: number): string | null {
  if (limit.resetsAt === null) return null;
  const minutes = Math.ceil((limit.resetsAt * 1000 - now) / 60000);
  if (minutes <= 0) return 'Has reset';
  if (minutes < 60) return `Resets in ${minutes} min`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `Resets in ${hours} h ${minutes % 60} min`;
  return `Resets in ${Math.floor(hours / 24)} d ${hours % 24} h`;
}

export function percent(used: number): string {
  return `${Math.round(used)}%`;
}
