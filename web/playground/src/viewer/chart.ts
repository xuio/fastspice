// Chart helpers shared by the viewer features (series facts, data building, formatting).
import type { RawPlot } from "fastspice";
import type uPlot from "uplot";
import { COLORS, eng, palette, type Scope } from "../plot";
import { evaluate, type Lookup, type Wave } from "../expr";
import type { SeriesInfo } from "./adapter";
import { stepLookup } from "./at";

export { COLORS, eng };

/** Series facts registered by the viewer's own charts; the main chart uses scope.series. */
const infos = new WeakMap<uPlot, (SeriesInfo | null)[]>();
export function registerInfo(u: uPlot, list: (SeriesInfo | null)[]): void {
  infos.set(u, list);
}

/** Name/step/unit of series i (>= 1) of chart u. */
export function seriesInfo(u: uPlot, i: number, scope: Scope): SeriesInfo {
  const reg = infos.get(u)?.[i];
  if (reg) return reg;
  // a very large stepped plot is drawn as one series over all runs (Scope.steps memory
  // guard): that series is not one run, the run picker must not hide it as "run 1"
  const stepped = (scope.plot?.steps.length ?? 0) > 1 && scope.series.some((s) => s.step > 0 || /@\d+\s*$/.test(s.trace));
  if (u === scope.chart && scope.series[i - 1]) {
    const s = scope.series[i - 1];
    return { name: s.trace, step: stepped ? s.step : null, unit: s.unit === "?" ? "" : s.unit };
  }
  const label = String(u.series[i]?.label ?? "");
  const m = /^(.*?)\s+#(\d+)$/.exec(label);
  return { name: m ? m[1] : label, step: m ? Number(m[2]) - 1 : null, unit: "" };
}

/** Index ranges of the .step runs (one range for an unstepped plot). */
export function stepRanges(p: RawPlot): { start: number; end: number }[] {
  return p.steps.length > 1 ? p.steps : [{ start: 0, end: p.points }];
}

/** Values of a trace for one run [start, end). */
export type PerRun = (trace: string, start: number, end: number) => ArrayLike<number>;

/** PerRun from a whole-trace function (computed once per trace). */
export function perTrace(f: (trace: string) => Float64Array): PerRun {
  const cache = new Map<string, Float64Array>();
  return (t, start, end) => {
    let y = cache.get(t);
    if (!y) cache.set(t, (y = f(t)));
    return y.subarray(start, end);
  };
}

export interface TraceSpec {
  trace: string;
  unit: string;
  /** 0-based run, or null = every run. */
  step: number | null;
}

/**
 * uPlot data for a list of traces: one shared sorted x axis; a stepped plot gets one series per
 * trace and run (nulls where that run has no sample), like the main chart.
 */
export function buildData(p: RawPlot, specs: TraceSpec[], perRun: PerRun) {
  const steps = stepRanges(p);
  let xs: Float64Array;
  let index: Int32Array[] = [];
  if (steps.length > 1) {
    const all = Float64Array.from(p.x).sort();
    const uniq: number[] = [];
    for (const v of all) if (uniq.length === 0 || uniq[uniq.length - 1] !== v) uniq.push(v);
    xs = Float64Array.from(uniq);
    const pos = new Map<number, number>();
    xs.forEach((v, i) => pos.set(v, i));
    index = steps.map((s) => Int32Array.from(p.x.subarray(s.start, s.end), (v) => pos.get(v) ?? 0));
  } else {
    xs = p.x.subarray(0, p.points);
  }
  const data: (ArrayLike<number> | (number | null)[])[] = [xs];
  const info: (SeriesInfo | null)[] = [null];
  for (const spec of specs) {
    steps.forEach((s, si) => {
      if (spec.step != null && spec.step !== si) return;
      const y = perRun(spec.trace, s.start, s.end);
      if (steps.length === 1) data.push(y);
      else {
        const col: (number | null)[] = new Array(xs.length).fill(null);
        for (let j = 0; j < s.end - s.start; j++) col[index[si][j]] = y[j];
        data.push(col);
      }
      info.push({ name: spec.trace, step: steps.length > 1 ? si : null, unit: spec.unit });
    });
  }
  return { data, info };
}

/** Common uPlot axis value formatter. */
export const ticks = (unit = "") => (_u: uPlot, t: number[]) => t.map((v) => (v == null ? "" : eng(v, unit)));

export function sizeOf(el: HTMLElement, minH = 160): { width: number; height: number } {
  const r = el.getBoundingClientRect();
  return { width: Math.max(260, r.width), height: Math.max(minH, r.height) };
}

/** Visible x range of a chart. */
export function visibleX(u: uPlot): [number, number] {
  const s = u.scales.x;
  return [s.min ?? -Infinity, s.max ?? Infinity];
}

/**
 * Colour of a trace identity (signal name + run) from the document's colour map:
 * the same on every chart, view and pane, and fixed while other traces come and go.
 */
export function traceColor(scope: Scope, name: string, step: number | null): string {
  return scope.colors.color(palette(), name, step); // the current theme's --trace0..9
}

/** Complex samples of a trace (raw name, `name@N` or expression); im null for real data. */
export function waveOf(scope: Scope, trace: string): Wave | null {
  const p = scope.plot;
  if (!p) return null;
  const lookup: Lookup = (name) => {
    const at = stepLookup(p, name, (i) => scope.varUnit(i).dim);
    if (at !== undefined) return at;
    const low = name.toLowerCase();
    const i = p.variables.findIndex((v, k) => k > 0 && v.name.toLowerCase() === low);
    return i < 0 ? null : { wave: { re: p.columns[i], im: p.imag ? p.imag[i] : null }, dim: scope.varUnit(i).dim };
  };
  const raw = lookup(trace);
  if (raw) return raw.wave;
  try {
    return evaluate(trace, p.points, lookup).wave;
  } catch {
    return null;
  }
}
