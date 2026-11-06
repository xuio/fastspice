// The engine's FFT through the package API (fftInThread): simulate a stepped
// two-tone deck in-thread, run `fastspice fft` on its raw in the same wasm module and compare with
// the playground view's own spectrum() (same definition) within 1e-9 of each series' peak; with
// FASTSPICE_NATIVE also the native CLI on the same raw: identical JSON and values.
//
//   npm run build && FASTSPICE_NATIVE=../../../target/release/fastspice npm test

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { compileEngine, FftError, fftArgs, fftInThread, parseRaw, runInThread } from "../dist/index.js";
import { spectrum } from "../../../playground/src/viewer/fft.ts";

const here = dirname(fileURLToPath(import.meta.url));
const native = process.env.FASTSPICE_NATIVE ? resolve(process.env.FASTSPICE_NATIVE) : null;
const module = await WebAssembly.compile(readFileSync(join(here, "../dist/fastspice.wasm")));

const deck =
  "* fft: two tones, stepped amplitude\n.param A=1\nV1 a 0 SIN(0 {A} 1Meg)\nV2 b 0 SIN(0.1 0.5 3Meg)\nR1 a 0 50\nR2 b 0 50\n" +
  ".step param A list 1 2\n.tran 0 100u 0 10n\n.end\n";
const opts = { traces: ["V(a)", "V(b)"], lisn: ["V(a)", "V(b)"], points: 4096, window: "hann" };

const sim = (async () => {
  const run = await runInThread(module, deck);
  assert.equal(run.exitCode, 0, run.stderr);
  return run.files["deck.raw"];
})();

test("fftInThread: matches the view's spectrum() on every series and run", async () => {
  const raw = await sim;
  const rep = await fftInThread(module, raw, opts);
  assert.equal(rep.format, "fastspice-fft-1");
  assert.equal(rep.n, 4096);
  const plot = parseRaw(raw).plots[0];
  assert.equal(plot.steps.length, 2);
  const col = (name) => plot.columns[plot.variables.findIndex((v) => v.name.toLowerCase() === name.toLowerCase())];
  const a = col("V(a)");
  const b = col("V(b)");
  const ys = {
    "v(a)": a,
    "v(b)": b,
    cm: a.map((v, i) => 0.5 * (v + b[i])),
    dm: a.map((v, i) => 0.5 * (v - b[i])),
  };
  assert.equal(rep.series.length, 8, rep.series.map((s) => `${s.name}@${s.run}`).join(" "));
  for (const s of rep.series) {
    const r = plot.steps[s.run - 1];
    const sp = spectrum(plot.x.subarray(r.start, r.end), ys[s.name.toLowerCase()].subarray(r.start, r.end), rep.n, "hann", rep.from, rep.to);
    assert.equal(s.mag.length, sp.mag.length);
    const peak = Math.max(...sp.mag);
    let worst = 0;
    for (let k = 0; k < sp.mag.length; k++) worst = Math.max(worst, Math.abs(s.mag[k] - sp.mag[k]));
    assert.ok(worst <= 1e-9 * peak, `${s.name}@${s.run}: max |engine - view| ${worst} vs peak ${peak}`);
    assert.ok(Math.abs(rep.df - sp.freq[1]) <= 1e-12 * sp.freq[1], `df ${rep.df} vs ${sp.freq[1]}`);
  }
  // the 1 MHz line of V(a) in run 2 (A = 2) is ~2 V
  const va2 = rep.series.find((s) => s.name === "V(a)" && s.run === 2);
  assert.ok(Math.max(...va2.mag) > 1.8, `peak ${Math.max(...va2.mag)}`);
  await assert.rejects(fftInThread(module, raw, { traces: ["V(nope)"] }), (e) => e instanceof FftError && e.exitCode === 2);
});

test("fftInThread: native CLI gives the same JSON and values", { skip: !native && "FASTSPICE_NATIVE not set" }, async () => {
  const raw = await sim;
  const rep = await fftInThread(module, raw, opts);
  const dir = mkdtempSync(join(tmpdir(), "fs-web-fft-"));
  const p = join(dir, "run.raw");
  const bin = join(dir, "spectra.bin");
  writeFileSync(p, raw);
  const r = spawnSync(native, fftArgs(p, opts, bin), { encoding: "utf8" });
  assert.equal(r.status, 0, r.stderr);
  const n = JSON.parse(r.stdout);
  const { series, raw: _n, ...head } = n; // the raw paths differ
  const { series: ws, raw: _w, ...whead } = rep;
  assert.deepEqual(head, whead, "native and wasm JSON header identical");
  const vals = new Float64Array(new Uint8Array(readFileSync(bin)).buffer);
  assert.equal(series.length, ws.length);
  series.forEach((s, i) => {
    assert.deepEqual({ name: s.name, run: s.run, label: s.label, unit: s.unit }, { name: ws[i].name, run: ws[i].run, label: ws[i].label, unit: ws[i].unit });
    assert.deepEqual(vals.subarray(s.offset, s.offset + s.len), ws[i].mag, `${s.name}@${s.run} values bit-identical`);
  });
});

// the threads build imports its shared memory: fftInThread passes it, 3 engine threads
const threadsWasm = join(here, "../dist/fastspice-threads.wasm");
test("fftInThread: threads build with jobs 3, same report as the plain build", { skip: !existsSync(threadsWasm) && "no threads build" }, async () => {
  const raw = await sim;
  const plain = await fftInThread(module, raw, opts);
  const tm = await compileEngine(new Uint8Array(readFileSync(threadsWasm)));
  const rep = await fftInThread(tm, raw, { ...opts, jobs: 3 });
  assert.deepEqual(rep, plain);
});
