// The engine's post-processing analyses (`fastspice analyze KIND`, fs-analysis, through
// `Fastspice.analyze`) in the playground. Pure part (no DOM, no runtime imports: node tests):
// which kinds a plot offers, the option fields of each kind and their parsing into the package's
// options, a generic table form of any analysis report, its verdict line and the "Settled?" hint.
import type { AnalysisKind, AnalysisOptionsOf, AnalysisReports } from "fastspice";

/** A plot's x-axis family: transient, AC (complex), real frequency (.noise), other (DC sweep ...). */
export type PlotFamily = "time" | "ac" | "freq" | "other";

export interface AnaField {
  key: string;
  label: string;
  title: string;
  /** num: a SPICE number; int: a positive integer; text: free text; lines: several lines of it;
   * one of `choices`. */
  type: "num" | "int" | "text" | "lines" | "choice";
  choices?: [string, string][];
  placeholder?: string;
}

export interface AnaKind {
  id: AnalysisKind;
  label: string;
  title: string;
  /** Plot families the kind reads (the engine refuses the others). */
  families: PlotFamily[];
  /** The kind takes the analysis window (from / to) of the x axis. */
  window: boolean;
  fields: AnaField[];
}

const WIN: [string, string][] = [["", "Default"], ["rect", "Rect"], ["hann", "Hann"], ["hamming", "Hamming"], ["blackman", "Blackman"]];
const FREQ = (title: string): AnaField => ({ key: "freq", label: "f", title, type: "num", placeholder: "auto" });

