import type {Access, Activity, Agent, Author, Message, Model, Provider, ProviderId, Role, Seat, Team, TeamSetup} from './protocol';

/** What the team may do on this computer, as the Access control names it. */
export const ACCESS: {id: Access; label: string}[] = [{id: 'read', label: 'Read'}, {id: 'auto', label: 'Auto'}, {id: 'full', label: 'Full'}];

/** The most workers a team can have: `TeamSetup::MOST_WORKERS` in the engine. */
export const MOST_WORKERS = 8;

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

/** A DM agent's subagent, by its handle: `subagent-2` is number 2. */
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

/** The same tag for a message's author, which keeps only the role: workers are told apart by the handle. */
export function authorLabel(author: Author, handle: string): string {
  return author.role === 'worker' ? roleLabel(handle) : author.role === 'reviewer' ? 'Reviewer' : 'Lead';
}

/** Agents ordered strictly by role: lead first, workers in seat order, the reviewer last. */
export function orderedAgents(team: Team): Agent[] {
  const lead = team.agents.filter(agent => agent.role === 'lead');
  const workers = team.agents.filter(agent => agent.role === 'worker');
  const reviewer = team.agents.filter(agent => agent.role === 'reviewer');
  return [...lead, ...workers, ...reviewer];
}

/** What an effort last chosen for a model in a DM is kept under: `Settings.efforts`. */
export function effortKey(seat: Pick<Seat, 'provider' | 'model'>): string {
  return `${seat.provider}/${seat.model}`;
}

/** What a model, an effort or a seat is when it is left to the CLI. */
export const DEFAULT = 'default';

