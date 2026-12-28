// Options, report tables, verdicts and the Settled? hint of the Analyze view (analyze.ts).
import assert from "node:assert/strict";
import { test } from "node:test";
import { buildOptions, cellText, familyOf, kindsFor, numbersIn, reportSections, settledHint, unitOf, verdictOf } from "./analyze.ts";
import { spiceNum } from "./command.ts";

const eng = (v: number, u: string) => `${v}${u}`;

test("kinds follow the plot family", () => {
  assert.equal(familyOf([{ type: "time" }], false), "time");
  assert.equal(familyOf([{ type: "frequency" }], true), "ac");
  assert.equal(familyOf([{ type: "frequency" }], false), "freq");
  assert.equal(familyOf([{ type: "voltage" }], false), "other");
  assert.deepEqual(kindsFor("ac").map((k) => k.id), ["stability", "stats"]);
  assert.deepEqual(kindsFor("freq").map((k) => k.id), ["noise", "stats"]);
  assert.ok(kindsFor("time").some((k) => k.id === "settle") && !kindsFor("time").some((k) => k.id === "stability"));
});

test("options: SPICE numbers, window, steps; bad fields are reported, not dropped", () => {
  const ok = buildOptions("settle", { freq: "50k", cycles: "3" }, ["V(out)"], [1e-3, 2e-3], [2], spiceNum);
  assert.deepEqual(ok, { kind: "settle", opts: { signals: ["V(out)"], steps: [2], from: 1e-3, to: 2e-3, freq: 50e3, cycles: 3 } });
  const bad = buildOptions("settle", { freq: "fast", cycles: "1.5" }, ["V(out)"], null, undefined, spiceNum);
  assert.ok("error" in bad && /f: "fast"/.test(bad.error) && /Cycles: a positive integer/.test(bad.error));
  const none = buildOptions("jitter", {}, [], null, undefined, spiceNum);
  assert.ok("error" in none && /Show a trace/.test(none.error));
  const data = buildOptions("jitter", { data: "data" }, ["V(d)"], null, undefined, spiceNum);
  assert.ok("error" in data && /bit rate/.test(data.error));
});

test("options: power pairs (typed or from the shown V and I), noise bands, two tones, stats limits", () => {
  const auto = buildOptions("power", {}, ["V(in)", "I(R1)"], null, undefined, spiceNum);
  assert.ok("opts" in auto && (auto.opts.signals as string[])[0] === "p=V(in);I(R1)");
  const typed = buildOptions("power", { pairs: "in=V(l,n);-I(V1) out=V(o);I(Rl)", input: "in", output: "out", iec: "C" }, [], null, undefined, spiceNum);
  assert.ok("opts" in typed);
  assert.deepEqual(typed.opts.signals, ["in=V(l,n);-I(V1)", "out=V(o);I(Rl)"]);
  assert.equal((typed.opts as { iec61000_3_2?: string }).iec61000_3_2, "C");
  const half = buildOptions("power", { pairs: "in=V(a);I(b)", input: "in" }, [], null, undefined, spiceNum);
  assert.ok("error" in half && /both/.test(half.error));
  const nb = buildOptions("noise", { bands: "20-20k, 1k-10k" }, ["V(o)"], null, undefined, spiceNum);
  assert.ok("opts" in nb);
  assert.deepEqual((nb.opts as { bands: unknown }).bands, [[20, 20e3], [1e3, 10e3]]);
  const badBand = buildOptions("noise", { bands: "10k-1k" }, ["V(o)"], null, undefined, spiceNum);
  assert.ok("error" in badBand);
  const tones = buildOptions("distortion", { tones: "1k,1.1k" }, ["V(o)"], null, undefined, spiceNum);
  assert.ok("opts" in tones);
  assert.deepEqual((tones.opts as { tones: unknown }).tones, [1e3, 1.1e3]);
  const st = buildOptions("stats", { limits: "vout:4.9:5.1 gain::10" }, ["V(o)"], null, [1, 2], spiceNum);
  assert.ok("opts" in st);
  assert.deepEqual(st.opts.signals, []); // no trace metrics: .meas only
  assert.deepEqual((st.opts as { limits: unknown }).limits, [{ name: "vout", lo: 4.9, hi: 5.1 }, { name: "gain", lo: undefined, hi: 10 }]);
  const stab = buildOptions("stability", { negate: "neg" }, ["V(a)", "V(b)"], [1, 2], undefined, spiceNum);
  assert.deepEqual(stab, { kind: "stability", opts: { signals: ["V(a)"], negate: true } });
  // a .loopgain column is taken before the other shown traces, unless a ratio or a response is asked for
  const shown = ["V(a)", "loopgain(vp)"];
  const sig = (vals: Record<string, string>) => {
    const p = buildOptions("stability", vals, shown, null, undefined, spiceNum);
    assert.ok("opts" in p);
    return p.opts.signals;
  };
  assert.deepEqual(sig({}), ["loopgain(vp)"]);
  assert.deepEqual(sig({ denom: "V(b)" }), ["V(a)"]);
  assert.deepEqual(sig({ input: "response" }), ["V(a)"]);
});

