// WebAssembly threads for the engine's own multi-threading inside one run (MT-1: parallel
// device evaluation, fs-core mt.rs). The threads build (wasm32-wasip1-threads, wasi-threads)
// imports a shared memory and `wasi.thread-spawn`; every engine thread is a Worker that runs
// the same module on the same memory. MT-1 results are bit-identical for every thread count
// (fs-core mt.rs), so the outputs are those of the single-thread build.
//
// Helpers are started before the run: a browser starts a Worker only after its creator yields
// to the event loop, and the engine thread does not yield while it runs. A spawn takes an idle
// helper from a slot table in shared memory (no message needed); with none idle it fails, and
// the engine then runs that part serially (same results; mtpool `Team::new`).

import { DEFAULT_MAX_THREADS, ENGINE_MAX_THREADS, type ModuleKind, THREADS_PROBE } from "./probes.js";

export { DEFAULT_MAX_THREADS, ENGINE_MAX_THREADS, type ModuleKind };

/** Limits of the module's shared memory import, in 64 KiB pages. */
export interface MemoryLimits {
  initial: number;
  maximum: number;
}


/**
 * Engine threads for this machine: min(hardwareConcurrency - 1, DEFAULT_MAX_THREADS): one core
 * stays with the page. At least 1.
 */
export function defaultThreads(hardwareConcurrency: number | undefined): number {
  const hc = Number.isFinite(hardwareConcurrency) && (hardwareConcurrency ?? 0) > 0 ? Math.floor(hardwareConcurrency!) : 1;
  return Math.max(1, Math.min(hc - 1, DEFAULT_MAX_THREADS));
}

/**
 * Engine threads granted to a run that asks for `want` (never more engine threads than
 * cores): at most `perRun` and at most what is left of `budget` (the cores for engine threads,
 * normally hardwareConcurrency - 1) after the `busy` threads of the runs still live (parallel
 * .step points, a concurrent EMC run, ...; a single-thread run counts 1). At least 1: a run
 * always gets its engine thread. The outputs are the same for every count (MT-1).
*/
export function runThreads(want: number, perRun: number, budget: number, busy: number): number {
  const n = (x: number, d: number) => (Number.isFinite(x) ? Math.floor(x) : d);
  return Math.max(1, Math.min(n(want, 1), n(perRun, 1), n(budget, 1) - Math.max(0, n(busy, 0))));
}

/**
 * True when this context can run the threads build: cross-origin isolated (COOP/COEP, needed
 * for SharedArrayBuffer), SharedArrayBuffer present, and the threads probe validates.
 */
export function hasWasmThreads(g: { crossOriginIsolated?: boolean; SharedArrayBuffer?: unknown } = globalThis): boolean {
  if (g.crossOriginIsolated !== true || typeof g.SharedArrayBuffer !== "function") return false;
  try {
    return WebAssembly.validate(THREADS_PROBE);
  } catch {
    return false;
  }
}


/**
 * The builds to try, best first: the threads build where threads, relaxed SIMD and more than
 * one engine thread are available (it is built with relaxed SIMD), then the relaxed build,
 * then the plain one (always last: every host runs it).
 */
export function moduleCandidates(f: { threads: boolean; relaxed: boolean; engineThreads: number }): ModuleKind[] {
  const out: ModuleKind[] = [];
  if (f.threads && f.relaxed && f.engineThreads > 1) out.push("threads");
  if (f.relaxed) out.push("relaxed");
  out.push("plain");
  return out;
}

/**
 * The order for the normal build of an instance: the relaxed one before the threads one. The
 * threads build costs a worker start, a 4 GiB memory reservation and its helper workers per
 * run (~13 ms), so it only runs the decks the engine wants threads for (EXIT_FOR_THREADS).
 */
export function normalOrder(kinds: ModuleKind[]): ModuleKind[] {
  return kinds.includes("relaxed") ? ["relaxed", ...kinds.filter((k) => k !== "relaxed")] : kinds;
}

/**
 * Exit code of a build without threads that was asked (`FASTSPICE_MT_DEFER=1` next to
 * `FASTSPICE_MT_THREADS=<n>`) and whose gate would run this deck on more than one thread
 * (fs-cli engine.rs `MT_DEFER_EXIT`): nothing was computed, the threads build runs the deck.
 */
export const EXIT_FOR_THREADS = 76;

/**
 * Loads the first candidate that loads (a missing file or a failed compile moves on to the
 * next); the last candidate's error is thrown.
 */
export async function selectModule<T>(kinds: ModuleKind[], load: (k: ModuleKind) => Promise<T>): Promise<{ kind: ModuleKind; value: T }> {
  let err: unknown = new Error("fastspice: no engine build to load");
  for (const kind of kinds) {
    try {
      return { kind, value: await load(kind) };
    } catch (e) {
      err = e;
    }
  }
  throw err;
}

function leb(b: Uint8Array, i: number): [number, number] {
  let r = 0;
  let s = 0;
  for (;;) {
    if (i >= b.length) throw new Error("truncated module");
    const x = b[i++];
    r += (x & 0x7f) * 2 ** s;
    s += 7;
    if (x < 0x80) return [r, i];
  }
}

/**
 * The limits of the shared memory a module imports (the threads build), read from its import
 * section; null when it imports no shared memory.
 */
