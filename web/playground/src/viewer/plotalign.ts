// The plot areas of all panes that share one x axis (waveform panes,
// spectrogram bands) start and end at the same screen x, so one time value sits at the same x in
// every pane. Each pane's y axes / colour bar take a different width; the narrower ones get extra
// host padding (left and right) until every plot area matches the innermost edges.
import type uPlot from "uplot";

/** One plot area as measured on screen plus the extra host padding already applied to it. */
export interface PlotEdge {
  left: number;
  right: number;
  padL: number;
  padR: number;
}

/** Below this common plot width the panes are left unaligned (a pane too narrow to share). */
export const MIN_SHARED_WIDTH = 40;

/**
 * Extra left / right padding per plot so all plot areas share the innermost left and right
 * edges. "Natural" edges = measured edges with the current extra padding taken out, so the
 * result does not depend on what was applied before (repeated calls converge in one step).
 */
export function alignPads(edges: readonly PlotEdge[]): { padL: number; padR: number }[] {
  const nat = edges.map((e) => ({ l: e.left - e.padL, r: e.right + e.padR }));
  if (nat.length < 2) return nat.map(() => ({ padL: 0, padR: 0 }));
  const L = Math.max(...nat.map((n) => n.l));
  const R = Math.min(...nat.map((n) => n.r));
  if (!(R - L >= MIN_SHARED_WIDTH)) return nat.map(() => ({ padL: 0, padR: 0 }));
  return nat.map((n) => ({ padL: L - n.l, padR: n.r - R }));
}

interface Applied {
  baseL: number;
  baseR: number;
  padL: number;
  padR: number;
}
const applied = new WeakMap<HTMLElement, Applied>();

/**
 * Align the plot areas of the given charts (hidden ones are skipped). The padding goes on each
 * chart's host element; the hosts' ResizeObservers (watchFit) then refit the charts, whose
 * setSize/draw hooks call this again, which is then a no-op (|change| <= 0.5 px).
 */
export function alignPlots(us: readonly uPlot[]): void {
  const live = us.filter((u) => u.root.isConnected && u.root.parentElement && u.over.getBoundingClientRect().width > 0);
  const hosts = live.map((u) => u.root.parentElement as HTMLElement);
  const state = hosts.map((h) => {
    let a = applied.get(h);
    if (!a) {
      const cs = getComputedStyle(h);
      a = { baseL: parseFloat(cs.paddingLeft) || 0, baseR: parseFloat(cs.paddingRight) || 0, padL: 0, padR: 0 };
      applied.set(h, a);
    }
    return a;
  });
  const pads = alignPads(
    live.map((u, i) => {
      const r = u.over.getBoundingClientRect();
      return { left: r.left, right: r.right, padL: state[i].padL, padR: state[i].padR };
    }),
  );
  pads.forEach((p, i) => {
    const a = state[i];
    const h = hosts[i];
    if (Math.abs(p.padL - a.padL) > 0.5) {
      a.padL = p.padL;
      h.style.paddingLeft = `${a.baseL + p.padL}px`;
    }
    if (Math.abs(p.padR - a.padR) > 0.5) {
      a.padR = p.padR;
      h.style.paddingRight = `${a.baseR + p.padR}px`;
    }
  });
}
