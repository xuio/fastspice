// Types and arguments of `fastspice analyze power` (Rust fs-analysis `power` and
// `iec61000_3_2`): power quantities of voltage / current pairs over whole settled cycles,
// efficiency and the IEC 61000-3-2 harmonic current verdict. The report is the CLI's JSON,
// never recomputed here.

import type { AnalysisOptions, WholeCycleWindow } from "./analyze.js";

/** Options of `power` (defaults as `fastspice analyze power --help`). `signals` holds the pairs
 * `NAME=V;I`, e.g. `"in=V(l,n);-I(Vmains)"` (V(a,b) = V(a) - V(b); a leading `-` negates I). */
export interface PowerOptions extends AnalysisOptions {
  /** Efficiency P_out / P_in between these pair names (both or neither). */
  input?: string;
  output?: string;
  /** The fundamental in Hz (e.g. 50); default rising crossings of `periodFrom`. */
  freq?: number;
  periodFrom?: string;
  level?: number;
  hyst?: number;
  /** Settle criterion of every pair's v and i (defaults 1e-3, 0, 5). */
  tol?: number;
  abstol?: number;
  cycles?: number;
  windowCycles?: number;
  /** The latest whole cycles without the settle check. */
  noSettle?: boolean;
  /** IEC 61000-3-2 class of the input pair (or `iecPair`). */
  iec61000_3_2?: "A" | "B" | "C" | "D";
  iecPair?: string;
  /** Rated / specified power for the class rules, W (default the measured P). */
  power?: number;
  /** Class C manufacturer fundamental current, A (default the measured I1). */
  fundamentalCurrent?: number;
}

export interface PowerPair {
  name: string;
  v: string;
  i: string;
  p: number | null;
  vrms: number | null;
  irms: number | null;
  vavg: number | null;
  iavg: number | null;
  s: number | null;
  pf: number | null;
  v1: number | null;
  i1: number | null;
  /** arg V1 - arg I1, deg (positive: current lags). */
  phi1: number | null;
  dpf: number | null;
  p1: number | null;
  q1: number | null;
  /** Nonactive power sqrt(S^2 - P^2). */
  n: number | null;
  /** THD of V / I (orders 2..40); null (with a notice) when the fundamental is below 1e-6 of the trace RMS. */
  thd_v: number | null;
  thd_i: number | null;
  error: string | null;
}

export interface IecHarmonic {
  order: number;
  current: number;
  limit: number | null;
  ratio: number | null;
  margin: number | null;
  status: "pass" | "fail" | "ignored" | "no_limit" | "pohc_exempt";
}

export interface IecVerdict {
  class: "A" | "B" | "C" | "D";
  pair: string;
  power: number;
  power_source: "given" | "measured";
  fundamental_current: number;
  thc: number;
  thd: number | null;
  pohc: number;
  no_limits: boolean;
  pass: boolean | null;
  chosen: number | null;
  worst: { order: number; ratio: number | null; margin: number | null } | null;
  alternatives: { rule: string; pass: boolean; conditions: { condition: string; pass: boolean }[]; harmonics: IecHarmonic[] }[];
  standard: string;
}

export interface PowerRun {
  step: number;
  label: string | null;
  status: "ok" | "failed";
  error: string | null;
  settle_time: number | null;
  window: (WholeCycleWindow & { freq: number }) | null;
  pairs: PowerPair[];
  efficiency: { input: string; output: string; p_in: number | null; p_out: number | null; eta: number | null; loss: number | null } | null;
  iec61000_3_2: IecVerdict | null;
  notices: string[];
}

export interface PowerReport {
  format: "fastspice-analysis-1";
  kind: "power";
  source: string;
  options: Record<string, unknown>;
  runs: PowerRun[];
  summary: { runs: number; ok_runs: number; all_ok: boolean; iec_pass: boolean | null };
}

/** Appends the `power` options to the argument list `a`. */
export function powerArgs(a: string[], o: PowerOptions): void {
  if (o.input != null) a.push("--input", o.input);
  if (o.output != null) a.push("--output", o.output);
  if (o.freq != null) a.push("--freq", String(o.freq));
  if (o.periodFrom != null) a.push("--period-from", o.periodFrom);
  if (o.level != null) a.push("--level", String(o.level));
  if (o.hyst != null) a.push("--hyst", String(o.hyst));
  if (o.tol != null) a.push("--tol", String(o.tol));
  if (o.abstol != null) a.push("--abstol", String(o.abstol));
  if (o.cycles != null) a.push("--cycles", String(o.cycles));
  if (o.windowCycles != null) a.push("--window-cycles", String(o.windowCycles));
  if (o.noSettle) a.push("--no-settle");
  if (o.iec61000_3_2 != null) a.push("--iec61000-3-2", o.iec61000_3_2);
  if (o.iecPair != null) a.push("--iec-pair", o.iecPair);
  if (o.power != null) a.push("--power", String(o.power));
  if (o.fundamentalCurrent != null) a.push("--fundamental-current", String(o.fundamentalCurrent));
}
