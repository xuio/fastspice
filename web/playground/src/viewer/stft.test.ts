// Short-time FFT core (fft.ts stftPlan / stft / cellBins / maxPool) and the
// spectrogram pane options (node --test, no DOM).
import assert from "node:assert/strict";
import { test } from "node:test";
import { dbuOfPeak } from "./emc.ts";
import { cellBins, centredStart, frameStart, maxPool, stft, stftPlan } from "./fft.ts";
import { mergeSettings, pickPaneOpts } from "./settings.ts";
import { addPane, applyPaneCommand, paneSettings, paneTypeOf, PANE_TYPES } from "./panespec.ts";
import { parseCommand } from "./command.ts";
import type { RawPlot } from "fastspice";
import type { ViewSettings } from "./views";

const db = (a: number) => 20 * Math.log10(a);
const peakBin = (mag: Float32Array, off: number, bins: number) => {
  let k = 1;
  for (let i = 1; i < bins; i++) if (mag[off + i] > mag[off + k]) k = i;
  return k;
};
const even = (n: number, t1: number) => Float64Array.from({ length: n }, (_, i) => (i * t1) / (n - 1));

test("frequency step: peak bin at f1 before t0 and at f2 after (within one bin)", () => {
  const n = 200001;
  const t1 = 10e-3;
  const x = even(n, t1);
  const f1 = 20e3;
  const f2 = 80e3;
  const t0 = 5e-3;
  // phase-continuous switch from f1 to f2 at t0
  const y = Float64Array.from(x, (t) => Math.sin(2 * Math.PI * (t < t0 ? f1 * t : f1 * t0 + f2 * (t - t0))));
  const pl = stftPlan(0, t1, n, { len: 0, overlap: 0.75, maxFrames: 2000 })!;
  const r = stft(x, y, pl, "hann");
  let before = 0;
  let after = 0;
  for (let f = 0; f < pl.frames; f++) {
    const s = frameStart(pl, f);
    const k = peakBin(r.mag, f * r.bins, r.bins);
    if (s + pl.len < t0) {
      assert.ok(Math.abs(k * r.df - f1) <= r.df, `frame ${f}: ${k * r.df} Hz vs ${f1}`);
      before++;
    } else if (s > t0) {
      assert.ok(Math.abs(k * r.df - f2) <= r.df, `frame ${f}: ${k * r.df} Hz vs ${f2}`);
      after++;
    }
  }
  assert.ok(before > 10 && after > 10, `${before} / ${after} frames`);
});

test("pure sine on a bin: amplitude within 0.1 dB (Hann, dB); 1 V peak = 116.99 dBuV", () => {
  const n = 100001;
  const t1 = 1e-3;
  const x = even(n, t1);
  const pl = stftPlan(0, t1, n, { len: 0, overlap: 0.5, maxFrames: 1000 })!;
  const df = 1 / pl.len;
  const f0 = 37 * df; // bin centre: no scalloping
  const y = Float64Array.from(x, (t) => 0.5 * Math.sin(2 * Math.PI * f0 * t + 0.3));
  const r = stft(x, y, pl, "hann");
  for (let f = 0; f < pl.frames; f++) {
    const k = peakBin(r.mag, f * r.bins, r.bins);
    assert.equal(k, 37);
    assert.ok(Math.abs(db(r.mag[f * r.bins + k]) - db(0.5)) < 0.1, `frame ${f}: ${db(r.mag[f * r.bins + k])} dB`);
  }
  assert.ok(Math.abs(dbuOfPeak(1) - 116.99) < 0.005, `${dbuOfPeak(1)}`);
  const y1 = Float64Array.from(x, (t) => Math.sin(2 * Math.PI * f0 * t));
  const r1 = stft(x, y1, pl, "hann");
  assert.ok(Math.abs(dbuOfPeak(r1.mag[37]) - 116.99) < 0.1);
});

