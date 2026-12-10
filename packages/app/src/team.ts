import type {Access, Activity, Agent, Author, Message, Model, Provider, ProviderId, Seat, Speed, Team, TeamChoice, TeamMode} from './protocol';

/** What a team may do on this computer: the choices of the team editor and of Settings, where `means` explains one. */
export const ACCESS: {id: Access; label: string; means: string}[] = [
  {id: 'read', label: 'Read only', means: 'Agents may only read.'},
  {id: 'auto', label: 'Auto', means: 'Agents may edit files and run commands in this folder under each CLI\'s own safety mode.'},
  {id: 'full', label: 'Full access', means: 'Nothing is blocked. Agents can change anything on this computer.'},
];

/** How fast an automatic team works, as the team editor names it. */
/** The most workers a team can have: `Settings::MOST_WORKERS` in the engine. */
export const MOST_WORKERS = 8;

export const SPEEDS: {id: Speed; label: string}[] = [{id: 'fast', label: 'Fast'}, {id: 'balanced', label: 'Balanced'}, {id: 'thorough', label: 'Thorough'}];

const ROLE_LABELS: Record<string, string> = {
  lead: 'Lead',
  reviewer: 'Reviewer',
  'worker-1': 'Worker 1',
  'worker-2': 'Worker 2',
  'worker-3': 'Worker 3',
  'worker-4': 'Worker 4',
  'worker-5': 'Worker 5',
  'worker-6': 'Worker 6',
  'worker-7': 'Worker 7',
  'worker-8': 'Worker 8',
};

/** "Lead", "Worker 1", "Reviewer": the tag beside an agent's name, from its handle. */
export function roleLabel(handle: string): string {
  const known = ROLE_LABELS[handle];
  if (known !== undefined) return known;
  const worker = /^worker-(\d+)$/.exec(handle);
  if (worker) return `Worker ${worker[1]}`;
  const subagent = /^subagent-(\d+)$/.exec(handle);
  if (subagent) return `Subagent ${subagent[1]}`;
  return handle;
}

/** A Direct agent's subagent, by its handle: `subagent-2` is number 2. */
export const SUBAGENT = /^subagent-(\d+)$/;

/** A subagent the person can write to from the message box. */
export type Mention = {handle: string; provider: ProviderId | null; name: string; number: string};

/** The subagents at work, in the order they were started: what opens with the handle of one is written to it. */
export function subagentsAtWork(activity: Record<string, Activity>, providers: Provider[]): Mention[] {
  const out: Mention[] = [];
  for (const doing of Object.values(activity)) {
    const number = doing.working ? SUBAGENT.exec(doing.handle)?.[1] : undefined;
    if (!number) continue;
    out.push({
      handle: doing.handle, number, provider: doing.author?.provider ?? null,
      name: doing.author ? authorModelName(doing.author, doing.handle, [], providers) : roleLabel(doing.handle),
    });
  }
  return out.sort((a, b) => Number(a.number) - Number(b.number));
}

/** Those of `mentions` an unfinished `@name` could still become: by handle, by number, or by the model's name. */
export function mentionsFor(mentions: Mention[], typed: string): Mention[] {
  const query = typed.toLowerCase();
  return query ? mentions.filter(item => item.handle.includes(query) || item.name.toLowerCase().includes(query)) : mentions;
}

/** A model the person can put a Direct agent on from the message box, and the effort it would have there. `current`
 * is the one the agent is on. Among the efforts of one model, `preferred` is the one Enter takes untouched. */
export type ModelPick = {
  provider: ProviderId; model: string; name: string; cli: string; effort: string; efforts: string[]; current: boolean; preferred?: boolean;
};

/** The efforts last chosen on Direct, each by its model: `Settings.efforts`. */
export type Efforts = Record<string, string>;

/** What an effort last chosen is kept under. */
export function effortKey(seat: Pick<Seat, 'provider' | 'model'>): string {
  return `${seat.provider}/${seat.model}`;
}

/** Every model of each connected CLI, as the team editor lists them: on Direct, while nobody works, a draft that
 * starts with `@` offers them. Each is offered at the effort `seatOnModel` gives it. */
