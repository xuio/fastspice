// Pinned reference run (D3): the user pins the shown run; later runs of the deck draw
// the pinned run's values of the same traces as dashed, dimmed "ref" series under the
// current ones. Pure helpers here (matching, resampling, style); Scope (plot.ts) draws them.
// The pin lives in memory only: it survives re-runs, not a page reload.

import type { RawPlot } from "fastspice";

/** Dash pattern of a reference series (CSS px). */
export const REF_DASH = [6, 4];

/** Legend label of the reference series of `trace`. */
export function refLabel(trace: string): string {
  return `${trace} ref`;
}

/**
 * Why `ref` cannot be overlaid on `cur`, or null when it can: the same kind of x axis
 * (name and type), both real or both complex, and neither a .step plot (one ref line per
 * trace; a stepped overlay would need a run match).
 */
export function refMismatch(cur: RawPlot, ref: RawPlot): string | null {
  const a = cur.variables[0], b = ref.variables[0];
  if (!a || !b || a.name.toLowerCase() !== b.name.toLowerCase() || a.type !== b.type) return `the pinned run's x axis is ${b?.name ?? "missing"}, this plot's is ${a?.name ?? "missing"}`;
  if (!!cur.complex !== !!ref.complex) return "one of the plots is complex (AC), the other is not";
  if (cur.steps.length > 1 || ref.steps.length > 1) return "reference overlays are not drawn for .step runs";
  if (ref.points === 0) return "the pinned run has no points";
  return null;
}

/**
 * `y` (sampled at `x`, nondecreasing, first `n` points) at the positions `xs` (ascending):
 * linear interpolation, null outside the pinned run's x range. At a repeated x (a transient
 * breakpoint) the later sample wins, as in the plot.
 */
export function resample(x: ArrayLike<number>, y: ArrayLike<number>, n: number, xs: ArrayLike<number>): (number | null)[] {
  const out: (number | null)[] = new Array(xs.length).fill(null);
  if (n < 1) return out;
  let j = 0;
  for (let i = 0; i < xs.length; i++) {
    const t = xs[i];
    if (!(t >= x[0] && t <= x[n - 1])) continue;
    // advance to the last sample with x <= t
    while (j + 1 < n && x[j + 1] <= t) j++;
    if (x[j] === t || j + 1 >= n) {
      out[i] = y[j];
      continue;
    }
    const x0 = x[j], x1 = x[j + 1];
    const f = x1 > x0 ? (t - x0) / (x1 - x0) : 0;
    out[i] = y[j] + f * (y[j + 1] - y[j]);
  }
  return out;
}

/** The dimmed colour of a reference series: the trace's colour at half opacity. */
export function refStroke(color: string): string {
  const c = color.trim();
  if (/^#[0-9a-f]{6}$/i.test(c)) return `${c}80`;
  if (/^#[0-9a-f]{3}$/i.test(c)) return `#${[...c.slice(1)].map((h) => h + h).join("")}80`;
  const m = /^rgb\(\s*([^)]*?)\s*\)$/i.exec(c);
  if (m) return `rgba(${m[1]}, 0.5)`;
  return c;
}
