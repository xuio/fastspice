// Pure cursor maths (no DOM, node:test imports it): a cursor is {trace, x} in data space; its y
// is the attached trace interpolated at x (in log10 x on a log x axis), so it follows zoom,
// streaming and the switch to the final .raw. Samples with a null y (a .step run's gaps on the
// merged x grid) are skipped.

export type Ys = ArrayLike<number | null | undefined>;

/** Index of the last sample with xs[i] <= x, clamped to [0, n-1]; -1 for no samples. */
export function bracket(xs: ArrayLike<number>, x: number): number {
  const n = xs.length;
  if (n === 0) return -1;
  if (x < xs[0]) return 0;
  let lo = 0, hi = n - 1;
  if (xs[hi] <= x) return hi;
  while (hi - lo > 1) {
    const m = (lo + hi) >> 1;
    if (xs[m] <= x) lo = m;
    else hi = m;
  }
  return lo;
}

const ok = (v: number | null | undefined): v is number => v != null && Number.isFinite(v);

/** Valid sample range [first, last] (indices with a finite y), or null when there is none. */
function span(xs: ArrayLike<number>, ys: Ys): [number, number] | null {
  const n = Math.min(xs.length, ys.length);
  let a = 0, b = n - 1;
  while (a < n && !ok(ys[a])) a++;
  while (b >= 0 && !ok(ys[b])) b--;
  return a <= b ? [a, b] : null;
}

/**
 * Snap x to the trace: x clamped to the trace's sample range and y interpolated between the
 * neighbouring valid samples (linear, or in log10 x when `logX` and both xs are > 0).
 */
export function snap(xs: ArrayLike<number>, ys: Ys, x: number, logX = false): { x: number; y: number } | null {
  const sp = span(xs, ys);
  if (!sp || !Number.isFinite(x)) return null;
  const [first, last] = sp;
  if (x <= xs[first]) return { x: xs[first], y: ys[first] as number };
  if (x >= xs[last]) return { x: xs[last], y: ys[last] as number };
  let a = bracket(xs, x), b = a + 1;
  while (a > first && !ok(ys[a])) a--;
  while (b < last && !ok(ys[b])) b++;
  const xa = xs[a], xb = xs[b], ya = ys[a] as number, yb = ys[b] as number;
  if (xb === xa) return { x, y: ya };
  const t = logX && xa > 0 && xb > 0 && x > 0 ? Math.log10(x / xa) / Math.log10(xb / xa) : (x - xa) / (xb - xa);
  return { x, y: ya + (yb - ya) * t };
}

/** Snap x to the nearest valid sample: a spectrum of single lines has nothing between them. */
export function snapNearest(xs: ArrayLike<number>, ys: Ys, x: number): { x: number; y: number } | null {
  if (!Number.isFinite(x)) return null;
  let best = -1;
  for (let i = 0; i < Math.min(xs.length, ys.length); i++) {
    if (ok(ys[i]) && (best < 0 || Math.abs(xs[i] - x) < Math.abs(xs[best] - x))) best = i;
  }
  return best < 0 ? null : { x: xs[best], y: ys[best] as number };
}

/**
 * The next valid sample's x strictly beyond x in direction dir (one-sample nudge); a cursor
 * between two samples moves onto the neighbour in that direction. null at the trace's end.
 */
export function stepSample(xs: ArrayLike<number>, ys: Ys, x: number, dir: 1 | -1): number | null {
  const sp = span(xs, ys);
  if (!sp) return null;
  const [first, last] = sp;
  // a cursor that sits on a sample (up to rounding) counts as on it
  const tol = 1e-12 * Math.max(Math.abs(x), Number.MIN_VALUE);
  let i = bracket(xs, x);
  if (dir > 0) {
    if (xs[i] <= x + tol) i++; // on or before x: the next sample is beyond it
    while (i <= last && !ok(ys[i])) i++;
    return i > last ? null : xs[i];
  }
  if (xs[i] >= x - tol) i--; // on the sample (or x before the first): go below it
  while (i >= first && !ok(ys[i])) i--;
  return i < first ? null : xs[i];
}

export interface Deltas {
  dx: number;
  dy: number;
  /** dy/dx; null when dx = 0. */
  slope: number | null;
  /** 1/dx as a frequency, only on a time axis (null otherwise or when dx = 0). */
  freq: number | null;
}

/** Diff (cursor 2 − cursor 1). */
export function deltas(c1: { x: number; y: number }, c2: { x: number; y: number }, timeAxis: boolean): Deltas {
  const dx = c2.x - c1.x, dy = c2.y - c1.y;
  return { dx, dy, slope: dx !== 0 ? dy / dx : null, freq: timeAxis && dx !== 0 ? 1 / Math.abs(dx) : null };
}

/** AC value at x: magnitude in dB and phase in degrees (re and im interpolated separately). */
export function complexAt(xs: ArrayLike<number>, re: ArrayLike<number>, im: ArrayLike<number>, x: number, logX = false): { db: number; deg: number } | null {
  const r = snap(xs, re, x, logX), i = snap(xs, im, x, logX);
  if (!r || !i) return null;
  return { db: 20 * Math.log10(Math.hypot(r.y, i.y)), deg: (Math.atan2(i.y, r.y) * 180) / Math.PI };
}

/** |H| in dB and phase in degrees of one complex sample. */
export function polar(re: number, im: number): { db: number; deg: number } {
  return { db: 20 * Math.log10(Math.hypot(re, im)), deg: (Math.atan2(im, re) * 180) / Math.PI };
}

// ---- curves whose x does not rise (Nyquist): cursors snap to a sample INDEX along the curve.

/**
 * Index of the sample nearest the pointer (px, py) in SCREEN space (`toPx`/`toPy` map data to
 * px, so unequal axis scales count as drawn); non-finite samples are skipped. -1 if none. O(n).
 */
export function nearestPoint(
  xs: ArrayLike<number>,
  ys: ArrayLike<number>,
  toPx: (v: number) => number,
  toPy: (v: number) => number,
  px: number,
  py: number,
): number {
  let best = -1, bd = Infinity;
  const n = Math.min(xs.length, ys.length);
  for (let i = 0; i < n; i++) {
    const sx = toPx(xs[i]), sy = toPy(ys[i]);
    if (!Number.isFinite(sx) || !Number.isFinite(sy)) continue;
    const d = (sx - px) ** 2 + (sy - py) ** 2;
    if (d < bd) [best, bd] = [i, d];
  }
  return best;
}

/**
 * Index of the sample whose x is nearest `x` (any order; ratio distance when all are > 0, as on
 * a frequency axis). The first of equal candidates wins. -1 if there is no finite sample.
 */
export function nearestIndex(xs: ArrayLike<number>, x: number): number {
  let best = -1, bd = Infinity;
  for (let i = 0; i < xs.length; i++) {
    const v = xs[i];
    if (!Number.isFinite(v)) continue;
    const d = v > 0 && x > 0 ? Math.abs(Math.log(v / x)) : Math.abs(v - x);
    if (d < bd) [best, bd] = [i, d];
  }
  return best;
}

/** One step from index `i` in direction `dir`, kept inside 0..n-1 (-1 when n = 0). */
export function stepIndex(i: number, dir: 1 | -1, n: number): number {
  return n > 0 ? Math.max(0, Math.min(n - 1, i + dir)) : -1;
}

/** Phase difference wrapped into (−180°, 180°]. */
export function wrapDeg(d: number): number {
  const w = ((((d + 180) % 360) + 360) % 360) - 180;
  return w === -180 ? 180 : w;
}
