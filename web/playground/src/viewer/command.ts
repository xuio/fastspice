// the command window (the "Add trace" input). A line is either a trace expression (as
// before) or a command: help, plot / fft / emc / stft (open or add to a pane), rms / avg / min / max /
// pp / integ over a range, four (.four-style Fourier analysis with THD), clear. Parser and the
// measurement math only; no imports at run time (node --test loads it directly), the viewer
// (index.ts, measure.ts) executes the commands.

export type WindowName = "rect" | "hann" | "hamming" | "blackman";
export const WINDOW_NAMES: WindowName[] = ["rect", "hann", "hamming", "blackman"];
/** The spectrogram's windows (fft.ts STFT_WINDOWS) and resolution presets (settings.ts STFT_PRESETS). */
export const STFT_WINDOW_NAMES: string[] = ["bh4", "kaiser", "flattop", "hann", "blackman", "hamming", "rect"];
export type StftPresetId = "auto" | "edges" | "harmonics" | "b9k" | "cd120k" | "custom";
export const STFT_PRESET_IDS: StftPresetId[] = ["auto", "edges", "harmonics", "b9k", "cd120k", "custom"];
export type MeasFn = "rms" | "avg" | "min" | "max" | "pp" | "integ";
export const MEAS_FNS: MeasFn[] = ["rms", "avg", "min", "max", "pp", "integ"];
/** Pane target: 0-based pane index, or null = a new pane. */
export type PaneTarget = number | null;

export type Command =
  | { kind: "help" }
  | { kind: "clear" }
  | { kind: "trace"; expr: string }
  | { kind: "plot"; trace: string; pane: PaneTarget }
  | { kind: "fft"; type: "fft" | "emc"; trace: string; window: WindowName; n: number; range: [number, number] | null; pane: PaneTarget }
  | { kind: "stft"; traces: string[]; window?: string; len?: number; rbw?: number; overlap?: number; preset?: StftPresetId; show?: "level" | "floor" | "change"; pool?: "mean" | "max"; pad?: number; marks?: number; scale?: "rel" | "abs" | "limit"; masks?: boolean; fmax?: number | "auto"; pane: PaneTarget }
  | { kind: "edge"; traces: string[]; edge: EdgeCmdOpts; pane: PaneTarget }
  | { kind: "meas"; fn: MeasFn; trace: string; range: [number, number] | null }
  | { kind: "four"; f0: number; trace: string; nharm: number; nper: number; range: [number, number] | null };

/** edge command options (edge.ts EdgeOpts fields; null = auto). */
export interface EdgeCmdOpts {
  trig?: string;
  dir?: "rise" | "fall" | "both";
  thr?: number | null;
  hyst?: number;
  spacing?: number;
  delay?: number | null;
  len?: number | null;
  modes?: number;
  band?: number | null;
  maxTrans?: number | null;
}

export type Parsed = { ok: true; cmd: Command } | { ok: false; error: string };

export const HELP = [
  "Commands (anything else is added as a trace expression):",
  "  plot V(x) [pane=N]                       waveform pane (new, or add to pane N)",
  "  fft V(x) [window=hann|rect|hamming|blackman] [n=4096] [from to] [pane=N]",
  "  emc V(x) [from to] [pane=N]              EMC receiver pane (dBµV, CISPR 32 B limits)",
  "  stft V(x) [I(y) ...] [preset=custom|auto|edges|harmonics|b9k|cd120k] [window=hann] [len=20u|rbw=9k] [overlap=75]",
  "       [show=level|floor|change] [pool=mean|max] [pad=1|2|4|8] [marks=10|off] [scale=rel|abs|limit] [masks=on|off]",
  "       [fmax=nyquist|auto|50meg] [pane=N]  spectrogram pane",
  "  edge V(x) [I(y) ...] [trig=V(g)] [dir=rise|fall|both] [thr=auto|2.5] [hyst=10%] [spacing=0]",
  "       [delay=auto|5n] [len=auto|200n] [modes=1..4] [maxtrans=auto|0|100n] [band=hyst|20%] [pane=N]",
  "                                           edge ringing pane (ring f, ζ, Q, rise, overshoot per edge and trace)",
  "  rms|avg|min|max|pp|integ V(x) [from to]  measurement per shown run (Measure panel)",
  "  four f0 [nharm [nper]] V(x) [from to]    Fourier analysis + THD like .four (default 9 harmonics,",
  "                                           last period of each run; with from to: whole periods ending at to)",
  "  clear                                    remove the command results",
  "Numbers take SPICE suffixes (1m, 2.5u, 10k, 1meg); quote a trace with spaces: \"V(a) - V(b)\".",
].join("\n");

