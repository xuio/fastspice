import assert from "node:assert/strict";
import { test } from "node:test";
import { bracket, complexAt, deltas, nearestIndex, nearestPoint, polar, snap, snapNearest, stepIndex, stepSample, wrapDeg } from "../src/cursor.ts";

const close = (a: number, b: number, tol = 1e-12) => assert.ok(Math.abs(a - b) <= tol * Math.max(1, Math.abs(b)), `${a} != ${b}`);

test("nearestPoint: nearest sample in screen space on a curve whose x turns back", () => {
  // a loop: x goes 0 -> 2 -> 0 while y rises (Nyquist-like)
  const xs = [0, 1, 2, 1, 0];
  const ys = [0, 0.5, 1, 1.5, 2];
  const id = (v: number) => v;
  assert.equal(nearestPoint(xs, ys, id, id, 1, 0.4), 1);
  assert.equal(nearestPoint(xs, ys, id, id, 1, 1.6), 3); // same x as index 1, the y decides
  assert.equal(nearestPoint(xs, ys, id, id, 5, 1), 2);
  // screen space, not data space: y stretched 100x makes y distance dominate
  const sy = (v: number) => -100 * v;
  assert.equal(nearestPoint(xs, ys, id, sy, 0, -150), 3);
  // non-finite samples (or px) are skipped; empty -> -1
  assert.equal(nearestPoint([NaN, 3], [0, 0], id, id, 0, 0), 1);
  assert.equal(nearestPoint([], [], id, id, 0, 0), -1);
  assert.equal(nearestPoint([1], [Infinity], id, id, 0, 0), -1);
});

test("nearestIndex (ratio distance on positive x), stepIndex, polar", () => {
  const f = [1, 10, 100, 1000];
  assert.equal(nearestIndex(f, 10), 1);
  assert.equal(nearestIndex(f, 40), 2); // log distance: 40 is nearer 100 than 10
  assert.equal(nearestIndex(f, 1e6), 3);
  assert.equal(nearestIndex([3, -1, 0], -0.4), 2); // signed values: linear distance
  assert.equal(nearestIndex([NaN], 1), -1);
  assert.equal(stepIndex(0, -1, 4), 0);
  assert.equal(stepIndex(2, 1, 4), 3);
  assert.equal(stepIndex(3, 1, 4), 3);
  assert.equal(stepIndex(0, 1, 0), -1);
  const p = polar(0, -1);
  close(p.db, 0);
  close(p.deg, -90);
  close(polar(10, 0).db, 20);
});

test("bracket: last sample <= x, clamped", () => {
  const xs = [0, 1, 2, 3];
  assert.equal(bracket(xs, -1), 0);
  assert.equal(bracket(xs, 0), 0);
  assert.equal(bracket(xs, 1.5), 1);
  assert.equal(bracket(xs, 3), 3);
  assert.equal(bracket(xs, 9), 3);
  assert.equal(bracket([], 1), -1);
});

test("snapNearest: single lines have nothing between them, missing ones are passed over", () => {
  const xs = [0, 1e6, 2e6, 3e6], ys = [1, 5, null, 7];
  assert.deepEqual(snapNearest(xs, ys, 1.4e6), { x: 1e6, y: 5 });
  assert.deepEqual(snapNearest(xs, ys, 2.1e6), { x: 3e6, y: 7 });
  assert.deepEqual(snapNearest(xs, ys, 9e6), { x: 3e6, y: 7 });
  assert.equal(snapNearest(xs, [null, NaN, null, null], 1e6), null);
  assert.equal(snapNearest(xs, ys, NaN), null);
});

test("snap: linear interpolation, clamped to the trace", () => {
  const xs = [0, 1, 2], ys = [0, 10, 30];
  assert.deepEqual(snap(xs, ys, 0.5), { x: 0.5, y: 5 });
  assert.deepEqual(snap(xs, ys, 1.5), { x: 1.5, y: 20 });
  assert.deepEqual(snap(xs, ys, -3), { x: 0, y: 0 });
  assert.deepEqual(snap(xs, ys, 7), { x: 2, y: 30 });
  assert.deepEqual(snap(xs, ys, 1), { x: 1, y: 10 });
  assert.equal(snap([], [], 1), null);
  assert.equal(snap(xs, ys, NaN), null);
});

test("snap: log-x interpolates in log10 x", () => {
  const xs = [10, 1000], ys = [0, 2];
  close(snap(xs, ys, 100, true)!.y, 1); // decade midpoint
  close(snap(xs, ys, 100, false)!.y, (2 * 90) / 990);
  // a non-positive x falls back to linear
  close(snap([0, 10], [0, 1], 5, true)!.y, 0.5);
});

test("snap: skips null samples (.step gaps)", () => {
  const xs = [0, 1, 2, 3, 4], ys = [null, 0, null, 20, null];
  assert.deepEqual(snap(xs, ys, 2), { x: 2, y: 10 });
  assert.deepEqual(snap(xs, ys, 0), { x: 1, y: 0 });
  assert.deepEqual(snap(xs, ys, 4), { x: 3, y: 20 });
  assert.equal(snap(xs, [null, null, null, null, null], 2), null);
});

test("stepSample: one-sample nudge", () => {
  const xs = [0, 1, 2, 3], ys = [5, 6, 7, 8];
  assert.equal(stepSample(xs, ys, 1, 1), 2);
  assert.equal(stepSample(xs, ys, 1, -1), 0);
  assert.equal(stepSample(xs, ys, 1.4, 1), 2);
  assert.equal(stepSample(xs, ys, 1.4, -1), 1);
  assert.equal(stepSample(xs, ys, 3, 1), null);
  assert.equal(stepSample(xs, ys, 0, -1), null);
  assert.equal(stepSample(xs, ys, -5, 1), 0);
  assert.equal(stepSample(xs, ys, 9, -1), 3);
  // a cursor a rounding error off a sample still counts as on it
  assert.equal(stepSample([0, 0.1, 0.2], [1, 2, 3], 0.1 + 1e-17, 1), 0.2);
  // nulls are skipped
  assert.equal(stepSample([0, 1, 2, 3], [1, null, null, 4], 0, 1), 3);
  assert.equal(stepSample([0, 1, 2, 3], [1, null, null, 4], 3, -1), 0);
});

test("deltas: dx, dy, slope, 1/dx on time axes only", () => {
  const d = deltas({ x: 1e-3, y: 1 }, { x: 3e-3, y: 5 }, true);
  close(d.dx, 2e-3);
  close(d.dy, 4);
  close(d.slope!, 2000);
  close(d.freq!, 500);
  assert.equal(deltas({ x: 1, y: 1 }, { x: 3, y: 5 }, false).freq, null);
  const z = deltas({ x: 1, y: 1 }, { x: 1, y: 2 }, true);
  assert.equal(z.slope, null);
  assert.equal(z.freq, null);
  // 1/dx is a positive frequency also when cursor 2 is left of cursor 1
  close(deltas({ x: 2, y: 0 }, { x: 1, y: 0 }, true).freq!, 1);
});

test("complexAt: dB and phase; wrapDeg", () => {
  const xs = [1, 10], re = [0, 0], im = [1, 1];
  const v = complexAt(xs, re, im, 3, true)!;
  close(v.db, 0);
  close(v.deg, 90);
  close(complexAt([1], [10], [0], 1)!.db, 20);
  close(wrapDeg(270), -90);
  close(wrapDeg(-190), 170);
  close(wrapDeg(180), 180);
  close(wrapDeg(-180), 180);
});
