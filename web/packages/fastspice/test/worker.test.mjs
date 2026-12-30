// The package's real worker (dist/worker.js) with the real engine, in Node: a thread that offers the
// few names of a Web Worker. Streamed chunks and results are transferred as in a browser, and
// the builds are chosen as there (choice.test.mjs has the cases with fake workers).
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";
import { Worker } from "node:worker_threads";

import { compileEngine, engineOn, runInThread } from "../dist/index.js";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../../..");
const dist = (n) => join(here, "../dist", n);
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
// Node ends while a promise waits for an unref'd worker: something must keep it alive
const alive = setInterval(() => {}, 1000);
after(() => clearInterval(alive));

const text = readFileSync(join(repo, "tests/decks/meas/four_l7.net"), "utf8");
const plain = await compileEngine(readFileSync(dist("fastspice.wasm")));
const both = existsSync(dist("fastspice-relaxed.wasm")) && existsSync(dist("fastspice-threads.wasm"));
// read before the first worker starts: Node closes the files of a worker that ends by number, and that
// number may belong to a file this thread has just opened (EBADF)
const relaxedFile = both && readFileSync(dist("fastspice-relaxed.wasm"));
const threadsFile = both && readFileSync(dist("fastspice-threads.wasm"));
const bytes = (r) =>
  Buffer.from(r.raw)
    .toString("latin1")
    .replace(/D\0a\0t\0e\0:\0(?:[^\n]\0)*\n\0/, "");
function same(a, b) {
  assert.equal(a.exitCode, 0, a.stderr);
  assert.equal(b.exitCode, 0, b.stderr);
  assert.equal(bytes(a), bytes(b));
  assert.deepEqual(a.waveform.columns, b.waveform.columns);
  assert.deepEqual(a.measAll, b.measAll);
}

test("worker run, with and without a live stream: the result of a run in this thread", async (t) => {
  const e = engineOn(plain, "plain", 1, 4, spawn);
  t.after(() => e.dispose());
  const here = await runInThread(plain, text);
  same(await e.run(text), here);
  let rows = 0;
  same(await e.run(text, { onStream: (u) => (rows = u.reader.rows) }), here);
  assert.equal(rows, here.waveform.points);
  assert.equal(here.raw.byteLength, here.raw.buffer.byteLength, "a .raw array of the exact length");
  assert.deepEqual(e.poolStats, { spawned: 1, reused: 1, idle: 1 });
});

test("the engine sends a deck to the threads build when its gate wants threads", { skip: !both && "no relaxed/threads build" }, async (t) => {
  // 60 diode rectifiers: device work for more than one thread once its lower limit is off
  const text = ["* rectifiers", ".model D D(Is=1e-14 Rs=1 Cjo=1p)", "V1 in 0 SIN(0 5 1k)"]
    .concat(Array.from({ length: 60 }, (_, i) => `R${i} in a${i} ${100 + i}\nD${i} a${i} b${i} D\nC${i} b${i} 0 1u\nL${i} b${i} 0 1`))
    .concat([".tran 2m", ".meas tran m MAX V(b7)", ".end", ""])
    .join("\n");
  const relaxed = await compileEngine(relaxedFile);
  let loads = 0;
  const e = engineOn(relaxed, "relaxed", 3, 4, spawn, undefined, undefined, () => (loads++, compileEngine(threadsFile)));
  t.after(() => e.dispose());
  const small = await e.run(text);
  assert.equal(small.threads, undefined);
  assert.equal(loads, 0);
  let out = "";
  // no lower limit of the work per thread: this deck counts as a large one
  const large = await e.run(text, { env: ["FASTSPICE_MT_MIN_WORK=1"], onStream: () => {}, onProgress: (p) => (out += p.text) });
  assert.equal(loads, 1);
  assert.equal(large.threads, 3);
  assert.equal(out, large.stdout + large.stderr, "each text once");
  same(large, small);
});