export function modelPicks(lead: Pick<Seat, 'provider' | 'model'> & {effort?: string}, providers: Provider[], last: Efforts = {}): ModelPick[] {
  const active = resolvedModel(lead, providers)?.id ?? lead.model;
  const seat = {provider: lead.provider, model: active, effort: lead.effort ?? DEFAULT};
  const out: ModelPick[] = [];
  for (const provider of providers) {
    if (!provider.signedIn) continue;
    for (const model of provider.models) {
      const current = provider.id === lead.provider && model.id === active;
      out.push({
        provider: provider.id, model: model.id, cli: provider.name,
        name: agentModelName({provider: provider.id, model: model.id, name: provider.agent}, providers),
        // The model the agent is on is offered at the effort it has there.
        effort: seatOnModel(seat, provider.id, model.id, providers, current ? {} : last).effort,
        efforts: model.efforts,
        current,
      });
    }
  }
  return out;
}

const squashed = (text: string) => text.toLowerCase().replace(/\s+/g, '');

/** Those of `picks` an unfinished `@name` could still become: by the model's name or id, or by its CLI's name. A name
 * is typed without its spaces. */
export function modelPicksFor(picks: ModelPick[], typed: string): ModelPick[] {
  const query = squashed(typed);
  return query
    ? picks.filter(item => squashed(item.name).includes(query) || item.model.toLowerCase().includes(query) || squashed(item.cli).includes(query))
    : picks;
}

/**
 * What `@name` offers on Direct: with nothing typed after `@`, each model at the effort it would have. Once a name is
 * typed, each model it could still be at each effort it takes, so the effort is chosen in the same list; the one a
 * model row would have taken is `preferred`.
 */
export function modelOffers(picks: ModelPick[], typed: string): ModelPick[] {
  const left = modelPicksFor(picks, typed);
  if (!squashed(typed)) return left;
  return left.flatMap(pick => pick.efforts.length < 2 ? [pick]
    : pick.efforts.map(effort => ({...pick, effort, current: pick.current && effort === pick.effort, preferred: effort === pick.effort})));
}

/** The same tag for a message's author, which keeps only the role: workers are told apart by the handle. */
export function authorLabel(author: Author, handle: string): string {
  return author.role === 'worker' ? roleLabel(handle) : author.role === 'reviewer' ? 'Reviewer' : 'Lead';
}

const seat = (agent: Agent): Seat => ({provider: agent.provider, model: agent.model, effort: agent.effort});

/** Resolves the effective team mode (`auto`, `custom`, `direct`) for current or legacy teams. */
export function teamMode(team: Pick<Team, 'auto' | 'mode'>): TeamMode {
  return team.mode ?? (team.auto ? 'auto' : 'custom');
}

/** What "workstreams.setTeam" takes, from the team a workstream has. */
export function teamChoice(team: Team): TeamChoice {
  const lead = team.agents.find(agent => agent.role === 'lead') ?? team.agents[0];
  const reviewer = team.agents.find(agent => agent.role === 'reviewer');
  return {
    lead: seat(lead),
    workers: team.agents.filter(agent => agent.role === 'worker').map(seat),
    reviewer: reviewer ? seat(reviewer) : null,
    access: team.access,
    auto: team.auto,
    mode: teamMode(team),
  };
}

/** Agents ordered strictly by role: lead first, workers in seat order, the reviewer last. */
export function orderedAgents(team: Team): Agent[] {
  const lead = team.agents.filter(agent => agent.role === 'lead');
  const workers = team.agents.filter(agent => agent.role === 'worker');
  const reviewer = team.agents.filter(agent => agent.role === 'reviewer');
  return [...lead, ...workers, ...reviewer];
}

/** Unique providers on the team in strict Lead → Workers → Reviewer order (used for usage rings). */
export function teamProviders(team: Team): ProviderId[] {
  const out: ProviderId[] = [];
  for (const agent of orderedAgents(team)) if (!out.includes(agent.provider)) out.push(agent.provider);
  return out;
}

