// XY view, pure parts (no DOM; unit-tested in xy.test.ts): the saved X/Y choice, the default
// pick, an example's view hint and the equal-aspect fit. The view itself is in xyview.ts.

/** The XY view's settings: X trace, Y traces (raw names or expressions), equal aspect. */
export interface XySettings {
  x: string;
  y: string[];
  equal: boolean;
}

/** An example's view hint (examples.ts): open the XY view with these traces. */
export interface XyHint {
  mode: "xy";
  x: string;
  y: string[];
}

/**
 * An example that opens in the FFT view: unit dBuV, optional limit lines, the EMI receiver,
 * a fixed time window x = [t0, t1] and the LISN pair [L, N] for the CM / DM split.
 */
export interface FftHint {
  mode: "fft";
  unit?: "dBuV";
  limits?: "cispr32b" | "cispr32a" | "iec61000-6-3-lf";
  receiver?: boolean;
  x?: [number, number];
  lisn?: [string, string];
}

/** An example's preferred view. */
export type ViewHint = XyHint | FftHint;

const low = (s: string) => s.toLowerCase();

/**
 * The traces the XY view draws. A saved choice is kept when its X is one of `names` (Y traces
 * not in `names` are dropped; names compare case-insensitively and come back as in `names`).
 * Otherwise X = the first selected trace and Y = the other selected ones; with fewer than two
 * selected traces the remaining names fill in. Null when there are fewer than two names.
 */
export function pickXy(names: string[], selected: string[], saved?: XySettings): { x: string; y: string[] } | null {
  const find = (n: string) => names.find((m) => low(m) === low(n));
  if (saved) {
    const x = find(saved.x);
    const y = saved.y.map(find).filter((m): m is string => m !== undefined && low(m) !== low(saved.x));
    if (x && y.length) return { x, y };
  }
  const sel = selected.map(find).filter((m): m is string => m !== undefined);
  const order = [...new Set([...sel, ...names])];
  if (order.length < 2) return null;
  const [x, ...rest] = order;
  return { x, y: sel.length >= 2 ? sel.slice(1) : rest.slice(0, 1) };
}

/** Settings after an example's view hint (`equal` is kept; it defaults to on). */
export function applyHint(prev: XySettings | undefined, h: XyHint): XySettings {
  return { x: h.x, y: [...h.y], equal: prev?.equal ?? true };
}

/**
 * Equal aspect: widens the x or the y range (around its centre) so that one unit is the same
 * number of pixels on both axes and both ranges stay inside. `w`, `h` = plot area in px.
 */
export function equalAspect(x: [number, number], y: [number, number], w: number, h: number): { x: [number, number]; y: [number, number] } {
  const sx = x[1] - x[0], sy = y[1] - y[0];
  if (!(w > 0 && h > 0) || !(sx >= 0 && sy >= 0) || sx + sy === 0) return { x, y };
  const per = Math.max(sx / w, sy / h); // units per pixel that fits both spans
  const cx = (x[0] + x[1]) / 2, cy = (y[0] + y[1]) / 2;
  return { x: [cx - (per * w) / 2, cx + (per * w) / 2], y: [cy - (per * h) / 2, cy + (per * h) / 2] };
}

/** Min/max of the finite values of several arrays, padded by `frac` of the span; null if none. */
export function paddedExtent(arrays: ArrayLike<number>[], frac = 0.05): [number, number] | null {
  let lo = Infinity, hi = -Infinity;
  for (const a of arrays) {
    for (let i = 0; i < a.length; i++) {
      const v = a[i];
      if (Number.isFinite(v)) {
        if (v < lo) lo = v;
        if (v > hi) hi = v;
      }
    }
  }
  if (lo > hi) return null;
  const pad = hi > lo ? (hi - lo) * frac : Math.abs(lo) * frac || 1;
  return [lo - pad, hi + pad];
}
