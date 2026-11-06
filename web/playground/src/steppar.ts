// Parallel .step runs: the deck's .step points run on a pool of Web Workers, each
// with its own engine instance (no SharedArrayBuffer, no COOP/COEP). The engine does the
// splitting and the merging (hidden CLI flags, fs-cli stepsplit.rs):
//   --step-count    prints how many points the deck splits into (1: not stepped / .dc temp)
//   --step-only i   simulates point i, writes its result to <stem>.step-<i>.fspt
//   --step-merge    reads every point's file in step order and writes .raw/.log/.meas through
//                   the run's normal output phase: the outputs are the sequential run's.
// Point 0 streams live (the plot shows it while the others run); the merge run streams the
// whole result in step order.

import { CancelledError, type Fastspice, type RunOptions, type RunResult } from "fastspice";

/** Most workers a parallel run uses (each holds one engine instance and its memory). */
export const MAX_POOL = 4;
/** Decks (plus their files) above this size run sequentially (memory guard). */
export const MAX_PARALLEL_INPUT_BYTES = 4 << 20;

/** A deck with a .step card (outside comments); only these are asked for their point count. */
export function hasStep(netlist: string): boolean {
  return /^[ \t]*\.step\b/im.test(netlist);
}

/**
 * Workers for a run of `steps` points: min(steps, cores - 1, MAX_POOL); 1 (= sequential)
 * for an unstepped deck, a single core, or an input above the memory guard.
 */
export function poolSize(steps: number, cores: number, inputBytes: number): number {
  // NaN: unknown count (sequential); Infinity is allowed: runParallel asks with it whether
  // the cores and the input size permit a pool at all (an isFinite test here returned 1 for
  // every deck, so the parallel path never ran)
  if (Number.isNaN(steps) || steps < 2 || inputBytes > MAX_PARALLEL_INPUT_BYTES) return 1;
  const c = Number.isFinite(cores) && cores > 0 ? Math.floor(cores) : 1;
  return Math.max(1, Math.min(steps, c - 1, MAX_POOL));
}

/**
 * Engine threads per point run of a pool of `workers` (threads build): the cores
 * minus one (the page) shared out, so the pool's threads together stay at most cores - 1;
 * at most `engineThreads` (Fastspice.threads), at least 1. The outputs are the same for
 * every count.
 */
export function pointThreads(engineThreads: number, cores: number, workers: number): number {
  const c = Number.isFinite(cores) && cores > 0 ? Math.floor(cores) : 1;
  const w = Number.isFinite(workers) && workers > 0 ? Math.floor(workers) : 1;
  const e = Number.isFinite(engineThreads) && engineThreads > 0 ? Math.floor(engineThreads) : 1;
  return Math.max(1, Math.min(e, Math.floor((c - 1) / w)));
}

/** The point result file of step `i` next to `deckName` (fs-cli stepsplit::point_file). */
export function pointFile(deckName: string, i: number): string {
  const base = deckName.replace(/\\/g, "/");
  const dot = base.lastIndexOf(".");
  const stem = dot > base.lastIndexOf("/") ? base.slice(0, dot) : base;
  return `${stem}.step-${i}.fspt`;
}

/**
 * Runs `task(0..n-1)` with at most `size` in flight, in index order of start; resolves with
 * the results in index order. The first rejection rejects at once (`onFail` is called first,
 * so the caller can stop the tasks still running) and starts no further task. `othersAfter`:
 * the lanes besides the first start only when it settles (task 0 runs alone until then).
 */
export async function runOrdered<T>(
  n: number,
  size: number,
  task: (i: number) => Promise<T>,
  onFail: () => void = () => {},
  othersAfter?: Promise<unknown>,
): Promise<T[]> {
  const out = new Array<T>(n);
  let next = 0;
  let failed = false;
  const lane = async (_: unknown, k: number): Promise<void> => {
    if (k > 0 && othersAfter) await othersAfter.catch(() => {});
    while (!failed && next < n) {
      const i = next++;
      try {
        out[i] = await task(i);
      } catch (e) {
        if (!failed) {
          failed = true;
          onFail();
        }
        throw e;
      }
    }
  };
  const lanes = Array.from({ length: Math.max(1, Math.min(size, n)) }, lane);
  await Promise.all(lanes);
  return out;
}