/** Picks a sensible concrete effort from the list a model supports. */
export function preferredEffort(efforts: string[]): string {
  for (const want of ['medium', 'high']) if (efforts.includes(want)) return want;
  return efforts[0] ?? DEFAULT;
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
export function effortsOf(seat: Pick<Seat, 'provider' | 'model'>, providers: Provider[]): string[] {
  return resolvedModel(seat, providers)?.efforts ?? [];
}

const EFFORTS: Record<string, string> = {default: 'Default', minimal: 'Minimal', low: 'Low', medium: 'Medium', high: 'High', xhigh: 'Extra high', max: 'Max', ultra: 'Ultra'};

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
  const provider = providers.find(item => item.id === agent.provider);
  // A seat left on the CLI's own default is named by the model the CLI marks as its default, else by the CLI.
  if ((!agent.model || agent.model === DEFAULT) && provider?.models.length && !provider.models.some(model => model.default)) return provider.name;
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

/** Whether a CLI stopped at a usage limit that has not reset yet. */
export function atLimit(provider: Pick<Provider, 'limitedUntil'> | undefined, now = Date.now()): boolean {
  return !!provider?.limitedUntil && provider.limitedUntil > now;
}

/** Display name for a chat message's author: the model that wrote it, whatever its seat is on since. A message from
 * before the model was kept with it is named by the team's seat when one matches. */
export function authorModelName(author: Author, handle: string, agents: Agent[], providers: Provider[]): string {
  if (author.model) return agentModelName({provider: author.provider, model: author.model, name: author.name}, providers);
  const seat = agents.find(agent => agent.handle === handle && agent.provider === author.provider)
    ?? agents.find(agent => agent.role === author.role && agent.provider === author.provider);
  return agentModelName(seat ?? {provider: author.provider, model: DEFAULT, name: author.name}, providers);
}

/** The reasoning effort of a task/message author, from the author snapshot or falling back to its current seat. */
export function authorEffortLabel(author: Author, handle: string, agents: Agent[], providers: Provider[]): string | null {
  if (author.effort && author.effort !== DEFAULT) return effortLabel(author.effort);
  const seat = agents.find(agent => agent.handle === handle && agent.provider === author.provider
    && (!author.model || agent.model === author.model));
  return seat ? agentEffortLabel(seat, providers) : null;
}

/** An author's model name with its reasoning effort when pinned (e.g. "Qwen4 35B A3B · High"). */
export function authorModelSummary(author: Author, handle: string, agents: Agent[], providers: Provider[]): string {
  const name = authorModelName(author, handle, agents, providers);
  const effort = authorEffortLabel(author, handle, agents, providers);
  return effort ? `${name} · ${effort}` : name;
}

/** Label for who runs an automation: "Team" or the chosen model's name (with effort if pinned). */
export function automationRunnerLabel(model: Seat | null | undefined, providers: Provider[]): string {
  if (!model) return 'Team';
  const name = agentModelName({provider: model.provider, model: model.model, name: model.model}, providers);
  const effort = agentEffortLabel(model, providers);
  return effort ? `${name} · ${effort}` : name;
}

/** The effort a seat is pinned to, as a word ("High", "Extra high"), or null when it is left to the CLI. */
export function agentEffortLabel(agent: Pick<Seat, 'provider' | 'model' | 'effort'>, providers: Provider[]): string | null {
  const model = resolvedModel(agent, providers);
  if (!agent.effort || agent.effort === DEFAULT || (model && !model.efforts.includes(agent.effort))) return null;
  return effortLabel(agent.effort);
}

/** A seat in a few words: its model, then its effort and fast mode when it has them ("Claude Opus 5.5 · High · Fast"). */
export function seatSummary(seat: Seat, providers: Provider[], name?: string): string {
  const model = agentModelName({provider: seat.provider, model: seat.model, name: name ?? providers.find(item => item.id === seat.provider)?.agent ?? seat.provider}, providers);
  const fast = seat.fast && resolvedModel(seat, providers)?.fast ? 'Fast' : null;
  return [model, agentEffortLabel(seat, providers), fast].filter(Boolean).join(' · ');
}

/**
 * A member's quiet second line while it is not at work: which worker it is, Auto when the engine seats it, and At limit
 * when its CLI is stopped at a usage limit ("Worker 1 · Auto", "Auto", "At limit"). Empty for a pinned lead or reviewer.
 */
export function memberIdleLine(agent: Pick<Agent, 'handle' | 'role' | 'auto'>, limited: boolean): string {
  return [agent.role === 'worker' ? roleLabel(agent.handle) : null, agent.auto ? 'Auto' : null, limited ? 'At limit' : null]
    .filter(Boolean).join(' · ');
}

/**
 * A member's seat in words, under its model's name while it is not at work: which worker it is, then Auto or its
 * effort (Default too) when its model takes efforts, Fast when on, and At limit ("Worker 1 · High · Fast"). Empty when
 * there is nothing to say.
 */
export function memberSeatLine(agent: Pick<Agent, 'handle' | 'role' | 'auto' | 'provider' | 'model' | 'effort' | 'fast'>, providers: Provider[], limited: boolean): string {
  const model = resolvedModel(agent, providers);
  const effort = agent.auto ? 'Auto' : model?.efforts.length ? agentEffortLabel(agent, providers) ?? effortLabel(DEFAULT) : null;
  return [agent.role === 'worker' ? roleLabel(agent.handle) : null, effort, agent.fast && model?.fast ? 'Fast' : null, limited ? 'At limit' : null]
    .filter(Boolean).join(' · ');
}

/** The words of a model search, lowercased: every one must match. */
export function searchWords(query: string): string[] {
  return query.toLowerCase().split(/\s+/).filter(Boolean);
}

/** Whether a model is found by every word of a search, in its name, its id or its CLI's name, or by "local" for one
 * that runs on this computer. */
export function modelMatches(words: string[], provider: Pick<Provider, 'name'>, model: Model): boolean {
  if (!words.length) return true;
  const text = `${modelLabel(model)} ${model.label} ${model.id} ${provider.name}${model.local ? ' local' : ''}`.toLowerCase();
  return words.every(word => text.includes(word));
}

/** The signed-in CLIs with the models a search finds, leaving out those where it finds none. */
export function modelsMatching<P extends Pick<Provider, 'name' | 'signedIn' | 'models'>>(providers: P[], query: string): {provider: P; models: Model[]}[] {
  const words = searchWords(query);
  return providers.filter(provider => provider.signedIn && provider.models.length)
    .map(provider => ({provider, models: provider.models.filter(model => modelMatches(words, provider, model))}))
    .filter(found => found.models.length);
}

/** Whether Auto stays in a searched picker: with no search, or one that spells it. */
export function autoMatches(query: string): boolean {
  return searchWords(query).every(word => 'auto'.includes(word));
}

/** While a channel is running and the lead is waiting on sub-agents rather than taking its own turn, names who it waits on. */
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

/** The seat an agent is pinned to, or null when the engine seats it (Auto). */
export function seatOf(agent: Agent): Seat | null {
  return agent.auto ? null : {provider: agent.provider, model: agent.model, effort: agent.effort, fast: agent.fast};
}

export function sameSeat(a: Seat | null | undefined, b: Seat | null | undefined): boolean {
  if (!a || !b) return !a && !b;
  return a.provider === b.provider && a.model === b.model && a.effort === b.effort && a.fast === b.fast;
}

/**
 * What "team.set" takes, from the team as the snapshot has it: the lead, the workers and the reviewer in order, each
 * null while it is on Auto. With review off there is no reviewer to read a pinned choice from: `lastReviewer`, the one
 * the person had before they turned it off, is kept for turning it back on.
 */
export function teamSetup(team: Team, lastReviewer: Seat | null = null): TeamSetup {
  const lead = team.agents.find(agent => agent.role === 'lead');
  const workers = team.agents.filter(agent => agent.role === 'worker');
  const reviewer = team.agents.find(agent => agent.role === 'reviewer');
  return {
    lead: lead ? seatOf(lead) : null,
    workers: workers.length ? workers.map(seatOf) : [null],
    reviewer: reviewer ? seatOf(reviewer) : lastReviewer,
    review: !!reviewer,
    access: team.access,
  };
}

/**
 * The team a setup makes, shown at once while the engine keeps it: a pinned seat as chosen, a seat on Auto as the
 * agent that sat there before (or the last worker, for a worker just added). The engine's answer replaces it.
 */
export function teamPreview(setup: TeamSetup, team: Team, providers: Provider[]): Team {
  const before = (handle: string) => team.agents.find(agent => agent.handle === handle);
  const workers = team.agents.filter(agent => agent.role === 'worker');
  const lead = before('lead');
  const fallback = (): Agent => {
    const provider = providers.find(item => item.signedIn && !item.freeOnly) ?? providers[0];
    const id = provider?.id ?? 'claude';
    return {provider: id, model: provider?.models.find(model => model.default)?.id ?? DEFAULT, effort: DEFAULT, fast: false, handle: '', role: 'worker', name: provider?.agent ?? id, auto: true};
  };
  const seat = (handle: string, role: Role, chosen: Seat | null, was: Agent | undefined): Agent => chosen
    ? {...chosen, handle, role, name: providers.find(item => item.id === chosen.provider)?.agent ?? chosen.provider, auto: false}
    : {...(was ?? fallback()), handle, role, auto: true};
  return {
    access: setup.access,
    agents: [
      seat('lead', 'lead', setup.lead, lead),
      ...setup.workers.map((chosen, index) => seat(`worker-${index + 1}`, 'worker', chosen, before(`worker-${index + 1}`) ?? workers[workers.length - 1])),
      ...(setup.review ? [seat('reviewer', 'reviewer', setup.reviewer, before('reviewer') ?? lead)] : []),
    ],
  };
}

/** The seat a model row of the picker gives: the effort and fast mode of the choice before, where the model takes them. */
export function pickModel(current: Seat | null, provider: ProviderId, model: Model): Seat {
  const effort = current && model.efforts.includes(current.effort) ? current.effort : DEFAULT;
  return {provider, model: model.id, effort, fast: model.fast && !!current?.fast};
}
