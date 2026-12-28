// The post-processing analyses of the engine (Rust crate fs-analysis, `fastspice analyze`) on a
// raw file, through the same wasm module that simulates, like the EMI receiver (emi.ts): a web
// worker or Node calls `analyzeInThread` with the raw bytes of a run and gets the analysis's
// JSON; a page calls `Fastspice.analyze` (a worker per analysis run).

import { type CoreInput, type CoreOutput, runCore, WORKDIR } from "./core.js";
import { memoryLimits } from "./threads.js";
import { type StatsOptions, type StatsReport, statsArgs } from "./analyze-stats.js";
import { type JitterOptions, type JitterReport, jitterArgs } from "./analyze-jitter.js";
import { type EyeOptions, type EyeReport, eyeArgs } from "./analyze-eye.js";
import { type StabilityOptions, type StabilityReport, stabilityArgs } from "./analyze-stability.js";
import {
  type DistortionOptions,
  type DistortionReport,
  distortionArgs,
  type NoiseOptions,
  type NoiseReport,
  noiseArgs,
} from "./analyze-dsp.js";
import { type PowerOptions, type PowerReport, powerArgs } from "./analyze-power.js";

/** The analyses the engine knows (`fastspice analyze --help`). */
export type AnalysisKind = "settle" | "stats" | "jitter" | "eye" | "stability" | "stft" | "distortion" | "noise" | "power";

/** Options shared by every analysis. */
export interface AnalysisOptions {
  /** Traces to analyse, e.g. `["V(out)"]`. */
  signals: string[];
  /** Analysis window in seconds (default: the whole run). */
  from?: number;
  to?: number;
  /** 1-based `.step` runs (default all). */
  steps?: number[];
  /** The run's `.log` (UTF-16LE or UTF-8): gives the runs their `.step` labels. */
  log?: Uint8Array;
}

/** Options of `settle` (defaults as `fastspice analyze --help`). */
export interface SettleOptions extends AnalysisOptions {
  /** The fundamental in Hz (cycles every 1/freq, anchored at the window end). */
  freq?: number;
  /** The signal whose rising crossings give the cycles (default the first signal). */
  periodFrom?: string;
  level?: number;
  hyst?: number;
  /** Relative tolerance of max |y| of the final cycle (default 1e-3). */
  tol?: number;
  abstol?: number;
  /** Cycles that must meet the criterion (default 5). */
  cycles?: number;
  metrics?: ("mean" | "rms" | "max" | "min")[];
  /** Length of the reported whole-cycle window (default all settled cycles). */
  windowCycles?: number;
}

/** Options of `stft` (defaults as `fastspice analyze --help`). */
export interface StftOptions extends AnalysisOptions {
  /** Frame length in s (default the shortest selected window / 16). */
  frame?: number;
  /** Frame start spacing in s (default frame * (1 - overlap)); excludes `overlap`. */
  hop?: number;
  /** Frame overlap, 0 <= overlap < 1 (default 0.5). */
  overlap?: number;
  /** FFT points per frame, a power of two from 4 to 1048576 (default automatic). */
  points?: number;
  window?: "rect" | "hann" | "hamming" | "blackman";
  /** Reported frequency range in Hz (default DC to Nyquist). */
  fmin?: number;
  fmax?: number;
  /** Size guard: most values of the whole grid (default 4194304); above it the call rejects (exit 2). */
  maxCells?: number;
  /** Above `maxCells`, raise the hop by an integer factor (a notice says so) instead of rejecting. */
  decimate?: boolean;
}

export interface StftSignal {
  name: string;
  unit: string;
  status: "ok" | "failed";
  error: string | null;
  /** Per frame: the largest bin in range (DC excluded); null where the range holds only DC. */
  peak_f: (number | null)[] | null;
  peak_db: (number | null)[] | null;
  /** Offset of this grid in the binary values (the package always has the engine write the binary). */
  offset?: number | null;
  /** Inline grid `db[frame][bin]` (only without the binary: null through the package). */
  db: number[][] | null;
  /** The grid, frame-major (frames x bins), dB of the trace's unit (peak); null when failed. */
  grid: Float32Array | null;
}

export interface StftRun {
  step: number;
  label: string | null;
  status: "ok" | "failed";
  error: string | null;
  /** The run's analysis window. */
  from: number | null;
  to: number | null;
  frames: number | null;
  /** Frame centre times (s). */
  t: number[] | null;
  signals: StftSignal[];
  notices: string[];
}