/**
 * When a stepped deck runs sequentially, from point 0's ENGINE time (wasi.start in its worker)
 * and the build. Measured (M4 10 cores, 4 workers, headless Chromium, RC decks
 * N = 10/40/100 points x 2k-50k time steps, click-to-done wall, best of 2)
 * - threads build: every point gets a fresh worker, a fresh shared memory and its engine
 *   threads, so the parallel run lost below ~12-16 ms per point at every N (N100: 9 ms/point
 *   seq 859 vs par 959 ms; 12 ms/point seq 1805 vs par 1662 ms) and for short decks overall
 *   (N10: 28 ms/point x 10 = 280 ms total, par 375 vs seq 447 ms, won).
 * - plain/relaxed builds (pooled workers, 16 runs each): the parallel run tied or won from
 *   ~30 ms total (N10 x 3 ms: 50 vs 56 ms; N40 x 5 ms: 149 vs 144 ms).
*/
export const SEQUENTIAL_POINT_MS_THREADS = 15;
export const SEQUENTIAL_BELOW_MS_THREADS = 150;
export const SEQUENTIAL_BELOW_MS = 50;
/**
 * A point run repeats the deck's parse and setup (the `--step-count` run's engine time), the
 * sequential run does it once. When the setup is at least this share of point 0, the deck runs
 * sequentially (M4 Chromium, no COOP/COEP = relaxed build, mc example = 100
 * points: setup 2.4-6.4 ms of point 0's 3.8-12.3 ms (share 0.52-0.81, cold first run lowest),
 * while the sequential run took 27-68 ms for all 100 points and the pool 130-250 ms; the old
 * `point0 x N < 50 ms` rule read 380-1230 ms and went parallel). Break-even without overheads is
 * setup/point0 = 1 - 1/workers (0.75 at 4); the point run's own overhead (point file, exit) makes
 * point0 - setup overstate a point's sequential cost (mc: 1.2 ms vs 0.3 ms), hence the margin.
 * A share is independent of the machine's and the browser's speed.
*/
export const SEQUENTIAL_SETUP_SHARE = 0.4;
/**
 * Point 0 runs alone up to this long: the pool's other workers start when it is done
 * or after this time. A cheap deck is then decided before any further worker starts, and its
 * point 0 is not slowed by their start-up (a cold first run read setup 6.4 of 12.3 ms with
 * the pool starting alongside; 3.8 ms warm). Costs a parallel run at most this much.
*/
export const POINT0_ALONE_MS = 20;

/**
 * True when the measured point 0 says the whole deck is cheaper to run sequentially.
 * `setupMs`: engine time of the deck's parse and setup (the `--step-count` run); the per-point
 * work is point 0 minus it (0 when unknown: point 0 counts whole, the rule).
*/
export function preferSequential(point0Ms: number, steps: number, threadsBuild: boolean, setupMs = 0): boolean {
  if (!Number.isFinite(point0Ms) || point0Ms < 0) return false;
  const setup = Number.isFinite(setupMs) && setupMs > 0 ? Math.min(setupMs, point0Ms) : 0;
  if (setup > 0 && setup >= SEQUENTIAL_SETUP_SHARE * point0Ms) return true;
  const work = point0Ms - setup;
  if (threadsBuild) return point0Ms < SEQUENTIAL_POINT_MS_THREADS || point0Ms * steps < SEQUENTIAL_BELOW_MS_THREADS;
  return work * steps < SEQUENTIAL_BELOW_MS;
}

/** Point 0 showed a cheap deck: the pool stops and the sequential run takes over (no message). */
class CheapDeck extends Error {}

/** Why a parallel run handed over to the sequential one (shown in Output, never silent). */
export class ParallelFallback extends Error {}

export interface ParallelInfo {
  steps: number;
  workers: number;
  /** Engine threads of each point run (pointThreads; > 1 only with the threads build). */
  threads: number;
  /** Engine time of point 0 (wasi.start in its worker), ms: the preferSequential estimate. */
  point0Ms: number;
  /** Engine time of the `--step-count` run (parse and setup, repeated by every point run), ms. */
  setupMs: number;
  /** Sum of the point runs' times (CPU-ish work), ms. */
  pointMs: number;
  mergeMs: number;
}

/**
 * Runs a stepped deck in parallel and returns the merged result (the sequential run's
 * outputs) or null when the deck should run sequentially (not stepped, 1 worker). Throws
 * ParallelFallback when a worker failed to start or a point run failed outside the engine's
 * own result (the caller then runs the deck sequentially); CancelledError on abort.
 */
