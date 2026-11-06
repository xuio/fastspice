// EMC helpers: limit lines, dBuV, peak markers (node --test, no DOM). The receiver is the
// engine's (fs-emi), tested in the crate and by the web package's Fastspice.emi test.
import assert from "node:assert/strict";
import { test } from "node:test";
import { dbuOfPeak, hasAvgLimit, isLimitClass, LIMIT_RANGE, limitAt, peakMarkers, type FinalRow } from "./emc.ts";

const near = (a: number, b: number, tol: number, what: string) => assert.ok(Math.abs(a - b) <= tol, `${what}: ${a.toFixed(3)} vs ${b} (tol ${tol})`);

test("CISPR 32 Class B / A limits", () => {
  assert.deepEqual(limitAt("cispr32b", 150e3), { qp: 66, avg: 56 });
  const f499 = limitAt("cispr32b", 499e3)!;
  near(f499.qp, 56 + 10 * (1 - Math.log10(499 / 150) / Math.log10(500 / 150)), 1e-9, "B QP 499k");
  near(f499.qp, 56.0, 0.02, "B QP 499k ~56");
  near(f499.avg!, 46.0, 0.02, "B AVG 499k ~46");
  near(limitAt("cispr32b", 274e3)!.qp, 61, 0.05, "B QP at the log mid-point");
  assert.deepEqual(limitAt("cispr32b", 500e3), { qp: 56, avg: 46 });
  assert.deepEqual(limitAt("cispr32b", 5e6), { qp: 56, avg: 46 });
  assert.deepEqual(limitAt("cispr32b", 5.01e6), { qp: 60, avg: 50 });
  assert.deepEqual(limitAt("cispr32b", 30e6), { qp: 60, avg: 50 });
  assert.equal(limitAt("cispr32b", 149e3), null);
  assert.equal(limitAt("cispr32b", 30.1e6), null);
  assert.deepEqual(limitAt("cispr32a", 150e3), { qp: 79, avg: 66 });
  assert.deepEqual(limitAt("cispr32a", 499e3), { qp: 79, avg: 66 });
  assert.deepEqual(limitAt("cispr32a", 500e3), { qp: 73, avg: 60 });
  assert.deepEqual(limitAt("cispr32a", 30e6), { qp: 73, avg: 60 });
  near(dbuOfPeak(Math.SQRT2 * 1e-3), 60, 1e-9, "1 mV RMS = 60 dBuV");
});

test("IEC 61000-6-3:2026 below 150 kHz: QP table points, log-f interpolation, no AVG limit", () => {
  const c = "iec61000-6-3-lf" as const;
  assert.deepEqual(limitAt(c, 9e3), { qp: 120.5, avg: null });
  assert.deepEqual(limitAt(c, 50e3), { qp: 104, avg: null }, "break: the lower limit applies");
  assert.deepEqual(limitAt(c, 150e3), { qp: 80, avg: null });
  near(limitAt(c, 49_999.999)!.qp, 110, 1e-6, "9-50 kHz segment end");
  // same reference values as the fs-emi test (computed independently)
  for (const [f, l] of [
    [20e3, 115.61060269654205],
    [30e3, 113.12787145222141],
    [Math.sqrt(9e3 * 50e3), 115.25],
    [Math.sqrt(50e3 * 150e3), 92],
    [100e3, 88.85768591428503],
  ]) {
    near(limitAt(c, f)!.qp, l, 1e-9, `LF QP ${f}`);
    assert.equal(limitAt(c, f)!.avg, null);
  }
  assert.equal(limitAt(c, 8.99e3), null);
  assert.equal(limitAt(c, 150.01e3), null);
  assert.deepEqual(LIMIT_RANGE[c], [9e3, 150e3]);
  assert.ok(!hasAvgLimit(c) && hasAvgLimit("cispr32b") && hasAvgLimit("cispr32a"));
  assert.ok(isLimitClass(c) && !isLimitClass("off") && !isLimitClass("fcc"));
  // a row without an AVG limit: the marker sits on QP even with a huge AVG reading
  const row: FinalRow = { f: 30e3, qp: 90, qpLimit: 113.1, qpMargin: 23.1, av: 200, avLimit: null, avMargin: null, pass: true };
  assert.deepEqual(
    peakMarkers([row]).map((m) => [m.det, m.n]),
    [["QP", 1]],
  );
});


test("peakMarkers: numbered by margin (1 = worst), deciding detector, row order kept", () => {
  const row = (f: number, qp: number | null, qpLimit: number, av: number | null, avLimit: number): FinalRow => {
    const qpMargin = qp == null ? null : qpLimit - qp;
    const avMargin = av == null ? null : avLimit - av;
    return { f, qp, qpLimit, qpMargin, av, avLimit, avMargin, pass: Math.min(qpMargin ?? Infinity, avMargin ?? Infinity) >= 0 };
  };
  // rows sorted by frequency, as finalTable returns them
  const rows = [
    row(200e3, 50, 64, 45, 54), // QP margin 14, AVG 9 -> AVG decides, 9
    row(1e6, 60, 56, 40, 46), // QP -4 (over), AVG 6 -> QP, -4
    row(3e6, 50, 56, 40, 46), // QP 6, AVG 6 -> tie: QP, 6
    row(10e6, 50, 60, 41, 50), // QP 10, AVG 9 -> AVG, 9 (ties 200 kHz on margin: lower f first)
    row(20e6, null, 60, null, 50), // no reading: no marker
  ];
  const m = peakMarkers(rows);
  assert.deepEqual(
    m.map((x) => [x.row, x.n, x.det, x.margin]),
    [
      [0, 3, "AVG", 9],
      [1, 1, "QP", -4],
      [2, 2, "QP", 6],
      [3, 4, "AVG", 9],
    ],
  );
  assert.equal(m[1].reading, 60);
  assert.equal(m[1].limit, 56);
  assert.equal(m[0].reading, 45);
  // only one detector scanned: markers use it
  const avOnly = peakMarkers([row(1e6, null, 56, 50, 46), row(2e6, null, 56, 30, 46)]);
  assert.deepEqual(avOnly.map((x) => [x.n, x.det]), [[1, "AVG"], [2, "AVG"]]);
  assert.equal(peakMarkers([]).length, 0);
  // the same rows give the same numbers (stable)
  assert.deepEqual(peakMarkers(rows).map((x) => x.n), m.map((x) => x.n));
});
