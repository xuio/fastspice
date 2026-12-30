// Worker pool and job life cycle with fake workers: reuse, settle on every
// failure path, terminate (never reuse) a failed or cancelled worker.
import assert from "node:assert/strict";
import { test } from "node:test";

import { CancelledError, engineOn, RawParseError } from "../dist/index.js";

// smallest valid module: not a threads build, so runs carry no thread budget fields
const module = new WebAssembly.Module(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]));
const ok = (extra = {}) => ({ type: "done", out: { exitCode: 0, stdout: "", stderr: "", files: {}, ...extra }, plots: [] });

/** A fake worker: `script(req, emit)` answers each request (emit posts to the page, async). */
class Fake {
  static all = [];
  constructor(script) {
    this.script = script;
    this.onmessage = null;
    this.onerror = null;
    this.onmessageerror = null;
    this.terminated = false;
    this.requests = 0;
    Fake.all.push(this);
  }
  postMessage(req) {
    this.requests++;
    const emit = (m) =>
      setTimeout(() => {
        if (!this.terminated) this.onmessage?.({ data: m });
      }, 1);
    this.script(req, emit, this);
  }
  terminate() {
    this.terminated = true;
  }
}

function engine(script, opts = {}) {
  Fake.all = [];
  return engineOn(module, "custom", 4, 8, () => (opts.spawnThrows ? (() => { throw new Error("no workers here"); })() : new Fake(script)), opts.startTimeoutMs);
}

const answering = (req, emit) => {
  emit({ type: "started" });
  emit({ type: "output", stream: "stdout", text: "hi\n" });
  emit(ok());
};

test("sequential runs reuse one worker; concurrent runs get their own", async () => {
  const e = engine(answering);
  const a = await e.run("* a");
  await e.run("* b");
  assert.equal(a.exitCode, 0);
  assert.equal(a.stdout, "");
  assert.deepEqual(e.poolStats, { spawned: 1, reused: 1, idle: 1 });
  await Promise.all([e.run("* c"), e.run("* d"), e.run("* e")]);
  assert.equal(e.poolStats.spawned, 3);
  assert.equal(e.poolStats.idle, 3);
  assert.equal(Fake.all.filter((w) => w.terminated).length, 0);
  e.dispose();
  assert.equal(Fake.all.filter((w) => w.terminated).length, 3);
  await assert.rejects(e.run("* f"), /disposed/);
});

test("a throwing onProgress rejects the run and ends its worker (A5)", async () => {
  const e = engine(answering);
  await assert.rejects(
    e.run("* a", {
      onProgress: () => {
        throw new Error("callback bug");
      },
    }),
    /callback bug/,
  );
  assert.equal(Fake.all[0].terminated, true);
  // the next run starts a new worker and succeeds
  assert.equal((await e.run("* b")).exitCode, 0);
  assert.equal(e.poolStats.spawned, 2);
});

test("a throwing onMemory rejects the run (A5)", async () => {
  const e = engine((req, emit) => {
    emit({ type: "started" });
    emit({ type: "memory", wasmBytes: 1 });
    emit(ok());
  });
  await assert.rejects(e.run("* a", { onMemory: () => { throw new Error("mem cb"); } }), /mem cb/);
  assert.equal(Fake.all[0].terminated, true);
});

test("a worker that never answers rejects after the start timeout", async () => {
  const e = engine(() => {}, { startTimeoutMs: 30 });
  await assert.rejects(e.run("* a"), /did not start/);
  assert.equal(Fake.all[0].terminated, true);
});

test("a long run after `started` is not cut by the start timeout", async () => {
  const e = engine((req, emit) => {
    emit({ type: "started" });
    setTimeout(() => emit(ok()), 80);
  }, { startTimeoutMs: 30 });
  assert.equal((await e.run("* a")).exitCode, 0);
});

test("a failed Worker constructor rejects the run (no leak)", async () => {
  const e = engine(answering, { spawnThrows: true });
  await assert.rejects(e.run("* a"), /no workers here/);
  await assert.rejects(e.run("* b"), /no workers here/);
});

