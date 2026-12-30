// Waveform viewer: one uPlot chart over one plot of the .raw, with LTspice-like units per axis,
// trace expressions, two cursors, zoom history and plot tools. The class is the adapter other
// viewer code talks to: data, series list with units, step info, the uPlot instance, add/remove trace.
import { hideSmallLines, isHb, lineHz } from "./hb";
import { stemOpts } from "./stems";
import { plotSvg, tracePath, type SvgAxis, type SvgSeries } from "./svgexport";
import type { RawPlot } from "fastspice";
import uPlot from "uplot";
import { type Dim, dimUnit, evaluate, ExprError, type Wave } from "./expr";
import { fitPasses } from "./fit";
import { runShown, stepLookup } from "./viewer/at";
import { installPinch } from "./pinch";
import { clampView, exactXRange, type PinchAxes, pinchView, type Range, scaleAround } from "./zoom";
import { cursors } from "./cursorbox";
import { frameCoalescer, planSeries, TraceColors, traceKey } from "./viewer/selection";
import { REF_DASH, refLabel, refMismatch, refStroke, resample } from "./refrun";

/** A sample that is drawn; null leaves the line out. */
const drawn = (v: number): number | null => (Number.isFinite(v) ? v : null);
const sameLines = (a: RawPlot, b: RawPlot): boolean => isHb(b) && a.points === b.points && a.x.every((v, i) => v === b.x[i]);

export type ComplexMode = "db" | "mag" | "phase" | "re" | "im";

/** One plotted series (one trace of one .step run). */
export interface SeriesInfo {
  trace: string;
  step: number;
  unit: string;
  scale: string;
  data: (number | null)[] | Float64Array;
}

const PREFIX: [number, string][] = [[1e12, "T"], [1e9, "G"], [1e6, "M"], [1e3, "k"], [1, ""], [1e-3, "m"], [1e-6, "µ"], [1e-9, "n"], [1e-12, "p"], [1e-15, "f"]];

/** Engineering notation with an SI prefix and unit, e.g. 2.5mV, 300µA, 1.2kHz. */
export function eng(v: number, unit = "", digits = 4): string {
  if (!Number.isFinite(v)) return String(v);
  if (unit === "dB" || unit === "°" || unit === "°C") return `${Number(v.toPrecision(digits))}${unit === "dB" ? " dB" : unit}`;
  if (v === 0) return `0${unit}`;
  const a = Math.abs(v);
  for (const [s, p] of PREFIX) if (a >= s * 0.9999) return `${Number((v / s).toPrecision(digits))}${p}${unit}`;
  return `${v.toExponential(2)}${unit}`;
}

const css = (name: string, fallback: string) => getComputedStyle(document.documentElement).getPropertyValue(name).trim() || fallback;

/**
 * Colour of series `si` of `u`: uPlot keeps a series' stroke as a function after init, so a
 * `typeof === "string"` test fell back to one colour for every trace (overview strip,
 * SVG export).
*/
export function seriesStroke(u: Pick<uPlot, "series">, si: number): string {
  const us = u.series[si];
  const st = typeof us?.stroke === "function" ? (us.stroke as (u: unknown, si: number) => unknown)(u, si) : us?.stroke;
  return typeof st === "string" ? st : css("--fg", "#888");
}

/** Trace colours, readable on light and dark backgrounds. */
export const COLORS = ["#1f77b4", "#d62728", "#2ca02c", "#9467bd", "#ff7f0e", "#17becf", "#8c564b", "#e377c2", "#7f7f7f", "#bcbd22"];
/** Above this many traces the legend is compact (scroll box + expand bar). */
const LEGEND_MANY = 12;
/** A drag shorter than this (px) in both directions is a click (cursor placement), not a zoom. */
export const DRAG_MIN = 5;
/** Trace palette of the current theme (CSS --trace0..9, COLORS as fallback). */
export const palette = (): string[] => COLORS.map((c, i) => css(`--trace${i}`, c));


const sameVars = (a: RawPlot["variables"], b: RawPlot["variables"]) =>
  a.length === b.length && a.every((v, i) => v.name === b[i].name && v.type === b[i].type);

/**
 * Sizes a uPlot to the content box of its host: full width, and the height the host has
 * minus everything uPlot puts below the canvas (legend, the many-traces bar). The legend can
 * re-wrap at the new width, so the height is settled in up to three passes. A hidden host
 * (zero size) is skipped; its ResizeObserver fires again when it is shown.
 *
 * uPlot applies `setSize` to the DOM in a microtask, so `u.height` runs ahead of the DOM
 * between a call and its commit: the space taken outside the canvas box (title, legend, bars)
 * is measured from the DOM alone (root minus .u-wrap) and every resize is committed at once
 * (`batch`), so each pass measures the layout the previous pass produced.
 */
export function fitChart(u: uPlot, host: HTMLElement, minH = 100): void {
  const cs = getComputedStyle(host);
  const w = host.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight);
  const h = host.clientHeight - parseFloat(cs.paddingTop) - parseFloat(cs.paddingBottom);
  if (!(w > 0 && h > 0)) return;
  const wrap = u.root.querySelector<HTMLElement>(".u-wrap");
  fitPasses(
    {
      width: () => u.width,
      height: () => u.height,
      rootHeight: () => u.root.offsetHeight,
      wrapHeight: () => (wrap ? wrap.offsetHeight : u.height),
      setSize: (W, H) => u.batch(() => u.setSize({ width: W, height: H })),
    },
    w,
    h,
    minH,
  );
}

/**
 * Keeps a chart fitted to its host: re-fits when the host or anything in the chart root
 * outside the canvas (the legend re-wrapping, the many-traces bar) changes size, and once
 * more after the next frame, when the surrounding layout (panels below, fonts) has settled.
 * Returns the disconnect function.
 */
export function watchFit(u: uPlot, host: HTMLElement, minH = 100): () => void {
  const fit = () => fitChart(u, host, minH);
  const ro = new ResizeObserver(fit);
  ro.observe(host);
  for (const el of Array.from(u.root.children)) {
    if (el instanceof HTMLElement && !el.classList.contains("u-wrap")) ro.observe(el);
  }
  fit();
  let raf = requestAnimationFrame(() => {
    raf = 0;
    fit();
  });
  return () => {
    ro.disconnect();
    if (raf) cancelAnimationFrame(raf);
  };
}

/** A hidden cursor point (the main chart shows no hover dots; see the cursor options). */
function hiddenCursorPoint(): HTMLElement {
  const d = document.createElement("div");
  d.style.display = "none";
  return d;
}

