import assert from "node:assert/strict";
import { test } from "node:test";
import {
  centreWindow,
  centreY,
  decimate,
  dragEdge,
  dragEdgeBy,
  dragYEdgeBy,
  fromFrac,
  hitRect,
  hitWindow,
  panWindow,
  panY,
  toFrac,
  windowPx,
  windowRect,
  yToPx,
} from "../src/overview.ts";

test("y mapping: bounds span the full strip height, low values at the bottom, log y in log space", () => {
  assert.equal(yToPx(0, [0, 10], 100, false), 100);
  assert.equal(yToPx(10, [0, 10], 100, false), 0);
  assert.equal(yToPx(2.5, [0, 10], 100, false), 75);
  near([yToPx(10, [1, 1000], 90, true)], [60]); // one decade of three
  // not zoomed in y: the rectangle spans the full height
  const full = windowRect({ x: [0, 1], y: [-1, 1] }, { x: [0, 1], y: [-1, 1] }, 200, 50, false, false);
  near([...full.x, ...full.y], [0, 200, 0, 50]);
  // zoomed into the upper half of y and the middle of x
  const r = windowRect({ x: [0.25, 0.75], y: [0, 1] }, { x: [0, 1], y: [-1, 1] }, 200, 50, false, false);
  near([...r.x, ...r.y], [50, 150, 0, 25]);
  // log y: 10..100 of 1..1000 is the middle third
  const l = windowRect({ x: [0, 1], y: [10, 100] }, { x: [0, 1], y: [1, 1000] }, 100, 90, false, true);
  near([...l.y], [30, 60]);
  // no y bounds (no y scale): the full height; out of bounds: clamped to the strip
  near([...windowRect({ x: [0, 1], y: null }, { x: [0, 1], y: null }, 10, 40, false, false).y], [0, 40]);
  near([...windowRect({ x: [0, 1], y: [-5, 5] }, { x: [0, 1], y: [0, 1] }, 10, 40, false, false).y], [0, 40]);
});

test("hitRect: x edges, y edges, inside, outside; edges count only along their extent", () => {
  const r = { x: [50, 150] as [number, number], y: [10, 40] as [number, number] };
  assert.equal(hitRect(52, 25, r), "edge0");
  assert.equal(hitRect(147, 25, r), "edge1");
  assert.equal(hitRect(100, 12, r), "top");
  assert.equal(hitRect(100, 43, r), "bottom");
  assert.equal(hitRect(100, 25, r), "inside");
  assert.equal(hitRect(10, 25, r), "outside");
  assert.equal(hitRect(51, 90, r), "outside"); // below the left edge's extent
  assert.equal(hitRect(100, 60, r), "outside");
  // corner: the nearer edge wins
  assert.equal(hitRect(51, 13, r), "edge0");
  assert.equal(hitRect(53, 11, r), "top");
  // a window spanning the full height: the top edge is still grabbable at the strip edge
  assert.equal(hitRect(100, 1, { x: [50, 150], y: [0, 50] }), "top");
});

test("y gestures: pan (down = lower values), centre, edge drags; all clamped to the bounds", () => {
  near(panY([0, 2], [0, 10], 10, 100, false), [0, 2]); // already at the bottom: stays
  near(panY([4, 6], [0, 10], 10, 100, false), [3, 5]);
  near(panY([4, 6], [0, 10], -10, 100, false), [5, 7]);
  near(panY([4, 6], [0, 10], -1000, 100, false), [8, 10]);
  near(centreY([0, 2], [0, 10], 50, 100, false), [4, 6]);
  near(centreY([0, 2], [0, 10], 0, 100, false), [8, 10]);
  near(dragYEdgeBy([4, 6], [0, 10], "top", -20, 100, false), [4, 8]);
  near(dragYEdgeBy([4, 6], [0, 10], "bottom", 20, 100, false), [2, 6]);
  near(dragYEdgeBy([4, 6], [0, 10], "top", 100, 100, false), [4, 4.4]); // min 4 px span
  near(dragYEdgeBy([10, 100], [1, 1000], "top", -30, 90, true), [10, 1000]);
  near(dragEdgeBy([2, 4], [0, 10], 1, 50, 500, false), [2, 5]);
});

