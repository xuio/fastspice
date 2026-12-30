// The EMI receiver of the engine (Rust crate fs-emi, `fastspice emi`) on a raw file, through the
// same wasm module that simulates: a web worker or Node calls `emiInThread` with the raw
// bytes of a run and gets the receiver's JSON (pre-scan with `scan: true`, final table, verdict,
// time-step resolution notices). A page calls `Fastspice.emi` (a worker per receiver run; the
// playground's FFT view does).

import { type CoreInput, type CoreOutput, runCore, WORKDIR } from "./core.js";
import { memoryLimits } from "./threads.js";

export type EmiDetector = "pk" | "qp" | "avg";
export type EmiVerdict = "PASS" | "FAIL" | "INCOMPLETE";

export interface EmiOptions {
  /** Traces to measure, e.g. `["V(lisn_l)", "V(lisn_n)"]`. */
  traces?: string[];
  /** LISN pair [L, N]: also CM = (L + N) / 2 and DM = (L - N) / 2 (readings only). */
  lisn?: [string, string];
  /** Analysis window in seconds (default: the whole run). */
  from?: number;
  to?: number;
  /** The signal repeats after this time (s): the window is cut to whole periods and not faded. */
  period?: number;
  /** Default `["qp", "avg"]`. */
  detectors?: EmiDetector[];
  /** Default `"cispr32b"`. `"iec61000-6-3-lf"`: IEC 61000-6-3:2026 Table 4 below 150 kHz (9-150 kHz,
   * QP only, no AVG limit; the auto bands scan band A, which needs a window of at least 25 ms). */
  limits?: "cispr32b" | "cispr32a" | "iec61000-6-3-lf" | "none";
  /** `"auto"` (default) or band letters, e.g. `["B", "C"]`. */
  bands?: "auto" | ("A" | "B" | "C" | "D")[];
  /** Pre-scan step in Hz (default RBW / 2). */
  scanStep?: number;
  /** Final-table rows per line and run (default 6). */
  rows?: number;
  /** 1-based `.step` runs (default all). */
  steps?: number[];
  /** Include the full pre-scan per band. */
  scan?: boolean;
  /** The run's `.log` (UTF-16LE or UTF-8): gives the runs their `.step` labels. */
  log?: Uint8Array;
  /** Engine threads (lines and runs side by side); only the threads build uses more than 1. */
  jobs?: number;
}

export interface EmiRow {
  f: number;
  qp: number | null;
  qp_limit: number;
  qp_margin: number | null;
  avg: number | null;
  /** Null for a class without AVG limits. */
  avg_limit: number | null;
  avg_margin: number | null;
  pass: boolean;
  /** False when f is above what the time step resolves. */
  resolved: boolean;
}

export interface EmiBandScan {
  band: string;
  rbw: number;
  step: number;
  f: number[];
  pk: number[] | null;
  qp: number[] | null;
  avg: number[] | null;
}

export interface EmiLine {
  name: string;
  unit: "dBuV" | "dBuA" | "dBu";
  limits: boolean;
  verdict: EmiVerdict | null;
  /** Present (`"N/A"`) when the limit class has no AVG limit: AVG readings are not judged, so the
   * line verdict is QP only (never a PASS by an absent AVG limit). */
  avg_verdict?: "N/A";
  bands: string[];
  skipped: { band: string; reason: string }[];
  resolution: { max_step: number; f_resolved: number | null; coarse_fraction: number; f_top: number };
  rows: EmiRow[];
  worst: { det: string; margin: number; f: number }[];
  notices: string[];
  scan?: EmiBandScan[];
}

export interface EmiReport {
  format: "fastspice-emi-1";
  raw: string;
  window: [number, number];
  /** The given period, else null: then `faded` seconds at each end of the window are faded. */
  period: number | null;
  faded: number;
  limits: string | null;
  detectors: EmiDetector[];
  verdict: EmiVerdict | null;
  runs: { step: number; label: string | null; lines: EmiLine[] }[];
}

/** Command-line arguments of `fastspice emi` for these options (raw at `rawPath`). */
export function emiArgs(rawPath: string, o: EmiOptions): string[] {
  const a = ["emi", rawPath, ...(o.traces ?? [])];
  if (o.lisn) a.push("--lisn", `${o.lisn[0]},${o.lisn[1]}`);
  if (o.from != null) a.push("--from", String(o.from));
  if (o.to != null) a.push("--to", String(o.to));
  if (o.period != null) a.push("--period", String(o.period));
  if (o.detectors) a.push("--det", o.detectors.join(","));
  if (o.limits) a.push("--limits", o.limits);
  if (o.bands) a.push("--band", o.bands === "auto" ? "auto" : o.bands.join(","));
  if (o.scanStep != null) a.push("--scan-step", String(o.scanStep));
  if (o.rows != null) a.push("--rows", String(o.rows));
  if (o.steps) a.push("--steps", o.steps.join(","));
  if (o.scan) a.push("--scan");
  if (o.jobs != null) a.push("--jobs", String(o.jobs));
  a.push("--json");
  return a;
}

/** Error of a receiver run (usage error, unreadable raw); `exitCode` as `fastspice emi`. */
export class EmiError extends Error {
  constructor(
    message: string,
    readonly exitCode: number,
  ) {
    super(message);
    this.name = "EmiError";
  }
}

/** The engine input of a receiver run on `raw` (shared by `emiInThread` and `Fastspice.emi`). */
export function emiInput(module: WebAssembly.Module, raw: Uint8Array, opts: EmiOptions = {}): CoreInput {
  const files: Record<string, Uint8Array> = { "run.raw": raw };
  if (opts.log) files["run.log"] = opts.log;
  const memory = memoryLimits(module);
  const jobs = memory ? Math.max(1, Math.floor(opts.jobs ?? 1)) : 1;
  const input: CoreInput = { deckName: "emi.net", netlist: "", files, argv: emiArgs(`${WORKDIR}/run.raw`, { ...opts, jobs }) };
  // the threads build imports its shared memory and runs `jobs` engine threads (the
  // receiver measures lines and runs side by side and splits its pre-scans)
  if (memory) {
    input.memory = memory;
    input.threads = jobs;
  }
  return input;
}

/** The report of a finished receiver run, or its error. */
export function emiReport(out: CoreOutput): EmiReport {
  if (out.trap) throw new EmiError(`fastspice emi trapped: ${out.trap}`, out.exitCode);
  if (out.exitCode !== 0) throw new EmiError(out.stderr.trim() || `fastspice emi exited ${out.exitCode}`, out.exitCode);
  return JSON.parse(out.stdout) as EmiReport;
}

/**
 * Runs the receiver on `raw` (the bytes of a `.raw`) in the current thread with the compiled
 * engine module (any build; a threads build compiled with `compileEngine`). Blocks the thread
 * while it runs (call it inside a worker in a browser; a page uses `Fastspice.emi`).
 */
export async function emiInThread(module: WebAssembly.Module, raw: Uint8Array, opts: EmiOptions = {}): Promise<EmiReport> {
  return emiReport(await runCore(module, emiInput(module, raw, opts)));
}