export class Scope {
  plot: RawPlot | null = null;
  chart: uPlot | null = null;
  /** Selected traces in display order: raw variable names or expressions. */
  readonly traces: string[] = [];
  mode: ComplexMode = "db";
  grid = true;
  logY = false;
  series: SeriesInfo[] = [];
  onChange: () => void = () => {};
  onError: (msg: string) => void = () => {};
  private history: Range[] = [];
  private xs: Float64Array = new Float64Array(0);
  private hiddenTraces: string[] = [];
  /** Legend with many traces: expanded (all rows) or compact (a short scroll box). */
  private legendOpen = false;
  /** Live run: x axis end (.tran stop time) and the streamed variable list. */
  private xLimit: number | null = null;
  private liveVars: RawPlot["variables"] | null = null;
  /** A simulation is streaming rows into the plot. */
  live = false;
  /** Live run: the view follows the growing data (off after any user zoom/pan, F resumes). */
  follow = true;
  /** Called when `live` or `follow` changes (the toolbar's Follow button). */
  onFollowChange: () => void = () => {};
  /** The user zoomed or panned since the plot was set: live redraws and endLive keep the view. */
  private userZoomed = false;
  /** Stops the current chart's fit watcher (see `watchFit`). */
  private unwatchFit: () => void = () => {};
  /** Detaches the measurement cursors from the current chart (see cursorbox.ts). */
  private detachCursors: () => void = () => {};
  /** AC cursor readout: complex samples per chart series, built on demand. */
  private complexCache = new Map<number, { xs: Float64Array; re: Float64Array; im: Float64Array } | null>();
  /** Colour per trace identity (name + run), shared with every view and pane. */
  readonly colors = new TraceColors();
  /** Pinned reference run (D3): its traces of the shown names are drawn dashed after the current series. */
  private ref: RawPlot | null = null;
  /** The drawn reference series (u.series after this.series; not in this.series: views, cursors and exports read those). */
  private refSeries: SeriesInfo[] = [];
  /** Why the pinned run is not drawn on this plot ("" when drawn or not pinned). */
  refNote = "";
  /** .step runs the run picker hides (set by the viewer): new series start hidden, fits skip them. */
  runHidden: (step: number) => boolean = () => false;
  /** What the current chart was built for: a selection change edits it in place while this holds. */
  private built: { plot: RawPlot; mode: ComplexMode; logY: boolean; units: string[]; steps: { start: number; end: number }[]; index: Int32Array[] } | null = null;
  /** Selection changes (add/remove/hide all) are applied once per animation frame. */
  private selSync = frameCoalescer(() => this.syncSelection());
  /** "select" while onChange reports an in-place selection change (views update in place too). */
  lastChange: "select" | "draw" = "draw";

  constructor(private host: HTMLElement) {
    new ResizeObserver(() => this.resize()).observe(host);
    this.installGestures();
  }

  // ---------- data ----------

  setPlot(p: RawPlot | null, preferred: string[]): void {
    // another document (variable list): colours start over; a re-run of the same deck keeps them
    if (!p || !this.plot || !sameVars(p.variables, this.plot.variables)) this.colors.reset();
    this.plot = p;
    this.traces.length = 0;
    this.history = [];
    this.userZoomed = false;
    if (p) {
      const want = preferred.map((s) => s.toLowerCase());
      for (const w of want) {
        const v = p.variables.find((v, i) => i > 0 && v.name.toLowerCase() === w);
        if (v) this.traces.push(v.name);
      }
      if (this.traces.length === 0) {
        const volts = p.variables.filter((v, i) => i > 0 && v.type === "voltage").slice(0, 2);
        for (const v of volts.length ? volts : p.variables.slice(1, 2)) this.traces.push(v.name);
      }
    }
    this.draw(false);
  }

  /**
   * Rows of a running simulation. The first call (or a new variable list) picks the traces
   * as `setPlot`; later calls keep the traces and a user zoom and redraw with the new rows.
   * `xEnd` (the .tran stop time, if known) fixes the x axis end while the run grows into it.
   */
  setLivePlot(p: RawPlot, preferred: string[], xEnd: number | null): void {
    this.xLimit = xEnd;
    if (!this.live) {
      this.live = true;
      this.follow = true;
      this.onFollowChange();
    }
    if (!this.plot || this.liveVars !== p.variables) {
      this.liveVars = p.variables;
      this.setPlot(p, preferred);
      return;
    }
    this.plot = p;
    if (!this.liveUpdate()) this.draw(this.userZoomed);
  }

  /** The final plot of a live run (same data): keeps the traces and a user zoom. */
  endLive(p: RawPlot | null, preferred: string[]): void {
    const same = p !== null && this.plot !== null && this.liveVars !== null && sameVars(p.variables, this.liveVars);
    this.xLimit = null;
    this.liveVars = null;
    this.live = false;
    this.follow = true;
    this.onFollowChange();
    if (!same) {
      this.setPlot(p, preferred);
      return;
    }
    this.plot = p;
    this.draw(this.userZoomed);
  }

  /**
   * Live redraw without rebuilding the chart: new rows go in with setData, so a drag, the
   * hover readout, cursors and hidden legend entries survive. Following: x spans to the stop
   * time and y fits the data; otherwise the user's view stays. False when the chart must be
   * rebuilt (no chart yet, .step runs, a trace that failed to evaluate).
   */
  private liveUpdate(): boolean {
    const u = this.chart, p = this.plot;
    if (!u || !p || p.points === 0 || this.steps().length !== 1) return false;
    if (this.series.length !== this.traces.length || u.series.length !== this.series.length + this.refSeries.length + 1) return false;
    const cols: Float64Array[] = [];
    for (const s of this.series) {
      try {
        cols.push(this.traceData(s.trace).y.subarray(0, p.points));
      } catch {
        return false;
      }
    }
    const keep = this.follow ? null : this.view();
    const xsBefore = this.xs;
    this.xs = p.x.subarray(0, p.points);
    // the reference columns follow the growing x grid; another set of them needs a rebuild
    const refs = this.collectRef(p, true);
    if (refs.list.length !== this.refSeries.length) {
      this.xs = xsBefore;
      return false;
    }
    this.series.forEach((s, i) => (s.data = cols[i]));
    this.refSeries = refs.list;
    u.batch(() => {
      u.setData([this.xs, ...cols, ...refs.list.map((s) => s.data)] as unknown as uPlot.AlignedData, false);
      const r = keep ?? this.followRange();
      u.setScale("x", { min: r.x[0], max: r.x[1] });
      for (const [k, v] of Object.entries(r.y)) if (u.scales[k]) u.setScale(k, { min: v[0], max: v[1] });
    });
    this.complexCache.clear();
    this.onChange();
    return true;
  }

  /** The growing view of a live run: x from the first sample to the stop time, y fitted. */
  private followRange(): Range {
    const xs = this.xs;
    const x0 = xs[0], xl = xs[xs.length - 1];
    const x1 = this.xLimit !== null && this.xLimit > x0 ? this.xLimit : xl > x0 ? xl : x0 + 1;
    return { x: [x0, x1], y: this.fitY(x0, x1) };
  }

  /** A run ended without a final plot (stopped, failed): leave the live state, keep the rows. */
  stopLive(): void {
    if (!this.live) return;
    this.live = false;
    this.follow = true;
    this.xLimit = null;
    this.liveVars = null;
    this.onFollowChange();
  }

  /** Live run: follow the growing data (true) or keep the current view (false). */
  setFollow(on: boolean): void {
    if (!this.live || this.follow === on) return;
    this.follow = on;
    if (on) {
      this.userZoomed = false;
      if (!this.liveUpdate()) this.draw(false);
    } else this.userZoomed = true;
    this.onFollowChange();
  }

