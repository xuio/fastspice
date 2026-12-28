// The picture of an `eye` report (fs-analysis through `Fastspice.analyze`), pure part (no
// DOM, no runtime imports: node tests). Every number, the density grid and the mask outline
// (margin included) come from the engine; here they only get a place and a colour.
import type { EyeSignal } from "fastspice";

/** The time axis of the grid in UI (the engine's `time_range_ui`). */
export const EYE_X: [number, number] = [-0.5, 1.5];
/** Decades of density the colours span. */
export const EYE_DECADES = 3;

/** Colour position 0..1 of density `d` (logarithmic, EYE_DECADES below the largest `max`), or
 * null where no trace passes. */
export function eyeShade(d: number, max: number): number | null {
  if (!(d > 0) || !(max > 0)) return null;
  return Math.min(1, Math.max(0, 1 + Math.log10(d / max) / EYE_DECADES));
}

/** RGBA pixels of a grid, `nt` wide and `nl` high, highest level on top; no trace: transparent. */
export function eyePixels(values: ArrayLike<number>, nt: number, nl: number, ramp: (u: number) => [number, number, number]): Uint8ClampedArray {
  let max = 0;
  for (let i = 0; i < nt * nl; i++) if (values[i] > max) max = values[i];
  const px = new Uint8ClampedArray(nt * nl * 4);
  for (let t = 0; t < nt; t++) {
    for (let l = 0; l < nl; l++) {
      const u = eyeShade(values[t * nl + l], max);
      if (u == null) continue;
      const i = ((nl - 1 - l) * nt + t) * 4;
      px.set(ramp(u), i);
      px[i + 3] = 255;
    }
  }
  return px;
}

/** The levels labelled beside the picture, top to bottom. The middle of a range symmetric about
 * zero is 0, not the rounding residue of its ends. */
export function eyeLevels(lo: number, hi: number): [number, number, number] {
  const mid = 0.5 * (lo + hi);
  return [hi, Math.abs(mid) < 1e-9 * (hi - lo) ? 0 : mid, lo];
}

export interface EyeOverlay {
  /** Mask regions in percent of the picture (x right, y down); a limit is the forbidden band. */
  regions: { name: string; hit: boolean; points: [number, number][] }[];
  /** The sampling time and the threshold, in percent. */
  sample: number;
  threshold: number | null;
}

/** Where the mask, the sampling point and the threshold lie on the picture of `s`. */
export function eyeOverlay(s: EyeSignal): EyeOverlay | null {
  const g = s.grid;
  if (!g || !(g.level_hi > g.level_lo)) return null;
  const x = (u: number) => (100 * (u - EYE_X[0])) / (EYE_X[1] - EYE_X[0]);
  const y = (v: number) => (100 * (g.level_hi - v)) / (g.level_hi - g.level_lo);
  const regions = (s.mask?.regions ?? []).map((r) => {
    let points: [number, number][] = r.polygon.map(([u, v]) => [x(u), y(v)]);
    if (r.limit != null) {
      const at = Math.min(100, Math.max(0, y(r.limit)));
      const end = r.name === "top" ? 0 : 100;
      points = [[0, end], [100, end], [100, at], [0, at]];
    }
    return { name: r.name, hit: r.hits > 0, points };
  });
  return { regions, sample: x(s.opening.sample_ui), threshold: s.threshold == null ? null : y(s.threshold) };
}
