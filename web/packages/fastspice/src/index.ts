// fastspice in the browser: the CLI compiled to wasm32-wasip1, one Web Worker per run.

import { type CoreInput, type CoreOutput, type OutputStream, runCore } from "./core.js";
import { type MeasResult, parseMeas } from "./meas.js";
import { type RawPlot, RawParseError } from "./raw.js";
import { FsrsReader, type StreamEvent } from "./fsrs.js";
import { RELAXED_PROBE } from "./probes.js";
import { type EmiOptions, type EmiReport, emiInput, emiReport } from "./emi.js";
import { type AnalysisKind, type AnalysisOptionsOf, type AnalysisReports, analyzeInput, analyzeReport } from "./analyze.js";
import { type FftOptions, type FftReport, fftInput, fftReport } from "./fft.js";
import { type PulseCatalog, pulsesArgs, pulsesInput, pulsesOutput } from "./pulses.js";
import type { WorkerMessage, WorkerRequest } from "./worker.js";
import { type ParsedRaw, parseOutput, rebuildRaw, stem } from "./post.js";
import { CancelledError, MAX_USES, MAX_USES_SHARED, MemoryReservationError, retryReservation, type WorkerLike, WorkerPool, workerJob } from "./pool.js";
import {
  defaultThreads,
  hasWasmThreads,
  type HelperMessage,
  type MemoryLimits,
  memoryLimits,
  type ModuleKind,
  moduleCandidates,
  registerEngine,
  runThreads,
  selectModule,
} from "./threads.js";

export { parseRaw, RawParseError } from "./raw.js";
export type { ParseRawOptions, RawFile, RawPlot, RawStep, RawVariable } from "./raw.js";
export { CancelledError, MemoryReservationError, RESERVE_RETRY_MS } from "./pool.js";
export { touchstoneFiles } from "./touchstone.js";
export type { TouchstoneFile } from "./touchstone.js";
export { measDetails, parseMeas } from "./meas.js";
export type { MeasResult, MeasValue } from "./meas.js";
export { WORKDIR } from "./core.js";
export type { OutputStream } from "./core.js";
export { FsrsReader, StreamFormatError } from "./fsrs.js";
export type { StreamEvent, StreamStep } from "./fsrs.js";
export {
  DEFAULT_MAX_THREADS,
  defaultThreads,
  ENGINE_MAX_THREADS,
  hasWasmThreads,
  moduleCandidates,
  runThreads,
  selectModule,
  sharedMemoryImport,
} from "./threads.js";
export type { MemoryLimits, ModuleKind } from "./threads.js";
export { EmiError, emiArgs, emiInThread } from "./emi.js";
export { FftError, fftArgs, fftInThread } from "./fft.js";
export type { FftOptions, FftReport, FftSeries, FftWindow } from "./fft.js";
export type { EmiBandScan, EmiDetector, EmiLine, EmiOptions, EmiReport, EmiRow, EmiVerdict } from "./emi.js";
export { AnalysisError, analyzeArgs, analyzeInThread } from "./analyze.js";
export { PulseError, pulseCatalogInThread, pulseLibInThread, pulsesArgs } from "./pulses.js";
export type { PulseCatalog, PulseEntry, PulseLevel } from "./pulses.js";
export type { IecHarmonic, IecVerdict, PowerOptions, PowerPair, PowerReport, PowerRun } from "./analyze-power.js";
export type {
  AnalysisKind,
  AnalysisOptions,
  AnalysisOptionsOf,
  AnalysisReports,
  SettleOptions,
  SettleReport,
  SettleRun,
  SettleSignal,
  StftOptions,
  StftReport,
  StftRun,
  StftSignal,
  WholeCycleWindow,
} from "./analyze.js";
export type { EyeDfe, EyeEqualizer, EyeGrid, EyeMask, EyeOptions, EyeReport, EyeRun, EyeSignal } from "./analyze-eye.js";
export type { JitterOptions, JitterReport, JitterRun, JitterSignal } from "./analyze-jitter.js";
export type { StatsOptions, StatsQuantity, StatsReport } from "./analyze-stats.js";
export type { StabilityLoop, StabilityOptions, StabilityReport, StabilityResponse, StabilityRun } from "./analyze-stability.js";
export type {
  DistortionComponent,
  DistortionOptions,
  DistortionReport,
  DistortionRun,
  DistortionSignal,
  DspWindow,
  NoiseBand,
  NoiseOptions,
  NoiseReport,
  NoiseRun,
  NoiseSignal,
} from "./analyze-dsp.js";

