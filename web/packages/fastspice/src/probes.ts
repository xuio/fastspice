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

/**
 * Exit code of the relaxed and threads builds on a host that does not fuse `relaxed_madd`
 * (fs-cli cpu.rs `NOT_FUSED`): nothing was computed, the plain build runs the deck.
 */
export const EXIT_NOT_FUSED = 7;

// local.get 2k, splat, local.get 2k + 1, replace_lane 1: the two lanes of operand k
const pair = (k: number) => [0x20, 2 * k, 0xfd, 0x14, 0x20, 2 * k + 1, 0xfd, 0x22, 0x01];
// local.tee 6, extract_lane 0, local.get 6, extract_lane 1
const LANES = [0x22, 0x06, 0xfd, 0x21, 0x00, 0x20, 0x06, 0xfd, 0x21, 0x01];
const BODY = [
  0x01, 0x01, 0x7b, // one local: v128
  ...pair(0), ...pair(1), ...pair(2), 0xfd, 0x87, 0x02, ...LANES, // relaxed_madd(a, b, c)
  ...pair(0), 0xfd, 0xed, 0x01, ...pair(1), ...pair(2), 0xfd, 0x88, 0x02, ...LANES, // relaxed_nmadd(-a, b, c)
  0x0b,
];

/**
 * A module of one function `f(a0, a1, b0, b1, c0, c1)` = `a * b + c` in two lanes, by
 * `f64x2.relaxed_madd` and by `relaxed_nmadd` with `-a` (WebAssembly relaxed SIMD): it validates
 * only where the host supports relaxed SIMD. Whether the host fuses: `relaxedFused`.
 */
export const RELAXED_PROBE = new Uint8Array([
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // magic, version
  0x01, 0x0e, 0x01, 0x60, 0x06, 0x7c, 0x7c, 0x7c, 0x7c, 0x7c, 0x7c, 0x04, 0x7c, 0x7c, 0x7c, 0x7c, // type: 6 f64 -> 4 f64
  0x03, 0x02, 0x01, 0x00, // one function
  0x07, 0x05, 0x01, 0x01, 0x66, 0x00, 0x00, // export "f"
  0x0a, BODY.length + 2, 0x01, BODY.length, ...BODY,
]);

/** `probeSum` of a correctly rounded fused multiply-add (fs-libm fma.rs `probe::FUSED`). */
export const FUSED_SUM = 0x1804904fb8f48a09n;

/**
 * Checksum of the result bits of `f` over the fixed cases of fs-libm fma.rs `probe::sum` (the
 * engine asks the same question at its start). `f(a0, a1, b0, b1, c0, c1)` returns `a * b + c` of
 * both lanes, computed in two ways.
 */
export function probeSum(f: (...x: number[]) => Iterable<number>): bigint {
  const dv = new DataView(new ArrayBuffer(8));
  const bits = (x: number): bigint => (dv.setFloat64(0, x), dv.getBigUint64(0));
  const from = (b: bigint): number => (dv.setBigUint64(0, b), dv.getFloat64(0));
  const u64 = (b: bigint) => BigInt.asUintN(64, b);
  let h = 0n;
  const run = (a: number[], b: number[], c: number[]) => {
    for (const x of f(...a, ...b, ...c)) {
      h = u64((h ^ bits(x)) * 0x9e3779b97f4a7c15n);
      h ^= h >> 32n;
    }
  };
  const p2 = (e: number) => 2 ** e;
  const tiny = from(1n); // 2^-1074
  // product rounding
  run([1 + p2(-30), 3 + p2(-51)], [1 - p2(-30), 3 - p2(-51)], [-1, -9]);
  // intermediate overflow; subnormal result
  run([p2(512), p2(-600)], [p2(512), p2(-475)], [-1.5 * p2(1023), tiny]);
  // subnormal factor; subnormal addend
  const top = from(0x000fffffffffffffn);
  const w = p2(1000) * (1 + p2(-30));
  run([top, p2(-600)], [w, p2(-500)], [-(top * w), tiny]);
  // pseudo-random triples: sign, exponent in [-64, 64], full mantissa
  let s = 0x2545f4914f6cdd1dn;
  const next = () => {
    s = u64(s * 6364136223846793005n + 1442695040888963407n);
    return from((s & 0x800fffffffffffffn) | ((1023n + ((s >> 33n) % 129n) - 64n) << 52n));
  };
  for (let i = 0; i < 64; i++) {
    const [a, b, c, d, e, g] = [next(), next(), next(), next(), next(), next()] as [number, number, number, number, number, number];
    run([a, d], [b, e], [-(a * b) + c * 1e-12, g]);
  }
  return h;
}

/**
 * True when this host runs relaxed SIMD and its `relaxed_madd` is fused: the condition of the
 * relaxed and threads builds (the results are then those of the plain build, faster).
 */
export function relaxedFused(): boolean {
  try {
    const { f } = new WebAssembly.Instance(new WebAssembly.Module(RELAXED_PROBE)).exports;
    return probeSum(f as (...x: number[]) => Iterable<number>) === FUSED_SUM;
  } catch {
    return false;
  }
}
