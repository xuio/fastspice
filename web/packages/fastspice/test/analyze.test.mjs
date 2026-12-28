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

test("analyzeInThread: eye of the differential link with a mask, grid as f32", async () => {
  const dir = join(here, "../../../../crates/fs-cli/tests/eye");
  const mask = readFileSync(join(dir, "example.mask"), "utf8");
  const run = await runInThread(module, readFileSync(join(dir, "link.net"), "utf8"));
  assert.equal(run.exitCode, 0, run.stderr);
  const raw = run.files["deck.raw"];
  const opts = { signals: ["V(op)-V(on)"], freq: 1e9, from: 4e-9, bins: [50, 40], mask };
  const rep = await analyzeInThread(module, raw, "eye", opts);
  assert.equal(rep.kind, "eye");
  assert.equal(rep.summary.all_open, true);
  const s = rep.runs[0].signals[0];
  assert.equal(s.mask.pass, true);
  assert.equal(s.grid.values.length, 50 * 40);
  const column = s.grid.values.subarray(25 * 40, 26 * 40).reduce((a, b) => a + b, 0);
  assert.ok(Math.abs(column - 1) < 1e-5, `column ${column}`);
  if (native) {
    const tmp = mkdtempSync(join(tmpdir(), "fs-web-eye-"));
    const p = join(tmp, "run.raw");
    writeFileSync(p, raw);
    // analyzeArgs names the worker's mask file; the native run reads the same text from tmp
    const argv = analyzeArgs("eye", p, opts);
    const m = join(tmp, "eye.mask");
    writeFileSync(m, mask);
    argv[argv.indexOf("--mask") + 1] = m;
    argv.splice(-1, 0, "--bin", join(tmp, "eye.bin"));
    const n = spawnSync(native, argv, { encoding: "utf8" });
    assert.equal(n.status, 0, n.stderr);
    const nj = JSON.parse(n.stdout);
    nj.source = rep.source;
    nj.options.mask = rep.options.mask;
    const bytes = readFileSync(join(tmp, "eye.bin"));
    const strip = (r) => r.runs.forEach((x) => x.signals.forEach((y) => delete y.grid.values));
    const all = new Float32Array(bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.length));
    assert.deepEqual(rep.runs[1].signals[0].grid.values, all.slice(50 * 40));
    strip(rep);
    assert.deepEqual(nj, rep);
  }
});

test("analyzeInThread: eye behind the user's CTLE and DFE, the same as native", async () => {
  const dir = join(here, "../../../../crates/fs-cli/tests/eye");
  const run = await runInThread(module, readFileSync(join(dir, "link.net"), "utf8"));
  const raw = run.files["deck.raw"];
  const opts = { signals: ["V(op)-V(on)"], freq: 1e9, from: 4e-9, grid: false, ctle: { poles: [2e9, 8e9], peaking: 4, gain: -1 }, dfe: [0.02, -0.005] };
  const rep = await analyzeInThread(module, raw, "eye", opts);
  const eq = rep.options.equalizer;
  assert.match(eq.note, /not the vendor's receiver/);
  assert.equal(eq.ctle.peaking_db, 4);
  assert.deepEqual(eq.dfe.taps, [0.02, -0.005]);
  assert.ok(rep.runs[0].signals[0].dfe.min_margin > 0);
  if (native) {
    const p = join(mkdtempSync(join(tmpdir(), "fs-web-eq-")), "run.raw");
    writeFileSync(p, raw);
    const n = spawnSync(native, analyzeArgs("eye", p, opts), { encoding: "utf8" });
    assert.equal(n.status, 0, n.stderr);
    const nj = JSON.parse(n.stdout);
    nj.source = rep.source;
    assert.deepEqual(nj, rep);
  }
});
