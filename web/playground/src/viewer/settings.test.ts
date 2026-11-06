// Settings import validation (node --test).
import assert from "node:assert/strict";
import { test } from "node:test";
import { mergeSettings, paneAcOf } from "./settings.ts";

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
