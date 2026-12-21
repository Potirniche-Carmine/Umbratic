/**
 * Tracks whether the chat follows new content to the bottom. Starts following when a channel opens, stops on the first
 * real scroll up by the person (or when they unfold work or load earlier messages), and resumes once they scroll back
 * near the bottom. Non-user drops—content shrinking, subpixel rounding, or rubber-band bounce returning from past the
 * end—keep it following.
 */
export type FollowState = {
  following: boolean;
  lastY: number;
  viewHeight: number;
  contentHeight: number;
};

/** Small tolerance so subpixel / fractional-DPI rounding doesn't look like scrolling up. */
const UP_EPSILON = 1;
/** Distance from the end within which a scroll still counts as resting at the end (shrink clamping). */
const END_EPSILON = 2;
/** Distance from the end where scrolling back down resumes following. */
const BOTTOM_MARGIN = 40;

export function createFollow(): FollowState {
  return {following: true, lastY: 0, viewHeight: 0, contentHeight: 0};
}

/**
 * Resets follow state for a newly opened channel while keeping the mounted ScrollView's heights.
 * Seeds `lastY` at the known end, and keeps that end for the next switch, so switching between equal-height chats
 * (where `scrollToEnd` fires no scroll event and the content size does not change) still detects the first upward
 * scroll. A chat of another height reports its size, which moves the end.
 */
export function resetFollow(state: FollowState): void {
  state.following = true;
  state.lastY = state.viewHeight > 0 && state.contentHeight > 0
    ? Math.max(0, state.contentHeight - state.viewHeight)
    : 0;
}

export function pauseFollow(state: FollowState): void {
  state.following = false;
}

/** Records a scroll event. Returns whether the offset moved meaningfully and whether to keep following. */
export function followOnScroll(state: FollowState, y: number, viewHeight: number, contentHeight: number): {scrolled: boolean; following: boolean} {
  const scrolled = Math.abs(y - state.lastY) > UP_EPSILON;
  const prevEnd = state.contentHeight > 0 && state.viewHeight > 0
    ? Math.max(0, state.contentHeight - state.viewHeight)
    : null;
  // Overscroll past the previous end (rubber-band bounce) is not a real position inside the content.
  const effectiveLastY = prevEnd !== null ? Math.min(state.lastY, prevEnd) : state.lastY;
  const end = Math.max(0, contentHeight - viewHeight);

  if (y < effectiveLastY - UP_EPSILON && y < end - END_EPSILON) {
    state.following = false;
  } else if (y > state.lastY + UP_EPSILON && y >= end - BOTTOM_MARGIN) {
    state.following = true;
  }

  state.lastY = y;
  state.viewHeight = viewHeight;
  state.contentHeight = contentHeight;
  return {scrolled, following: state.following};
}

/**
 * Records a content height change. Returns whether the chat should scroll to the end.
 * Clamps `lastY` on shrink so a delayed scroll event from the clamped offset doesn't look like scrolling up.
 */
export function followOnContentSize(state: FollowState, nextContentHeight: number): boolean {
  state.contentHeight = nextContentHeight;
  if (state.viewHeight > 0) {
    const end = Math.max(0, nextContentHeight - state.viewHeight);
    if (state.lastY > end) state.lastY = end;
  }
  return state.following;
}

/**
 * Records a viewport layout height change. Returns whether the height changed and whether to scroll to the end.
 */
export function followOnLayout(state: FollowState, nextViewHeight: number): {changed: boolean; scrollToEnd: boolean} {
  if (nextViewHeight === state.viewHeight) return {changed: false, scrollToEnd: false};
  state.viewHeight = nextViewHeight;
  if (state.contentHeight > 0) {
    const end = Math.max(0, state.contentHeight - nextViewHeight);
    if (state.lastY > end) state.lastY = end;
  }
  return {changed: true, scrollToEnd: state.following};
}