/** One batch of decoded stream frames (see `RunOptions.onStream`). */
export interface StreamUpdate {
  /** Frames decoded from the bytes that just arrived, in stream order (may be empty). */
  events: StreamEvent[];
  /** The reader: `reader.plot()` = every row so far, `reader.rows`, `reader.steps`. */
  reader: FsrsReader;
  elapsedMs: number;
}

export interface RunOptions {
  /** Files next to the deck (`.lib`, `.include`, PWL data ...), paths relative to the deck. */
  files?: Record<string, string | Uint8Array>;
  /** Extra CLI arguments, e.g. `["--raw-double"]` or `["--option", "reltol=1e-4"]`. */
  args?: string[];
  /** Deck file name (default `deck.net`); output files are named after it. */
  deckName?: string;
  /** Receives the CLI's stdout/stderr text while the run is going. */
  onProgress?: (p: { stream: OutputStream; text: string; elapsedMs: number }) => void;
  /** Aborting cancels the run (the worker is terminated). */
  signal?: AbortSignal;
  /**
   * Live waveform: the run streams its rows (`--raw-stream`, FSRS-1) and this is called as
   * they arrive. The result's `.raw` is rebuilt from the complete stream (the same bytes as
   * a run without streaming). Not with `--no-raw`.
   */
  onStream?: (u: StreamUpdate) => void;
  /**
   * Engine memory: the size of the wasm linear memory (`WebAssembly.Memory.buffer.byteLength`,
   * exact bytes). Sampled when output or stream data arrives, at most every 500 ms, plus once
   * at the start and once at the end of the run.
   */
  onMemory?: (p: { wasmBytes: number; elapsedMs: number }) => void;
  /**
   * Threads build only: engine threads for this run (MT-1 maximum, the engine thread
   * included), at most `Fastspice.threads`. Default: `Fastspice.threads` (worker runs), 1
   * (`runInThread`). The results are the same for every count.
   */
  threads?: number;
  /** Extra environment variables of the run, `NAME=value` (engine switches, e.g. for tests). */
  env?: string[];
}

export interface RunResult {
  /** CLI exit code: 0 = success. 134 = the engine aborted (see `trap`). */
  exitCode: number;
  /** The deck's .log (LTspice-style), "" if none was written. */
  log: string;
  stdout: string;
  stderr: string;
  /** .meas results of the first (or only) run: name -> value. */
  meas: Record<string, number>;
  /** All .meas results, including every .step run. */
  measAll: MeasResult;
  /** The .raw file bytes, or null (no analysis output or a failed run). */
  raw: Uint8Array | null;
  /** First plot of the .raw (the main analysis), or null. */
  waveform: RawPlot | null;
  /**
   * Every plot of the .raw. A failed run's (exit code != 0) .raw may end early: its complete
   * points are kept and the plot carries `truncated`.
   */
  plots: RawPlot[];
  /**
   * Failed runs only: why their .raw could not be read (then `plots` is empty). A successful
   * run whose .raw cannot be read rejects with RawParseError instead.
   */
  rawError?: string;
  /** Every file the run wrote, paths relative to the deck directory. */
  files: Record<string, Uint8Array>;
  /** Wall time of the run as seen by the caller, from the start until the result arrived. */
  elapsedMs: number;
  /** Wall time of the engine itself (`wasi.start`), measured where it ran (in the worker). */
  engineMs?: number;
  /** Wall time of instantiating the module (threads build: and starting its threads). */
  instantiateMs?: number;
  /** Set when the engine trapped (panic). */
  trap?: string;
  /** Engine threads the run had (threads build; MT-1 itself may use fewer on a small deck). */
  threads?: number;
}


