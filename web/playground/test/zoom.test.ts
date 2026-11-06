import assert from "node:assert/strict";
import { test } from "node:test";
import { clampRange, clampView, exactXRange, extent, GestureClock, MIN_SPAN, padRange, pinchAxes, pinchView, scaleAround } from "../src/zoom.ts";

const near = (a: [number, number], b: [number, number], tol = 1e-12) =>
  assert.ok(Math.abs(a[0] - b[0]) <= tol * Math.max(1, Math.abs(b[0])) && Math.abs(a[1] - b[1]) <= tol * Math.max(1, Math.abs(b[1])), `${a} vs ${b}`);

test("linear: zoom-out past the bounds gives exactly the bounds", () => {
  assert.deepEqual(clampRange(-5, 20, 0, 10), [0, 10]);
  assert.deepEqual(clampRange(-1e30, 1e30, 0, 1e-3), [0, 1e-3]);
});

test("linear: a range inside stays, a range past one edge is shifted back with its span", () => {
  assert.deepEqual(clampRange(2, 4, 0, 10), [2, 4]);
  assert.deepEqual(clampRange(8, 12, 0, 10), [6, 10]);
  assert.deepEqual(clampRange(-3, 1, 0, 10), [0, 4]);
  assert.deepEqual(clampRange(4, 2, 0, 10), [2, 4]); // reversed input
});

test("linear: zoom-in floor keeps MIN_SPAN of the full span", () => {
  const [a, b] = clampRange(5, 5, 0, 10);
  near([b - a, 0], [10 * MIN_SPAN, 0], 1e-6);
  assert.ok(a < 5 && b > 5);
});

test("log: bounds and shifts in decades", () => {
  assert.deepEqual(clampRange(0.1, 1e9, 1, 1e6, true), [1, 1e6]);
  near(clampRange(1e5, 1e7, 1, 1e6, true), [1e4, 1e6]); // two decades, shifted down
  near(clampRange(0.01, 1, 1, 1e6, true), [1, 100]);
  // a non-positive bound falls back to linear
  assert.deepEqual(clampRange(-5, 20, 0, 10, true), [0, 10]);
});

test("degenerate bounds and non-finite input", () => {
  assert.deepEqual(clampRange(1, 2, 3, 3), [1, 2]);
  assert.deepEqual(clampRange(NaN, 2, 0, 10), [0, 10]);
});

test("clampView: x and each y scale; unknown scales stay", () => {
  const r = clampView({ x: [-1, 20], y: { y0: [-100, 100], y9: [1, 2] } }, { x: [0, 10], y: { y0: [-1, 1] } });
  assert.deepEqual(r, { x: [0, 10], y: { y0: [-1, 1], y9: [1, 2] } });
});

test("extent and padRange", () => {
  assert.deepEqual(extent([3, null, -1, NaN, 2]), [-1, 3]);
  assert.deepEqual(extent([0, -1, 5, 2], true), [2, 5]);
  assert.equal(extent([null, NaN]), null);
  assert.deepEqual(padRange(0, 10), [-0.5, 10.5]);
  assert.deepEqual(padRange(2, 2), [1.9, 2.1]);
  near(padRange(1, 100, 0.5, true), [0.1, 1000]);
});

test("scaleAround: the pointer value keeps its place, linear and in decades", () => {
  near(scaleAround(0, 10, 2, 0.5), [1, 6]);
  near(scaleAround(0, 10, NaN, 0.5), [2.5, 7.5]); // no pointer: the centre
  near(scaleAround(1, 1e4, 100, 0.5, true), [10, 1000]);
  // the pointer's fraction of the span is unchanged (log: in decades)
  const [a, b] = scaleAround(1, 1e4, 10, 0.25, true);
  near([Math.log10(10 / a) / Math.log10(b / a), 0], [1 / 4, 0]);
  near(scaleAround(-1, 10, 2, 0.5, true), [0.5, 6]); // log needs positive values: linear
  assert.deepEqual(scaleAround(0, 10, 2, NaN), [0, 10]);
  assert.deepEqual(scaleAround(0, 10, 2, 0), [0, 10]);
});

test("pinchView: one factor on x and every y scale, each around its pointer value", () => {
  const v = { x: [0, 10] as [number, number], y: { y0: [0, 4] as [number, number], y1: [-10, 10] as [number, number] } };
  const at = { x: 5, y: { y0: 1, y1: 0 } };
  const r = pinchView(v, 0.5, at, "xy");
  near(r.x, [2.5, 7.5]);
  near(r.y.y0, [0.5, 2.5]);
  near(r.y.y1, [-5, 5]);
  const rx = pinchView(v, 0.5, at, "x");
  near(rx.x, [2.5, 7.5]);
  assert.deepEqual(rx.y, v.y);
  const ry = pinchView(v, 2, at, "y");
  assert.deepEqual(ry.x, v.x);
  near(ry.y.y0, [-1, 7]);
  // log x and log y (in decades); zoom-out is limited by clampView afterwards
  const lv = { x: [10, 1e5] as [number, number], y: { y0: [1e-3, 1] as [number, number] } };
  const lr = pinchView(lv, 0.5, { x: 1000, y: { y0: 0.01 } }, "xy", true, () => true);
  near(lr.x, [100, 1e4]);
  near(lr.y.y0, [10 ** -2.5, 10 ** -1]);
  const out = clampView(pinchView(v, 4, at, "xy"), { x: [0, 10], y: { y0: [0, 4], y1: [-10, 10] } });
  assert.deepEqual(out, { x: [0, 10], y: { y0: [0, 4], y1: [-10, 10] } });
});

test("pinchAxes: Alt/Option = x only, Shift = y only, else both", () => {
  assert.equal(pinchAxes({}), "xy");
  assert.equal(pinchAxes({ altKey: true }), "x");
  assert.equal(pinchAxes({ shiftKey: true }), "y");
});

test("GestureClock: one undo step per gesture, a pause starts the next", () => {
  const c = new GestureClock(300);
  assert.deepEqual([0, 16, 32, 300, 650, 660].map((t) => c.start(t)), [true, false, false, false, true, false]);
});

// x range = the data extent exactly (FFT/Bode fit left an empty band at the right on log x)
test("exactXRange keeps the data extent (log and linear)", () => {
  // FFT bins 1 kHz .. 512 kHz: uPlot's log default rounded the right end up to 1 MHz
  assert.deepEqual(exactXRange(1e3, 512e3, true), [1e3, 512e3]);
  assert.deepEqual(exactXRange(1.5, 1.2e6, true), [1.5, 1.2e6]);
  assert.deepEqual(exactXRange(0, 5e-3, false), [0, 5e-3]);
  assert.deepEqual(exactXRange(-2, 3), [-2, 3]);
  // one point: a decade (log) or +-10 % (linear) around it
  assert.deepEqual(exactXRange(1e3, 1e3, true), [100, 1e4]);
  assert.deepEqual(exactXRange(10, 10), [9, 11]);
  assert.deepEqual(exactXRange(0, 0), [-1, 1]);
  // no finite data
  assert.deepEqual(exactXRange(null, null, true), [null, null]);
  assert.deepEqual(exactXRange(NaN, 1), [null, null]);
  assert.deepEqual(exactXRange(1, Infinity, true), [null, null]);
});