/** Provider icons for the composer team pill in strict Lead → Workers → Reviewer order. Collapses to one icon
 * when every seat shares the same provider, otherwise keeps Lead, distinct Workers, and Reviewer in order. */
export function teamPillProviders(team: Team): ProviderId[] {
  const ordered = orderedAgents(team);
  const unique = teamProviders(team);
  if (unique.length <= 1) return unique;
  const out: ProviderId[] = [];
  const lead = ordered.find(agent => agent.role === 'lead');
  if (lead) out.push(lead.provider);
  const seenWorkers: ProviderId[] = [];
  for (const worker of ordered.filter(agent => agent.role === 'worker')) {
    if (!seenWorkers.includes(worker.provider)) {
      seenWorkers.push(worker.provider);
      out.push(worker.provider);
    }
  }
  const reviewer = ordered.find(agent => agent.role === 'reviewer');
  if (reviewer) out.push(reviewer.provider);
  return out;
}

/** Legacy fallback when a provider has not listed models or efforts yet. */
export const DEFAULT = 'default';

/** Picks a sensible concrete effort from the list a model supports. */
export function preferredEffort(efforts: string[]): string {
  for (const want of ['medium', 'high']) if (efforts.includes(want)) return want;
  return efforts[0] ?? DEFAULT;
}

/** A seat on a provider, on its first concrete model and preferred effort. */
export function seatOn(provider: Provider): Seat {
  const first = provider.models[0];
  return {provider: provider.id, model: first?.id ?? '', effort: preferredEffort(first?.efforts ?? [])};
}

/** A seat moved to a model: at the effort chosen `last` for that model, else it keeps its effort, each when the
 * model takes it, else it takes a concrete default effort. */
export function seatOnModel(seat: Seat, provider: ProviderId, model: string, providers: Provider[], last: Efforts = {}): Seat {
  const next = {provider, model, effort: seat.effort};
  const efforts = effortsOf(next, providers);
  const kept = [last[effortKey(next)], seat.effort].find(effort => effort !== undefined && efforts.includes(effort));
  return {...next, effort: kept ?? preferredEffort(efforts)};
}

/** A model's name where its CLI is named beside it: "Opus 5.5", "GPT-6.2 Sol", "Grok 4.7". */
export function modelLabel(model: Model): string {
  return formatModelSlug(model.label || model.id) || model.id;
}

/** The model a seat points to, resolving any legacy "default" to the provider's first listed model. A seat kept by
 * a model's short name means the model its CLI lists by the whole one: "fable" for "claude-fable-5-2[1m]". */
export function resolvedModel(seat: Pick<Seat, 'provider' | 'model'>, providers: Provider[]): Model | undefined {
  const models = providers.find(provider => provider.id === seat.provider)?.models ?? [];
  if (seat.model === DEFAULT || !seat.model) return models.find(model => model.id === seat.model) ?? models[0];
  return models.find(model => model.id === seat.model) ?? models.find(model => model.id.split(/[^a-z0-9]+/i).includes(seat.model));
}

/** The efforts a seat's model takes. */
export function effortsOf(seat: Seat, providers: Provider[]): string[] {
  return resolvedModel(seat, providers)?.efforts ?? [];
}

const EFFORTS: Record<string, string> = {default: 'Default', minimal: 'Minimal', low: 'Low', medium: 'Medium', high: 'High', xhigh: 'Extra high', max: 'Max', ultra: 'Ultra'};
const SHORT_EFFORTS: Record<string, string> = {minimal: 'Minimal', low: 'Low', medium: 'Medium', high: 'High', xhigh: 'Extra', max: 'Max', ultra: 'Ultra'};

/** An effort as the team editor names it; one the CLIs add later reads as they spell it. */
export function effortLabel(effort: string): string {
  return EFFORTS[effort] ?? effort.charAt(0).toUpperCase() + effort.slice(1);
}

const SLUG_EFFORT_SUFFIX = /-(minimal|low|medium|high|xhigh|max|ultra)$/i;

