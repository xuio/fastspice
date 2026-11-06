// Spectrogram v2 numerics (windows, zero padding, pooling, above-floor emphasis,
// narrowband markers, validity masks, switching-period detection) and the persistence / `stft`
// command of the new options (node --test, no DOM).
import assert from "node:assert/strict";
import { test } from "node:test";
import { autoPreset, AUTO_EDGE_PERIODS, detectPeriod, floorAt, fRange, fResolved, maxStep, peakInterp, powerPool, stft, stftAnalyze, stftPlan, stftPlanFor, windowInfo, type StftWindowKind } from "./fft.ts";
import { mergeSettings } from "./settings.ts";
import { applyPaneCommand } from "./panespec.ts";
import { parseCommand } from "./command.ts";
import type { ViewSettings } from "./views";

const db = (a: number) => 20 * Math.log10(Math.max(a, 1e-30));
const even = (n: number, t1: number) => Float64Array.from({ length: n }, (_, i) => (i * t1) / (n - 1));
/** Deterministic uniform noise in [-1, 1). */
function lcg(seed: number): () => number {
  let s = seed >>> 0;
  return () => {
    s = (Math.imul(s, 1664525) + 1013904223) >>> 0;
    return s / 2 ** 31 - 1;
  };
}
/** Trapezoid 0 .. 1 of period T, rise/fall tr, high for duty x T (between the 50 % points). */
const trap = (t: number, T: number, tr: number, duty: number): number => {
  const u = ((t % T) + T) % T;
  const hi = duty * T;
  if (u < tr / 2) return 0.5 + u / tr;
  if (u < hi - tr / 2) return 1;
  if (u < hi + tr / 2) return 0.5 - (u - hi) / tr;
  if (u > T - tr / 2) return 0.5 - (T - u) / tr;
  return 0;
};

test("window numbers: ENBW, -3 dB width, highest sidelobe, scalloping", () => {
  const want: [StftWindowKind, number, number, number][] = [
    // kind, ENBW (bins), -3 dB width (bins), highest sidelobe (dB)
    ["bh4", 2.004, 1.9, -92.0],
    ["kaiser", 1.76, 1.67, -66.3],
    ["flattop", 3.77, 3.73, -93.0],
    ["hann", 1.5, 1.44, -31.5],
    ["blackman", 1.727, 1.64, -58.1],
    ["hamming", 1.363, 1.30, -42.7],
    ["rect", 1.0, 0.886, -13.26],
  ];
  for (const [k, enbw, bw3, side] of want) {
    const w = windowInfo(k);
    assert.ok(Math.abs(w.enbw - enbw) < 0.01, `${k} ENBW ${w.enbw}`);
    assert.ok(Math.abs(w.bw3 - bw3) < 0.02, `${k} bw3 ${w.bw3}`);
    assert.ok(Math.abs(w.sidelobe - side) < 0.5, `${k} sidelobe ${w.sidelobe}`);
    assert.ok(w.bw6 > w.bw3 && w.null1 > w.bw3 / 2, `${k} widths`);
  }
  assert.ok(windowInfo("flattop").scallop > -0.02, "flat-top: amplitude flat between bins");
  assert.ok(Math.abs(windowInfo("hann").scallop + 1.42) < 0.02 && Math.abs(windowInfo("rect").scallop + 3.92) < 0.02);
});

