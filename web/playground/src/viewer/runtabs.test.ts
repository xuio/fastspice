// run tab model (runstate.ts).
import assert from "node:assert/strict";
import { test } from "node:test";
import { activeRunTab, runKeyHash, type RunTabMemo, selectRunTab, type StepState, tabAt, tabKeyMove, tabPos } from "./runstate.ts";

const st = (hidden: number[] = []): StepState => ({ hidden: new Set(hidden), highlight: null });

test("activeRunTab: one shown run of several is its tab, anything else is All", () => {
  assert.equal(activeRunTab(new Set(), 3), "all");
  assert.equal(activeRunTab(new Set([0, 2]), 3), 1);
  assert.equal(activeRunTab(new Set([1]), 3), "all"); // custom selection lives under All
  assert.equal(activeRunTab(new Set([0, 1, 2]), 3), "all"); // none shown
  assert.equal(activeRunTab(new Set(), 1), "all"); // no tabs for a plain plot
});

test("selectRunTab: a run tab shows only it; All restores the selection it replaced", () => {
  const s = st([2]);
  const m: RunTabMemo = {};
  selectRunTab(s, 4, 1, m);
  assert.deepEqual([...s.hidden].sort(), [0, 2, 3]);
  assert.equal(s.newHidden, true);
  assert.deepEqual(m.multi, [2]);
  // tab to tab keeps the remembered multi-run selection
  selectRunTab(s, 4, 3, m);
  assert.deepEqual([...s.hidden].sort(), [0, 1, 2]);
  assert.deepEqual(m.multi, [2]);
  selectRunTab(s, 4, "all", m);
  assert.deepEqual([...s.hidden], [2]);
  assert.equal(s.newHidden, true);
  // All again (already active): every run
  selectRunTab(s, 4, "all", m);
  assert.equal(s.hidden.size, 0);
  assert.equal(s.newHidden, false);
});

test("selectRunTab: bad tabs are ignored; a remembered 'none' selection gives every run", () => {
  const s = st();
  const m: RunTabMemo = { multi: [0, 1, 2] };
  selectRunTab(s, 3, 7, m);
  selectRunTab(s, 3, -1, m);
  selectRunTab(s, 3, 1.5, m);
  assert.equal(s.hidden.size, 0);
  selectRunTab(s, 3, 0, m);
  m.multi = [0, 1, 2];
  selectRunTab(s, 3, "all", m);
  assert.equal(s.hidden.size, 0);
});

test("tabKeyMove / tabPos / tabAt: arrows wrap, Home/End, other keys null", () => {
  assert.equal(tabKeyMove("ArrowRight", 3, 4), 0);
  assert.equal(tabKeyMove("ArrowLeft", 0, 4), 3);
  assert.equal(tabKeyMove("Home", 2, 4), 0);
  assert.equal(tabKeyMove("End", 0, 4), 3);
  assert.equal(tabKeyMove("a", 0, 4), null);
  assert.equal(tabKeyMove("ArrowRight", 0, 0), null);
  assert.equal(tabPos("all"), 0);
  assert.equal(tabPos(2), 3);
  assert.equal(tabAt(0), "all");
  assert.equal(tabAt(3), 2);
});

test("runKeyHash: stable, short, different decks differ", () => {
  assert.equal(runKeyHash("abc"), runKeyHash("abc"));
  assert.notEqual(runKeyHash("abc"), runKeyHash("abd"));
  assert.equal(runKeyHash(null), runKeyHash(""));
  assert.ok(runKeyHash("x".repeat(100000)).length < 20);
});
