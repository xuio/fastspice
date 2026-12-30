// An EMC test plan (`fastspice emc`) through the package API: the sensor example of the user
// guide as plain data finds the planted fault and the variant that cures it, a run of the search
// becomes a deck, a wrong plan is an EmcError; the page API gives the same from a worker. With
// FASTSPICE_NATIVE the native CLI writes the same report and journal.
//
//   npm run build && FASTSPICE_NATIVE=../../../target/release/fastspice npm test

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { Worker } from "node:worker_threads";

import { EmcError, emcDeckInThread, emcInThread, engineOn, runInThread } from "../dist/index.js";

const here = dirname(fileURLToPath(import.meta.url));
const native = process.env.FASTSPICE_NATIVE ? resolve(process.env.FASTSPICE_NATIVE) : null;
const module = await WebAssembly.compile(readFileSync(join(here, "../dist/fastspice.wasm")));

const deck = readFileSync(join(here, "../../../../docs/examples/emc/sensor.cir"), "utf8");
const files = { "sensor.cir": deck };
// docs/examples/emc/sensor.toml
const plan = {
  deck: "sensor.cir",
  port: { sensor: { wires: ["sig"], outside: ["Vs", "Rs"], kind: "signal" } },
  pass: { reading: { signal: "V(adc)", min: 2.0, max: 3.0 } },
  test: {
    current: {
      type: "own",
      cards: [
        "Iemc_i 0 sig PWL({emc_t0} 0 {emc_t0+1u} {emc_level*emc_sign} {emc_t0+9u} {emc_level*emc_sign} {emc_t0+10u} 0)",
      ],
      length: "10u",
      levels: ["0.1m", "1m", "10m"],
      needed: "1m",
      find: "lowest",
    },
  },
  variant: { filter: { C1: "100n" } },
};

test("emcInThread: the fault is found and the variant cures it", async () => {
  const r = await emcInThread(module, plan, { files, html: true });
  assert.equal(r.report.format, "fastspice-emc-1");
  assert.equal(r.report.word, "FAIL");
  const [bad, cured] = r.report.tests;
  const row = bad.rows[bad.worst];
  assert.ok(row.passes_to <= 0.5e-3 && row.fails_from > 0.5e-3 && row.fails_from <= 1.05 * row.passes_to, JSON.stringify(row));
  assert.deepEqual([cured.variant, cured.word], ["filter", "PASS"]);
  assert.match(r.html, /<svg/);

  // the deciding run, one of the search, as a deck: it runs alone and shows the failure
  const text = await emcDeckInThread(module, plan, row.run, { files }, r.journal);
  assert.match(text, /Iemc_i/);
  const run = await runInThread(module, text, { files });
  assert.equal(run.exitCode, 0, run.stderr);

  if (native) {
    const dir = mkdtempSync(join(tmpdir(), "fs-emc-web-"));
    try {
      writeFileSync(join(dir, "sensor.cir"), deck);
      writeFileSync(join(dir, "emc_plan.json"), JSON.stringify(plan));
      const n = spawnSync(native, ["emc", "emc_plan.json", "--no-ltspice-lib", "--json", "-j", "3"], { cwd: dir, encoding: "utf8" });
      assert.equal(n.status, 7, n.stderr);
      assert.deepEqual(JSON.parse(n.stdout), r.report);
      // the header has the options and paths, the runs are the same bits
      const runs = (s) => s.split("\n").slice(1);
      assert.deepEqual(runs(readFileSync(join(dir, "emc_plan.runs.jsonl"), "utf8")), runs(r.journal));
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  }
});

test("emcInThread: what is wrong is an EmcError", async () => {
  const wrong = { ...plan, test: { brust: { levels: [500] } } };
  await assert.rejects(emcInThread(module, wrong, { files }), (e) => e instanceof EmcError && e.exitCode === 2 && /did you mean burst/.test(e.message));
  await assert.rejects(emcInThread(module, plan, { files: {} }), (e) => e instanceof EmcError && e.exitCode === 4);
});

const WORKER = `
  const { parentPort, workerData } = require("node:worker_threads");
  globalThis.postMessage = (m, t) => parentPort.postMessage(m, t);
  const early = [];
  parentPort.on("message", (data) => (globalThis.onmessage ? globalThis.onmessage({ data }) : early.push(data)));
  import(workerData).then(() => early.forEach((data) => globalThis.onmessage({ data })));
`;
function spawn() {
  const w = new Worker(WORKER, { eval: true, workerData: new URL("../dist/worker.js", import.meta.url).href });
  w.unref();
  const like = { onmessage: null, onerror: null, onmessageerror: null, postMessage: (m, t) => w.postMessage(m, t), terminate: () => void w.terminate() };
  w.on("message", (data) => like.onmessage?.({ data }));
  w.on("error", (e) => like.onerror?.({ message: String(e) }));
  return like;
}

test("Fastspice.emc and emcDeck: the same from the package's worker", async () => {
  const fs = engineOn(module, "plain", 1, 4, spawn);
  try {
    const here = await emcInThread(module, plan, { files });
    const r = await fs.emc(plan, { files });
    assert.deepEqual(r, here);
    assert.match(await fs.emcDeck(plan, 1, { files }, r.journal), /Iemc_i/);
    await assert.rejects(fs.emc({ ...plan, deck: "no.cir" }, { files }), (e) => e instanceof EmcError);
  } finally {
    fs.dispose();
  }
});