/** The analyses in menu order (the CLI's kinds; `fastspice analyze KIND --help` has the definitions). */
export const ANA_KINDS: AnaKind[] = [
  {
    id: "settle",
    label: "Settle",
    title: "Settled-state detection: period, per-cycle mean / RMS / max / min, settle time, the whole-cycle window after it",
    families: ["time"],
    window: true,
    fields: [
      FREQ("The fundamental in Hz (cycles every 1/f, anchored at the window end); default the rising crossings of the first trace"),
      { key: "periodFrom", label: "Period from", title: "The trace whose rising crossings give the cycles (default the first trace), e.g. a clean gate drive", type: "text", placeholder: "first trace" },
      { key: "tol", label: "Tol", title: "Relative tolerance on the per-cycle metrics, of max |y| of the final cycle (default 1e-3)", type: "num", placeholder: "1e-3" },
      { key: "cycles", label: "Cycles", title: "Cycles that must meet the criterion, the final one included (default 5)", type: "int", placeholder: "5" },
    ],
  },
  {
    id: "distortion",
    label: "Distortion",
    title: "THD, THD+N, SINAD, SNR, SFDR, ENOB of a sine over whole periods (as .four); two-tone IMD with two tones",
    families: ["time"],
    window: true,
    fields: [
      FREQ("The fundamental in Hz (default from the trace's rising crossings)"),
      { key: "tones", label: "Two tones", title: "Two-tone IMD: f1,f2 in Hz (excludes f)", type: "text", placeholder: "f1,f2" },
      { key: "harmonics", label: "Harmonics", title: "Highest harmonic order in THD (default 9, as .four)", type: "int", placeholder: "9" },
      { key: "cycles", label: "Last periods", title: "Analyse the last N whole periods (default all in the window)", type: "int", placeholder: "all" },
      { key: "window", label: "Window", title: "FFT window (default rect over whole periods, as .four)", type: "choice", choices: WIN },
    ],
  },
  {
    id: "noise",
    label: "Noise",
    title: "Welch PSD and band RMS noise of a transient; band integration of a .noise spectrum",
    families: ["time", "freq"],
    window: true,
    fields: [
      { key: "bands", label: "Bands", title: "Integration bands lo-hi in Hz, comma separated, e.g. 20-20k,1k-10k (default the whole spectrum but DC)", type: "text", placeholder: "20-20k" },
      { key: "window", label: "Window", title: "Welch window (default Hann)", type: "choice", choices: WIN },
    ],
  },
  {
    id: "power",
    label: "Power",
    title: "P / RMS / S / PF / DPF / Q1 of voltage-current pairs over whole settled cycles, efficiency, IEC 61000-3-2 harmonics",
    families: ["time"],
    window: true,
    fields: [
      { key: "pairs", label: "Pairs", title: "NAME=V;I pairs separated by spaces, e.g. in=V(l,n);-I(V1) out=V(out);I(Rload) (V(a,b) = V(a) - V(b); -I(X) negated). Empty: the first V and I traces shown", type: "text", placeholder: "in=V(a);I(R1)" },
      FREQ("The fundamental in Hz (e.g. 50); default the rising crossings of the first pair's voltage"),
      { key: "input", label: "Eff. in", title: "Efficiency P_out / P_in: name of the input pair (with Eff. out)", type: "text" },
      { key: "output", label: "Eff. out", title: "Efficiency P_out / P_in: name of the output pair (with Eff. in)", type: "text" },
      { key: "iec", label: "IEC 61000-3-2", title: "Harmonic current limits of this class for the input pair (Eff. in, else the first pair)", type: "choice", choices: [["", "Off"], ["A", "Class A"], ["B", "Class B"], ["C", "Class C"], ["D", "Class D"]] },
    ],
  },
  {
    id: "jitter",
    label: "Jitter",
    title: "Edge timing of a clock or data trace: period jitter (RMS, pk-pk), cycle-to-cycle, TIE against an ideal clock, DCD",
    families: ["time"],
    window: true,
    fields: [
      FREQ("Ideal clock frequency (TIE against a fixed clock); the bit rate for data. Default: a least-squares fit"),
      { key: "edges", label: "Edges", title: "Edges analysed (default rising for a clock, both for data)", type: "choice", choices: [["", "Default"], ["rising", "Rising"], ["falling", "Falling"], ["both", "Both"]] },
      { key: "data", label: "Signal", title: "Clock, or data edges on a UI grid of 1/f (needs f): TIE and DCD only", type: "choice", choices: [["", "Clock"], ["data", "Data"]] },
      { key: "settle", label: "From settle", title: "Start the window at the trace's settle time (settle criterion)", type: "choice", choices: [["", "No"], ["yes", "Yes"]] },
    ],
  },
  {
    id: "eye",
    label: "Eye",
    title: "Eye diagram of a two-level data trace: levels, height, width, jitter, Q, opening, mask test; optionally behind a CTLE and DFE with your numbers",
    families: ["time"],
    window: true,
    fields: [
      { key: "signal", label: "Signal", title: "The data signals, separated by spaces: a trace or a difference, e.g. V(p)-V(n) or V(p,n). Empty: the traces shown", type: "text", placeholder: "V(p)-V(n)" },
      { key: "freq", label: "Bit rate", title: "Bits per second, e.g. 5g (unit interval = 1 / bit rate). Default: measured from the edges", type: "num", placeholder: "auto" },
      { key: "clock", label: "Clock", title: "Trigger on the rising edges of this trace, one per bit, instead of a bit rate", type: "text", placeholder: "none" },
      { key: "level", label: "Level", title: "Decision threshold (default the middle of the signal's range)", type: "num", placeholder: "auto" },
      { key: "sample", label: "Sample at", title: "Sampling point in UI after the crossing (default 0.5, the eye centre); the DFE decides there", type: "num", placeholder: "0.5" },
      { key: "ctlePoles", label: "CTLE poles", title: "Your equaliser, not a vendor's receiver: the two poles of a CTLE in Hz, f1,f2 (with a zero or a peaking). Empty: no CTLE", type: "text", placeholder: "off" },
      { key: "ctleZero", label: "zero", title: "The zero of the CTLE in Hz (or give the peaking)", type: "num" },
      { key: "ctlePeaking", label: "or peaking dB", title: "The largest gain of the CTLE above its gain at DC, in dB (instead of the zero)", type: "num" },
      { key: "ctleGain", label: "DC gain dB", title: "Gain of the CTLE at DC in dB (default 0)", type: "num", placeholder: "0" },
      { key: "dfe", label: "DFE taps", title: "Your equaliser, not a vendor's receiver: d1,d2,... in the signal's unit; d1 x (last bit as +1 or -1) and so on is subtracted. A tap is half the post-cursor of a single 1. Empty: no DFE", type: "text", placeholder: "off" },
      { key: "mask", label: "Mask", title: "Mask test, one statement per line: x ui|s, y volt|norm, margin P, top L, bottom L, polygon X,Y X,Y X,Y ... (User guide 5.7). No standard's mask is shipped", type: "lines", placeholder: "polygon 0.3,0 0.5,0.2 0.7,0 0.5,-0.2" },
    ],
  },
  {
    id: "stft",
    label: "Spectrogram",
    title: "Short-time FFT: per frame the amplitude spectrum in dB (trace unit, peak), a frames x bins grid per trace and run",
    families: ["time"],
    window: true,
    fields: [
      { key: "frame", label: "Frame", title: "Frame length in s (default the window / 16)", type: "num", placeholder: "auto" },
      { key: "fmax", label: "f max", title: "Highest reported frequency in Hz (default Nyquist)", type: "num", placeholder: "Nyquist" },
      { key: "window", label: "Window", title: "Frame window (default Hann)", type: "choice", choices: WIN },
    ],
  },
  {
    id: "stability",
    label: "Stability",
    title: "Loop stability of an AC result: gain / phase margin, crossovers, Q, closed loop T/(1+T); or bandwidth / peaking of a response",
    families: ["ac"],
    window: false,
    fields: [
      { key: "input", label: "Trace is", title: "loop: the trace is the loop gain T (margins); response: a closed-loop response (bandwidth, peaking, Q)", type: "choice", choices: [["", "Loop gain"], ["response", "Response"]] },
      { key: "denom", label: "Divided by", title: "Denominator trace: T = trace / this (e.g. a Middlebrook injection's two sides)", type: "text" },
      { key: "negate", label: "Sign", title: "Use -T (an inverting loop measured without the sign)", type: "choice", choices: [["", "T"], ["neg", "-T"]] },
      { key: "minPm", label: "Min PM", title: "Phase-margin threshold of the verdict in degrees (default 0)", type: "num", placeholder: "0" },
    ],
  },
  {
    id: "stats",
    label: ".step statistics",
    title: ".step / Monte Carlo statistics of the .meas results (and trace metrics): mean, sigma, percentiles, yield, Cpk, sensitivity",
    families: ["time", "ac", "freq", "other"],
    window: true,
    fields: [
      { key: "meas", label: ".meas", title: "Measurement names, comma separated (default every .meas of the log)", type: "text", placeholder: "all" },
      { key: "metric", label: "Trace metrics", title: "Per-run metrics of the shown traces, comma list of max, min, pp, mean, rms, final (default none: .meas only)", type: "text", placeholder: "none" },
      { key: "limits", label: "Limits", title: "NAME:lo:hi limits for yield and Cpk, space separated (either bound may be empty)", type: "text", placeholder: "vout:4.9:5.1" },
    ],
  },
];

