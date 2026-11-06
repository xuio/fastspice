// SVG export (D7), open .raw (D7)
import assert from "node:assert/strict";
import { test } from "node:test";
import { esc, plotSvg, tracePath } from "../src/svgexport.ts";
import { isRawName, RAW_OPEN_LIMIT, rawResult } from "../src/openraw.ts";

test("tracePath: one point per pixel column passes through unchanged", () => {
  const xs = [0, 10, 20], ys = [5, 6, 7];
  assert.equal(tracePath(3, (i) => xs[i], (i) => ys[i]), "M0 5L10 6L20 7");
});

test("tracePath: dense column keeps first, min, max, last in data order", () => {
  // all in column 0: first 5, max 9 (i=1) before min 1 (i=2), last 4
  const ys = [5, 9, 1, 4];
  assert.equal(tracePath(4, () => 0.2, (i) => ys[i]), "M0.2 5L0.2 9L0.2 1L0.2 4");
  // min before max
  const y2 = [5, 1, 9, 4];
  assert.equal(tracePath(4, () => 0.2, (i) => y2[i]), "M0.2 5L0.2 1L0.2 9L0.2 4");
});

test("tracePath: a gap (NaN) starts a new subpath; 1e6 points stay ~4 per column", () => {
  const ys = [1, NaN, 3];
  assert.equal(tracePath(3, (i) => i * 10, (i) => ys[i]), "M0 1M20 3");
  // spanGaps (stepped runs on a merged grid): a missing y is bridged, an x outside the range is not
  assert.equal(tracePath(3, (i) => i * 10, (i) => ys[i], true), "M0 1L20 3");
  assert.equal(tracePath(3, (i) => (i === 1 ? NaN : i * 10), (i) => i, true), "M0 0M20 2");
  const n = 1_000_000;
  const d = tracePath(n, (i) => (i / n) * 500, (i) => Math.sin(i / 50));
  const pts = (d.match(/[ML]/g) ?? []).length;
  assert.ok(pts <= 4 * 501 && pts > 500, `points ${pts}`);
});

test("plotSvg: escapes labels, clips traces, draws ticks and legend", () => {
  const svg = plotSvg({
    width: 400, height: 300, box: { left: 70, top: 10, width: 320, height: 240 }, title: "a<b & \"c\"",
    bg: "#fff", fg: "#222", gridColor: "#ccc",
    axes: [
      { side: 2, pos: 250, ticks: [{ at: 70, label: "0s" }, { at: 390, label: "1ms" }], label: "time (s)", grid: true },
      { side: 3, pos: 70, ticks: [{ at: 250, label: "0V" }], label: "V", grid: false },
    ],
    series: [{ label: "V(a)", stroke: "#f00", width: 1.25, d: "M70 250L390 10" }],
  });
  assert.match(svg, /^<svg xmlns="http:\/\/www.w3.org\/2000\/svg"/);
  assert.match(svg, /<title>a&lt;b &amp; &quot;c&quot;<\/title>/);
  assert.match(svg, /clip-path="url\(#fs-plot\)"/);
  assert.match(svg, /<path d="M70 250L390 10" stroke="#f00" stroke-width="1.25">/);
  assert.match(svg, />1ms<\/text>/);
  assert.match(svg, /rotate\(-90/);
  assert.match(svg, />V\(a\)<\/text>/);
  assert.equal(esc("<&>"), "&lt;&amp;&gt;");
});

const RAW = [
  "Title: test",
  "Date: x",
  "Plotname: Transient Analysis",
  "Flags: real",
  "No. Variables: 2",
  "No. Points: 3",
  "Variables:",
  "\t0\ttime\ttime",
  "\t1\tV(a)\tvoltage",
  "Values:",
  "0\t0",
  "\t1",
  "1\t1e-3",
  "\t2",
  "2\t2e-3",
  "\t3",
  "",
].join("\n");

test("open .raw: parsed into a run result without log or .meas", () => {
  assert.ok(isRawName("x.RAW") && !isRawName("x.raw.net"));
  const r = rawResult("x.raw", new TextEncoder().encode(RAW));
  assert.equal(r.exitCode, 0);
  assert.equal(r.plots.length, 1);
  assert.equal(r.waveform?.points, 3);
  assert.deepEqual(Object.keys(r.measAll), []);
  assert.match(r.stdout, /Transient Analysis \(3 points, 2 variables\)/);
  assert.throws(() => rawResult("bad.raw", new TextEncoder().encode("garbage")));
  assert.throws(() => rawResult("big.raw", { length: RAW_OPEN_LIMIT + 1 } as Uint8Array), /limit/);
});