export interface CreateOptions {
  /** URL of fastspice.wasm (default: next to this module). */
  wasmUrl?: string | URL;
  /** An already compiled module (skips fetching; a threads build must come from `compileEngine`). */
  wasmModule?: WebAssembly.Module;
  /** URL of the worker script (default: worker.js next to this module). */
  workerUrl?: string | URL;
  /**
   * Most engine threads per run (threads build). Default: `defaultThreads(hardwareConcurrency)`
   * = min(cores - 1, 4) (DEFAULT_MAX_THREADS). 1 never loads the threads build. Runs that
   * overlap share max(cores - 1, threads) engine threads (`runThreads`), so the instance never
   * starts more engine threads than cores.
   */
  threads?: number;
}

export interface Fastspice {
  /**
   * Runs one deck in a worker of the instance's pool (a fresh engine instance per run; a
   * worker is reused only after a run that ended cleanly). Concurrent runs use separate
   * workers. The promise always settles.
   */
  run(netlist: string, opts?: RunOptions): Promise<RunResult>;
  /** Cancels every run in flight (each rejects with CancelledError; their workers end). */
  cancelAll(): void;
  /** Cancels every run and ends every worker; later runs reject. */
  dispose(): void;
  /** Workers started and runs that reused an idle worker, so far. */
  readonly poolStats: { spawned: number; reused: number; idle: number };
  /** The compiled engine module. */
  readonly module: WebAssembly.Module;
  /** Which build it is ("custom": `wasmUrl` / `wasmModule`). */
  readonly kind: ModuleKind | "custom";
  /** Most engine threads per run: > 1 only with the threads build. */
  readonly threads: number;
  /**
   * The engine's EMI receiver (`fastspice emi`, fs-emi) on the bytes of a transient `.raw`, in a
   * fresh worker; rejects with EmiError on a usage error or an unreadable raw, with
   * CancelledError on `signal` or `cancelAll`.
   */
  emi(raw: Uint8Array, opts?: EmiOptions, signal?: AbortSignal): Promise<EmiReport>;
  /**
   * A post-processing analysis of the engine (`fastspice analyze KIND`, fs-analysis, e.g.
   * "settle") on the bytes of a transient `.raw`, in a fresh worker; rejects with AnalysisError
   * on a usage error or an unreadable raw, with CancelledError on `signal` or `cancelAll`.
   */
  analyze<K extends AnalysisKind>(
    raw: Uint8Array,
    kind: K,
    opts: AnalysisOptionsOf[K],
    signal?: AbortSignal,
  ): Promise<AnalysisReports[K]>;
  /**
   * Amplitude spectra of a transient `.raw`'s traces by the engine (`fastspice fft`, fs-dsp; the
   * playground FFT view's definition), in a fresh worker; rejects with FftError on a usage error
   * or an unreadable raw, with CancelledError on `signal` or `cancelAll`.
   */
  fft(raw: Uint8Array, opts?: FftOptions, signal?: AbortSignal): Promise<FftReport>;
  /** The standard test-pulse catalogue (`fastspice pulses list --json`), in a fresh worker. */
  pulses(signal?: AbortSignal): Promise<PulseCatalog>;
  /**
   * The `.lib` text of pulse `name` at `level` (`fastspice pulses write NAME --level N -o -`),
   * in a fresh worker; rejects with PulseError on an unknown name or level.
   */
  pulseLib(name: string, level: number, signal?: AbortSignal): Promise<string>;
}

const dec8 = new TextDecoder();
const dec16 = new TextDecoder("utf-16le");

