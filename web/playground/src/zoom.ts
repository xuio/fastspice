// Zoom limits shared by the main plot (plot.ts) and the viewer charts (viewer/areazoom.ts).
// Pure math, no DOM: unit-tested in test/zoom.test.ts.

/** A view: x range and a y range per y scale. */
export interface Range {
  x: [number, number];
  y: Record<string, [number, number]>;
}

/** Smallest visible span as a fraction of the full span (keeps clear of float dead zones). */
export const MIN_SPAN = 1e-9;

/**
 * Clamps the range [a, b] to the bounds [lo, hi]: a wider range becomes exactly the bounds
 * (the zoom-out limit), a narrower one keeps its span and is shifted inside (pan stops at the
 * edge), and the span never drops below MIN_SPAN of the bounds (zoom-in floor). `log`: the
 * axis is logarithmic, so spans and shifts are measured in decades (needs lo > 0).
 */
export function clampRange(a: number, b: number, lo: number, hi: number, log = false): [number, number] {
  const lg = log && lo > 0 && hi > 0;
  const T = (v: number) => (lg ? Math.log10(v) : v);
  const I = (v: number) => (lg ? 10 ** v : v);
  const L = T(lo), H = T(hi);
  if (!(H > L) || !Number.isFinite(L) || !Number.isFinite(H)) return [a, b];
  let x0 = T(Math.min(a, b)), x1 = T(Math.max(a, b));
  if (!Number.isFinite(x0) || !Number.isFinite(x1)) return [lo, hi];
  const full = H - L;
  if (x1 - x0 >= full) return [lo, hi];
  const min = full * MIN_SPAN;
  if (x1 - x0 < min) {
    const c = (x0 + x1) / 2;
    x0 = c - min / 2;
    x1 = c + min / 2;
  }
  if (x0 < L) [x0, x1] = [L, x1 + (L - x0)];
  if (x1 > H) [x0, x1] = [x0 - (x1 - H), H];
  // exact ends at the bounds (no round-off past them)
  return [x0 <= L ? lo : I(x0), x1 >= H ? hi : I(x1)];
}

/** Clamps every axis of a view to the bounds view (scales missing from `bounds` stay). */
export function clampView(r: Range, bounds: Range, logX = false, logY = false): Range {
  const y: Record<string, [number, number]> = {};
  for (const [k, v] of Object.entries(r.y)) {
    const b = bounds.y[k];
    y[k] = b ? clampRange(v[0], v[1], b[0], b[1], logY) : v;
  }
  return { x: clampRange(r.x[0], r.x[1], bounds.x[0], bounds.x[1], logX), y };
}

/** Axes a pinch zooms: both by default, Alt/Option = x only, Shift = y only (as the area zoom). */
export type PinchAxes = "xy" | "x" | "y";

export function pinchAxes(m: { altKey?: boolean; shiftKey?: boolean }): PinchAxes {
  return m.altKey ? "x" : m.shiftKey ? "y" : "xy";
}

/**
 * Scales [a, b] by `f` (< 1 = in) around `c`, which keeps its place on screen. `log`: in
 * decades (falls back to linear unless a, b, c > 0). A non-finite `c` means the centre.
 */
export function scaleAround(a: number, b: number, c: number, f: number, log = false): [number, number] {
  const lg = log && a > 0 && b > 0 && c > 0;
  const T = (v: number) => (lg ? Math.log10(v) : v);
  const I = (v: number) => (lg ? 10 ** v : v);
  const A = T(a), B = T(b);
  let C = T(c);
  if (!Number.isFinite(C)) C = (A + B) / 2;
  if (!(f > 0) || !Number.isFinite(f)) return [a, b];
  return [I(C - (C - A) * f), I(C + (B - C) * f)];
}

/**
 * Pinch zoom of a view by one uniform factor `f` around the pointer: x around `at.x`, each y
 * scale around its own value `at.y[k]` at the pointer row (missing = the centre). `axes` limits
 * the zoom to x or y. The caller clamps the result (clampView).
 */
export function pinchView(
  v: Range,
  f: number,
  at: { x?: number; y?: Record<string, number> },
  axes: PinchAxes,
  logX = false,
  logY: (k: string) => boolean = () => false,
): Range {
  const x = axes === "y" ? v.x : scaleAround(v.x[0], v.x[1], at.x ?? NaN, f, logX);
  const y: Record<string, [number, number]> = {};
  for (const [k, [a, b]] of Object.entries(v.y)) y[k] = axes === "x" ? [a, b] : scaleAround(a, b, at.y?.[k] ?? NaN, f, logY(k));
  return { x, y };
}

/**
 * Groups wheel events into gestures for the undo history: `start(t)` is true for the first
 * event after a pause longer than `gap` ms (one undo step per gesture, not per event).
 */
export class GestureClock {
  private last = -Infinity;
  private readonly gap: number;
  constructor(gap = 300) {
    this.gap = gap;
  }
  start(t: number): boolean {
    const s = !(t - this.last <= this.gap);
    this.last = t;
    return s;
  }
}

/** min/max of the finite values (positive only for a log axis); null if there are none. */
export function extent(values: ArrayLike<number | null | undefined>, positive = false): [number, number] | null {
  let lo = Infinity, hi = -Infinity;
  for (let i = 0; i < values.length; i++) {
    const v = values[i];
    if (v == null || !Number.isFinite(v) || (positive && v <= 0)) continue;
    if (v < lo) lo = v;
    if (v > hi) hi = v;
  }
  return lo <= hi ? [lo, hi] : null;
}

/**
 * x-scale `range` for uPlot charts: exactly [min, max], so Fit, reset and zoom show the data
 * extent. uPlot's default for a log x scale (snapLogX = rangeLog(.., fullMags = false)) rounds
 * the max up to the next power of 10 (a last FFT bin at 512 kHz became 1 MHz, an AC sweep to
 * 1.2 MHz became 10 MHz) and the min down to its decade step, and applies that even to an
 * explicit setScale min/max, so every fit and zoom left an empty band at the right edge. A single point gets a decade (log)
 * or +-10 % (linear) around it; no finite data gives [null, null] (uPlot's "no range").
 */
export function exactXRange(min: number | null, max: number | null, log = false): [number | null, number | null] {
  if (min == null || max == null || !Number.isFinite(min) || !Number.isFinite(max)) return [null, null];
  if (max > min) return [min, max];
  const v = min;
  if (log && v > 0) return [v / 10, v * 10];
  const pad = Math.abs(v) * 0.1 || 1;
  return [v - pad, v + pad];
}

/** An auto-range with a margin: `frac` of the span on each side (a ratio on a log axis). */
export function padRange(lo: number, hi: number, frac = 0.05, log = false): [number, number] {
  if (log && lo > 0) {
    const f = hi > lo ? (hi / lo) ** frac : 1.2;
    return [lo / f, hi * f];
  }
  const pad = hi > lo ? (hi - lo) * frac : Math.abs(hi) * frac || 1;
  return [lo - pad, hi + pad];
}
