// command window parser and measurement math (node --test, type stripping; no DOM).
import assert from "node:assert/strict";
import { test } from "node:test";
import { commandText, fourier, isCommand, measure, parseCommand, rangeStats, spiceNum, tokenize, type Command } from "./command.ts";

const ok = (line: string): Command => {
  const r = parseCommand(line);
  assert.ok(r.ok, `expected ok: ${line} -> ${r.ok ? "" : r.error}`);
  return r.cmd;
};
const err = (line: string): string => {
  const r = parseCommand(line);
  assert.ok(!r.ok, `expected an error: ${line}`);
  return r.error;
};

test("plain expressions stay trace expressions; command words are recognised", () => {
  assert.deepEqual(ok("V(out)*I(R1)"), { kind: "trace", expr: "V(out)*I(R1)" });
  assert.deepEqual(ok("  rmsout "), { kind: "trace", expr: "rmsout" });
  assert.equal(isCommand("fft V(x)"), true);
  assert.equal(isCommand("V(fft)"), false);
  assert.equal(isCommand("max(V(a),V(b))"), false);
  assert.deepEqual(ok("help"), { kind: "help" });
  assert.deepEqual(ok("?"), { kind: "help" });
  assert.deepEqual(ok("clear"), { kind: "clear" });
});

test("spice numbers and tokenizer", () => {
  assert.equal(spiceNum("1m"), 1e-3);
  assert.ok(Math.abs(spiceNum("2.5u")! - 2.5e-6) < 1e-20);
  assert.equal(spiceNum("1meg"), 1e6);
  assert.equal(spiceNum("10k"), 1e4);
  assert.equal(spiceNum("1ms"), 1e-3);
  assert.equal(spiceNum("V(x)"), null);
  assert.deepEqual(tokenize('fft V(a, b) "V(c) - V(d)" 1m'), ["fft", "V(a, b)", "V(c) - V(d)", "1m"]);
  assert.deepEqual(tokenize('rms "x'), { error: "unclosed quote" });
});

test("fft: defaults, options, range, pane", () => {
  assert.deepEqual(ok("fft V(out)"), { kind: "fft", type: "fft", trace: "V(out)", window: "hann", n: 0, range: null, pane: null });
  assert.deepEqual(ok("FFT V(out) window=rect n=4096 1m 2m pane=2"), { kind: "fft", type: "fft", trace: "V(out)", window: "rect", n: 4096, range: [1e-3, 2e-3], pane: 1 });
  assert.deepEqual(ok("emc V(lisn) pane=new"), { kind: "fft", type: "emc", trace: "V(lisn)", window: "hann", n: 0, range: null, pane: null });
  assert.match(err("fft"), /trace/);
  assert.match(err("fft V(x) window=kaiser"), /window=kaiser/);
  assert.match(err("fft V(x) n=1000"), /power of two/);
  assert.match(err("fft V(x) 2m 1m"), /after its start/);
  assert.match(err("fft V(x) 1m"), /two numbers/);
  assert.match(err("fft V(x) pane=0"), /pane number/);
  assert.match(err("fft V(x) foo=1"), /unknown option foo=/);
  assert.match(err("emc V(x) window=rect"), /unknown option window=/);
});

test("plot and measurements", () => {
  assert.deepEqual(ok("plot I(L1) pane=1"), { kind: "plot", trace: "I(L1)", pane: 0 });
  assert.match(err("plot"), /one trace/);
  assert.deepEqual(ok("rms V(out)"), { kind: "meas", fn: "rms", trace: "V(out)", range: null });
  assert.deepEqual(ok("integ I(R1) 0 1m"), { kind: "meas", fn: "integ", trace: "I(R1)", range: [0, 1e-3] });
  for (const f of ["avg", "min", "max", "pp"]) assert.equal((ok(`${f} V(a)`) as { fn: string }).fn, f);
  assert.match(err("rms"), /give a trace/);
  assert.match(err("pp V(a) 1m x"), /x is not a number/);
});

