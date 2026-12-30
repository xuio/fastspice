// Lines of a spectrum as stems with a dot (uPlot path builder), for the main plot and the panes.
import type uPlot from "uplot";

/** Series options for stems: from the bottom of the plot (`floor`, a dB scale) or from 0. */
export function stemOpts(floor: () => boolean): Partial<uPlot.Series> {
  return {
    width: 1.5,
    // no `show`: uPlot leaves the dots out where the lines stand closer than `space`
    points: { size: 4, space: 3.5 },
    paths: (u, i, from, to) => {
      const s = u.series[i], key = s.scale!, { min, max } = u.scales[key];
      const xs = u.data[0], ys = u.data[i], path = new Path2D();
      if (min != null && max != null) {
        const base = u.valToPos(floor() ? min : Math.min(max, Math.max(min, 0)), key, true);
        for (let k = from; k <= to; k++) {
          const y = ys[k];
          if (y == null || !Number.isFinite(y)) continue;
          const x = Math.round(u.valToPos(xs[k], "x", true));
          path.moveTo(x, base);
          path.lineTo(x, u.valToPos(y, key, true));
        }
      }
      return { stroke: path, fill: null, clip: null, band: null, gaps: null, flags: 0 } as unknown as uPlot.Series.Paths;
    },
  };
}
