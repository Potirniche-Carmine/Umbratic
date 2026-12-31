// What `@` offers over the message box, and fuzzy scoring matching the engine's `finder.rs`.
import type {Connector, Found, Skill} from './protocol';
import type {Mention} from './team';

const SEPARATOR = /[\s/\\_\-.:@#]/;
const UPPER = /\p{Lu}/u;
const LOWER = /\p{Ll}/u;

/** Whether a word starts at `at`: after a separator, or an upper-case letter after a lower-case one. */
function startsWord(text: string, at: number): boolean {
  const before = text.slice(at - 1, at);
  const cur = text.slice(at, at + 1);
  return SEPARATOR.test(before) || (LOWER.test(before) && UPPER.test(cur));
}

function matchFrom(hay: string, text: string, needle: string, start: number): number | null {
  let total = -Math.min(start, 5);
  let last = -1;
  let next = 0;
  for (let at = start; at < hay.length && next < needle.length; at++) {
    if (hay.slice(at, at + 1) !== needle.slice(next, next + 1)) continue;
    total += 2;
    if (at === 0) total += 20;
    else if (startsWord(text, at)) total += 12;
    if (last >= 0) total += last + 1 === at ? 20 : -2 * Math.min(at - last - 1, 3);
    last = at;
    next++;
  }
  if (next < needle.length) return null;
  return needle.length === hay.length ? total + 30 : total;
}

/**
 * How well `query` matches `text` as its letters in order, or null when it does not. Each letter counts, more at the
 * start of a word and after the letter before it, less after a gap: a prefix beats a word start, which beats letters
 * scattered through the text. The same as `score` in the engine's `finder.rs`.
 */
export function score(query: string, text: string, preLowerNeedle?: string): number | null {
  const needle = preLowerNeedle ?? query.toLowerCase();
  const lower = text.toLowerCase();
  // A letter that lowercases to more than one would move the others: such a text is matched as written.
  const hay = lower.length === text.length ? lower : text;
  if (!needle || needle.length > hay.length) return null;
  let best: number | null = null;
  for (let start = 0; start <= hay.length - needle.length; start++) {
    if (hay.slice(start, start + 1) !== needle.slice(0, 1)) continue;
    const val = matchFrom(hay, text, needle, start);
    if (val === null) break;
    if (best === null || val > best) best = val;
  }
  return best;
}

/** What an item is matched by: its name, and words that say more of it (a description, where it comes from). */
type Named = {name: string; more?: (string | null | undefined)[]};

function scoreMore(more: string, needle: string): number | null {
  const lower = more.toLowerCase();
  for (let at = lower.indexOf(needle); at >= 0; at = lower.indexOf(needle, at + 1)) {
    if (at === 0 || startsWord(more, at)) return 10 - Math.min(at, 5) / 5;
  }
  return null;
}

/** How well `query` names an item: by its name above all; the rest counts only where a word of it starts with the query,
 * and never as much as the name. */
function scoreNamed(query: string, needle: string, named: Named): number | null {
  const byName = score(query, named.name, needle);
  if (byName !== null) return byName + 100;
  let best: number | null = null;
  for (const more of named.more ?? []) {
    if (!more) continue;
    const value = scoreMore(more, needle);
    if (value !== null && (best === null || value > best)) best = value;
  }
  return best;
}

/** The items `query` names, best first; as good ones keep their order. No query: all of them, in their order. */
export function rank<T>(query: string, items: readonly T[], named: (item: T) => Named): T[] {
  if (!query) return [...items];
  const needle = query.toLowerCase();
  const scored: {item: T; value: number; index: number}[] = [];
  for (const [index, item] of items.entries()) {
    const value = scoreNamed(query, needle, named(item));
    if (value !== null) scored.push({item, value, index});
  }
  scored.sort((a, b) => b.value - a.value || a.index - b.index);
  return scored.map(entry => entry.item);
}

/** A kind the `@` menu can narrow to. Goal and commands sit with Skills. */
export type MentionKind = 'file' | 'folder' | 'skill' | 'subagent' | 'connector';

export const KIND_LABELS: Record<MentionKind, string> = {
  file: 'Files', folder: 'Folders', skill: 'Skills', subagent: 'Subagents', connector: 'Connectors',
};

/** One row `@` offers. */
export type Offer =
  | {kind: 'category'; key: string; target: MentionKind; label: string}
  | {kind: 'subagent'; key: string; mention: Mention}
  | {kind: 'goal'; key: string; command: string}
  | {kind: 'file'; key: string; found: Found}
  | {kind: 'skill'; key: string; skill: Skill}
  | {kind: 'command'; key: string; skill: Skill}
  | {kind: 'connector'; key: string; connector: Connector};

export type Section = 'category' | 'subagent' | 'file' | 'skill' | 'command' | 'connector';

/** The sections in the order they come, with their titles. */
export const SECTIONS: {section: Section; title: string}[] = [
  {section: 'subagent', title: 'Subagents'}, {section: 'category', title: ''}, {section: 'file', title: 'Files'},
  {section: 'skill', title: 'Skills'}, {section: 'command', title: 'Commands'}, {section: 'connector', title: 'Connectors'},
];

/** The section an offer is listed in: the goal command with the other commands. */
export const sectionOf = (offer: Offer): Section => (offer.kind === 'goal' ? 'command' : offer.kind);

/** How many of each a section shows: fewer while nothing is typed. */
const MOST: Record<Exclude<Section, 'category'>, number> = {subagent: 5, file: 8, skill: 6, command: 5, connector: 4};
const MOST_KIND = 12;
const slug = (skill: Skill) => skill.name.replace(/^\/+/, '');

/** The last part of a path, and a folder's with its `/`. */
export function baseName(found: Found): string {
  const name = found.path.slice(found.path.lastIndexOf('/') + 1);
  return found.folder ? `${name}/` : name;
}

export type OfferSources = {
  mentions?: Mention[]; skills?: Skill[]; connectors?: Connector[];
  /** What the engine found for this query, best first. */
  files?: Found[]; goal?: string | null; kind?: MentionKind | null; hasFiles?: boolean;
};

function uniqueSkills(skills?: Skill[]): Skill[] {
  const seen = new Set<string>();
  return (skills ?? []).filter(skill => {
    const key = slug(skill);
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

const subagentOffer = (mention: Mention): Offer => ({kind: 'subagent', key: `subagent:${mention.handle}`, mention});
const fileOffer = (found: Found): Offer => ({kind: 'file', key: `file:${found.path}`, found});
const skillOffer = (skill: Skill): Offer => ({kind: 'skill', key: `skill:${slug(skill)}`, skill});
const commandOffer = (skill: Skill): Offer => ({kind: 'command', key: `command:${slug(skill)}`, skill});
const connectorOffer = (connector: Connector): Offer => ({kind: 'connector', key: `connector:${connector.name}`, connector});

/** The first list `@` alone shows: any subagents at work, then the kinds available in this chat. */
export function kindOffers({mentions, connectors, hasFiles = true}: Pick<OfferSources, 'mentions' | 'connectors' | 'hasFiles'>): Offer[] {
  const active = mentions ?? [];
  const categories: Offer[] = [];
  if (hasFiles) {
    categories.push({kind: 'category', key: 'category:file', target: 'file', label: KIND_LABELS.file});
    categories.push({kind: 'category', key: 'category:folder', target: 'folder', label: KIND_LABELS.folder});
  }
  categories.push({kind: 'category', key: 'category:skill', target: 'skill', label: KIND_LABELS.skill});
  if (active.length) categories.push({kind: 'category', key: 'category:subagent', target: 'subagent', label: KIND_LABELS.subagent});
  if ((connectors ?? []).some(c => c.enabled)) categories.push({kind: 'category', key: 'category:connector', target: 'connector',
    label: KIND_LABELS.connector});
  return [...active.slice(0, MOST.subagent).map(subagentOffer), ...categories];
}

function skillKindOffers(query: string, skills: Skill[] | undefined, goal: string | null | undefined): Offer[] {
  const needle = query.toLowerCase();
  const ranked = rank(query, uniqueSkills(skills), s => ({name: slug(s), more: [s.description, s.from]}));
  const showGoal = Boolean(goal) && (!needle || 'goal'.startsWith(needle));
  return [
    ...ranked.filter(s => s.kind !== 'command').slice(0, MOST_KIND).map(skillOffer),
    ...(showGoal && goal ? [{kind: 'goal' as const, key: 'goal', command: goal}] : []),
    ...ranked.filter(s => s.kind === 'command').slice(0, MOST_KIND).map(commandOffer),
  ];
}

function offersForKind(query: string, kind: MentionKind, src: OfferSources): Offer[] {
  switch (kind) {
    case 'file': return (src.files ?? []).filter(f => !f.folder).slice(0, MOST.file).map(fileOffer);
    case 'folder': return (src.files ?? []).filter(f => f.folder).slice(0, MOST.file).map(fileOffer);
    case 'subagent': return rank(query, src.mentions ?? [], m => ({name: m.handle, more: [m.name, m.number]})).slice(0, MOST_KIND).map(subagentOffer);
    case 'connector': return rank(query, (src.connectors ?? []).filter(c => c.enabled), c => ({name: c.name, more: [c.target]})).slice(0,
      MOST_KIND).map(connectorOffer);
    case 'skill': return skillKindOffers(query, src.skills, src.goal);
  }
}

/** Everything `@query` could be: with no query and no picked kind, subagents at work and the kinds; with a picked kind,
 * only that kind; with letters typed directly after `@`, everything across sections as before. */
export function offersFor(query: string, src: OfferSources): Offer[] {
  if (src.kind) return offersForKind(query, src.kind, src);
  if (!query) return kindOffers(src);
  const needle = query.toLowerCase();
  const ranked = rank(query, uniqueSkills(src.skills), s => ({name: slug(s), more: [s.description, s.from]}));
  return [
    ...rank(query, src.mentions ?? [], m => ({name: m.handle, more: [m.name, m.number]})).slice(0, MOST.subagent).map(subagentOffer),
    ...(src.files ?? []).slice(0, MOST.file).map(fileOffer),
    ...ranked.filter(s => s.kind !== 'command').slice(0, MOST.skill).map(skillOffer),
    ...(src.goal && 'goal'.startsWith(needle) ? [{kind: 'goal' as const, key: 'goal', command: src.goal}] : []),
    ...ranked.filter(s => s.kind === 'command').slice(0, MOST.command).map(commandOffer),
    ...rank(query, (src.connectors ?? []).filter(c => c.enabled), c => ({name: c.name, more: [c.target]})).slice(0, MOST.connector).map(connectorOffer),
  ];
}

/** What a pick writes in place of the `@token`. A path goes in backticks, as the file and folder pickers put it. */
export function offerText(offer: Offer): string {
  switch (offer.kind) {
    case 'category': return '';
    case 'subagent': return `@${offer.mention.handle} `;
    case 'goal': return `${offer.command} `;
    case 'file': return `\`${offer.found.path}${offer.found.folder ? '/' : ''}\` `;
    case 'skill': case 'command': return `/${slug(offer.skill)} `;
    case 'connector': return `@${offer.connector.name} `;
  }
}
