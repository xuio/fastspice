// AC readouts
import assert from "node:assert/strict";
import { test } from "node:test";
import { acMetrics as acDb } from "./acmetrics.ts";
import { unwrappedPhase } from "./math.ts";

const acMetrics = (f: ArrayLike<number>, re: Float64Array, im: Float64Array) =>
  acDb(f, re.map((r, i) => 20 * Math.log10(Math.hypot(r, im[i]))), unwrappedPhase(re, im).map((r) => (r * 180) / Math.PI));

const logf = (n: number, f0: number, f1: number) => Float64Array.from({ length: n }, (_, i) => f0 * Math.pow(f1 / f0, i / (n - 1)));
function resp(f: Float64Array, h: (s: { re: number; im: number }) => { re: number; im: number }) {
  const re = new Float64Array(f.length), im = new Float64Array(f.length);
  f.forEach((x, i) => {
    const z = h({ re: 0, im: 2 * Math.PI * x });
    re[i] = z.re;
    im[i] = z.im;
  });
  return { re, im };
}
const div = (a: { re: number; im: number }, b: { re: number; im: number }) => {
  const d = b.re * b.re + b.im * b.im;
  return { re: (a.re * b.re + a.im * b.im) / d, im: (a.im * b.re - a.re * b.im) / d };
};
const mul = (a: { re: number; im: number }, b: { re: number; im: number }) => ({ re: a.re * b.re - a.im * b.im, im: a.re * b.im + a.im * b.re });

test("acMetrics: RC low-pass, -3 dB at 1/(2 pi RC), no lower edge", () => {
  const fp = 1000, f = logf(2001, 1, 1e6);
  const { re, im } = resp(f, (s) => div({ re: 1, im: 0 }, { re: 1 + s.re / (2 * Math.PI * fp), im: s.im / (2 * Math.PI * fp) }));
  const m = acMetrics(f, re, im)!;
  assert.ok(Math.abs(m.g0) < 1e-3);
  assert.equal(m.bwLo, null);
  assert.ok(Math.abs(m.bwHi! / fp - 1) < 0.01, `bwHi ${m.bwHi}`);
  assert.equal(m.fc, null); // never above 0 dB then below... starts at 0 dB exactly
});

test("acMetrics: two-pole loop gain, crossover, phase margin and gain margin", () => {
  // T(s) = A / ((1 + s/p1)(1 + s/p2)(1 + s/p3)); A = 1000, poles 10 Hz, 100 kHz, 1 MHz
  const A = 1000, p = [10, 1e5, 1e6].map((x) => 2 * Math.PI * x), f = logf(4001, 1, 1e8);
  const { re, im } = resp(f, (s) => {
    let d = { re: 1, im: 0 };
    for (const pk of p) d = mul(d, { re: 1 + s.re / pk, im: s.im / pk });
    return div({ re: A, im: 0 }, d);
  });
  const m = acMetrics(f, re, im)!;
  // reference by brute force on a fine grid
  const T = (x: number) => {
    const w = 2 * Math.PI * x;
    let mag = A, ph = 0;
    for (const pk of p) {
      mag /= Math.hypot(1, w / pk);
      ph -= Math.atan(w / pk);
    }
    return { db: 20 * Math.log10(mag), deg: (ph * 180) / Math.PI };
  };
  let lo = 1, hi = 1e8;
  for (let k = 0; k < 200; k++) {
    const mid = Math.sqrt(lo * hi);
    if (T(mid).db > 0) lo = mid;
    else hi = mid;
  }
  assert.ok(Math.abs(m.fc! / lo - 1) < 0.01, `fc ${m.fc} vs ${lo}`);
  assert.ok(Math.abs(m.pm! - (180 + T(lo).deg)) < 0.5, `pm ${m.pm} vs ${180 + T(lo).deg}`);
  lo = 1;
  hi = 1e8;
  for (let k = 0; k < 200; k++) {
    const mid = Math.sqrt(lo * hi);
    if (T(mid).deg > -180) lo = mid;
    else hi = mid;
  }
  assert.ok(Math.abs(m.f180! / lo - 1) < 0.01, `f180 ${m.f180} vs ${lo}`);
  assert.ok(Math.abs(m.gm! + T(lo).db) < 0.1, `gm ${m.gm} vs ${-T(lo).db}`);
});

test("acMetrics: band-pass has both -3 dB edges around the peak", () => {
  // RLC band-pass: H = (s/(Q w0)) / (s^2/w0^2 + s/(Q w0) + 1), f0 = 10 kHz, Q = 5 -> BW = 2 kHz
  const w0 = 2 * Math.PI * 1e4, Q = 5, f = logf(4001, 100, 1e6);
  const { re, im } = resp(f, (s) => {
    const s2 = mul(s, s);
    return div({ re: s.re / (Q * w0), im: s.im / (Q * w0) }, { re: s2.re / (w0 * w0) + s.re / (Q * w0) + 1, im: s2.im / (w0 * w0) + s.im / (Q * w0) });
  });
  const m = acMetrics(f, re, im)!;
  assert.ok(Math.abs(m.peakF / 1e4 - 1) < 0.01);
  assert.ok(Math.abs((m.bwHi! - m.bwLo!) / 2000 - 1) < 0.02, `bw ${m.bwHi! - m.bwLo!}`);
  assert.ok(acDb([1], [0], [0]) === null);
});
