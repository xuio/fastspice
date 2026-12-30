import assert from "node:assert/strict";
import { test } from "node:test";
import type { RawPlot } from "fastspice";
import { commonPeriod, hbWaveform, hideSmallLines, lineHz, lineName, lineNames, parseHbLines, withWaveforms } from "../src/hb.ts";
import { parseProblems } from "../src/editor/spice-syntax.ts";
import { evaluate } from "../src/expr.ts";
import { parseStepRef } from "../src/viewer/math.ts";

const LOG = `Circuit: two tones
.hb: tones 1000000 1100000 Hz, order 3 3, maxorder 3, lines 0:0 -1:1 1:0 0:1 2:-1
solver = Normal
`;

function spectrum(rows: [number, number, number][][]): RawPlot {
  const all = rows.flat(), f = Float64Array.from(all, (r) => r[0]);
  const steps: RawPlot["steps"] = [];
  for (const r of rows) steps.push({ start: steps.at(-1)?.end ?? 0, end: (steps.at(-1)?.end ?? 0) + r.length });
  return {
    title: "t", date: "", plotname: "Harmonic Balance", flags: ["complex", "forward"], points: all.length, complex: true,
    variables: [{ index: 0, name: "frequency", type: "frequency" }, { index: 1, name: "V(out)", type: "voltage" }],
    x: f, columns: [f, Float64Array.from(all, (r) => r[1])], imag: [new Float64Array(all.length), Float64Array.from(all, (r) => r[2])], steps,
  } as unknown as RawPlot;
}
// in the order of the log line: DC, f2-f1, f1, f2, 2f1-f2 (the engine's own order is by frequency)
const TWO: [number, number, number][] = [[0, 0.5, 0], [1e5, 0, 0.25], [1e6, 2, 0], [1.1e6, 0, -1], [0.9e6, 1e-9, 0]];

test("the log line gives tones and the index of every line", () => {
  const [l, ...more] = parseHbLines(LOG);
  assert.equal(more.length, 0);
  assert.deepEqual(l.tones, [1e6, 1.1e6]);
  assert.deepEqual(l.index, [[0, 0], [-1, 1], [1, 0], [0, 1], [2, -1]]);
  // the tones keep their bits, and the small-signal lines are not taken for a spectrum
  assert.equal(parseHbLines(".hb: tones 33333333.333333332 Hz, order 1, maxorder 1, lines 0 1")[0].tones[0], 33333333.333333332);
  assert.deepEqual(parseHbLines(".ac hb: tones 1000000 Hz, order 3, maxorder 3"), []);
});

test("names of lines", () => {
  assert.deepEqual([[0, 0], [1, 0], [2, -1], [-1, 1], [0, 3], [1, 1]].map(lineName), ["DC", "f1", "2f1-f2", "f2-f1", "3f2", "f1+f2"]);
  const names = lineNames(spectrum([TWO]), parseHbLines(LOG))!;
  assert.equal(names.get(0.9e6), "2f1-f2");
  assert.equal(names.get(0), "DC");
});

test("a log that does not fit the plot gives no names and no waveform", () => {
  const p = spectrum([TWO.slice(0, 4)]);
  assert.equal(lineNames(p, parseHbLines(LOG)), null);
  assert.equal(hbWaveform(p, parseHbLines(LOG), 1), null);
  assert.equal(lineNames(spectrum([TWO, TWO]), parseHbLines(LOG)), null);
  assert.deepEqual(withWaveforms([p], ""), [p]);
});

test("the waveform is the sum of the lines over the common period", () => {
  const w = hbWaveform(spectrum([TWO]), parseHbLines(LOG), 1)!;
  assert.ok(Math.abs(w.x[w.points - 1] - 1e-5) < 1e-17); // 1 and 1.1 MHz repeat after 10 us
  assert.equal(w.complex, false);
  assert.equal(w.variables[0].name, "time");
  for (const k of [0, 17, 100, w.points - 1]) {
    const a = 2 * Math.PI * w.x[k];
    const want = 0.5 - 0.25 * Math.sin(1e5 * a) + 2 * Math.cos(1e6 * a) + Math.sin(1.1e6 * a);
    assert.ok(Math.abs(w.columns[1][k] - want) < 1e-8, `${k}: ${w.columns[1][k]} ${want}`);
  }
  assert.ok(Math.abs(hbWaveform(spectrum([TWO]), parseHbLines(LOG), 3)!.x.at(-1)! - 3e-5) < 1e-16);
});

test("every .step point has its own waveform", () => {
  const w = hbWaveform(spectrum([TWO, TWO.map(([f, a, b]) => [f, 2 * a, 2 * b])]), parseHbLines(LOG + LOG), 1)!;
  assert.equal(w.steps.length, 2);
  const [a, b] = w.steps;
  assert.equal(w.columns[1][b.start + 5], 2 * w.columns[1][a.start + 5]);
});

test("common period", () => {
  assert.equal(commonPeriod([1e6]), 1e-6);
  assert.ok(Math.abs(commonPeriod([1e6, 1.1e6])! - 1e-5) < 1e-18);
  assert.equal(commonPeriod([1e6, Math.SQRT2 * 1e6]), null);
});

test("noise far below the largest line is not drawn, a real small line is", () => {
  const p = spectrum([[[0, 1, 0], [1e6, 1e-6, 0], [2e6, 1e-9, 0], [3e6, 0, 0]]]);
  const y = Float64Array.of(0, -120, -180, -Infinity);
  hideSmallLines(p, p.columns[1], p.imag![1], y);
  assert.deepEqual([...y], [0, -120, NaN, NaN]);
});

test("frequencies keep the digits that tell tones apart", () => {
  assert.equal(lineHz(100_001_000), "100.001 MHz");
  assert.equal(lineHz(0), "0 Hz");
});

test("a harmonic balance warning gets a row in the problem list", () => {
  const p = parseProblems("WARNING: .hb: the solution is not stable\n", "a.net");
  assert.equal(p.length, 1);
  assert.equal(p[0].severity, "warning");
  assert.match(p[0].message, /not stable/);
});

test("a sideband column works in an expression", () => {
  const seen: string[] = [];
  const wave = { re: Float64Array.of(2, 4), im: null };
  const r = evaluate("2*V(out@-1)+V(out@1)", 2, (n) => (seen.push(n), { wave, dim: null }));
  assert.deepEqual(seen, ["V(out@-1)", "V(out@1)"]);
  assert.deepEqual([...r.wave.re], [6, 12]);
  // not a run number: V(x)@1 is run 1 of a stepped plot, V(x@1) a sideband
  assert.equal(parseStepRef("V(out@1)").step, null);
  assert.equal(parseStepRef("V(out)@1").step, 1);
});
