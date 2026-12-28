// The eye kind of the Analyze view (analyze.ts) and its picture (eyeplot.ts).
import assert from "node:assert/strict";
import { test } from "node:test";
import type { AnalysisReports, EyeSignal } from "fastspice";
import { buildOptions, cellText, numbersIn, reportSections, verdictOf } from "./analyze.ts";
import { spiceNum } from "./command.ts";
import { eyeLevels, eyeOverlay, eyePixels, eyeShade } from "./eyeplot.ts";

const build = (v: Record<string, string>) => buildOptions("eye", v, ["V(rx)"], null, undefined, spiceNum);

test("eye options: signals, bit rate, mask text, the user's equaliser; none by default", () => {
  assert.deepEqual(build({}), { kind: "eye", opts: { signals: ["V(rx)"] } });
  assert.deepEqual(build({ signal: "V(p) - V(n) V(q)", freq: "5g", ctlePoles: "2.5g, 10g", ctlePeaking: "6", dfe: "30m,-5m", mask: "top 1\nbottom -1" }), {
    kind: "eye",
    opts: { signals: ["V(p)-V(n)", "V(q)"], freq: 5e9, ctle: { poles: [2.5e9, 10e9], gain: undefined, peaking: 6 }, dfe: [0.03, -0.005], mask: "top 1\nbottom -1" },
  });
  for (const bad of [{ ctlePoles: "1g" }, { ctlePoles: "1g,2g" }, { ctleZero: "1g" }, { ctlePoles: "1g,2g", ctleZero: "1g", ctlePeaking: "3" }, { ctleGain: "3" }, { dfe: "x" }, { freq: "1g", clock: "V(ck)" }]) {
    assert.ok("error" in build(bad), JSON.stringify(bad));
  }
});

const SIG = {
  name: "V(rx)",
  threshold: 0,
  opening: { sample_ui: 0.5 },
  mask: {
    regions: [
      { name: "polygon 1", hits: 2, polygon: [[0.3, 0], [0.5, 0.5], [0.7, 0]], limit: null },
      { name: "top", hits: 0, polygon: [], limit: 0.5 },
      { name: "bottom", hits: 0, polygon: [], limit: -3 },
    ],
  },
  grid: { level_lo: -1, level_hi: 1, time_bins: 2, level_bins: 3 },
} as unknown as EyeSignal;

test("the overlay lies where the grid has its levels and times", () => {
  const o = eyeOverlay(SIG);
  assert.ok(o);
  const near = (a: number, b: number) => assert.ok(Math.abs(a - b) < 1e-9, `${a} ${b}`);
  near(o.sample, 50);
  near(o.threshold ?? -1, 50);
  assert.deepEqual(o.regions.map((r) => r.hit), [true, false, false]);
  o.regions[0].points.flat().forEach((v, i) => near(v, [40, 50, 50, 25, 60, 50][i]));
  assert.deepEqual(o.regions[1].points, [[0, 0], [100, 0], [100, 25], [0, 25]]);
  // a limit outside the picture has no band in it
  assert.deepEqual(o.regions[2].points, [[0, 100], [100, 100], [100, 100], [0, 100]]);
  assert.equal(eyeOverlay({ ...SIG, grid: null }), null);
});

test("colours: three decades, no trace is transparent, the highest level on top", () => {
  assert.equal(eyeShade(0, 1), null);
  assert.equal(eyeShade(1, 1), 1);
  assert.equal(eyeShade(1e-9, 1), 0);
  assert.ok(Math.abs((eyeShade(0.1, 1) ?? 0) - 2 / 3) < 1e-12);
  // time bin 1, level bin 2 (the highest): the last column of the first row
  const px = eyePixels([0, 0, 0, 0, 0, 1], 2, 3, (u) => [200 * u, 1, 2]);
  assert.deepEqual([...px.slice(4, 8)], [200, 1, 2, 255]);
  assert.equal(px.reduce((a, b) => a + b, 0), 458);
});

test("labels: the middle of a symmetric range is 0, the equaliser's numbers are rounded", () => {
  assert.deepEqual(eyeLevels(-0.55, 0.55 + 4e-15), [0.55 + 4e-15, 0, -0.55]);
  assert.deepEqual(eyeLevels(-1, 3), [3, 1, -1]);
  assert.deepEqual(eyeLevels(1e-12, 3e-12), [3e-12, 2e-12, 1e-12]);
  // the text of fs-analysis `equalizer::describe`
  const eng = (v: number, u: string) => `${Number((v / 1e9).toPrecision(4))}G${u}`;
  assert.equal(
    numbersIn("CTLE gain -6 dB at DC, zero 2.5e9 Hz, poles 5e9 and 1e10 Hz, peaking 4.1234 dB at 5.982700972084029e10 Hz", eng),
    "CTLE gain -6 dB at DC, zero 2.5 GHz, poles 5G and 10 GHz, peaking 4.1234 dB at 59.83 GHz",
  );
});

test("the report shows whose equaliser it is; verdicts", () => {
  const rep = (options: object, summary: object) => ({ kind: "eye", options, summary, runs: [{ step: 1, status: "ok", signals: [], notices: [] }] }) as unknown as AnalysisReports["eye"];
  const eq = { equalizer: { note: "not the vendor's receiver", settings: "DFE taps 0.03" } };
  assert.deepEqual(reportSections(rep(eq, { runs: 1 }))[0].notices, ["DFE taps 0.03", "not the vendor's receiver"]);
  assert.deepEqual(reportSections(rep({}, { runs: 1 }))[0].notices, []);
  assert.deepEqual(verdictOf(rep(eq, { all_open: true, mask_pass: null })), { ok: true, text: "Eye open (behind your equaliser)" });
  assert.deepEqual(verdictOf(rep({}, { all_open: true, mask_pass: false, mask_hits: 3 })), { ok: false, text: "Mask: 3 bit(s) hit" });
  assert.deepEqual(verdictOf(rep({}, { all_open: false, mask_pass: null })), { ok: false, text: "Eye closed" });
  const eng = (v: number, u: string) => `${v}${u}`;
  assert.equal(cellText(0.1, "dfe.min_margin", eng), "0.1");
  assert.equal(cellText(1, "width", eng), "1s");
  assert.equal(cellText(100000, "bits", eng), "100000");
});
