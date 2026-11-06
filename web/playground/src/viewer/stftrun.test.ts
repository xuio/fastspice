// the spectrogram's run selection (one band per shown run, never mixed) and
// the restored defaults.
import assert from "node:assert/strict";
import { test } from "node:test";
import { RUN_BAND_CAP, bandRuns as pick } from "./runstate.ts";
import { fRange, stftPlan, stftPlanFor } from "./fft.ts";
import { mergeSettings } from "./settings.ts";
import { applyPaneCommand } from "./panespec.ts";
import { parseCommand } from "./command.ts";
import type { ViewSettings } from "./views";

// at.ts runShown: a `name@N` trace belongs to run N only (at.ts has runtime imports node cannot resolve)
const inRun = (t: string, si: number) => {
  const m = /@\s*(\d+)\s*$/.exec(t);
  return !m || Number(m[1]) - 1 === si;
};
const bandRuns = (n: number, hidden: Set<number>, names: string[], cap?: number) => pick(n, hidden, names, inRun, cap);

test("bandRuns: a plain plot has its only run", () => {
  assert.deepEqual(bandRuns(1, new Set([0]), ["V(a)"]), { runs: [0], more: 0 });
  assert.deepEqual(bandRuns(0, new Set(), ["V(a)"]), { runs: [], more: 0 });
});

test("bandRuns: every shown run, in order; hidden runs left out", () => {
  assert.deepEqual(bandRuns(3, new Set(), ["V(vds)"]), { runs: [0, 1, 2], more: 0 });
  assert.deepEqual(bandRuns(3, new Set([0, 2]), ["V(vds)"]), { runs: [1], more: 0 });
  assert.deepEqual(bandRuns(3, new Set([0, 1, 2]), ["V(vds)"]), { runs: [], more: 0 });
});

test("bandRuns: a name@N trace belongs to run N only", () => {
  assert.deepEqual(bandRuns(3, new Set(), ["V(vds)@2"]), { runs: [1], more: 0 });
  assert.deepEqual(bandRuns(3, new Set([1]), ["V(vds)@2"]), { runs: [], more: 0 });
  assert.deepEqual(bandRuns(3, new Set(), ["V(vds)@3", "V(g)@1"]), { runs: [0, 2], more: 0 });
});

test("bandRuns: at most RUN_BAND_CAP runs, the rest counted", () => {
  assert.equal(RUN_BAND_CAP, 4);
  assert.deepEqual(bandRuns(10, new Set([1]), ["V(x)"]), { runs: [0, 2, 3, 4], more: 5 });
  assert.deepEqual(bandRuns(10, new Set(), ["V(x)"], 2), { runs: [0, 1], more: 8 });
});

// ---- restored defaults

/** 0 .. 1 ms with SPICE-like steps: 50 ns, refined to 2 ns around an edge every 10 µs. */
function edgy(): Float64Array {
  const xs: number[] = [0];
  let t = 0;
  while (t < 1e-3) {
    const ph = t % 1e-5;
    t += ph < 2e-7 ? 2e-9 : 5e-8;
    xs.push(Math.min(t, 1e-3));
  }
  return Float64Array.from(xs);
}
const axis = { len: 0, overlap: 0.75, pad: 1, linF: false, fmin: 0, fmax: 0 };

test("automatic length = the default rule (1/50 of the range in mean steps), resampled at the fine step", () => {
  const x = edgy();
  const old = stftPlan(x[0], x[x.length - 1], x.length, { len: 0, overlap: 0.75, maxFrames: 800 })!;
  const pl = stftPlanFor(x, x[0], x[x.length - 1], axis, 800)!;
  assert.ok(Math.abs(pl.len - old.len) <= old.len * 1e-12, `len ${pl.len} vs the default rule ${old.len}`);
  assert.ok(pl.dt < old.dt, "fine resample step");
  // a zoom keeps the rule: 1/50 of the zoomed range (mean steps there)
  const z = stftPlanFor(x, 2e-4, 3e-4, axis, 800)!;
  assert.ok(z.len < pl.len && z.len > 1e-4 / 100 && z.len < 1e-4 / 25);
});

test("default f max = the Nyquist frequency of the mean step; fmax / autoHi override", () => {
  const x = edgy();
  const whole = stftPlanFor(x, x[0], x[x.length - 1], axis, 800)!;
  const meanDt = (x[x.length - 1] - x[0]) / (x.length - 1);
  const [lo, hi] = fRange(whole, axis);
  assert.ok(Math.abs(hi - 0.5 / meanDt) < 1e-6 * hi, `hi ${hi}`);
  assert.ok(hi < 0.5 / whole.dt);
  assert.equal(lo, 1 / whole.len);
  assert.deepEqual(fRange(whole, { ...axis, fmax: 1e6 }), [lo, 1e6]);
  assert.deepEqual(fRange(whole, axis, 2e6), [lo, 2e6]);
  assert.deepEqual(fRange(whole, { ...axis, linF: true }), [0, hi]);
});

test("stftAutoF persists; old saved settings (no new keys) load unchanged", () => {
  const d = { stftOverlap: 0.75 } as unknown as ViewSettings;
  mergeSettings(d, { stftAutoF: true, stftMasks: false });
  assert.equal(d.stftAutoF, true);
  assert.equal(d.stftMasks, false);
  const old = {} as ViewSettings;
  mergeSettings(old, { stftLen: 2e-5, stftOverlap: 0.5, stftDr: 100, stftLinF: true, fftWindow: "blackman" });
  assert.equal(old.stftLen, 2e-5);
  assert.equal(old.stftPreset, undefined);
  assert.equal(old.stftAutoF, undefined);
  mergeSettings(old, { stftAutoF: "yes" });
  assert.equal(old.stftAutoF, undefined);
});

test("stft command: masks= and fmax= reach the pane options", () => {
  const r = parseCommand("stft V(sw) masks=on fmax=auto");
  assert.ok(r.ok && r.cmd.kind === "stft");
  if (!r.ok || r.cmd.kind !== "stft") return;
  assert.equal(r.cmd.masks, true);
  assert.equal(r.cmd.fmax, "auto");
  const n = parseCommand("stft V(sw) masks=off fmax=50meg");
  assert.ok(n.ok && n.cmd.kind === "stft" && n.cmd.masks === false && n.cmd.fmax === 50e6);
  const q = parseCommand("stft V(sw) fmax=nyquist");
  assert.ok(q.ok && q.cmd.kind === "stft" && q.cmd.fmax === 0);
  assert.ok(!parseCommand("stft V(sw) masks=maybe").ok);
  assert.ok(!parseCommand("stft V(sw) fmax=x").ok);
  const set = { panes: [] } as unknown as ViewSettings;
  const pi = applyPaneCommand(set, ["V(sw)"], { type: "stft", trace: "V(sw)", pane: null, stft: { masks: true, fmax: "auto" } });
  assert.equal(typeof pi, "number");
  const po = set.paneOpts?.[pi as number];
  assert.equal(po?.stftMasks, true);
  assert.equal(po?.stftAutoF, true);
  assert.equal(po?.stftFmax, 0);
});