const settle = (settled: boolean[], status: ("ok" | "failed")[] = settled.map(() => "ok" as const)) => ({
  format: "fastspice-analysis-1" as const,
  kind: "settle" as const,
  source: "x",
  options: {},
  runs: settled.map((s, i) => ({
    step: i + 1,
    label: null,
    status: status[i],
    error: status[i] === "failed" ? "no period" : null,
    settled: s,
    settle_time: s ? 1e-3 : null,
    cycles: status[i] === "ok" ? { count: 9, period: 1e-5, freq: 1e5, level: 0, hyst: 0, spread: 0, irregular: false, t0: 0, t1: 1 } : null,
    signals: [{ name: "V(out)", unit: "V", status: status[i], error: null, settled: s, settle_time: s ? 1e-3 : null, settled_cycles: 5, scale: 1, last_cycle: null, worst: s ? null : { metric: "mean", t: 2e-3, rel: 0.01 }, window: null }],
    notices: [],
  })),
  summary: { runs: settled.length, settled_runs: settled.filter(Boolean).length, all_settled: settled.every(Boolean), latest_settle_time: 1e-3 },
});

test("Settled? hint: settled, not settled, no period (no hint), unjudged runs do not make it unsettled", () => {
  assert.equal(settledHint(settle([true]), eng)?.state, "settled");
  assert.equal(settledHint(settle([true]), eng)?.text, "Settled 0.001s");
  const un = settledHint(settle([true, false]), eng);
  assert.equal(un?.state, "unsettled");
  assert.match(un!.title, /run 2: V\(out\) not settled \(worst mean 1.0 %/);
  assert.equal(settledHint(settle([false], ["failed"]), eng), null);
  const mixed = settledHint(settle([true, false], ["ok", "failed"]), eng);
  assert.equal(mixed?.state, "settled");
  assert.match(mixed!.title, /1 run without a period/);
});

test("report tables: summary key/values, per-run sections, few items transposed, many items as rows", () => {
  const rep = settle([true]);
  const secs = reportSections(rep);
  assert.equal(secs[0].title, "Summary");
  assert.ok(secs[0].tables[0].rows.some((r) => r.name === "all_settled" && r.cells[0] === true));
  const res = secs.find((s) => s.title === "Result")!;
  const sig = res.tables.find((t) => t.caption === "signals")!;
  assert.equal(sig.byField, true);
  assert.deepEqual(sig.head, ["", "V(out)"]);
  assert.ok(sig.rows.some((r) => r.name === "worst" || r.name === "settle_time"));
  // many items (e.g. IEC harmonics) -> one row per item, fields as columns
  const many = { kind: "power", summary: { runs: 1 }, runs: [{ step: 1, status: "ok", harmonics: Array.from({ length: 8 }, (_, i) => ({ order: i + 2, i: 0.1, limit: 1, pass: true })) }] };
  const t = reportSections(many as never)[1].tables.find((x) => x.caption === "harmonics")!;
  assert.equal(t.byField, false);
  assert.equal(t.rows[0].name, "H2");
  assert.deepEqual(t.head, ["", "order", "i", "limit", "pass"]);
});

test("cells: units by field name, counts plain, null and booleans", () => {
  assert.equal(unitOf("loop.phase_margin"), "°");
  assert.equal(unitOf("crossover_freq"), "Hz");
  assert.equal(unitOf("settle_time"), "s");
  assert.equal(unitOf("gain_margin"), "dB");
  assert.equal(cellText(null, "x", eng), "—");
  assert.equal(cellText(true, "x", eng), "yes");
  assert.equal(cellText(5, "runs", eng), "5");
  assert.equal(cellText(2e-3, "settle_time", eng), "0.002s");
});

test("verdicts", () => {
  assert.deepEqual(verdictOf(settle([true])), { ok: true, text: "Settled" });
  assert.equal(verdictOf(settle([false])).ok, false);
  assert.deepEqual(verdictOf({ kind: "power", summary: { iec_pass: null }, runs: [{ status: "ok" }] } as never), { ok: null, text: "" });
  assert.equal(verdictOf({ kind: "power", summary: { iec_pass: false }, runs: [] } as never).text, "IEC 61000-3-2: fail");
  assert.equal(verdictOf({ kind: "stability", summary: { all_pass: true }, runs: [{ status: "ok" }] } as never).ok, true);
  assert.equal(verdictOf({ kind: "jitter", summary: {}, runs: [{ status: "failed" }, { status: "ok" }] } as never).text, "1 of 2 runs failed");
});

test("raw floats in text lines and inline arrays get the engineering format", () => {
  const e = (v: number, u: string) => `<${Number(v.toPrecision(4))}${u}>`;
  assert.equal(numbersIn("ripple 4.973678196694943e-4 of max", e), "ripple <0.0004974> of max");
  assert.equal(numbersIn("used 12245.1171875, 25078000", e), "used <12250>, <25080000>");
  // short numbers, versions, names and indices stay as written
  assert.equal(numbersIn("H3 at 1.5 kHz, 12 cycles, v1.0.4, R12345, -0.25", e), "H3 at 1.5 kHz, 12 cycles, v1.0.4, R12345, -0.25");
  assert.equal(numbersIn("1e-3 of max", e), "<0.001> of max");
  const sec = reportSections({ kind: "jitter", summary: { used: [12245.1171875, 25078000] }, runs: [] } as never)[0];
  const row = sec.tables[0].rows.find((r) => r.name === "used")!;
  assert.equal(cellText(row.cells[0], "used", e), "<12250>, <25080000>");
  assert.equal(cellText(["a 1.234567", 3], "n", e), "a <1.235>, 3");
});

// the playground's eng() (plot.ts, not importable under node: uPlot): 4 digits, SI prefix glued to the unit
const SI: [number, string][] = [[1e12, "T"], [1e9, "G"], [1e6, "M"], [1e3, "k"], [1, ""], [1e-3, "m"], [1e-6, "µ"], [1e-9, "n"], [1e-12, "p"], [1e-15, "f"]];
const realEng = (v: number, unit: string) => {
  for (const [s, p] of SI) if (Math.abs(v) >= s * 0.9999) return `${Number((v / s).toPrecision(4))}${p}${unit}`;
  return `${v.toExponential(2)}${unit}`;
};

test("a unit after a raw float takes the SI prefix", () => {
  // the settle notice of the crystal example (fs-analysis settle.rs, Rust {:e})
  assert.equal(
    numbersIn("; the cycle at 4.973678196694943e-4 s differs in V(out) by 1.234e-3 of the scale 2.5e0 (tol 1e-3)", realEng),
    "; the cycle at 497.4 µs differs in V(out) by 1.234m of the scale 2.5 (tol 1m)",
  );
  assert.equal(numbersIn("f 1.23456789e6 Hz, 2.5e-3 V.", realEng), "f 1.235 MHz, 2.5 mV.");
  assert.equal(numbersIn("x 4.973678196694943e-4 sample", realEng), "x 497.4µ sample");
  assert.equal(numbersIn("1.5 s and 12 V stay", realEng), "1.5 s and 12 V stay");
});