/** Turns a raw CLI model slug like "grok-4.7" or "gemini-4-hydrogen-high" into a clean display name. */
function formatModelSlug(slug: string): string {
  const trimmed = slug.trim();
  if (!trimmed || trimmed === DEFAULT) return '';
  if (trimmed.includes(' ')) return trimmed;
  if (/^gpt-/i.test(trimmed)) return `GPT-${trimmed.slice(4)}`;
  if (/^grok-/i.test(trimmed)) {
    const rest = trimmed.slice(5).replace(/-/g, ' ');
    return `Grok ${rest.replace(/\b([a-z])/g, (_, ch: string) => ch.toUpperCase())}`;
  }
  if (/^gemini-/i.test(trimmed)) {
    const base = trimmed.replace(SLUG_EFFORT_SUFFIX, '');
    return base.split('-').map(part => (/^[a-z]/.test(part) ? part.charAt(0).toUpperCase() + part.slice(1) : part)).join(' ');
  }
  return trimmed;
}

/**
 * Clean model-first display name for an agent, without doubling its role or saying "Antigravity":
 * e.g. "Claude Opus", "Gemini 4 Hydrogen", "GPT-5.4", "Grok 4.7".
 */
export function agentModelName(agent: Pick<Agent, 'provider' | 'model' | 'name'>, providers: Provider[]): string {
  const model = resolvedModel(agent, providers);
  const rawLabel = model?.label?.trim() || (agent.model && agent.model !== DEFAULT ? agent.model.trim() : '');
  const formatted = rawLabel ? formatModelSlug(rawLabel) : '';
  if (formatted) {
    if (agent.provider === 'claude') {
      return formatted.toLowerCase().startsWith('claude') ? formatted : `Claude ${formatted}`;
    }
    return formatted;
  }
  if (agent.provider === 'antigravity') return 'Gemini';
  return agent.name;
}

/** Display name for a chat message's author: the model that wrote it, whatever its seat is on since. A message from
 * before the model was kept with it is named by the team's seat when one matches. */
export function authorModelName(author: Author, handle: string, agents: Agent[], providers: Provider[]): string {
  if (author.model) return agentModelName({provider: author.provider, model: author.model, name: author.name}, providers);
  const seat = agents.find(agent => agent.handle === handle && agent.provider === author.provider)
    ?? agents.find(agent => agent.role === author.role && agent.provider === author.provider);
  return agentModelName(seat ?? {provider: author.provider, model: DEFAULT, name: author.name}, providers);
}

/** Resolved effort word for an agent's seat (e.g. "High", "Extra high"), or null when the model has no effort setting. */
export function agentEffortLabel(agent: Agent, providers: Provider[]): string | null {
  const model = resolvedModel(agent, providers);
  const effortId = agent.effort && agent.effort !== DEFAULT && (!model || model.efforts.includes(agent.effort))
    ? agent.effort
    : (model?.efforts.length ? preferredEffort(model.efforts) : '');
  return effortId && effortId !== DEFAULT ? effortLabel(effortId) : null;
}

/** Clean human summary of an agent's model and effort, e.g. "Claude Fable Extra" or "Gemini 4 Neon Extra". */
export function agentSummary(agent: Agent, providers: Provider[]): string {
  const model = resolvedModel(agent, providers);
  const effortId = agent.effort && agent.effort !== DEFAULT && (!model || model.efforts.includes(agent.effort))
    ? agent.effort
    : (model?.efforts.length ? preferredEffort(model.efforts) : '');
  const effortWord = effortId && effortId !== DEFAULT ? (SHORT_EFFORTS[effortId] ?? effortLabel(effortId)) : '';
  return [agentModelName(agent, providers), effortWord].filter(Boolean).join(' ');
}

