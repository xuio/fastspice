// Pure waveform math for the viewer (no DOM). Unit-tested in math.test.ts.

/** A y value array as uPlot holds it: numbers, or null where a series has no sample. */
export type YData = ArrayLike<number | null | undefined>;

export interface AvgRms {
  /** Average over [x0, x1]: integral / width. */
  avg: number;
  /** RMS over [x0, x1]: sqrt(integral of y^2 / width). */
  rms: number;
  /** Integral of y over [x0, x1]. */
  integral: number;
  x0: number;
  x1: number;
}

/**
 * Average, RMS and integral of a piecewise-linear trace over [lo, hi] (clipped to the data).
 * Same quadrature as `.meas AVG/RMS/INTEG` on a single trace: Simpson per segment with the
 * linearly interpolated midpoint, i.e. the trapezoid for y and the exact integral of the linear
 * interpolant squared, (a^2 + ab + b^2) h / 3, for y^2. Segments touching a null are skipped.
 * Returns null when fewer than two finite samples fall in the range.
 */
export function avgRms(x: ArrayLike<number>, y: YData, lo = -Infinity, hi = Infinity): AvgRms | null {
  if (hi < lo) [lo, hi] = [hi, lo];
  let s1 = 0;
  let s2 = 0;
  let width = 0;
  let x0 = Infinity;
  let x1 = -Infinity;
  for (let i = 0; i + 1 < x.length; i++) {
    const xa = x[i];
    const xb = x[i + 1];
    const ya = y[i];
    const yb = y[i + 1];
    if (ya == null || yb == null || !Number.isFinite(ya) || !Number.isFinite(yb)) continue;
    if (!(xb > xa) || xb <= lo || xa >= hi) continue;
    // Clip the segment to [lo, hi] with linear interpolation.
    const ca = Math.max(xa, lo);
    const cb = Math.min(xb, hi);
    const slope = (yb - ya) / (xb - xa);
    const a = ya + slope * (ca - xa);
    const b = ya + slope * (cb - xa);
    const h = cb - ca;
    if (h <= 0) continue;
    s1 += (h * (a + b)) / 2;
    s2 += (h * (a * a + a * b + b * b)) / 3;
    width += h;
    if (ca < x0) x0 = ca;
    if (cb > x1) x1 = cb;
  }
  if (width <= 0) return null;
  return { avg: s1 / width, rms: Math.sqrt(Math.max(0, s2) / width), integral: s1, x0, x1 };
}

export interface Stats {
  min: number;
  max: number;
  pkpk: number;
  avg: number;
  rms: number;
  /** Frequency from mean-level crossings (rising), or null if fewer than two. */
  freq: number | null;
  n: number;
}

/** min/max/avg/RMS/pk-pk/frequency of a trace over [lo, hi]. null when no samples. */
export function stats(x: ArrayLike<number>, y: YData, lo = -Infinity, hi = Infinity): Stats | null {
  let min = Infinity;
  let max = -Infinity;
  let n = 0;
  for (let i = 0; i < x.length; i++) {
    const v = y[i];
    if (x[i] < lo || x[i] > hi || v == null || !Number.isFinite(v)) continue;
    if (v < min) min = v;
    if (v > max) max = v;
    n++;
  }
  if (n === 0) return null;
  const ar = avgRms(x, y, lo, hi);
  const avg = ar ? ar.avg : min;
  return { min, max, pkpk: max - min, avg, rms: ar ? ar.rms : Math.abs(min), freq: crossingFreq(x, y, avg, lo, hi), n };
}

/** Frequency from rising crossings of `level`: (count - 1) / (last - first). */
export function crossingFreq(x: ArrayLike<number>, y: YData, level: number, lo = -Infinity, hi = Infinity): number | null {
  let first = NaN;
  let last = NaN;
  let count = 0;
  for (let i = 0; i + 1 < x.length; i++) {
    const a = y[i];
    const b = y[i + 1];
    if (a == null || b == null || x[i] < lo || x[i + 1] > hi) continue;
    if (a < level && b >= level) {
      const t = x[i] + ((level - a) / (b - a)) * (x[i + 1] - x[i]);
      if (count === 0) first = t;
      last = t;
      count++;
    }
  }
  return count >= 2 && last > first ? (count - 1) / (last - first) : null;
}

/**
 * `V(out)@3` -> { name: "V(out)", step: 3 } (1-based run number). Only a single trace reference
 * (`V(...)`, `I(...)` or a bare name) with an `@N` suffix counts; anything else -> step null.
 */
