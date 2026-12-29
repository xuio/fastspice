import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { runInThread } from "fastspice";
import { buckModel, standardBuck, combinations } from "../src/optimizer/parts.ts";
import { studies, netlist, designs, evaluate, type Point } from "../src/optimizer/studies.ts";
import { agentTask, csv, python } from "../src/optimizer/export.ts";
import { frontier } from "../src/optimizer/pareto.ts";
import { extract } from "../src/optimizer/plots.ts";

const base = { ...studies.find((s) => s.slug === "buck-converter")!, seed: 42, size: 100 };
const parts = combinations("all", "all");
const spec = { ...base, ...buckModel({ ...standardBuck, parts }) };
const grid = designs(spec);

test("catalog sweeps each selected pair with independent DCR, ESR and prices", () => {
  assert.equal(grid.length, 90);
  assert.equal(new Set(grid.map((d) => netlist(spec, d))).size, 90);
  for (const d of grid) {
    const deck = netlist(spec, d);
    const { l, c } = d.parts!;
    assert.ok(deck.includes(`L1 a out ${l.value}u Rser=${l.resistance}m`));
    assert.ok(deck.includes(`C1 out 0 ${c.value}u Rser=${c.resistance}m`));
    assert.ok(!deck.includes("{{"));
  }
  const selected = combinations("SRR1260-470M", "16SVPF180M", { "16SVPF180M": 320 });
  assert.equal(selected.length, 1);
  assert.equal(selected[0].cents, 425);
  assert.equal(combinations("all", "16SVPF180M").length, 3);
  assert.throws(() => buckModel({ ...standardBuck, parts: [] }));
  assert.equal(buckModel({ ...standardBuck, parts: selected }).size, 10);
  assert.ok(!agentTask(spec).includes(".toml"));
  const replay = python(spec, grid, 4);
  assert.ok(replay.includes("SRR1260-470M") && replay.includes("16SVPF180M"));
});

test("buck schematic settings update the power measurement and component lines together", () => {
  const custom = {
    ...base,
    ...buckModel({ ...standardBuck, load: 8, switchResistance: 45, capacitance: 56, esr: 15 }),
  };
  const deck = netlist(custom, designs(custom)[0]);
  assert.match(deck, /Rload out 0 8\n/);
  assert.ok(deck.includes("V(out)*V(out)/8"));
  assert.match(deck, /Rswitch sw a 45m/);
  assert.match(deck, /C1 out 0 56u Rser=15m/);
  assert.match(deck, /FROM 7.8m TO 8m/);
  assert.match(base.template, /FROM 2.8m TO 3m/);
});

test("WASM catalog sweep resolves the measurement window, waveform and parts CSV", async () => {
  const module = await WebAssembly.compile(
    readFileSync(new URL("../../packages/fastspice/dist/fastspice.wasm", import.meta.url)),
  );
  for (const i of [36, 46]) {
    const d = grid[i];
    const r = await runInThread(module, netlist(spec, d));
    assert.equal(r.exitCode, 0, r.stderr);
    const p = evaluate(spec, d, r.meas);
    assert.equal(p.pass, i === 46);
    const trace = extract(spec, r.waveform!);
    assert.ok(trace.samples[0][0] < 0.1 && trace.samples.at(-1)![0] > 19.9);
    assert.ok(csv([p]).includes(d.parts!.l.mpn + "," + d.parts!.c.mpn));
  }
});

test("Pareto plots exclude misses, collapse ties and minimize cost or ripple", () => {
  const point = (index: number, ripple: number, value: number, cents: number, pass = true): Point => ({
    index,
    x: 1,
    y: 1,
    parts: { ...parts[0], cents },
    value,
    pass,
    score: -value,
    measures: { ripple },
  });
  const set = [
    point(0, 1, 93, 110),
    point(1, 2, 95, 100),
    point(2, 2, 94, 105),
    point(3, 3, 95, 120),
    point(4, 1, 100, 1, false),
    point(5, 2, 95, 100),
  ];
  const ids = (mode: Parameters<typeof frontier>[1]) => frontier(set, mode).map((p) => p.index);
  assert.deepEqual(ids("ripple"), [0, 1]);
  assert.deepEqual(ids("cost"), [1]);
  assert.deepEqual(ids("budget"), [1, 0]);
  assert.deepEqual(frontier([set[4]], "cost"), []);
});