  /** A zoom/pan by the user: stops following a live run. */
  private userView(): void {
    this.userZoomed = true;
    if (this.live && this.follow) {
      this.follow = false;
      this.onFollowChange();
    }
  }

  get isComplex(): boolean {
    return !!this.plot?.complex;
  }

  /** `.hb`: single lines, drawn as stems; nothing lies between them. */
  get isLines(): boolean {
    return isHb(this.plot);
  }

  /** `.hb`: the name of every line (`2f1-f2`) by its frequency, for the readout. */
  lineNames: Map<number, string> | null = null;

  private stems(): Partial<uPlot.Series> {
    return this.isLines ? stemOpts(() => this.mode === "db" || this.logY) : {};
  }

  get isNoise(): boolean {
    return /noise/i.test(this.plot?.plotname ?? "");
  }

  private lineLabel(f: number): string {
    const name = this.lineNames?.get(f);
    return name ? `${lineHz(f)} (${name})` : lineHz(f);
  }

  /** Unit of a raw variable (null if unknown). */
  varUnit(i: number): { unit: string | null; dim: Dim } {
    const t = this.plot?.variables[i]?.type ?? "";
    const noise = this.isNoise && i > 0;
    if (t === "voltage") return noise ? { unit: "V/√Hz", dim: null } : { unit: "V", dim: { v: 1, a: 0 } };
    if (t.includes("current")) return noise ? { unit: "A/√Hz", dim: null } : { unit: "A", dim: { v: 0, a: 1 } };
    if (t === "time") return { unit: "s", dim: null };
    if (t === "frequency") return { unit: "Hz", dim: null };
    if (t.startsWith("temp")) return { unit: "°C", dim: null };
    return { unit: null, dim: null };
  }

  /** Every trace name in the plot (excluding the axis). */
  names(): string[] {
    return this.plot ? this.plot.variables.slice(1).map((v) => v.name) : [];
  }

  private lookup = (name: string): { wave: Wave; dim: Dim } | null => {
    const p = this.plot;
    if (!p) return null;
    const at = stepLookup(p, name, (i) => this.varUnit(i).dim); // V(x)@N = run N
    if (at !== undefined) return at;
    const low = name.toLowerCase();
    const i = p.variables.findIndex((v, k) => k > 0 && v.name.toLowerCase() === low);
    if (i < 0) return null;
    return { wave: { re: p.columns[i], im: p.imag ? p.imag[i] : null }, dim: this.varUnit(i).dim };
  };

  /** Raw wave of one trace (raw name or expression) before the complex display mode. Throws ExprError. */
  private rawWave(trace: string): { wave: Wave; unit: string | null; real: boolean } {
    const p = this.plot!;
    const i = p.variables.findIndex((v, k) => k > 0 && v.name === trace);
    if (i > 0) return { wave: { re: p.columns[i], im: p.imag ? p.imag[i] : null }, unit: this.varUnit(i).unit, real: false };
    const r = evaluate(trace, p.points, this.lookup);
    return { wave: r.wave, unit: dimUnit(r.dim), real: r.real };
  }

  /** Complex wave of a trace for the cursor readout; null when it is real. */
  private waveOf(trace: string): Wave | null {
    if (!this.plot?.complex) return null;
    const r = this.rawWave(trace);
    return r.real ? null : r.wave;
  }

  /** Display values and unit of one trace (raw name or expression). Throws ExprError. */
  traceData(trace: string, mode: ComplexMode = this.mode): { y: Float64Array; unit: string | null } {
    const p = this.plot;
    if (!p) throw new ExprError("no plot");
    const { wave, unit, real } = this.rawWave(trace);
    if (!p.complex || real || !wave.im) return { y: wave.re, unit };
    const re = wave.re, im = wave.im, out = new Float64Array(re.length);
    for (let k = 0; k < re.length; k++) {
      if (mode === "db") out[k] = 20 * Math.log10(Math.hypot(re[k], im[k]));
      else if (mode === "phase") out[k] = (Math.atan2(im[k], re[k]) * 180) / Math.PI;
      else if (mode === "mag") out[k] = Math.hypot(re[k], im[k]);
      else out[k] = mode === "re" ? re[k] : im[k];
    }
    if (isHb(p)) hideSmallLines(p, re, im, out);
    const u = mode === "db" ? "dB" : mode === "phase" ? "°" : unit;
    return { y: out, unit: u };
  }

  /** Pins the shown run as the reference (D3); false when there is no finished waveform. */
  pinRef(): boolean {
    if (!this.plot || this.plot.points === 0 || this.live) return false;
    this.ref = this.plot;
    this.draw(true);
    return true;
  }

  /** Clears the pinned reference run. */
  unpinRef(): void {
    if (!this.ref) return;
    this.ref = null;
    this.draw(true);
  }

  get pinned(): boolean {
    return this.ref !== null;
  }

  /**
   * The reference series of the current (unstepped) series over this.xs: the pinned run's
   * values of the same trace (raw name or expression, evaluated on the pinned run), resampled
   * linearly; dashed, dimmed, label "<trace> ref". None while the pinned run is the shown one,
   * for a plot it does not fit (refNote says why) or for a trace it lacks or has in another unit.
   */
  private collectRef(p: RawPlot, unstepped: boolean): { list: SeriesInfo[]; opts: uPlot.Series[] } {
    const list: SeriesInfo[] = [];
    const opts: uPlot.Series[] = [];
    const ref = this.ref;
    this.refNote = "";
    if (!ref || ref === p) return { list, opts };
    const why = isHb(p) && !sameLines(p, ref) ? "the reference run has lines at other frequencies" : unstepped ? refMismatch(p, ref) : "reference overlays are not drawn for .step runs";
    if (why) {
      this.refNote = why;
      return { list, opts };
    }
    const pal = palette();
    const shown = this.plot;
    for (const s of this.series) {
      let y: Float64Array, unit: string | null;
      this.plot = ref; // traceData reads the plot it evaluates on
      try {
        ({ y, unit } = this.traceData(s.trace));
      } catch {
        continue; // the pinned run lacks a node of this trace
      } finally {
        this.plot = shown;
      }
      if ((unit ?? "?") !== s.unit) continue;
      list.push({ trace: s.trace, step: s.step, unit: s.unit, scale: s.scale, data: resample(ref.x, y, ref.points, this.xs) });
      const u = s.unit;
      opts.push({
        label: refLabel(s.trace),
        scale: s.scale,
        stroke: refStroke(this.colors.color(pal, s.trace, null)),
        dash: REF_DASH,
        width: 1.25,
        points: { show: false },
        value: (_u, v) => (v == null ? "--" : eng(v, u === "?" ? "" : u)),
        ...this.stems(),
      });
    }
    return { list, opts };
  }

  /** Adds a trace (raw name, case-insensitive, or expression). Returns an error text or null. */
  addTrace(src: string): string | null {
    const s = src.trim();
    if (!s || !this.plot) return "nothing to add";
    const raw = this.plot.variables.find((v, k) => k > 0 && v.name.toLowerCase() === s.toLowerCase());
    const name = raw ? raw.name : s;
    if (!raw) {
      try {
        this.traceData(name);
      } catch (e) {
        return e instanceof Error ? e.message : String(e);
      }
    }
    if (!this.traces.includes(name)) this.traces.push(name);
    this.selectionChanged();
    return null;
  }

