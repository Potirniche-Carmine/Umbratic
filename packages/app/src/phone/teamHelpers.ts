/** Pure helpers for the iPhone app's team editor, folders, and usage limits. */
import type {Provider, ProviderId, Seat, TeamSetup} from '../protocol';
import {DEFAULT, MOST_WORKERS} from '../team';

/** From this percentage upward, a usage limit ring and bar turn red. */
export const LIMIT_NEARLY_USED = 90;

/** Appends a worker copying the last worker's seat, up to `MOST_WORKERS`. */
export function addWorkerSeat(setup: TeamSetup): TeamSetup {
  if (setup.workers.length >= MOST_WORKERS) return setup;
  const last = setup.workers[setup.workers.length - 1] ?? null;
  return {...setup, workers: [...setup.workers, last]};
}

/** Removes the worker at `index`, keeping at least one worker. */
export function removeWorkerSeat(setup: TeamSetup, index: number): TeamSetup {
  if (setup.workers.length <= 1 || index < 0 || index >= setup.workers.length) return setup;
  return {...setup, workers: setup.workers.filter((_, at) => at !== index)};
}

/** Sets one worker's seat by index. */
export function setWorkerSeat(setup: TeamSetup, index: number, seat: Seat | null): TeamSetup {
  if (index < 0 || index >= setup.workers.length) return setup;
  return {...setup, workers: setup.workers.map((was, at) => (at === index ? seat : was))};
}

/** Sets every worker to the same seat. */
export function setAllWorkersSeat(setup: TeamSetup, seat: Seat | null): TeamSetup {
  return {...setup, workers: setup.workers.map(() => seat)};
}

/** Turns review on or off, restoring `lastReviewer` when turned back on. */
export function toggleReview(setup: TeamSetup, on: boolean, lastReviewer: Seat | null): TeamSetup {
  return on ? {...setup, review: true, reviewer: lastReviewer} : {...setup, review: false};
}

/** Sets the reviewer's seat and ensures review is on. */
export function setReviewerSeat(setup: TeamSetup, seat: Seat | null): TeamSetup {
  return {...setup, review: true, reviewer: seat};
}

/** Unique non-null folder paths already used by projects or chats, sorted by their last segment. */
export function knownFolders(items: {folder: string | null}[]): string[] {
  const seen = new Set<string>();
  for (const item of items) {
    if (item.folder) seen.add(item.folder);
  }
  return [...seen].sort((a, b) => {
    const baseA = a.split(/[\\/]+/).filter(Boolean).pop() ?? a;
    const baseB = b.split(/[\\/]+/).filter(Boolean).pop() ?? b;
    return baseA.localeCompare(baseB) || a.localeCompare(b);
  });
}

/** Effort choices shown in the iPhone model picker: `Default` first, matching desktop `ModelPicker`. */
export function modelEffortOptions(efforts: string[]): string[] {
  return efforts.length ? [DEFAULT, ...efforts.filter(effort => effort !== DEFAULT)] : [];
}

/** Whether any provider should show a usage limit ring on the phone. */
export function hasAnyLimitRing(providers: Provider[]): boolean {
  return providers.some(provider => provider.tellsLimits && (provider.signedIn || !!provider.wasConnected));
}

/** The ink colour for a provider's usage limit ring or bar, turning `danger` at or above `LIMIT_NEARLY_USED`. */
export function limitRingColor(
  providerId: ProviderId,
  used: number,
  palette: {danger: string; text: string; claude: string; antigravityRing: string},
): string {
  if (used >= LIMIT_NEARLY_USED) return palette.danger;
  return providerId === 'claude' ? palette.claude : providerId === 'antigravity' ? palette.antigravityRing : palette.text;
}

/** Drops screens whose project, chat or automation is gone once the snapshot is loaded, and any model picker opened over one. */
export function pruneScreens<S extends {kind: string; projectId?: string; channelId?: string; automationId?: string}>(
  screens: S[],
  state: {projectIds: ReadonlySet<string>; channelIds: ReadonlySet<string>; automationIds: ReadonlySet<string>; hasOpenChannel: boolean; creatingChat: boolean},
): S[] {
  const kept: S[] = [];
  let prevKept = true;
  for (const screen of screens) {
    let keep = true;
    if (screen.kind === 'project' || screen.kind === 'notes' || screen.kind === 'dmChats') keep = screen.projectId !== undefined && state.projectIds.has(screen.projectId);
    else if (screen.kind === 'chat') keep = state.hasOpenChannel || state.creatingChat;
    else if (screen.kind === 'team' || screen.kind === 'task') keep = screen.channelId !== undefined && state.channelIds.has(screen.channelId);
    else if (screen.kind === 'automation') keep = screen.automationId !== undefined && state.automationIds.has(screen.automationId);
    else if (screen.kind === 'model') keep = prevKept;
    if (keep) kept.push(screen);
    prevKept = keep;
  }
  return kept.length === screens.length ? screens : kept;
}

/** Removes a model from the Direct Messages list by provider and model id. */
export function removeDmModel(list: Seat[], target: Pick<Seat, 'provider' | 'model'>): Seat[] {
  return list.filter(seat => !(seat.provider === target.provider && seat.model === target.model));
}