/** While a workstream is running and the lead is waiting on sub-agents rather than taking its own turn, names who it waits on. */
export function leadWaitNote(agents: Agent[], activity: Record<string, Activity>, working: boolean): string | null {
  if (!working || activity.lead?.working) return null;
  const workers = agents.filter(agent => agent.role === 'worker');
  const activeWorkers = workers.filter(agent => activity[agent.handle]?.working);
  const activeReviewer = agents.some(agent => agent.role === 'reviewer' && activity[agent.handle]?.working);
  if (!activeWorkers.length && !activeReviewer) return null;
  if (activeWorkers.length && activeReviewer) {
    return activeWorkers.length === 1 && workers.length === 1
      ? 'Waiting on worker and reviewer'
      : 'Waiting on workers and reviewer';
  }
  if (activeReviewer) return 'Waiting on reviewer';
  if (activeWorkers.length > 1) return 'Waiting on workers';
  return workers.length > 1 ? `Waiting on ${roleLabel(activeWorkers[0].handle)}` : 'Waiting on worker';
}

const WORKER_QUESTION_RE = /^(?:[*_`#>\s]*)(?:@lead(?:[*_`#>:,—–\-\s]+))?QUESTION[*_` ]*:/i;
const WORKER_BLOCKED_RE = /^\s*[*_`#>]*\s*BLOCKED\b/i;

/** High-level live verb for an agent while it is actively taking a turn or waiting on teammates. */
export function agentWorkingLabel(handle: string, leadWait?: string | null): string {
  if (handle === 'lead') return leadWait || 'Working…';
  if (handle === 'reviewer') return 'Reviewing…';
  return 'Working…';
}

/**
 * Clean high-level status for one agent in the Team panel: abstracts away raw CLI tools and commands into simple
 * workflow states ("Working…", "Reviewing…", "Waiting…", "Sent to review", "Done", etc.).
 */
export function agentStatus(
  agent: Pick<Agent, 'handle' | 'role'>,
  messages: Message[],
  activity: Record<string, Activity>,
  working: boolean,
  leadWait: string | null,
): {text: string; active: boolean} {
  let started = false;
  for (const key in activity) {
    if (activity[key]?.working) { started = true; break; }
  }
  const busy = working && (started ? !!activity[agent.handle]?.working : agent.handle === 'lead');

  if (agent.role === 'lead') {
    if (working && leadWait) return {text: leadWait, active: true};
    if (busy || working) return {text: 'Working…', active: true};
    for (let i = messages.length - 1; i >= 0; i--) {
      const msg = messages[i];
      if (msg.from === 'lead' && msg.main) {
        if (msg.kind === 'error') return {text: msg.body.startsWith('Stopped') ? 'Stopped' : 'Could not finish', active: false};
        return {text: 'Done', active: false};
      }
    }
    return {text: '', active: false};
  }

  if (agent.role === 'reviewer') {
    if (busy) return {text: 'Reviewing…', active: true};
    for (let i = messages.length - 1; i >= 0; i--) {
      const msg = messages[i];
      if (msg.main) continue;
      if (msg.from === 'reviewer') {
        if (msg.kind === 'error') return {text: msg.body.startsWith('Stopped') ? 'Stopped' : 'Could not finish', active: false};
        return {text: 'Done', active: false};
      }
      if (msg.to.includes('reviewer')) {
        return {text: working ? 'Waiting…' : '', active: false};
      }
    }
    return {text: '', active: false};
  }

  if (busy) return {text: 'Working…', active: true};
  for (let i = messages.length - 1; i >= 0; i--) {
    const msg = messages[i];
    if (msg.main) continue;
    if (msg.from !== agent.handle && !msg.to.includes(agent.handle)) continue;
    switch (msg.kind) {
      case 'task':
        return {text: working ? 'Waiting…' : '', active: false};
      case 'report':
        if (msg.to.includes('reviewer')) return {text: 'Sent to review', active: false};
        if (msg.to.includes('lead')) {
          if (WORKER_QUESTION_RE.test(msg.body)) return {text: 'Asked lead', active: false};
          if (WORKER_BLOCKED_RE.test(msg.body)) return {text: 'Needs lead', active: false};
        }
        return {text: 'Done', active: false};
      case 'review':
        if (msg.verdict === 'pass') return {text: 'Done', active: false};
        return {text: working ? 'Reworking…' : 'Sent back', active: false};
      case 'error':
        return {text: msg.body.startsWith('Stopped') ? 'Stopped' : 'Could not finish', active: false};
      default:
        break;
    }
  }
  return {text: '', active: false};
}
