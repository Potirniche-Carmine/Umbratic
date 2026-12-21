/** Pure helpers for the iPhone app's team editor, DM model list, folders, and usage limits. */
import {dmModels} from '../dms';
import type {Channel, Provider, ProviderId, Seat, TeamSetup} from '../protocol';
import {DEFAULT, MOST_WORKERS} from '../team';

/** From this percentage upward, a usage limit ring and bar turn red. */
export const LIMIT_NEARLY_USED = 90;

/** Appends a worker copying the last worker's seat (or Auto), up to `MOST_WORKERS`. */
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

/** Adds a model to `settings.dmModels`, expanding the implicit defaults first if empty and skipping duplicates. */
export function addDmModel(kept: Seat[], providers: Provider[], seat: Seat): Seat[] {
  const current = dmModels(kept, providers);
  if (current.some(item => item.provider === seat.provider && item.model === seat.model)) return current;
  return [...current, {provider: seat.provider, model: seat.model, effort: seat.effort || 'default', fast: !!seat.fast}];
}

/** Removes a model from `settings.dmModels`, expanding the implicit defaults first if empty. */
export function removeDmModel(kept: Seat[], providers: Provider[], seat: Pick<Seat, 'provider' | 'model'>): Seat[] {
  const current = dmModels(kept, providers);
  return current.filter(item => !(item.provider === seat.provider && item.model === seat.model));
}

/** Unique non-null folder paths already used by channels or DMs, sorted by their last segment. */
export function knownFolders(channels: Channel[]): string[] {
  const seen = new Set<string>();
  for (const channel of channels) {
    if (channel.folder) seen.add(channel.folder);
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
