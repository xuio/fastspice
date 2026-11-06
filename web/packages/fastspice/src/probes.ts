// Feature probes and constants of the engine build selection (threads.ts hasWasmThreads and
// moduleCandidates, index.ts hasRelaxedSimd). Own module without other imports, so a service
// worker generator can embed the same bytes (playground src/pwa: it precaches only the build
// this browser will use).

/** Which engine build to try, in order. */
export type ModuleKind = "threads" | "relaxed" | "plain";

/** The engine's own cap for `FASTSPICE_MT_THREADS=auto` (fs-core mt.rs `max_threads`). */
export const ENGINE_MAX_THREADS = 8;

/**
 * Default most engine threads per run in the browser. MT-1 gains most of its speed by 4
 * threads (rings16_l1 t4 1.94x, rings16_b3 t4 2.36x over relaxed) while a
 * team whose members get descheduled collapses (native n8 60.8 s vs n1 13.2 s on a loaded
 * host); a page cannot see the load of other tabs and programs, so it keeps the team small.
*/
export const DEFAULT_MAX_THREADS = 4;

/** A module with one shared memory: it validates only where WebAssembly threads exist. */
export const THREADS_PROBE = new Uint8Array([
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // magic, version
  0x05, 0x04, 0x01, 0x03, 0x01, 0x01, // memory: one, shared, min 1, max 1
]);

const V128_ZERO = [0xfd, 0x0c, ...new Array<number>(16).fill(0)];

/**
 * A module of one function using `f64x2.relaxed_madd` (WebAssembly relaxed SIMD): it validates
 * only where the host supports relaxed SIMD.
 */
export const RELAXED_PROBE = new Uint8Array([
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // magic, version
  0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7b, // type: () -> v128
  0x03, 0x02, 0x01, 0x00, // one function
  0x0a, 0x3d, 0x01, 0x3b, 0x00, ...V128_ZERO, ...V128_ZERO, ...V128_ZERO, 0xfd, 0x87, 0x02, 0x0b, // relaxed_madd(0, 0, 0)
]);