const SUFFIX: Record<string, number> = { t: 1e12, g: 1e9, meg: 1e6, k: 1e3, m: 1e-3, u: 1e-6, "µ": 1e-6, n: 1e-9, p: 1e-12, f: 1e-15 };

/** A SPICE number (`5m`, `1.5u`, `2e-3`, `10k`, `1meg`, `1ms`); null if it is not one. */
export function spiceNum(s: string): number | null {
  const m = /^([+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)(meg|[tgkmuµnpf])?[a-zµ]*$/i.exec(s);
  if (!m) return null;
  const v = Number(m[1]) * (m[2] ? SUFFIX[m[2].toLowerCase()] : 1);
  return Number.isFinite(v) ? v : null;
}

/** Split at whitespace outside parentheses and double quotes (quotes removed). */
export function tokenize(s: string): string[] | { error: string } {
  const out: string[] = [];
  let cur = "";
  let depth = 0;
  let quote = false;
  let has = false;
  for (const ch of s) {
    if (quote) {
      if (ch === '"') quote = false;
      else cur += ch;
      continue;
    }
    if (ch === '"') {
      quote = true;
      has = true;
      continue;
    }
    if (ch === "(") depth++;
    if (ch === ")") depth = Math.max(0, depth - 1);
    if (/\s/.test(ch) && depth === 0) {
      if (has || cur) out.push(cur);
      cur = "";
      has = false;
      continue;
    }
    cur += ch;
  }
  if (quote) return { error: "unclosed quote" };
  if (has || cur) out.push(cur);
  return out;
}

const COMMANDS = new Set(["help", "?", "clear", "plot", "fft", "emc", "stft", "edge", "four", "thd", ...MEAS_FNS]);

/** True if the line starts with a command word (otherwise it is a trace expression). */
export function isCommand(line: string): boolean {
  const w = /^\s*([a-z?]+)(?:\s|$)/i.exec(line);
  return !!w && COMMANDS.has(w[1].toLowerCase());
}

const fail = (error: string): Parsed => ({ ok: false, error });

export function parseCommand(line: string): Parsed {
  const text = line.trim();
  if (!text) return fail("empty command (type help)");
  if (!isCommand(text)) return { ok: true, cmd: { kind: "trace", expr: text } };
  const toks = tokenize(text);
  if (!Array.isArray(toks)) return fail(toks.error);
  const word = toks[0].toLowerCase();
  const opts = new Map<string, string>();
  const pos: string[] = [];
  for (const t of toks.slice(1)) {
    const m = /^([a-z]+)=(.*)$/i.exec(t);
    if (m) {
      const k = m[1].toLowerCase();
      if (opts.has(k)) return fail(`${k}= given twice`);
      opts.set(k, m[2]);
    } else pos.push(t);
  }
  const allow = (...keys: string[]): string | null => {
    for (const k of opts.keys()) if (!keys.includes(k)) return `${word}: unknown option ${k}= (type help)`;
    return null;
  };
  const pane = (): PaneTarget | string => {
    const v = opts.get("pane");
    if (v === undefined || v.toLowerCase() === "new") return null;
    const n = Number(v);
    return Number.isInteger(n) && n >= 1 && n <= 16 ? n - 1 : `pane=${v}: give a pane number 1..16 or new`;
  };
  const range = (rest: string[]): [number, number] | null | string => {
    if (rest.length === 0) return null;
    if (rest.length !== 2) return `${word}: give the range as two numbers "from to" (got ${rest.join(" ")})`;
    const a = spiceNum(rest[0]);
    const b = spiceNum(rest[1]);
    if (a == null) return `${word}: ${rest[0]} is not a number`;
    if (b == null) return `${word}: ${rest[1]} is not a number`;
    if (!(b > a)) return `${word}: the range end must be after its start`;
    return [a, b];
  };
  const traceAt = (i: number): string | null => (pos[i] !== undefined && pos[i].trim() ? pos[i].trim() : null);

  if (word === "help" || word === "?") return { ok: true, cmd: { kind: "help" } };
  if (word === "clear") {
    if (pos.length || opts.size) return fail("clear takes no arguments");
    return { ok: true, cmd: { kind: "clear" } };
  }
  if (word === "plot") {
    const e = allow("pane");
    if (e) return fail(e);
    const tr = traceAt(0);
    if (!tr || pos.length > 1) return fail("plot: give one trace, e.g. plot V(out) pane=2");
    const pn = pane();
    if (typeof pn === "string") return fail(pn);
    return { ok: true, cmd: { kind: "plot", trace: tr, pane: pn } };
  }
  if (word === "fft" || word === "emc") {
    const e = word === "fft" ? allow("window", "n", "pane") : allow("pane");
    if (e) return fail(e);
    const tr = traceAt(0);
    if (!tr) return fail(`${word}: give a trace, e.g. ${word} V(out)`);
    const w = (opts.get("window") ?? "hann").toLowerCase();
    const win = w === "rectangular" || w === "none" ? "rect" : w;
    if (!WINDOW_NAMES.includes(win as WindowName)) return fail(`window=${w}: use ${WINDOW_NAMES.join(", ")}`);
    let n = 0;
    if (opts.has("n")) {
      const v = spiceNum(opts.get("n")!);
      if (v == null || !Number.isInteger(v) || v < 256 || v > 1 << 20 || (v & (v - 1)) !== 0) return fail(`n=${opts.get("n")}: a power of two from 256 to 1048576`);
      n = v;
    }
    const r = range(pos.slice(1));
    if (typeof r === "string") return fail(r);
    const pn = pane();
    if (typeof pn === "string") return fail(pn);
    return { ok: true, cmd: { kind: "fft", type: word, trace: tr, window: win as WindowName, n, range: r, pane: pn } };
  }
  if (word === "stft") {
    const e = allow("window", "len", "rbw", "overlap", "preset", "show", "pool", "pad", "marks", "scale", "masks", "fmax", "pane");
    if (e) return fail(e);
    const traces = pos.map((t) => t.trim()).filter(Boolean);
    if (!traces.length) return fail("stft: give one or more traces, e.g. stft V(sw) I(L1)");
    let window: string | undefined;
    if (opts.has("window")) {
      const w = opts.get("window")!.toLowerCase();
      const win = w === "rectangular" || w === "none" ? "rect" : w === "blackman-harris" || w === "bh" ? "bh4" : w === "flat-top" ? "flattop" : w;
      if (!STFT_WINDOW_NAMES.includes(win)) return fail(`window=${w}: use ${STFT_WINDOW_NAMES.join(", ")}`);
      window = win;
    }
    const pick = <T extends string>(k: string, list: readonly T[]): T | undefined | string => {
      if (!opts.has(k)) return undefined;
      const v = opts.get(k)!.toLowerCase();
      return (list as readonly string[]).includes(v) ? (v as T) : `${k}=${v}: use ${list.join(", ")}`;
    };
    const preset = pick("preset", STFT_PRESET_IDS);
    const show = pick("show", ["level", "floor", "change"] as const);
    const pool = pick("pool", ["mean", "max"] as const);
    const scale = pick("scale", ["rel", "abs", "limit"] as const);
    for (const v of [preset, show, pool, scale]) if (typeof v === "string" && v.includes("=")) return fail(v);
    let len: number | undefined;
    if (opts.has("len")) {
      const v = opts.get("len")!.toLowerCase();
      const n = v === "auto" ? 0 : spiceNum(v);
      if (n == null || !(n >= 0) || !Number.isFinite(n)) return fail(`len=${v}: a time (e.g. 20u) or auto`);
      len = n;
    }
    let rbw: number | undefined;
    if (opts.has("rbw")) {
      // resolution bandwidth (Hz); the view sets length = ENBW / rbw for the pane's window
      const v = opts.get("rbw")!.toLowerCase();
      const n = spiceNum(v.replace(/hz$/, ""));
      if (n == null || !(n > 0) || !Number.isFinite(n)) return fail(`rbw=${v}: a frequency (e.g. 9k)`);
      if (len !== undefined) return fail("stft: give len= or rbw=, not both");
      rbw = n;
    }
    let pad: number | undefined;
    if (opts.has("pad")) {
      pad = Number(opts.get("pad")!.replace(/^x/i, ""));
      if (![1, 2, 4, 8].includes(pad)) return fail(`pad=${opts.get("pad")}: use 1, 2, 4 or 8`);
    }
    let marks: number | undefined;
    if (opts.has("marks")) {
      const v = opts.get("marks")!.toLowerCase();
      marks = v === "off" || v === "0" ? 0 : Number(v.replace(/db$/, ""));
      if (!(marks >= 0 && marks <= 60)) return fail(`marks=${v}: dB above the local floor (e.g. 10) or off`);
    }
    // masks and the f-max rule (the masks / auto f-max are opt-in)
    let masks: boolean | undefined;
    if (opts.has("masks")) {
      const v = opts.get("masks")!.toLowerCase();
      if (!["on", "off", "1", "0"].includes(v)) return fail(`masks=${v}: use on or off`);
      masks = v === "on" || v === "1";
    }
    let fmax: number | "auto" | undefined;
    if (opts.has("fmax")) {
      const v = opts.get("fmax")!.toLowerCase();
      const n = v === "auto" ? "auto" : v === "nyquist" || v === "nyq" ? 0 : spiceNum(v.replace(/hz$/, ""));
      if (n == null || (n !== "auto" && !(n >= 0 && Number.isFinite(n)))) return fail(`fmax=${v}: nyquist, auto or a frequency (e.g. 50meg)`);
      fmax = n;
    }
    let overlap: number | undefined;
    if (opts.has("overlap")) {
      const v = Number(opts.get("overlap")!.replace(/%$/, ""));
      if (![0, 50, 75, 87.5].includes(v)) return fail(`overlap=${opts.get("overlap")}: use 0, 50, 75 or 87.5`);
      overlap = v / 100;
    }
    const pn = pane();
    if (typeof pn === "string") return fail(pn);
    return { ok: true, cmd: { kind: "stft", traces, window, len, rbw, overlap, preset: preset as StftPresetId | undefined, show: show as "level" | "floor" | "change" | undefined, pool: pool as "mean" | "max" | undefined, pad, marks, scale: scale as "rel" | "abs" | "limit" | undefined, masks, fmax, pane: pn } };
  }
  if (word === "edge") {
    const e = allow("trig", "dir", "thr", "hyst", "spacing", "delay", "len", "modes", "maxtrans", "band", "pane");
    if (e) return fail(e);
    const traces = pos.map((t) => t.trim()).filter(Boolean);
    if (!traces.length) return fail("edge: give one or more traces, e.g. edge V(drain) trig=V(gate)");
    const eo: EdgeCmdOpts = {};
    const time = (k: string, auto: boolean, min: number): number | null | string => {
      const v = opts.get(k)!.toLowerCase();
      if (auto && v === "auto") return null;
      const n = spiceNum(v);
      return n != null && Number.isFinite(n) && n >= min ? n : `${k}=${v}: a time (e.g. 20n)${auto ? " or auto" : ""}`;
    };
    if (opts.has("trig")) eo.trig = opts.get("trig")!.trim();
    if (opts.has("dir")) {
      const d = opts.get("dir")!.toLowerCase();
      const m = d === "rising" || d === "r" ? "rise" : d === "falling" || d === "f" ? "fall" : d;
      if (m !== "rise" && m !== "fall" && m !== "both") return fail(`dir=${d}: use rise, fall or both`);
      eo.dir = m;
    }
    if (opts.has("thr")) {
      const v = opts.get("thr")!.toLowerCase();
      const n = v === "auto" ? null : spiceNum(v);
      if (n === undefined || (n !== null && !Number.isFinite(n)) || (v !== "auto" && n === null)) return fail(`thr=${v}: a level (e.g. 2.5) or auto`);
      eo.thr = n;
    }
    if (opts.has("hyst")) {
      const v = opts.get("hyst")!;
      const n = Number(v.replace(/%$/, ""));
      if (!(n > 0 && n <= 100)) return fail(`hyst=${v}: a percentage of the level span, e.g. 10%`);
      eo.hyst = n / 100;
    }
    for (const [k, auto, min] of [["spacing", false, 0], ["delay", true, -1e6], ["len", true, 1e-300]] as const) {
      if (!opts.has(k)) continue;
      const v = time(k, auto, min);
      if (typeof v === "string") return fail(v);
      if (k === "spacing") eo.spacing = v ?? 0;
      else eo[k] = v;
    }
    if (opts.has("maxtrans")) {
      const v = time("maxtrans", true, 0);
      if (typeof v === "string") return fail(v);
      eo.maxTrans = v;
    }
    if (opts.has("band")) {
      const v = opts.get("band")!.toLowerCase();
      const n = Number(v.replace(/%$/, ""));
      if (v !== "hyst" && !(n > 0 && n < 50)) return fail(`band=${v}: hyst (the hysteresis band) or a percentage below 50, e.g. 20% (20 % .. 80 % of base .. top)`);
      eo.band = v === "hyst" ? null : n / 100;
    }
    if (opts.has("modes")) {
      const n = Number(opts.get("modes"));
      if (!Number.isInteger(n) || n < 1 || n > 4) return fail(`modes=${opts.get("modes")}: 1 to 4`);
      eo.modes = n;
    }
    const pn = pane();
    if (typeof pn === "string") return fail(pn);
    return { ok: true, cmd: { kind: "edge", traces, edge: eo, pane: pn } };
  }
  if ((MEAS_FNS as string[]).includes(word)) {
    const e = allow();
    if (e) return fail(e);
    const tr = traceAt(0);
    if (!tr) return fail(`${word}: give a trace, e.g. ${word} V(out) 1m 2m`);
    const r = range(pos.slice(1));
    if (typeof r === "string") return fail(r);
    return { ok: true, cmd: { kind: "meas", fn: word as MeasFn, trace: tr, range: r } };
  }
  // four / thd: f0 [nharm [nper]] trace [from to]  (or nharm= / nper= options)
  const e = allow("nharm", "nper");
  if (e) return fail(e);
  const f0 = pos[0] !== undefined ? spiceNum(pos[0]) : null;
  if (f0 == null || !(f0 > 0)) return fail(`${word}: give the fundamental frequency first, e.g. ${word} 1k V(out)`);
  let i = 1;
  const nums: number[] = [];
  while (i < pos.length && nums.length < 2 && spiceNum(pos[i]) != null && i + 1 < pos.length) nums.push(spiceNum(pos[i++])!);
  const tr = traceAt(i);
  if (!tr) return fail(`${word}: give a trace after the frequency, e.g. ${word} 1k V(out)`);
  const int = (v: number | undefined, key: string, def: number, max: number): number | string => {
    const o = opts.get(key);
    const x = o !== undefined ? spiceNum(o) : v;
    if (x === undefined || x === null) return o !== undefined ? `${key}=${o} is not a number` : def;
    return Number.isInteger(x) && x >= 1 && x <= max ? x : `${key}: a whole number from 1 to ${max}`;
  };
  if (nums.length >= 1 && opts.has("nharm")) return fail("nharm given twice");
  if (nums.length >= 2 && opts.has("nper")) return fail("nper given twice");
  const nharm = int(nums[0], "nharm", 9, 100);
  if (typeof nharm === "string") return fail(nharm);
  const nper = int(nums[1], "nper", 1, 10000);
  if (typeof nper === "string") return fail(nper);
  const r = range(pos.slice(i + 1));
  if (typeof r === "string") return fail(r);
  if (r && opts.has("nper")) return fail(`${word}: give either nper or a range`);
  return { ok: true, cmd: { kind: "four", f0, trace: tr, nharm, nper, range: r } };
}

/** The canonical text of a stored measurement command (its key and row label). */
export function commandText(c: Command): string {
  const rg = (r: [number, number] | null) => (r ? ` ${r[0]} ${r[1]}` : "");
  const q = (t: string) => (/\s/.test(t) ? `"${t}"` : t);
  if (c.kind === "meas") return `${c.fn} ${q(c.trace)}${rg(c.range)}`;
  if (c.kind === "four") return `four ${c.f0} ${c.nharm}${c.range ? "" : ` ${c.nper}`} ${q(c.trace)}${rg(c.range)}`;
  return "";
}

// ---- measurement math (x ascending within a run; linear interpolation between samples) ----

export interface RangeStats {
  min: number;
  max: number;
  /** Integral over the covered x span (trapezoid of the linear interpolant). */
  integ: number;
  /** Covered x span. */
  width: number;
}

/** Min, max and integral of the piecewise linear (x, y) clipped to [lo, hi]; null if no data there. */
export function rangeStats(x: ArrayLike<number>, y: ArrayLike<number>, lo = -Infinity, hi = Infinity): RangeStats | null {
  let min = Infinity;
  let max = -Infinity;
  let integ = 0;
  let width = 0;
  const take = (v: number) => {
    if (v < min) min = v;
    if (v > max) max = v;
  };
  for (let i = 0; i < x.length; i++) {
    if (x[i] >= lo && x[i] <= hi && Number.isFinite(y[i])) take(y[i]);
    if (i + 1 >= x.length) break;
    const xa = x[i];
    const xb = x[i + 1];
    const ya = y[i];
    const yb = y[i + 1];
    if (!Number.isFinite(ya) || !Number.isFinite(yb) || !(xb > xa) || xb <= lo || xa >= hi) continue;
    const ca = Math.max(xa, lo);
    const cb = Math.min(xb, hi);
    const s = (yb - ya) / (xb - xa);
    const a = ya + s * (ca - xa);
    const b = ya + s * (cb - xa);
    take(a);
    take(b);
    integ += ((cb - ca) * (a + b)) / 2;
    width += cb - ca;
  }
  return max >= min ? { min, max, integ, width } : null;
}

/** One measurement over [lo, hi]; RMS and average are integral based (like .meas RMS / AVG). */
export function measure(fn: MeasFn, x: ArrayLike<number>, y: ArrayLike<number>, lo = -Infinity, hi = Infinity): number | null {
  const s = rangeStats(x, y, lo, hi);
  if (!s) return null;
  if (fn === "min") return s.min;
  if (fn === "max") return s.max;
  if (fn === "pp") return s.max - s.min;
  if (fn === "integ") return s.integ;
  if (!(s.width > 0)) return null;
  if (fn === "avg") return s.integ / s.width;
  // y² of the linear interpolant is integrated exactly per segment
  return Math.sqrt(Math.max(0, rmsIntegral(x, y, lo, hi) / s.width));
}

function rmsIntegral(x: ArrayLike<number>, y: ArrayLike<number>, lo: number, hi: number): number {
  let s2 = 0;
  for (let i = 0; i + 1 < x.length; i++) {
    const xa = x[i];
    const xb = x[i + 1];
    const ya = y[i];
    const yb = y[i + 1];
    if (!Number.isFinite(ya) || !Number.isFinite(yb) || !(xb > xa) || xb <= lo || xa >= hi) continue;
    const ca = Math.max(xa, lo);
    const cb = Math.min(xb, hi);
    const s = (yb - ya) / (xb - xa);
    const a = ya + s * (ca - xa);
    const b = ya + s * (cb - xa);
    s2 += ((cb - ca) * (a * a + a * b + b * b)) / 3;
  }
  return s2;
}

export interface Harmonic {
  k: number;
  freq: number;
  /** Peak amplitude. */
  amp: number;
  /** Phase in degrees, sine reference (A·sin(2πkf0·t + phase), as SPICE .four prints it). */
  phase: number;
}

export interface Fourier {
  /** DC component. */
  dc: number;
  /** Harmonics 1..nharm. */
  h: Harmonic[];
  /** Total harmonic distortion in percent (harmonics 2..nharm over the fundamental). */
  thd: number;
  /** Analysed window. */
  t0: number;
  t1: number;
}

/**
 * Fourier analysis like SPICE .four: the trace over `nper` whole periods of f0 ending at `end`
 * (default: the last x), interpolated onto a uniform grid, DFT at the harmonics k·f0. An
 * explicit [from, to] uses the whole periods that fit, ending at `to`. Null (with a reason) when
 * the data does not cover one period.
 */
export function fourier(x: ArrayLike<number>, y: ArrayLike<number>, f0: number, nharm: number, nper: number, range: [number, number] | null = null): Fourier | string {
  if (x.length < 2) return "not enough points";
  const xEnd = x[x.length - 1];
  const xStart = x[0];
  const T = 1 / f0;
  let t1 = range ? Math.min(range[1], xEnd) : xEnd;
  let periods = nper;
  if (range) {
    const lo = Math.max(range[0], xStart);
    periods = Math.floor((t1 - lo) / T + 1e-9);
    if (periods < 1) return `the range holds less than one period of ${f0} Hz`;
  }
  const t0 = t1 - periods * T;
  if (t0 < xStart - 1e-12 * Math.abs(T)) return `the run is shorter than ${periods} period(s) of ${f0} Hz`;
  // samples: at least 64 per period of the highest harmonic, at least as dense as the data
  let inWin = 0;
  for (let i = 0; i < x.length; i++) if (x[i] >= t0 && x[i] <= t1) inWin++;
  const n = Math.min(1 << 20, Math.max(64 * nharm * periods, inWin, 256));
  const dt = (t1 - t0) / n;
  // uniform grid over [t0, t1) (one full set of periods: the rectangular DFT is exact for harmonics)
  const g = new Float64Array(n);
  let j = 0;
  for (let i = 0; i < n; i++) {
    const t = t0 + i * dt;
    while (j + 1 < x.length - 1 && x[j + 1] < t) j++;
    const xa = x[j];
    const xb = x[Math.min(j + 1, x.length - 1)];
    const f = xb > xa ? Math.min(1, Math.max(0, (t - xa) / (xb - xa))) : 0;
    g[i] = y[j] + f * (y[Math.min(j + 1, x.length - 1)] - y[j]);
  }
  let dc = 0;
  for (let i = 0; i < n; i++) dc += g[i];
  dc /= n;
  const h: Harmonic[] = [];
  for (let k = 1; k <= nharm; k++) {
    let re = 0;
    let im = 0;
    const w = (2 * Math.PI * k * periods) / n;
    for (let i = 0; i < n; i++) {
      re += g[i] * Math.cos(w * i);
      im -= g[i] * Math.sin(w * i);
    }
    re *= 2 / n;
    im *= 2 / n;
    // re, im: A·cos(w·i + φ) on the grid from t0; refer φ to t = 0, then to a sine (+90°)
    const cyc = k * f0 * t0;
    let ph = (Math.atan2(im, re) * 180) / Math.PI - 360 * (cyc - Math.floor(cyc)) + 90;
    ph = ((((ph + 180) % 360) + 360) % 360) - 180;
    h.push({ k, freq: k * f0, amp: Math.hypot(re, im), phase: ph });
  }
  let s = 0;
  for (const x2 of h.slice(1)) s += x2.amp * x2.amp;
  const thd = h[0].amp > 0 ? (100 * Math.sqrt(s)) / h[0].amp : Infinity;
  return { dc, h, thd, t0, t1 };
}
