import type {Access, Agent, Author, Model, Provider, ProviderId, Seat, Team, TeamChoice} from './protocol';

/** What a team may do on this computer: the choices of the team editor and of Settings, where `means` explains one. */
export const ACCESS: {id: Access; label: string; means: string}[] = [
  {id: 'read', label: 'Read only', means: 'Agents may only read.'},
  {id: 'auto', label: 'Auto', means: 'Agents may edit files and run commands in this folder under each CLI\'s own safety mode.'},
  {id: 'full', label: 'Full access', means: 'Nothing is blocked. Agents can change anything on this computer.'},
];

/** "Orchestrator", "Worker 1", "QA": the tag beside an agent's name, from its handle. */
export function roleLabel(handle: string): string {
  if (handle === 'orchestrator') return 'Orchestrator';
  if (handle === 'qa') return 'QA';
  const worker = /^worker-(\d+)$/.exec(handle);
  if (worker) return `Worker ${worker[1]}`;
  return handle;
}

/** The same tag for a message's author, which keeps only the role: workers are told apart by the handle. */
export function authorLabel(author: Author, handle: string): string {
  return author.role === 'worker' ? roleLabel(handle) : author.role === 'qa' ? 'QA' : 'Orchestrator';
}

const seat = (agent: Agent): Seat => ({provider: agent.provider, model: agent.model, effort: agent.effort});

/** What "workstreams.setTeam" takes, from the team a workstream has. */
export function teamChoice(team: Team): TeamChoice {
  const orchestrator = team.agents.find(agent => agent.role === 'orchestrator') ?? team.agents[0];
  const qa = team.agents.find(agent => agent.role === 'qa');
  return {
    orchestrator: seat(orchestrator),
    workers: team.agents.filter(agent => agent.role === 'worker').map(seat),
    qa: qa ? seat(qa) : null,
    access: team.access,
  };
}

/** "Models · 2 Workers · QA" (provider-agnostic; the stacked icons show Orchestrator → Workers → QA). */
export function teamLabel(team: Team): string {
  const workers = team.agents.filter(agent => agent.role === 'worker').length;
  const qa = team.agents.some(agent => agent.role === 'qa');
  return `Models · ${workers} Worker${workers === 1 ? '' : 's'}${qa ? ' · QA' : ''}`;
}

/** Agents ordered strictly by role: orchestrator first, workers in seat order, QA last. */
export function orderedAgents(team: Team): Agent[] {
  const orchestrator = team.agents.filter(agent => agent.role === 'orchestrator');
  const workers = team.agents.filter(agent => agent.role === 'worker');
  const qa = team.agents.filter(agent => agent.role === 'qa');
  return [...orchestrator, ...workers, ...qa];
}

/** Unique providers on the team in strict Orchestrator → Workers → QA order (used for usage rings). */
export function teamProviders(team: Team): ProviderId[] {
  const out: ProviderId[] = [];
  for (const agent of orderedAgents(team)) if (!out.includes(agent.provider)) out.push(agent.provider);
  return out;
}

/** Provider icons for the composer team pill in strict Orchestrator → Workers → QA order. Collapses to one icon
 * when every seat shares the same provider, otherwise keeps Orchestrator, distinct Workers, and QA in order. */
export function teamPillProviders(team: Team): ProviderId[] {
  const ordered = orderedAgents(team);
  const unique = teamProviders(team);
  if (unique.length <= 1) return unique;
  const out: ProviderId[] = [];
  const orchestrator = ordered.find(agent => agent.role === 'orchestrator');
  if (orchestrator) out.push(orchestrator.provider);
  const seenWorkers: ProviderId[] = [];
  for (const worker of ordered.filter(agent => agent.role === 'worker')) {
    if (!seenWorkers.includes(worker.provider)) {
      seenWorkers.push(worker.provider);
      out.push(worker.provider);
    }
  }
  const qa = ordered.find(agent => agent.role === 'qa');
  if (qa) out.push(qa.provider);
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