test("frame / hop arithmetic, last partial frame shifted to end at t1, frame cap", () => {
  // 1001 samples over 1 s: dt = 1 ms; len 64 ms -> nwin = 64; hop 16 (75 %)
  const pl = stftPlan(0, 1, 1001, { len: 0.064, overlap: 0.75, maxFrames: 10000 })!;
  assert.equal(pl.nwin, 64);
  assert.ok(Math.abs(pl.dt - 1e-3) < 1e-15 && Math.abs(pl.hop - 0.016) < 1e-12);
  // room = 0.936 s = 58.5 hops: 59 frames on the grid + 1 shifted to the end
  assert.equal(pl.frames, 60);
  assert.ok(pl.lastShift);
  assert.ok(Math.abs(frameStart(pl, 58) - 58 * 0.016) < 1e-12);
  assert.ok(Math.abs(frameStart(pl, 59) + pl.len - 1) < 1e-12);
  // exact fit: no extra frame
  const ex = stftPlan(0, 1.024, 1025, { len: 0.064, overlap: 0.5, maxFrames: 10000 })!;
  assert.equal(ex.frames, 31);
  assert.ok(!ex.lastShift);
  // overlap 0 / 87.5 %
  assert.equal(stftPlan(0, 1.024, 1025, { len: 0.064, overlap: 0, maxFrames: 1e4 })!.frames, 16);
  assert.equal(stftPlan(0, 1.024, 1025, { len: 0.064, overlap: 0.875, maxFrames: 1e4 })!.frames, 121);
  // capped to 20 frames: hop raised, first at t0, last ends at t1
  const cp = stftPlan(0, 1, 1001, { len: 0.064, overlap: 0.875, maxFrames: 20 })!;
  assert.ok(cp.capped && cp.frames === 20);
  assert.ok(Math.abs(frameStart(cp, 19) + cp.len - 1) < 1e-12);
  // automatic length: about 1/50 of the range, a power of two in samples
  const au = stftPlan(0, 1, 100001, { len: 0, overlap: 0.75, maxFrames: 1e4 })!;
  assert.equal(au.nwin, 2048);
  assert.ok(au.len > 1 / 100 && au.len < 1 / 25);
});

test("non-uniform time steps: the peak stays on the sine's bin", () => {
  // random steps (deterministic LCG), 1 .. 3 us
  let s = 12345;
  const rnd = () => ((s = (s * 1103515245 + 12345) & 0x7fffffff) / 0x7fffffff);
  const xs: number[] = [0];
  while (xs[xs.length - 1] < 20e-3) xs.push(xs[xs.length - 1] + (1 + 2 * rnd()) * 1e-6);
  const x = Float64Array.from(xs);
  const pl = stftPlan(0, x[x.length - 1], x.length, { len: 1e-3, overlap: 0.75, maxFrames: 1000 })!;
  const f0 = 10 / pl.len; // bin 10 (>= 33 samples per period: linear interpolation loses < 0.05 dB)
  const y = Float64Array.from(x, (t) => Math.sin(2 * Math.PI * f0 * t));
  const r = stft(x, y, pl, "hann");
  for (let f = 0; f < pl.frames; f++) {
    assert.equal(peakBin(r.mag, f * r.bins, r.bins), 10);
    assert.ok(Math.abs(db(r.mag[f * r.bins + 10])) < 0.1, `frame ${f}: ${db(r.mag[f * r.bins + 10])} dB`);
  }
});

test("fewer samples than one window: one frame of the whole range", () => {
  const x = Float64Array.from([0, 1e-3, 2e-3, 3e-3, 4e-3]);
  const y = Float64Array.from([0, 1, 0, -1, 0]);
  // given length longer than the range
  const pl = stftPlan(0, 4e-3, 5, { len: 1, overlap: 0.75, maxFrames: 100 })!;
  assert.ok(pl.shrunk);
  assert.equal(pl.frames, 1);
  assert.equal(pl.nwin, 16);
  assert.ok(Math.abs(pl.len - 4e-3) < 1e-15);
  const r = stft(x, y, pl, "hann");
  assert.equal(r.mag.length, 9);
  assert.ok(r.mag.every(Number.isFinite));
  // automatic length with 5 samples: 16 points over the range, still one frame
  const au = stftPlan(0, 4e-3, 5, { len: 0, overlap: 0.75, maxFrames: 100 })!;
  assert.equal(au.frames, 1);
  assert.ok(au.shrunk);
  // empty / bad range
  assert.equal(stftPlan(1, 1, 5, { len: 0, overlap: 0, maxFrames: 10 }), null);
  // centred window clamps to the data
  assert.equal(centredStart(0, 2, 0, 10), 0);
  assert.equal(centredStart(5, 2, 0, 10), 4);
  assert.equal(centredStart(10, 2, 0, 10), 8);
});

test("cellBins / maxPool: decimation keeps the peak, sparse cells take the nearest bin", () => {
  const bins = 100;
  const src = new Float32Array(bins).fill(1);
  src[37] = 50;
  // 10 cells of 10 bins each
  const sp = cellBins(10, bins, (c) => c * 10 - 0.5);
  const out = new Float32Array(10);
  maxPool(src, 0, sp, out);
  assert.equal(out[3], 50);
  assert.equal(out[2], 1);
  // 1000 cells over 100 bins: each cell takes its nearest bin, none empty
  const fine = cellBins(1000, bins, (c) => c / 10 - 0.5);
  const o2 = new Float32Array(1000);
  maxPool(src, 0, fine, o2);
  assert.ok(o2.every((v) => v === 1 || v === 50));
  assert.equal(o2.filter((v) => v === 50).length, 10);
  // cells beyond the last bin are empty
  const off = cellBins(4, bins, (c) => 98 + c);
  assert.deepEqual([...off.lo], [98, 99, -1, -1]);
});

