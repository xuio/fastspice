import assert from "node:assert/strict";
import { test } from "node:test";
import { chartHeight, type FitTarget, fitPasses } from "../src/fit.ts";

/** A uPlot stand-in: the root is title + wrap (= canvas box) + a legend whose height depends on the width. */
function fake(width: number, height: number, legend: (w: number) => number, title = 0): FitTarget & { w: number; h: number } {
  const t = {
    w: width,
    h: height,
    width: () => t.w,
    height: () => t.h,
    wrapHeight: () => t.h,
    rootHeight: () => title + t.h + legend(t.w),
    setSize: (W: number, H: number) => {
      t.w = W;
      t.h = H;
    },
  };
  return t;
}

test("chartHeight subtracts what the root holds outside the wrap, floored at minH", () => {
  assert.equal(chartHeight(362, 224, 194, 120), 332);
  assert.equal(chartHeight(150, 224, 194, 120), 120);
  // a root smaller than the wrap (stale measurement) never adds height
  assert.equal(chartHeight(362, 100, 194, 120), 362);
});

test("1024x768 case: a 362 px host and a 30 px legend give a 332 px canvas, root fills the host", () => {
  const t = fake(600, 194, () => 30);
  fitPasses(t, 900, 362, 120);
  assert.equal(t.h, 332);
  assert.equal(t.rootHeight(), 362);
});

test("1000x700 case: the 320 px floor host with a 30 px legend never overflows", () => {
  const t = fake(900, 332, () => 30);
  fitPasses(t, 880, 314, 120);
  assert.equal(t.h, 284);
  assert.ok(t.rootHeight() <= 314, `root ${t.rootHeight()} overflows 314`);
});

test("legend re-wrapping at the new width settles within the passes", () => {
  const t = fake(1200, 300, (w) => (w < 700 ? 60 : 30), 20);
  fitPasses(t, 600, 400, 100);
  assert.equal(t.w, 600);
  assert.equal(t.rootHeight(), 400);
  // already fitted: no further resize
  assert.equal(fitPasses(t, 600, 400, 100), 0);
});
