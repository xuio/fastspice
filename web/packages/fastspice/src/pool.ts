// Worker pool and the life cycle of one worker job.
//
// A worker that finished a job cleanly (`done`) goes back to the pool and runs the next job
// (no new Worker, no script load: a .step point run cost ~5.5 ms of worker start before).
// A cancelled, failed or trapped worker is terminated, never reused. Every job promise
// settles exactly once (result, error, cancel, or the start timeout), and its thread budget
// and listeners are released in that one place.

import type { WorkerMessage, WorkerRequest } from "./worker.js";

/** The part of `Worker` the pool uses (tests pass fakes). */
export interface WorkerLike {
  onmessage: ((ev: MessageEvent) => void) | null;
  onerror: ((ev: ErrorEvent) => void) | null;
  onmessageerror: ((ev: MessageEvent) => void) | null;
  postMessage(message: unknown, transfer?: Transferable[]): void;
  terminate(): void;
}

/** A worker must answer `started` within this time (its script failed to load otherwise). */
export const START_TIMEOUT_MS = 60_000;
/** An idle pooled worker is terminated after this time (frees its memory). */
export const IDLE_MS = 30_000;
/**
 * Runs per worker before it is retired. Each run's wasm memory (threads build: a shared memory
 * that reserves its whole maximum) stays reserved until that worker's GC, and a failed
 * allocation in one worker does not collect another's garbage: unbounded reuse let a
 * 100-point .step run on the threads build fail with "WebAssembly.Memory(): could not
 * allocate memory". Ending a worker frees its memories at once. The threads build
 * still failed that way with 4 runs per worker (headless Chromium, mc example repeated), so its
 * workers are never reused (one run each, as before the pool); the plain and relaxed builds
 * (non-shared memory) ran 8 x (mc + stopped mc + adapter) clean with 16.
 */
export const MAX_USES = 16;
export const MAX_USES_SHARED = 1;

export class CancelledError extends Error {
  constructor() {
    super("fastspice run cancelled");
    this.name = "CancelledError";
  }
}

/**
 * A run's wasm memory could not be reserved, before the engine started (nothing ran, no
 * output). The threads build reserves a fresh shared memory (its whole 4 GiB maximum plus
 * guard regions) per run; a browser process has room for ~120 of them, and the memories of
 * terminated workers are released asynchronously: in headless Chromium 1-4 s after a 100-point
 * .step run (headroom 122 -> 22 right after the run, 124 after 4 s).
*/
export class MemoryReservationError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "MemoryReservationError";
  }
}

/**
 * Waits before each retry of a run whose memory could not be reserved (sum 6.35 s: longer than
 * the release delay measured). A retry is safe: the failed attempt ran nothing.
*/
export const RESERVE_RETRY_MS = [25, 50, 100, 200, 400, 800, 1600, 3200] as const;

/**
 * Runs `attempt`, retrying after a MemoryReservationError with the waits of `delays`; an abort
 * (before or during a wait) rejects with CancelledError. Other errors and the last
 * reservation failure are passed on.
 */
export async function retryReservation<T>(
  attempt: () => Promise<T>,
  signal?: AbortSignal,
  delays: readonly number[] = RESERVE_RETRY_MS,
): Promise<T> {
  for (let i = 0; ; i++) {
    try {
      return await attempt();
    } catch (e) {
      if (!(e instanceof MemoryReservationError) || i >= delays.length) throw e;
      if (signal?.aborted) throw new CancelledError();
      await new Promise<void>((resolve, reject) => {
        const onAbort = () => {
          clearTimeout(t);
          reject(new CancelledError());
        };
        const t = setTimeout(() => {
          signal?.removeEventListener("abort", onAbort);
          resolve();
        }, delays[i]);
        signal?.addEventListener("abort", onAbort, { once: true });
      });
    }
  }
}

export class WorkerPool {
  private idle: { w: WorkerLike; timer: ReturnType<typeof setTimeout> }[] = [];
  private closed = false;
  private readonly uses = new WeakMap<WorkerLike, number>();
  /** Workers created / jobs that reused an idle worker (for tests and the perf table). */
  spawned = 0;
  reused = 0;

  constructor(
    private readonly spawn: () => WorkerLike,
    private readonly maxIdle: number,
    private readonly idleMs = IDLE_MS,
    private readonly maxUses = MAX_USES,
  ) {}

  get idleCount(): number {
    return this.idle.length;
  }

  /** An idle worker, else a new one (may throw: the Worker constructor). */
  acquire(): WorkerLike {
    if (this.closed) throw new Error("fastspice: the instance was disposed");
    const e = this.idle.pop();
    if (e) {
      clearTimeout(e.timer);
      this.reused++;
      this.uses.set(e.w, (this.uses.get(e.w) ?? 0) + 1);
      return e.w;
    }
    const w = this.spawn();
    this.spawned++;
    this.uses.set(w, 1);
    return w;
  }

