// switching-edge ringing core (edge.ts) plus its pane options and command
// (node --test, no DOM).
import assert from "node:assert/strict";
import { test } from "node:test";
import { analyseRun, autoGateLen, detectEdges, EDGE_DEFAULTS, edgeOpts, fitModes, kneeFreqs, levels, sampleEven, summarize, validEdges } from "./edge.ts";
import { mergeSettings, pickPaneOpts } from "./settings.ts";
import { addPane, applyPaneCommand, paneTypeOf, PANE_TYPES } from "./panespec.ts";
import { parseCommand } from "./command.ts";
import type { RawPlot } from "fastspice";
import type { ViewSettings } from "./views";

/** Deterministic uniform [0, 1) (xorshift32). */
function rng(seed: number): () => number {
  let s = seed >>> 0 || 1;
  return () => {
    s ^= s << 13;
    s >>>= 0;
    s ^= s >> 17;
    s ^= s << 5;
    s >>>= 0;
    return s / 4294967296;
  };
}

/** Non-uniform time points over [0, T] (steps dt·(0.3 .. 1.7)). */
function times(T: number, dt: number, r: () => number): Float64Array {
  const t: number[] = [0];
  while (t[t.length - 1] < T) t.push(Math.min(T, t[t.length - 1] + dt * (0.3 + 1.4 * r())));
  return Float64Array.from(t);
}

const near = (a: number, b: number, rel: number, what: string) => assert.ok(Math.abs(a - b) <= rel * Math.abs(b), `${what}: ${a} vs ${b} (±${rel * 100} %)`);

test("hysteresis: a noisy square wave gives one edge per transition", () => {
  const r = rng(7);
  const x = times(100e-6, 20e-9, r);
  // 100 kHz square 0 / 5 V with ±0.4 V noise and slow 500 ns ramps (noise crosses the threshold many times)
  const y = x.map((t) => {
    const ph = (t * 1e5) % 1;
    const v = ph < 0.5 ? Math.min(1, ph / 0.05) * 5 : Math.max(0, 1 - (ph - 0.5) / 0.05) * 5;
    return v + 0.8 * (r() - 0.5);
  });
  const lv = levels(x, y);
  const thr = (lv.lo + lv.hi) / 2;
  // hysteresis 1 V > the 0.8 V peak-peak noise
  const e = detectEdges(x, y, thr, 0.2 * (lv.hi - lv.lo));
  assert.equal(e.length, 20);
  for (let k = 1; k < e.length; k++) assert.notEqual(e[k].dir, e[k - 1].dir);
  // without hysteresis the noise gives many more
  assert.ok(detectEdges(x, y, thr, 0).length > 20);
  // spacing drops close edges
  assert.equal(detectEdges(x, y, thr, 0.2 * (lv.hi - lv.lo), 60e-6).length, 2);
});

/** Trapezoid 0 → 1 V (ramp tr from t0) with a ring 0.3·e^{-t/τ}·sin(2π f t) after the ramp. */
function trapezoid(f: number, tau: number, tr: number, x: Float64Array): Float64Array {
  const t0 = 1e-6;
  return x.map((t) => {
    if (t < t0) return 0;
    if (t < t0 + tr) return (t - t0) / tr;
    const u = t - t0 - tr;
    return 1 + 0.3 * Math.exp(-u / tau) * Math.sin(2 * Math.PI * f * u);
  });
}

test("rise time, overshoot and slew of a trapezoid with a known ring", () => {
  const x = times(12e-6, 0.5e-9, rng(3));
  const y = trapezoid(40e6, 50e-9, 10e-9, x);
  const lv = levels(x, y);
  near(lv.hi, 1, 0.005, "high level");
  assert.ok(Math.abs(lv.lo) < 1e-9);
  const e = detectEdges(x, y, 0.5, 0.1);
  assert.equal(e.length, 1);
  let mx = 0;
  let iMax = 0;
  y.forEach((v, i) => {
    if (v > mx) [mx, iMax] = [v, i];
  });
  const a = analyseRun(x, y, [y], { ...EDGE_DEFAULTS, modes: 1 });
  assert.equal(a.rows.length, 1);
  const row = a.rows[0];
  const me = row.fits[0]!.m;
  assert.ok(me.local, "local levels");
  near(me.top, 1, 0.005, "settled level");
  near(me.rise, 8e-9, 0.02, "10-90 % rise");
  near(me.slew, 1e8, 0.02, "peak slew");
  // gate defaults: starts at the first ring peak, ends after the ring has decayed 40 dB (≈ 4.6 τ)
  near(me.sP, x[iMax], 1e-12, "gate start = first ring peak");
  near(me.g0, me.sP, 1e-12, "gate start");
  assert.ok(me.g1 - me.g0 > 3.5 * 50e-9 && me.g1 - me.g0 < 6 * 50e-9, `auto gate ${me.g1 - me.g0}`);
  assert.ok(Math.abs(me.over - 100 * (mx - me.top)) < 0.5, `overshoot ${me.over}`);
  const m = row.fits[0]!.fit.modes[0];
  near(m.f, 40e6, 0.005, "ring f");
  near(m.tau, 50e-9, 0.05, "ring τ");
});

