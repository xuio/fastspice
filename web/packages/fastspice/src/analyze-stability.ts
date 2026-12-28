// Types and arguments of `fastspice analyze stability` (Rust fs-analysis `stability`): loop / AC
// stability metrics of the AC sweep of a raw. The report is the CLI's JSON, never recomputed here.

import type { AnalysisOptions } from "./analyze.js";

/** Options of `stability` (defaults as `fastspice analyze stability --help`). `signals` holds ONE
 * trace, or a ratio `"V(x)/V(y)"` (a leading `-` negates it), or none (`[]`): every `loopgain(...)`
 * column of the deck's `.loopgain` probes, one run entry per step and probe. `from` / `to` are in Hz. */
export interface StabilityOptions extends AnalysisOptions {
  /** Denominator trace: the ratio signals[0] / denom. */
  denom?: string;
  /** Use -T. */
  negate?: boolean;
  /** `loop` (default): margins + closed loop T/(1+T); `response`: bandwidth / peaking / Q of the trace. */
  input?: "loop" | "response";
  /** Bandwidth drop in dB (default 3.0103, half power). */
  bwDrop?: number;
  /** Verdict thresholds (default 0 deg, 0 dB). */
  minPm?: number;
  minGm?: number;
}

export interface StabilityLoop {
  crossover_freq: number | null;
  phase_margin: number | null;
  phase_at_crossover: number | null;
  phase_crossover_freq: number | null;
  gain_margin: number | null;
  dc_gain_db: number;
  dc_phase: number;
  q_from_pm: number | null;
  gain_crossovers: { freq: number; direction: "up" | "down"; phase: number; phase_margin: number }[];
  phase_crossovers: { freq: number; phase: number; gain_db: number; gain_margin: number }[];
}

export interface StabilityResponse {
  ref_db: number;
  bw_freq: number | null;
  peak_db: number;
  peak_freq: number;
  q_from_peaking: number | null;
}

export interface StabilityRun {
  step: number;
  label: string | null;
  status: "ok" | "failed";
  error: string | null;
  signal: string;
  points: number;
  f_min: number | null;
  f_max: number | null;
  /** Loop input only. */
  loop?: StabilityLoop | null;
  /** Loop input: the closed loop T/(1+T). */
  closed_loop?: StabilityResponse | null;
  /** Response input. */
  response?: StabilityResponse | null;
  pass: boolean;
  notices: string[];
}

export interface StabilityReport {
  format: "fastspice-analysis-1";
  kind: "stability";
  source: string;
  options: Record<string, unknown>;
  runs: StabilityRun[];
  summary: {
    runs: number;
    failed_runs: number;
    worst_phase_margin?: number | null;
    worst_phase_margin_step?: number | null;
    worst_gain_margin?: number | null;
    worst_gain_margin_step?: number | null;
    min_crossover_freq?: number | null;
    max_crossover_freq?: number | null;
    min_bw_freq: number | null;
    max_peak_db: number | null;
    all_pass: boolean;
  };
}

/** Appends the `stability` options to the argument list `a`. */
export function stabilityArgs(a: string[], s: StabilityOptions): void {
  if (s.denom != null) a.push("--denom", s.denom);
  if (s.negate) a.push("--negate");
  if (s.input != null) a.push("--input", s.input);
  if (s.bwDrop != null) a.push("--bw-drop", String(s.bwDrop));
  if (s.minPm != null) a.push("--min-pm", String(s.minPm));
  if (s.minGm != null) a.push("--min-gm", String(s.minGm));
}
