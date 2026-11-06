// `fastspice analyze stats` (fs-analysis stats): .step / Monte Carlo statistics of the .meas
// results of the run's .log (pass it as `log`) and of trace metrics of the raw. Options and
// report types; the arguments are built by `analyzeArgs` (analyze.ts) through `statsArgs`.

import type { AnalysisOptions } from "./analyze.js";

/** Options of `stats` (defaults as `fastspice analyze stats --help`). */
export interface StatsOptions extends AnalysisOptions {
  /** `.meas` names (default every measurement of the `.log` unless `signals` are given). */
  meas?: string[];
  /** Trace metrics of `signals`: max, min, pp, mean, rms, final. */
  metric?: ("max" | "min" | "pp" | "mean" | "rms" | "final")[];
  /** User limits per quantity: `{ name, lo?, hi? }`. */
  limits?: { name: string; lo?: number; hi?: number }[];
  /** Percentiles in percent (default 1,5,25,50,75,95,99). */
  percentiles?: number[];
  bins?: number;
  /** An exact 0 of a stepped `.log` table counts as failed. */
  zeroFailed?: boolean;
  complex?: "db" | "phase";
  /** No per-parameter sensitivity. */
  noSens?: boolean;
}

/** The kind-specific arguments of `stats`. */
export function statsArgs(o: StatsOptions): string[] {
  const a: string[] = [];
  if (o.meas?.length) a.push("--meas", o.meas.join(","));
  if (o.metric?.length) a.push("--metric", o.metric.join(","));
  for (const l of o.limits ?? []) a.push("--limit", `${l.name}:${l.lo ?? ""}:${l.hi ?? ""}`);
  if (o.percentiles) a.push("--percentiles", o.percentiles.join(","));
  if (o.bins != null) a.push("--bins", String(o.bins));
  if (o.zeroFailed) a.push("--zero-failed");
  if (o.complex) a.push("--complex", o.complex);
  if (o.noSens) a.push("--no-sens");
  return a;
}

export interface StatsAt {
  value: number;
  step: number;
  label: string | null;
}

export interface StatsQuantity {
  name: string;
  unit: string;
  origin: "meas" | "trace";
  counts: { runs: number; valid: number; failed: number; non_finite: number; zero_suspect: number };
  failed_runs: { step: number; label: string | null; reason: string }[];
  mean: number | null;
  sigma: number | null;
  min: StatsAt | null;
  max: StatsAt | null;
  median: number | null;
  percentiles: { p: number; value: number | null }[];
  histogram: { edges: number[]; counts: number[] } | null;
  limits: {
    lo: number | null;
    hi: number | null;
    pass: number;
    fail_lo: number;
    fail_hi: number;
    invalid: number;
    yield: number;
    yield_valid: number | null;
    cp: number | null;
    cpk: number | null;
    cpu: number | null;
    cpl: number | null;
    worst: (StatsAt & { margin: number }) | null;
  } | null;
  sensitivity: {
    param: string;
    segments: number;
    skipped: number;
    slope_mean: number | null;
    slope_min: number | null;
    slope_max: number | null;
    rel_segments: number;
    rel_mean: number | null;
    rel_min: number | null;
    rel_max: number | null;
  }[];
  notices: string[];
}

export interface StatsReport {
  format: "fastspice-analysis-1";
  kind: "stats";
  source: string;
  options: Record<string, unknown>;
  runs: {
    step: number;
    label: string | null;
    status: "ok" | "failed";
    error: string | null;
    params: Record<string, number> | null;
    values: Record<string, number | null>;
    notices: string[];
  }[];
  quantities: StatsQuantity[];
  summary: { runs: number; quantities: number; invalid_values: number; all_valid: boolean; all_pass: boolean | null };
  notices: string[];
}