export function parseStepRef(spec: string): { name: string; step: number | null } {
  const m = /^\s*([A-Za-z_][\w.:$#]*(?:\s*\([^()]*\))?)\s*@\s*(\d+)\s*$/.exec(spec);
  if (!m) return { name: spec.trim(), step: null };
  return { name: m[1].replace(/\s+\(/, "("), step: Number(m[2]) };
}

/**
 * Values of run `step` (0-based) resampled onto every stored point's x by linear interpolation,
 * so `V(out)@1` can be combined point by point with traces of any run (LTspice's `@N`).
 * `runs` are the [start, end) index ranges; x must ascend within each run.
 */
export function atRun(x: ArrayLike<number>, y: ArrayLike<number>, runs: { start: number; end: number }[], step: number): Float64Array {
  const src = runs[step];
  const out = new Float64Array(x.length);
  for (const r of runs) {
    let j = src.start;
    for (let i = r.start; i < r.end; i++) {
      const t = x[i];
      while (j + 1 < src.end - 1 && x[j + 1] < t) j++;
      const xa = x[j];
      const xb = x[Math.min(j + 1, src.end - 1)];
      const ya = y[j];
      const yb = y[Math.min(j + 1, src.end - 1)];
      const f = xb > xa ? Math.min(1, Math.max(0, (t - xa) / (xb - xa))) : 0;
      out[i] = ya + f * (yb - ya);
    }
  }
  return out;
}

/**
 * Replace every `<trace>@N` in an expression by a call-safe identifier and return the references,
 * e.g. `V(out)@2-V(in)@1` -> refs [{name:"V(out)",step:2},{name:"V(in)",step:1}].
 * A trace is `V(...)`, `I(...)` or a bare name.
 */
export function findStepRefs(expr: string): { name: string; step: number; index: number; length: number }[] {
  const out: { name: string; step: number; index: number; length: number }[] = [];
  const re = /([A-Za-z_][\w.:$]*(?:\([^()]*\))?)\s*@\s*(\d+)/g;
  for (let m = re.exec(expr); m; m = re.exec(expr)) {
    out.push({ name: m[1], step: Number(m[2]), index: m.index, length: m[0].length });
  }
  return out;
}

/** Step labels from a .log: the `.step a=1 b=2` lines in run order ("a=1 b=2"). */
export function parseStepLabels(log: string): string[] {
  const out: string[] = [];
  for (const line of log.split(/\r?\n/)) {
    const m = /^\.step\s+(.*\S)\s*$/i.exec(line);
    if (m) out.push(m[1]);
  }
  return out;
}

/** Unwrapped phase in radians of re + j im. */
export function unwrappedPhase(re: ArrayLike<number>, im: ArrayLike<number>): Float64Array {
  const out = new Float64Array(re.length);
  let off = 0;
  for (let i = 0; i < re.length; i++) {
    const p = Math.atan2(im[i], re[i]);
    if (i > 0) {
      const d = p + off - out[i - 1];
      if (d > Math.PI) off -= 2 * Math.PI * Math.round(d / (2 * Math.PI));
      else if (d < -Math.PI) off -= 2 * Math.PI * Math.round(d / (2 * Math.PI));
    }
    out[i] = p + off;
  }
  return out;
}

/**
 * Group delay -d(phase)/d(omega) in seconds, central differences on the unwrapped phase
 * (one-sided at the ends). `f` in Hz.
 */
export function groupDelay(f: ArrayLike<number>, re: ArrayLike<number>, im: ArrayLike<number>): Float64Array {
  const ph = unwrappedPhase(re, im);
  const n = f.length;
  const out = new Float64Array(n);
  for (let i = 0; i < n; i++) {
    const a = Math.max(0, i - 1);
    const b = Math.min(n - 1, i + 1);
    const dw = 2 * Math.PI * (f[b] - f[a]);
    out[i] = dw !== 0 ? -(ph[b] - ph[a]) / dw : NaN;
  }
  return out;
}

/** Physical unit of a trace from its raw variable type or name: "V", "A" or "". */
export function traceUnit(name: string, type?: string): "V" | "A" | "" {
  if (type === "voltage") return "V";
  if (type === "current" || type === "device_current") return "A";
  if (/^v\s*\(/i.test(name)) return "V";
  if (/^i[a-z0-9]*\s*\(/i.test(name)) return "A";
  return "";
}

/**
 * A 1-based run list such as "1-10, 25" -> 0-based run indices (< n), or null if the text is
 * not a valid list. Ranges may run backwards ("10-1"); numbers past n are clipped.
 */
export function parseRunList(text: string, n: number): Set<number> | null {
  const out = new Set<number>();
  const parts = text.split(/[\s,;]+/).filter((s) => s.length > 0);
  if (parts.length === 0) return null;
  for (const part of parts) {
    const m = /^(\d+)(?:-(\d+))?$/.exec(part);
    if (!m) return null;
    const a = Number(m[1]);
    const b = m[2] === undefined ? a : Number(m[2]);
    const lo = Math.max(1, Math.min(a, b));
    const hi = Math.min(n, Math.max(a, b));
    for (let k = lo; k <= hi; k++) out.add(k - 1);
  }
  return out;
}
