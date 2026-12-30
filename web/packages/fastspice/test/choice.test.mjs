// Which build runs a deck: the relaxed one, unless the engine says that it would use more than
// one thread (exit code 76, EXIT_FOR_THREADS); then the threads build, loaded on demand. Fake workers.
import assert from "node:assert/strict";
import { test } from "node:test";

import { CancelledError, engineOn } from "../dist/index.js";
import { EXIT_FOR_THREADS, LIMITS_SECTION, limitsSection, normalOrder } from "../dist/threads.js";

const relaxed = new WebAssembly.Module(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]));
const str = (s) => [s.length, ...Buffer.from(s)];
const section = (id, b) => [id, b.length, ...b];
// imports a shared memory and wasi.thread-spawn, with the limits section of copy-wasm.mjs
const threadsBuild = new WebAssembly.Module(
  new Uint8Array([
    0, 97, 115, 109, 1, 0, 0, 0,
    ...section(1, [1, 0x60, 1, 0x7f, 1, 0x7f]),
    ...section(2, [2, ...str("env"), ...str("memory"), 2, 3, 1, 2, ...str("wasi"), ...str("thread-spawn"), 0, 0]),
    ...section(0, [...str(LIMITS_SECTION), 1, 0, 0, 0, 2, 0, 0, 0]),
  ]),
);
const done = (exitCode = 0, extra = {}) => ({ type: "done", out: { exitCode, stdout: "", stderr: "", files: {}, ...extra }, plots: [] });

/** An instance on the relaxed build; `large`: decks the engine wants threads for. Records every request. */
function setup({ load = async () => threadsBuild, large = /large/, onShared = (emit) => emit(done()) } = {}) {
  const log = { reqs: [], loads: 0, workers: [] };
  class Fake {
    postMessage(req) {
      const emit = (m) => setTimeout(() => this.dead || this.onmessage?.({ data: m }), 1);
      const env = req.input.env ?? [];
      const shared = req.module === threadsBuild;
      log.reqs.push({ shared, ask: env.includes("FASTSPICE_MT_DEFER=1"), env, threads: req.input.threads, memory: req.input.memory });
      emit({ type: "started" });
      emit({ type: "output", stream: "stderr", text: "note 1\n" });
      if (shared) {
        emit({ type: "output", stream: "stderr", text: "note 2\n" });
        onShared(emit);
      } else if (env.includes("FASTSPICE_MT_DEFER=1") && large.test(req.input.netlist)) emit(done(EXIT_FOR_THREADS));
      else emit(done());
    }
    terminate() {
      this.dead = true;
    }
  }
  const e = engineOn(relaxed, "relaxed", 4, 8, () => (log.workers.push(new Fake()), log.workers.at(-1)), undefined, undefined, () => (log.loads++, load()));
  return { e, log };
}

test("the limits section gives the shared memory of the threads build", () => {
  assert.deepEqual(limitsSection(threadsBuild), { initial: 1, maximum: 2 });
  assert.equal(limitsSection(relaxed), undefined);
  assert.deepEqual(normalOrder(["threads", "relaxed", "plain"]), ["relaxed", "threads", "plain"]);
  assert.deepEqual(normalOrder(["plain"]), ["plain"]);
});

test("a small deck runs on the relaxed build: one run, no threads build, the worker stays", async () => {
  const { e, log } = setup();
  assert.equal(e.kind, "relaxed");
  assert.equal(e.threads, 4);
  await e.run("* small");
  await e.run("* small");
  assert.equal(log.loads, 0);
  assert.deepEqual(log.reqs.map((r) => [r.shared, r.ask]), [[false, true], [false, true]]);
  assert.ok(log.reqs[0].env.includes("FASTSPICE_MT_THREADS=4"));
  assert.equal(log.workers.length, 1);
});

test("a large deck goes to the threads build, at once the next time; its output is shown once", async () => {
  const { e, log } = setup();
  let text = "";
  const r = await e.run("* large", { onProgress: (p) => (text += p.text) });
  assert.equal(r.exitCode, 0);
  assert.equal(text, "note 1\nnote 2\n");
  assert.deepEqual(log.reqs.map((q) => [q.shared, q.ask, q.threads]), [[false, true, undefined], [true, false, 4]]);
  assert.deepEqual(log.reqs[1].memory, { initial: 1, maximum: 2 });
  assert.equal(e.poolStats.idle, 0); // a worker with a shared memory is not kept
  await e.run("* large");
  assert.deepEqual(log.reqs.slice(2).map((q) => [q.shared, q.ask]), [[true, false]]);
  await e.run("* small");
  assert.equal(log.reqs.at(-1).shared, false);
  assert.equal(log.loads, 1);
});

test("threads: 1 asks nothing", async () => {
  const { e, log } = setup();
  await e.run("* large", { threads: 1 });
  assert.deepEqual(log.reqs.map((q) => [q.shared, q.ask]), [[false, false]]);
});

test("a threads build that does not load: the relaxed build runs the deck; the next run tries again", async () => {
  let ok = false;
  const { e, log } = setup({ load: async () => { if (!ok) throw new Error("404"); return threadsBuild; } });
  let text = "";
  assert.equal((await e.run("* large", { onProgress: (p) => (text += p.text) })).exitCode, 0);
  assert.equal(text, "note 1\n");
  assert.deepEqual(log.reqs.map((q) => [q.shared, q.ask]), [[false, true], [false, false]]);
  ok = true;
  await e.run("* large");
  assert.equal(log.reqs.at(-1).shared, true);
});

test("no room for the shared memory: the relaxed build runs the deck after the retries", async () => {
  const { e, log } = setup({ onShared: (emit) => emit({ type: "error", message: "no memory", reserve: true }) });
  assert.equal((await e.run("* large")).exitCode, 0);
  assert.equal(log.reqs.at(-1).shared, false);
  assert.equal(log.reqs.at(-1).ask, false);
});

test("cancelAll and abort end a run that waits for the threads build", async () => {
  const { e } = setup({ load: () => new Promise(() => {}) });
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  const a = assert.rejects(e.run("* large"), CancelledError);
  await wait(30);
  e.cancelAll();
  await a;
  const c = new AbortController();
  const b = assert.rejects(e.run("* large", { signal: c.signal }), CancelledError);
  await wait(10);
  c.abort();
  await b;
});

test("emi: a large .raw goes to the threads build, a small one does not", async () => {
  const { e, log } = setup();
  await e.emi(new Uint8Array(100)).catch(() => {}); // the fake's report is empty
  await e.emi(new Uint8Array(4 << 20)).catch(() => {});
  assert.deepEqual(log.reqs.map((q) => q.shared), [false, true]);
});
