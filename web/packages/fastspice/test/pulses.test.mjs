// The engine's standard test-pulse library through the package API (pulseCatalogInThread,
// pulseLibInThread): the catalogue, one .lib text simulated in the same wasm module (surge
// combination wave, level 1 = 0.5 kV open-circuit peak), and with FASTSPICE_NATIVE the native
// CLI's text: identical bytes.
//
//   npm run build && FASTSPICE_NATIVE=../../../target/release/fastspice npm test

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { PulseError, pulseCatalogInThread, pulseLibInThread, runInThread } from "../dist/index.js";

const here = dirname(fileURLToPath(import.meta.url));
const native = process.env.FASTSPICE_NATIVE ? resolve(process.env.FASTSPICE_NATIVE) : null;
const module = await WebAssembly.compile(readFileSync(join(here, "../dist/fastspice.wasm")));

test("pulseCatalogInThread: the catalogue", async () => {
  const cat = await pulseCatalogInThread(module);
  assert.equal(cat.format, "fastspice-pulses-1");
  const esd = cat.pulses.find((p) => p.name === "esd-contact");
  assert.ok(esd);
  assert.deepEqual(
    esd.levels.map((l) => l.kv),
    [2, 4, 6, 8],
  );
  assert.ok(cat.not_implemented.some((n) => n.includes("ISO 7637")));
});

test("pulseLibInThread: a surge .lib simulates in the same module", async () => {
  const lib = await pulseLibInThread(module, "surge-cwg", 1);
  assert.match(lib, /\.subckt surge_cwg_l1 p n/);
  const deck = "* cwg\n.lib surge_cwg_l1.lib\nX1 out 0 surge_cwg_l1\nR1 out 0 1e9\n.tran 0 100u 0 50n\n.end\n";
  const run = await runInThread(module, deck, { files: { "surge_cwg_l1.lib": lib } });
  assert.equal(run.exitCode, 0, run.stderr);
  if (native) {
    const n = spawnSync(native, ["pulses", "write", "surge-cwg", "--level", "1", "-o", "-"], { encoding: "utf8" });
    assert.equal(n.status, 0, n.stderr);
    assert.equal(n.stdout, lib);
  }
});

test("pulseLibInThread: unknown level is a PulseError (exit 2)", async () => {
  await assert.rejects(pulseLibInThread(module, "surge-cdn-ll", 1), (e) => e instanceof PulseError && e.exitCode === 2);
});
