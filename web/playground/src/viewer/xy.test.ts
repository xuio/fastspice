// XY view: unit tests for the pure parts (node --test, type stripping; no DOM).
import assert from "node:assert/strict";
import { test } from "node:test";
import { applyHint, equalAspect, paddedExtent, pickXy } from "./xy.ts";
import { mergeSettings, sanitizeXy } from "./settings.ts";

const NAMES = ["V(c1)", "V(c2)", "I(L1)"];

test("pickXy keeps a saved choice whose X exists, case-insensitively, in the raw's spelling", () => {
  assert.deepEqual(pickXy(NAMES, [], { x: "v(C1)", y: ["v(c2)", "V(nope)"], equal: true }), { x: "V(c1)", y: ["V(c2)"] });
});

test("pickXy drops Y = X and falls back when nothing saved remains", () => {
  assert.deepEqual(pickXy(NAMES, ["I(L1)", "V(c2)"], { x: "V(c1)", y: ["V(c1)"], equal: true }), { x: "I(L1)", y: ["V(c2)"] });
  assert.deepEqual(pickXy(NAMES, [], { x: "V(gone)", y: ["V(c2)"], equal: true }), { x: "V(c1)", y: ["V(c2)"] });
});

test("pickXy default: first selected = X, other selected = Y; one selected takes the next name", () => {
  assert.deepEqual(pickXy(NAMES, ["V(c2)", "V(c1)", "I(L1)"]), { x: "V(c2)", y: ["V(c1)", "I(L1)"] });
  assert.deepEqual(pickXy(NAMES, ["I(L1)"]), { x: "I(L1)", y: ["V(c1)"] });
  assert.equal(pickXy(["V(a)"], ["V(a)"]), null);
});

test("applyHint sets X/Y and keeps the equal-aspect choice (default on)", () => {
  assert.deepEqual(applyHint(undefined, { mode: "xy", x: "V(x)", y: ["V(z)"] }), { x: "V(x)", y: ["V(z)"], equal: true });
  assert.equal(applyHint({ x: "a", y: ["b"], equal: false }, { mode: "xy", x: "V(x)", y: ["V(z)"] }).equal, false);
});

test("equalAspect: same units per pixel on both axes, both ranges inside, centres kept", () => {
  const r = equalAspect([0, 10], [-1, 1], 500, 250);
  const ux = (r.x[1] - r.x[0]) / 500, uy = (r.y[1] - r.y[0]) / 250;
  assert.ok(Math.abs(ux - uy) < 1e-12);
  assert.deepEqual(r.x, [0, 10]);
  assert.ok(r.y[0] <= -1 && r.y[1] >= 1 && Math.abs(r.y[0] + r.y[1]) < 1e-12);
  const t = equalAspect([-1, 1], [0, 100], 400, 400);
  assert.deepEqual(t.x, [-50, 50]);
  assert.deepEqual(t.y, [0, 100]);
  // degenerate input is returned unchanged
  assert.deepEqual(equalAspect([0, 1], [0, 1], 0, 100), { x: [0, 1], y: [0, 1] });
});

test("paddedExtent skips non-finite values and pads a flat line", () => {
  assert.deepEqual(paddedExtent([[0, NaN, 10], [5, Infinity]], 0.1), [-1, 11]);
  assert.deepEqual(paddedExtent([[2, 2]], 0.5), [1, 3]);
  assert.equal(paddedExtent([[NaN]]), null);
});

test("saved XY settings are sanitized", () => {
  assert.deepEqual(sanitizeXy({ x: "V(a)", y: ["V(b)", 3, ""], equal: false }), { x: "V(a)", y: ["V(b)"], equal: false });
  assert.equal(sanitizeXy({ x: "", y: [] }), undefined);
  assert.equal(sanitizeXy({ x: "V(a)", y: "V(b)" }), undefined);
  const s = { view: "plot", bodeRight: "phase", fftWindow: "hann", fftN: 0, fftRange: "visible", panes: [], measureOpen: false, measureRange: "visible" } as Parameters<typeof mergeSettings>[0];
  mergeSettings(s, { view: "xy", xy: { x: "V(a)", y: ["V(b)"] } });
  assert.deepEqual(s.xy, { x: "V(a)", y: ["V(b)"], equal: true });
});
