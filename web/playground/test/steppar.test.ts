import assert from "node:assert/strict";
import { test } from "node:test";

import { CancelledError } from "fastspice";
import {
  hasStep,
  MAX_PARALLEL_INPUT_BYTES,
  pointFile,
  pointThreads,
  poolSize,
  preferSequential,
  runOrdered,
  runParallel,
  SEQUENTIAL_BELOW_MS,
  SEQUENTIAL_BELOW_MS_THREADS,
  SEQUENTIAL_POINT_MS_THREADS,
  SEQUENTIAL_SETUP_SHARE,
} from "../src/steppar.ts";

test("preferSequential: by point 0's engine time and the build (measured)", () => {
  // threads build: cheap points (MC100 ~1-3 ms) run sequentially at any step count
  assert.equal(preferSequential(1, 100, true), true);
  assert.equal(preferSequential(SEQUENTIAL_POINT_MS_THREADS - 1, 1000, true), true);
  assert.equal(preferSequential(SEQUENTIAL_POINT_MS_THREADS, 100, true), false);
  assert.equal(preferSequential(SEQUENTIAL_BELOW_MS_THREADS / 2 - 1, 2, true), true); // short total
  assert.equal(preferSequential(28, 10, true), false); // N10 x 28 ms: parallel won (375 vs 447 ms)
  // plain/relaxed builds: without a setup time only a tiny total runs sequentially
  assert.equal(preferSequential(1, 100, false), false);
  assert.equal(preferSequential(SEQUENTIAL_BELOW_MS / 10 - 1, 10, false), true);
  for (const t of [true, false]) {
    assert.equal(preferSequential(Number.NaN, 100, t), false);
    assert.equal(preferSequential(-1, 100, t), false);
  }
});

test("preferSequential: a setup-dominated point 0 runs sequentially in every build (measured)", () => {
  // mc example, relaxed build (setup = the --step-count run, point 0 = a full point run), ms
  const mc: [number, number][] = [[6.4, 12.3], [3.9, 4.8], [2.4, 3.8], [2.6, 3.8]]; // first run cold
  for (const [setup, p0] of mc) {
    assert.equal(preferSequential(p0, 100, false), false, "the old rule: parallel (the bug)");
    assert.equal(preferSequential(p0, 100, false, setup), true, `setup ${setup} of ${p0}`);
    assert.equal(preferSequential(p0, 100, true, setup), true);
  }
  // a deck whose points do real work stays parallel (RC N10 x 28 ms: 341 vs 450 ms)
  assert.equal(preferSequential(28, 10, false, 1), false);
  assert.equal(preferSequential(28, 10, true, 1), false);
  // the share boundary; the per-point work (point 0 minus setup) for the total rule
  assert.equal(preferSequential(10, 100, false, 10 * SEQUENTIAL_SETUP_SHARE), true);
  assert.equal(preferSequential(10, 100, false, 10 * SEQUENTIAL_SETUP_SHARE - 0.1), false);
  assert.equal(preferSequential(2, 30, false, 0.5), true); // 1.5 ms x 30 = 45 ms total
  // unknown or bogus setup times fall back to the rule
  for (const bad of [Number.NaN, -1, 0]) assert.equal(preferSequential(1, 100, false, bad), false);
  assert.equal(preferSequential(1, 100, false, 50), true); // setup above point 0: clamped, setup-dominated
});

test("poolSize: min(steps, cores - 1, 4); sequential for 1 step, 1-2 cores, big input", () => {
  assert.equal(poolSize(3, 8, 100), 3);
  assert.equal(poolSize(100, 16, 100), 4);
  assert.equal(poolSize(3, 3, 100), 2);
  assert.equal(poolSize(1, 8, 100), 1);
  assert.equal(poolSize(3, 2, 100), 1);
  assert.equal(poolSize(3, 1, 100), 1);
  assert.equal(poolSize(3, Number.NaN, 100), 1);
  assert.equal(poolSize(3, 8, MAX_PARALLEL_INPUT_BYTES + 1), 1);
  assert.equal(poolSize(Number.NaN, 8, 100), 1);
  // runParallel asks with an unknown (infinite) count whether a pool is possible at all
  assert.equal(poolSize(Number.POSITIVE_INFINITY, 8, 100), 4);
  assert.equal(poolSize(Number.POSITIVE_INFINITY, 2, 100), 1);
  assert.equal(poolSize(Number.POSITIVE_INFINITY, 8, MAX_PARALLEL_INPUT_BYTES + 1), 1);
});

