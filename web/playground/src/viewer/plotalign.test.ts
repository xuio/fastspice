// Shared plot-area edges of the panes (node --test, no DOM).
import assert from "node:assert/strict";
import { test } from "node:test";
import { alignPads, MIN_SHARED_WIDTH } from "./plotalign.ts";

test("alignPads: moves every plot area to the innermost left and right edges", () => {
  // wave pane: left axis 60, right axis 60; spectrogram: left axis 70, colour bar 64 + 12 px right
  const pads = alignPads([
    { left: 60, right: 940, padL: 0, padR: 0 },
    { left: 70, right: 924, padL: 0, padR: 0 },
  ]);
  assert.deepEqual(pads, [
    { padL: 10, padR: 16 },
    { padL: 0, padR: 0 },
  ]);
});

test("alignPads: takes the applied padding out first, so repeated calls are stable", () => {
  const first = alignPads([
    { left: 60, right: 1000, padL: 0, padR: 0 },
    { left: 70, right: 980, padL: 0, padR: 0 },
  ]);
  // after applying: both plots at 70..980
  const again = alignPads([
    { left: 70, right: 980, padL: first[0].padL, padR: first[0].padR },
    { left: 70, right: 980, padL: first[1].padL, padR: first[1].padR },
  ]);
  assert.deepEqual(again, first);
  // the first pane's right axis went away (natural right edge 1050): the padding follows
  const shrunk = alignPads([
    { left: 70, right: 1030, padL: 10, padR: 20 },
    { left: 70, right: 980, padL: 0, padR: 0 },
  ]);
  assert.deepEqual(shrunk, [
    { padL: 10, padR: 70 },
    { padL: 0, padR: 0 },
  ]);
});

test("alignPads: two equal waveform panes need no padding; a single pane is left alone", () => {
  const eq = { left: 60, right: 900, padL: 0, padR: 0 };
  assert.deepEqual(alignPads([eq, eq]), [
    { padL: 0, padR: 0 },
    { padL: 0, padR: 0 },
  ]);
  assert.deepEqual(alignPads([{ left: 60, right: 900, padL: 5, padR: 5 }]), [{ padL: 0, padR: 0 }]);
  assert.deepEqual(alignPads([]), []);
});

test("alignPads: gives up (no padding) when the shared width would be too small", () => {
  const pads = alignPads([
    { left: 0, right: 100, padL: 0, padR: 0 },
    { left: 100 - MIN_SHARED_WIDTH / 2, right: 400, padL: 0, padR: 0 },
  ]);
  assert.deepEqual(pads, [
    { padL: 0, padR: 0 },
    { padL: 0, padR: 0 },
  ]);
});
