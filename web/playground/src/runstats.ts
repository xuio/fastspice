// Pure maths for the run status strip (CPU/RAM/throughput); no DOM, so node:test can import it.

/** One progress sample: wall time (ms since the run started), last x (time axis only), rows so far. */
export interface RunSample {
  t: number;
  x: number | null;
  rows: number;
  /** Number of .step runs seen so far (x restarts at each one). */
  steps: number;
}

export interface Rates {
  /** Simulated seconds per wall-clock second, or null when it cannot be measured. */
  simPerSec: number | null;
  /** Output rows per wall-clock second, or null. */
  rowsPerSec: number | null;
}

/**
 * Rates over the window between two samples. The simulated-time rate needs a time axis on both
 * sides and the same .step run (x restarts at a new step, so the difference would be meaningless).
 */
export function windowRates(prev: RunSample, cur: RunSample): Rates {
  const dt = (cur.t - prev.t) / 1000;
  if (!(dt > 0)) return { simPerSec: null, rowsPerSec: null };
  const dRows = cur.rows - prev.rows;
  const rowsPerSec = dRows >= 0 ? dRows / dt : null;
  let simPerSec: number | null = null;
  if (cur.x !== null && prev.x !== null && cur.steps === prev.steps) {
    const dx = cur.x - prev.x;
    if (dx >= 0 && Number.isFinite(dx)) simPerSec = dx / dt;
  }
  return { simPerSec, rowsPerSec };
}

/**
 * Whole-run averages (a transient starts at t = 0, so x itself is the simulated time). With
 * several .step runs only the row rate is exact; the simulated-time rate is then null.
 */
export function runRates(last: RunSample, elapsedMs: number): Rates {
  const dt = elapsedMs / 1000;
  if (!(dt > 0)) return { simPerSec: null, rowsPerSec: null };
  const simPerSec = last.x !== null && last.steps <= 1 && last.x >= 0 && Number.isFinite(last.x) ? last.x / dt : null;
  return { simPerSec, rowsPerSec: last.rows / dt };
}

/** Bytes as MiB with one decimal ("12.5 MiB"). */
export function mib(bytes: number): string {
  return `${(bytes / 1048576).toFixed(1)} MiB`;
}

/** Compact count rate: 950, 12.3k, 4.56M. */
export function compactRate(v: number): string {
  if (v >= 1e6) return `${(v / 1e6).toPrecision(3)}M`;
  if (v >= 1e3) return `${(v / 1e3).toPrecision(3)}k`;
  return v.toFixed(0);
}

/**
 * Share (0..1) of the window [now - windowMs, now] covered by the given busy intervals
 * ([start, duration] in ms; overlapping intervals are merged).
 */
export function busyShare(tasks: readonly (readonly [number, number])[], now: number, windowMs: number): number {
  if (!(windowMs > 0)) return 0;
  const lo = now - windowMs;
  const spans = tasks
    .map(([s, d]) => [Math.max(lo, s), Math.min(now, s + d)] as const)
    .filter(([a, b]) => b > a)
    .sort((p, q) => p[0] - q[0]);
  let busy = 0;
  let end = -Infinity;
  for (const [a, b] of spans) {
    const from = Math.max(a, end);
    if (b > from) busy += b - from;
    end = Math.max(end, b);
  }
  return Math.min(1, busy / windowMs);
}

/**
 * Main-thread load estimated from animation-frame gaps (fallback where long tasks are not
 * reported): time beyond one frame period counts as busy. An estimate, not a measurement.
 */
export function frameDelayShare(gaps: readonly number[], frameMs: number): number {
  let total = 0;
  let late = 0;
  for (const g of gaps) {
    if (!(g > 0)) continue;
    total += g;
    late += Math.max(0, g - frameMs);
  }
  return total > 0 ? Math.min(1, late / total) : 0;
}