test("matrix pencil: 40 MHz ζ 0.05 from non-uniform samples, resampled", () => {
  const f = 40e6;
  const zeta = 0.05;
  const wn = (2 * Math.PI * f) / Math.sqrt(1 - zeta * zeta);
  const sig = -zeta * wn;
  const x = times(400e-9, 0.6e-9, rng(11));
  const y = x.map((t) => 2 + 1e5 * t + 3 * Math.exp(sig * t) * Math.cos(2 * Math.PI * f * t + 0.7));
  const dt = 400e-9 / 159;
  const fit = fitModes(sampleEven(x, y, 0, dt, 160), dt, 2);
  assert.ok(fit.modes.length >= 1);
  const m = fit.modes[0];
  near(m.f, f, 0.005, "f");
  near(m.zeta, zeta, 0.05, "ζ");
  near(m.q, 10, 0.05, "Q");
  near(m.amp, 3, 0.03, "amplitude");
});

test("matrix pencil: two modes 25 + 60 MHz", () => {
  const x = times(600e-9, 0.4e-9, rng(5));
  const y = x.map((t) => 1.5 * Math.exp(-t / 150e-9) * Math.cos(2 * Math.PI * 25e6 * t) + 0.8 * Math.exp(-t / 80e-9) * Math.sin(2 * Math.PI * 60e6 * t));
  const dt = 600e-9 / 159;
  const fit = fitModes(sampleEven(x, y, 0, dt, 160), dt, 2);
  assert.equal(fit.modes.length, 2);
  const [lo, hi] = [...fit.modes].sort((a, b) => a.f - b.f);
  near(lo.f, 25e6, 0.005, "f1");
  near(hi.f, 60e6, 0.005, "f2");
  near(lo.tau, 150e-9, 0.05, "τ1");
  near(hi.tau, 80e-9, 0.05, "τ2");
  assert.ok(fit.resid < 0.02, `residual ${fit.resid}`);
});

test("automatic gate: 40 dB envelope decay, capped by the end", () => {
  const x = times(3e-6, 0.5e-9, rng(9));
  const tau = 100e-9;
  const y = x.map((t) => Math.exp(-t / tau) * Math.sin(2 * Math.PI * 30e6 * t));
  const g = autoGateLen(x, y, 0, 3e-6, 10e-9);
  near(g.period, 1 / 30e6, 0.05, "ring period");
  assert.ok(g.len > 3.8 * tau && g.len < 5.5 * tau, `len ${g.len}`);
  assert.ok(autoGateLen(x, y, 0, 200e-9, 10e-9).len <= 200e-9);
});

