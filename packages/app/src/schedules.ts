import type {Automation, Message, Schedule, Seat} from './protocol';

/** The days a weekly schedule names, Monday first, as the engine keeps them. */
export const DAYS = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'] as const;
/** Their letters on the editor's toggles. */
export const DAY_LETTERS = ['M', 'T', 'W', 'T', 'F', 'S', 'S'];
const PLURAL = ['Mondays', 'Tuesdays', 'Wednesdays', 'Thursdays', 'Fridays', 'Saturdays', 'Sundays'];
const SHORT = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
const DAY = 24 * 60 * 60 * 1000;

/** "9:00 AM" from hours and minutes. */
function clock(hours: number, minutes: number): string {
  return `${hours % 12 || 12}:${String(minutes).padStart(2, '0')} ${hours < 12 ? 'AM' : 'PM'}`;
}

function parseClock(time: string): [number, number] | null {
  const [hours = NaN, minutes = NaN] = time.split(':').map(Number);
  return Number.isFinite(hours) && Number.isFinite(minutes) ? [hours, minutes] : null;
}

/** A schedule's "09:00" as a clock says it, "9:00 AM". */
export function timeWords(time: string): string {
  const hm = parseClock(time);
  return hm ? clock(hm[0], hm[1]) : time;
}

/** "Dec 19". */
function dateWords(at: Date): string {
  return `${MONTHS[at.getMonth()]} ${at.getDate()}`;
}

/** "7:00 and 8:00 AM" when both are in the same half of the day, "11:30 AM and 1:00 PM" otherwise. */
function clockRange(h1: number, m1: number, h2: number, m2: number): string {
  const p1 = h1 < 12 ? 'AM' : 'PM';
  const p2 = h2 < 12 ? 'AM' : 'PM';
  const left = `${h1 % 12 || 12}:${String(m1).padStart(2, '0')}`;
  return p1 === p2 ? `${left} and ${clock(h2, m2)}` : `${left} ${p1} and ${clock(h2, m2)}`;
}

/** "at 9:00 AM", or "between 7:00 and 8:00 AM" when `until` is set. */
function whenWords(time: string, until?: string): string {
  if (!until || until === time) return `at ${timeWords(time)}`;
  const a = parseClock(time), b = parseClock(until);
  return a && b ? `between ${clockRange(a[0], a[1], b[0], b[1])}` : `between ${timeWords(time)} and ${timeWords(until)}`;
}

/** One hour after a "09:00" or typed time, as "10:00 AM". */
export function nextHourWords(text: string): string {
  const parsed = readTime(text);
  const hm = parsed ? parseClock(parsed) : null;
  return hm ? clock((hm[0] + 1) % 24, hm[1]) : '10:00 AM';
}

/** A schedule in words: "Fridays at 9:00 AM", "Every day between 7:00 and 8:00 AM", "Every 2 hours", "Once, Dec 19 between 3:00 and 4:00 PM". */
export function scheduleWords(schedule: Schedule): string {
  switch (schedule.kind) {
    case 'once': {
      const at = new Date(schedule.at);
      if (schedule.until !== undefined && schedule.until > schedule.at) {
        const end = new Date(schedule.until);
        return `Once, ${dateWords(at)} between ${clockRange(at.getHours(), at.getMinutes(), end.getHours(), end.getMinutes())}`;
      }
      return `Once, ${dateWords(at)} at ${clock(at.getHours(), at.getMinutes())}`;
    }
    case 'daily': return `Every day ${whenWords(schedule.time, schedule.until)}`;
    case 'weekly': {
      const picked = DAYS.map((day, index) => (schedule.days.includes(day) ? index : -1)).filter(index => index >= 0);
      const key = picked.join();
      const names = picked.map(day => PLURAL.at(day) ?? '');
      const named = key === '0,1,2,3,4' ? 'Weekdays' : key === '5,6' ? 'Weekends' : key === '0,1,2,3,4,5,6' ? 'Every day'
        : names.length > 1 ? `${names.slice(0, -1).join(', ')} and ${names.at(-1)}`
        : names.at(0) ?? 'Never';
      return `${named} ${whenWords(schedule.time, schedule.until)}`;
    }
    case 'every':
      if (schedule.minutes % 60) return `Every ${schedule.minutes} minutes`;
      return schedule.minutes === 60 ? 'Every hour' : `Every ${schedule.minutes / 60} hours`;
  }
}

/** When a card says an automation runs next: "Next: Fri 9:00 AM", "Next: Today 3:00 PM", "Next: Jan 8 9:00 AM" a week
 * or more ahead, and "Paused" while it is. */
export function nextRunWords(automation: Pick<Automation, 'nextRun' | 'paused'>, now = Date.now()): string {
  if (automation.paused) return 'Paused';
  const at = new Date(automation.nextRun);
  const today = new Date(now);
  today.setHours(0, 0, 0, 0);
  const ahead = Math.floor((at.getTime() - today.getTime()) / DAY);
  const day = ahead <= 0 ? 'Today' : ahead < 7 ? SHORT[at.getDay()] : dateWords(at);
  return `Next: ${day} ${clock(at.getHours(), at.getMinutes())}`;
}

