// Settings import validation (node --test).
import assert from "node:assert/strict";
import { test } from "node:test";
import { applyViewHint, localPrefs, mergeSettings, paneAcOf, restoredSettings } from "./settings.ts";

test("mergeSettings keeps valid fields and drops bad ones", () => {
  const d = { view: "plot", bodeRight: "phase", fftWindow: "hann", fftN: 0, fftRange: "visible", panes: [], measureOpen: false, measureRange: "visible" } as const;
  const dst = structuredClone(d) as unknown as Parameters<typeof mergeSettings>[0];
  mergeSettings(dst, { view: "fft", bodeRight: "bogus", fftWindow: "blackman", fftN: 1000, measureOpen: true, panes: [["V(out)", 3], "x", ["I(R1)"]], extra: 1 });
  assert.equal(dst.view, "fft");
  assert.equal(dst.bodeRight, "phase");
  assert.equal(dst.fftWindow, "blackman");
  assert.equal(dst.fftN, 0, "not a power of two");
  assert.equal(dst.measureOpen, true);
  assert.deepEqual(dst.panes, [["V(out)"], ["I(R1)"]]);
  mergeSettings(dst, { fftN: 4096 });
  assert.equal(dst.fftN, 4096);
  mergeSettings(dst, null);
});

test("paneAc: per-pane AC display, dB by default, bad values become dB", () => {
  const dst = { view: "plot", bodeRight: "phase", fftWindow: "hann", fftN: 0, fftRange: "visible", panes: [], measureOpen: false, measureRange: "visible" } as Parameters<typeof mergeSettings>[0];
  assert.equal(paneAcOf(dst, 0), "db");
  mergeSettings(dst, { paneAc: ["phase", "bogus", "both", 3] });
  assert.deepEqual(dst.paneAc, ["phase", "db", "both", "db"]);
  assert.equal(paneAcOf(dst, 0), "phase");
  assert.equal(paneAcOf(dst, 2), "both");
  assert.equal(paneAcOf(dst, 9), "db");
  mergeSettings(dst, { paneAc: "both" }); // not an array: ignored
  assert.equal(dst.paneAc?.length, 4);
});

// The user's saved value that opened every reload in the Analyze (settle) table
const STALE = {"format":"fastspice-plot-settings","version":1,"viewer":{"view":"analyze","bodeRight":"phase","fftWindow":"hann","fftN":0,"fftRange":"hint","panes":[],"measureOpen":false,"measureRange":"visible","fftUnit":"dbu","fftLimits":"cispr32b","fftRx":true,"fftT":[0.0005,0.0015],"fftLisn":["V(lisn_l)","V(lisn_n)"],"analyzeKind":"settle","analyzeRange":"all","analyzeVals":{}},"plot":{"grid":false,"logY":false}};
const DEFAULTS = { view: "plot", bodeRight: "phase", fftWindow: "hann", fftN: 0, fftRange: "visible", panes: [], measureOpen: false, measureRange: "visible" } as unknown as Parameters<typeof mergeSettings>[0];

test("a stored Analyze view and an example's FFT fields do not survive a reload (migration)", () => {
  const s = restoredSettings(DEFAULTS, structuredClone(STALE));
  assert.equal(s.view, "plot");
  assert.equal(s.fftRange, "visible");
  for (const k of ["fftT", "fftLisn", "fftLimits", "fftRx"] as const) assert.equal(s[k], undefined, k);
  assert.equal(s.fftUnit, "dbu", "a user preference stays");
  assert.equal(s.fftWindow, "hann");
  assert.equal(restoredSettings(DEFAULTS, { format: "other", viewer: { view: "fft" } }).view, "plot");
  assert.equal(restoredSettings(DEFAULTS, null).view, "plot");
  // the default example (no view hint) then gets the Plot view
  assert.equal(applyViewHint(s, null), false, "nothing left to change");
  assert.equal(s.view, "plot");
});

test("localStorage keeps preferences only: no view mode, no example-hint fields", () => {
  const p = localPrefs(STALE.viewer) ?? {};
  for (const k of ["view", "fftT", "fftLisn", "fftLimits", "fftRx", "fftRange"]) assert.ok(!(k in p), k);
  assert.equal(p.fftUnit, "dbu");
  assert.equal(p.analyzeKind, "settle");
  assert.equal(localPrefs({ fftRange: "all" })?.fftRange, "all", "a user's own range choice stays");
  assert.equal(localPrefs(null), undefined);
});

test("loading an example sets its hinted view, else the Plot view, and clears earlier hint fields", () => {
  const s = structuredClone(DEFAULTS);
  s.view = "analyze";
  assert.equal(applyViewHint(s, null), true);
  assert.equal(s.view, "plot");
  applyViewHint(s, { mode: "fft", unit: "dBuV", limits: "cispr32b", receiver: true, x: [0.5e-3, 1.5e-3], lisn: ["V(lisn_l)", "V(lisn_n)"] });
  assert.equal(s.view, "fft");
  assert.deepEqual([s.fftRange, s.fftT, s.fftLimits, s.fftRx, s.fftUnit], ["hint", [0.5e-3, 1.5e-3], "cispr32b", true, "dbu"]);
  applyViewHint(s, { mode: "xy", x: "V(x)", y: ["V(z)"] });
  assert.equal(s.view, "xy");
  assert.deepEqual(s.xy, { x: "V(x)", y: ["V(z)"], equal: true });
  assert.deepEqual([s.fftRange, s.fftT, s.fftLisn, s.fftLimits, s.fftRx], ["visible", undefined, undefined, undefined, undefined]);
  s.view = "panes";
  applyViewHint(s, null);
  assert.equal(s.view, "plot");
});
