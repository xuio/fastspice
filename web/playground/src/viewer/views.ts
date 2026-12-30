// Alternative plot views shown instead of the main chart: AC Bode (phase or group
// delay on the right axis), Nyquist and Cartesian (Re/Im). FFT and panes are in fftview.ts and
// panes.ts. Each view renders into a host element and returns its cleanup function.
import type { EdgeOpts } from "./edge";
import type { RawPlot } from "fastspice";
import uPlot from "uplot";
import { buildData, perTrace, registerInfo, sizeOf, stepRanges, ticks, traceColor, waveOf, type PerRun } from "./chart";
import type { SeriesInfo } from "./adapter";
import { areaZoomOpts, attachAreaZoom, isViewZoomed } from "./areazoom";
import { planSeries } from "./selection";
import { watchFit } from "../plot";
import { isHb } from "../hb";
import { exactXRange } from "../zoom";
import { cursors, type CursorChart } from "../cursorbox";
import { groupDelay, unwrappedPhase } from "./math";
import type { ViewerCtx } from "./index";
import type { XySettings } from "./xy";
import type { PaneOpts } from "./settings";

/** How a pane shows an AC result: magnitude (dB), phase (°) or both (phase dashed, right axis). */
export type PaneAc = "db" | "phase" | "both";

export interface ViewSettings {
  view: string;
  bodeRight: "phase" | "gd";
  /** AC results in panes: per pane magnitude (dB), phase (°) or both (default dB). */
  paneAc?: PaneAc[];
  fftWindow: string;
  /** FFT points (power of two), 0 = automatic. */
  fftN: number;
  /** "hint": the example's window fftT. */
  fftRange: "all" | "visible" | "hint";
  /** FFT window [t0, t1] from an example's view hint. */
  fftT?: [number, number];
  /** FFT unit: dB of the sine peak, or dBuV / dBuA RMS per line. */
  fftUnit?: "db" | "dbu";
  /** Limit lines (dBuV only). */
  fftLimits?: "off" | "cispr32b" | "cispr32a" | "iec61000-6-3-lf";
  /** Emulated EMI receiver instead of FFT lines (dBuV only), with these detectors. */
  fftRx?: boolean;
  fftDet?: string[];
  /** Add CM / DM of the LISN pair fftLisn = [L, N] (else the first two traces). */
  fftCmDm?: boolean;
  /** Numbered peak markers (the final-table points) on the receiver chart, like an EMI receiver. */
  fftPeaks?: boolean;
  fftLisn?: [string, string];
  /** Spectrogram (stftview.ts; window kind and unit: fftWindow / fftUnit): window length in s (0 = auto). */
  stftLen?: number;
  /** Frame overlap 0 / 0.5 / 0.75 / 0.875 (default 0.75). */
  stftOverlap?: number;
  /** Colour range in dB below the maximum (default 80). */
  stftDr?: number;
  /** Frequency range in Hz, 0 = auto (first bin / Nyquist of the resample step). */
  stftFmin?: number;
  stftFmax?: number;
  /** Linear frequency axis (default log). */
  stftLinF?: boolean;
  /** Short-time spectrum of the window centred on the time cursor. */
  stftAtCursor?: boolean;
  /** Spectrogram window (default bh4; the FFT pane keeps fftWindow). */
  stftWindow?: string;
  /** Resolution preset (settings.ts STFT_PRESETS; default "auto"). */
  stftPreset?: "auto" | "edges" | "harmonics" | "b9k" | "cd120k" | "custom";
  /** Show: level, level above the local floor (narrowband emphasis), change vs the time median. */
  stftShow?: "level" | "floor" | "change";
  /** Custom resolution bandwidth (Hz; length = window ENBW / RBW), 0 = use stftLen. */
  stftRbw?: number;
  /** Pixel pooling: power mean (RBW-consistent, default) or max (peak-hold). */
  stftPool?: "mean" | "max";
  /** Zero padding factor 1 / 2 / 4 / 8 (default 1). */
  stftPad?: number;
  /** Kaiser window beta (default 9). */
  stftBeta?: number;
  /** Colour scale: relative to the maximum, absolute (top = stftTop), or margin to the CISPR 32 class B QP limit. */
  stftScale?: "rel" | "abs" | "limit";
  /** Top of the absolute colour scale (dB or dBµV). */
  stftTop?: number;
  /** Narrowband markers: peaks this many dB above the local floor (0 = off; default 10). */
  stftMarks?: number;
  /** Validity masks (unresolved f, below 1 / length, below the numerical floor; default on). */
  stftMasks?: boolean;
  /** automatic f-max (content above the numerical floor) instead of the mean-step Nyquist frequency. */
  stftAutoF?: boolean;
  /** Edge ringing pane (edgeview.ts): trigger, detection, gate and fit options. */
  edge?: Partial<EdgeOpts>;
  /** Trace lists of the plot panes. */
  panes: string[][];
  /** View type per pane (panespec.ts PaneType; default "wave"). */
  paneViews?: string[];
  /** View options per pane (FFT window, unit, limits, XY ...; panespec.ts PANE_KEYS). */
  paneOpts?: PaneOpts[];
  measureOpen: boolean;
  /** the active run tab of one deck (key = runstate.ts runKeyHash of its text); absent = All. */
  runTab?: { key: string; run: number };
  /** per pane header state (collapsed to its header, settings drawer open), by pane index. */
  paneUi?: PaneUi[];
  /** the maximized pane (the others hidden; Esc restores), absent = none. */
  paneMax?: number;
  measureRange: "all" | "visible";
  /** Command window measurements (command.ts text of rms / avg / ... / four), shown in the Measure panel. */
  cmds?: string[];
  /** XY view: X and Y traces, equal aspect (xy.ts). */
  xy?: XySettings;
  /** Analyze view (analyzeview.ts): the analysis, its field texts by "kind.field", the window. */
  analyzeKind?: string;
  analyzeVals?: Record<string, string>;
  analyzeRange?: "all" | "visible";
}

