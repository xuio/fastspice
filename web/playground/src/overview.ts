// Overview strip maths (DOM-free, node:test imports it): min/max decimation per pixel column and
// the mapping between the zoom window on the strip and the plot's x range.

export type XRange = [number, number];

/** The axis transform: log10 on a log x axis, identity otherwise. */
const tx = (x: number, logX: boolean) => (logX ? Math.log10(x) : x);
const fx = (t: number, logX: boolean) => (logX ? 10 ** t : t);

/** Fraction 0..1 (unclamped) of x within the bounds. */
export function toFrac(x: number, b: XRange, logX: boolean): number {
  const t0 = tx(b[0], logX), t1 = tx(b[1], logX);
  return t1 > t0 ? (tx(x, logX) - t0) / (t1 - t0) : 0;
}

/** x at fraction f of the bounds. */
export function fromFrac(f: number, b: XRange, logX: boolean): number {
  const t0 = tx(b[0], logX), t1 = tx(b[1], logX);
  return fx(t0 + f * (t1 - t0), logX);
}

/**
 * Min and max of `ys` per pixel column over the bounds `b` (NaN where a column has no sample).
 * Samples outside the bounds, non-finite values and (log x) x <= 0 are skipped. O(n).
 */
export function decimate(
  xs: ArrayLike<number>,
  ys: ArrayLike<number | null>,
  b: XRange,
  cols: number,
  logX: boolean,
): { min: Float64Array; max: Float64Array } {
  const n = Math.max(0, Math.floor(cols));
  const min = new Float64Array(n).fill(NaN);
  const max = new Float64Array(n).fill(NaN);
  if (n === 0) return { min, max };
  const t0 = tx(b[0], logX), t1 = tx(b[1], logX);
  if (!(t1 > t0)) return { min, max };
  const k = n / (t1 - t0);
  const len = Math.min(xs.length, ys.length);
  for (let i = 0; i < len; i++) {
    const x = xs[i], y = ys[i];
    if (y == null || !Number.isFinite(y) || !Number.isFinite(x) || (logX && x <= 0)) continue;
    const t = tx(x, logX);
    if (t < t0 || t > t1) continue;
    const c = Math.min(n - 1, Math.floor((t - t0) * k));
    if (!(min[c] <= y)) min[c] = y; // NaN-safe: the first sample sets it
    if (!(max[c] >= y)) max[c] = y;
  }
  return { min, max };
}

/** The view window on a strip `width` px wide, in px (clamped to the strip). */
export function windowPx(view: XRange, b: XRange, width: number, logX: boolean): XRange {
  const c = (v: number) => Math.max(0, Math.min(width, v));
  return [c(toFrac(view[0], b, logX) * width), c(toFrac(view[1], b, logX) * width)];
}

/** Keeps a span of fractional width `w` inside 0..1, starting at `f0`. */
function inside(f0: number, w: number): XRange {
  const span = Math.min(1, w);
  const s = Math.max(0, Math.min(1 - span, f0));
  return [s, s + span];
}

/** Drag the window by `dPx`: the same span, shifted, kept inside the bounds. */
export function panWindow(view: XRange, b: XRange, dPx: number, width: number, logX: boolean): XRange {
  const f0 = toFrac(view[0], b, logX), f1 = toFrac(view[1], b, logX);
  const [a, z] = inside(f0 + dPx / width, f1 - f0);
  return [fromFrac(a, b, logX), fromFrac(z, b, logX)];
}

/** Click outside the window: the same span, centred at pixel `px`, kept inside the bounds. */
export function centreWindow(view: XRange, b: XRange, px: number, width: number, logX: boolean): XRange {
  const f0 = toFrac(view[0], b, logX), f1 = toFrac(view[1], b, logX);
  const w = f1 - f0;
  const [a, z] = inside(px / width - w / 2, w);
  return [fromFrac(a, b, logX), fromFrac(z, b, logX)];
}

/**
 * Drag one edge of the window (0 = left, 1 = right) to pixel `px`: zooms x. The other edge
 * stays; the window never gets narrower than `minPx` or leaves the bounds.
 */
