// Runs public decks through the package API (in-thread path, the same code the worker runs)
// and compares with the native CLI when FASTSPICE_NATIVE points to a native `fastspice` build
// of the same commit: identical .meas results and .raw bytes (except the Date: line).
//
//   npm run build && FASTSPICE_NATIVE=../../../target/release/fastspice npm test

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { decodeText, hasRelaxedSimd, parseMeas, parseRaw, runInThread } from "../dist/index.js";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../../..");
const decks = ["tests/decks/analytic/rc_step.net", "tests/decks/ac/ac_meas.net", "tests/decks/ac/ac_step.net",
  // harmonic balance: the playground's examples, and small signals on a mixer
  "web/playground/examples/hb_clipper.net", "web/playground/examples/hb_amp_ip3.net",
  "web/playground/examples/hb_immunity.net", "tests/decks/hb/ss_mixer.net"];
const native = process.env.FASTSPICE_NATIVE ? resolve(process.env.FASTSPICE_NATIVE) : null;

const module = await WebAssembly.compile(readFileSync(join(here, "../dist/fastspice.wasm")));

/** The .raw without its Date: header line (UTF-16LE or 8-bit), as latin1 text for comparison. */
function withoutDate(bytes) {
  const s = Buffer.from(bytes).toString("latin1");
  return s.replace(/D\0a\0t\0e\0:\0(?:[^\n]\0)*\n\0/, "").replace(/Date:[^\n]*\n/, "");
}

function runNative(name, text) {
  const dir = mkdtempSync(join(tmpdir(), "fs-web-test-"));
  const deck = join(dir, name);
  writeFileSync(deck, text);
  const r = spawnSync(native, ["-b", deck, "--no-ltspice-lib"], { encoding: "utf8" });
  const stem = deck.replace(/\.[^.]+$/, "");
  return {
    exitCode: r.status,
    log: decodeText(readFileSync(`${stem}.log`)),
    raw: readFileSync(`${stem}.raw`),
  };
}

for (const rel of decks) {
  const name = rel.split("/").pop();
  test(name, async () => {
    const text = readFileSync(join(repo, rel), "utf8");
    const r = await runInThread(module, text, { deckName: name });
    assert.equal(r.exitCode, 0, `exit code; stderr:\n${r.stderr}`);
    assert.ok(r.raw && r.raw.length > 0, "a .raw was written");
    assert.ok(r.waveform, "the .raw parses");
    const w = r.waveform;
    assert.equal(w.columns.length, w.variables.length);
    for (const c of w.columns) assert.equal(c.length, w.points);
    assert.ok(Object.keys(r.meas).length > 0, "has .meas results");
    for (const [k, v] of Object.entries(r.measAll)) {
      for (const x of v) assert.ok(x === null || Number.isFinite(x) || Math.abs(x) === Infinity, `${k}: ${x}`);
    }
    const info = `${name}: ${w.points} points x ${w.variables.length} vars, ${w.steps.length} step(s), ` +
      `${Object.keys(r.measAll).length} meas, ${r.elapsedMs.toFixed(0)} ms`;
    if (!native) {
      console.log(`${info} (no FASTSPICE_NATIVE: native comparison skipped)`);
      return;
    }
    const n = runNative(name, text);
    assert.equal(n.exitCode, 0, "native exit code");
    assert.deepEqual(r.measAll, parseMeas(n.log), "meas identical to native");
    // the names of the .hb lines, and what the engine says about the solution
    const hb = (log) => log.split(/\r?\n/).filter((l) => /^(WARNING: |NOTICE: )?\.(ac |noise )?hb: /.test(l));
    assert.deepEqual(hb(r.log), hb(n.log), ".hb log lines identical to native");
    assert.equal(hb(r.log).length > 0, rel.includes("hb"), "the .hb lines are in the log");
    const np = parseRaw(n.raw).plots[0];
    assert.equal(w.points, np.points, "rows");
    assert.equal(w.variables.length, np.variables.length, "columns");
    assert.ok(withoutDate(r.raw) === withoutDate(n.raw), ".raw bytes identical to native (Date: line excluded)");
    console.log(`${info}, identical to native`);
  });
}

