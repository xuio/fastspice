// the default spectrogram has the time columns of the earlier planner
// again, and the points per frame follow the shown f axis instead of the finest stored step.
import assert from "node:assert/strict";
import { test } from "node:test";
import { STFT_OVERSAMPLE, fRange, lowerBound, stftPlan, stftPlanFor, type StftPlan } from "./fft.ts";

/** 0 .. 1 ms, SPICE-like: 50 ns steps, refined to `fine` around an edge every 10 µs. */
function edgy(fine: number): Float64Array {
  const xs: number[] = [0];
  let t = 0;
  while (t < 1e-3) {
    t += t % 1e-5 < 2e-7 ? fine : 5e-8;
    xs.push(Math.min(t, 1e-3));
  }
  return Float64Array.from(xs);
}
const axis = { len: 0, overlap: 0.75, pad: 1, linF: false, fmin: 0, fmax: 0 };

/** The earlier planner: stftPlan over the stored points (mean step), maxFrames = pane width. */
function oldPlan(x: Float64Array, a: number, b: number, width: number): StftPlan {
  return stftPlan(a, b, Math.max(2, lowerBound(x, b) - lowerBound(x, a) + 1), { len: 0, overlap: 0.75, maxFrames: width })!;
}
const meanNy = (x: Float64Array) => (0.5 * (x.length - 1)) / (x[x.length - 1] - x[0]);

test("default plan: window, hop and frames of the earlier planner (full range, zoom, narrow pane)", () => {
  // 0.5 ns refinement: the fine-step frames had 65536 points, whose bins cut the frames to the cell budget
  const x = edgy(5e-10);
  const fTop = meanNy(x);
  const cases: [number, number, number][] = [
    [x[0], x[x.length - 1], 800],
    [2e-4, 3e-4, 800],
    [x[0], x[x.length - 1], 120],
  ];
  for (const [a, b, w] of cases) {
    const old = oldPlan(x, a, b, w);
    const pl = stftPlanFor(x, a, b, axis, w, undefined, fTop)!;
    const at = `[${a}, ${b}] w ${w}`;
    assert.ok(Math.abs(pl.len - old.len) <= old.len * 1e-9, `${at}: len ${pl.len} vs ${old.len}`);
    assert.ok(Math.abs(pl.hop - old.hop) <= old.hop * 1e-9, `${at}: hop ${pl.hop} vs ${old.hop}`);
    assert.equal(pl.frames, old.frames, at);
    assert.equal(pl.capped, old.capped, at);
  }
  // without the cap the full range lost frames to the cell budget
  const f1676 = stftPlanFor(x, x[0], x[x.length - 1], axis, 800)!;
  assert.equal(f1676.nwin, 65536);
  assert.ok(f1676.frames < oldPlan(x, x[0], x[x.length - 1], 800).frames);
});

test("points per frame: STFT_OVERSAMPLE x the Nyquist rate of the shown f max, between the mean-step and fine-step counts", () => {
  const x = edgy(5e-10);
  const fTop = meanNy(x);
  const a = x[0];
  const b = x[x.length - 1];
  const fine = stftPlanFor(x, a, b, axis, 800)!;
  const old = oldPlan(x, a, b, 800);
  const pl = stftPlanFor(x, a, b, axis, 800, undefined, fTop)!;
  assert.equal(STFT_OVERSAMPLE, 2);
  assert.ok(pl.nwin >= old.nwin && pl.nwin <= fine.nwin, `nwin ${pl.nwin}`);
  assert.ok(0.5 / pl.dt >= STFT_OVERSAMPLE * fTop * (1 - 1e-9), "resample Nyquist covers the oversampled f max");
  assert.ok(0.5 / pl.dt < 2 * STFT_OVERSAMPLE * fTop, "the smallest such power of two");
  // the frozen axis is unchanged by the cap
  assert.deepEqual(fRange(pl, axis), fRange(fine, axis));
  // a low f max never goes below the mean-step count; a high one never above the fine-step count
  assert.equal(stftPlanFor(x, a, b, axis, 800, undefined, 1)!.nwin, old.nwin);
  assert.equal(stftPlanFor(x, a, b, axis, 800, undefined, 1e15)!.nwin, fine.nwin);
  // a coarse run (fine count <= the cap) keeps its fine-step frames
  const y = edgy(4e-8);
  assert.equal(stftPlanFor(y, y[0], y[y.length - 1], axis, 800, undefined, meanNy(y))!.nwin, stftPlanFor(y, y[0], y[y.length - 1], axis, 800)!.nwin);
});
