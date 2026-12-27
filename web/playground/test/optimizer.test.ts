import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInThread } from "fastspice";
import { better, deck, grid, score, sweep } from "../src/optimizer/grid.ts";

test("the optimizer has 1,000 distinct pairs and deterministic ties", () => {
  const designs = grid();
  assert.equal(new Set(designs.map(d => d.index)).size, 1000);
  assert.equal(new Set(designs.map(deck)).size, 1000);
  const a = score(designs[0], .63, .63, .01);
  const b = score(designs[1], .63, .63, .01);
  assert.ok(a.pass && better(a,b) && !better(b,a));
  assert.equal(score(designs[0], .49, .63, .01).pass, false);
  assert.throws(() => score(designs[0], NaN, .63, .01));
});

test("cancel stops dispatching work, even in parallel", async () => {
  const ac = new AbortController();
  const started = [];
  await sweep(grid(), 2, ac.signal, async d => {
    started.push(d.index);
    await Promise.resolve();
    ac.abort();
  });
  assert.deepEqual(started, [0,1]);
});

test("WASM returns the expected RC trace and measurement for the design grid", async () => {
  const module = await WebAssembly.compile(readFileSync(new URL("../../packages/fastspice/dist/fastspice.wasm", import.meta.url)));
  const designs = grid();
  for (const d of process.env.FULL_SWEEP ? designs : [designs[0], designs[528], designs.at(-1)!]) {
    const r = await runInThread(module, deck(d));
    assert.equal(r.exitCode,0);
    assert.ok(r.waveform?.variables.some(v => v.name.toLowerCase() === "v(out)"));
    const expected = 1 - Math.exp(-99999.5 / (d.ohms * d.nf));
    assert.ok(Math.abs(r.meas.vout - expected) < .0001, JSON.stringify(d));
  }
});