test("zero padding x4: interpolated peak within 0.05 bin of 1/length, amplitude within 0.1 dB", () => {
  const n = 4097;
  const t1 = 1e-3;
  const x = even(n, t1);
  const pl = stftPlan(0, t1, n, { len: t1 / 4, overlap: 0.5, maxFrames: 100 })!;
  assert.equal(pl.nwin, 1024);
  for (const kind of ["bh4", "kaiser", "hann", "blackman"] as StftWindowKind[]) {
    for (const frac of [0.0, 0.25, 0.37, 0.5]) {
      const fbin = 100 + frac; // bins of 1 / len
      const f = fbin / pl.len;
      const y = Float64Array.from(x, (t) => 0.5 * Math.sin(2 * Math.PI * f * t + 0.3));
      for (const pad of [1, 4]) {
        const r = stft(x, y, pl, kind, pad);
        const bins = r.bins;
        const d = Float64Array.from(r.mag.subarray(0, bins), db);
        let k = 1;
        for (let i = 1; i < bins - 1; i++) if (d[i] > d[k]) k = i;
        const p = peakInterp(d, 0, bins, k);
        const err = Math.abs(p.bin / pad - fbin);
        if (pad === 4) {
          assert.ok(err < 0.05, `${kind} pad 4 frac ${frac}: peak at ${p.bin / pad}, want ${fbin}`);
          assert.ok(Math.abs(p.level - db(0.5)) < 0.1, `${kind} pad 4 frac ${frac}: level ${p.level}`);
        } else assert.ok(err < 0.1, `${kind} pad 1 frac ${frac}: peak at ${p.bin}, want ${fbin}`);
        assert.ok(Math.abs(r.df * pad * pl.len - 1) < 1e-12);
      }
    }
  }
});

test("power-mean pooling preserves the total power; peak-hold would not", () => {
  const rnd = lcg(7);
  const bins = 1000;
  const src = Float32Array.from({ length: bins }, () => Math.abs(rnd()));
  // uneven cells, as a log axis makes them; one empty cell (-1)
  const edges = [0, 1, 3, 7, 20, 60, 150, 400, 999];
  const lo = Int32Array.from([...edges.slice(0, -1).map((e, i) => (i ? e + 1 : e)), -1]);
  const hi = Int32Array.from([...edges.slice(1), -1]);
  const out = new Float32Array(lo.length);
  powerPool(src, 0, { lo, hi }, out);
  let pin = 0;
  for (const v of src) pin += v * v;
  let pout = 0;
  for (let c = 0; c < out.length - 1; c++) pout += out[c] * out[c] * (hi[c] - lo[c] + 1);
  assert.ok(Math.abs(pout / pin - 1) < 1e-5, `power ratio ${pout / pin}`);
  assert.equal(out[out.length - 1], -Infinity);
  // a lone tone in a wide cell reads its power share (RBW-consistent), not its peak
  const tone = new Float32Array(100);
  tone[50] = 1;
  const o1 = new Float32Array(1);
  powerPool(tone, 0, { lo: Int32Array.of(0), hi: Int32Array.of(99) }, o1);
  assert.ok(Math.abs(db(o1[0]) + 20) < 1e-4, `one bin of 100: -20 dB, got ${db(o1[0])}`);
});

// 100 kHz trapezoid (rise 20 ns, 30 % duty, 1 V) sampled at 5 ns; edges-preset style window (period / 8)
const T = 10e-6;
const TR = 20e-9;
const N_TRAP = 40001; // 200 us = 20 periods
const T1 = 200e-6;