export function familyOf(variables: readonly { type: string }[], complex: boolean): PlotFamily {
  const t = variables[0]?.type;
  if (t === "time" && !complex) return "time";
  if (t === "frequency") return complex ? "ac" : "freq";
  return "other";
}

export function kindsFor(f: PlotFamily): AnaKind[] {
  return ANA_KINDS.filter((k) => k.families.includes(f));
}

export type ParsedOpts<K extends AnalysisKind = AnalysisKind> = { kind: K; opts: AnalysisOptionsOf[K] } | { error: string };

/**
 * The package options of `kind` from the view's field texts. `traces` are the shown raw traces
 * (expressions excluded by the caller), `window` the analysis window, `steps` the 1-based shown runs.
 */
export function buildOptions(
  kind: AnalysisKind,
  values: Readonly<Record<string, string>>,
  traces: readonly string[],
  window: [number, number] | null,
  steps: number[] | undefined,
  num: (s: string) => number | null,
): ParsedOpts {
  const v = (k: string) => (values[k] ?? "").trim();
  const errs: string[] = [];
  const n = (k: string, label: string): number | undefined => {
    const s = v(k);
    if (!s) return undefined;
    const x = num(s);
    if (x == null || !Number.isFinite(x)) errs.push(`${label}: "${s}" is not a number`);
    return x ?? undefined;
  };
  const int = (k: string, label: string): number | undefined => {
    const x = n(k, label);
    if (x != null && !(Number.isInteger(x) && x >= 1)) errs.push(`${label}: a positive integer`);
    return x;
  };
  const list = (k: string) => v(k).split(",").map((s) => s.trim()).filter(Boolean);
  const base = { signals: [...traces], steps, ...(window ? { from: window[0], to: window[1] } : {}) };
  let opts: Record<string, unknown>;
  switch (kind) {
    case "settle":
      opts = { ...base, freq: n("freq", "f"), periodFrom: v("periodFrom") || undefined, tol: n("tol", "Tol"), cycles: int("cycles", "Cycles") };
      break;
    case "distortion": {
      const tones = list("tones").map((s) => num(s));
      if (tones.length && (tones.length !== 2 || tones.some((x) => x == null || !(x > 0)))) errs.push("Two tones: f1,f2 in Hz");
      opts = { ...base, freq: n("freq", "f"), harmonics: int("harmonics", "Harmonics"), cycles: int("cycles", "Last periods"), window: v("window") || undefined };
      if (tones.length === 2) opts.tones = tones as [number, number];
      break;
    }
    case "noise": {
      const bands: [number, number][] = [];
      for (const b of list("bands")) {
        const m = /^(.+?)\s*-\s*(.+)$/.exec(b);
        const lo = m ? num(m[1]) : null;
        const hi = m ? num(m[2]) : null;
        if (lo == null || hi == null || !(hi > lo) || lo < 0) errs.push(`Bands: "${b}" is not lo-hi`);
        else bands.push([lo, hi]);
      }
      opts = { ...base, window: v("window") || undefined, bands: bands.length ? bands : undefined };
      break;
    }
    case "power": {
      let pairs = v("pairs").split(/\s+/).filter(Boolean);
      if (!pairs.length) {
        const vt = traces.find((t) => /^v\(/i.test(t));
        const it = traces.find((t) => /^i[a-z]*\(/i.test(t));
        if (vt && it) pairs = [`p=${vt};${it}`];
      }
      if (!pairs.length) errs.push("Power needs NAME=V;I pairs (or a V and an I trace shown)");
      for (const p of pairs) if (!/^[^=;\s]+=[^;]+;[^;]+$/.test(p)) errs.push(`Pairs: "${p}" is not NAME=V;I`);
      const input = v("input");
      const output = v("output");
      if (!!input !== !!output) errs.push("Efficiency needs both Eff. in and Eff. out");
      const { signals: _s, ...rest } = base;
      opts = { ...rest, signals: pairs, freq: n("freq", "f"), input: input || undefined, output: output || undefined, iec61000_3_2: v("iec") || undefined };
      break;
    }
    case "jitter":
      opts = { ...base, freq: n("freq", "f"), edges: v("edges") || undefined, data: v("data") === "data" || undefined, settle: v("settle") === "yes" || undefined };
      if (opts.data && opts.freq == null) errs.push("Data needs f (the bit rate)");
      break;
    case "eye": {
      // "V(p) - V(n)" is one signal
      const signals = v("signal").replace(/\s*([-,])\s*/g, "$1").split(/\s+/).filter(Boolean);
      const nums = (k: string, label: string): number[] =>
        list(k).map((s) => {
          const x = num(s);
          if (x == null || !Number.isFinite(x)) errs.push(`${label}: "${s}" is not a number`);
          return x ?? 0;
        });
      const poles = nums("ctlePoles", "CTLE poles");
      const zero = n("ctleZero", "CTLE zero");
      const peaking = n("ctlePeaking", "CTLE peaking");
      const gain = n("ctleGain", "CTLE DC gain");
      const dfe = nums("dfe", "DFE taps");
      let ctle: AnalysisOptionsOf["eye"]["ctle"];
      if (poles.length || zero != null || peaking != null || gain != null) {
        if (poles.length !== 2 || (zero == null) === (peaking == null)) errs.push("A CTLE needs two poles f1,f2 and either a zero or a peaking");
        else ctle = { poles: [poles[0], poles[1]], gain, ...(zero != null ? { zero } : { peaking: peaking ?? 0 }) };
      }
      const clock = v("clock") || undefined;
      const freq = n("freq", "Bit rate");
      if (clock && freq != null) errs.push("Give a bit rate or a clock, not both");
      opts = { ...base, signals: signals.length ? signals : base.signals, freq, clock, level: n("level", "Level"), sample: n("sample", "Sample at"), ctle, dfe: dfe.length ? dfe : undefined, mask: v("mask") || undefined };
      break;
    }
    case "stft":
      opts = { ...base, frame: n("frame", "Frame"), fmax: n("fmax", "f max"), window: v("window") || undefined, decimate: true };
      break;
    case "stability": {
      // a `.loopgain` probe's column is the loop gain; a ratio starts from the first trace
      const probe = v("denom") || v("input") ? undefined : traces.find((t) => /^loopgain\(/i.test(t));
      opts = { signals: probe ? [probe] : traces.slice(0, 1), steps, input: v("input") || undefined, denom: v("denom") || undefined, negate: v("negate") === "neg" || undefined, minPm: n("minPm", "Min PM") };
      break;
    }
    case "stats": {
      const metric = list("metric");
      const bad = metric.filter((m) => !["max", "min", "pp", "mean", "rms", "final"].includes(m));
      if (bad.length) errs.push(`Trace metrics: ${bad.join(", ")} unknown (max, min, pp, mean, rms, final)`);
      const limits = v("limits").split(/\s+/).filter(Boolean).map((l) => {
        const [name, lo, hi] = l.split(":");
        const a = lo ? num(lo) : undefined;
        const b = hi ? num(hi) : undefined;
        if (!name || a === null || b === null || (a == null && b == null)) errs.push(`Limits: "${l}" is not NAME:lo:hi`);
        return { name, lo: a ?? undefined, hi: b ?? undefined };
      });
      opts = { ...base, signals: metric.length ? [...traces] : [], metric: metric.length ? metric : undefined, meas: list("meas").length ? list("meas") : undefined, limits: limits.length ? limits : undefined };
      break;
    }
    default:
      return { error: `unknown analysis ${kind as string}` };
  }
  if (kind !== "power" && kind !== "stats" && !(opts.signals as string[]).length) errs.push("Show a trace of the result (e.g. V(out)) to analyse it");
  if (errs.length) return { error: errs.join("; ") };
  for (const k of Object.keys(opts)) if (opts[k] === undefined) delete opts[k];
  return { kind, opts } as unknown as ParsedOpts;
}

// ---- generic table form of a report ----

/** A table cell: a scalar field, or a short array of numbers/strings shown inline. */
export type Cell = string | number | boolean | null | readonly (number | string)[];

export interface AnaTable {
  caption: string;
  /** Column headers (the first is the row header's). */
  head: string[];
  /** The rows are fields (key/value and one-column-per-item tables), else items. */
  byField: boolean;
  rows: { name: string; cells: Cell[] }[];
}

export interface AnaSection {
  title: string;
  status: "ok" | "failed" | null;
  error: string | null;
  notices: string[];
  tables: AnaTable[];
}

/** Keys never shown (bulk data, plumbing). */
const SKIP = new Set(["format", "kind", "source", "options", "grid", "db", "offset", "series", "edges_t", "tie", "histogram", "status", "error", "notices", "label", "step", "t", "peak_f", "peak_db", "values", "params"]);
/** Arrays of numbers up to this length are shown inline. */
const INLINE = 8;
const MAX_ROWS = 200;

const isObj = (x: unknown): x is Record<string, unknown> => !!x && typeof x === "object" && !Array.isArray(x);
const isScalar = (x: unknown): x is string | number | boolean | null => x === null || typeof x === "string" || typeof x === "number" || typeof x === "boolean";

/** The scalar fields of `o`, nested objects as dotted keys; arrays of objects are returned apart. */
function flat(o: Record<string, unknown>, prefix = "", out: [string, Cell][] = [], lists: [string, Record<string, unknown>[]][] = [], depth = 0): { scalars: [string, Cell][]; lists: [string, Record<string, unknown>[]][] } {
  for (const [k, x] of Object.entries(o)) {
    if (SKIP.has(k)) continue;
    const key = prefix + k;
    if (isScalar(x)) out.push([key, x]);
    else if (Array.isArray(x)) {
      if (x.length && x.every(isObj)) lists.push([key, x as Record<string, unknown>[]]);
      else if (x.length <= INLINE && x.every((e) => typeof e === "number" || typeof e === "string")) out.push([key, x as (number | string)[]]);
    } else if (isObj(x) && depth < 2) flat(x, `${key}.`, out, lists, depth + 1);
  }
  return { scalars: out, lists };
}

/** The name an array item goes by (its name / pair / signal field, else its 1-based index). */
function itemName(o: Record<string, unknown>, i: number): string {
  for (const k of ["name", "signal", "param", "order", "freq", "p"]) {
    const x = o[k];
    if (!isScalar(x) || x === null) continue;
    if (k === "order") return `H${x}`;
    if (k === "p") return `P${x}`;
    return typeof x === "number" ? String(Number(x.toPrecision(4))) : String(x);
  }
  return String(i + 1);
}

/**
 * Tables of a list of objects: few items -> one column per item (rows = fields), many items ->
 * one row per item. Nested lists become their own tables (depth-limited).
 */
function listTables(caption: string, items: Record<string, unknown>[], depth = 0): AnaTable[] {
  const fl = items.map((o) => flat(o));
  const keys: string[] = [];
  for (const f of fl) for (const [k] of f.scalars) if (!keys.includes(k)) keys.push(k);
  const val = (i: number, k: string): Cell => fl[i].scalars.find(([kk]) => kk === k)?.[1] ?? null;
  const names = items.map(itemName);
  const out: AnaTable[] = [];
  const shown = keys.filter((k) => k !== "name");
  if (items.length <= 6) {
    out.push({ caption, head: ["", ...names], byField: true, rows: shown.map((k) => ({ name: k, cells: items.map((_, i) => val(i, k)) })) });
  } else {
    out.push({ caption, head: ["", ...shown], byField: false, rows: items.slice(0, MAX_ROWS).map((_, i) => ({ name: names[i], cells: shown.map((k) => val(i, k)) })) });
  }
  if (depth < 2) {
    items.forEach((_, i) => {
      for (const [k, sub] of fl[i].lists) out.push(...listTables(`${names[i]} ${k}`, sub, depth + 1));
    });
  }
  return out.filter((t) => t.rows.length);
}

/** The report as sections (summary, then one per run), tables of its scalar fields. */
export function reportSections(rep: AnalysisReports[AnalysisKind]): AnaSection[] {
  const r = rep as unknown as Record<string, unknown>;
  const out: AnaSection[] = [];
  const summary = isObj(r.summary) ? flat(r.summary) : null;
  // the engine's words on the user's equaliser go with every eye behind one
  const eq = r.kind === "eye" && isObj(r.options) && isObj(r.options.equalizer) ? [String(r.options.equalizer.settings), String(r.options.equalizer.note)] : [];
  const topNotices = [...eq, ...(Array.isArray(r.notices) ? (r.notices as string[]) : []), ...(isObj(r.summary) && Array.isArray(r.summary.notices) ? (r.summary.notices as string[]) : [])];
  const head: AnaSection = { title: "Summary", status: null, error: null, notices: topNotices, tables: [] };
  if (summary?.scalars.length) head.tables.push({ caption: "", head: ["", ""], byField: true, rows: summary.scalars.map(([k, c]) => ({ name: k, cells: [c] })) });
  // stats: the quantities are the result (the runs hold the raw per-run values)
  if (Array.isArray(r.quantities) && r.quantities.length) head.tables.push(...listTables("Quantities", r.quantities as Record<string, unknown>[]));
  out.push(head);
  const runs = Array.isArray(r.runs) ? (r.runs as Record<string, unknown>[]) : [];
  for (const run of runs) {
    const step = typeof run.step === "number" ? run.step : null;
    const label = typeof run.label === "string" && run.label ? run.label : null;
    const f = flat(run);
    const sec: AnaSection = {
      title: runs.length > 1 || label ? `Run ${step ?? "?"}${label ? ` (${label})` : ""}` : "Result",
      status: run.status === "ok" || run.status === "failed" ? run.status : null,
      error: typeof run.error === "string" ? run.error : null,
      notices: Array.isArray(run.notices) ? (run.notices as string[]) : [],
      tables: [],
    };
    if (f.scalars.length) sec.tables.push({ caption: "", head: ["", ""], byField: true, rows: f.scalars.map(([k, c]) => ({ name: k, cells: [c] })) });
    for (const [k, items] of f.lists) sec.tables.push(...listTables(k, items));
    // stats runs: values per run are in r.quantities already
    if (r.kind === "stats" && sec.status === "ok" && !sec.notices.length) continue;
    out.push(sec);
  }
  return out;
}

/** Display unit of a field by its name (the reports are SI: s, Hz, dB, degrees). */
export function unitOf(key: string): string {
  // a distance from the decision level, not a phase margin
  if (key === "dfe.min_margin") return "";
  const k = key.toLowerCase().split(".").pop() ?? "";
  if (/(^|_)(db|dbc|dbfs)$|_db$|^db_|gain_margin|^sinad|^snr|^sfdr|^thd_n_db|peak_db|ref_db/.test(k)) return "dB";
  if (/phase|^phi1$|margin$/.test(k)) return "°";
  if (/freq|^f_(min|max)$|^f\d?$|^bw|^df$|^fmin$|^fmax$|_hz$/.test(k)) return "Hz";
  if (/(^|_)(t0|t1|time|period|from|to|frame|hop)$|^t$|^ui$|_s$|width$|_time\.mean$|^interp_err$|^start$|^first_weak$|jitter|tie|dcd|^c2c/.test(k)) return "s";
  return "";
}

/** One cell's text: SI prefix for numbers (unit by field name), yes/no, "—" for null. */
export function cellText(c: Cell, key: string, eng: (v: number, unit: string) => string): string {
  if (c === null) return "—";
  if (typeof c === "boolean") return c ? "yes" : "no";
  if (typeof c === "number") {
    if (/^(runs|count|cycles|settled_cycles|points|frames|bins|failed_runs|ok_runs|settled_runs|quantities|valid|failed|step|harmonics|edges|segments|n|bits|ones|zeros|rising|falling|hits|mask_hits|skipped|lead_in_bits|changed_decisions|weak_decisions)$/.test(key.split(".").pop() ?? "")) return String(c);
    return eng(c, unitOf(key));
  }
  if (typeof c === "string") return numbersIn(c, eng);
  return c.map((x) => cellText(x, key, eng)).join(", ");
}

/**
 * `text` with its long number literals (6+ significant digits, or exponent form) in the
 * engineering format: engine notices and messages carry raw floats ("4.973678196694943e-4"
 * -> "497.4µ"). A base unit token after the number (s, Hz, V, A, W, F, H, Ω) takes the SI prefix:
 * "4.973678196694943e-4 s" -> "497.4 µs". Integers up to 5 digits, versions and dotted
 * names stay as written.
*/
export function numbersIn(text: string, eng: (v: number, unit: string) => string): string {
  return text.replace(/(?<![\w.])([-+]?(?:\d+\.\d*|\.\d+|\d+)(?:[eE][-+]?\d+)?)(?![\w.])(?:\s+(s|Hz|V|A|W|F|H|Ω)(?!\w|\.\w))?/g, (all, s: string, unit?: string) => {
    const digits = s.replace(/^[-+]/, "").replace(/[eE].*$/, "").replace(".", "").replace(/^0+/, "");
    if (!/[eE]/.test(s) && digits.length < 6) return all;
    const v = Number(s);
    if (!Number.isFinite(v)) return all;
    if (!unit) return eng(v, "");
    // A base unit after the number joins its SI prefix ("497.4 µs", not "497.4µ s")
    const f = eng(v, unit);
    const m = /^([-+]?[\d.]+(?:e[-+]?\d+)?)(.*)$/.exec(f);
    return m && m[2] ? `${m[1]} ${m[2]}` : f;
  });
}

/** The report's verdict for the head badge: ok true/false, or null when it has none. */
export function verdictOf(rep: AnalysisReports[AnalysisKind]): { ok: boolean | null; text: string } {
  const r = rep as unknown as { kind: string; summary: Record<string, unknown>; runs?: { status?: string }[] };
  const s = r.summary ?? {};
  const failed = (r.runs ?? []).filter((x) => x.status === "failed").length;
  const runs = (r.runs ?? []).length;
  const fail = failed ? `${failed} of ${runs} run${runs === 1 ? "" : "s"} failed` : "";
  switch (r.kind) {
    case "settle":
      return s.all_settled ? { ok: true, text: "Settled" } : { ok: false, text: `Not settled (${s.settled_runs} of ${s.runs} runs)` };
    case "stability":
      return failed ? { ok: false, text: fail } : { ok: !!s.all_pass, text: s.all_pass ? "Stable (margins above the thresholds)" : "Margins below the thresholds" };
    case "power":
      if (s.iec_pass === true) return { ok: true, text: "IEC 61000-3-2: pass" };
      if (s.iec_pass === false) return { ok: false, text: "IEC 61000-3-2: fail" };
      return failed ? { ok: false, text: fail } : { ok: null, text: "" };
    case "stats":
      if (s.all_pass === true) return { ok: true, text: "All within limits" };
      if (s.all_pass === false) return { ok: false, text: "Limits violated" };
      return s.all_valid === false ? { ok: false, text: `${s.invalid_values} invalid values` } : { ok: null, text: "" };
    case "eye": {
      if (failed) return { ok: false, text: fail };
      const own = isObj((rep as AnalysisReports["eye"]).options?.equalizer) ? " (behind your equaliser)" : "";
      if (s.mask_pass === false) return { ok: false, text: `Mask: ${s.mask_hits} bit(s) hit${own}` };
      if (!s.all_open) return { ok: false, text: `Eye closed${own}` };
      return { ok: true, text: `${s.mask_pass === true ? "Mask: pass" : "Eye open"}${own}` };
    }
    default:
      return failed ? { ok: false, text: fail } : { ok: null, text: "" };
  }
}

export interface SettledHint {
  state: "settled" | "unsettled";
  text: string;
  title: string;
}

/**
 * The "Settled?" hint of a settle report on the shown traces: settled (with the latest settle
 * time) or not; null when no run could be judged (no period: the hint is not meaningful there).
 */
export function settledHint(rep: AnalysisReports["settle"], eng: (v: number, unit: string) => string): SettledHint | null {
  const judged = rep.runs.filter((r) => r.status === "ok");
  if (!judged.length) return null;
  const lines: string[] = [];
  for (const r of judged) {
    const name = rep.runs.length > 1 ? `run ${r.step}${r.label ? ` (${r.label})` : ""}: ` : "";
    for (const sg of r.signals) {
      if (sg.status !== "ok") continue;
      lines.push(`${name}${sg.name} ${sg.settled ? `settled at ${eng(sg.settle_time ?? 0, "s")}` : "not settled"}${sg.worst && !sg.settled ? ` (worst ${sg.worst.metric} ${(sg.worst.rel * 100).toPrecision(2)} % at ${eng(sg.worst.t, "s")})` : ""}`);
    }
  }
  const all = judged.every((r) => r.settled);
  const unjudged = rep.runs.length - judged.length;
  if (unjudged) lines.push(`${unjudged} run${unjudged === 1 ? "" : "s"} without a period (not judged)`);
  const period = judged[0].cycles?.period;
  const tail = `${period ? `\nPeriod ${eng(period, "s")} (cycles of the first trace)` : ""}\nCriterion: the per-cycle mean / RMS / max / min change by less than 1e-3 of max |y| over the last 5 cycles. Click for details.`;
  if (all) {
    const t = rep.summary.latest_settle_time;
    return { state: "settled", text: t != null ? `Settled ${eng(t, "s")}` : "Settled", title: `${lines.join("\n")}${tail}` };
  }
  return { state: "unsettled", text: "Not settled", title: `Run longer (or check the circuit): the final cycles still change.\n${lines.join("\n")}${tail}` };
}