/** Decodes a .log file: UTF-16LE (LTspice style) or UTF-8. */
export function decodeText(b: Uint8Array): string {
  let s: string;
  if (b.length >= 2 && b[0] === 0xff && b[1] === 0xfe) s = dec16.decode(b.subarray(2));
  else if (b.length >= 2 && b[0] !== 0 && b[1] === 0) s = dec16.decode(b);
  else s = dec8.decode(b);
  return s.replace(/\r\n/g, "\n");
}

/**
 * Turns the raw CLI output into a RunResult (the in-thread path; worker runs rebuild and parse
 * the .raw in the worker and finish with `assemble`). A streamed run's .raw is rebuilt from
 * the complete stream. Throws RawParseError when a successful run's .raw cannot be read.
 */
export function toResult(deckName: string, out: CoreOutput, elapsedMs: number, stream?: FsrsReader): RunResult {
  rebuildRaw(deckName, out, stream);
  return assemble(deckName, out, elapsedMs, parseOutput(deckName, out));
}

/** RunResult from the CLI output and its parsed .raw (cheap: the log and .meas only). */
function assemble(deckName: string, out: CoreOutput, elapsedMs: number, parsed: ParsedRaw): RunResult {
  if (parsed.rawError !== undefined && out.exitCode === 0) throw new RawParseError(parsed.rawError);
  const s = stem(deckName);
  const logBytes = out.files[`${s}.log`];
  const log = logBytes ? decodeText(logBytes) : "";
  const raw = out.files[`${s}.raw`] ?? null;
  const plots = parsed.plots;
  const measAll = parseMeas(log);
  const meas: Record<string, number> = {};
  for (const [k, v] of Object.entries(measAll)) {
    const first = v.find((x) => x !== null);
    if (first !== undefined && first !== null) meas[k] = first;
  }
  const r: RunResult = {
    exitCode: out.exitCode,
    log,
    stdout: out.stdout,
    stderr: out.stderr,
    meas,
    measAll,
    raw,
    waveform: plots[0] ?? null,
    plots,
    files: out.files,
    elapsedMs,
  };
  if (parsed.rawError !== undefined) r.rawError = parsed.rawError;
  if (out.trap !== undefined) r.trap = out.trap;
  if (out.timing) {
    r.engineMs = out.timing.engineMs;
    r.instantiateMs = out.timing.instantiateMs;
  }
  if (out.threads !== undefined) r.threads = out.threads;
  return r;
}

/**
 * Compiles an engine build from its bytes; for the threads build it also records the limits of
 * its shared memory, which its runs need.
 */
export async function compileEngine(bytes: Uint8Array): Promise<WebAssembly.Module> {
  const m = await WebAssembly.compile(bytes as Uint8Array<ArrayBuffer>);
  registerEngine(m, bytes);
  return m;
}

function input(netlist: string, opts: RunOptions, module: WebAssembly.Module, threads: number): CoreInput {
  const i: CoreInput = { deckName: opts.deckName ?? "deck.net", netlist };
  if (opts.files) i.files = opts.files;
  if (opts.args) i.args = opts.args;
  if (opts.env) i.env = opts.env;
  const mem = memoryLimits(module);
  if (mem) {
    i.memory = mem;
    i.threads = Math.max(1, Math.floor(opts.threads ?? threads));
  }
  return i;
}

/**
 * Runs a deck in the current thread (no worker): for Node or code already inside a worker.
 * It blocks the thread until the simulation ends.
 */
export async function runInThread(module: WebAssembly.Module, netlist: string, opts: RunOptions = {}): Promise<RunResult> {
  const t0 = performance.now();
  const i = input(netlist, opts, module, 1);
  const reader = opts.onStream ? new FsrsReader() : undefined;
  const onBytes = reader
    ? (b: Uint8Array) => opts.onStream!({ events: reader.push(b), reader, elapsedMs: performance.now() - t0 })
    : undefined;
  const out = await runCore(
    module,
    i,
    (stream, text) => opts.onProgress?.({ stream, text, elapsedMs: performance.now() - t0 }),
    onBytes,
    opts.onMemory ? (wasmBytes) => opts.onMemory!({ wasmBytes, elapsedMs: performance.now() - t0 }) : undefined,
  );
  return toResult(i.deckName, out, performance.now() - t0, reader);
}