test("four: .four order, options and range", () => {
  assert.deepEqual(ok("four 1k V(out)"), { kind: "four", f0: 1000, trace: "V(out)", nharm: 9, nper: 1, range: null });
  assert.deepEqual(ok("four 1k 5 3 V(out)"), { kind: "four", f0: 1000, trace: "V(out)", nharm: 5, nper: 3, range: null });
  assert.deepEqual(ok("thd 50 nharm=20 V(o) 0 0.1"), { kind: "four", f0: 50, trace: "V(o)", nharm: 20, nper: 1, range: [0, 0.1] });
  assert.match(err("four V(out)"), /fundamental frequency/);
  assert.match(err("four 1k"), /give a trace/);
  assert.match(err("four 1k 5 V(o) nharm=4"), /twice/);
  assert.match(err("four 1k V(o) nharm=0"), /whole number/);
  assert.match(err("four 1k V(o) 0 1m nper=2"), /either nper or a range/);
});

test("commandText round-trips stored measurement commands", () => {
  for (const line of ["rms V(out) 0.001 0.002", "pp \"V(a) - V(b)\"", "four 1000 9 1 V(out)", "four 50 3 V(o) 0 0.1"]) {
    const c = ok(line);
    assert.deepEqual(ok(commandText(c)), c);
  }
});

const sine = (n: number, f: number, t1: number, parts: [number, number, number][], dc = 0) => {
  const x = new Float64Array(n);
  const y = new Float64Array(n);
  for (let i = 0; i < n; i++) {
    const t = (t1 * i) / (n - 1);
    x[i] = t;
    y[i] = dc + parts.reduce((s, [k, a, ph]) => s + a * Math.sin(2 * Math.PI * k * f * t + (ph * Math.PI) / 180), 0);
  }
  return { x, y };
};

test("measurements: integral based rms / avg, clipped range, min / max / pp, integ", () => {
  const x = [0, 1, 2];
  const y = [0, 2, 0];
  assert.equal(measure("integ", x, y), 2);
  assert.equal(measure("avg", x, y), 1);
  assert.ok(Math.abs(measure("rms", x, y)! - Math.sqrt(4 / 3)) < 1e-12);
  assert.equal(measure("max", x, y, 0, 0.5), 1); // interpolated at the range end
  assert.equal(measure("pp", x, y), 2);
  assert.equal(measure("min", x, y, 0.5, 1.5), 1);
  assert.equal(measure("rms", x, y, 5, 6), null);
  assert.deepEqual(rangeStats([0, 1], [NaN, NaN]), null);
  const s = sine(20001, 1000, 10e-3, [[1, 2, 0]], 0.5);
  assert.ok(Math.abs(measure("rms", s.x, s.y)! - Math.sqrt(0.25 + 2)) < 1e-5); // linear interpolation of the sine: ~1e-6
  assert.ok(Math.abs(measure("avg", s.x, s.y)! - 0.5) < 1e-6);
});

test("four: amplitudes, sine-reference phase, THD; errors when the data is short", () => {
  const s = sine(50001, 1000, 5e-3, [[1, 1, 0], [2, 0.1, 30], [3, 0.05, -45]], 0.2);
  const r = fourier(s.x, s.y, 1000, 9, 1);
  assert.ok(typeof r !== "string");
  assert.ok(Math.abs(r.dc - 0.2) < 1e-6);
  assert.ok(Math.abs(r.h[0].amp - 1) < 1e-5);
  assert.ok(Math.abs(r.h[0].phase) < 0.01, `phase ${r.h[0].phase}`);
  assert.ok(Math.abs(r.h[1].amp - 0.1) < 1e-5);
  assert.ok(Math.abs(r.h[1].phase - 30) < 0.05, `phase ${r.h[1].phase}`);
  assert.ok(Math.abs(r.h[2].phase + 45) < 0.05, `phase ${r.h[2].phase}`);
  assert.ok(Math.abs(r.thd - 100 * Math.hypot(0.1, 0.05)) < 1e-3);
  assert.ok(Math.abs(r.t0 - 4e-3) < 1e-12 && r.t1 === 5e-3);
  // a range: the whole periods that fit, ending at its end
  const q = fourier(s.x, s.y, 1000, 3, 1, [0.5e-3, 3e-3]);
  assert.ok(typeof q !== "string" && Math.abs(q.t0 - 1e-3) < 1e-12 && Math.abs(q.thd - 100 * Math.hypot(0.1, 0.05)) < 1e-3);
  assert.match(fourier(s.x, s.y, 1000, 9, 6) as string, /shorter/);
  assert.match(fourier(s.x, s.y, 100, 9, 1, [0, 1e-3]) as string, /less than one period/);
});