test("worker error event and error message: reject, worker never reused", async () => {
  let n = 0;
  const e = engine((req, emit, w) => {
    n++;
    if (n === 1) setTimeout(() => w.onerror?.({ message: "script failed" }), 1);
    else if (n === 2) {
      emit({ type: "started" });
      emit({ type: "error", message: "engine setup failed" });
    } else answering(req, emit);
  });
  await assert.rejects(e.run("* a"), /script failed/);
  await assert.rejects(e.run("* b"), /engine setup failed/);
  assert.equal((await e.run("* c")).exitCode, 0);
  assert.equal(e.poolStats.spawned, 3);
  assert.equal(Fake.all.slice(0, 2).every((w) => w.terminated), true);
});

test("abort and cancelAll reject with CancelledError and end the worker", async () => {
  const e = engine((req, emit) => emit({ type: "started" })); // runs forever
  const ac = new AbortController();
  const p = e.run("* a", { signal: ac.signal });
  setTimeout(() => ac.abort(), 5);
  await assert.rejects(p, CancelledError);
  const q = e.run("* b");
  setTimeout(() => e.cancelAll(), 5);
  await assert.rejects(q, CancelledError);
  assert.equal(Fake.all.every((w) => w.terminated), true);
  assert.equal(e.poolStats.idle, 0);
  await assert.rejects(e.run("* c", { signal: ac.signal }), CancelledError); // already aborted
});

test("analyze and emi on the pool: settle on success, error, bad output and cancel; worker reused", async () => {
  const raw = new Uint8Array([1, 2, 3]);
  const report = { format: "fastspice-analysis-1", kind: "settle", runs: [] };
  let mode = "ok";
  const e = engine((req, emit) => {
    emit({ type: "started" });
    if (mode === "ok") emit(ok({ stdout: JSON.stringify(report) }));
    else if (mode === "error") emit({ type: "error", message: "engine setup failed" });
    else if (mode === "exit") emit(ok({ exitCode: 2, stderr: "fastspice analyze: usage: bad\n" }));
    // "hang": never answers
  });
  assert.deepEqual(await e.analyze(raw, "settle", { signals: ["V(out)"] }), report);
  assert.deepEqual(await e.analyze(raw, "settle", { signals: ["V(out)"] }), report);
  assert.deepEqual(e.poolStats, { spawned: 1, reused: 1, idle: 1 });
  mode = "error";
  await assert.rejects(e.analyze(raw, "settle", { signals: ["V(out)"] }), /engine setup failed/);
  mode = "exit";
  await assert.rejects(e.analyze(raw, "settle", { signals: ["V(out)"] }), /usage: bad/);
  mode = "hang";
  const ac = new AbortController();
  const p = e.analyze(raw, "settle", { signals: ["V(out)"] }, ac.signal);
  setTimeout(() => ac.abort(), 5);
  await assert.rejects(p, CancelledError);
  const q = e.emi(raw, {});
  setTimeout(() => e.cancelAll(), 5);
  await assert.rejects(q, CancelledError);
  // after every failure path a later call still runs (on a fresh worker)
  mode = "ok";
  assert.deepEqual(await e.analyze(raw, "settle", { signals: ["V(out)"] }), report);
  e.dispose();
  assert.equal(Fake.all.every((w) => w.terminated), true);
});

test("raw parse errors: a successful run rejects, a failed run reports rawError (A6)", async () => {
  const bad = (exitCode) => (req, emit) => {
    emit({ type: "started" });
    emit({ type: "done", out: { exitCode, stdout: "", stderr: "", files: {} }, plots: [], rawError: "truncated .raw: x" });
  };
  await assert.rejects(engine(bad(0)).run("* a"), RawParseError);
  const r = await engine(bad(1)).run("* a");
  assert.equal(r.exitCode, 1);
  assert.equal(r.rawError, "truncated .raw: x");
  assert.deepEqual(r.plots, []);
});

test("the request asks the worker to parse; plots from the worker are the result's", async () => {
  let seen;
  const x = new Float64Array([0, 1]);
  const e = engine((req, emit) => {
    seen = req;
    emit({ type: "started" });
    emit({ type: "done", out: { exitCode: 0, stdout: "", stderr: "", files: {} }, plots: [{ x, columns: [x], plotname: "p" }] });
  });
  const r = await e.run("* a", { deckName: "d.net" });
  assert.equal(seen.parse, true);
  assert.equal(seen.input.deckName, "d.net");
  assert.equal(r.waveform.plotname, "p");
  assert.equal(r.plots.length, 1);
});

