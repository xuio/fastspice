// Splitter maths (DOM-free, node:test imports it): size clamps and parsing stored sizes.

/** `v` within [min, max]; when the space is too small for both minimums, min wins. */
export function clampSize(v: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, v));
}

/** A stored size in px: a finite number > 0, else null (missing, corrupt, hand-edited). */
export function parseSize(raw: string | null): number | null {
  if (raw === null || raw.trim() === "") return null;
  const v = Number(raw);
  return Number.isFinite(v) && v > 0 && v < 1e5 ? v : null;
}

/** Stored pane shares for `n` panes: n finite positive numbers, normalised to sum 1; else null. */
export function parseShares(raw: string | null, n: number): number[] | null {
  if (raw === null || n < 1) return null;
  let a: unknown;
  try {
    a = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!Array.isArray(a) || a.length !== n || !a.every((v) => typeof v === "number" && Number.isFinite(v) && v > 0)) return null;
  const sum = (a as number[]).reduce((s, v) => s + v, 0);
  return (a as number[]).map((v) => v / sum);
}

/**
 * Moves the border between two neighbours of heights `a` and `b` by `delta` px (positive:
 * `a` grows). Their sum stays; neither gets below `min` (if both cannot, they split evenly).
 */
export function dragPair(a: number, b: number, delta: number, min: number): [number, number] {
  const total = a + b;
  if (total < 2 * min) return [total / 2, total / 2];
  const na = clampSize(a + delta, min, total - min);
  return [na, total - na];
}

/** Keyboard step for a splitter: arrows move 16 px, with Shift 64 px; other keys: null. */
export function keyStep(key: string, shift: boolean, horizontalBar: boolean): number | null {
  const d = shift ? 64 : 16;
  if (horizontalBar) return key === "ArrowDown" ? d : key === "ArrowUp" ? -d : null;
  return key === "ArrowRight" ? d : key === "ArrowLeft" ? -d : null;
}