  removeTrace(name: string): void {
    const i = this.traces.indexOf(name);
    if (i >= 0) this.traces.splice(i, 1);
    this.selectionChanged();
  }

  toggleAll(): void {
    if (this.traces.length) {
      this.hiddenTraces = [...this.traces];
      this.traces.length = 0;
    } else {
      this.traces.push(...this.hiddenTraces);
    }
    this.selectionChanged();
  }

  /** The trace list changed: edit the chart in place on the next frame (coalesces rapid toggles). */
  selectionChanged(): void {
    if (this.chart) this.selSync.schedule();
    else this.draw(true);
  }

  /** Apply a pending selection change now (before code that reads the chart or its series). */
  flushSelection(): void {
    this.selSync.flush();
  }

  // ---------- chart ----------

  private steps() {
    const p = this.plot!;
    return p.steps.length > 1 && p.steps.length * p.points <= 4_000_000 ? p.steps : [{ start: 0, end: p.points }];
  }

  /**
   * Units a selection may need on this plot (the raw variables' units in the current complex
   * mode): the chart gets a (hidden while unused) y scale for each, so adding a trace of another
   * unit edits the chart in place instead of rebuilding it.
   */
  private rawUnits(p: RawPlot): string[] {
    const out: string[] = [];
    for (let i = 1; i < p.variables.length; i++) {
      const u = p.complex && p.imag && (this.mode === "db" || this.mode === "phase") ? (this.mode === "db" ? "dB" : "°") : (this.varUnit(i).unit ?? "?");
      if (!out.includes(u)) out.push(u);
    }
    return out;
  }

  /**
   * The series of the current selection over the built x grid: one per trace and run (hidden
   * runs included, with show off). `units` grows with new units when `grow`; otherwise a unit
   * without a scale returns null (the caller rebuilds).
   */
  private collect(
    p: RawPlot,
    steps: { start: number; end: number }[],
    index: Int32Array[],
    units: string[],
    grow: boolean,
    reuse: Map<string, SeriesInfo[]> | null = null,
  ): { list: SeriesInfo[]; opts: uPlot.Series[] } | null {
    const list: SeriesInfo[] = [];
    const opts: uPlot.Series[] = [];
    const pal = palette();
    const stepped = steps.length > 1;
    const opt = (t: string, si: number, u: string, scale: string): uPlot.Series => ({
      label: stepped ? `${t} #${si + 1}` : t,
      scale,
      // the colour belongs to the trace identity, not to its position
      stroke: this.colors.color(pal, t, stepped ? si : null),
      width: 1.25,
      spanGaps: stepped,
      show: !(stepped && this.runHidden(si)),
      points: { show: false },
      value: (_u, v) => (v == null ? "--" : eng(v, u === "?" ? "" : u)),
      ...this.stems(),
    });
    for (const t of this.traces) {
      // a trace the chart already shows (same data and settings): its columns are reused, a
      // stepped trace is not re-gridded (383k-point 3-run deck, ~1M-entry columns)
      const kept = reuse?.get(t);
      if (kept) {
        for (const s of kept) {
          list.push(s);
          opts.push(opt(t, s.step, s.unit, s.scale));
        }
        continue;
      }
      let y: Float64Array, unit: string | null;
      try {
        ({ y, unit } = this.traceData(t));
      } catch (e) {
        this.onError(`${t}: ${e instanceof Error ? e.message : String(e)}`);
        continue;
      }
      const u = unit ?? "?";
      if (!units.includes(u)) {
        if (!grow) return null;
        units.push(u);
      }
      const scale = `y${units.indexOf(u)}`;
      steps.forEach((s, si) => {
        if (stepped && !runShown(t, si)) return; // V(x)@N draws run N only
        let col: Float64Array | (number | null)[];
        if (!stepped) col = this.isLines ? Array.from(y.subarray(0, p.points), drawn) : y.subarray(0, p.points);
        else {
          col = new Array(this.xs.length).fill(null);
          for (let j = s.start; j < s.end; j++) col[index[si][j - s.start]] = this.isLines ? drawn(y[j]) : y[j];
        }
        list.push({ trace: t, step: si, unit: u, scale, data: col });
        opts.push(opt(t, si, u, scale));
      });
    }
    return { list, opts };
  }

  private seriesKey = (s: SeriesInfo): string => traceKey(s.trace, this.built && this.built.steps.length > 1 ? s.step : null);

  /**
   * A selection change on the current chart, in place: series of removed traces
   * are deleted, new ones inserted (uPlot delSeries / addSeries), kept ones keep their uPlot
   * objects (show state, legend row, colour); zoom, cursors and the overview stay. y re-fits
   * to the visible x range unless the user zoomed; then only newly used scales are fitted.
   * Falls back to a rebuild (view kept) when the chart was built for other data or settings.
   */
  private syncSelection(): void {
    const u = this.chart, b = this.built, p = this.plot;
    if (!u || !b || !p || b.plot !== p || b.mode !== this.mode || b.logY !== this.logY || p.points === 0) return this.draw(true);
    const before = this.view();
    const reuse = new Map<string, SeriesInfo[]>();
    for (const s of this.series) {
      const l = reuse.get(s.trace);
      if (l) l.push(s);
      else reuse.set(s.trace, [s]);
    }
    const want = this.collect(p, b.steps, b.index, b.units, false, reuse);
    const plan = want && planSeries(this.series.map(this.seriesKey), want.list.map(this.seriesKey));
    if (!want || !plan || !before) return this.draw(true);
    const usedBefore = new Set(this.series.map((s) => s.scale));
    try {
      u.batch(() => {
        // The data columns are edited in place next to the series, so the kept series
        // keep their built paths (setData invalidated every series' path on a toggle); only
        // scales that really change (the y fit below) rebuild their series' paths
        const cols = u.data as unknown as (ArrayLike<number | null> | undefined)[];
        const inPlace = (u as unknown as { _data: unknown })._data === u.data && cols.length === this.series.length + this.refSeries.length + 1;
        // the reference series (after the current ones) leave first and come back for the new selection
        for (let k = this.refSeries.length; k >= 1; k--) {
          u.delSeries(this.series.length + k);
          if (inPlace) cols.splice(this.series.length + k, 1);
        }
        this.refSeries = [];
        for (const i of plan.del) {
          u.delSeries(i + 1);
          if (inPlace) cols.splice(i + 1, 1);
        }
        for (const i of plan.add) {
          u.addSeries(want.opts[i], i + 1);
          if (inPlace) cols.splice(i + 1, 0, want.list[i].data as ArrayLike<number | null>);
        }
        this.series = want.list;
        const refs = this.collectRef(p, b.steps.length === 1);
        refs.opts.forEach((o, k) => {
          const at = want.list.length + 1 + k;
          u.addSeries(o, at);
          if (inPlace) cols.splice(at, 0, refs.list[k].data as ArrayLike<number | null>);
        });
        this.refSeries = refs.list;
        const all = [...want.list, ...refs.list];
        const aligned = inPlace && cols[0] === this.xs && all.every((s, k) => cols[k + 1] === s.data);
        if (aligned) u.redraw(false);
        else u.setData([this.xs, ...all.map((s) => s.data)] as unknown as uPlot.AlignedData, false);
        const fit = this.fitY(before.x[0], before.x[1]);
        u.setScale("x", { min: before.x[0], max: before.x[1] });
        for (const [k, v] of Object.entries(fit)) {
          const keep = this.userZoomed && usedBefore.has(k) ? before.y[k] : null;
          const r = keep ?? v;
          if (u.scales[k]) u.setScale(k, { min: r[0], max: r[1] });
        }
        this.gridOnFirstUsed(u);
      });
    } catch (e) {
      // a failed in-place edit leaves the chart half-edited: rebuild it (view kept)
      console.warn("in-place selection change failed, rebuilding the chart", e);
      return this.draw(true);
    }
    this.complexCache.clear();
    this.boundsCache = null;
    this.compactLegend();
    this.lastChange = "select";
    try {
      this.onChange();
    } finally {
      this.lastChange = "draw";
    }
  }

