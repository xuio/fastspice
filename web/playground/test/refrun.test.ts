import assert from "node:assert/strict";
import { test } from "node:test";
import { refLabel, refMismatch, refStroke, resample } from "../src/refrun.ts";

const plot = (o: { x?: string; type?: string; complex?: boolean; steps?: number; points?: number }) =>
  ({
    variables: [{ name: o.x ?? "time", type: o.type ?? "time" }, { name: "V(out)", type: "voltage" }],
    complex: o.complex ?? false,
    steps: Array.from({ length: o.steps ?? 1 }, () => ({ start: 0, end: 1 })),
    points: o.points ?? 10,
  }) as never;

test("refMismatch: same x axis, both real or complex, no .step, has points", () => {
  assert.equal(refMismatch(plot({}), plot({})), null);
  assert.equal(refMismatch(plot({ x: "TIME" }), plot({})), null); // case-insensitive name
  assert.match(refMismatch(plot({ x: "frequency", type: "frequency", complex: true }), plot({}))!, /x axis is time.*frequency/);
  assert.match(refMismatch(plot({ complex: true }), plot({}))!, /complex/);
  assert.match(refMismatch(plot({ steps: 3 }), plot({}))!, /\.step/);
  assert.match(refMismatch(plot({}), plot({ steps: 2 }))!, /\.step/);
  assert.match(refMismatch(plot({}), plot({ points: 0 }))!, /no points/);
});

test("resample: linear between samples, null outside the pinned range, later sample at a breakpoint", () => {
  const x = [0, 1, 2, 2, 4];
  const y = [0, 10, 20, -20, 0];
  assert.deepEqual(resample(x, y, 5, [-1, 0, 0.5, 1, 1.5, 2, 3, 4, 5]), [null, 0, 5, 10, 15, -20, -10, 0, null]);
  // only the first n points count (a growing live run's columns)
  assert.deepEqual(resample(x, y, 2, [0.25, 1, 1.5]), [2.5, 10, null]);
  assert.deepEqual(resample(x, y, 0, [0, 1]), [null, null]);
  // a denser and a sparser current grid over the same pinned data
  const xr = Float64Array.from({ length: 101 }, (_, i) => i / 100);
  const yr = xr.map((t) => 3 * t + 1);
  const xs = Float64Array.from({ length: 7 }, (_, i) => i / 6);
  resample(xr, yr, 101, xs).forEach((v, i) => assert.ok(Math.abs((v as number) - (3 * xs[i] + 1)) < 1e-12));
});

test("ref series style: dimmed trace colour, label ref", () => {
  assert.equal(refStroke("#1f77b4"), "#1f77b480");
  assert.equal(refStroke("#abc"), "#aabbcc80");
  assert.equal(refStroke("rgb(1, 2, 3)"), "rgba(1, 2, 3, 0.5)");
  assert.equal(refStroke("red"), "red");
  assert.equal(refLabel("V(out)"), "V(out) ref");
});