test("above floor: a tone 10 dB over the 1/f^2 trapezoid envelope stands out, the envelope reads near 0 dB", () => {
  const x = even(N_TRAP, T1);
  const pl = stftPlan(0, T1, N_TRAP, { len: T / 8, overlap: 0.875, maxFrames: 4000 })!;
  const base = Float64Array.from(x, (t) => trap(t, T, TR, 0.3));
  const a0 = stftAnalyze(x, base, pl, { kind: "bh4", show: "floor" });
  const { bins, df } = a0;
  // the frame centred on the rising edge at 10 us (+ small offset so the edge is inside)
  let fe = 0;
  for (let f = 0; f < pl.frames; f++) if (Math.abs(a0.centres[f] - 10e-6) < Math.abs(a0.centres[fe] - 10e-6)) fe = f;
  const ft = 7.3e6;
  const kt = Math.round(ft / df);
  const f0 = (kt + 0.0) * df; // on a bin
  // the local floor (the envelope) at the tone's bin in that frame (sine-peak dB), tone 10 dB above it
  const env = 10 ** (floorAt(a0.anchors, a0.floor, fe * a0.anchors.length, kt) / 20);
  const amp = env * 10 ** (10 / 20);
  const y = Float64Array.from(x, (t, i) => base[i] + amp * Math.sin(2 * Math.PI * f0 * t));
  const a = stftAnalyze(x, y, pl, { kind: "bh4", show: "floor" });
  const d = a.disp!;
  const above = db(d[fe * bins + kt]);
  assert.ok(above > 7 && above < 14, `tone above floor ${above.toFixed(2)} dB`);
  // the envelope (1/f, then 1/f^2 above 1/(pi tr)) is removed: median over 0.5 .. 40 MHz near 0 dB (the floor is the 30th percentile: about 2 dB under the median of a rippled envelope)
  const vals: number[] = [];
  for (let k = Math.ceil(0.5e6 / df); k < Math.min(bins, Math.floor(40e6 / df)); k++) if (Math.abs(k - kt) > 6) vals.push(db(d[fe * bins + k]));
  vals.sort((p, q) => p - q);
  const med = vals[vals.length >> 1];
  const p90 = vals[Math.floor(vals.length * 0.9)];
  assert.ok(med < 2.5, `envelope median above floor ${med.toFixed(2)} dB`);
  assert.ok(p90 < 6, `envelope 90th percentile above floor ${p90.toFixed(2)} dB`);
  // in Level, the tone is not what stands out: the envelope's low-frequency levels are higher
  const lvl = db(a.mag[fe * bins + kt]);
  assert.ok(lvl < db(a.mag[fe * bins + 1]) - 3, "level view: tone below the low-frequency envelope");
});

test("markers: a 2.2 MHz spur 15 dB above the floor under a trapezoid comb is found", () => {
  // comb 120 kHz (2.16 / 2.28 MHz harmonics around the spur; 2.2 MHz is no harmonic), 30 % duty,
  // rise 200 ns, sampled on the resample grid (1024 points per 16-period window: 130 ns, resolved
  // up to 3.84 MHz), white noise floor; harmonics preset (16 periods)
  const fsw = 120e3;
  const dt = 16 / fsw / 1024;
  const n = 6 * 1024 + 1;
  const t1 = (n - 1) * dt;
  const x = even(n, t1);
  const pl = stftPlan(0, t1, n, { len: 16 / fsw, overlap: 0.5, maxFrames: 100 })!;
  const info = windowInfo("bh4");
  const sigma = 1e-4; // noise rms (uniform: amplitude sigma * sqrt(3))
  // the noise level per bin (sine-peak scale): 2 sigma sqrt(ENBW / nwin)
  const floorAmp = 2 * sigma * Math.sqrt(info.enbw / pl.nwin);
  const spurAmp = floorAmp * 10 ** (15 / 20);
  const rnd = lcg(11);
  const y = Float64Array.from(x, (t) => trap(t, 1 / fsw, 200e-9, 0.3) + spurAmp * Math.sin(2 * Math.PI * 2.2e6 * t) + sigma * Math.sqrt(3) * rnd());
  const a = stftAnalyze(x, y, pl, { kind: "bh4", show: "floor", marks: 10, numFloor: false });
  const df = a.df;
  for (let f = 0; f < pl.frames; f++) {
    let hit = -1;
    for (let i = 0; i < a.marks.frame.length; i++) if (a.marks.frame[i] === f && Math.abs(a.marks.bin[i] * df - 2.2e6) < df) hit = i;
    assert.ok(hit >= 0, `frame ${f}: no marker at 2.2 MHz`);
    assert.ok(a.marks.above[hit] > 10 && a.marks.above[hit] < 22, `frame ${f}: spur ${a.marks.above[hit].toFixed(1)} dB above floor`);
    assert.ok(Math.abs(a.marks.bin[hit] * df - 2.2e6) < 0.5 * df, `interpolated frequency ${((a.marks.bin[hit] * df - 2.2e6) / df).toFixed(3)} bin off (noise)`);
    // the comb lines next to it are marked too, and nothing above the resolved 5 MHz
    for (const h of [18, 19]) assert.ok([...a.marks.bin].some((b, i) => a.marks.frame[i] === f && Math.abs(b * df - h * fsw) < df), `harmonic ${h}`);
  }
  for (let i = 0; i < a.marks.bin.length; i++) assert.ok(a.marks.bin[i] * df <= 0.5 / dt + df);
  // none inside the DC main lobe (below the window's first null)
  for (let i = 0; i < a.marks.bin.length; i++) assert.ok(a.marks.bin[i] >= windowInfo("bh4").null1 - 0.5, `marker at bin ${a.marks.bin[i].toFixed(2)}`);
});