  /** The run picker changed which runs are shown (applySteps did show/hide): legend, fits, overview. */
  runsChanged(): void {
    this.boundsCache = null;
    this.compactLegend();
    this.notifyView();
  }

  /** The y grid belongs to the first y axis that has traces (axes of unused units are hidden). */
  private gridOnFirstUsed(u: uPlot): void {
    const used = new Set(this.series.map((s) => s.scale));
    let first = true;
    for (const a of u.axes) {
      if (!a.scale || a.scale === "x" || !a.grid) continue;
      const on = this.grid && first && used.has(a.scale);
      if (used.has(a.scale)) first = false;
      a.grid.show = on;
    }
  }

  /** Rebuilds the chart; keepView keeps the current x range (and y ranges per unit). */
  draw(keepView: boolean): void {
    this.selSync.cancel();
    const view = keepView ? this.view() : null;
    const prev = this.built;
    this.unwatchFit();
    this.unwatchFit = () => {};
    this.detachCursors();
    this.detachCursors = () => {};
    this.complexCache.clear();
    this.chart?.destroy();
    this.chart = null;
    this.built = null;
    this.series = [];
    this.refSeries = [];
    const p = this.plot;
    if (!p || p.points === 0) {
      this.onChange();
      return;
    }
    const steps = this.steps();
    let index: Int32Array[] = [];
    if (steps.length > 1) {
      const all = Float64Array.from(p.x).sort();
      const uniq: number[] = [];
      for (const v of all) if (uniq.length === 0 || uniq[uniq.length - 1] !== v) uniq.push(v);
      this.xs = Float64Array.from(uniq);
      const pos = new Map<number, number>();
      this.xs.forEach((v, i) => pos.set(v, i));
      index = steps.map((s) => Int32Array.from(p.x.subarray(s.start, s.end), (v) => pos.get(v) ?? 0));
    } else {
      this.xs = p.x.subarray(0, p.points);
    }
    const xUnit = this.varUnit(0).unit ?? "";
    // scale keys stay with their unit across rebuilds of the same plot (a kept view's y ranges
    // land on the right axis); then every unit of the plot gets a scale for in-place adds
    const units: string[] = keepView && prev && prev.plot === p ? [...prev.units] : [];
    const got = this.collect(p, steps, index, units, true)!;
    for (const u of this.rawUnits(p)) if (!units.includes(u)) units.push(u);
    this.series = got.list;
    const refs = this.collectRef(p, steps.length === 1);
    this.refSeries = refs.list;
    const data: (Float64Array | (number | null)[])[] = [this.xs, ...got.list.map((s) => s.data), ...refs.list.map((s) => s.data)];
    const series: uPlot.Series[] = [{ label: p.variables[0]?.name ?? "x", value: (_u, v) => (v == null ? "--" : this.isLines ? this.lineLabel(v) : eng(v, xUnit)) }, ...got.opts, ...refs.opts];
    const fg = css("--fg", "#222");
    const gridc = css("--grid", "rgba(0,0,0,0.08)");
    const axisBase = { stroke: fg, grid: { show: this.grid, stroke: gridc, width: 1 }, ticks: { stroke: gridc, width: 1 } };
    const axes: uPlot.Axis[] = [
      { ...axisBase, label: `${p.variables[0]?.name ?? ""}${xUnit ? ` (${xUnit})` : ""}`, values: (_u, t) => t.map((v) => (v == null ? "" : eng(v, xUnit))) },
    ];
    // x = the data extent exactly (uPlot's log-x default rounds out to decade steps: empty band)
    const logX = p.flags.includes("log");
    const scales: uPlot.Scales = { x: { time: false, ...(logX ? { distr: 3 } : {}), range: (_u, a, b) => exactXRange(a, b, logX) } };
    units.forEach((u, i) => {
      const unit = u === "?" ? "" : u;
      scales[`y${i}`] = this.logY ? { distr: 3 } : {};
      axes.push({
        ...axisBase,
        grid: { ...axisBase.grid },
        scale: `y${i}`,
        side: i % 2 === 0 ? 3 : 1,
        label: u === "?" ? "(no unit)" : unit,
        size: 70,
        values: (_u, t) => t.map((v) => (v == null ? "" : eng(v, unit))),
      });
    });
    const rect = this.host.getBoundingClientRect();
    const opts: uPlot.Options = {
      width: Math.max(300, rect.width),
      height: Math.max(200, rect.height - 40),
      series,
      scales,
      axes,
      // area zoom like LTspice: a rectangle in x and y; Alt = x only, Shift = y only (mousedown)
      // no hover dots, but a (hidden) point element per series: uPlot 1.6.32 delSeries calls
      // remove() on it and throws when points are off (show: false)
      cursor: { drag: { x: true, y: true, setScale: false, dist: DRAG_MIN }, points: { show: hiddenCursorPoint } },
      legend: { live: true },
      hooks: {
        setSelect: [(u) => this.onSelect(u)],
        ready: [(u) => this.installChartEvents(u)],
        setScale: [(_u, key) => {
          if (key === "x") this.notifyView();
        }],
        setSeries: [() => this.notifyView()],
        setData: [() => this.notifyView()],
      },
    };
    this.chart = new uPlot(opts, data as uPlot.AlignedData, this.host);
    this.built = { plot: p, mode: this.mode, logY: this.logY, units, steps, index };
    this.gridOnFirstUsed(this.chart);
    this.compactLegend();
    // the canvas gets the height the legend leaves, also after the layout around it settles
    this.unwatchFit = watchFit(this.chart, this.host, 120);
    if (view) this.apply(view, false, false);
    else if (this.xLimit !== null && this.xs.length > 0 && this.xLimit > this.xs[0]) {
      // live run: the x axis spans to the stop time, the trace grows into it
      this.chart.setScale("x", { min: this.xs[0], max: this.xLimit });
    }
    const chart = this.chart;
    this.detachCursors = cursors.attach({
      u: chart,
      lines: this.isLines ? (f) => this.lineNames?.get(f) ?? "" : undefined,
      xUnit: () => this.varUnit(0).unit ?? "",
      unit: (i) => {
        const s = this.series[i - 1];
        return !s || s.unit === "?" ? "" : s.unit;
      },
      complex: (i) => this.complexOf(i),
    });
    this.onChange();
  }