  /** Returns a worker that finished its job cleanly. */
  release(w: WorkerLike): void {
    detach(w);
    if (this.closed || this.idle.length >= this.maxIdle || (this.uses.get(w) ?? 0) >= this.maxUses) {
      w.terminate();
      return;
    }
    const entry = {
      w,
      timer: setTimeout(() => {
        const i = this.idle.indexOf(entry);
        if (i >= 0) this.idle.splice(i, 1);
        w.terminate();
      }, this.idleMs),
    };
    (entry.timer as { unref?: () => void }).unref?.(); // Node: an idle pool keeps no process alive
    this.idle.push(entry);
  }

  /** Ends a worker that was cancelled, failed or is in an unknown state. */
  discard(w: WorkerLike): void {
    detach(w);
    w.terminate();
  }

  /** Terminates the idle workers; with `final`, later `acquire` calls throw. */
  close(final = false): void {
    if (final) this.closed = true;
    for (const e of this.idle.splice(0)) {
      clearTimeout(e.timer);
      e.w.terminate();
    }
  }
}

function detach(w: WorkerLike): void {
  w.onmessage = null;
  w.onerror = null;
  w.onmessageerror = null;
}

/** Ends a job: `done(value, reusable)` (reusable = the worker ended cleanly) or `fail(error)`. */
export interface JobControl<T> {
  done(value: T, reusable: boolean): void;
  fail(error: unknown): void;
}

export interface JobSpec<T> {
  pool: WorkerPool;
  signal?: AbortSignal | undefined;
  /** Jobs in flight (`cancelAll`): the job adds its cancel function while it runs. */
  live: Set<() => void>;
  /** Takes the job's thread budget; returns its release (called exactly once). */
  reserve: () => () => void;
  /** The request (built after `reserve`; may throw). */
  request: () => { req: WorkerRequest; transfer?: Transferable[] };
  /** Each worker message except `started`; a throw fails the job. */
  onMessage: (m: WorkerMessage, ctl: JobControl<T>) => void;
  /** Extra cleanup when the job ends (e.g. close ports); a throw is ignored. */
  onEnd?: () => void;
  startTimeoutMs?: number | undefined;
}

/** Runs one job on a pooled worker; the promise always settles. */
export function workerJob<T>(spec: JobSpec<T>): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    if (spec.signal?.aborted) {
      reject(new CancelledError());
      return;
    }
    let settled = false;
    let w: WorkerLike | undefined;
    let unreserve: (() => void) | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const end = (reusable: boolean) => {
      if (timer !== undefined) clearTimeout(timer);
      spec.live.delete(cancel);
      spec.signal?.removeEventListener("abort", cancel);
      try {
        spec.onEnd?.();
      } catch {
        // cleanup only
      }
      if (w) {
        if (reusable) spec.pool.release(w);
        else spec.pool.discard(w);
      }
      const u = unreserve;
      unreserve = undefined;
      u?.();
    };
    const ctl: JobControl<T> = {
      done: (value, reusable) => {
        if (settled) return;
        settled = true;
        end(reusable);
        resolve(value);
      },
      fail: (error) => {
        if (settled) return;
        settled = true;
        end(false);
        reject(error);
      },
    };
    const cancel = () => ctl.fail(new CancelledError());
    try {
      unreserve = spec.reserve();
      const { req, transfer } = spec.request();
      const worker = spec.pool.acquire();
      w = worker;
      spec.live.add(cancel);
      spec.signal?.addEventListener("abort", cancel);
      worker.onmessage = (ev: MessageEvent) => {
        if (settled) return;
        const m = ev.data as WorkerMessage;
        if (m.type === "started") {
          if (timer !== undefined) clearTimeout(timer);
          timer = undefined;
          return;
        }
        try {
          spec.onMessage(m, ctl);
        } catch (e) {
          ctl.fail(e);
        }
      };
      worker.onerror = (ev: ErrorEvent) => ctl.fail(new Error(`fastspice worker: ${ev.message || "failed to start"}`));
      worker.onmessageerror = () => ctl.fail(new Error("fastspice worker: a message from the worker could not be decoded"));
      const ms = spec.startTimeoutMs ?? START_TIMEOUT_MS;
      timer = setTimeout(() => ctl.fail(new Error(`fastspice worker: no answer within ${ms} ms (the worker did not start)`)), ms);
      worker.postMessage(req, transfer ?? []);
    } catch (e) {
      ctl.fail(e);
    }
  });
}