export function sharedMemoryImport(bytes: Uint8Array): MemoryLimits | null {
  if (bytes.length < 8 || bytes[0] !== 0x00 || bytes[1] !== 0x61 || bytes[2] !== 0x73 || bytes[3] !== 0x6d) return null;
  let i = 8;
  while (i < bytes.length) {
    const id = bytes[i];
    const [size, j0] = leb(bytes, i + 1);
    const end = j0 + size;
    if (id === 2) {
      let j = j0;
      let n: number;
      [n, j] = leb(bytes, j);
      for (let k = 0; k < n; k++) {
        for (let s = 0; s < 2; s++) {
          // module and field name: skipped
          let len: number;
          [len, j] = leb(bytes, j);
          j += len;
        }
        const kind = bytes[j++];
        if (kind === 0) [, j] = leb(bytes, j); // func: type index
        else if (kind === 1) {
          j++; // table: element type
          const flag = bytes[j++];
          [, j] = leb(bytes, j);
          if (flag & 1) [, j] = leb(bytes, j);
        } else if (kind === 2) {
          const flag = bytes[j++];
          let initial: number;
          let maximum = 65536;
          [initial, j] = leb(bytes, j);
          if (flag & 1) [maximum, j] = leb(bytes, j);
          if (flag & 2) return { initial, maximum };
        } else if (kind === 3) j += 2; // global: value type, mutability
        else return null; // tag or unknown: stop
      }
      return null;
    }
    if (id > 2 && id !== 0) return null; // the import section comes before these
    i = end;
  }
  return null;
}

/** Shared memory limits of the threads builds compiled by `compileEngine` / `createFastspice`. */
const memoryOf = new WeakMap<WebAssembly.Module, MemoryLimits>();

/** Records the shared memory limits of a threads build (no-op for the other builds). */
export function registerEngine(m: WebAssembly.Module, bytes: Uint8Array): void {
  if (!isThreadsModule(m)) return;
  const lim = sharedMemoryImport(bytes);
  if (!lim) throw new Error("fastspice: threads build without a shared memory import");
  memoryOf.set(m, lim);
}

/** Custom section with the shared memory limits (scripts/copy-wasm.mjs): initial, maximum as two u32. */
export const LIMITS_SECTION = "fastspice.memory";

/** The limits written into the module by the package's build: no need to read its bytes. */
export function limitsSection(m: WebAssembly.Module): MemoryLimits | undefined {
  const [s] = WebAssembly.Module.customSections(m, LIMITS_SECTION);
  if (!s || s.byteLength !== 8) return undefined;
  const dv = new DataView(s);
  return { initial: dv.getUint32(0, true), maximum: dv.getUint32(4, true) };
}

/** Shared memory limits a run of `m` needs: undefined unless `m` is the threads build. */
export function memoryLimits(m: WebAssembly.Module): MemoryLimits | undefined {
  if (!isThreadsModule(m)) return undefined;
  const lim = memoryOf.get(m) ?? limitsSection(m);
  if (lim) memoryOf.set(m, lim);
  else throw new Error("fastspice: compile a threads build with compileEngine (it records its memory limits)");
  return lim;
}

/** True when the module is the threads build (imports `wasi.thread-spawn`). */
export function isThreadsModule(m: WebAssembly.Module): boolean {
  return WebAssembly.Module.imports(m).some((i) => i.module === "wasi" && i.name === "thread-spawn");
}

// Slot table (Int32Array on a SharedArrayBuffer): [0] last thread id, [1] slot count, then per
// helper 4 cells: state, thread id, start argument, unused.
export const CTL_HEAD = 2;
export const SLOT_CELLS = 4;
/** Helper states. */
export const S_STARTING = 0;
export const S_IDLE = 1;
export const S_CLAIMED = 2;
export const S_RUN = 3;
export const S_DEAD = 4;

/** wasi errno EAGAIN: no helper is idle (the engine then runs serially). */
const EAGAIN = 6;

export function newSlotTable(helpers: number): Int32Array {
  const ctl = new Int32Array(new SharedArrayBuffer(4 * (CTL_HEAD + SLOT_CELLS * helpers)));
  ctl[1] = helpers;
  return ctl;
}

/**
 * `wasi.thread-spawn`: hands `arg` (the wasi-libc thread start block) to an idle helper and
 * returns the new thread id, or -EAGAIN when none is idle. Callable from any engine thread.
 */
export function threadSpawn(ctl: Int32Array, arg: number): number {
  const n = ctl[1];
  for (let s = 0; s < n; s++) {
    const at = CTL_HEAD + SLOT_CELLS * s;
    if (Atomics.compareExchange(ctl, at, S_IDLE, S_CLAIMED) !== S_IDLE) continue;
    const tid = Atomics.add(ctl, 0, 1) + 1; // wasi-threads: unique, 1..2^29-1
    Atomics.store(ctl, at + 1, tid);
    Atomics.store(ctl, at + 2, arg);
    Atomics.store(ctl, at, S_RUN);
    Atomics.notify(ctl, at);
    return tid;
  }
  return -EAGAIN;
}

/** Messages from a helper (to its creator, and to the page over `port` in a browser). */
export type HelperMessage =
  | { type: "ready" }
  | { type: "output"; stream: "stdout" | "stderr"; text: string }
  | { type: "trap"; message: string };

/** The start message of a helper. */
export interface HelperInit {
  module: WebAssembly.Module;
  memory: WebAssembly.Memory;
  ctl: Int32Array;
  slot: number;
  port?: MessagePort;
}
