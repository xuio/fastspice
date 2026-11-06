// The engine's post-processing analyses through the package API (analyzeInThread, fs-analysis):
// simulate an RC low-pass (tau = 1 ms) on a 10 kHz square wave in-thread, run `fastspice analyze
// settle` on its raw in the same wasm module; with FASTSPICE_NATIVE also the native CLI on the
// same raw: identical JSON.
//
//   npm run build && FASTSPICE_NATIVE=../../../target/release/fastspice npm test

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { AnalysisError, analyzeArgs, analyzeInThread, runInThread } from "../dist/index.js";

const here = dirname(fileURLToPath(import.meta.url));
const native = process.env.FASTSPICE_NATIVE ? resolve(process.env.FASTSPICE_NATIVE) : null;
const module = await WebAssembly.compile(readFileSync(join(here, "../dist/fastspice.wasm")));

const deck =
  "* settle: RC low-pass on a 10 kHz square wave\nV1 in 0 PULSE(0 1 0 1n 1n 50u 100u)\nR1 in out 10k\nC1 out 0 100n\n.tran 0 10m 0 1u\n.end\n";

test("analyzeInThread: settle time of an RC on a square wave", async () => {
  const run = await runInThread(module, deck);
  assert.equal(run.exitCode, 0, run.stderr);
  const raw = run.files["deck.raw"];
  const opts = { signals: ["V(out)"], periodFrom: "V(in)" };
  const rep = await analyzeInThread(module, raw, "settle", opts);
  assert.equal(rep.format, "fastspice-analysis-1");
  assert.equal(rep.kind, "settle");
  const r = rep.runs[0];
  assert.equal(r.settled, true);
  assert.ok(Math.abs(r.cycles.period - 100e-6) < 1e-9, `period ${r.cycles.period}`);
  const s = r.signals[0];
  // closed form: tau * ln(0.5 / (tol * scale)), +-3 cycles
  const pred = 1e-3 * Math.log(0.5 / (1e-3 * s.scale));
  assert.ok(Math.abs(s.settle_time - pred) <= 3e-4, `settle ${s.settle_time} vs ${pred}`);
  assert.ok(s.window.t0 >= s.settle_time && s.window.cycles >= 5);
  // cut before it settles: a report, not an error
  const cut = await analyzeInThread(module, raw, "settle", { ...opts, to: 3e-3 });
  assert.equal(cut.summary.all_settled, false);
  assert.ok(cut.runs[0].notices.some((n) => n.startsWith("not settled")));
  await assert.rejects(
    analyzeInThread(module, raw, "settle", { signals: ["V(nope)"] }),
    (e) => e instanceof AnalysisError && e.exitCode === 2,
  );
  if (native) {
    const dir = mkdtempSync(join(tmpdir(), "fs-web-analyze-"));
    const p = join(dir, "run.raw");
    writeFileSync(p, raw);
    const n = spawnSync(native, analyzeArgs("settle", p, opts), { encoding: "utf8" });
    assert.equal(n.status, 0, n.stderr);
    const nj = JSON.parse(n.stdout);
    nj.source = rep.source; // the raw path differs (worker /work/run.raw vs the temp file)
    assert.deepEqual(nj, rep);
  }
});

test("analyzeArgs / analyzeInThread: jitter of the ideal 10 kHz source clock", async () => {
  assert.deepEqual(
    analyzeArgs("jitter", "/r.raw", { signals: ["V(in)"], edges: "both", freq: 1e4, bins: 10, settle: true, tol: 1e-4, series: true }),
    ["analyze", "jitter", "/r.raw", "--signal", "V(in)", "--edges", "both", "--freq", "10000", "--bins", "10", "--settle", "--tol", "0.0001", "--series", "--json"],
  );
  const run = await runInThread(module, deck);
  assert.equal(run.exitCode, 0, run.stderr);
  const rep = await analyzeInThread(module, run.files["deck.raw"], "jitter", { signals: ["V(in)"], edges: "both" });
  assert.equal(rep.kind, "jitter");
  const s = rep.runs[0].signals[0];
  assert.equal(s.status, "ok");
  assert.ok(Math.abs(s.period.mean - 100e-6) < 1e-12, `period ${s.period.mean}`);
  // both edges on the T/2 grid: the TIE is the DCD (high 50u + 1n, low 50u - 1n): +-0.5 ns
  assert.ok(Math.abs(s.tie.rms - 0.5e-9) < 1e-12, `tie ${s.tie.rms}`);
  assert.ok(Math.abs(s.dcd.dcd - 1e-9) < 1e-12, `dcd ${s.dcd.dcd}`);
  await assert.rejects(
    analyzeInThread(module, run.files["deck.raw"], "jitter", { signals: ["V(in)"], data: true }),
    (e) => e instanceof AnalysisError && e.exitCode === 2,
  );
});
