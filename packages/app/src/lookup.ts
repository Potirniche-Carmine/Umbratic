// What `@` offers over the message box, and how well what is typed names each: subagents at work, the lead's goal
// command, files and folders of the channel's folder, the lead CLI's skills and commands, and its connectors.
import type {Connector, Found, Skill} from './protocol';
import type {Mention} from './team';

const SEPARATOR = /[\s/\\_\-.:@#]/;
const UPPER = /\p{Lu}/u;
const LOWER = /\p{Ll}/u;

const ASCII_SEP = new Uint8Array(128);
for (const code of [9, 10, 11, 12, 13, 32, 47, 92, 95, 45, 46, 58, 64, 35]) ASCII_SEP[code] = 1;

/** Whether a word starts at `at`: after a separator, or an upper-case letter after a lower-case one. */
function startsWord(text: string, at: number): boolean {
  const beforeCode = text.charCodeAt(at - 1);
  const curCode = text.charCodeAt(at);
  if (beforeCode < 128 && curCode < 128) {
    return ASCII_SEP[beforeCode] === 1 || (beforeCode >= 97 && beforeCode <= 122 && curCode >= 65 && curCode <= 90);
  }
  const before = text[at - 1];
  return SEPARATOR.test(before) || (LOWER.test(before) && UPPER.test(text[at]));
}

function fastLower(text: string): string {
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (code >= 128) return text.toLowerCase();
    if (code >= 65 && code <= 90) return text.toLowerCase();
  }
  return text;
}

/**
 * How well `query` matches `text` as its letters in order, or null when it does not. Each letter counts, more at the
 * start of a word and after the letter before it, less after a gap: a prefix beats a word start, which beats letters
 * scattered through the text. The same as `score` in the engine's `finder.rs`.
 */
export function score(query: string, text: string, preLowerNeedle?: string): number | null {
  const needle = preLowerNeedle ?? fastLower(query);
  const lower = fastLower(text);
  // A letter that lowercases to more than one would move the others: such a text is matched as written.
  const hay = lower.length === text.length ? lower : text;
  if (!needle || needle.length > hay.length) return null;
  let best: number | null = null;
  for (let start = 0; start <= hay.length - needle.length; start++) {
    if (hay[start] !== needle[0]) continue;
    let total = -Math.min(start, 5);
    let last = -1;
    let next = 0;
    for (let at = start; at < hay.length && next < needle.length; at++) {
      if (hay[at] !== needle[next]) continue;
      total += 2;
      if (at === 0) total += 20;
      else if (startsWord(text, at)) total += 12;
      if (last >= 0) total += last + 1 === at ? 20 : -2 * Math.min(at - last - 1, 3);
      last = at;
      next++;
    }
    // A later start has fewer letters left to match in.
    if (next < needle.length) break;
    if (needle.length === hay.length) total += 30;
    if (best === null || total > best) best = total;
  }
  return best;
}

/** What an item is matched by: its name, and words that say more of it (a description, where it comes from). */
type Named = {name: string; more?: (string | null | undefined)[]};

/** How well `query` names an item: by its name above all; the rest counts only where a word of it starts with the query,
 * and never as much as the name. */
function scoreNamed(query: string, needle: string, named: Named): number | null {
  const byName = score(query, named.name, needle);
  if (byName !== null) return byName + 100;
  let best: number | null = null;
  for (const more of named.more ?? []) {
    if (!more) continue;
    const lower = fastLower(more);
    for (let at = lower.indexOf(needle); at >= 0; at = lower.indexOf(needle, at + 1)) {
      if (at === 0 || startsWord(more, at)) {
        const value = 10 - Math.min(at, 5) / 5;
        if (best === null || value > best) best = value;
        break;
      }
    }
  }
  return best;
}

/** The items `query` names, best first; as good ones keep their order. No query: all of them, in their order. */
export function rank<T>(query: string, items: readonly T[], named: (item: T) => Named): T[] {
  if (!query) return [...items];
  const needle = fastLower(query);
  const scored: {item: T; value: number; index: number}[] = [];
  items.forEach((item, index) => {
    const value = scoreNamed(query, needle, named(item));
    if (value !== null) scored.push({item, value, index});
  });
  scored.sort((a, b) => b.value - a.value || a.index - b.index);
  return scored.map(entry => entry.item);
}

/** A kind the `@` menu can narrow to. Goal and commands sit with Skills. */
export type MentionKind = 'file' | 'folder' | 'skill' | 'subagent' | 'connector';