export async function runParallel(
  engine: Fastspice,
  netlist: string,
  opts: RunOptions & { deckName: string },
  cores: number,
  onInfo: (msg: string) => void,
): Promise<{ result: RunResult; info: ParallelInfo } | null> {
  if (!hasStep(netlist)) return null;
  const files = opts.files ?? {};
  let bytes = netlist.length;
  for (const v of Object.values(files)) bytes += typeof v === "string" ? v.length : v.length;
  if (poolSize(Number.POSITIVE_INFINITY, cores, bytes) < 2) return null;
  const base: RunOptions = { deckName: opts.deckName, files, signal: opts.signal };
  const count = await engine.run(netlist, { ...base, args: [...(opts.args ?? []), "--step-count"] });
  const steps = count.exitCode === 0 ? Number.parseInt(count.stdout.trim(), 10) : Number.NaN;
  // the count run parses and sets the deck up and stops: every point run repeats that part
  const setupMs = count.engineMs ?? count.elapsedMs;
  if (!Number.isInteger(steps)) return null; // a load error: the sequential run reports it
  const workers = poolSize(steps, cores, bytes);
  if (workers < 2) return null;
  onInfo(`${steps} .step runs on ${workers} workers`);
  const threads = pointThreads(engine.threads, cores, workers);
  const local = new AbortController();
  const stop = () => local.abort();
  opts.signal?.addEventListener("abort", stop);
  let pointMs = 0;
  let point0Ms = Number.NaN;
  let done = 0;
  let point0Done = () => {};
  const point0Settled = new Promise<void>((resolve) => (point0Done = resolve));
  const timer = setTimeout(point0Done, POINT0_ALONE_MS);
  try {
    const parts = await runOrdered(
      steps,
      workers,
      async (i) => {
        const run = engine.run(netlist, {
          ...base,
          signal: local.signal,
          threads,
          args: [...(opts.args ?? []), "--step-only", String(i)],
          // point 0 is the live preview; the others report when they are done
          ...(i === 0 ? { onStream: opts.onStream, onMemory: opts.onMemory, onProgress: opts.onProgress } : {}),
        });
        if (i === 0) run.then(point0Done, point0Done);
        const r = await run;
        const f = r.files[pointFile(opts.deckName, i)];
        if (r.exitCode !== 0 || !f) {
          throw new ParallelFallback(`step ${i + 1}: exit code ${r.exitCode}${f ? "" : ", no result file"}`);
        }
        // point 0 starts first: a cheap deck stops the pool (the others are cancelled)
        if (i === 0) point0Ms = r.engineMs ?? r.elapsedMs;
        if (i === 0 && preferSequential(point0Ms, steps, engine.kind === "threads", setupMs)) throw new CheapDeck();
        pointMs += r.elapsedMs;
        done++;
        onInfo(`${done}/${steps} .step runs done on ${workers} workers`);
        return { f, stdout: r.stdout, stderr: r.stderr };
      },
      stop,
      point0Settled,
    );
    const merged: Record<string, string | Uint8Array> = { ...files };
    parts.forEach((p, i) => (merged[pointFile(opts.deckName, i)] = p.f));
    const t = performance.now();
    const result = await engine.run(netlist, {
      ...opts,
      files: merged,
      args: [...(opts.args ?? []), "--step-merge"],
    });
    for (let i = 0; i < steps; i++) delete result.files[pointFile(opts.deckName, i)];
    // the points' own messages first, in step order, then the merge run's
    result.stdout = parts.map((p) => p.stdout).join("") + result.stdout;
    result.stderr = parts.map((p) => p.stderr).join("") + result.stderr;
    return { result, info: { steps, workers, threads, pointMs, point0Ms, setupMs, mergeMs: performance.now() - t } };
  } catch (e) {
    // Stop wins: after an abort, any failure (e.g. a point whose worker could not
    // allocate its memory) reports as the cancellation, not as an error
    if (opts.signal?.aborted) {
      if (!(e instanceof CancelledError)) console.debug("fastspice: failure of a stopped .step run (reported as Stopped):", e);
      throw e instanceof CancelledError ? e : new CancelledError();
    }
    if (e instanceof CheapDeck) {
      onInfo("");
      return null; // the caller runs the deck sequentially
    }
    if (e instanceof ParallelFallback) throw e;
    // a worker that failed to start (or died): the sequential run takes over
    throw new ParallelFallback(e instanceof Error ? e.message : String(e));
  } finally {
    clearTimeout(timer);
    opts.signal?.removeEventListener("abort", stop);
  }
}