test("pointThreads: the pool's engine threads together stay <= cores - 1; 1..engineThreads", () => {
  for (const cores of [1, 2, 3, 4, 5, 8, 9, 12, 16, 32]) {
    for (const steps of [2, 3, 7, 100]) {
      const workers = poolSize(steps, cores, 100);
      for (const e of [1, 4, 8]) {
        const t = pointThreads(e, cores, workers);
        assert.ok(t >= 1 && t <= e, `cores ${cores} workers ${workers} engine ${e}: ${t}`);
        if (workers > 1) assert.ok(workers * t <= cores - 1, `cores ${cores} workers ${workers} engine ${e}: ${t}`);
      }
    }
  }
  assert.equal(pointThreads(8, 16, 4), 3);
  assert.equal(pointThreads(8, 9, 2), 4);
  assert.equal(pointThreads(2, 16, 4), 2);
  assert.equal(pointThreads(1, 16, 4), 1); // not the threads build
  assert.equal(pointThreads(8, 4, 3), 1);
  assert.equal(pointThreads(8, Number.NaN, 2), 1);
});

test("hasStep: a .step card, not a comment or another dot card", () => {
  assert.ok(hasStep("* t\nR1 a 0 1k\n.step param r list 1 2\n.end"));
  assert.ok(hasStep("  .STEP temp -40 125 15"));
  assert.ok(!hasStep("* .step param r list 1 2\n.stepx\n.tran 1m"));
});

test("pointFile: the engine's <stem>.step-<i>.fspt", () => {
  assert.equal(pointFile("deck.net", 0), "deck.step-0.fspt");
  assert.equal(pointFile("sub/a.b.cir", 12), "sub/a.b.step-12.fspt");
  assert.equal(pointFile("noext", 1), "noext.step-1.fspt");
});

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

test("runOrdered: results in step order whatever the finish order; never more than size in flight", async () => {
  let inFlight = 0;
  let peak = 0;
  const started: number[] = [];
  const delays = [40, 5, 25, 1, 10, 3, 30];
  const out = await runOrdered(delays.length, 3, async (i) => {
    started.push(i);
    inFlight++;
    peak = Math.max(peak, inFlight);
    await sleep(delays[i]);
    inFlight--;
    return `step${i}`;
  });
  assert.deepEqual(out, delays.map((_, i) => `step${i}`));
  assert.deepEqual(started, [0, 1, 2, 3, 4, 5, 6]);
  assert.equal(peak, 3);
});

test("runOrdered: othersAfter holds the other lanes until it settles", async () => {
  const started: number[] = [];
  let release = () => {};
  const gate = new Promise<void>((r) => (release = r));
  const run = runOrdered(
    5,
    3,
    async (i) => {
      started.push(i);
      if (i === 0) {
        await sleep(20);
        assert.deepEqual(started, [0], "task 0 runs alone");
        release();
      }
      await sleep(5);
      return i;
    },
    () => {},
    gate,
  );
  assert.deepEqual(await run, [0, 1, 2, 3, 4]);
  // a rejected gate releases too; a failing task 0 starts nothing else
  const s2: number[] = [];
  await assert.rejects(
    runOrdered(
      4,
      2,
      async (i) => {
        s2.push(i);
        if (i === 0) throw new Error("cheap");
        return i;
      },
      () => {},
      Promise.reject(new Error("gate")),
    ),
    /cheap/,
  );
  await sleep(10);
  assert.deepEqual(s2, [0]);
});

test("runOrdered: the first failure stops (onFail once) and starts no further task", async () => {
  const started: number[] = [];
  let fails = 0;
  await assert.rejects(
    runOrdered(
      10,
      2,
      async (i) => {
        started.push(i);
        await sleep(i === 1 ? 1 : 20);
        if (i === 1) throw new Error("boom");
        return i;
      },
      () => fails++,
    ),
    /boom/,
  );
  await sleep(50);
  assert.equal(fails, 1);
  assert.deepEqual(started, [0, 1]);
});

test("runOrdered: fewer steps than workers, and a single step", async () => {
  assert.deepEqual(await runOrdered(2, 4, async (i) => i * 10), [0, 10]);
  assert.deepEqual(await runOrdered(1, 4, async () => "x"), ["x"]);
});

test("Stop wins: a point failing after the abort rejects with CancelledError, not its error", async () => {
  const ac = new AbortController();
  const engine = {
    threads: 1,
    run: async (_n: string, o: { args?: string[] }) => {
      if (o.args?.includes("--step-count")) return { exitCode: 0, stdout: "8\n", stderr: "", files: {}, elapsedMs: 1 };
      // the user stops; this point's worker then fails to allocate (threads build)
      ac.abort();
      throw new Error("WebAssembly.Memory(): could not allocate memory");
    },
  };
  await assert.rejects(
    runParallel(engine as never, ".step param a list 1 2 3 4 5 6 7 8\n.end\n", { deckName: "d.net", signal: ac.signal }, 8, () => {}),
    (e: unknown) => e instanceof CancelledError,
  );
});