export const KIND_LABELS: Record<MentionKind, string> = {
  file: 'Files',
  folder: 'Folders',
  skill: 'Skills',
  subagent: 'Subagents',
  connector: 'Connectors',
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
export function sectionOf(offer: Offer): Section {
  return offer.kind === 'goal' ? 'command' : offer.kind;
}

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
  files?: Found[];
  /** The lead CLI's goal command, where it has one: offered when what is typed is the start of "goal". */
  goal?: string | null;
  /** Narrow to one kind after the person picked it in the first `@` menu. */
  kind?: MentionKind | null;
  /** Whether the channel has a searchable folder or extra folder. Defaults to true. */
  hasFiles?: boolean;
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

/** The first list `@` alone shows: any subagents at work, then the kinds available in this chat. */
export function kindOffers({mentions, connectors, hasFiles = true}: Pick<OfferSources, 'mentions' | 'connectors' | 'hasFiles'>): Offer[] {
  const active = mentions ?? [];
  const enabledConnectors = (connectors ?? []).filter(connector => connector.enabled);
  const categories: Offer[] = [];
  if (hasFiles) {
    categories.push({kind: 'category', key: 'category:file', target: 'file', label: KIND_LABELS.file});
    categories.push({kind: 'category', key: 'category:folder', target: 'folder', label: KIND_LABELS.folder});
  }
  categories.push({kind: 'category', key: 'category:skill', target: 'skill', label: KIND_LABELS.skill});
  if (active.length > 0) {
    categories.push({kind: 'category', key: 'category:subagent', target: 'subagent', label: KIND_LABELS.subagent});
  }
  if (enabledConnectors.length > 0) {
    categories.push({kind: 'category', key: 'category:connector', target: 'connector', label: KIND_LABELS.connector});
  }
  return [
    ...active.slice(0, MOST.subagent).map(mention => ({kind: 'subagent' as const, key: `subagent:${mention.handle}`, mention})),
    ...categories,
  ];
}

/** Everything `@query` could be: with no query and no picked kind, subagents at work and the kinds; with a picked kind,
 * only that kind; with letters typed directly after `@`, everything across sections as before. */
export function offersFor(query: string, {mentions, skills, connectors, files, goal, kind = null, hasFiles = true}: OfferSources): Offer[] {
  const needle = query.toLowerCase();
  if (kind) {
    switch (kind) {
      case 'file':
        return (files ?? []).filter(found => !found.folder).slice(0, MOST.file)
          .map(found => ({kind: 'file' as const, key: `file:${found.path}`, found}));
      case 'folder':
        return (files ?? []).filter(found => found.folder).slice(0, MOST.file)
          .map(found => ({kind: 'file' as const, key: `file:${found.path}`, found}));
      case 'subagent':
        return rank(query, mentions ?? [], mention => ({name: mention.handle, more: [mention.name, mention.number]}))
          .slice(0, MOST_KIND).map(mention => ({kind: 'subagent' as const, key: `subagent:${mention.handle}`, mention}));
      case 'connector':
        return rank(query, (connectors ?? []).filter(connector => connector.enabled), connector => ({name: connector.name, more: [connector.target]}))
          .slice(0, MOST_KIND).map(connector => ({kind: 'connector' as const, key: `connector:${connector.name}`, connector}));
      case 'skill': {
        const ranked = rank(query, uniqueSkills(skills), skill => ({name: slug(skill), more: [skill.description, skill.from]}));
        const showGoal = !!goal && (!needle || 'goal'.startsWith(needle));
        return [
          ...ranked.filter(skill => skill.kind !== 'command').slice(0, MOST_KIND)
            .map(skill => ({kind: 'skill' as const, key: `skill:${slug(skill)}`, skill})),
          ...(showGoal ? [{kind: 'goal' as const, key: 'goal', command: goal}] : []),
          ...ranked.filter(skill => skill.kind === 'command').slice(0, MOST_KIND)
            .map(skill => ({kind: 'command' as const, key: `command:${slug(skill)}`, skill})),
        ];
      }
    }
  }
  if (!query) {
    return kindOffers({mentions, connectors, hasFiles});
  }
  const ranked = rank(query, uniqueSkills(skills), skill => ({name: slug(skill), more: [skill.description, skill.from]}));
  return [
    ...rank(query, mentions ?? [], mention => ({name: mention.handle, more: [mention.name, mention.number]}))
      .slice(0, MOST.subagent).map(mention => ({kind: 'subagent' as const, key: `subagent:${mention.handle}`, mention})),
    ...(files ?? []).slice(0, MOST.file).map(found => ({kind: 'file' as const, key: `file:${found.path}`, found})),
    ...ranked.filter(skill => skill.kind !== 'command').slice(0, MOST.skill)
      .map(skill => ({kind: 'skill' as const, key: `skill:${slug(skill)}`, skill})),
    ...(goal && needle && 'goal'.startsWith(needle) ? [{kind: 'goal' as const, key: 'goal', command: goal}] : []),
    ...ranked.filter(skill => skill.kind === 'command').slice(0, MOST.command)
      .map(skill => ({kind: 'command' as const, key: `command:${slug(skill)}`, skill})),
    ...rank(query, (connectors ?? []).filter(connector => connector.enabled), connector => ({name: connector.name, more: [connector.target]}))
      .slice(0, MOST.connector).map(connector => ({kind: 'connector' as const, key: `connector:${connector.name}`, connector})),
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