  /** Complex samples of chart series i (its own .step run's x grid), or null for real data. */
  private complexOf(i: number): { xs: Float64Array; re: Float64Array; im: Float64Array } | null {
    if (this.complexCache.has(i)) return this.complexCache.get(i)!;
    let out: { xs: Float64Array; re: Float64Array; im: Float64Array } | null = null;
    const p = this.plot, s = this.series[i - 1];
    const run = s && this.steps()[s.step];
    if (p?.complex && s && run) {
      try {
        const w = this.waveOf(s.trace);
        if (w && w.im) out = { xs: p.x.subarray(run.start, run.end), re: w.re.subarray(run.start, run.end), im: w.im.subarray(run.start, run.end) };
      } catch {
        out = null;
      }
    }
    this.complexCache.set(i, out);
    return out;
  }

  resize(): void {
    if (!this.chart) return;
    this.compactLegend(); // the legend's line count depends on the width (calls back at most once)
    fitChart(this.chart, this.host, 120);
  }

  /**
   * Many traces (e.g. 100 .step runs): the legend becomes a short scroll box with a bar
   * ("100 traces", expand/collapse), so it never pushes the plot out of its area.
   */
  compactLegend(): void {
    const u = this.chart;
    const legend = u?.root.querySelector<HTMLElement>(".u-legend");
    if (!u || !legend) return;
    // shown traces only: the legend drops the rows of hidden runs (steps.ts applySteps)
    const n = u.series.reduce((c, s, i) => c + (i > 0 && s.show !== false ? 1 : 0), 0);
    let bar = u.root.querySelector<HTMLElement>(".fs-legend-bar");
    // the legend's natural height in lines: long run labels wrap to 4 lines at 9 traces, which
    // left a 1280x800 window a plot of a few dozen pixels
    legend.classList.remove("fs-legend-many");
    legend.style.maxHeight = "";
    const row = legend.querySelector<HTMLElement>("tr.u-series:not([hidden])");
    const rowH = row?.offsetHeight ?? 0;
    const lines = this.host.clientHeight >= 420 ? 2 : 1;
    const many = n > LEGEND_MANY || (rowH > 0 && legend.scrollHeight > rowH * (lines + 0.5));
    legend.classList.toggle("fs-legend-many", many);
    if (!many) {
      legend.classList.remove("fs-legend-open");
      if (bar) {
        bar.remove();
        this.resize();
      }
      return;
    }
    let b = bar?.querySelector("button");
    const added = !bar;
    if (!bar || !b) {
      bar = document.createElement("div");
      bar.className = "fs-legend-bar";
      b = document.createElement("button");
      b.type = "button";
      b.addEventListener("click", () => {
        this.legendOpen = !this.legendOpen;
        this.compactLegend();
        this.resize();
      });
      bar.append(b);
      legend.before(bar);
    }
    legend.classList.toggle("fs-legend-open", this.legendOpen);
    // collapsed: whole legend lines only (a half-cut line looked like rows running under the
    // overview strip); two lines on a tall plot, one on a short one
    if (!this.legendOpen && rowH > 0) legend.style.maxHeight = `${rowH * lines}px`;
    b.textContent = this.legendOpen ? `${n} traces: show less` : `${n} traces: show all`;
    b.setAttribute("aria-expanded", String(this.legendOpen));
    if (added) this.resize();
  }

  /** y scales with traces (the chart also has hidden scales for other units of the plot). */
  private yScales(): string[] {
    return this.chart ? [...new Set(this.series.map((s) => s.scale))].filter((k) => this.chart!.scales[k]) : [];
  }

  private viewListeners = new Set<() => void>();

  /** Calls `fn` when the x view, the data or the shown traces change (the overview strip). */
  onView(fn: () => void): () => void {
    this.viewListeners.add(fn);
    return () => this.viewListeners.delete(fn);
  }

  private notifyView(): void {
    for (const fn of this.viewListeners) fn();
  }

  /** What the overview strip draws: x data, the shown traces with colour and scale, the full bounds. */
  overviewSource(): {
    xs: Float64Array;
    series: { data: SeriesInfo["data"]; stroke: string; scale: string }[];
    bounds: Range;
    logX: boolean;
    logY: boolean;
  } | null {
    const u = this.chart;
    if (!u || this.xs.length === 0) return null;
    const series = this.series
      .map((s, i) => ({ s, i, us: u.series[i + 1] }))
      .filter(({ us }) => us && us.show !== false)
      .map(({ s, i }) => ({ data: s.data, stroke: seriesStroke(u, i + 1), scale: s.scale }));
    return { xs: this.xs, series, bounds: this.bounds(), logX: this.logX(), logY: this.logY };
  }

  /** Sets the x range from the overview strip (y stays); `push` once per gesture for Undo. */
  setXRange(x: [number, number], push: boolean): void {
    const v = this.view();
    if (v) this.apply({ x, y: v.y }, push, true);
  }

  /** Sets x and y from the overview strip (zoom.ts clamp in both axes); `push` once per gesture. */
  setView(r: Range, push: boolean): void {
    if (this.chart) this.apply(r, push, true);
  }

  /** The current view: x range and y range per scale. */
  view(): Range | null {
    const u = this.chart;
    if (!u) return null;
    const y: Record<string, [number, number]> = {};
    for (const k of this.yScales()) y[k] = [u.scales[k].min ?? 0, u.scales[k].max ?? 1];
    return { x: [u.scales.x.min ?? 0, u.scales.x.max ?? 1], y };
  }

  /** Sets the view; `user`: a zoom/pan by the user (stops following a live run). */
  private apply(r: Range, push = true, user = true): void {
    const u = this.chart;
    if (!u) return;
    if (user) this.userView();
    r = clampView(r, this.bounds(), this.logX(), this.logY);
    if (push) {
      const cur = this.view();
      if (cur) this.history.push(cur);
      if (this.history.length > 50) this.history.shift();
    }
    u.batch(() => {
      u.setScale("x", { min: r.x[0], max: r.x[1] });
      for (const [k, v] of Object.entries(r.y)) if (u.scales[k]) u.setScale(k, { min: v[0], max: v[1] });
    });
  }

  private dataXRange(): [number, number] {
    const xs = this.xs;
    let lo = Infinity, hi = -Infinity;
    for (const v of xs) {
      if (v < lo) lo = v;
      if (v > hi) hi = v;
    }
    return lo < hi ? [lo, hi] : [lo - 1, hi + 1];
  }

