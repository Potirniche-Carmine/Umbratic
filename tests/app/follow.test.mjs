import assert from 'node:assert/strict';
import test from 'node:test';
import {createFollow, followOnContentSize, followOnLayout, followOnScroll, pauseFollow, resetFollow} from '../../packages/app/src/follow.ts';

test('starts following and stays following as new content arrives and streams', () => {
  const follow = createFollow();
  assert.equal(follow.following, true);
  assert.equal(followOnLayout(follow, 600).scrollToEnd, true);
  assert.equal(followOnContentSize(follow, 300), true);
  // Grows past the viewport; delayed scroll at 0 keeps following.
  assert.equal(followOnContentSize(follow, 1200), true);
  assert.equal(followOnScroll(follow, 0, 600, 1200).following, true);
  assert.equal(followOnScroll(follow, 600, 600, 1200).following, true);
  // Streaming reply grows content repeatedly.
  for (const h of [1240, 1310, 1480, 1600]) {
    assert.equal(followOnContentSize(follow, h), true);
  }
});

test('stops following on the first real scroll up, and resumes at the bottom', () => {
  const follow = createFollow();
  followOnScroll(follow, 1400, 600, 2000);
  // First step up pauses following even if still close to the end.
  assert.equal(followOnScroll(follow, 1390, 600, 2000).following, false);
  assert.equal(followOnContentSize(follow, 2200), false);
  // Scrolling back down near the end resumes following.
  assert.equal(followOnScroll(follow, 1580, 600, 2200).following, true);
  assert.equal(followOnContentSize(follow, 2300), true);
});

test('subpixel / DPI rounding does not falsely stop following when content grows', () => {
  const follow = createFollow();
  followOnScroll(follow, 1400.5, 600, 2000.5);
  assert.equal(followOnContentSize(follow, 2200), true);
  assert.equal(followOnScroll(follow, 1400, 600, 2200).following, true);
});

test('shrink-then-grow race does not falsely stop following', () => {
  const follow = createFollow();
  followOnScroll(follow, 1400, 600, 2000);
  // Content temporarily shrinks (e.g. reflow or virtual spacer adjustment), clamping scrollTop to 1320.
  assert.equal(followOnContentSize(follow, 1920), true);
  assert.equal(follow.lastY, 1320);
  // Content grows before the throttled scroll event from 1320 arrives.
  assert.equal(followOnContentSize(follow, 2150), true);
  assert.equal(followOnScroll(follow, 1320, 600, 2150).following, true);
});

test('rubber-band overscroll bouncing back during new content does not stop following', () => {
  const follow = createFollow();
  followOnScroll(follow, 1400, 600, 2000);
  // Overscroll past the end.
  assert.equal(followOnScroll(follow, 1430, 600, 2000).following, true);
  // New message arrives while the bounce returns to 1400.
  assert.equal(followOnScroll(follow, 1400, 600, 2200).following, true);
});

test('composer growing and shrinking keeps the chat at the end when following', () => {
  const follow = createFollow();
  followOnScroll(follow, 1400, 600, 2000);
  assert.deepEqual(followOnLayout(follow, 520), {changed: true, scrollToEnd: true});
  assert.deepEqual(followOnLayout(follow, 520), {changed: false, scrollToEnd: false});
  assert.equal(followOnScroll(follow, 1400, 520, 2000).following, true);
  pauseFollow(follow);
  assert.deepEqual(followOnLayout(follow, 600), {changed: true, scrollToEnd: false});
});

test('resetFollow restores following for a new channel while preserving viewHeight', () => {
  const follow = createFollow();
  followOnScroll(follow, 500, 600, 2000);
  pauseFollow(follow);
  resetFollow(follow);
  assert.equal(follow.following, true);
  assert.equal(follow.lastY, 1400);
  assert.equal(follow.contentHeight, 2000);
  assert.equal(follow.viewHeight, 600);
});

test('duplicate scroll event at the same offset does not re-enable following', () => {
  const follow = createFollow();
  followOnScroll(follow, 1400, 600, 2000);
  assert.equal(followOnScroll(follow, 1390, 600, 2000).following, false);
  // RN Web repeats the exact same scroll event after scrolling stops.
  assert.deepEqual(followOnScroll(follow, 1390, 600, 2000), {scrolled: false, following: false});
  // Subpixel jitter at the same spot also leaves following paused.
  assert.deepEqual(followOnScroll(follow, 1390.5, 600, 2000), {scrolled: false, following: false});
  assert.equal(followOnContentSize(follow, 2200), false);
  // Real movement back down near the end resumes following.
  assert.deepEqual(followOnScroll(follow, 1580, 600, 2200), {scrolled: true, following: true});
});

test('switching between equal-height chats pauses on the first upward scroll', () => {
  const follow = createFollow();
  followOnScroll(follow, 1400, 600, 2000);
  // Switch to another chat of the same height; scrollToEnd makes no move and fires no scroll event.
  resetFollow(follow);
  assert.equal(follow.following, true);
  assert.equal(follow.lastY, 1400);
  assert.equal(followOnScroll(follow, 1390, 600, 2000).following, false);
  assert.equal(followOnContentSize(follow, 2200), false);
});

test('pauseFollow stops following for show earlier or unfolding work', () => {
  const follow = createFollow();
  followOnScroll(follow, 1400, 600, 2000);
  pauseFollow(follow);
  assert.equal(followOnContentSize(follow, 2400), false);
});

test('switching A to B to A between equal-height chats with no scroll events still pauses on the first scroll up', () => {
  const follow = createFollow();
  followOnLayout(follow, 600);
  followOnContentSize(follow, 2000);
  followOnScroll(follow, 1400, 600, 2000);
  // B is as tall as A, then back to A: no scroll or content-size events either time.
  resetFollow(follow);
  resetFollow(follow);
  assert.equal(follow.lastY, 1400);
  assert.equal(followOnScroll(follow, 1390, 600, 2000).following, false);
  assert.equal(followOnContentSize(follow, 2200), false);
});