test("validity masks: resolved frequency per frame (1 / (2 max step)), numerical-floor top bin", () => {
  // 1 ns steps over 0 .. 2 us, 20 ns after (to 20 us)
  const xs: number[] = [];
  for (let t = 0; t < 2e-6 - 1e-15; t += 1e-9) xs.push(t);
  for (let t = 2e-6; t <= 20e-6 + 1e-15; t += 20e-9) xs.push(t);
  const x = Float64Array.from(xs);
  assert.ok(Math.abs(maxStep(x, 0.5e-6, 1.5e-6) - 1e-9) < 1e-15);
  assert.ok(Math.abs(fResolved(x, 0.5e-6, 1.5e-6) - 500e6) / 500e6 < 1e-6);
  // a window that touches the coarse part reads the coarse step
  assert.ok(Math.abs(fResolved(x, 1.5e-6, 2.5e-6) - 25e6) / 25e6 < 1e-6);
  assert.equal(fResolved(Float64Array.of(1), 0, 1), Infinity);
  const y = Float64Array.from(x, (t) => Math.sin(2 * Math.PI * 1e6 * t));
  const pl = stftPlan(0, 20e-6, x.length, { len: 1e-6, overlap: 0, maxFrames: 100 })!;
  const a = stftAnalyze(x, y, pl, { kind: "bh4", numFloor: true });
  assert.ok(Math.abs(a.fres[0] - 500e6) / 500e6 < 1e-6, `first frame resolves 500 MHz: ${a.fres[0]}`);
  assert.ok(Math.abs(a.fres[pl.frames - 1] - 25e6) / 25e6 < 1e-6, "last frame 25 MHz");
  // the 1 MHz tone is valid (above the numerical floor + margin), the top bin is at or above it and within the resolved range
  const top = a.topBin * a.df;
  assert.ok(top >= 1e6 && top <= 500e6, `top valid frequency ${top}`);
  // the low mask edge is 1 / length: the first bin above DC
  assert.ok(Math.abs(a.df * pl.len - 1) < 1e-9);
});

test("switching period detection: 100 kHz trapezoid with ringing and non-uniform steps", () => {
  const xs: number[] = [];
  let t = 0;
  while (t <= 200e-6) {
    xs.push(t);
    const u = t % T;
    // fine steps around the edges (as SPICE refines), coarse elsewhere
    t += u < 0.5e-6 || Math.abs(u - 0.3 * T) < 0.5e-6 ? 2e-9 : 50e-9;
  }
  const x = Float64Array.from(xs);
  const ring = (u: number) => (u > 0 ? 0.2 * Math.exp(-u / 0.5e-6) * Math.sin(2 * Math.PI * 3.18e6 * u) : 0);
  const y = Float64Array.from(x, (s) => 48 * (trap(s, T, 30e-9, 0.3) + ring(s % T)));
  const p = detectPeriod(x, y, x[0], x[x.length - 1]);
  assert.ok(p !== null && Math.abs(p / T - 1) < 1e-3, `period ${p}`);
  // the edges preset window is period / 8, the harmonics preset 16 periods: both from this period
  assert.equal(detectPeriod(x, Float64Array.from(x, () => 1), x[0], x[x.length - 1]), null);
  assert.equal(detectPeriod(x, y, 0, 15e-6), null, "fewer than 3 rising edges");
});