test("a worker is retired after MAX_USES runs (bounded wasm memory reservations)", async () => {
  const { MAX_USES } = await import("../dist/pool.js");
  const e = engine(answering);
  for (let i = 0; i < MAX_USES + 1; i++) await e.run("* a");
  assert.equal(e.poolStats.spawned, 2);
  assert.equal(Fake.all[0].terminated, true);
  assert.equal(Fake.all[1].terminated, false);
});

// The threads build reserves a fresh shared memory per run; terminated workers release
// theirs asynchronously, so a reservation can fail for a while after a big .step run
const noMemory = { type: "error", message: "WebAssembly.Memory(): could not allocate memory", reserve: true };

test("a run whose memory could not be reserved is retried on a new worker", async () => {
  let n = 0;
  const e = engine((req, emit) => {
    emit({ type: "started" });
    emit(n++ < 2 ? noMemory : ok());
  });
  const r = await e.run("* a");
  assert.equal(r.exitCode, 0);
  assert.equal(n, 3);
  assert.equal(e.poolStats.spawned, 3); // a failed worker is never reused
  assert.equal(Fake.all.filter((w) => w.terminated).length, 2);
  // post-processing calls retry the same way
  n = 0;
  await e.fft(new Uint8Array(0)).catch(() => {});
  assert.equal(n, 3);
});

test("reservation retries end: after the last wait the error is reported; Stop during a wait is a cancel", async () => {
  const { RESERVE_RETRY_MS, retryReservation, MemoryReservationError } = await import("../dist/pool.js");
  let calls = 0;
  const failing = () => {
    calls++;
    return Promise.reject(new MemoryReservationError("could not allocate"));
  };
  await assert.rejects(retryReservation(failing, undefined, [1, 1, 1]), MemoryReservationError);
  assert.equal(calls, 4);
  assert.ok(RESERVE_RETRY_MS.reduce((a, b) => a + b, 0) >= 5000);
  // other errors are not retried
  calls = 0;
  await assert.rejects(retryReservation(() => (calls++, Promise.reject(new Error("bad deck"))), undefined, [1]), /bad deck/);
  assert.equal(calls, 1);
  // an abort during the wait rejects at once with CancelledError
  calls = 0;
  const ac = new AbortController();
  const t0 = Date.now();
  const p = retryReservation(failing, ac.signal, [10_000]);
  setTimeout(() => ac.abort(), 20);
  await assert.rejects(p, CancelledError);
  assert.ok(Date.now() - t0 < 5000);
  assert.equal(calls, 1);
});

test("exit code 7 (multiply-add not fused): the instance goes over to the plain build and runs again", async () => {
  Fake.all = [];
  const plain = new WebAssembly.Module(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]));
  let loads = 0;
  let broken = true;
  const e = engineOn(module, "relaxed", 4, 8, () => new Fake((req, emit) => {
    emit({ type: "started" });
    emit(req.module === plain ? ok({ stdout: "plain" }) : ok({ exitCode: 7 }));
  }), undefined, async () => {
    loads++;
    if (broken) throw new Error("offline");
    return plain;
  });
  await assert.rejects(e.run("* a"), /offline/);
  assert.equal(e.kind, "relaxed");
  broken = false;
  const rs = await Promise.all([e.run("* b"), e.run("* c")]);
  assert.deepEqual(rs.map((r) => [r.exitCode, r.stdout]), [[0, "plain"], [0, "plain"]]);
  assert.deepEqual([e.kind, e.module === plain, e.threads, loads], ["plain", true, 1, 2]);
  const q = engineOn(module, "relaxed", 4, 8, () => new Fake((req, emit) => (emit({ type: "started" }), emit(ok({ exitCode: 7 })))), undefined, async () => {
    q.cancelAll();
    return plain;
  });
  await assert.rejects(q.run("* d"), CancelledError);
  // no plain build to go to (a custom module): the result says it
  assert.equal((await engine((req, emit) => (emit({ type: "started" }), emit(ok({ exitCode: 7 })))).run("* e")).exitCode, 7);
});
