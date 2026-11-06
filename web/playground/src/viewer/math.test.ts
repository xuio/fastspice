// Unit tests for the viewer math (node --test, type stripping; no DOM).
import assert from "node:assert/strict";
import { test } from "node:test";
import { evaluate } from "../expr.ts";
import { spectrum, fftInPlace, nextPow2 } from "./fft.ts";
import { atRun, avgRms, findStepRefs, groupDelay, parseRunList, parseStepLabels, parseStepRef, stats } from "./math.ts";

const close = (a: number, b: number, tol: number, msg = "") => assert.ok(Math.abs(a - b) <= tol, `${msg} ${a} vs ${b}`);

function sine(n: number, f: number, amp: number, off = 0, t1 = 1): { x: Float64Array; y: Float64Array } {
  const x = new Float64Array(n);
  const y = new Float64Array(n);
  for (let i = 0; i < n; i++) {
    x[i] = (i / (n - 1)) * t1;
    y[i] = off + amp * Math.sin(2 * Math.PI * f * x[i]);
  }
  return { x, y };
}

test("avg/RMS of a sine over whole periods", () => {
  const { x, y } = sine(20001, 5, 2, 0.5);
  const r = avgRms(x, y)!;
  close(r.avg, 0.5, 1e-6, "avg");
  close(r.rms, Math.sqrt(0.25 + 2), 1e-5, "rms");
});

test("avg/RMS is exact for piecewise-linear data and clips to the range", () => {
  // y = x on [0, 2]: avg over [0.5, 1.5] = 1, rms^2 = (1.5^3 - 0.5^3) / 3 = 13/12.
  const r = avgRms([0, 1, 2], [0, 1, 2], 0.5, 1.5)!;
  close(r.avg, 1, 1e-15);
  close(r.rms, Math.sqrt(13 / 12), 1e-15);
  close(r.integral, 1, 1e-15);
  assert.equal(avgRms([0, 1], [1, 1], 2, 3), null);
});

test("avg/RMS skips null gaps (stepped series)", () => {
  const r = avgRms([0, 1, 2, 3], [1, 1, null, 3])!;
  close(r.avg, 1, 1e-15);
});

test("stats: min/max/pk-pk/freq", () => {
  const { x, y } = sine(40001, 50, 1, 0, 0.1);
  const s = stats(x, y)!;
  close(s.max, 1, 1e-6);
  close(s.min, -1, 1e-6);
  close(s.pkpk, 2, 1e-6);
  close(s.freq!, 50, 1e-3, "freq");
});

test("FFT of a known sine: peak bin and amplitude", () => {
  const { x, y } = sine(5000, 1000, 3, 0, 0.01); // 10 periods
  const sp = spectrum(x, y, 4096, "hann");
  let k = 0;
  for (let i = 1; i < sp.mag.length; i++) if (sp.mag[i] > sp.mag[k]) k = i;
  close(sp.freq[k], 1000, sp.freq[1], "peak freq");
  close(sp.mag[k], 3, 0.3, "peak amplitude (hann, on-bin)");
});

test("FFT matches a direct DFT", () => {
  const n = 16;
  const re = Float64Array.from({ length: n }, (_, i) => Math.cos(i) + i * 0.1);
  const im = new Float64Array(n);
  const ref = Array.from({ length: n }, (_, k) => {
    let a = 0;
    let b = 0;
    for (let i = 0; i < n; i++) {
      a += re[i] * Math.cos((-2 * Math.PI * k * i) / n);
      b += re[i] * Math.sin((-2 * Math.PI * k * i) / n);
    }
    return [a, b];
  });
  fftInPlace(re, im);
  for (let k = 0; k < n; k++) {
    close(re[k], ref[k][0], 1e-12);
    close(im[k], ref[k][1], 1e-12);
  }
  assert.equal(nextPow2(1000), 1024);
});

test("group delay of a first-order low-pass", () => {
  // H = 1 / (1 + j w tau): group delay = tau / (1 + (w tau)^2).
  const tau = 1e-3;
  const f = Float64Array.from({ length: 2001 }, (_, i) => 10 ** (i / 500)); // 1 Hz .. 10 kHz
  const re = new Float64Array(f.length);
  const im = new Float64Array(f.length);
  f.forEach((fi, i) => {
    const wt = 2 * Math.PI * fi * tau;
    re[i] = 1 / (1 + wt * wt);
    im[i] = -wt / (1 + wt * wt);
  });
  const gd = groupDelay(f, re, im);
  for (const i of [1, 500, 1000, 1500]) {
    const wt = 2 * Math.PI * f[i] * tau;
    close(gd[i], tau / (1 + wt * wt), 2e-3 * tau, `f=${f[i]}`);
  }
});

test("@N parsing and .step labels", () => {
  assert.deepEqual(parseStepRef("V(out)@3"), { name: "V(out)", step: 3 });
  assert.deepEqual(parseStepRef("V(out)"), { name: "V(out)", step: null });
  assert.deepEqual(parseStepRef("I(R1) @ 12"), { name: "I(R1)", step: 12 });
  assert.equal(parseStepRef("V(a)@2-V(a)@1").step, null);
  // Run 2 (x = 0, 2; y = 10, 30) resampled onto run 1's x = 0, 1, 2.
  assert.deepEqual([...atRun([0, 1, 2, 0, 2], [1, 2, 3, 10, 30], [{ start: 0, end: 3 }, { start: 3, end: 5 }], 1)], [10, 20, 30, 10, 30]);
  assert.deepEqual(
    findStepRefs("V(out)@2-I(R1) @ 1").map((r) => [r.name, r.step]),
    [["V(out)", 2], ["I(R1)", 1]],
  );
  assert.deepEqual(parseStepLabels("x\n.step rl=1000\nfoo\n.step rl=2000 c=1n\n"), ["rl=1000", "rl=2000 c=1n"]);
});

test("expr: V(x)@N reaches the lookup with the run suffix", () => {
  const seen: string[] = [];
  const lookup = (name: string) => {
    seen.push(name);
    const v = name.endsWith("@2") ? 10 : 1;
    return { wave: { re: new Float64Array(3).fill(v), im: null }, dim: { v: 1, a: 0 } };
  };
  const r = evaluate("V(out)-V(out)@2 + V(a,b)@2", 3, lookup);
  assert.deepEqual(seen, ["V(out)", "V(out)@2", "V(a)@2", "V(b)@2"]);
  assert.equal(r.wave.re[0], 1 - 10 + 0);
  assert.throws(() => evaluate("V(out)@x", 3, lookup));
});

test("parseRunList: 1-based ranges to 0-based runs", () => {
  assert.deepEqual([...parseRunList("1-3, 7", 10)!], [0, 1, 2, 6]);
  assert.deepEqual([...parseRunList("5-3", 10)!].sort(), [2, 3, 4]);
  assert.deepEqual([...parseRunList("9-20", 10)!], [8, 9]);
  assert.deepEqual([...parseRunList("0", 10)!], []);
  assert.equal(parseRunList("", 10), null);
  assert.equal(parseRunList("1-x", 10), null);
  assert.equal(parseRunList("1..3", 10), null);
});