  /** y ranges of the visible traces within [x0, x1], per scale, with a 5 % margin. */
  private fitY(x0: number, x1: number): Record<string, [number, number]> {
    const out: Record<string, [number, number]> = {};
    const xs = this.xs;
    const stepped = (this.built?.steps.length ?? 0) > 1;
    for (const s of this.series) {
      const d = s.data;
      let [lo, hi] = out[s.scale] ?? [Infinity, -Infinity];
      out[s.scale] = [lo, hi];
      if (stepped && this.runHidden(s.step)) continue; // hidden runs do not widen the fit
      const e = this.extent(xs, d, x0, x1);
      out[s.scale] = [Math.min(lo, e[0]), Math.max(hi, e[1])];
    }
    // the pinned run's series widen the fit of their (already used) scales
    for (const s of this.refSeries) {
      const r = out[s.scale];
      if (!r) continue;
      const e = this.extent(xs, s.data, x0, x1);
      out[s.scale] = [Math.min(r[0], e[0]), Math.max(r[1], e[1])];
    }
    for (const k of Object.keys(out)) {
      let [lo, hi] = out[k];
      if (!(lo <= hi)) [lo, hi] = [0, 1];
      if (this.logY) {
        out[k] = [lo / 1.2, hi * 1.2];
        continue;
      }
      const pad = hi > lo ? (hi - lo) * 0.05 : Math.abs(hi) * 0.05 || 1;
      out[k] = [lo - pad, hi + pad];
    }
    return out;
  }

  /** Per-series y extent over an x window, by data array: a trace toggle (fitY of the
   *  selection change, then bounds() for the overview) rescans only the new series, not all. */
  private extentCache = new WeakMap<object, { xs: Float64Array; n: number; x0: number; x1: number; logY: boolean; e: [number, number] }>();
  private extent(xs: Float64Array, d: SeriesInfo["data"], x0: number, x1: number): [number, number] {
    const c = this.extentCache.get(d as object);
    if (c && c.xs === xs && c.n === xs.length && c.x0 === x0 && c.x1 === x1 && c.logY === this.logY) return c.e;
    let lo = Infinity, hi = -Infinity;
    for (let i = 0; i < xs.length; i++) {
      if (xs[i] < x0 || xs[i] > x1) continue;
      const v = d[i];
      if (v == null || !Number.isFinite(v) || (this.logY && v <= 0)) continue;
      if (v < lo) lo = v;
      if (v > hi) hi = v;
    }
    const e: [number, number] = [lo, hi];
    // a live run writes into its columns in place: never cache those (the row count is not enough)
    if (!this.live) this.extentCache.set(d as object, { xs, n: xs.length, x0, x1, logY: this.logY, e });
    return e;
  }

  private boundsCache: { key: unknown[]; r: Range } | null = null;

  /**
   * The zoom-out limit: x = the data extent (a live run: first row to the .tran stop time),
   * y = the auto-range of the traces over that x extent with the 5 % margin of fitY.
   * Space/double-click reset to exactly this view.
   */
  private bounds(): Range {
    const xs = this.xs;
    const key = [this.series, this.refSeries, xs, xs.length, this.logY, this.xLimit, this.live];
    const c = this.boundsCache;
    if (c && c.key.length === key.length && c.key.every((v, i) => v === key[i])) return c.r;
    const x: [number, number] = this.live && xs.length > 0 ? this.followRange().x : this.dataXRange();
    const r = { x, y: this.fitY(x[0], x[1]) };
    this.boundsCache = { key, r };
    return r;
  }

  resetZoom(): void {
    if (this.live) {
      // a live run: reset = follow the growing data again (keeps the undo history)
      const v = this.view();
      if (v) this.history.push(v);
      this.follow = false;
      this.setFollow(true);
      return;
    }
    this.apply(this.bounds(), true, false);
    this.userZoomed = false;
  }

  undoZoom(): void {
    const r = this.history.pop();
    if (r) this.apply(r, false);
  }

  autoscaleY(): void {
    const v = this.view();
    if (v) this.apply({ x: v.x, y: this.fitY(v.x[0], v.x[1]) });
  }

  private logX(): boolean {
    return !!this.plot?.flags.includes("log");
  }

  /** Zooms x by `f` (< 1 = in) around data value `at` (default: centre). */
  zoomX(f: number, at?: number, push = true): void {
    const v = this.view();
    if (!v) return;
    this.apply({ x: scaleAround(v.x[0], v.x[1], at ?? NaN, f, this.logX()), y: v.y }, push);
  }

  /** Zooms every y scale by `f` around the pixel row `py` (default: centre; log y in decades). */
  zoomY(f: number, py?: number, push = true): void {
    const u = this.chart, v = this.view();
    if (!u || !v) return;
    const y: Record<string, [number, number]> = {};
    for (const [k, [a, b]] of Object.entries(v.y)) y[k] = scaleAround(a, b, py !== undefined ? u.posToVal(py, k) : NaN, f, this.logY);
    this.apply({ x: v.x, y }, push);
  }

  /** Pans by a fraction of the visible range (x and/or y). */
  pan(fx: number, fy: number, push = true): void {
    const v = this.view();
    if (!v) return;
    const lg = this.logX();
    const T = (x: number) => (lg ? Math.log10(x) : x), I = (x: number) => (lg ? 10 ** x : x);
    const [a, b] = v.x.map(T);
    const dx = (b - a) * fx;
    const y: Record<string, [number, number]> = {};
    for (const [k, [c, d]] of Object.entries(v.y)) y[k] = [c + (d - c) * fy, d + (d - c) * fy];
    this.apply({ x: [I(a + dx), I(b + dx)], y }, push);
  }

  toggleGrid(): void {
    this.grid = !this.grid;
    this.draw(true);
  }

  /** Log y is allowed when every visible value is positive (not for dB/phase). */
  toggleLogY(): string | null {
    if (!this.logY) {
      const bad = this.series.some((s) => s.unit === "dB" || s.unit === "°" || Array.from(s.data as ArrayLike<number | null>).some((v) => v != null && v <= 0));
      if (bad) return "log y needs positive values (not dB or phase)";
    }
    this.logY = !this.logY;
    this.draw(false);
    return null;
  }

  // ---------- selection zoom, cursors ----------

  private onSelect(u: uPlot): void {
    const s = u.select;
    if (s.width < DRAG_MIN && s.height < DRAG_MIN) return;
    const v = this.view()!;
    const zx = !!u.cursor.drag?.x && s.width >= DRAG_MIN;
    const zy = !!u.cursor.drag?.y && s.height >= DRAG_MIN;
    const x: [number, number] = zx ? [u.posToVal(s.left, "x"), u.posToVal(s.left + s.width, "x")] : v.x;
    const y: Record<string, [number, number]> = {};
    for (const k of Object.keys(v.y)) y[k] = zy ? [u.posToVal(s.top + s.height, k), u.posToVal(s.top, k)] : v.y[k];
    if (zx || zy) this.apply({ x, y });
    u.setSelect({ left: 0, top: 0, width: 0, height: 0 }, false);
  }

  private installChartEvents(u: uPlot): void {
    // the measurement cursors' click/drag handling is in cursorbox.ts
    u.over.addEventListener(
      "mousedown",
      (e) => {
        u.cursor.drag!.x = !e.shiftKey;
        u.cursor.drag!.y = !e.altKey;
      },
      true,
    );
    u.over.addEventListener("dblclick", () => this.resetZoom());
  }