/** one pane's header state. */
export interface PaneUi {
  collapsed?: boolean;
  settings?: boolean;
}

export interface View {
  id: string;
  label: string;
  available(p: RawPlot): boolean;
  render(host: HTMLElement, p: RawPlot, ctx: ViewerCtx): ViewRender;
}

/**
 * A view render's cleanup. `update` (optional) applies a selection change (traces, runs) to
 * the render's charts in place; false = it cannot (the viewer renders the view again).
 */
export type ViewRender = (() => void) & { update?: () => boolean };

export function withUpdate(cleanup: () => void, update: () => boolean): ViewRender {
  return Object.assign(() => cleanup(), { update });
}

/** A chart from mountChart. */
export interface MountedChart {
  u: uPlot;
  destroy: () => void;
  /**
   * New series list and data for the same chart: series are matched by label,
   * removed ones deleted, new ones inserted, kept ones untouched; zoom, cursors and the legend
   * state stay; the auto range re-fits unless the user zoomed this view. False when the new
   * series need a scale the chart lacks or come in another order (the caller rebuilds).
   */
  update: (series: uPlot.Series[], data: uPlot.AlignedData, info?: (SeriesInfo | null)[]) => boolean;
}

/**
 * Axes in the current theme (--fg for labels, --grid for grid and ticks); an axis's own
 * settings win. Views re-render on a theme change (viewer onChart), so this is read per mount.
 */
export function themedAxes(axes: uPlot.Axis[] | undefined): uPlot.Axis[] {
  const st = getComputedStyle(document.documentElement);
  const v = (name: string, fallback: string) => st.getPropertyValue(name).trim() || fallback;
  const fg = v("--fg", "#222");
  const grid = v("--grid", "rgba(0,0,0,0.08)");
  return (axes ?? [{}, {}]).map((a) => ({ stroke: fg, ...a, grid: { stroke: grid, width: 1, ...a.grid }, ticks: { stroke: grid, width: 1, ...a.ticks } }));
}

/**
 * A uPlot inside `host` that follows its size and gets the viewer's per-chart features.
 * `cursorX` (the x unit) attaches the measurement cursors; `cursorExtra` adds the AC samples
 * (`complex`) and, for charts whose x does not rise, `indexed` (cursors snap to sample indices).
 */
