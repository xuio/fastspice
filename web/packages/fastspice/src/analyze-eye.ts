// Types and arguments of `fastspice analyze eye` (fs-analysis modules eye and eye_mask:
// definitions in their module docs): eye diagram of a two-level data signal, pass / fail mask.

import type { AnalysisOptions } from "./analyze.js";

/** Options of `eye` (defaults as `fastspice analyze eye --help`). `signals` may be differences,
 * e.g. `"V(p)-V(n)"` or `"V(p,n)"`. */
export interface EyeOptions extends AnalysisOptions {
  /** Bit rate; excludes `ui` and `clock`. Without the three the unit interval is measured. */
  freq?: number;
  /** Unit interval in s. */
  ui?: number;
  /** With freq / ui: "fixed" (default), or "fit" (nominal, fitted to the edges). */
  ref?: "fixed" | "fit";
  /** Trigger on the edges of this signal, one per bit. */
  clock?: string;
  edges?: "rising" | "falling" | "both";
  /** Start at the settle time of the clock (without `clock`: of the signal). */
  settle?: boolean;
  tol?: number;
  cycles?: number;
  /** Decision threshold and hysteresis. */
  level?: number;
  hyst?: number;
  /** Sampling point of the opening in UI (default 0.5). */
  sample?: number;
  /** Your equaliser in front of the eye (off by default; not the receiver of a vendor): a CTLE
   * with the gain at DC in dB (default 0), two poles in Hz and the zero in Hz or the peaking in dB;
   * the taps of a DFE in the signal's unit, last bit first, decided at `sample` against `level`. */
  ctle?: { poles: [number, number]; gain?: number } & ({ zero: number } | { peaking: number });
  dfe?: number[];
  /** Rise / fall time levels in percent of the amplitude (default [20, 80]). */
  riseLevels?: [number, number];
  /** Text of a mask file (USER-GUIDE 5.7), and a margin in percent instead of its own. */
  mask?: string;
  margin?: number;
  /** Density grid: [time bins over 2 UI, level bins] (default [200, 100]), level range. */
  bins?: [number, number];
  range?: [number, number];
  /** false: no density grid. */
  grid?: boolean;
  /** Size guard (default 4194304 values); above it the call rejects (exit 2). */
  maxCells?: number;
}

export interface EyeHit {
  t: number;
  x_ui: number;
  level: number;
}

export interface EyeMaskRegion {
  name: string;
  hits: number;
  first_hit: EyeHit | null;
  max_margin_percent: number | null;
  /** The region as tested (margin included): vertices [x in UI, level], or the level of a limit. */
  polygon: [number, number][];
  limit: number | null;
}

export interface EyeMask extends Omit<EyeMaskRegion, "name" | "polygon" | "limit"> {
  pass: boolean;
  margin_percent: number;
  bits: number;
  regions: EyeMaskRegion[];
}

export interface EyeEdgeTime {
  mean: number | null;
  count: number;
  skipped: number;
}

export interface EyeGrid {
  level_lo: number;
  level_hi: number;
  time_bins: number;
  level_bins: number;
  /** Offset of this grid in the binary values (the package always has the engine write it). */
  offset?: number;
  /** Inline grid `density[time][level]` (only without the binary: null through the package). */
  density: number[][] | null;
  /** The grid, time-major: fraction of the time bin the traces spend in each level bin. */
  values: Float32Array | null;
}

/** The user's equaliser as applied (`options.equalizer`). */
export interface EyeEqualizer {
  /** Whose settings these are and what the eye does not say: show it with every picture. */
  note: string;
  /** The settings in words. */
  settings: string;
  ctle: { dc_gain_db: number; zero: number; poles: [number, number]; peaking_db: number; peak_freq: number } | null;
  /** `error_shift`: the most one wrong decision moves a later bit. */
  dfe: { taps: number[]; error_shift: number } | null;
}

/** What the DFE did on one signal. */
export interface EyeDfe {
  level: number | null;
  sample_ui: number;
  start: number;
  lead_in_bits: number;
  changed_decisions: number;
  weak_decisions: number;
  first_weak: number | null;
  min_margin: number;
  min_margin_time: number;
}

