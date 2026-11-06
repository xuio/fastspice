// Amplitude spectra of a raw's transient traces by the engine (`fastspice fft`, Rust crate
// fs-dsp), through the same wasm module that simulates: a web worker or Node
// calls `fftInThread` with the raw bytes of a run; a page calls `Fastspice.fft` (a worker per
// call, off the page's thread). Same definition as the playground's FFT view (resampled to N
// even points over the window, windowed, |X| / sum(w), x2 except DC and Nyquist).

import { type CoreInput, type CoreOutput, runCore, WORKDIR } from "./core.js";
import { memoryLimits } from "./threads.js";

export type FftWindow = "rect" | "hann" | "hamming" | "blackman";

export interface FftOptions {
  traces?: string[];
  /** Also CM = (L + N) / 2 and DM = (L - N) / 2 of the pair. */
  lisn?: [string, string];
  /** Window start / end in s (default: the whole run, the intersection of all .step runs). */
  from?: number;
  to?: number;
  /** N, a power of two (default: the stored points in the window, 1024 to 262144). */
  points?: number;
  window?: FftWindow;
  /** .step runs, 1-based (default all). */
  steps?: number[];
  /** 20 log10 of the amplitude instead of the amplitude. */
  db?: boolean;
  /** The run's .log (labels of .step runs). */
  log?: Uint8Array;
  /** Engine threads (series side by side); only the threads build uses more than 1. */
  jobs?: number;
}

export interface FftSeries {
  name: string;
  /** 1-based run. */
  run: number;
  label: string | null;
  unit: "V" | "A" | "";
  /** Bins 0 .. n / 2: amplitude (or dB with `db`). */
  mag: Float64Array;
}

export interface FftReport {
  format: "fastspice-fft-1";
  n: number;
  /** Bin spacing (Hz); bin k is at k * df. */
  df: number;
  window: FftWindow;
  from: number;
  to: number;
  db: boolean;
  series: FftSeries[];
}

/** Error of an FFT run (usage error, unreadable raw); `exitCode` as `fastspice fft`. */
export class FftError extends Error {
  constructor(
    message: string,
    readonly exitCode: number,
  ) {
    super(message);
    this.name = "FftError";
  }
}

const BIN = "spectra.bin";

/** Command-line arguments of `fastspice fft` for these options (raw at `rawPath`; values to `bin`). */
export function fftArgs(rawPath: string, o: FftOptions, bin?: string): string[] {
  const a = ["fft", rawPath, ...(o.traces ?? [])];
  if (o.lisn) a.push("--lisn", `${o.lisn[0]},${o.lisn[1]}`);
  if (o.from != null) a.push("--from", String(o.from));
  if (o.to != null) a.push("--to", String(o.to));
  if (o.points != null) a.push("--points", String(o.points));
  if (o.window) a.push("--window", o.window);
  if (o.steps) a.push("--steps", o.steps.join(","));
  if (o.db) a.push("--db");
  if (o.jobs != null) a.push("--jobs", String(o.jobs));
  a.push("--json");
  if (bin) a.push("--bin", bin);
  return a;
}

/** The engine input of an FFT run on `raw` (shared by `fftInThread` and `Fastspice.fft`). */
export function fftInput(module: WebAssembly.Module, raw: Uint8Array, opts: FftOptions = {}): CoreInput {
  const files: Record<string, Uint8Array> = { "run.raw": raw };
  if (opts.log) files["run.log"] = opts.log;
  const memory = memoryLimits(module);
  const jobs = memory ? Math.max(1, Math.floor(opts.jobs ?? 1)) : 1;
  const input: CoreInput = { deckName: "fft.net", netlist: "", files, argv: fftArgs(`${WORKDIR}/run.raw`, { ...opts, jobs }, `${WORKDIR}/${BIN}`) };
  // the threads build imports its shared memory and runs `jobs` engine threads
  if (memory) {
    input.memory = memory;
    input.threads = jobs;
  }
  return input;
}

interface FftJson extends Omit<FftReport, "series"> {
  series: { name: string; run: number; label: string | null; unit: FftSeries["unit"]; len: number; offset: number }[];
}

/** The report of a finished FFT run, or its error. */
export function fftReport(out: CoreOutput): FftReport {
  if (out.trap) throw new FftError(`fastspice fft trapped: ${out.trap}`, out.exitCode);
  if (out.exitCode !== 0) throw new FftError(out.stderr.trim() || `fastspice fft exited ${out.exitCode}`, out.exitCode);
  const j = JSON.parse(out.stdout) as FftJson;
  const b = out.files[BIN];
  if (!b) throw new FftError("fastspice fft wrote no values", out.exitCode);
  // little-endian f64 (wasm is little-endian; copy when the bytes are not 8-aligned)
  const buf = b.byteOffset % 8 === 0 ? b : b.slice();
  const all = new Float64Array(buf.buffer, buf.byteOffset, buf.byteLength / 8);
  return {
    ...j,
    series: j.series.map((s) => ({ name: s.name, run: s.run, label: s.label, unit: s.unit, mag: all.subarray(s.offset, s.offset + s.len) })),
  };
}

/**
 * Spectra of `raw` (the bytes of a `.raw`) in the current thread with the compiled engine module
 * (any build; a threads build compiled with `compileEngine`). Blocks the thread while it runs
 * (call it inside a worker in a browser; a page uses `Fastspice.fft`).
 */
export async function fftInThread(module: WebAssembly.Module, raw: Uint8Array, opts: FftOptions = {}): Promise<FftReport> {
  return fftReport(await runCore(module, fftInput(module, raw, opts)));
}