  /** Value of a series at data x (linear interpolation between the neighbouring samples). */
  valueAt(s: SeriesInfo, x: number): number | null {
    const xs = this.xs, d = s.data;
    let lo = 0, hi = xs.length - 1;
    if (hi < 0) return null;
    while (hi - lo > 1) {
      const m = (lo + hi) >> 1;
      if (xs[m] <= x) lo = m;
      else hi = m;
    }
    let a = lo, b = hi;
    while (a >= 0 && d[a] == null) a--;
    while (b < xs.length && d[b] == null) b++;
    if (a < 0 && b >= xs.length) return null;
    if (a < 0) return d[b] as number;
    if (b >= xs.length) return d[a] as number;
    const ya = d[a] as number, yb = d[b] as number;
    return xs[b] === xs[a] ? ya : ya + ((yb - ya) * (x - xs[a])) / (xs[b] - xs[a]);
  }

  // ---------- export ----------

  /** PNG of the chart canvas on the current theme's background. */
  pngBlob(): Promise<Blob | null> {
    const u = this.chart;
    if (!u) return Promise.resolve(null);
    const src = u.ctx.canvas;
    const c = document.createElement("canvas");
    c.width = src.width;
    c.height = src.height;
    const ctx = c.getContext("2d")!;
    ctx.fillStyle = css("--bg", "#fff");
    ctx.fillRect(0, 0, c.width, c.height);
    ctx.drawImage(src, 0, 0);
    return new Promise((res) => c.toBlob(res, "image/png"));
  }

  /** SVG of the chart as drawn (box, ticks, labels, visible traces in the visible range); null without a chart. */
  svg(title: string): string | null {
    const u = this.chart;
    if (!u) return null;
    const dpr = window.devicePixelRatio || 1;
    const box = { left: u.bbox.left / dpr, top: u.bbox.top / dpr, width: u.bbox.width / dpr, height: u.bbox.height / dpr };
    type AxisInt = uPlot.Axis & { _show?: boolean; _pos?: number; _splits?: number[]; _values?: (string | number | null)[] };
    const axes: SvgAxis[] = [];
    for (const a of u.axes as AxisInt[]) {
      if (a._show === false || a.show === false || !a._splits || !a._values || a._pos == null) continue;
      const side = (a.side ?? 2) as 0 | 1 | 2 | 3;
      const scale = a.scale ?? "x";
      const horiz = side === 0 || side === 2;
      const off = horiz ? box.left : box.top;
      const ticks = a._splits
        .map((v, i) => ({ at: off + u.valToPos(v, scale), label: String(a._values![i] ?? "") }))
        .filter((t) => Number.isFinite(t.at));
      const pos = a._pos; // uPlot: the axis line (CSS px), on every side
      const grid = !!(a.grid && (a.grid as { show?: boolean }).show !== false);
      axes.push({ side, pos, ticks, label: typeof a.label === "string" ? a.label : "", grid });
    }
    const xs = this.xs;
    const [x0, x1] = [u.scales.x.min ?? -Infinity, u.scales.x.max ?? Infinity];
    // the visible rows plus one on each side (the line runs to the box edge; the clip cuts it)
    let a = 0, b = xs.length - 1;
    while (a < xs.length && xs[a] < x0) a++;
    while (b >= 0 && xs[b] > x1) b--;
    a = Math.max(0, a - 1);
    b = Math.min(xs.length - 1, b + 1);
    const series: SvgSeries[] = [];
    this.series.forEach((s, i) => {
      const us = u.series[i + 1];
      if (!us || us.show === false) return;
      const sc = us.scale ?? s.scale;
      const d = tracePath(
        xs.length,
        (k) => (k < a || k > b ? NaN : box.left + u.valToPos(xs[k], "x")),
        (k) => {
          const v = s.data[k];
          return v == null || !Number.isFinite(v) || (this.logY && v <= 0) ? NaN : box.top + u.valToPos(v, sc);
        },
        us.spanGaps === true,
      );
      const stroke = seriesStroke(u, i + 1);
      series.push({ label: String(us.label ?? s.trace), stroke, width: typeof us.width === "number" ? us.width : 1, dash: us.dash, d });
    });
    return plotSvg({
      width: u.width,
      height: u.height,
      box,
      title,
      bg: css("--bg", "#fff"),
      fg: css("--fg", "#222"),
      gridColor: css("--grid", "rgba(0,0,0,0.08)"),
      axes,
      series,
    });
  }

  /** CSV of the visible traces within the visible x range. */
  csv(): string {
    const u = this.chart;
    if (!u) return "";
    const v = this.view()!;
    const shown = this.series.map((s, i) => ({ s, i })).filter(({ i }) => u.series[i + 1]?.show !== false);
    const xu = this.varUnit(0).unit;
    const head = [`${this.plot?.variables[0]?.name ?? "x"}${xu ? ` (${xu})` : ""}`, ...shown.map(({ s, i }) => `${String(u.series[i + 1].label)}${s.unit !== "?" ? ` (${s.unit})` : ""}`)];
    const lines = [head.map((h) => `"${h.replace(/"/g, '""')}"`).join(",")];
    for (let k = 0; k < this.xs.length; k++) {
      const x = this.xs[k];
      if (x < Math.min(...v.x) || x > Math.max(...v.x)) continue;
      lines.push([x, ...shown.map(({ s }) => s.data[k] ?? "")].join(","));
    }
    return lines.join("\n") + "\n";
  }

  // ---------- wheel, trackpad, touch ----------

  // A pinch (trackpad ctrl+wheel, Safari gesture*, two touch pointers) zooms x and y together
  // (pinch.ts); the wheel / two-finger scroll pans or zooms one axis; one finger pans. Every
  // gesture is one undo step.
  private installGestures(): void {
    installPinch(this.host, {
      zoom: (f, cx, cy, axes, start) => this.pinch(f, cx, cy, axes, start),
      wheel: (e, start) => {
        const u = this.chart;
        if (!u) return;
        const r = u.over.getBoundingClientRect();
        const at = u.posToVal(e.clientX - r.left, "x");
        const py = e.clientY - r.top;
        const unit = e.deltaMode === 1 ? 16 : 1;
        const dx = e.deltaX * unit, dy = e.deltaY * unit;
        if (Math.abs(dx) > Math.abs(dy)) this.pan(dx / Math.max(1, r.width), 0, start);
        else if (e.altKey) this.pan(0, -dy / Math.max(1, r.height), start);
        else if (e.shiftKey) this.zoomY(Math.exp(dy * 0.002), py, start);
        else this.zoomX(Math.exp(dy * 0.002), at, start);
      },
      pan: (dx, dy, start) => {
        const u = this.chart;
        if (!u) return;
        const r = u.over.getBoundingClientRect();
        this.pan(-dx / Math.max(1, r.width), dy / Math.max(1, r.height), start);
      },
    });
  }

  /** Pinch zoom by `f` around a client point: x and y by the same factor (`axes` limits it). */
  pinch(f: number, cx: number, cy: number, axes: PinchAxes, push = true): void {
    const u = this.chart, v = this.view();
    if (!u || !v) return;
    const r = u.over.getBoundingClientRect();
    const y: Record<string, number> = {};
    for (const k of Object.keys(v.y)) y[k] = u.posToVal(cy - r.top, k);
    this.apply(pinchView(v, f, { x: u.posToVal(cx - r.left, "x"), y }, axes, this.logX(), () => this.logY), push);
  }
}