test("onMemory reports the engine's wasm memory size at start and end", async () => {
  const text = readFileSync(join(repo, decks[0]), "utf8");
  const seen = [];
  const r = await runInThread(module, text, { deckName: "rc_step.net", onMemory: (p) => seen.push(p) });
  assert.equal(r.exitCode, 0);
  assert.ok(seen.length >= 2, `at least start + end samples, got ${seen.length}`);
  for (const p of seen) {
    assert.ok(p.wasmBytes > 0 && p.wasmBytes % 65536 === 0, `whole wasm pages: ${p.wasmBytes}`);
    assert.ok(Number.isFinite(p.elapsedMs));
  }
  // linear memory never shrinks
  for (let i = 1; i < seen.length; i++) assert.ok(seen[i].wasmBytes >= seen[i - 1].wasmBytes);
});

test("parseRaw: ascii, complex, stepped", () => {
  const ascii = [
    "Title: t", "Date: x", "Plotname: AC Analysis", "Flags: complex forward log stepped",
    "No. Variables: 2", "No. Points: 4", "Variables:", "\t0\tfrequency\tfrequency", "\t1\tV(out)\tvoltage",
    "Values:", "0\t1,0", "\t0.5,-0.5", "1\t10,0", "\t0.1,-0.2", "2\t1,0", "\t0.25,0", "3\t10,0", "\t0.01,0", "",
  ].join("\n");
  const p = parseRaw(new TextEncoder().encode(ascii)).plots[0];
  assert.equal(p.complex, true);
  assert.deepEqual([...p.x], [1, 10, 1, 10]);
  assert.deepEqual([...p.imag[1]], [-0.5, -0.2, 0, 0]);
  assert.deepEqual(p.steps, [{ start: 0, end: 2 }, { start: 2, end: 4 }]);
});

test(".tran tstart: the time axis is absolute (stored time - tstart, plus Offset:), .raw and live stream alike", async () => {
  const text = ["* tstart", "V1 in 0 SIN(0 1 1k)", "R1 in out 1k", "C1 out 0 100n", ".tran 0 2m 1m 2u", ".end", ""].join("\n");
  let live = null;
  const r = await runInThread(module, text, { deckName: "tstart.net", onStream: (e) => (live = e.reader.plot() ?? live) });
  assert.equal(r.exitCode, 0);
  const p = parseRaw(r.raw).plots[0];
  assert.equal(Number(p.header["Offset"]), 1e-3, "the engine writes Offset: tstart");
  const near = (a, b) => Math.abs(a - b) <= 1e-12;
  assert.ok(near(p.x[0], 1e-3), `first time ${p.x[0]} is tstart`);
  assert.ok(near(p.x[p.x.length - 1], 2e-3), `last time ${p.x[p.x.length - 1]} is tstop`);
  assert.equal(p.columns[0], p.x);
  assert.ok(live, "the stream delivered a plot");
  assert.equal(live.points, p.points);
  assert.deepEqual([...live.x], [...p.x], "live axis equals the .raw axis");
});

test("parseMeas: plain, WHEN, TRIG/TARG, complex, stepped", () => {
  const log = [
    "Circuit: * x=1",
    "g1: mag(v(out))=(-2.58005dB,0°) at 1234",
    "w1: mag(v(out))=0.5 AT 2673.97",
    "av: AVG(mag(v(out)))=0.385005 FROM 100 TO 10000",
    "trise=0.0021972 FROM 0.000115 TO 0.002312",
    "",
    "Measurement: f1",
    "  step\tv(out)\tat",
    "     1\t1\t0.0005",
    "     2\t0.326316\t0.0005",
    "",
  ].join("\n");
  assert.deepEqual(parseMeas(log), {
    g1: [-2.58005], w1: [2673.97], av: [0.385005], trise: [0.0021972], f1: [1, 0.326316],
  });
});

const relaxedFile = join(here, "../dist/fastspice-relaxed.wasm");
test("relaxed build: refuses to run with exit code 7 where it may not use relaxed_madd", { skip: !existsSync(relaxedFile) || !hasRelaxedSimd() }, async () => {
  const relaxed = await WebAssembly.compile(readFileSync(relaxedFile));
  const text = readFileSync(join(repo, decks[0]), "utf8");
  const r = await runInThread(relaxed, text, { env: ["FASTSPICE_WASM_FMA=soft"] });
  assert.equal(r.exitCode, 7);
  assert.equal(r.raw, null);
  assert.match(r.stderr, /plain build/);
  const [a, b] = [await runInThread(relaxed, text), await runInThread(module, text)];
  assert.deepEqual([a.exitCode, b.exitCode], [0, 0]);
  assert.equal(withoutDate(a.raw), withoutDate(b.raw));
});
