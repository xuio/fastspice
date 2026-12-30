// The engine's EMI receiver through the package API (emiInThread): simulate a 1 MHz sine
// into 50 ohm in-thread, run `fastspice emi` on its raw in the same wasm module; with
// FASTSPICE_NATIVE also the native CLI on the same raw: identical JSON.
//
//   npm run build && FASTSPICE_NATIVE=../../../target/release/fastspice npm test

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { compileEngine, EmiError, emiArgs, emiInThread, runInThread } from "../dist/index.js";

const here = dirname(fileURLToPath(import.meta.url));
const native = process.env.FASTSPICE_NATIVE ? resolve(process.env.FASTSPICE_NATIVE) : null;
const module = await WebAssembly.compile(readFileSync(join(here, "../dist/fastspice.wasm")));

const deck = "* emi: 1 MHz sine into 50 ohm\nV1 a 0 SIN(0 1m 1Meg)\nR1 a 0 50\n.tran 0 1m 0 10n\n.end\n";

test("emiInThread: receiver verdict and final table on a simulated raw", async () => {
  const run = await runInThread(module, deck);
  assert.equal(run.exitCode, 0, run.stderr);
  const raw = run.files["deck.raw"];
  const rep = await emiInThread(module, raw, { traces: ["V(a)"] });
  assert.equal(rep.format, "fastspice-emi-1");
  assert.equal(rep.verdict, "FAIL"); // 57 dBuV vs the 56 dBuV Class B QP limit
  const line = rep.runs[0].lines[0];
  assert.equal(line.unit, "dBuV");
  const worst = line.rows.reduce((a, b) => (a.qp_margin < b.qp_margin ? a : b));
  assert.ok(Math.abs(worst.f - 1e6) <= 600, `worst row at ${worst.f}`);
  assert.ok(Math.abs(worst.qp - 56.99) < 0.1, `QP ${worst.qp}`);
  await assert.rejects(emiInThread(module, raw, { traces: ["V(nope)"] }), (e) => e instanceof EmiError && e.exitCode === 2);
  if (native) {
    const dir = mkdtempSync(join(tmpdir(), "fs-web-emi-"));
    const p = join(dir, "run.raw");
    writeFileSync(p, raw);
    const r = spawnSync(native, emiArgs(p, { traces: ["V(a)"] }), { encoding: "utf8" });
    assert.equal(r.status, 0, r.stderr);
    const n = JSON.parse(r.stdout);
    n.raw = rep.raw; // the paths differ
    assert.deepEqual(n, rep, "native and wasm receiver JSON identical");
  }
});

// The quasi-peak detector is the native one, the default included: pulses of 1 kHz read 85.74 dBuV on it, the
// detector up to version 1.1.0 (`--qp-model exponential`) reads 0.58 dB more. A steady tone cannot tell them apart.
test("emiInThread: pulses read what the native receiver reads", async () => {
  const pulses = "* pulses\nV1 a 0 PULSE(0 1 500u 2u 2u 8u)\nR1 a 0 50\n.tran 0 1m 0 1u\n.end\n";
  const run = await runInThread(module, pulses);
  assert.equal(run.exitCode, 0, run.stderr);
  const raw = run.files["deck.raw"];
  const options = { traces: ["V(a)"], bands: ["B"], period: 1e-3 };
  const rep = await emiInThread(module, raw, options);
  const qp = (r) => r.runs[0].lines[0].rows[0].qp;
  assert.ok(Math.abs(qp(rep) - 85.74) < 0.1, `QP ${qp(rep)}`);
  if (native) {
    const p = join(mkdtempSync(join(tmpdir(), "fs-web-emi-")), "run.raw");
    writeFileSync(p, raw);
    const cli = (...more) => JSON.parse(spawnSync(native, [...emiArgs(p, options), ...more], { encoding: "utf8" }).stdout);
    assert.deepEqual({ ...cli(), raw: rep.raw }, rep, "native and wasm receiver JSON identical");
    const old = qp(cli("--qp-model", "exponential")) - qp(rep);
    assert.ok(old > 0.4 && old < 0.8, `old detector ${old} dB more`);
  }
});

// the threads build imports its shared memory: emiInThread passes it
const threadsWasm = join(here, "../dist/fastspice-threads.wasm");
test("emiInThread: threads build, same report as the plain build", { skip: !existsSync(threadsWasm) && "no threads build" }, async () => {
  const run = await runInThread(module, deck);
  const raw = run.files["deck.raw"];
  const plain = await emiInThread(module, raw, { traces: ["V(a)"] });
  const tm = await compileEngine(new Uint8Array(readFileSync(threadsWasm)));
  const rep = await emiInThread(tm, raw, { traces: ["V(a)"] });
  assert.deepEqual(rep, plain);
});