export interface EyeSignal {
  name: string;
  unit: string;
  status: "ok" | "failed";
  error: string | null;
  t0: number | null;
  t1: number | null;
  settle_time: number | null;
  ui: number | null;
  bit_rate: number | null;
  clock: { name: string; edges: number; edge_ui: number; tie_rms: number } | null;
  threshold: number | null;
  hyst: number | null;
  bits: number;
  ones: number;
  zeros: number;
  rising: number;
  falling: number;
  level1: number | null;
  level0: number | null;
  sigma1: number | null;
  sigma0: number | null;
  amplitude: number | null;
  height: number | null;
  width: number | null;
  width_ui: number | null;
  crossing: { level: number; percent: number | null; time: number | null } | null;
  jitter_rms: number | null;
  jitter_pkpk: number | null;
  rise_time: EyeEdgeTime | null;
  fall_time: EyeEdgeTime | null;
  q: number | null;
  opening: {
    sample_ui: number;
    lowest_1: number | null;
    highest_0: number | null;
    height: number | null;
    width: number | null;
    width_ui: number | null;
  };
  open: boolean;
  mask: EyeMask | null;
  interp_err: number | null;
  grid: EyeGrid | null;
  /** Only with a DFE. */
  dfe?: EyeDfe;
}

export interface EyeRun {
  step: number;
  label: string | null;
  status: "ok" | "failed";
  error: string | null;
  signals: EyeSignal[];
  notices: string[];
}

export interface EyeReport {
  format: "fastspice-analysis-1";
  kind: "eye";
  source: string;
  /** As applied; `equalizer` only with an equaliser. */
  options: Record<string, unknown> & { equalizer?: EyeEqualizer };
  runs: EyeRun[];
  summary: {
    runs: number;
    ok_runs: number;
    all_ok: boolean;
    all_open: boolean;
    min_height: number | null;
    min_width: number | null;
    min_opening_height: number | null;
    min_opening_width: number | null;
    min_q: number | null;
    max_jitter_rms: number | null;
    max_jitter_pkpk: number | null;
    mask_pass: boolean | null;
    mask_hits: number | null;
    mask_first_hit: { step: number; signal: string; t: number } | null;
    mask_max_margin_percent: number | null;
  };
}

/** Appends the eye options to the `fastspice analyze` arguments `a`; the mask text is the file
 * `maskPath`. */
export function eyeArgs(a: string[], e: EyeOptions, maskPath: string): void {
  if (e.freq != null) a.push("--freq", String(e.freq));
  if (e.ui != null) a.push("--ui", String(e.ui));
  if (e.ref != null) a.push("--ref", e.ref);
  if (e.clock != null) a.push("--clock", e.clock);
  if (e.edges != null) a.push("--edges", e.edges);
  if (e.settle) a.push("--settle");
  if (e.tol != null) a.push("--tol", String(e.tol));
  if (e.cycles != null) a.push("--cycles", String(e.cycles));
  if (e.level != null) a.push("--level", String(e.level));
  if (e.hyst != null) a.push("--hyst", String(e.hyst));
  if (e.sample != null) a.push("--sample", String(e.sample));
  if (e.ctle) {
    a.push("--ctle-poles", e.ctle.poles.join(","));
    if ("zero" in e.ctle && e.ctle.zero != null) a.push("--ctle-zero", String(e.ctle.zero));
    if ("peaking" in e.ctle && e.ctle.peaking != null) a.push("--ctle-peaking", String(e.ctle.peaking));
    if (e.ctle.gain != null) a.push("--ctle-gain", String(e.ctle.gain));
  }
  if (e.dfe) a.push("--dfe", e.dfe.join(","));
  if (e.riseLevels) a.push("--rise-levels", e.riseLevels.join(","));
  if (e.mask != null) a.push("--mask", maskPath);
  if (e.margin != null) a.push("--margin", String(e.margin));
  if (e.bins) a.push("--bins", e.bins.join(","));
  if (e.range) a.push("--range", e.range.join(","));
  if (e.grid === false) a.push("--no-grid");
  if (e.maxCells != null) a.push("--max-cells", String(e.maxCells));
}