/** What an automation's run in the chat says: its message's body. */
export type AutomationRun = {id: string; title: string; prompt: string; skills: string[]; model?: Seat | null};

function parseJsonObject(text: string): Partial<AutomationRun> | null {
  try {
    const raw: unknown = JSON.parse(text);
    return raw ?? {};
  } catch {
    return null;
  }
}

/** An `automation` message's run, or null for any other message. */
export function automationRun(message: Pick<Message, 'kind' | 'body'>): AutomationRun | null {
  if (message.kind !== 'automation') return null;
  const run = parseJsonObject(message.body);
  if (!run) return {id: '', title: 'Automation', prompt: message.body, skills: []};
  return {id: run.id ?? '', title: run.title?.length ? run.title : 'Automation', prompt: run.prompt ?? '', skills: run.skills ?? [], model: run.model ?? null};
}

/** How one queued message appears in the composer's queue bar: automations show their title read-only, while a
 * person's message shows its first line (or image count) and can be pulled back into the composer to edit. */
export function queuedMessagePreview(
  id: string,
  message: Pick<Message, 'kind' | 'body' | 'images'> | undefined,
): {id: string; preview: string; readOnly?: boolean} {
  if (!message) return {id, preview: ''};
  if (message.kind === 'automation') {
    const run = automationRun(message);
    return {id, preview: run?.title.length ? run.title : 'Automation', readOnly: true};
  }
  const line = message.body.replace(/\s+/g, ' ').trim();
  if (line) return {id, preview: line};
  const count = message.images?.length ?? 0;
  return {id, preview: count === 1 ? 'Image' : count > 1 ? `${count} images` : ''};
}

/** The automation a `scheduled` line says the lead made, by id and title, or null for any other message. */
export function scheduledBy(message: Pick<Message, 'kind' | 'body'>): {id: string; title: string} | null {
  if (message.kind !== 'scheduled') return null;
  const made = parseJsonObject(message.body);
  return {id: made?.id ?? '', title: made?.title?.length ? made.title : 'Automation'};
}

/** The quiet line in the chat when the lead made an automation: "Scheduled Weekly update · Fridays at 7:00 PM", or
 * only its title once it is gone. */
export function scheduledLine(title: string, automation: Automation | undefined): string {
  return automation ? `Scheduled ${automation.title} · ${scheduleWords(automation.schedule)}` : `Scheduled ${title}`;
}

/** The kinds of schedule the editors offer, in order. */
export const SCHEDULE_KINDS: {id: Schedule['kind']; label: string}[] = [
  {id: 'once', label: 'Once'}, {id: 'daily', label: 'Daily'}, {id: 'weekly', label: 'Weekly'}, {id: 'every', label: 'Every N hours'},
];

/** What the editor's schedule picker holds, as typed. */
export type ScheduleForm = {
  kind: Schedule['kind'];
  /** "9:00 AM". */
  time: string;
  /** True when the schedule draws a random time between `time` and `until`. */
  window: boolean;
  /** "10:00 AM": the end of the window when `window` is true. */
  until: string;
  days: string[];
  /** "Dec 19", "2026-12-19" or "12/19": a one-time run's day. */
  date: string;
  hours: string;
};

/** The picker as it starts for a schedule. */
export function scheduleForm(schedule: Schedule, now = Date.now()): ScheduleForm {
  const base: ScheduleForm = {kind: schedule.kind, time: '9:00 AM', window: false, until: '10:00 AM', days: ['fri'], date: dateWords(new Date(now + DAY)), hours: '2'};
  switch (schedule.kind) {
    case 'once': {
      const at = new Date(schedule.at);
      const until = schedule.until !== undefined && schedule.until > schedule.at ? schedule.until : null;
      const end = new Date(until ?? schedule.at + 60 * 60 * 1000);
      return {...base, date: dateWords(at), time: clock(at.getHours(), at.getMinutes()), window: until !== null, until: clock(end.getHours(), end.getMinutes())};
    }
    case 'daily':
    case 'weekly': {
      const until = schedule.until && schedule.until !== schedule.time ? schedule.until : null;
      return {
        ...base,
        ...(schedule.kind === 'weekly' ? {days: schedule.days} : null),
        time: timeWords(schedule.time),
        window: until !== null,
        until: until ? timeWords(until) : nextHourWords(schedule.time),
      };
    }
    case 'every': return {...base, hours: String(Math.round((schedule.minutes / 60) * 100) / 100)};
  }
}

/** The picker's days with `day` switched on or off. */
export function withDay(form: ScheduleForm, day: string): Partial<ScheduleForm> {
  return {days: form.days.includes(day) ? form.days.filter(each => each !== day) : [...form.days, day]};
}

/** The picker switched between an exact time and a window, which starts an hour long unless it has an end of its own. */
export function withWindow(form: ScheduleForm): Partial<ScheduleForm> {
  if (form.window) return {window: false};
  const start = readTime(form.time), end = readTime(form.until);
  return {window: true, until: !end || end === start ? nextHourWords(form.time) : form.until};
}

