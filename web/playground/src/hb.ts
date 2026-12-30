// Harmonic balance results (`.hb`): the names of the lines from the run's log, and the waveform
// rebuilt from the lines. No DOM (unit-tested in test/hb.test.ts).
import type { RawPlot } from "fastspice";

/** What the log says about one `.step` point (user guide 4.8, "The lines by name"). */
export interface HbLines {
  /** Hz */
  tones: number[];
  /** The index of every tone per point of the .raw: [2, -1] is 2 f1 - f2. */
  index: number[][];
}

const USED = /^\.hb: tones ([^,]+) Hz, order [^,]+, maxorder \d+, lines (.+)$/;

/** One entry per `.step` point, in order. */
export function parseHbLines(log: string): HbLines[] {
  const out: HbLines[] = [];
  for (const line of log.split(/\r?\n/)) {
    const m = USED.exec(line);
    if (m) out.push({ tones: m[1].split(" ").map(Number), index: m[2].split(" ").map((k) => k.split(":").map(Number)) });
  }
  return out;
}

export const isHb = (p: RawPlot | null | undefined): boolean => p?.plotname === "Harmonic Balance";

const REBUILT = "Waveform from the lines";
/** The waveform `hbWaveform` made: not in the .raw, so the engine's analyses cannot read it. */
export const isRebuilt = (p: RawPlot): boolean => p.plotname.startsWith(REBUILT);

/** [2, -1] -> "2f1-f2", the positive terms first; 0 Hz is "DC". */
export function lineName(k: readonly number[]): string {
  const terms = k.map((v, i) => ({ v, i: i + 1 })).filter((t) => t.v !== 0);
  terms.sort((a, b) => Number(a.v < 0) - Number(b.v < 0) || a.i - b.i);
  const text = terms.map((t, n) => `${t.v < 0 ? "-" : n ? "+" : ""}${Math.abs(t.v) === 1 ? "" : Math.abs(t.v)}f${t.i}`);
  return text.join("") || "DC";
}

/** Names by frequency over all `.step` points; null when the log does not fit the plot. */
export function lineNames(p: RawPlot, log: readonly HbLines[]): Map<number, string> | null {
  if (!isHb(p) || log.length !== p.steps.length) return null;
  const out = new Map<number, string>();
  for (const [n, s] of p.steps.entries()) {
    if (log[n].index.length !== s.end - s.start) return null;
    log[n].index.forEach((k, i) => {
      const f = p.x[s.start + i], name = lineName(k), had = out.get(f);
      // a frequency that is another product at another point has both names
      if (had === undefined) out.set(f, name);
      else if (!had.split(" / ").includes(name)) out.set(f, `${had} / ${name}`);
    });
  }
  return out;
}

/** Lines this far below the largest one of their signal are numerical noise (the solution is good to
 *  about 1e-6 of the largest line): they are not drawn. */
export const LINE_FLOOR = 1e-7;

/** NaN for the lines of a run that are below the floor; `y` are the display values of the plot. */
export function hideSmallLines(p: RawPlot, re: Float64Array, im: Float64Array, y: Float64Array): void {
  for (const s of p.steps) {
    let top = 0;
    for (let k = s.start; k < s.end; k++) top = Math.max(top, Math.hypot(re[k], im[k]) || 0);
    for (let k = s.start; k < s.end; k++) if (!(Math.hypot(re[k], im[k]) > LINE_FLOOR * top)) y[k] = NaN;
  }
}

/** The common period of the tones, s; null without one within 1000 periods of the lowest tone
 *  (the rule of `.hb ... wave`). */
export function commonPeriod(tones: readonly number[]): number | null {
  const low = Math.min(...tones);
  for (let n = 1; n <= 1000; n++) {
    if (tones.every((f) => Math.abs((f / low) * n - Math.round((f / low) * n)) <= 1e-9 * (f / low) * n)) return n / low;
  }
  return null;
}

const MOST_POINTS = 20_000;

/**
 * The settled waveform over `periods` common periods of the tones as a plot of its own, the sum of
 * all lines: x(t) = X(0) + sum Re(X(f) exp(j 2 pi f t)). Tones without a common period: ten periods of
 * the lowest difference or tone. Null when the names do not fit the plot.
 */
export function hbWaveform(p: RawPlot, log: readonly HbLines[], periods: number): RawPlot | null {
  if (!isHb(p) || !p.imag || log.length !== p.steps.length) return null;
  if (p.steps.some((s, n) => log[n].index.length !== s.end - s.start)) return null;
  // `.net ... hb` has one point and no spectrum
  if (p.steps.some((s) => s.end - s.start < 2)) return null;
  const common = log.every((l) => commonPeriod(l.tones) !== null);
  const parts = p.steps.map((s, n) => {
    const f = p.x.subarray(s.start, s.end);
    const time = common ? periods * commonPeriod(log[n].tones)! : (10 * periods) / f[1];
    const points = Math.min(MOST_POINTS, Math.max(256 * periods, Math.ceil(8 * time * f[f.length - 1])) + 1);
    return { s, f, time, points };
  });
  const total = parts.reduce((n, q) => n + q.points, 0);
  const columns = p.variables.map(() => new Float64Array(total));
  const steps: RawPlot["steps"] = [];
  let at = 0;
  for (const { s, f, time, points } of parts) {
    for (let j = 0; j < points; j++) columns[0][at + j] = (time * j) / (points - 1);
    const c = new Float64Array(points), d = new Float64Array(points);
    for (let l = 0; l < f.length; l++) {
      for (let j = 0; j < points; j++) {
        const turns = f[l] * columns[0][at + j], w = 2 * Math.PI * (turns - Math.floor(turns));
        c[j] = Math.cos(w);
        d[j] = Math.sin(w);
      }
      for (let v = 1; v < columns.length; v++) {
        const re = p.columns[v][s.start + l], im = p.imag[v][s.start + l], y = columns[v];
        if (re !== 0 || im !== 0) for (let j = 0; j < points; j++) y[at + j] += re * c[j] - im * d[j];
      }
    }
    steps.push({ start: at, end: at + points });
    at += points;
  }
  const span = common ? (periods === 1 ? "one period" : `${periods} periods`) : "no common period, a part of it";
  return {
    ...p,
    plotname: `${REBUILT} (${span})`,
    flags: p.flags.filter((x) => x !== "complex" && x !== "log").concat("real"),
    variables: p.variables.map((v, i) => (i === 0 ? { ...v, name: "time", type: "time" } : v)),
    points: total,
    complex: false,
    x: columns[0],
    columns,
    imag: null,
    steps,
  };
}

/** The plots of a run with the rebuilt waveforms behind each spectrum. */
export function withWaveforms(plots: readonly RawPlot[], log: string): RawPlot[] {
  const lines = plots.some(isHb) ? parseHbLines(log) : [];
  return plots.flatMap((p) => (isHb(p) ? [p, hbWaveform(p, lines, 1), hbWaveform(p, lines, 3)].filter((x) => x !== null) : [p]));
}

/** A frequency with the digits that tell close tones apart: 100.001 MHz. */
export function lineHz(f: number): string {
  const [d, u] = f >= 1e9 ? [1e9, "GHz"] : f >= 1e6 ? [1e6, "MHz"] : f >= 1e3 ? [1e3, "kHz"] : [1, "Hz"];
  return `${Number((f / d).toPrecision(9))} ${u}`;
}