test("switching waveform: per-direction summary, knee frequencies, fixed delay / length", () => {
  // 100 kHz, duty 30 %, 10 ns edges, ring 38 MHz τ 60 ns after the rising edge
  const x = times(100e-6, 2e-9, rng(13));
  const y = x.map((t) => {
    const T = 10e-6;
    const u = t % T;
    if (u < 10e-9) return (12 * u) / 10e-9;
    if (u < 3e-6) return 12 + 4 * Math.exp(-(u - 10e-9) / 60e-9) * Math.sin(2 * Math.PI * 38e6 * (u - 10e-9));
    if (u < 3e-6 + 10e-9) return 12 * (1 - (u - 3e-6) / 10e-9);
    return 0;
  });
  const a = analyseRun(x, y, [y], { ...EDGE_DEFAULTS, dir: "rise", modes: 1 });
  assert.equal(a.edges.length, 20);
  assert.equal(a.rows.length, 10);
  const s = summarize(a.rows, 0);
  assert.equal(s.length, 1);
  near(s[0].f, 38e6, 0.005, "ring f");
  near(s[0].rise, 8e-9, 0.1, "rise");
  near(s[0].kneeR, 1 / (Math.PI * 8e-9), 0.1, "knee 1/(π tr)");
  near(s[0].kneeOn, 1 / (Math.PI * 3e-6), 0.01, "knee 1/(π ton)");
  const k = kneeFreqs(8e-9, 3e-6);
  near(k.fr, 39.79e6, 0.001, "knee fr");
  near(k.fon, 106.1e3, 0.001, "knee fon");
  const b = analyseRun(x, y, [y], { ...EDGE_DEFAULTS, dir: "fall", delay: 5e-9, len: 100e-9 });
  assert.equal(b.rows.length, 10);
  const bm = b.rows[0].fits[0]!.m;
  near(bm.g0 - bm.t, 5e-9, 1e-6, "fixed delay");
  near(bm.g1 - bm.g0, 100e-9, 1e-6, "fixed length");
});

test("local levels: a slow plateau after the edge does not stretch the 10-90 % time (edge2)", () => {
  // 0 -> 1 V in 10 ns, then a slow ramp to 1.6 V over 8 µs (a clamp discharging), off for 8 µs;
  // the global histogram top is the ramp's middle, the local end level the settled level after the edge
  const T = 16e-6;
  const x = times(4 * T, 1e-9, rng(5));
  const y = x.map((t) => {
    const u = t % T;
    if (u < 10e-9) return u / 10e-9;
    if (u < 8e-6) return 1 + 0.6 * Math.min(1, Math.max(0, (u - 1e-6) / 7e-6));
    if (u < 8e-6 + 10e-9) return 1.6 * (1 - (u - 8e-6) / 10e-9);
    return 0;
  });
  const a = analyseRun(x, y, [y], { ...EDGE_DEFAULTS, dir: "rise", modes: 1 });
  // (the edge at t = 0 has no pre-edge window: global levels, segment cut by the run start)
  const rows = a.rows.filter((r) => r.t > 1e-6);
  assert.equal(rows.length, 3);
  for (const r of rows) {
    const m = r.fits[0]!.m;
    assert.ok(m.local);
    near(m.rise, 8e-9, 0.05, "rise");
    near(m.top, 1, 0.01, "end level");
    assert.ok(Math.abs(m.over) < 0.5, `overshoot ${m.over}`);
  }
});

test("edge validity: slow ringing through the threshold is not an edge (edge2)", () => {
  // 10 ns edges every 5 µs; in the off time a 200 kHz ring around 45 % crosses 50 % slowly
  const T = 10e-6;
  const x = times(5 * T, 2e-9, rng(9));
  const y = x.map((t) => {
    const u = t % T;
    if (u < 10e-9) return u / 10e-9;
    if (u < 5e-6) return 1;
    if (u < 5e-6 + 10e-9) return 1 - (u - 5e-6) / 10e-9;
    const v = u - 5e-6 - 10e-9;
    return v < 1e-6 ? 0 : 0.45 + 0.3 * Math.sin(2 * Math.PI * 200e3 * (v - 1e-6));
  });
  const a = analyseRun(x, y, [y], { ...EDGE_DEFAULTS, modes: 1 });
  assert.ok(a.candidates > a.edges.length, `candidates ${a.candidates} edges ${a.edges.length}`);
  // the first edge of each period rises from 0 (ring starts after the fall); the falls are all real
  assert.equal(a.edges.filter((e) => e.dir < 0).length, 5);
  assert.ok(a.maxTrans > 0 && a.maxTrans < 1e-6, `maxTrans ${a.maxTrans}`);
  // no check: every crossing is kept
  assert.equal(analyseRun(x, y, [y], { ...EDGE_DEFAULTS, modes: 1, maxTrans: 0 }).edges.length, a.candidates);
  assert.equal(validEdges(x, y, [], 0.4, 0.6, 1e-7).length, 0);
});

