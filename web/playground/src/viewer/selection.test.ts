// stable trace colours and the in-place series edit (node --test).
import assert from "node:assert/strict";
import { test } from "node:test";
import { applyPlan, frameCoalescer, planSeries, TraceColors, traceKey } from "./selection.ts";

const PAL = ["c0", "c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9"];

test("TraceColors: a trace keeps its colour while others come and go", () => {
  const tc = new TraceColors();
  const out = Array.from({ length: 15 }, (_, r) => tc.color(PAL, "V(out)", r));
  // 15 runs: every palette colour used, the first 10 runs distinct
  assert.equal(new Set(out.slice(0, 10)).size, 10);
  // adding V(in), hiding runs, removing V(in) again: V(out) colours never change
  for (let r = 0; r < 15; r++) tc.color(PAL, "V(in)", r);
  for (let k = 0; k < 10; k++) {
    const runs = k % 2 ? [0, 3, 7] : [1, 2, 14];
    for (const r of runs) assert.equal(tc.color(PAL, "V(out)", r), out[r]);
  }
  assert.deepEqual(Array.from({ length: 15 }, (_, r) => tc.color(PAL, "V(out)", r)), out);
});

test("TraceColors: unstepped traces take slots in order of first appearance; reset starts over", () => {
  const tc = new TraceColors();
  assert.equal(tc.color(PAL, "V(a)", null), "c0");
  assert.equal(tc.color(PAL, "V(b)", null), "c1");
  // V(a) removed and V(c) added: V(b) stays c1, V(c) gets a new slot (not V(a)'s)
  assert.equal(tc.color(PAL, "V(c)", null), "c2");
  assert.equal(tc.color(PAL, "V(b)", null), "c1");
  // re-selecting V(a) brings its old colour back
  assert.equal(tc.color(PAL, "V(a)", null), "c0");
  // run 0 of a stepped trace is another identity than the unstepped trace
  assert.notEqual(traceKey("V(a)", null), traceKey("V(a)", 0));
  // the theme palette is read per call: a theme change recolours by slot, not by position
  assert.equal(tc.color(["x0", "x1", "x2"], "V(c)", null), "x2");
  tc.reset();
  assert.equal(tc.size, 0);
  assert.equal(tc.color(PAL, "V(c)", null), "c0");
});

test("planSeries: deletions and insertions reproduce the target list", () => {
  const cases: [string[], string[]][] = [
    [["a", "b"], ["a", "b", "c"]],
    [["a", "b", "c"], ["a", "c"]],
    [["a", "b", "c"], ["x", "a", "y", "c", "z"]],
    [[], ["a"]],
    [["a"], []],
    [["a", "b"], ["a", "b"]],
  ];
  for (const [from, to] of cases) {
    const plan = planSeries(from, to);
    assert.ok(plan, `${from} -> ${to}`);
    assert.deepEqual(applyPlan(from, to, plan), to);
    // deletions highest first, insertions lowest first
    assert.deepEqual(plan.del, [...plan.del].sort((x, y) => y - x));
    assert.deepEqual(plan.add, [...plan.add].sort((x, y) => x - y));
  }
  assert.deepEqual(planSeries(["a", "b"], ["a", "b"]), { del: [], add: [] });
});

test("planSeries: reorders and duplicates need a rebuild", () => {
  assert.equal(planSeries(["a", "b"], ["b", "a"]), null);
  assert.equal(planSeries(["a", "a"], ["a"]), null);
  assert.equal(planSeries(["a"], ["b", "b"]), null);
});

test("planSeries: 10 random toggles of a 2-signal x 15-run selection stay in place", () => {
  const keys = (sigs: string[], hidden: Set<number>) => sigs.flatMap((s) => Array.from({ length: 15 }, (_, r) => r).filter((r) => !hidden.has(r)).map((r) => traceKey(s, r)));
  let sigs = ["V(out)"];
  const hidden = new Set<number>();
  let cur = keys(sigs, hidden);
  let seed = 7;
  const rnd = () => (seed = (seed * 1103515245 + 12345) % 2147483648) / 2147483648;
  for (let k = 0; k < 10; k++) {
    if (rnd() < 0.5) sigs = sigs.includes("V(in)") ? sigs.filter((s) => s !== "V(in)") : [...sigs, "V(in)"];
    else {
      const r = Math.floor(rnd() * 15);
      if (hidden.has(r)) hidden.delete(r);
      else hidden.add(r);
    }
    const next = keys(sigs, hidden);
    const plan = planSeries(cur, next);
    assert.ok(plan);
    cur = applyPlan(cur, next, plan);
    assert.deepEqual(cur, next);
  }
});

test("frameCoalescer: many schedules, one run per frame; flush runs a pending call", () => {
  const frames: (() => void)[] = [];
  let runs = 0;
  const c = frameCoalescer(() => runs++, (cb) => frames.push(cb), () => frames.pop());
  for (let i = 0; i < 10; i++) c.schedule();
  assert.equal(frames.length, 1);
  assert.equal(c.pending, true);
  frames.shift()!();
  assert.equal(runs, 1);
  assert.equal(c.pending, false);
  c.schedule();
  c.flush();
  assert.equal(runs, 2);
  assert.equal(frames.length, 0);
  c.flush(); // nothing pending: no run
  assert.equal(runs, 2);
});
