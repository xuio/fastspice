import assert from "node:assert/strict";
import { test } from "node:test";
import { clampSize, dragPair, keyStep, parseShares, parseSize } from "../src/split.ts";

test("clampSize keeps both minimums; min wins when the space is too small", () => {
  assert.equal(clampSize(500, 240, 900), 500);
  assert.equal(clampSize(100, 240, 900), 240);
  assert.equal(clampSize(1000, 240, 900), 900);
  assert.equal(clampSize(500, 240, 100), 240);
});

test("parseSize accepts positive finite px only", () => {
  assert.equal(parseSize("480"), 480);
  assert.equal(parseSize("480.5"), 480.5);
  for (const bad of [null, "", " ", "abc", "-5", "0", "NaN", "Infinity", "1e9"]) assert.equal(parseSize(bad), null, String(bad));
});

test("parseShares: n positive numbers, normalised; anything else null", () => {
  assert.deepEqual(parseShares("[1,3]", 2), [0.25, 0.75]);
  assert.equal(parseShares("[1,3]", 3), null);
  assert.equal(parseShares("[1,-3]", 2), null);
  assert.equal(parseShares("[1,\"a\"]", 2), null);
  assert.equal(parseShares("{", 2), null);
  assert.equal(parseShares(null, 2), null);
});

test("dragPair keeps the sum and the minimum", () => {
  assert.deepEqual(dragPair(200, 200, 50, 120), [250, 150]);
  assert.deepEqual(dragPair(200, 200, 500, 120), [280, 120]);
  assert.deepEqual(dragPair(200, 200, -500, 120), [120, 280]);
  assert.deepEqual(dragPair(100, 100, 30, 120), [100, 100]);
});

test("keyStep maps arrows by bar orientation", () => {
  assert.equal(keyStep("ArrowRight", false, false), 16);
  assert.equal(keyStep("ArrowLeft", true, false), -64);
  assert.equal(keyStep("ArrowDown", false, true), 16);
  assert.equal(keyStep("ArrowRight", false, true), null);
  assert.equal(keyStep("Enter", false, false), null);
});
