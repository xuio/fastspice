import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInThread } from "fastspice";
import { rankBuck } from "../src/optimizer/buck.ts";
import {
  buckMargins,
  better,
  designs,
  evaluate,
  netlist,
  sizes,
  studies,
  sweep,
} from "../src/optimizer/studies.ts";
import { csv, python } from "../src/optimizer/export.ts";
import { extract } from "../src/optimizer/plots.ts";

import { measure, sameResult, stepGroups, stepRow } from "../src/optimizer/batch.ts";
import { bins, interval, toleranceSpec } from "../src/optimizer/yield.ts";
import { studyFiles } from "../src/optimizer/native.ts";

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
    "buck-converter": 35,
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

test("every stepped row has one capacitance, a bounded size and the same index order", () => {
  for (const size of sizes.keys()) {
    const s = { ...rc, size },
      grid = designs(s),
      groups = stepGroups(s, grid);
    assert.ok(groups.every((g) => g.length <= 80 && g.every((d) => d.y === g[0].y)));
    assert.deepEqual(groups.flat(), grid);
  }
});

test("measurement-only batches agree with independent RC runs and reject incomplete rows", async () => {
  const engine = { run: (deck, opts) => runInThread(module, deck, opts) };
  const signal = new AbortController().signal;
  const row = stepGroups(rc, designs(rc))[7];
  const points = await stepRow(engine, rc, row, signal);
  for (const i of [0, 17, row.length - 1]) {
    const d = row[i];
    const full = await engine.run(netlist(rc, d), {});
    const p = evaluate(rc, d, full.meas);
    assert.ok(sameResult(points[i], p));
    assert.ok(sameResult(await measure(engine, rc, d, signal), p));
    assert.ok(!sameResult({ ...p, pass: !p.pass }, p));
    assert.ok(!sameResult({ ...p, value: p.value + 1e-5 }, p));
  }
  const invalid = { run: async () => ({ exitCode: 0, measAll: { vout: [0.6] } }) };
  await assert.rejects(stepRow(invalid, rc, row, signal), /Incomplete/);
});

test("tolerance comparisons use the same draws and count all trials at the edges", () => {
  const s = { ...studies.find((x) => x.slug === "monte-carlo"), size: 100, seed: 42 };
  const a = designs(toleranceSpec(s, 0.01)),
    b = designs(toleranceSpec(s, 0.05));
  assert.ok(a.every((d, i) => Math.abs((d.x - 1000) * 5 - (b[i].x - 1000)) < 1e-6));
  const fixed = structuredClone(s);
  fixed.x[2] = fixed.x[3] = 1000;
  assert.ok(designs(fixed).every((d) => d.x === 1000));
  assert.match(studyFiles(fixed).contents["monte-carlo.toml"], /fsx = "0%"/);
  const points = [0.58, 0.63, 0.63, 0.7].map((vout, i) => evaluate(s, a[i], { vout }));
  const { hist } = bins(points, 4);
  assert.equal(hist[3].bad, 1);
  assert.equal(
    hist.reduce((n, h) => n + h.good, 0),
    2,
  );
  assert.equal(bins(points.slice(1, 3)).hist[0].good, 2);
  const [lo, hi] = interval(50, 100);
  assert.ok(Math.abs(lo - 0.40383) < 1e-4 && Math.abs(hi - 0.59617) < 1e-4);
  assert.ok(interval(0, 100)[0] < 1e-10);
  assert.ok(interval(100, 100)[1] > 1 - 1e-10);
});

test("built-in native studies and Python replays bind the displayed axes", async () => {
  for (const s of studies) {
    const spec = { ...s, size: 100, seed: 42 };
    if (s.slug === "custom") {
      assert.throws(() => studyFiles(spec));
      continue;
    }
    const { contents, command } = studyFiles(spec);
    const deck = contents[s.slug + ".cir"],
      config = contents[s.slug + ".toml"];
    assert.doesNotMatch(deck, /\{\{/);
    assert.match(deck, /\.param fsx=.* fsy=/);
    assert.ok(config.includes('deck = "' + s.slug + '.cir"'));
    assert.match(config, /\[goal\]/);
    assert.ok(command.startsWith(s.slug === "monte-carlo" ? "fastspice tol " : "fastspice opt "));
    assert.ok(python(spec, designs(spec), 2).includes("fastspice.Study("));
    const r = await runInThread(module, deck);
    assert.equal(r.exitCode, 0, s.slug + " " + r.stderr);
  }
});

test("buck limits re-rank the same simulated waveforms and preserve export units", async () => {
  const spec = { ...structuredClone(studies.find((s) => s.slug === "buck-converter")!), size: 100, seed: 42 };
  const points = new Map();
  for (const d of designs(spec).filter((d) => [5, 35, 85].includes(d.index))) {
    const r = await runInThread(module, netlist(spec, d));
    assert.equal(r.exitCode, 0, r.stderr);
    points.set(d.index, evaluate(spec, d, r.meas));
  }
  for (const [mv, winner, count] of [
    [12, 35, 2],
    [6, 85, 1],
    [1, 5, 0],
    [24, 5, 3],
  ]) {
    spec.limits[2][2] = mv / 1000;
    const { best, passed } = rankBuck(spec, points);
    assert.equal(best?.index, winner);
    assert.equal(best?.pass, count > 0);
    assert.equal(passed, count);
    assert.equal(csv([...points.values()]).split(",true,").length - 1, count);
    for (const p of points.values()) assert.equal(buckMargins(spec, p).ripple >= 0, p.pass);
    const files = studyFiles(spec).contents;
    assert.ok(files["buck-converter.toml"].includes("ripple = { max = " + mv / 1000 + " }"));
    assert.ok(files["buck-converter.cir"].includes("Rser={fsy*1m}"));
  }
  spec.limits[0][2] = 5;
  assert.equal(rankBuck(spec, points).passed, 2);
  assert.ok(buckMargins(spec, points.get(85)).voltage < 0);
});