export function mountChart(
  host: HTMLElement,
  ctx: ViewerCtx,
  opts: Omit<uPlot.Options, "width" | "height">,
  data: uPlot.AlignedData,
  info?: (SeriesInfo | null)[],
  key = ctx.settings.view,
  cursorX?: string,
  cursorExtra: Pick<CursorChart, "complex" | "indexed"> = {},
): MountedChart {
  const sz = sizeOf(host, 100);
  // x = the data extent exactly (uPlot's log-x default rounds out to whole decade steps and
  // leaves an empty band at the right); charts with their own x range (XY) keep it
  const xs = opts.scales?.x;
  if (xs && !xs.range) opts = { ...opts, scales: { ...opts.scales, x: { ...xs, range: (_u, a, b) => exactXRange(a, b, xs.distr === 3) } } };
  const zopts = areaZoomOpts(opts);
  const u = new uPlot({ ...zopts, axes: themedAxes(opts.axes), width: sz.width, height: Math.max(100, sz.height - 40) } as uPlot.Options, data, host);
  if (info) registerInfo(u, info);
  const unzoom = attachAreaZoom(u, key);
  const adopted = ctx.adopt(u);
  let cur = info;
  const uncursor = cursorX === undefined ? () => {} : cursors.attach({ u, xUnit: () => cursorX, unit: (i) => cur?.[i]?.unit ?? "", ...cursorExtra });
  const detach = () => {
    uncursor();
    unzoom();
    adopted();
  };
  // follow the host's size (panes split the area evenly; the legend's real height is measured)
  const unwatch = watchFit(u, host);
  return {
    u,
    destroy: () => {
      unwatch();
      detach();
      u.destroy();
    },
    update: (series, data, next) => {
      if (series.slice(1).some((s) => s.scale !== undefined && !u.scales[s.scale])) return false;
      const plan = planSeries(u.series.slice(1).map((s) => String(s.label)), series.slice(1).map((s) => String(s.label)));
      if (!plan) return false;
      const zoomed = isViewZoomed(key);
      try {
        u.batch(() => {
          for (const i of plan.del) u.delSeries(i + 1);
          for (const i of plan.add) u.addSeries(series[i + 1], i + 1);
          cur = next;
          if (next) registerInfo(u, next);
          u.setData(data, !zoomed);
        });
      } catch (e) {
        // half-edited chart: the caller renders the view again
        console.warn("in-place chart update failed, re-rendering", e);
        return false;
      }
      return true;
    },
  };
}

export function chartBox(host: HTMLElement): HTMLDivElement {
  const body = document.createElement("div");
  body.className = "fsv-chart";
  host.append(body);
  return body;
}

export function noData(host: HTMLElement, text: string): ViewRender {
  const d = document.createElement("div");
  d.className = "fsv-empty";
  d.textContent = text;
  host.append(d);
  return () => {};
}

/**
 * re-render a per-run view (spectrogram, edge pane) when the run picker changes
 * which runs are shown (hover highlights alone do not); returns the unsubscribe function.
*/
export function rerenderOnRuns(ctx: ViewerCtx): () => void {
  const key = () => [...ctx.steps.hidden].sort((a, b) => a - b).join(",");
  const shown = key();
  let on = true;
  const f = () => {
    if (on && key() !== shown) {
      on = false;
      ctx.rerender();
    }
  };
  ctx.onRuns.add(f);
  return () => {
    on = false;
    ctx.onRuns.delete(f);
  };
}

/** Series options for buildData info entries (colour by trace identity: name and run). */
export function seriesOpts(ctx: ViewerCtx, info: (SeriesInfo | null)[], extra: Partial<uPlot.Series> = {}, prefix = ""): uPlot.Series[] {
  return info.slice(1).map((inf) => ({
    label: `${prefix}${inf!.name}${inf!.step != null ? ` #${inf!.step + 1}` : ""}`,
    stroke: traceColor(ctx.h.scope, inf!.name, inf!.step),
    width: 1.25,
    spanGaps: true,
    points: { show: false },
    ...extra,
  }));
}

/** The traces a view shows: its pane's own list (panes.ts), else the main plot's. */
export function viewTraces(ctx: ViewerCtx): readonly string[] {
  return ctx.traces ?? ctx.h.scope.traces;
}

export const isAc = (p: RawPlot) => !isHb(p) && p.complex && !!p.imag && p.variables[0]?.type === "frequency";