const near = (a: number[], b: number[], tol = 1e-9) =>
  assert.ok(a.length === b.length && a.every((v, i) => Math.abs(v - b[i]) <= tol * Math.max(1, Math.abs(b[i]))), `${a} vs ${b}`);

test("decimate: min/max per column, empty columns NaN, outside and invalid samples skipped", () => {
  const xs = [0, 0.1, 0.2, 0.6, 0.9, 1.0, 2.0, 0.5];
  const ys = [1, -2, 3, 5, 7, 8, 99, null];
  const { min, max } = decimate(xs, ys, [0, 1], 4, false);
  // columns [0,.25) [.25,.5) [.5,.75) [.75,1]; x = 1.0 falls into the last column, 2.0 is outside
  near([...min.slice(0, 1)], [-2]);
  near([...max.slice(0, 1)], [3]);
  assert.ok(Number.isNaN(min[1]) && Number.isNaN(max[1]));
  near([min[2], max[2]], [5, 5]);
  near([min[3], max[3]], [7, 8]);
});

test("decimate: log x bins by decade; x <= 0 skipped", () => {
  const { min, max } = decimate([1, 5, 10, 50, 100, 0, -1], [1, 2, 3, 4, 5, 9, 9], [1, 100], 2, true);
  near([min[0], max[0]], [1, 2]);
  near([min[1], max[1]], [3, 5]);
});

test("decimate: many samples per column keep the extremes (spikes survive)", () => {
  const n = 100000;
  const xs = Float64Array.from({ length: n }, (_, i) => i / (n - 1));
  const ys = Float64Array.from({ length: n }, (_, i) => (i === 54321 ? 10 : Math.sin(i / 100)));
  const { max } = decimate(xs, ys, [0, 1], 200, false);
  assert.equal(Math.max(...max), 10);
});

test("frac mapping round-trips (linear and log)", () => {
  assert.equal(toFrac(5, [0, 10], false), 0.5);
  assert.ok(Math.abs(toFrac(10, [1, 100], true) - 0.5) < 1e-15);
  assert.ok(Math.abs(fromFrac(0.5, [1, 100], true) - 10) < 1e-12);
});

test("windowPx: view to strip pixels, clamped to the strip", () => {
  near(windowPx([2, 4], [0, 10], 500, false), [100, 200]);
  near(windowPx([-5, 20], [0, 10], 500, false), [0, 500]);
});

test("panWindow keeps the span and stays inside the bounds", () => {
  near(panWindow([2, 4], [0, 10], 50, 500, false), [3, 5]);
  near(panWindow([2, 4], [0, 10], 1000, 500, false), [8, 10]);
  near(panWindow([2, 4], [0, 10], -1000, 500, false), [0, 2]);
  // log x: the span in decades is kept
  const r = panWindow([10, 100], [1, 1e4], 100, 400, true);
  near([Math.log10(r[1]) - Math.log10(r[0])], [1]);
});

test("centreWindow centres the same span at the click, clamped at the ends", () => {
  near(centreWindow([2, 4], [0, 10], 400, 500, false), [7, 9]);
  near(centreWindow([2, 4], [0, 10], 490, 500, false), [8, 10]);
});

test("dragEdge zooms by moving one edge, never past the other or the bounds", () => {
  near(dragEdge([2, 4], [0, 10], 0, 50, 500, false), [1, 4]);
  near(dragEdge([2, 4], [0, 10], 1, 400, 500, false), [2, 8]);
  near(dragEdge([2, 4], [0, 10], 0, 450, 500, false, 5), [3.9, 4]);
  near(dragEdge([2, 4], [0, 10], 1, 900, 500, false), [2, 10]);
});

test("hitWindow classifies a pointer-down", () => {
  assert.equal(hitWindow(102, [100, 200]), "edge0");
  assert.equal(hitWindow(197, [100, 200]), "edge1");
  assert.equal(hitWindow(150, [100, 200]), "inside");
  assert.equal(hitWindow(20, [100, 200]), "outside");
  // a very narrow window: the nearer edge wins
  assert.equal(hitWindow(103, [100, 104]), "edge1");
});
