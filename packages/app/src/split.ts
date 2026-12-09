import type {Workstream} from './protocol';

export type Pane = 'primary' | 'secondary';
export type SplitSide = 'left' | 'right';
export type SplitRect = {x: number; y: number; width: number; height: number};

export const DEFAULT_SPLIT_RATIO = 0.5;
export const MIN_SPLIT_RATIO = 0.28;
export const MAX_SPLIT_RATIO = 0.72;

/** Keeps a split divider ratio within usable bounds for both panes. */
export function clampSplitRatio(ratio: number): number {
  if (!Number.isFinite(ratio)) return DEFAULT_SPLIT_RATIO;
  return Math.max(MIN_SPLIT_RATIO, Math.min(MAX_SPLIT_RATIO, ratio));
}

/**
 * The chat Split view opens beside the open one: the one it showed `last`, while that is still there, so that off and
 * on again changes nothing. Otherwise the next chat in the same folder, going round, then one of another folder.
 * Null when there is only one workstream.
 */
export function pickSplitTarget(
  workstreams: readonly Pick<Workstream, 'id' | 'folderId'>[],
  primaryId: string,
  folderId: string | null,
  last: string | null = null,
): string | null {
  if (last && last !== primaryId && workstreams.some(item => item.id === last)) return last;
  if (folderId) {
    const inFolder = workstreams.filter(item => item.folderId === folderId);
    if (inFolder.length > 1) {
      const index = inFolder.findIndex(item => item.id === primaryId);
      const nextIndex = index >= 0 ? (index + 1) % inFolder.length : 0;
      const candidate = inFolder[nextIndex];
      if (candidate && candidate.id !== primaryId) return candidate.id;
      const other = inFolder.find(item => item.id !== primaryId);
      if (other) return other.id;
    }
  }
  const fallback = workstreams.find(item => item.id !== primaryId);
  return fallback?.id ?? null;
}

/** Reports which half of the chat area a dragged point hovers over, or null when outside. */
export function dropSideForPoint(pointX: number, pointY: number, rect: SplitRect | null): SplitSide | null {
  if (!rect || rect.width <= 0 || rect.height <= 0) return null;
  if (pointX < rect.x || pointX > rect.x + rect.width || pointY < rect.y || pointY > rect.y + rect.height) {
    return null;
  }
  return pointX < rect.x + rect.width / 2 ? 'left' : 'right';
}

/**
 * Computes the resulting primary/secondary pair after dropping `draggedId` onto the left or right half of the chat
 * area, matching VS Code's split-editor drop semantics.
 */
export function applyDropToSplit(
  primaryId: string | null,
  secondaryId: string | null,
  draggedId: string,
  side: SplitSide,
): {primaryId: string; secondaryId: string | null; activePane: Pane} {
  if (!primaryId) return {primaryId: draggedId, secondaryId: null, activePane: 'primary'};
  if (side === 'right') {
    if (draggedId === primaryId) {
      return secondaryId
        ? {primaryId: secondaryId, secondaryId: draggedId, activePane: 'secondary'}
        : {primaryId, secondaryId: null, activePane: 'primary'};
    }
    return {primaryId, secondaryId: draggedId, activePane: 'secondary'};
  }
  // Dropping on the left half:
  if (draggedId === primaryId) return {primaryId, secondaryId, activePane: 'primary'};
  if (draggedId === secondaryId) return {primaryId: draggedId, secondaryId: primaryId, activePane: 'primary'};
  if (!secondaryId) return {primaryId: draggedId, secondaryId: primaryId, activePane: 'primary'};
  return {primaryId: draggedId, secondaryId, activePane: 'primary'};
}

/** Closes one pane of a split view and promotes the remaining chat to the sole primary pane. */
export function closeSplitPane(
  primaryId: string | null,
  secondaryId: string | null,
  paneToClose: Pane,
): {primaryId: string | null; secondaryId: null; activePane: 'primary'} {
  if (paneToClose === 'primary' && secondaryId) {
    return {primaryId: secondaryId, secondaryId: null, activePane: 'primary'};
  }
  return {primaryId, secondaryId: null, activePane: 'primary'};
}

/** Ensures the secondary pane is always a live workstream distinct from the primary pane. */
export function reconcileSplit(primaryId: string | null, secondaryId: string | null, liveIds: Set<string>): string | null {
  if (!secondaryId || secondaryId === primaryId || !liveIds.has(secondaryId)) return null;
  return secondaryId;
}
