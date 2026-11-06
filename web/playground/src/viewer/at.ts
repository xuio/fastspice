// `V(x)@N` (run N of a .step plot) for trace expressions. Used by plot.ts (Scope's
// trace lookup and drawing) and expr.ts parses the suffix. Imports nothing from the viewer UI.
import type { RawPlot } from "fastspice";
import type { Dim, Lookup, Wave } from "../expr";
import { atRun, parseStepRef } from "./math";

const runs = (p: RawPlot) => (p.steps.length > 1 ? p.steps : [{ start: 0, end: p.points }]);

/**
 * Lookup of `name@N`: run N's values resampled onto every point's x (see math.ts atRun).
 * undefined when `name` has no `@N` suffix (the caller does its normal lookup), null when the
 * trace or run does not exist.
 */
export function stepLookup(p: RawPlot, name: string, dimOf: (i: number) => Dim): ReturnType<Lookup> | undefined {
  const ref = parseStepRef(name);
  if (ref.step == null) return undefined;
  const low = ref.name.toLowerCase();
  const i = p.variables.findIndex((v, k) => k > 0 && v.name.toLowerCase() === low);
  const rs = runs(p);
  if (i < 0 || ref.step > rs.length) return null;
  const wave: Wave = {
    re: atRun(p.x, p.columns[i], rs, ref.step - 1),
    im: p.imag ? atRun(p.x, p.imag[i], rs, ref.step - 1) : null,
  };
  return { wave, dim: dimOf(i) };
}

/** False when trace `t` is a single `name@N` reference and run `si` (0-based) is not run N. */
export function runShown(t: string, si: number): boolean {
  const n = parseStepRef(t).step;
  return n == null || n - 1 === si;
}
