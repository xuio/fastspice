// Chart-to-host fitting maths, DOM-free so node:test can check it (plot.ts wires it to uPlot).

/** What the fit loop reads from and writes to a chart. */
export interface FitTarget {
  /** Current canvas-box size (uPlot width/height). */
  width(): number;
  height(): number;
  /** Measured DOM heights: the whole chart root and its canvas box (.u-wrap). */
  rootHeight(): number;
  wrapHeight(): number;
  /** Resize; must be applied to the DOM before it returns (uPlot: inside `batch`). */
  setSize(width: number, height: number): void;
}

/**
 * Canvas-box height for a host content height `hostH`, given the measured root and .u-wrap
 * heights (everything in the root outside the wrap keeps its size), never below `minH`.
 */
export function chartHeight(hostH: number, rootH: number, wrapH: number, minH: number): number {
  const outside = Math.max(0, rootH - wrapH);
  return Math.max(minH, Math.floor(hostH - outside));
}

/**
 * Fits a chart into a host content box of `w` x `h`. The legend can re-wrap at the new width
 * (its height changes), so this settles in up to three passes. Returns the number of resizes.
 */
export function fitPasses(t: FitTarget, w: number, h: number, minH: number): number {
  let n = 0;
  for (let pass = 0; pass < 3; pass++) {
    const W = Math.max(200, Math.floor(w));
    const H = chartHeight(h, t.rootHeight(), t.wrapHeight(), minH);
    if (W === t.width() && H === t.height()) break;
    t.setSize(W, H);
    n++;
  }
  return n;
}
