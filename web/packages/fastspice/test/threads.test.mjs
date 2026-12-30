// Engine build selection (threads -> relaxed -> plain) and the threads helpers.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { defaultThreads, hasWasmThreads, moduleCandidates, runThreads, selectModule, sharedMemoryImport } from "../dist/index.js";
import { FUSED_SUM, probeSum, RELAXED_PROBE, relaxedFused } from "../dist/probes.js";

test("moduleCandidates: threads only with isolation + relaxed SIMD + more than one engine thread", () => {
  assert.deepEqual(moduleCandidates({ threads: true, relaxed: true, engineThreads: 4 }), ["threads", "relaxed", "plain"]);
  assert.deepEqual(moduleCandidates({ threads: true, relaxed: true, engineThreads: 1 }), ["relaxed", "plain"]);
  assert.deepEqual(moduleCandidates({ threads: false, relaxed: true, engineThreads: 4 }), ["relaxed", "plain"]);
  // the threads build needs relaxed SIMD (Safari): plain only
  assert.deepEqual(moduleCandidates({ threads: true, relaxed: false, engineThreads: 4 }), ["plain"]);
  assert.deepEqual(moduleCandidates({ threads: false, relaxed: false, engineThreads: 8 }), ["plain"]);
});

test("selectModule: a build that fails to load falls back to the next; the last error is thrown", async () => {
  const tried = [];
  const load = (bad) => async (k) => {
    tried.push(k);
    if (bad.includes(k)) throw new Error(`no ${k}`);
    return `module ${k}`;
  };
  assert.deepEqual(await selectModule(["threads", "relaxed", "plain"], load([])), { kind: "threads", value: "module threads" });
  tried.length = 0;
  assert.deepEqual(await selectModule(["threads", "relaxed", "plain"], load(["threads"])), { kind: "relaxed", value: "module relaxed" });
  assert.deepEqual(tried, ["threads", "relaxed"]);
  assert.deepEqual(await selectModule(["threads", "relaxed", "plain"], load(["threads", "relaxed"])), { kind: "plain", value: "module plain" });
  await assert.rejects(selectModule(["relaxed", "plain"], load(["relaxed", "plain"])), /no plain/);
  await assert.rejects(selectModule([], load([])), /no engine build/);
});

test("hasWasmThreads: false without cross-origin isolation or SharedArrayBuffer", () => {
  assert.equal(hasWasmThreads({ crossOriginIsolated: false, SharedArrayBuffer }), false);
  assert.equal(hasWasmThreads({ crossOriginIsolated: true }), false);
  assert.equal(hasWasmThreads({}), false);
  // Node: shared memories validate; isolation is the page's
  assert.equal(hasWasmThreads({ crossOriginIsolated: true, SharedArrayBuffer }), true);
});

test("defaultThreads: min(cores - 1, 4), at least 1", () => {
  assert.equal(defaultThreads(16), 4);
  assert.equal(defaultThreads(5), 4);
  assert.equal(defaultThreads(4), 3);
  assert.equal(defaultThreads(2), 1);
  assert.equal(defaultThreads(1), 1);
  assert.equal(defaultThreads(undefined), 1);
  assert.equal(defaultThreads(Number.NaN), 1);
});

test("runThreads: overlapping runs never get more engine threads than the budget", () => {
  // 8 cores: budget 7, at most 4 per run
  assert.equal(runThreads(4, 4, 7, 0), 4);
  assert.equal(runThreads(4, 4, 7, 4), 3);
  assert.equal(runThreads(4, 4, 7, 7), 1); // every run keeps its engine thread
  assert.equal(runThreads(8, 4, 7, 0), 4); // asked for more than the per-run cap
  assert.equal(runThreads(2, 4, 7, 0), 2);
  // four .step points on 8 cores (pointThreads 1 each) leave 3 for a concurrent run
  let busy = 0;
  for (let k = 0; k < 4; k++) busy += runThreads(1, 4, 7, busy);
  assert.equal(busy, 4);
  assert.equal(runThreads(4, 4, 7, busy), 3);
  assert.equal(runThreads(0, 4, 7, 0), 1);
  assert.equal(runThreads(Number.NaN, 4, Number.NaN, Number.NaN), 1);
});

const mod = (imports) => {
  // magic, version, one import section
  const body = [imports.length, ...imports.flat()];
  return new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x02, body.length, ...body]);
};
const name = (s) => [s.length, ...Buffer.from(s)];

test("sharedMemoryImport: limits of an imported shared memory, null otherwise", () => {
  const func = [...name("wasi"), ...name("thread-spawn"), 0x00, 0x00];
  const shared = [...name("env"), ...name("memory"), 0x02, 0x03, 22, 0x80, 0x80, 0x04]; // min 22, max 65536
  const plain = [...name("env"), ...name("memory"), 0x02, 0x01, 1, 2];
  assert.deepEqual(sharedMemoryImport(mod([func, shared])), { initial: 22, maximum: 65536 });
  assert.equal(sharedMemoryImport(mod([func, plain])), null);
  assert.equal(sharedMemoryImport(mod([func])), null);
  assert.equal(sharedMemoryImport(new Uint8Array([1, 2, 3])), null);
  // the shared one validates where threads exist (Node)
  assert.ok(WebAssembly.validate(mod([shared])));
});

test("every engine build is referenced as a literal new URL(..., import.meta.url) (bundlers emit only those)", () => {
  const js = readFileSync(new URL("../dist/index.js", import.meta.url), "utf8");
  for (const f of ["fastspice.wasm", "fastspice-relaxed.wasm", "fastspice-threads.wasm", "worker.js"]) {
    assert.ok(js.includes(`new URL("./${f}", import.meta.url)`), f);
  }
});

test("relaxedFused: the probe module runs, and tells a fused multiply-add from an unfused one", () => {
  const unfused = (a0, a1, b0, b1, c0, c1) => [a0 * b0 + c0, a1 * b1 + c1, a0 * b0 + c0, a1 * b1 + c1];
  assert.notEqual(probeSum(unfused), FUSED_SUM);
  const { f } = new WebAssembly.Instance(new WebAssembly.Module(RELAXED_PROBE)).exports;
  assert.deepEqual([...f(2, 3, 5, 7, 11, 13)], [21, 34, 21, 34]);
  // (1 + 2^-30)(1 - 2^-30) - 1 is -2^-60 with one rounding, 0 with two
  const e = 2 ** -30;
  const [x] = f(1 + e, 0, 1 - e, 0, -1, 0);
  assert.equal(relaxedFused(), x === -(e * e));
  assert.equal(probeSum(f), x === 0 ? probeSum(unfused) : FUSED_SUM);
});