/** Per-run arrays computed from frequency, re and im of one run. */
function perRunComplex(ctx: ViewerCtx, p: RawPlot, f: (fr: Float64Array, re: Float64Array, im: Float64Array) => ArrayLike<number>): PerRun {
  return (t, s, e) => {
    const w = waveOf(ctx.h.scope, t);
    if (!w) return new Float64Array(e - s).fill(NaN);
    const re = w.re.subarray(s, e);
    return f(p.x.subarray(s, e), re, w.im ? w.im.subarray(s, e) : new Float64Array(e - s));
  };
}

const bode: View = {
  id: "bode",
  label: "Bode",
  available: isAc,
  render(host, p, ctx) {
    const set = ctx.settings;
    if (!viewTraces(ctx).length) return noData(host, "Pick traces to plot.");
    const head = document.createElement("div");
    head.className = "fsv-view-head";
    const sel = document.createElement("select");
    sel.add(new Option("Phase (°)", "phase"));
    sel.add(new Option("Group delay (s)", "gd"));
    sel.value = set.bodeRight;
    const lab = document.createElement("label");
    lab.className = "field";
    lab.append("Right axis ", sel);
    head.append(lab);
    host.append(head);
    const body = chartBox(host);
    let chart: MountedChart | null = null;
    /** Series and data of the current selection (magnitude, then phase / group delay dashed). */
    const build = () => {
      const names = [...viewTraces(ctx)];
      const gd = set.bodeRight === "gd";
      const rk = gd ? "gd" : "ph";
      const specs = names.map((trace) => ({ trace, unit: "dB", step: null }));
      const mag = buildData(p, specs, perRunComplex(ctx, p, (_f, re, im) => re.map((r, i) => 20 * Math.log10(Math.hypot(r, im[i])))));
      const rspecs = names.map((trace) => ({ trace, unit: gd ? "s" : "°", step: null }));
      const right = buildData(p, rspecs, gd ? perRunComplex(ctx, p, groupDelay) : perRunComplex(ctx, p, (_f, re, im) => unwrappedPhase(re, im).map((r) => (r * 180) / Math.PI)));
      const series: uPlot.Series[] = [{ label: "frequency" }, ...seriesOpts(ctx, mag.info, { scale: "y" }), ...seriesOpts(ctx, right.info, { scale: rk, dash: [5, 3] }, gd ? "τg " : "∠ ")];
      const data = [mag.data[0], ...mag.data.slice(1), ...right.data.slice(1)] as uPlot.AlignedData;
      return { names, gd, rk, series, data, info: [null, ...mag.info.slice(1), ...right.info.slice(1)] };
    };
    const draw = () => {
      chart?.destroy();
      const b = build();
      chart = mountChart(body, ctx, {
        series: b.series,
        scales: { x: { time: false, distr: 3 }, y: { auto: true }, [b.rk]: { auto: true } },
        axes: [
          { label: "Frequency", values: ticks("Hz") },
          { label: "Magnitude (dB)", values: ticks(), size: 70 },
          { label: b.gd ? "Group delay" : "Phase (°)", scale: b.rk, side: 1, values: ticks(b.gd ? "s" : ""), size: 70, grid: { show: false } },
        ],
      }, b.data, b.info, undefined, "Hz");
    };
    sel.addEventListener("change", () => {
      set.bodeRight = sel.value === "gd" ? "gd" : "phase";
      ctx.save();
      draw();
    });
    draw();
    return withUpdate(() => chart?.destroy(), () => {
      const b = build();
      return b.names.length > 0 && !!chart?.update(b.series, b.data, b.info);
    });
  },
};

/** uPlot mode-2 path builder: a polyline through the samples in their stored order. */
export const polyline: uPlot.Series.PathBuilder = (u, si) => {
  const [xs, ys] = u.data[si] as unknown as [ArrayLike<number>, ArrayLike<number>];
  const path = new Path2D();
  for (let i = 0; i < xs.length; i++) {
    const px = u.valToPos(xs[i], "x", true);
    const py = u.valToPos(ys[i], "y", true);
    if (i === 0) path.moveTo(px, py);
    else path.lineTo(px, py);
  }
  return { stroke: path, fill: null, clip: null, band: null, gaps: null, flags: 0 } as unknown as uPlot.Series.Paths;
};

