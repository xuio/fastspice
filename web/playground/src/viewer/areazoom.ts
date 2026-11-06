// Area zoom for the viewer charts (panes, FFT, Bode, Nyquist, Cartesian), as in the main plot
// and LTspice: left-drag a rectangle zooms x and y, Alt/Option-drag x only, Shift-drag y only,
// a drag under DRAG_MIN px is a click; a trackpad/touch pinch zooms x and y around the pointer
// (pinch.ts). Backspace undoes, Space and double-click reset.
// Views re-render on every live update while a run streams; a user view is remembered by the
// chart's key and re-applied to the new chart, so a zoom survives the stream.
import uPlot from "uplot";
import { DRAG_MIN } from "../plot";
import { installPinch } from "../pinch";
import { clampView, extent, padRange, pinchView, type Range } from "../zoom";

interface Zoomer {
  u: uPlot;
  key: string;
  history: Range[];
}

const mounted = new Set<Zoomer>();
/** User views by chart key (cleared when a new run starts). */
const memory = new Map<string, { view: Range; history: Range[] }>();

export function clearViewZooms(): void {
  memory.clear();
}

/** True while the chart with this key shows a user zoom (not its auto range). */
export function isViewZoomed(key: string): boolean {
  return memory.has(key);
}

const yKeys = (u: uPlot) => Object.keys(u.scales).filter((k) => k !== "x");

function view(u: uPlot): Range {
  const y: Record<string, [number, number]> = {};
  for (const k of yKeys(u)) y[k] = [u.scales[k].min ?? 0, u.scales[k].max ?? 1];
  return { x: [u.scales.x.min ?? 0, u.scales.x.max ?? 1], y };
}

const isLog = (u: uPlot, k: string) => u.scales[k]?.distr === 3;

/** Zoom-out limit of a viewer chart: its own x extent, y = auto-range of each scale + 5 %. */
function bounds(u: uPlot): Range | null {
  // XY charts (uPlot mode 2: data[0] is null, one [xs, ys] facet per series) keep their own
  // auto range (equal aspect), so they get no zoom-out limit
  if (u.data[0] == null) return null;
  const x = extent(u.data[0] as ArrayLike<number | null>, isLog(u, "x"));
  if (!x) return null;
  const y: Record<string, [number, number]> = {};
  for (const k of yKeys(u)) {
    let lo = Infinity, hi = -Infinity;
    u.series.forEach((s, i) => {
      if (i === 0 || s.scale !== k) return;
      const e = extent(u.data[i] as ArrayLike<number | null>, isLog(u, k));
      if (e) [lo, hi] = [Math.min(lo, e[0]), Math.max(hi, e[1])];
    });
    if (lo <= hi) y[k] = padRange(lo, hi, 0.05, isLog(u, k));
  }
  return { x, y };
}

/** Sets a view, clamped to the chart's bounds (zoom-out and pan stop at the data). */
function setView(u: uPlot, r: Range): void {
  const b = bounds(u);
  if (b) r = clampView(r, b, isLog(u, "x"), false);
  u.batch(() => {
    u.setScale("x", { min: r.x[0], max: r.x[1] });
    for (const [k, v] of Object.entries(r.y)) if (u.scales[k]) u.setScale(k, { min: v[0], max: v[1] });
  });
}

function remember(z: Zoomer): void {
  memory.set(z.key, { view: view(z.u), history: z.history });
}

/** uPlot options for area zoom: the drag only draws the box; setSelect applies it. */
export function areaZoomOpts(opts: Omit<uPlot.Options, "width" | "height">): Omit<uPlot.Options, "width" | "height"> {
  const zoom = (u: uPlot) => {
    const z = [...mounted].find((m) => m.u === u);
    const s = u.select;
    const d = u.cursor.drag!;
    const zx = !!d.x && s.width >= DRAG_MIN, zy = !!d.y && s.height >= DRAG_MIN;
    if (z && (zx || zy)) {
      const v = view(u);
      const y: Record<string, [number, number]> = {};
      for (const k of Object.keys(v.y)) y[k] = zy ? [u.posToVal(s.top + s.height, k), u.posToVal(s.top, k)] : v.y[k];
      z.history.push(v);
      if (z.history.length > 50) z.history.shift();
      setView(u, { x: zx ? [u.posToVal(s.left, "x"), u.posToVal(s.left + s.width, "x")] : v.x, y });
      remember(z);
    }
    u.setSelect({ left: 0, top: 0, width: 0, height: 0 }, false);
  };
  const hooks = opts.hooks ?? {};
  return {
    ...opts,
    cursor: {
      ...opts.cursor,
      drag: { ...opts.cursor?.drag, x: true, y: true, uni: undefined, dist: DRAG_MIN, setScale: false },
      // our own double-click reset (uPlot's would only reset x)
      bind: { ...opts.cursor?.bind, dblclick: () => null },
    },
    hooks: { ...hooks, setSelect: [...(hooks.setSelect ?? []), zoom] },
  } as Omit<uPlot.Options, "width" | "height">;
}

/** Wires a mounted chart: modifier keys, double-click reset, a remembered view. Returns detach. */
export function attachAreaZoom(u: uPlot, key: string): () => void {
  const z: Zoomer = { u, key, history: [] };
  mounted.add(z);
  const down = (e: MouseEvent) => {
    u.cursor.drag!.x = !e.shiftKey;
    u.cursor.drag!.y = !e.altKey;
  };
  const dbl = () => reset(z);
  u.over.addEventListener("mousedown", down, true);
  u.over.addEventListener("dblclick", dbl);
  // pinch: x and y by one factor around the pointer, one undo step per gesture (the plain
  // wheel keeps scrolling the page)
  u.over.style.touchAction = "none";
  const unpinch = installPinch(u.over, {
    zoom: (f, cx, cy, axes, start) => {
      const v = view(u), r = u.over.getBoundingClientRect();
      const y: Record<string, number> = {};
      for (const k of Object.keys(v.y)) y[k] = u.posToVal(cy - r.top, k);
      if (start) {
        z.history.push(v);
        if (z.history.length > 50) z.history.shift();
      }
      setView(u, pinchView(v, f, { x: u.posToVal(cx - r.left, "x"), y }, axes, isLog(u, "x"), (k) => isLog(u, k)));
      remember(z);
    },
  });
  const m = memory.get(key);
  if (m) {
    z.history = m.history;
    setView(u, m.view);
  }
  return () => {
    unpinch();
    mounted.delete(z);
    u.over.removeEventListener("mousedown", down, true);
    u.over.removeEventListener("dblclick", dbl);
  };
}

function reset(z: Zoomer): void {
  z.history.push(view(z.u));
  const b = bounds(z.u);
  if (b) setView(z.u, b);
  else z.u.setData(z.u.data, true); // no finite data: uPlot's own auto range
  memory.delete(z.key);
}

/** Space: resets every mounted viewer chart. False when no viewer chart is shown. */
export function resetViewZoom(): boolean {
  for (const z of mounted) reset(z);
  return mounted.size > 0;
}

/** Backspace: undoes the last zoom of every mounted viewer chart. False when none is shown. */
export function undoViewZoom(): boolean {
  for (const z of mounted) {
    const r = z.history.pop();
    if (!r) continue;
    setView(z.u, r);
    remember(z);
  }
  return mounted.size > 0;
}