export function dragEdge(view: XRange, b: XRange, edge: 0 | 1, px: number, width: number, logX: boolean, minPx = 4): XRange {
  const f0 = toFrac(view[0], b, logX), f1 = toFrac(view[1], b, logX);
  const m = minPx / width;
  const f = Math.max(0, Math.min(1, px / width));
  const [a, z] = edge === 0 ? [Math.min(f, f1 - m), f1] : [f0, Math.max(f, f0 + m)];
  return [fromFrac(Math.max(0, a), b, logX), fromFrac(Math.min(1, z), b, logX)];
}

/** Drag one edge (0 = low value end, 1 = high) by `dPx` from where it was: no jump on grab. */
export function dragEdgeBy(view: XRange, b: XRange, edge: 0 | 1, dPx: number, size: number, logX: boolean, minPx = 4): XRange {
  const at = toFrac(view[edge], b, logX) * size;
  return dragEdge(view, b, edge, at + dPx, size, logX, minPx);
}

// ---- 2-D window (x and y). The strip's y axis: each y scale maps its own full bounds onto the
// strip height (bottom = low value), the same mapping the strip uses to draw that scale's traces.

/** The view rectangle on a `width` x `height` strip in px: x = [left, right], y = [top, bottom]. */
export interface Rect {
  x: XRange;
  y: XRange;
}

/** y value -> strip px (0 = top). Log y maps in log space. Unclamped. */
export function yToPx(v: number, b: XRange, height: number, logY: boolean): number {
  return height - toFrac(v, b, logY) * height;
}

/** The view window as a rectangle, clamped to the strip; y bounds missing = the full height. */
export function windowRect(
  view: { x: XRange; y: XRange | null },
  b: { x: XRange; y: XRange | null },
  width: number,
  height: number,
  logX: boolean,
  logY: boolean,
): Rect {
  const x = windowPx(view.x, b.x, width, logX);
  if (!view.y || !b.y) return { x, y: [0, height] };
  const c = (v: number) => Math.max(0, Math.min(height, v));
  return { x, y: [c(yToPx(view.y[1], b.y, height, logY)), c(yToPx(view.y[0], b.y, height, logY))] };
}

export type Hit = "edge0" | "edge1" | "top" | "bottom" | "inside" | "outside";

/**
 * What a pointer-down at (px, py) does on the rectangle `r`: the nearest edge within `grab` px
 * (left/right zoom x, top/bottom zoom y), else inside/outside. An edge counts only along its
 * own extent (plus the grab margin), so a grab far above the window is "outside".
 */
export function hitRect(px: number, py: number, r: Rect, grab = 5): Hit {
  const inX = px >= r.x[0] - grab && px <= r.x[1] + grab;
  const inY = py >= r.y[0] - grab && py <= r.y[1] + grab;
  const cands: [Hit, number][] = [];
  if (inY) cands.push(["edge0", Math.abs(px - r.x[0])], ["edge1", Math.abs(px - r.x[1])]);
  if (inX) cands.push(["top", Math.abs(py - r.y[0])], ["bottom", Math.abs(py - r.y[1])]);
  let best: Hit | null = null, d = grab;
  for (const [h, dist] of cands) if (dist <= d && (best === null || dist < d)) [best, d] = [h, dist];
  if (best) return best;
  return px > r.x[0] && px < r.x[1] && py > r.y[0] && py < r.y[1] ? "inside" : "outside";
}

/** Pan y by `dPy` screen px (down = lower values). */
export function panY(view: XRange, b: XRange, dPy: number, height: number, logY: boolean): XRange {
  return panWindow(view, b, -dPy, height, logY);
}

/** Centre the y window at screen px `py`, same span. */
export function centreY(view: XRange, b: XRange, py: number, height: number, logY: boolean): XRange {
  return centreWindow(view, b, height - py, height, logY);
}

/** Drag the top (high values) or bottom edge by `dPy` screen px. */
export function dragYEdgeBy(view: XRange, b: XRange, edge: "top" | "bottom", dPy: number, height: number, logY: boolean): XRange {
  return dragEdgeBy(view, b, edge === "top" ? 1 : 0, -dPy, height, logY);
}

/** What a pointer-down at `px` does, given the window `[w0, w1]` in px and an edge grab margin. */
export function hitWindow(px: number, w: XRange, grab = 5): "edge0" | "edge1" | "inside" | "outside" {
  if (Math.abs(px - w[0]) <= grab && Math.abs(px - w[0]) <= Math.abs(px - w[1])) return "edge0";
  if (Math.abs(px - w[1]) <= grab) return "edge1";
  return px > w[0] && px < w[1] ? "inside" : "outside";
}
