/** Formats a token count cleanly for compact UI badges and popovers (e.g. `0`, `950`, `48.2k`, `1.0M`). */
export function formatTokens(tokens: number): string {
  const n = Math.max(0, Math.round(tokens));
  if (n < 1000) return String(n);
  if (n < 1_000_000) {
    const k = n / 1000;
    return k >= 100 ? `${Math.round(k)}k` : `${Number(k.toFixed(1))}k`;
  }
  const m = n / 1_000_000;
  return m >= 10 ? `${Math.round(m)}M` : `${Number(m.toFixed(1))}M`;
}

/** Clamped context-window fill percentage (0–100). */
export function contextPercent(used: number, window: number): number {
  if (!Number.isFinite(used) || !Number.isFinite(window) || window <= 0 || used <= 0) return 0;
  return Math.max(0, Math.min(100, Math.round((used / window) * 100)));
}

/** Prompt cache hit rate (0–100) for the latest model call, or null when no tokens have been sent yet. */
export function cacheHitPercent(used: number, cached: number): number | null {
  if (!Number.isFinite(used) || !Number.isFinite(cached) || used <= 0) return null;
  return Math.max(0, Math.min(100, Math.round((cached / used) * 100)));
}

/** Visual severity tone of context utilization: amber warning from 70%, red danger from 85%. */
export function contextTone(percent: number): 'normal' | 'warn' | 'danger' {
  if (percent >= 85) return 'danger';
  if (percent >= 70) return 'warn';
  return 'normal';
}
