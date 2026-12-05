import type {Access, Agent, Author, Provider, ProviderId, Seat, Team, TeamChoice} from './protocol';

/** What a team may do on this computer, as the team editor and Settings word it. */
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

const seat = (agent: Agent): Seat => ({provider: agent.provider, model: agent.model});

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

/** "Claude · 2 Workers · QA". */
export function teamLabel(team: Team): string {
  const orchestrator = team.agents.find(agent => agent.role === 'orchestrator');
  const workers = team.agents.filter(agent => agent.role === 'worker').length;
  const qa = team.agents.some(agent => agent.role === 'qa');
  return `${orchestrator?.name ?? 'Team'} · ${workers} Worker${workers === 1 ? '' : 's'}${qa ? ' · QA' : ''}`;
}

/** The faces on the team pill: the orchestrator's provider, then each other provider on the team once. */
export function teamProviders(team: Team): ProviderId[] {
  const out: ProviderId[] = [];
  for (const agent of team.agents) if (!out.includes(agent.provider)) out.push(agent.provider);
  return out;
}

/** A seat on a provider, on its first model. */
export function seatOn(provider: Provider): Seat {
  return {provider: provider.id, model: provider.models[0]?.id ?? ''};
}

export const MAX_WORKERS = 6;