/** True when this host runs WebAssembly relaxed SIMD (then the faster engine build is used). */
export function hasRelaxedSimd(): boolean {
  try {
    return WebAssembly.validate(RELAXED_PROBE);
  } catch {
    return false;
  }
}

// Literal `new URL("./x.wasm", import.meta.url)` expressions: bundlers (Vite) find and emit the
// files only from this static form (a URL built from a variable left the playground without
// any .wasm).
const FILES: Record<ModuleKind, () => URL> = {
  threads: () => new URL("./fastspice-threads.wasm", import.meta.url),
  relaxed: () => new URL("./fastspice-relaxed.wasm", import.meta.url),
  plain: () => new URL("./fastspice.wasm", import.meta.url),
};

/**
 * The engine module. Default, best first (`moduleCandidates`): `fastspice-threads.wasm`
 * (relaxed SIMD + WebAssembly threads: the engine's MT-1 threads as Workers) where the page is
 * cross-origin isolated, threads and relaxed SIMD validate and more than one engine thread is
 * available; `fastspice-relaxed.wasm` (relaxed SIMD: hardware fma where a startup probe proves
 * `relaxed_madd` fused, the same bits as the software fma) where relaxed SIMD validates; else
 * `fastspice.wasm` (software fma). A missing file (404, or a dev server's HTML fallback) or a
 * failed compile moves on to the next.
 */
async function compile(opts: CreateOptions, threads: number): Promise<{ module: WebAssembly.Module; kind: ModuleKind | "custom" }> {
  if (opts.wasmModule) return { module: opts.wasmModule, kind: "custom" };
  if (opts.wasmUrl !== undefined) return { module: await load(opts.wasmUrl, false), kind: "custom" };
  const kinds = moduleCandidates({ threads: hasWasmThreads(), relaxed: hasRelaxedSimd(), engineThreads: threads });
  const { kind, value } = await selectModule(kinds, (k) => load(FILES[k](), k === "threads"));
  return { module: value, kind };
}

async function load(url: string | URL, threads: boolean): Promise<WebAssembly.Module> {
  const res = await fetch(url);
  if (!res.ok) throw new Error(`fastspice: cannot load ${String(url)}: HTTP ${res.status}`);
  const type = res.headers.get("content-type") ?? "";
  if (threads) {
    // the memory limits come from the bytes; compile from the stream where possible (the
    // browser's code cache), read the import section from a copy
    const copy = res.clone();
    const [m, bytes] = await Promise.all([
      type.startsWith("application/wasm") && WebAssembly.compileStreaming ? WebAssembly.compileStreaming(res) : copy.clone().arrayBuffer().then((b) => WebAssembly.compile(b)),
      copy.arrayBuffer().then((b) => new Uint8Array(b)),
    ]);
    registerEngine(m, bytes);
    const lim = memoryLimits(m);
    if (!lim) throw new Error("fastspice: not a threads build");
    // a host that cannot reserve the shared memory (e.g. a small device) takes the next build
    new WebAssembly.Memory({ initial: lim.initial, maximum: lim.maximum, shared: true });
    return m;
  }
  if (type.startsWith("application/wasm") && WebAssembly.compileStreaming) {
    return WebAssembly.compileStreaming(res);
  }
  const bytes = new Uint8Array(await res.arrayBuffer());
  const m = await WebAssembly.compile(bytes);
  registerEngine(m, bytes);
  return m;
}

/**
 * Loads and compiles the engine once; runs then go to a pool of workers (each run instantiates
 * the shared module afresh in its worker).
 */
