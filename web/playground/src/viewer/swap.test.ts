// the swap rules that keep the plot panel from blanking during a run (node --test).
import assert from "node:assert/strict";
import { test } from "node:test";
import { emcUpdate, isStale, keepPrevious } from "./swap.ts";

test("keepPrevious: only a data update during a run that would replace a chart with nothing", () => {
  const base = { live: true, dataUpdate: true, oldHasChart: true, newHasChart: false };
  assert.equal(keepPrevious(base), true); // e.g. FFT "Empty x range" while the next .step run starts
  assert.equal(keepPrevious({ ...base, newHasChart: true }), false); // new data: swap in place
  assert.equal(keepPrevious({ ...base, live: false }), false); // final result: always shown, even empty
  assert.equal(keepPrevious({ ...base, dataUpdate: false }), false); // user changed view/settings
  assert.equal(keepPrevious({ ...base, oldHasChart: false }), false); // nothing to keep
});

test("emcUpdate: last value; a streaming run never clears the table", () => {
  const t = { id: 1 };
  assert.equal(emcUpdate([], [], false), undefined);
  assert.equal(emcUpdate([], [null, t], true), t);
  assert.equal(emcUpdate([], [null, t], false), t);
  assert.equal(emcUpdate([], [t, null], false), null); // finished run without a table: tab goes
  assert.equal(emcUpdate([], [null], true), undefined); // streaming: keep the previous table
  assert.equal(emcUpdate([null], [], false), null); // view left: its cleanup clears the tab
});

test("emcUpdate: the old view's cleanup (run after the new render) never overrides its table", () => {
  const t = { id: 2 };
  // renderView: new render reports null (draw start) then the table, then the old cleanup null
  assert.equal(emcUpdate([null], [null, t], false), t); // final run: table shown (regression of c752e7742)
  assert.equal(emcUpdate([null], [null, t], true), t);
  assert.equal(emcUpdate([null], [null], true), undefined);
});

test("isStale: old result shown while running", () => {
  assert.equal(isStale(false, true, false, false), false);
  assert.equal(isStale(true, false, false, false), true); // plot view, no rows yet
  assert.equal(isStale(true, false, false, true), false); // plot view, streaming rows
  assert.equal(isStale(true, true, false, true), true); // view kept from before
  assert.equal(isStale(true, true, true, true), false); // view shows this run's data
});