test("spectrogram v2 options persist (settings round trip) and the stft command sets them", () => {
  const set = { view: "panes", panes: [["V(a)"]] } as unknown as ViewSettings;
  const opts = { stftWindow: "kaiser", stftRbw: 9e3, stftPreset: "b9k", stftShow: "change", stftPool: "max", stftPad: 4, stftBeta: 12, stftScale: "limit", stftTop: 90, stftMarks: 6, stftMasks: false };
  const back = {} as ViewSettings;
  mergeSettings(back, JSON.parse(JSON.stringify({ ...set, paneViews: ["stft"], paneOpts: [opts] })));
  assert.deepEqual(back.paneOpts, [opts]);
  const bad = {} as ViewSettings;
  mergeSettings(bad, { paneViews: ["stft"], paneOpts: [{ stftWindow: "gauss", stftRbw: -1, stftPreset: "x", stftShow: "y", stftPool: "avg", stftPad: 3, stftBeta: 99, stftScale: "z", stftTop: "1", stftMarks: 70, stftMasks: 1 }] });
  assert.deepEqual(bad.paneOpts, [{}]);
  for (const show of ["level", "floor", "change"]) for (const pool of ["mean", "max"]) {
    const s = {} as ViewSettings;
    mergeSettings(s, { paneViews: ["stft"], paneOpts: [{ stftShow: show, stftPool: pool }] });
    assert.deepEqual(s.paneOpts, [{ stftShow: show, stftPool: pool }]);
  }
  // command parse: every new option
  const r = parseCommand("stft V(sw) preset=harmonics window=blackman-harris rbw=9k show=change pool=max pad=x4 marks=6dB scale=abs overlap=50 pane=2");
  assert.ok(r.ok && r.cmd.kind === "stft");
  if (r.ok && r.cmd.kind === "stft") {
    assert.equal(r.cmd.preset, "harmonics");
    assert.equal(r.cmd.window, "bh4");
    assert.equal(r.cmd.rbw, 9e3);
    assert.equal(r.cmd.show, "change");
    assert.equal(r.cmd.pool, "max");
    assert.equal(r.cmd.pad, 4);
    assert.equal(r.cmd.marks, 6);
    assert.equal(r.cmd.scale, "abs");
    assert.equal(r.cmd.overlap, 0.5);
    assert.equal(r.cmd.pane, 1);
  }
  const off = parseCommand("stft V(x) marks=off window=flat-top");
  assert.ok(off.ok && off.cmd.kind === "stft" && off.cmd.marks === 0 && off.cmd.window === "flattop");
  for (const badc of ["stft V(x) preset=fast", "stft V(x) show=all", "stft V(x) pool=avg", "stft V(x) pad=3", "stft V(x) marks=99", "stft V(x) scale=log", "stft V(x) rbw=abc", "stft V(x) len=1u rbw=9k", "stft V(x) window=gauss"])
    assert.equal(parseCommand(badc).ok, false, badc);
  // applied to a pane: rbw clears the length, len clears the rbw; a length without a preset makes it custom
  const s2 = { view: "panes", panes: [["V(a)"]] } as unknown as ViewSettings;
  const p = applyPaneCommand(s2, ["V(a)"], { type: "stft", trace: "V(sw)", pane: null, window: "kaiser", stft: { rbw: 9e3, show: "level", pool: "max", pad: 2, marks: 0, scale: "limit", preset: "b9k" } });
  const o = s2.paneOpts![p];
  assert.deepEqual([o.stftWindow, o.stftRbw, o.stftLen, o.stftPreset, o.stftShow, o.stftPool, o.stftPad, o.stftMarks, o.stftScale], ["kaiser", 9e3, 0, "b9k", "level", "max", 2, 0, "limit"]);
  applyPaneCommand(s2, ["V(a)"], { type: "stft", trace: "V(sw)", pane: p, stft: { len: 2e-6 } });
  const o2 = s2.paneOpts![p];
  assert.deepEqual([o2.stftLen, o2.stftRbw, o2.stftPreset, o2.stftWindow, o2.stftShow], [2e-6, 0, "custom", "kaiser", "level"]);
  // round trip of the pane the command made
  const s3 = {} as ViewSettings;
  mergeSettings(s3, JSON.parse(JSON.stringify(s2)));
  assert.deepEqual(s3.paneOpts![p], s2.paneOpts![p]);
});

