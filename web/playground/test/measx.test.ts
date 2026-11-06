// D4/D5: .four blocks from the log, .meas CSV, .meas-vs-step plot path.
import assert from "node:assert/strict";
import { test } from "node:test";

import { measCsv, parseFour, stepPlotPath } from "../src/measx.ts";

// the layout of crates/fs-out/src/four.rs block_lines (tab separated)
const LOG = [
  "Circuit: thd",
  "N-Period=1",
  "Fourier components of V(out)",
  "DC component:-1.23e-05",
  "",
  "Harmonic\tFrequency\t Fourier \tNormalized\t Phase  \tNormalized",
  " Number \t  [Hz]   \tComponent\t Component\t[degree]\tPhase [deg]",
  "    1   \t 1.000e+03\t 9.990e-01\t 1.000e+00\t  -12.50°\t    0.00°",
  "    2   \t 2.000e+03\t 1.000e-03\t 1.001e-03\t   80.25°\t   92.75°",
  "Partial Harmonic Distortion: 0.100100%",
  "Total Harmonic Distortion:   0.100100% PF=0.97",
  "",
  "N-Period=2",
  "Fourier components of I(R1)",
  "DC component:0",
  "    1   \t 1.000e+03\t 1.000e+00\t 1.000e+00\t    0.00°\t    0.00°",
  "Partial Harmonic Distortion: 0.000000%",
  "Total Harmonic Distortion:   0.000000%",
  "Date: x",
].join("\n");

test("parseFour reads every block of the log", () => {
  const b = parseFour(LOG);
  assert.equal(b.length, 2);
  assert.equal(b[0].trace, "V(out)");
  assert.equal(b[0].periods, "1");
  assert.equal(b[0].dc, -1.23e-5);
  assert.deepEqual(b[0].rows[1], { n: 2, freq: 2000, mag: 1e-3, norm: 1.001e-3, phase: 80.25, normPhase: 92.75 });
  assert.equal(b[0].thd, 0.1001);
  assert.equal(b[0].pf, 0.97);
  assert.equal(b[1].trace, "I(R1)");
  assert.equal(b[1].rows.length, 1);
  assert.equal(b[1].pf, undefined);
  assert.deepEqual(parseFour("no fourier here\n"), []);
});

test("measCsv: one row per run, exact text, quoted when needed", () => {
  const csv = measCsv({ vmax: [{ text: "1.2345678" }, { text: "2" }], "a,b": [{ text: "FAILED" }] });
  assert.equal(csv, 'step,vmax,"a,b"\n1,1.2345678,FAILED\n2,2,\n');
});

test("stepPlotPath: gaps for missing values, flat series get a range", () => {
  const p = stepPlotPath([1, null, 3, 4], 100, 50, 0)!;
  assert.equal(p.min, 1);
  assert.equal(p.max, 4);
  assert.equal(p.d, "M0.0,50.0M66.7,16.7L100.0,0.0");
  const f = stepPlotPath([2, 2], 100, 50, 0)!;
  assert.ok(f.min < 2 && f.max > 2);
  assert.equal(stepPlotPath([null, Number.NaN], 100, 50, 0), null);
});
