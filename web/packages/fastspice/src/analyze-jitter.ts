// Types and arguments of `fastspice analyze jitter` (fs-analysis module jitter: definitions in
// its module docs): edge timing of a clock or data signal in a transient.

import type { AnalysisOptions } from "./analyze.js";

/** Options of `jitter` (defaults as `fastspice analyze --help`). */
export interface JitterOptions extends AnalysisOptions {
  /** Edges analysed (default rising for a clock, both with `data`). */
  edges?: "rising" | "falling" | "both";
  /** Threshold and re-arm hysteresis (default mid range of the last half, 5 % of the range). */
  level?: number;
  hyst?: number;
  /** Ideal clock frequency (fixed reference), or the bit rate with `data`. */
  freq?: number;
  /** Ideal clock: "fixed" (default with freq) or "fit" (least squares; with data, freq is nominal). */
  ref?: "fixed" | "fit";
  /** Data edges on a UI grid of 1/freq (needs freq): TIE and DCD only. */
  data?: boolean;
  /** TIE histogram bins (default 50). */
  bins?: number;
  /** Start at the signal's settle time (settle criterion; tol / abstol / cycles / metrics). */
  settle?: boolean;
  tol?: number;
  abstol?: number;
  cycles?: number;
  metrics?: ("mean" | "rms" | "max" | "min")[];
  /** Include edge times and TIE values. */
  series?: boolean;
}

export interface JitterSignal {
  name: string;
  unit: string;
  status: "ok" | "failed";
  error: string | null;
  t0: number | null;
  t1: number | null;
  settle_time: number | null;
  level: number | null;
  hyst: number | null;
  edges: number;
  rising: number;
  falling: number;
  period: { count: number; mean: number; freq: number; jitter_rms: number; jitter_pkpk: number; min: number; max: number } | null;
  c2c: { count: number; rms: number; max: number } | null;
  tie: {
    ref: "fixed" | "fit";
    spacing: number;
    period: number;
    t_ref: number;
    rms: number;
    pkpk: number;
    min: number;
    max: number;
    histogram: { lo: number; hi: number; width: number; counts: number[] };
  } | null;
  dcd: { dcd: number; duty_cycle: number | null; high_mean: number | null; low_mean: number | null } | null;
  /** Largest estimated interpolation error of an edge time (s). */
  interp_err: number | null;
  series?: { t: number[]; tie: number[] };
}

export interface JitterRun {
  step: number;
  label: string | null;
  status: "ok" | "failed";
  error: string | null;
  signals: JitterSignal[];
  notices: string[];
}

export interface JitterReport {
  format: "fastspice-analysis-1";
  kind: "jitter";
  source: string;
  options: Record<string, unknown>;
  runs: JitterRun[];
  summary: {
    runs: number;
    ok_runs: number;
    all_ok: boolean;
    period_jitter_rms: number | null;
    period_jitter_pkpk: number | null;
    c2c_rms: number | null;
    c2c_max: number | null;
    tie_rms: number | null;
    tie_pkpk: number | null;
    dcd: number | null;
  };
}

/** Appends the jitter options to the `fastspice analyze` arguments `a`. */
export function jitterArgs(a: string[], j: JitterOptions): void {
  if (j.edges != null) a.push("--edges", j.edges);
  if (j.level != null) a.push("--level", String(j.level));
  if (j.hyst != null) a.push("--hyst", String(j.hyst));
  if (j.freq != null) a.push("--freq", String(j.freq));
  if (j.ref != null) a.push("--ref", j.ref);
  if (j.data) a.push("--data");
  if (j.bins != null) a.push("--bins", String(j.bins));
  if (j.settle) a.push("--settle");
  if (j.tol != null) a.push("--tol", String(j.tol));
  if (j.abstol != null) a.push("--abstol", String(j.abstol));
  if (j.cycles != null) a.push("--cycles", String(j.cycles));
  if (j.metrics) a.push("--metrics", j.metrics.join(","));
  if (j.series) a.push("--series");
}