const plotTime = { variables: [{ name: "time", type: "time" }], complex: false, points: 10 } as unknown as RawPlot;
const plotAc = { variables: [{ name: "frequency", type: "frequency" }], complex: true, imag: new Float64Array(1), points: 10 } as unknown as RawPlot;

test("spectrogram pane type: transient only, options persist (settings round trip), command", () => {
  const def = PANE_TYPES.find((t) => t.id === "stft")!;
  assert.ok(def.ok(plotTime) && !def.ok(plotAc));
  const set: ViewSettings = { view: "panes", bodeRight: "phase", fftWindow: "hann", fftN: 0, fftRange: "visible", panes: [["V(a)"]], measureOpen: false, measureRange: "visible" };
  const pi = addPane(set, ["V(sw)", "I(L1)"], "stft", { stftLen: 2e-6, stftOverlap: 0.875, stftDr: 100, stftFmin: 1e3, stftFmax: 0, stftLinF: true, stftAtCursor: true, fftWindow: "blackman", fftUnit: "dbu" });
  assert.equal(paneTypeOf(set, pi, plotTime), "stft");
  assert.equal(paneTypeOf(set, pi, plotAc), "wave");
  // JSON round trip through the stored-settings merge (localStorage / settings file)
  const back = {} as ViewSettings;
  mergeSettings(back, JSON.parse(JSON.stringify(set)));
  assert.deepEqual(back.paneViews, ["wave", "stft"]);
  assert.deepEqual(back.paneOpts![pi], { fftWindow: "blackman", fftUnit: "dbu", stftLen: 2e-6, stftOverlap: 0.875, stftDr: 100, stftFmin: 1e3, stftFmax: 0, stftLinF: true, stftAtCursor: true });
  // bad values are dropped
  const bad = {} as ViewSettings;
  mergeSettings(bad, { paneViews: ["stft"], paneOpts: [{ stftLen: -1, stftOverlap: 0.3, stftDr: 7, stftFmin: "x", stftLinF: 1, stftAtCursor: "yes" }] });
  assert.deepEqual(bad.paneOpts, [{}]);
  // the pane's settings carry the options; pickPaneOpts keeps them
  const own = paneSettings(set, set.paneOpts![pi], pi, "stft");
  assert.equal(own.stftOverlap, 0.875);
  assert.equal(pickPaneOpts(own).stftDr, 100);
  // the stft pane command: new pane with its options, or traces added to pane N
  const s2: ViewSettings = { ...set, panes: [["V(a)"]], paneViews: undefined, paneOpts: undefined };
  const p2 = applyPaneCommand(s2, ["V(a)"], { type: "stft", trace: "V(sw)", pane: null, window: "rect", stft: { len: 1e-5, overlap: 0.5 } });
  assert.equal(p2, 1);
  assert.equal(s2.paneViews![1], "stft");
  assert.equal(s2.paneOpts![1].stftWindow, "rect");
  assert.equal(s2.paneOpts![1].stftPreset, "custom");
  assert.equal(s2.paneOpts![1].stftLen, 1e-5);
  assert.equal(s2.paneOpts![1].stftOverlap, 0.5);
  assert.equal(applyPaneCommand(s2, ["V(a)"], { type: "stft", trace: "I(L1)", pane: 1 }), 1);
  assert.deepEqual(s2.panes[1], ["V(sw)", "I(L1)"]);
});

test("stft command: traces, options, errors", () => {
  const r = parseCommand("stft V(sw) I(L1) window=blackman len=20u overlap=87.5 pane=2");
  assert.ok(r.ok && r.cmd.kind === "stft");
  if (r.ok && r.cmd.kind === "stft") {
    assert.deepEqual(r.cmd.traces, ["V(sw)", "I(L1)"]);
    assert.equal(r.cmd.window, "blackman");
    assert.equal(r.cmd.len, 20 * 1e-6);
    assert.equal(r.cmd.overlap, 0.875);
    assert.equal(r.cmd.pane, 1);
  }
  const a = parseCommand("stft V(x) len=auto");
  assert.ok(a.ok && a.cmd.kind === "stft" && a.cmd.len === 0 && a.cmd.window === undefined && a.cmd.pane === null);
  assert.equal(parseCommand("stft").ok, false);
  assert.equal(parseCommand("stft V(x) overlap=30").ok, false);
  assert.equal(parseCommand("stft V(x) len=abc").ok, false);
  assert.equal(parseCommand("stft V(x) n=1024").ok, false);
});

test("logSplits: decade ticks, 2/5 fill on short spans, thinned to the room", async () => {
  const { logSplits } = await import("./fft.ts");
  assert.deepEqual(logSplits(3.09e3, 50e6, 400), [1e4, 1e5, 1e6, 1e7]);
  assert.deepEqual(logSplits(3.09e3, 50e6, 40), [1e4, 1e6]);
  assert.deepEqual(logSplits(1.5e3, 30e3, 400), [2e3, 5e3, 1e4, 2e4]);
  assert.deepEqual(logSplits(0, 10, 400), []);
});