test("each trace is measured on its own edge near the trigger edge (edge2)", () => {
  // trigger: gate pulses; trace: an inverted drain 20 ns later with a 5 ns fall and 25 ns rise
  const T = 4e-6;
  const x = times(3 * T, 1e-9, rng(13));
  const gate = x.map((t) => (t % T < 2e-6 ? 1 : 0));
  const drain = x.map((t) => {
    const u = t % T;
    if (u < 20e-9) return 10;
    if (u < 25e-9) return 10 * (1 - (u - 20e-9) / 5e-9);
    if (u < 2e-6 + 20e-9) return 0;
    if (u < 2e-6 + 45e-9) return (10 * (u - 2e-6 - 20e-9)) / 25e-9;
    return 10;
  });
  const g = Float64Array.from(gate);
  const d = Float64Array.from(drain);
  const a = analyseRun(x, g, [g, d], { ...EDGE_DEFAULTS, modes: 1 });
  const rise = a.rows.filter((r) => r.dir > 0 && r.fits[1]);
  const fall = a.rows.filter((r) => r.dir < 0 && r.fits[1]);
  assert.ok(rise.length >= 2 && fall.length >= 2);
  for (const r of rise) {
    const m = r.fits[1]!.m;
    assert.equal(m.dir, -1, "drain falls when the gate rises");
    near(m.rise, 4e-9, 0.05, "drain fall 10-90 %");
    near(m.t - r.t, 22.5e-9, 0.05, "drain delay");
  }
  for (const r of fall) near(r.fits[1]!.m.rise, 20e-9, 0.05, "drain rise 10-90 %");
  const s = summarize(a.rows, 1);
  near(s.find((v) => v.dir > 0)!.rise, 4e-9, 0.05, "summary per trace");
});

test("edge pane: type, options persistence round trip, command", () => {
  assert.ok(PANE_TYPES.some((t) => t.id === "edge"));
  const tran = { variables: [{ name: "time", type: "time" }], complex: false, points: 10 } as unknown as RawPlot;
  const set = { view: "panes", panes: [["V(a)"]] } as unknown as ViewSettings;
  const pi = addPane(set, ["V(drain)"], "edge", { edge: { trig: "V(gate)", dir: "rise", thr: 2.5, hyst: 0.05, spacing: 1e-6, delay: null, len: 2e-7, modes: 3 } });
  assert.equal(paneTypeOf(set, pi, tran), "edge");
  const back = {} as ViewSettings;
  mergeSettings(back, JSON.parse(JSON.stringify({ panes: set.panes, paneViews: set.paneViews, paneOpts: set.paneOpts })));
  assert.deepEqual(back.paneOpts?.[pi], set.paneOpts?.[pi]);
  assert.equal(back.paneViews?.[pi], "edge");
  // malformed fields are dropped, defaults fill in
  const bad = {} as ViewSettings;
  mergeSettings(bad, { edge: { dir: "up", modes: 9, hyst: -1, thr: "x", len: 0, trig: 3 } });
  assert.equal(bad.edge, undefined);
  assert.deepEqual(edgeOpts(pickPaneOpts({ edge: { modes: 4 } } as ViewSettings).edge), { ...EDGE_DEFAULTS, modes: 4 });

  const c = parseCommand("edge V(drain) I(D1) trig=V(gate) dir=fall thr=2.5 hyst=5% spacing=1u delay=auto len=200n modes=3 pane=2");
  assert.ok(c.ok);
  assert.deepEqual(c.ok && c.cmd, { kind: "edge", traces: ["V(drain)", "I(D1)"], edge: { trig: "V(gate)", dir: "fall", thr: 2.5, hyst: 0.05, spacing: 1e-6, delay: null, len: 200 * 1e-9, modes: 3 }, pane: 1 });
  assert.deepEqual(parseCommand("edge V(sw)"), { ok: true, cmd: { kind: "edge", traces: ["V(sw)"], edge: {}, pane: null } });
  for (const bad of ["edge", "edge V(x) dir=up", "edge V(x) modes=5", "edge V(x) len=-1n", "edge V(x) thr=abc", "edge V(x) hyst=0", "edge V(x) foo=1"]) assert.equal(parseCommand(bad).ok, false, bad);
  // the command sets the pane type and merges the options
  const s2 = { view: "panes", panes: [["V(a)"]] } as unknown as ViewSettings;
  const p2 = applyPaneCommand(s2, ["V(a)"], { type: "edge", trace: "V(sw)", pane: null, edge: { dir: "rise", modes: 1 } });
  assert.equal(p2, 1);
  assert.equal(s2.paneViews?.[1], "edge");
  assert.deepEqual(s2.paneOpts?.[1].edge, { dir: "rise", modes: 1 });
});
