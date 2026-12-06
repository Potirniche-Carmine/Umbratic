import type {Access, Agent, Author, Model, Provider, ProviderId, Seat, Speed, Team, TeamChoice} from './protocol';

/** What a team may do on this computer: the choices of the team editor and of Settings, where `means` explains one. */
export const ACCESS: {id: Access; label: string; means: string}[] = [
  {id: 'read', label: 'Read only', means: 'Agents may only read.'},
  {id: 'auto', label: 'Auto', means: 'Agents may edit files and run commands in this folder under each CLI\'s own safety mode.'},
  {id: 'full', label: 'Full access', means: 'Nothing is blocked. Agents can change anything on this computer.'},
];

/** How fast an automatic team works, as the team editor names it. */
export const SPEEDS: {id: Speed; label: string}[] = [{id: 'fast', label: 'Fast'}, {id: 'balanced', label: 'Balanced'}, {id: 'thorough', label: 'Thorough'}];

/** "Lead", "Worker 1", "Reviewer": the tag beside an agent's name, from its handle. */
export function roleLabel(handle: string): string {
  if (handle === 'lead') return 'Lead';
  if (handle === 'reviewer') return 'Reviewer';
  const worker = /^worker-(\d+)$/.exec(handle);
  if (worker) return `Worker ${worker[1]}`;
  return handle;
}

/** The same tag for a message's author, which keeps only the role: workers are told apart by the handle. */
export function authorLabel(author: Author, handle: string): string {
  return author.role === 'worker' ? roleLabel(handle) : author.role === 'reviewer' ? 'Reviewer' : 'Lead';
}

const seat = (agent: Agent): Seat => ({provider: agent.provider, model: agent.model, effort: agent.effort});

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
  };
}

/** What a CLI does on a team, as the team editor says it of an automatic one: "Lead and reviewer on Fable, workers
 * on Opus". Empty when it has no seat. */
export function seatsOn(team: Team, provider: ProviderId, providers: Provider[]): string {
  const on: {model: string; roles: string[]}[] = [];
  for (const agent of orderedAgents(team)) {
    if (agent.provider !== provider) continue;
    const model = resolvedModel(agent, providers)?.label ?? '';
    const role = agent.role === 'worker' ? 'workers' : agent.role;
    const same = on.find(item => item.model === model);
    if (!same) on.push({model, roles: [role]});
    else if (!same.roles.includes(role)) same.roles.push(role);
  }
  const listed = (roles: string[]) => (roles.length > 2 ? `${roles.slice(0, -1).join(', ')} and ${roles[roles.length - 1]}` : roles.join(' and '));
  const said = on.map(item => (item.model ? `${listed(item.roles)} on ${item.model}` : listed(item.roles))).join(', ');
  return said.charAt(0).toUpperCase() + said.slice(1);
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

/** The model a seat points to, resolving any legacy "default" to the provider's first listed model. */
export function resolvedModel(seat: Pick<Seat, 'provider' | 'model'>, providers: Provider[]): Model | undefined {
  const models = providers.find(provider => provider.id === seat.provider)?.models ?? [];
  return models.find(model => model.id === seat.model) ?? (seat.model === DEFAULT || !seat.model ? models[0] : undefined);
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

/** Clean human summary of an agent's provider, model and effort, e.g. "Claude Fable Extra" or "Grok 4.7 Medium". */
export function agentSummary(agent: Agent, providers: Provider[]): string {
  const model = resolvedModel(agent, providers);
  const modelLabel = model?.label ?? (agent.model && agent.model !== DEFAULT ? agent.model : '');
  const effortId = agent.effort && agent.effort !== DEFAULT && (!model || model.efforts.includes(agent.effort))
    ? agent.effort
    : (model?.efforts.length ? preferredEffort(model.efforts) : '');
  const effortWord = effortId && effortId !== DEFAULT ? (SHORT_EFFORTS[effortId] ?? effortLabel(effortId)) : '';
  const lead = modelLabel && modelLabel.toLowerCase().startsWith(agent.name.toLowerCase()) ? modelLabel : [agent.name, modelLabel].filter(Boolean).join(' ');
  return [lead, effortWord].filter(Boolean).join(' ');
}