export interface StftReport {
  format: "fastspice-analysis-1";
  kind: "stft";
  source: string;
  /** As applied: frame, hop, decimation, points, window, df, fmin, fmax, k0, bins, cells, ... */
  options: {
    frame: number | null;
    hop: number | null;
    decimation: number;
    points: number | null;
    window: string;
    df: number | null;
    fmin: number | null;
    fmax: number | null;
    k0: number | null;
    bins: number | null;
    cells: number | null;
    [key: string]: unknown;
  };
  runs: StftRun[];
  summary: { runs: number; failed_runs: number; all_ok: boolean; frames: number[]; notices: string[] };
}

export interface WholeCycleWindow {
  t0: number;
  t1: number;
  cycles: number;
  period: number;
}

export interface SettleSignal {
  name: string;
  unit: string;
  status: "ok" | "failed";
  error: string | null;
  settled: boolean;
  settle_time: number | null;
  settled_cycles: number;
  /** max |y| of the final cycle (null when not computable). */
  scale: number | null;
  last_cycle: { t0: number; t1: number; mean: number; rms: number; max: number; min: number } | null;
  worst: { metric: string; t: number; rel: number } | null;
  window: WholeCycleWindow | null;
}

export interface SettleRun {
  step: number;
  label: string | null;
  status: "ok" | "failed";
  error: string | null;
  settled: boolean;
  settle_time: number | null;
  cycles: {
    count: number;
    period: number;
    freq: number;
    level: number | null;
    hyst: number | null;
    spread: number;
    irregular: boolean;
    t0: number;
    t1: number;
  } | null;
  signals: SettleSignal[];
  notices: string[];
}

export interface SettleReport {
  format: "fastspice-analysis-1";
  kind: "settle";
  source: string;
  options: Record<string, unknown>;
  runs: SettleRun[];
  summary: { runs: number; settled_runs: number; all_settled: boolean; latest_settle_time: number | null };
}

export interface AnalysisReports {
  settle: SettleReport;
  stats: StatsReport;
  jitter: JitterReport;
  eye: EyeReport;
  stability: StabilityReport;
  stft: StftReport;
  distortion: DistortionReport;
  noise: NoiseReport;
  power: PowerReport;
}
export interface AnalysisOptionsOf {
  settle: SettleOptions;
  stats: StatsOptions;
  jitter: JitterOptions;
  eye: EyeOptions;
  stability: StabilityOptions;
  stft: StftOptions;
  distortion: DistortionOptions;
  noise: NoiseOptions;
  power: PowerOptions;
}

/** The binary the package has `analyze stft` write its grid to (inside WORKDIR). */
const STFT_BIN = "stft.bin";
/** The binary of the `eye` density grids, and the mask text as a file. */
const EYE_BIN = "eye.bin";
const EYE_MASK = "eye.mask";

/** Command-line arguments of `fastspice analyze` for these options (raw at `rawPath`). */
export function analyzeArgs<K extends AnalysisKind>(kind: K, rawPath: string, o: AnalysisOptionsOf[K]): string[] {
  const a = ["analyze", kind, rawPath];
  for (const s of o.signals) a.push("--signal", s);
  if (o.from != null) a.push("--from", String(o.from));
  if (o.to != null) a.push("--to", String(o.to));
  if (o.steps) a.push("--steps", o.steps.join(","));
  if (kind === "power") powerArgs(a, o as PowerOptions);
  if (kind === "settle") {
    const s = o as SettleOptions;
    if (s.freq != null) a.push("--freq", String(s.freq));
    if (s.periodFrom != null) a.push("--period-from", s.periodFrom);
    if (s.level != null) a.push("--level", String(s.level));
    if (s.hyst != null) a.push("--hyst", String(s.hyst));
    if (s.tol != null) a.push("--tol", String(s.tol));
    if (s.abstol != null) a.push("--abstol", String(s.abstol));
    if (s.cycles != null) a.push("--cycles", String(s.cycles));
    if (s.metrics) a.push("--metrics", s.metrics.join(","));
    if (s.windowCycles != null) a.push("--window-cycles", String(s.windowCycles));
  }
  if (kind === "stats") a.push(...statsArgs(o as StatsOptions));
  if (kind === "jitter") jitterArgs(a, o as JitterOptions);
  if (kind === "eye") eyeArgs(a, o as EyeOptions, `${WORKDIR}/${EYE_MASK}`);
  if (kind === "stability") stabilityArgs(a, o as StabilityOptions);
  if (kind === "stft") {
    const s = o as StftOptions;
    if (s.frame != null) a.push("--frame", String(s.frame));
    if (s.hop != null) a.push("--hop", String(s.hop));
    if (s.overlap != null) a.push("--overlap", String(s.overlap));
    if (s.points != null) a.push("--points", String(s.points));
    if (s.window != null) a.push("--window", s.window);
    if (s.fmin != null) a.push("--fmin", String(s.fmin));
    if (s.fmax != null) a.push("--fmax", String(s.fmax));
    if (s.maxCells != null) a.push("--max-cells", String(s.maxCells));
    if (s.decimate) a.push("--decimate");
  }
  if (kind === "distortion") distortionArgs(a, o as DistortionOptions);
  if (kind === "noise") noiseArgs(a, o as NoiseOptions);
  a.push("--json");
  return a;
}

