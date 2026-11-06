// per-pane view types, options and the pane commands (node --test, type stripping; no DOM).
import assert from "node:assert/strict";
import { test } from "node:test";
import type { RawPlot } from "fastspice";
import { addPane, applyPaneCommand, ensurePanes, PANE_TYPES, paneSettings, paneTypeOf, removePane, setPaneType, viewIdOf } from "./panespec.ts";
import { mergeSettings } from "./settings.ts";
import type { ViewSettings } from "./views";

const base = (): ViewSettings => ({ view: "panes", bodeRight: "phase", fftWindow: "hann", fftN: 0, fftRange: "visible", panes: [], measureOpen: false, measureRange: "visible" });
const tran = { points: 10, complex: false, variables: [{ name: "time", type: "time" }] } as unknown as RawPlot;
const ac = { points: 10, complex: true, imag: new Float64Array(10), variables: [{ name: "frequency", type: "frequency" }] } as unknown as RawPlot;

test("menu types per plot kind; a stored type the plot cannot show falls back to the waveform", () => {
  const ids = (p: RawPlot) => PANE_TYPES.filter((t) => t.ok(p)).map((t) => t.id);
  assert.deepEqual(ids(tran), ["wave", "fft", "emc", "stft", "edge", "xy"]);
  assert.deepEqual(ids(ac), ["wave", "bode", "nyquist", "cartesian"]);
  const s = base();
  s.panes = [["V(a)"], ["V(b)"]];
  setPaneType(s, 1, "fft");
  assert.equal(paneTypeOf(s, 1, tran), "fft");
  assert.equal(paneTypeOf(s, 1, ac), "wave");
  assert.equal(paneTypeOf(s, 0, tran), "wave");
  s.paneViews![0] = "bogus";
  assert.equal(paneTypeOf(s, 0, tran), "wave");
  assert.equal(viewIdOf("emc"), "fft");
});

test("EMC type turns on the receiver and limits; FFT turns the receiver off; pane settings layer", () => {
  const s = base();
  s.panes = [["V(a)"]];
  setPaneType(s, 0, "emc");
  assert.deepEqual(s.paneOpts![0], { fftUnit: "dbu", fftRx: true, fftLimits: "cispr32b" });
  setPaneType(s, 0, "fft");
  assert.equal(s.paneOpts![0].fftRx, false);
  const ps = paneSettings({ ...s, xy: { x: "V(a)", y: ["V(b)"], equal: true } }, s.paneOpts![0], 0, "fft");
  assert.equal(ps.view, "pane0:fft");
  assert.equal(ps.xy, undefined);
  assert.equal(ps.fftUnit, "dbu");
});

test("add / remove keep types and options aligned with the pane list", () => {
  const s = base();
  s.panes = [["V(a)"]];
  const pi = addPane(s, ["V(b)"], "fft", { fftWindow: "rect" });
  assert.equal(pi, 1);
  assert.deepEqual(s.paneViews, ["wave", "fft"]);
  assert.equal(s.paneOpts![1].fftWindow, "rect");
  removePane(s, 0);
  assert.deepEqual(s.panes, [["V(b)"]]);
  assert.deepEqual(s.paneViews, ["fft"]);
});

test("pane commands: start from the main traces, new pane or add to pane N, errors for missing panes", () => {
  const s = base();
  assert.equal(applyPaneCommand(s, ["V(in)", "V(out)"], { type: "fft", trace: "V(out)", pane: null, window: "blackman", n: 0, range: [1e-3, 2e-3] }), 1);
  assert.deepEqual(s.panes, [["V(in)", "V(out)"], ["V(out)"]]);
  assert.deepEqual(s.paneViews, ["wave", "fft"]);
  assert.deepEqual(s.paneOpts![1], { fftRx: false, fftWindow: "blackman", fftN: 0, fftT: [1e-3, 2e-3], fftRange: "hint" });
  // add to the FFT pane: type kept, trace added once
  assert.equal(applyPaneCommand(s, [], { type: "fft", trace: "V(in)", pane: 1, window: "hann" }), 1);
  assert.equal(applyPaneCommand(s, [], { type: "fft", trace: "V(in)", pane: 1, window: "hann" }), 1);
  assert.deepEqual(s.panes[1], ["V(out)", "V(in)"]);
  assert.equal(s.paneOpts![1].fftWindow, "hann");
  assert.equal(s.paneOpts![1].fftRange, "all");
  // a plot command into pane 1 leaves its type alone
  assert.equal(applyPaneCommand(s, [], { type: "wave", trace: "I(L1)", pane: 0 }), 0);
  assert.deepEqual(s.paneViews, ["wave", "fft"]);
  // emc into the waveform pane switches it
  applyPaneCommand(s, [], { type: "emc", trace: "V(lisn)", pane: 0 });
  assert.equal(s.paneViews![0], "emc");
  assert.equal(s.paneOpts![0].fftRx, true);
  assert.match(applyPaneCommand(s, [], { type: "wave", trace: "V(x)", pane: 5 }) as string, /are 2 panes/);
});

test("ensurePanes resets a layout without traces; the layout survives a settings round trip", () => {
  const s = base();
  s.panes = [[], []];
  s.paneViews = ["fft", "xy"];
  ensurePanes(s, ["V(a)"]);
  assert.deepEqual(s.panes, [["V(a)"]]);
  assert.deepEqual(s.paneViews, ["wave"]);
  addPane(s, ["V(a)"], "emc", { fftT: [0, 1e-3], fftRange: "hint" });
  const back = base();
  mergeSettings(back, JSON.parse(JSON.stringify(s)));
  assert.deepEqual(back.panes, s.panes);
  assert.deepEqual(back.paneViews, s.paneViews);
  assert.deepEqual(back.paneOpts, s.paneOpts);
});