test("frequency axis fixed per run: the whole-run axis does not follow a time zoom; the zoomed window's bins fit inside it", () => {
  // 66 kHz switching run, fine steps (2 ns) around the edges, 50 ns elsewhere (as SPICE refines)
  const P = 15.15e-6;
  const xs: number[] = [];
  for (let t = 0; t <= 300e-6; ) {
    xs.push(t);
    t += t % P < 0.4e-6 ? 2e-9 : 50e-9;
  }
  const x = Float64Array.from(xs);
  const x0 = x[0];
  const xN = x[x.length - 1];
  for (const linF of [false, true]) {
    for (const len of [0, P / 8]) {
      const o = { len, overlap: 0.875, pad: 1, linF, fmin: 0, fmax: 0 };
      // the view's axis: fRange of the plan over the whole run; computed again "after a zoom" it is the same
      const axis = fRange(stftPlanFor(x, x0, xN, o, 800)!, o);
      for (const [a, b] of [[100e-6, 200e-6], [150e-6, 150e-6 + P]]) {
        const zoom = stftPlanFor(x, a, b, o, 800)!;
        assert.deepEqual(fRange(stftPlanFor(x, x0, xN, o, 800)!, o), axis);
        if (linF) assert.equal(axis[0], 0, "linear axis starts at 0 Hz");
        // the zoomed window's lowest resolved bin is on the axis (greyed below it), never below the axis start
        assert.ok(1 / zoom.len >= axis[0] - 1e-9, `zoom 1/len ${1 / zoom.len} vs axis ${axis[0]}`);
        if (len === 0 && !linF && b - a < 150e-6) assert.ok(fRange(zoom, o)[0] > axis[0] * 1.5, "the per-zoom range would have moved (automatic length)");
      }
      // f from / f max override both modes
      const o2 = { ...o, fmin: 1e3, fmax: 20e6 };
      assert.deepEqual(fRange(stftPlanFor(x, x0, xN, o2, 800)!, o2), [1e3, 20e6]);
    }
  }
});

test("auto preset: edges up to 20 visible periods, harmonics beyond; default preset auto", () => {
  const T = 15.18e-6;
  assert.equal(AUTO_EDGE_PERIODS, 20);
  assert.equal(autoPreset(4e-6, T), "edges");
  assert.equal(autoPreset(20 * T, T), "edges");
  assert.equal(autoPreset(20.01 * T, T), "harmonics");
  assert.equal(autoPreset(1.5e-3, T), "harmonics");
  const s: ViewSettings = {} as ViewSettings;
  mergeSettings(s, { paneViews: ["stft"], paneOpts: [{ stftPreset: "auto" }] });
  assert.equal(s.paneOpts?.[0].stftPreset, "auto");
  const c = parseCommand("stft V(vds) preset=auto");
  assert.ok(c.ok && c.cmd.kind === "stft" && c.cmd.preset === "auto");
});

test("detectPeriod: post-edge ringing through the threshold band does not set the period", () => {
  // 300 kHz square 0 / 30 V; after each falling edge a 4.3 MHz ring around 12 V (DCM boost) that swings through 40-60 %
  const T = 1 / 300e3;
  const n = 200000;
  const x = new Float64Array(n);
  const y = new Float64Array(n);
  for (let i = 0; i < n; i++) {
    const t = (i / n) * 200 * T;
    x[i] = t;
    const ph = t % T;
    if (ph < 0.4 * T) y[i] = 0;
    else if (ph < 0.6 * T) y[i] = 30;
    else y[i] = 12 + 14 * Math.exp(-(ph - 0.6 * T) / (0.25 * T)) * Math.cos(2 * Math.PI * 4.3e6 * (ph - 0.6 * T));
  }
  const p = detectPeriod(x, y, x[0], x[n - 1]);
  assert.ok(p !== null && Math.abs(p / T - 1) < 0.01, `period ${p}`);
  // a clean square still reads its period
  const y2 = Float64Array.from(x, (t) => (t % T < 0.5 * T ? 0 : 1));
  const p2 = detectPeriod(x, y2, x[0], x[n - 1]);
  assert.ok(p2 !== null && Math.abs(p2 / T - 1) < 0.01, `square ${p2}`);
});