/** Error of an analysis run (usage error, unreadable raw); `exitCode` as `fastspice analyze`. */
export class AnalysisError extends Error {
  constructor(
    message: string,
    readonly exitCode: number,
  ) {
    super(message);
    this.name = "AnalysisError";
  }
}

/** The engine input of an analysis run on `raw` (shared by `analyzeInThread` and `Fastspice.analyze`). */
export function analyzeInput<K extends AnalysisKind>(
  module: WebAssembly.Module,
  raw: Uint8Array,
  kind: K,
  opts: AnalysisOptionsOf[K],
): CoreInput {
  const files: Record<string, Uint8Array> = { "run.raw": raw };
  if (opts.log) files["run.log"] = opts.log;
  const input: CoreInput = { deckName: "analyze.net", netlist: "", files, argv: analyzeArgs(kind, `${WORKDIR}/run.raw`, opts) };
  // the stft grid travels as f32 (compact), not as JSON numbers
  if (kind === "stft") input.argv?.splice(-1, 0, "--bin", `${WORKDIR}/${STFT_BIN}`);
  if (kind === "eye") {
    const e = opts as EyeOptions;
    if (e.mask != null) files[EYE_MASK] = new TextEncoder().encode(e.mask);
    if (e.grid !== false) input.argv?.splice(-1, 0, "--bin", `${WORKDIR}/${EYE_BIN}`);
  }
  // the threads build imports its shared memory (one engine thread: the analyses are serial)
  const memory = memoryLimits(module);
  if (memory) {
    input.memory = memory;
    input.threads = 1;
  }
  return input;
}

/** The report of a finished analysis run, or its error (exit 9 = a negative result with `--fail`: still a report). */
export function analyzeReport<K extends AnalysisKind>(out: CoreOutput): AnalysisReports[K] {
  if (out.trap) throw new AnalysisError(`fastspice analyze trapped: ${out.trap}`, out.exitCode);
  if (out.exitCode !== 0 && !(out.exitCode === 9 && out.stdout)) {
    throw new AnalysisError(out.stderr.trim() || `fastspice analyze exited ${out.exitCode}`, out.exitCode);
  }
  const rep = JSON.parse(out.stdout) as AnalysisReports[K];
  if ((rep as { kind: string }).kind === "stft") attachGrids(rep as StftReport, out.files[STFT_BIN]);
  if ((rep as { kind: string }).kind === "eye") attachDensity(rep as EyeReport, out.files[EYE_BIN]);
  return rep;
}

/** The little-endian f32 values of an engine binary (wasm is little-endian; copied when the bytes
 * are not 4-aligned). */
function f32(b: Uint8Array | undefined): Float32Array | null {
  const buf = b && (b.byteOffset % 4 === 0 ? b : b.slice());
  return buf ? new Float32Array(buf.buffer, buf.byteOffset, buf.byteLength / 4) : null;
}

/** Points each `eye` grid's `values` at its part of the f32 binary (null when absent). */
function attachDensity(rep: EyeReport, b: Uint8Array | undefined): void {
  const all = f32(b);
  for (const s of rep.runs.flatMap((r) => r.signals)) {
    const g = s.grid;
    if (g) g.values = all && g.offset != null ? all.subarray(g.offset, g.offset + g.time_bins * g.level_bins) : null;
  }
}

/** Points each `stft` signal's `grid` at its values in the f32 binary (null when absent). */
function attachGrids(rep: StftReport, b: Uint8Array | undefined): void {
  const bins = rep.options.bins ?? 0;
  const all = f32(b);
  for (const run of rep.runs) {
    for (const s of run.signals) {
      const n = (run.frames ?? 0) * bins;
      s.grid = all && s.status === "ok" && s.offset != null ? all.subarray(s.offset, s.offset + n) : null;
    }
  }
}

/**
 * Runs analysis `kind` on `raw` (the bytes of a `.raw`) in the current thread with the compiled
 * engine module. Blocks the thread while it runs (call it inside a worker in a browser; a page
 * uses `Fastspice.analyze`).
 */
export async function analyzeInThread<K extends AnalysisKind>(
  module: WebAssembly.Module,
  raw: Uint8Array,
  kind: K,
  opts: AnalysisOptionsOf[K],
): Promise<AnalysisReports[K]> {
  return analyzeReport<K>(await runCore(module, analyzeInput(module, raw, kind, opts)));
}
