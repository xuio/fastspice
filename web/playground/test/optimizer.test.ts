import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInThread } from "fastspice";
import { better, designs, evaluate, netlist, sizes, studies, sweep } from "../src/optimizer/studies.ts";
import { csv, python } from "../src/optimizer/export.ts";
import { extract } from "../src/optimizer/plots.ts";

const rc = { ...studies[0], size: 1000, seed: 42 };
const module = await WebAssembly.compile(
  readFileSync(new URL("../../packages/fastspice/dist/fastspice.wasm", import.meta.url)),
);

test("all workload sizes contain distinct designs and cover the full grid", () => {
  for (const [size, [cols, rows]] of sizes) {
    const grid = designs({ ...rc, size });
    assert.equal(cols * rows, size);
    assert.equal(new Set(grid.map((d) => d.index)).size, size);
    assert.equal(new Set(grid.map((d) => netlist(rc, d))).size, size);
    assert.deepEqual(
      grid.find((d) => d.index === size - 1),
      { index: size - 1, x: 2150, y: 260 },
    );
  }
});

test("Monte Carlo trials are seeded, reproducible and within both ranges", () => {
  const spec = { ...studies.find((s) => s.slug === "monte-carlo")!, size: 1000, seed: 42 };
  const samples = designs(spec);
  assert.deepEqual(samples, designs(spec));
  assert.notDeepEqual(samples[0], designs({ ...spec, seed: 43 })[0]);
  assert.ok(samples.every((p) => p.x >= 990 && p.x <= 1010 && p.y >= 90 && p.y <= 110));
});

test("ranking prioritizes constraints, fails closed, and resolves ties by index", () => {
  const [a, b] = designs(rc);
  const x = evaluate(rc, a, { vout: 0.63 }),
    y = evaluate(rc, b, { vout: 0.63 });
  assert.ok(x.pass && better(x, y) && !better(y, x));
  assert.ok(!evaluate(rc, a, { vout: 0.49 }).pass);
  assert.throws(() => evaluate(rc, a, { vout: NaN }));
  const filter = studies.find((s) => s.slug === "low-pass-filter")!;
  const good = evaluate(filter, a, { passband: 0, peak: 0, stopband: -40 });
  const bad = evaluate(filter, b, { passband: 0, peak: 6, stopband: -60 });
  assert.equal(good.value, 0.01);
  assert.ok(!bad.pass && better(good, bad));
  assert.throws(() => evaluate(filter, a, { stopband: -40 }));
  assert.throws(() => evaluate(studies.find((s) => s.slug === "buck-converter")!, a, { pout: 3, pin: 2 }));
});

test("cancellation prevents further dispatch in every worker lane", async () => {
  const ac = new AbortController(),
    started: number[] = [];
  await sweep(designs(rc), 2, ac.signal, async (d, lane) => {
    started.push(lane);
    await Promise.resolve();
    ac.abort();
  });
  assert.deepEqual(started, [0, 1]);
});

test("WASM returns the expected RC trace and measurement for the design grid", async () => {
  const grid = designs(rc);
  for (const d of process.env.FULL_SWEEP ? grid : [grid[0], grid[528], grid.at(-1)!]) {
    const r = await runInThread(module, netlist(rc, d));
    assert.equal(r.exitCode, 0);
    const expected = 1 - Math.exp(-99999.5 / (d.x * d.y));
    assert.ok(Math.abs(r.meas.vout - expected) < 0.0001, JSON.stringify(d));
  }
});

test("each study produces a passing real measurement, trace and replayable export", async () => {
  const indices: Record<string, number> = {
    "rc-timing": 19,
    "low-pass-filter": 92,
    "buck-converter": 94,
    "monte-carlo": 43,
    amplifier: 90,
    "audio-crossover": 44,
    "led-driver": 43,
    custom: 19,
  };
  for (const s of studies) {
    const spec = { ...s, size: 100, seed: 42 };
    const grid = designs(spec),
      d = grid.find((x) => x.index === indices[s.slug])!;
    const deck = netlist(spec, d);
    assert.ok(!deck.includes("{{"));
    const r = await runInThread(module, deck);
    assert.equal(r.exitCode, 0, r.stderr);
    const p = evaluate(spec, d, r.meas);
    assert.ok(p.pass, s.slug);
    assert.ok(extract(spec, r.waveform!).samples.length > 10, s.slug);
    assert.equal(csv([p]).trim().split("\n").length, 2);
    assert.ok(python(spec, grid, 2).includes("fastspice.run_many"));
  }
});