const nyquist: View = {
  id: "nyquist",
  label: "Nyquist",
  available: isAc,
  render(host, p, ctx) {
    if (!viewTraces(ctx).length) return noData(host, "Pick traces to plot.");
    const body = chartBox(host);
    const runs = stepRanges(p);
    // per series: the run's frequency, re and im (the cursors' index -> frequency map)
    let cx: ({ xs: Float64Array; re: Float64Array; im: Float64Array } | null)[] = [null];
    const build = () => {
      const names = [...viewTraces(ctx)];
      const data: unknown[] = [null];
      const series: uPlot.Series[] = [{}];
      const info: (SeriesInfo | null)[] = [null];
      const zs: typeof cx = [null];
      for (const name of names) {
        const w = waveOf(ctx.h.scope, name);
        if (!w) continue;
        const im = w.im ?? new Float64Array(w.re.length);
        runs.forEach((r, si) => {
          const step = runs.length > 1 ? si : null;
          const z = { xs: p.x.subarray(r.start, r.end), re: w.re.subarray(r.start, r.end), im: im.subarray(r.start, r.end) };
          zs.push(z);
          data.push([z.re, z.im]);
          series.push({ label: step != null ? `${name} #${si + 1}` : name, stroke: traceColor(ctx.h.scope, name, step), width: 1.25, paths: polyline, points: { show: false } });
          info.push({ name, step, unit: "" });
        });
      }
      return { names, data: data as unknown as uPlot.AlignedData, series, info, zs };
    };
    const b = build();
    cx = b.zs;
    const c = mountChart(body, ctx, {
      mode: 2,
      series: b.series,
      scales: { x: { time: false, auto: true }, y: { auto: true } },
      axes: [{ label: "Real", values: ticks() }, { label: "Imaginary", values: ticks(), size: 70 }],
      legend: { live: false },
      cursor: { drag: { x: true, y: true, uni: 30 } },
    }, b.data, b.info, undefined, "Hz", { indexed: true, complex: (i) => cx[i] ?? null });
    return withUpdate(() => c.destroy(), () => {
      const n = build();
      if (!n.names.length || !c.update(n.series, n.data, n.info)) return false;
      cx = n.zs;
      return true;
    });
  },
};

const cartesian: View = {
  id: "cartesian",
  label: "Re/Im",
  available: isAc,
  render(host, p, ctx) {
    if (!viewTraces(ctx).length) return noData(host, "Pick traces to plot.");
    const body = chartBox(host);
    let info: (SeriesInfo | null)[] = [null];
    const build = () => {
      const names = [...viewTraces(ctx)];
      const specs = names.map((trace) => ({ trace, unit: "", step: null }));
      const part = (im: boolean) => perTrace((t) => {
        const w = waveOf(ctx.h.scope, t);
        return w ? (im ? (w.im ?? new Float64Array(w.re.length)) : w.re) : new Float64Array(p.points).fill(NaN);
      });
      const re = buildData(p, specs, part(false));
      const im = buildData(p, specs, part(true));
      const series: uPlot.Series[] = [{ label: "frequency" }, ...seriesOpts(ctx, re.info, {}, "Re "), ...seriesOpts(ctx, im.info, { dash: [5, 3] }, "Im ")];
      const data = [re.data[0], ...re.data.slice(1), ...im.data.slice(1)] as uPlot.AlignedData;
      return { names, series, data, info: [null, ...re.info.slice(1), ...im.info.slice(1)] };
    };
    const b = build();
    info = b.info;
    const c = mountChart(body, ctx, {
      series: b.series,
      scales: { x: { time: false, distr: 3 } },
      axes: [{ label: "Frequency", values: ticks("Hz") }, { label: "Re / Im", values: ticks(), size: 70 }],
    }, b.data, b.info, undefined, "Hz", {
      // the readout's |H| and phase: the trace's complex samples (unstepped results only, where
      // the frequency rises along the whole array)
      complex: (i) => {
        const name = info[i]?.name;
        const w = name && stepRanges(p).length === 1 ? waveOf(ctx.h.scope, name) : null;
        return w ? { xs: p.x, re: w.re, im: w.im ?? new Float64Array(w.re.length) } : null;
      },
    });
    return withUpdate(() => c.destroy(), () => {
      const n = build();
      if (!n.names.length || !c.update(n.series, n.data, n.info)) return false;
      info = n.info;
      return true;
    });
  },
};

export const AC_VIEWS: View[] = [bode, nyquist, cartesian];
