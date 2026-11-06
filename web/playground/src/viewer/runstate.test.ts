// the .step run selection survives live redraws, the final result and re-runs; legend
// rows of charts without an x row (node --test, type stripping; no DOM).
import assert from "node:assert/strict";
import { test } from "node:test";
import { legendRow, measColumns, shownRuns, type StepState, updateRuns } from "./runstate.ts";

const fresh = (): StepState => ({ hidden: new Set(), highlight: null });

test("updateRuns: a selection survives new RawPlots of the same simulation (live frames, final, re-run)", () => {
  const st = fresh();
  assert.equal(updateRuns(st, "deck A", 1), true); // first live frame: reset to the new deck
  updateRuns(st, "deck A", 2);
  // the user picks "Only #2" while the run streams
  st.hidden = new Set([0]);
  st.newHidden = true;
  // more live frames (each a new RawPlot): the choice stays, run 3 arrives hidden
  assert.equal(updateRuns(st, "deck A", 2), false);
  assert.equal(updateRuns(st, "deck A", 3), false);
  assert.deepEqual(shownRuns(st, 3), [1]);
  // the final .raw (3 runs) and a re-run of the same deck streaming from run 1 again
  updateRuns(st, "deck A", 3);
  updateRuns(st, "deck A", 1);
  updateRuns(st, "deck A", 3);
  assert.deepEqual(shownRuns(st, 3), [1]);
});

test("updateRuns: new runs are shown unless the user picked 'only' runs; another deck resets", () => {
  const st = fresh();
  updateRuns(st, "A", 2);
  st.hidden.add(0); // a checkbox: hide run 1 only
  updateRuns(st, "A", 4);
  assert.deepEqual(shownRuns(st, 4), [1, 2, 3]);
  st.highlight = 3;
  assert.equal(updateRuns(st, "B", 2), true);
  assert.deepEqual(shownRuns(st, 2), [0, 1]);
  assert.equal(st.highlight, null);
  assert.equal(st.newHidden, false);
});

test("updateRuns: the old behaviour (reset per RawPlot) is gone: same key never clears", () => {
  const st = fresh();
  updateRuns(st, "A", 3);
  st.hidden = new Set([0, 2]);
  for (let i = 0; i < 50; i++) updateRuns(st, "A", 3);
  assert.deepEqual([...st.hidden].sort(), [0, 2]);
});

test("shownRuns ignores hidden indices beyond the current run count", () => {
  const st = fresh();
  st.hidden = new Set([1, 5, 7]);
  assert.deepEqual(shownRuns(st, 3), [0, 2]);
});

test("measColumns: shown runs only; all when every run is hidden or the result is unstepped", () => {
  assert.deepEqual(measColumns(4, new Set([0, 2])), [1, 3]);
  assert.deepEqual(measColumns(3, new Set([0, 1, 2])), [0, 1, 2]);
  assert.deepEqual(measColumns(1, new Set([0])), [0]);
  assert.deepEqual(measColumns(0, new Set()), []);
});

test("legendRow: x row present (live legend) or left out (mode 2 / legend.live false)", () => {
  // 4 series incl. x; 4 rows: series i is row i
  assert.equal(legendRow(4, 4, 1), 1);
  assert.equal(legendRow(4, 4, 3), 3);
  // 4 series incl. x; 3 rows (no x row): series i is row i - 1
  assert.equal(legendRow(4, 3, 1), 0);
  assert.equal(legendRow(4, 3, 3), 2);
});
