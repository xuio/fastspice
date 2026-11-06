// pane header state and run tab in the stored settings (settings.ts, panespec.ts).
import assert from "node:assert/strict";
import { test } from "node:test";
import { mergeSettings, sanitizePaneUi } from "./settings.ts";
import { addPane, ensurePanes, PANE_HEAD_PX, paneMaxOf, paneMinHeight, paneUiOf, removePane, setPaneUi } from "./panespec.ts";
import type { ViewSettings } from "./views.ts";

const base = (): ViewSettings => ({ view: "panes", bodeRight: "phase", fftWindow: "hann", fftN: 0, fftRange: "visible", panes: [], measureOpen: false, measureRange: "visible" });

test("sanitizePaneUi: only true flags survive, junk gives {}", () => {
  assert.deepEqual(sanitizePaneUi({ collapsed: true, settings: true, x: 1 }), { collapsed: true, settings: true });
  assert.deepEqual(sanitizePaneUi({ collapsed: "yes", settings: false }), {});
  assert.deepEqual(sanitizePaneUi(null), {});
  assert.deepEqual(sanitizePaneUi([true]), {});
});

test("mergeSettings: runTab, paneUi and paneMax are checked", () => {
  const s = base();
  mergeSettings(s, { runTab: { key: "3-abc", run: 1 }, paneUi: [{ collapsed: true }, 5, { settings: true }], paneMax: 2 });
  assert.deepEqual(s.runTab, { key: "3-abc", run: 1 });
  assert.deepEqual(s.paneUi, [{ collapsed: true }, {}, { settings: true }]);
  assert.equal(s.paneMax, 2);
  const bad = base();
  mergeSettings(bad, { runTab: { key: 7, run: 1 }, paneUi: "x", paneMax: -1 });
  mergeSettings(bad, { runTab: { key: "k", run: 1.5 }, paneMax: 99 });
  mergeSettings(bad, { runTab: { key: "k".repeat(100), run: 0 }, paneUi: Array(17).fill({}) });
  assert.equal(bad.runTab, undefined);
  assert.equal(bad.paneUi, undefined);
  assert.equal(bad.paneMax, undefined);
  // null clears (a shared view state without a run tab)
  mergeSettings(s, { runTab: null, paneMax: null });
  assert.equal(s.runTab, undefined);
  assert.equal(s.paneMax, undefined);
});

test("paneMinHeight: spectrograms grow per shown run (cap 4) and trace, collapsed = header", () => {
  const one = paneMinHeight("stft", { runs: 1, traces: 1 });
  const three = paneMinHeight("stft", { runs: 3, traces: 1 });
  assert.ok(three > 2.5 * (one - PANE_HEAD_PX - 30));
  assert.equal(paneMinHeight("stft", { runs: 9, traces: 1 }), paneMinHeight("stft", { runs: 4, traces: 1 }));
  assert.ok(paneMinHeight("stft", { runs: 1, traces: 2 }) > one);
  assert.equal(paneMinHeight("stft", { runs: 3, traces: 2, collapsed: true }), PANE_HEAD_PX);
  assert.ok(paneMinHeight("wave", { runs: 3, traces: 1, atCursor: true }) > paneMinHeight("wave", { runs: 3, traces: 1 }));
  assert.equal(paneMinHeight("wave", { runs: NaN, traces: 0 }), paneMinHeight("wave", { runs: 1, traces: 1 }));
});

test("pane UI follows the pane list: set, remove shifts, maximized pane index", () => {
  const s = base();
  ensurePanes(s, ["V(a)"]);
  addPane(s, ["V(b)"]);
  addPane(s, ["V(c)"]);
  setPaneUi(s, 2, { collapsed: true, settings: false });
  setPaneUi(s, 9, { collapsed: true }); // no such pane
  assert.deepEqual(s.paneUi, [{}, {}, { collapsed: true }]);
  assert.deepEqual(paneUiOf(s, 0), {});
  s.paneMax = 2;
  assert.equal(paneMaxOf(s), 2);
  removePane(s, 0);
  assert.deepEqual(s.paneUi, [{}, { collapsed: true }]);
  assert.equal(s.paneMax, 1);
  removePane(s, 1);
  assert.equal(s.paneMax, undefined);
  s.paneMax = 0;
  assert.equal(paneMaxOf(s), null); // one pane: nothing to maximize
});