export async function createFastspice(opts: CreateOptions = {}): Promise<Fastspice> {
  const cores = globalThis.navigator?.hardwareConcurrency;
  const maxThreads = Math.max(1, Math.floor(opts.threads ?? defaultThreads(cores)));
  const { module, kind } = await compile(opts, maxThreads);
  const spawn = (): WorkerLike =>
    (opts.workerUrl
      ? new Worker(opts.workerUrl, { type: "module" })
      : new Worker(new URL("./worker.js", import.meta.url), { type: "module" })) as unknown as WorkerLike;
  return engineOn(module, kind, maxThreads, cores, spawn);
}

/**
 * The Fastspice instance on a compiled module with workers from `spawn` (exported for tests:
 * fake workers). Not part of the public API.
 */
export function engineOn(
  module: WebAssembly.Module,
  kind: ModuleKind | "custom",
  maxThreads: number,
  cores: number | undefined,
  spawn: () => WorkerLike,
  startTimeoutMs?: number,
): Fastspice {
  const threads = memoryLimits(module) ? maxThreads : 1;
  // engine threads of the live runs, against the cores
  const budget = Math.max(maxThreads, (Number.isFinite(cores) && cores! > 0 ? Math.floor(cores!) : 1) - 1);
  let busy = 0;
  const live = new Set<() => void>();
  // idle workers kept: as many as runs can overlap on the budget
  const pool = new WorkerPool(spawn, Math.max(1, budget), undefined, memoryLimits(module) ? MAX_USES_SHARED : MAX_USES);
  const reserve = (n: number) => () => {
    busy += n;
    return () => {
      busy -= n;
    };
  };

  // an error message of the worker: a memory that could not be reserved before the engine
  // started is retried (retryReservation)
  const workerError = (m: { message: string; reserve?: boolean }) =>
    m.reserve ? new MemoryReservationError(`fastspice: ${m.message}`) : new Error(`fastspice: ${m.message}`);

  const run = (netlist: string, ro: RunOptions = {}): Promise<RunResult> => retryReservation(() => runOnce(netlist, ro), ro.signal);

  const runOnce = (netlist: string, ro: RunOptions): Promise<RunResult> => {
    const granted = runThreads(ro.threads ?? threads, threads, budget, busy);
    const t0 = performance.now();
    const reader = ro.onStream ? new FsrsReader() : undefined;
    const ports: MessagePort[] = [];
    // text so far (a trap in an engine thread ends the run with what was written)
    const text = { stdout: "", stderr: "" };
    let deckName = ro.deckName ?? "deck.net";
    let ctl: { done(v: RunResult, reusable: boolean): void; fail(e: unknown): void } | undefined;
    const output = (stream: OutputStream, s: string) => {
      text[stream] += s;
      ro.onProgress?.({ stream, text: s, elapsedMs: performance.now() - t0 });
    };
    // engine threads (threads build): their output and traps; the engine thread blocks on a
    // trapped thread forever, so a trap ends the run here as an abort (exit code 134)
    const fromHelper = (m: HelperMessage) => {
      try {
        if (m.type === "output") output(m.stream, m.text);
        else if (m.type === "trap") {
          const out: CoreOutput = { exitCode: 134, stdout: text.stdout, stderr: text.stderr, files: {}, trap: m.message };
          ctl?.done(toResult(deckName, out, performance.now() - t0), false);
        }
      } catch (e) {
        ctl?.fail(e);
      }
    };
    return workerJob<RunResult>({
      pool,
      signal: ro.signal,
      live,
      reserve: reserve(granted),
      request: () => {
        const i = input(netlist, { ...ro, threads: granted }, module, threads);
        deckName = i.deckName;
        const req: WorkerRequest = { module, input: i, stream: reader !== undefined, memory: ro.onMemory !== undefined, parse: true };
        return { req };
      },
      onEnd: () => {
        for (const p of ports) {
          p.onmessage = null;
          p.close();
        }
      },
      startTimeoutMs,
      onMessage: (m: WorkerMessage, c) => {
        ctl = c;
        if (m.type === "output") {
          output(m.stream, m.text);
        } else if (m.type === "memory") {
          ro.onMemory?.({ wasmBytes: m.wasmBytes, elapsedMs: performance.now() - t0 });
        } else if (m.type === "helpers") {
          for (const p of m.ports) {
            ports.push(p);
            p.onmessage = (e: MessageEvent<HelperMessage>) => fromHelper(e.data);
          }
        } else if (m.type === "fsrs") {
          if (reader) ro.onStream!({ events: reader.push(m.bytes), reader, elapsedMs: performance.now() - t0 });
        } else if (m.type === "done") {
          const parsed: ParsedRaw = { plots: m.plots ?? [] };
          if (m.rawError !== undefined) parsed.rawError = m.rawError;
          const r = assemble(deckName, m.out, performance.now() - t0, parsed);
          if (ports.length > 0) {
            // threads build: with the engine threads' output (their ports), in arrival order
            r.stdout = text.stdout;
            r.stderr = text.stderr;
          }
          c.done(r, true);
        } else if (m.type === "error") {
          c.fail(workerError(m));
        }
      },
    });
  };

  // a post-processing call of the CLI (`emi`, `fft`, `analyze`) on a pooled worker, decoded by
  // `decode`; `make` builds the input for the granted engine threads (`want`, granted like a
  // run's: threads build only, the plain builds run one; default 1, the serial tools); settles
  // on error/cancel and releases the thread budget like a run
  const postRun = <T>(
    make: (jobs: number) => CoreInput,
    decode: (out: CoreOutput) => T,
    signal?: AbortSignal,
    want = 1,
  ): Promise<T> =>
    retryReservation(() => {
      const granted = runThreads(want, threads, budget, busy);
      return workerJob<T>({
        pool,
        signal,
        live,
        reserve: reserve(granted),
        request: () => ({ req: { module, input: make(granted) } }),
        startTimeoutMs,
        onMessage: (m: WorkerMessage, c) => {
          if (m.type === "done") c.done(decode(m.out), true);
          else if (m.type === "error") c.fail(workerError(m));
        },
      });
    }, signal);

  const emi = (raw: Uint8Array, eo: EmiOptions = {}, signal?: AbortSignal): Promise<EmiReport> =>
    postRun((jobs) => emiInput(module, raw, { ...eo, jobs }), emiReport, signal, eo.jobs ?? threads);
  const fft = (raw: Uint8Array, fo: FftOptions = {}, signal?: AbortSignal): Promise<FftReport> =>
    postRun((jobs) => fftInput(module, raw, { ...fo, jobs }), fftReport, signal, fo.jobs ?? threads);

  const analyze = <K extends AnalysisKind>(
    raw: Uint8Array,
    kind: K,
    o: AnalysisOptionsOf[K],
    signal?: AbortSignal,
  ): Promise<AnalysisReports[K]> => postRun(() => analyzeInput(module, raw, kind, o), (out) => analyzeReport<K>(out), signal);

  const pulses = (signal?: AbortSignal): Promise<PulseCatalog> =>
    postRun(() => pulsesInput(module, pulsesArgs()), (out) => JSON.parse(pulsesOutput(out)) as PulseCatalog, signal);

  const pulseLib = (name: string, level: number, signal?: AbortSignal): Promise<string> =>
    postRun(() => pulsesInput(module, pulsesArgs(name, level)), pulsesOutput, signal);

  const cancelAll = () => {
    for (const c of [...live]) c();
  };
  return {
    run,
    emi,
    fft,
    analyze,
    pulses,
    pulseLib,
    cancelAll,
    dispose: () => {
      cancelAll();
      pool.close(true);
    },
    get poolStats() {
      return { spawned: pool.spawned, reused: pool.reused, idle: pool.idleCount };
    },
    module,
    kind,
    threads,
  };
}
