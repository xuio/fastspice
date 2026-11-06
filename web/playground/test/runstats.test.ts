import assert from "node:assert/strict";
import { test } from "node:test";
import { busyShare, compactRate, frameDelayShare, mib, runRates, windowRates } from "../src/runstats.ts";

test("windowRates: sim time and rows per wall second over the window", () => {
  const r = windowRates({ t: 1000, x: 1e-3, rows: 100, steps: 1 }, { t: 1500, x: 2e-3, rows: 600, steps: 1 });
  assert.ok(Math.abs((r.simPerSec ?? NaN) - 2e-3) < 1e-15);
  assert.equal(r.rowsPerSec, 1000);
});

test("windowRates: no sim rate across a .step restart, without a time axis, or for dt <= 0", () => {
  assert.equal(windowRates({ t: 0, x: 5, rows: 10, steps: 1 }, { t: 500, x: 1, rows: 20, steps: 2 }).simPerSec, null);
  assert.equal(windowRates({ t: 0, x: null, rows: 10, steps: 1 }, { t: 500, x: null, rows: 20, steps: 1 }).simPerSec, null);
  assert.deepEqual(windowRates({ t: 500, x: 1, rows: 10, steps: 1 }, { t: 500, x: 2, rows: 20, steps: 1 }), { simPerSec: null, rowsPerSec: null });
});

test("runRates: whole-run averages; multi-step runs give no sim rate", () => {
  assert.deepEqual(runRates({ t: 2000, x: 4e-3, rows: 8000, steps: 1 }, 2000), { simPerSec: 2e-3, rowsPerSec: 4000 });
  assert.equal(runRates({ t: 2000, x: 4e-3, rows: 8000, steps: 3 }, 2000).simPerSec, null);
  assert.deepEqual(runRates({ t: 0, x: 1, rows: 1, steps: 1 }, 0), { simPerSec: null, rowsPerSec: null });
});

test("busyShare merges overlapping long tasks and clips to the window", () => {
  // window [1000, 2000]: [900,+200] -> 100, [1500,+100] and [1550,+100] -> 150
  assert.equal(busyShare([[900, 200], [1500, 100], [1550, 100]], 2000, 1000), 0.25);
  assert.equal(busyShare([[0, 5000]], 2000, 1000), 1);
  assert.equal(busyShare([], 2000, 1000), 0);
});

test("frameDelayShare counts time beyond one frame as busy", () => {
  assert.equal(frameDelayShare([10, 10], 10), 0);
  assert.equal(frameDelayShare([10, 30], 10), 0.5);
  assert.equal(frameDelayShare([], 16), 0);
});

test("formatting", () => {
  assert.equal(mib(1048576 * 12.25), "12.3 MiB");
  assert.equal(compactRate(950), "950");
  assert.equal(compactRate(12345), "12.3k");
  assert.equal(compactRate(4.567e6), "4.57M");
});