/** A typed time of day as the engine keeps it, "09:00": "9:00 AM", "9am", "17:30" and "5:30 pm" all read. */
export function readTime(text: string): string | null {
  const match = /^\s*(\d{1,2})(?::(\d{2}))?\s*([ap])?\.?\s*m?\.?\s*$/i.exec(text);
  if (!match) return null;
  let hours = Number(match.at(1));
  const rawMinutes = match.at(2);
  const minutes = Number(rawMinutes ?? 0);
  const half = match.at(3)?.toLowerCase();
  if (minutes > 59 || (half ? hours < 1 || hours > 12 : hours > 23) || (!half && rawMinutes === undefined)) return null;
  if (half) hours = (hours % 12) + (half === 'p' ? 12 : 0);
  return `${String(hours).padStart(2, '0')}:${String(minutes).padStart(2, '0')}`;
}

/** A typed day, "Dec 19", "December 19", "12/19" or "2026-12-19", as the next such date from `now` on. */
function readDate(text: string, now: number): {year: number; month: number; day: number} | null {
  const value = text.trim();
  let year: number | null, month: number, day: number;
  const iso = /^(\d{4})-(\d{1,2})-(\d{1,2})$/.exec(value);
  const slashed = /^(\d{1,2})\/(\d{1,2})(?:\/(\d{4}))?$/.exec(value);
  const named = /^([a-z]{3})[a-z]*\.?\s+(\d{1,2})(?:,?\s+(\d{4}))?$/i.exec(value);
  if (iso) [year, month, day] = [Number(iso[1]), Number(iso[2]) - 1, Number(iso[3])];
  else if (slashed) [month, day, year] = [Number(slashed[1]) - 1, Number(slashed[2]), slashed[3] ? Number(slashed[3]) : null];
  else if (named) {
    const mon = named.at(1)?.toLowerCase();
    month = MONTHS.findIndex(name => name.toLowerCase() === mon);
    [day, year] = [Number(named[2]), named[3] ? Number(named[3]) : null];
  } else return null;
  if (month < 0 || month > 11 || day < 1 || day > 31) return null;
  if (year === null) {
    const today = new Date(now);
    year = today.getFullYear();
    if (new Date(year, month, day, 23, 59).getTime() < now) year += 1;
  }
  return {year, month, day};
}

/** The schedule the picker says, or what is wrong with it. */
export function formSchedule(form: ScheduleForm, now = Date.now()): Schedule | string {
  if (form.kind === 'every') {
    const hours = Number(form.hours);
    if (!Number.isFinite(hours) || hours < 1) return 'Run it every hour at the most often.';
    return {kind: 'every', minutes: Math.round(hours * 60)};
  }
  const time = readTime(form.time);
  if (!time) return 'Write the time as 9:00 AM.';
  let until: string | undefined;
  if (form.window) {
    const end = readTime(form.until);
    if (!end) return 'Write the time as 9:00 AM.';
    if (end !== time) until = end;
  }
  if (form.kind === 'daily') return until ? {kind: 'daily', time, until} : {kind: 'daily', time};
  if (form.kind === 'weekly') {
    const days = DAYS.filter(day => form.days.includes(day));
    if (!days.length) return 'Pick at least one day.';
    return until ? {kind: 'weekly', days: [...days], time, until} : {kind: 'weekly', days: [...days], time};
  }
  const date = readDate(form.date, now);
  if (!date) return 'Write the day as Dec 19.';
  const [hours, minutes] = time.split(':').map(Number);
  const at = new Date(date.year, date.month, date.day, hours, minutes).getTime();
  if (until) {
    const [endHours, endMinutes] = until.split(':').map(Number);
    let end = new Date(date.year, date.month, date.day, endHours, endMinutes).getTime();
    if (end <= at) end = new Date(date.year, date.month, date.day + 1, endHours, endMinutes).getTime();
    return end > now ? {kind: 'once', at, until: end} : 'That time has passed.';
  }
  return at > now ? {kind: 'once', at} : 'That time has passed.';
}

/** The Board's automations, put in order: the soonest first, the paused ones after. */
export function byNextRun(automations: Automation[]): Automation[] {
  return [...automations].sort((a, b) => Number(a.paused) - Number(b.paused) || a.nextRun - b.nextRun || a.createdAt - b.createdAt);
}

/** What deleting `automation` does: it no longer runs, and the skills no other automation follows go with it. */
export function deletingWords(automation: Automation, automations: Automation[], saved: {name: string}[] = []): string {
  const own = automation.skills.filter(skill => saved.some(item => item.name === skill)
    && !automations.some(other => other.id !== automation.id && other.skills.includes(skill)));
  if (!own.length) return 'It will no longer run.';
  return `It will no longer run. ${own.length > 1 ? 'Its skills' : 'Its skill'} ${own.join(', ')} will be deleted too.`;
}
