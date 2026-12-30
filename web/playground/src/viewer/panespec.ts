// per-pane view types. Each plot pane shows its traces as a waveform (time / AC
// magnitude-phase), FFT spectrum, EMC receiver, Bode, Nyquist, Re/Im or XY; the type and the
// view options (FFT window, unit, limits ...) are stored per pane with the layout. No DOM here
// (unit-tested in panespec.test.ts); panes.ts renders.
import type { RawPlot } from "fastspice";
import type { PaneUi, ViewSettings } from "./views";
// type-only imports: node --test loads this file without a bundler
import type { PaneOpts, PaneType } from "./settings";
import type { EdgeOpts } from "./edge";

export type { PaneOpts, PaneType } from "./settings";

const isTimeReal = (p: RawPlot) => p.variables[0]?.type === "time" && !p.complex;
const isAcPlot = (p: RawPlot) => p.plotname !== "Harmonic Balance" && p.complex && !!p.imag && p.variables[0]?.type === "frequency";

/** Pane types in menu order: id, label, available for this plot. */
export const PANE_TYPES: { id: PaneType; label: (p: RawPlot) => string; ok: (p: RawPlot) => boolean }[] = [
  { id: "wave", label: (p) => (isAcPlot(p) ? "AC magnitude / phase" : p.plotname === "Harmonic Balance" ? "Lines (magnitude / phase)" : "Waveform"), ok: (p) => p.points > 0 },
  { id: "fft", label: () => "FFT spectrum", ok: isTimeReal },
  { id: "emc", label: () => "EMC receiver (dBµV, limits)", ok: isTimeReal },
  { id: "stft", label: () => "Spectrogram (short-time FFT)", ok: isTimeReal },
  { id: "edge", label: () => "Edge ringing (switching edges)", ok: isTimeReal },
  { id: "bode", label: () => "Bode (dB + phase / group delay)", ok: isAcPlot },
  { id: "nyquist", label: () => "Nyquist", ok: isAcPlot },
  { id: "cartesian", label: () => "Re / Im", ok: isAcPlot },
  { id: "xy", label: () => "XY", ok: isTimeReal },
];

/** Pane pi's type: its stored one if this plot supports it, else the waveform. */
export function paneTypeOf(set: ViewSettings, pi: number, p: RawPlot): PaneType {
  const t = set.paneViews?.[pi];
  const def = PANE_TYPES.find((x) => x.id === t);
  return def && def.ok(p) ? def.id : "wave";
}

/** The view id a pane type renders with (the EMC receiver is the FFT view with its options). */
export function viewIdOf(t: PaneType): string {
  return t === "emc" ? "fft" : t;
}

/**
 * The settings object a pane's view works on: the shared defaults, the pane's own options on
 * top, and a view key of its own (zoom state per pane). `xy` is never inherited: a pane's XY
 * plot starts from its own traces.
 */
export function paneSettings(global: ViewSettings, own: PaneOpts | undefined, pi: number, t: PaneType): ViewSettings {
  const base: ViewSettings = { ...global, xy: undefined };
  return { ...base, ...(own ?? {}), view: `pane${pi}:${t}` };
}

/** Make sure the per-pane arrays are as long as the pane list. */
function fit(set: ViewSettings): { views: string[]; opts: PaneOpts[] } {
  const n = set.panes.length;
  const views = Array.from({ length: n }, (_, i) => set.paneViews?.[i] ?? "wave");
  const opts = Array.from({ length: n }, (_, i) => set.paneOpts?.[i] ?? {});
  set.paneViews = views;
  set.paneOpts = opts;
  return { views, opts };
}

/**
 * Switch pane pi to type t. The EMC receiver type turns on dBµV, the receiver and CISPR 32
 * Class B limits (unless the pane already has limits); FFT turns the receiver off.
 */
export function setPaneType(set: ViewSettings, pi: number, t: PaneType): void {
  const { views, opts } = fit(set);
  views[pi] = t;
  const o = { ...opts[pi] };
  if (t === "emc") {
    o.fftUnit = "dbu";
    o.fftRx = true;
    if (!o.fftLimits || o.fftLimits === "off") o.fftLimits = "cispr32b";
  } else if (t === "fft") o.fftRx = false;
  opts[pi] = o;
}

/** pane pi's header state (collapsed, settings drawer open). */
export function paneUiOf(set: ViewSettings, pi: number): PaneUi {
  return set.paneUi?.[pi] ?? {};
}

/** Change pane pi's header state; the list stays as long as the pane list. */
export function setPaneUi(set: ViewSettings, pi: number, u: PaneUi): void {
  if (pi < 0 || pi >= set.panes.length) return;
  const list = Array.from({ length: set.panes.length }, (_, i) => set.paneUi?.[i] ?? {});
  list[pi] = { ...(u.collapsed ? { collapsed: true } : {}), ...(u.settings ? { settings: true } : {}) };
  set.paneUi = list;
}

/** Pane header height (px, viewer.css .fsv-pane-bar). */
export const PANE_HEAD_PX = 32;

/**
 * the smallest readable height of a pane (px). A spectrogram gets per shown
 * run (at most RUN_BAND_CAP) a band per trace plus its status line, time axis and spectrum at
 * cursor; a waveform pane with the spectrum at cursor one spectrum per run. When the panes need
 * more than the column has, the pane stack scrolls instead of squeezing them.
*/
export function paneMinHeight(t: PaneType, o: { runs: number; traces: number; atCursor?: boolean; collapsed?: boolean }): number {
  if (o.collapsed) return PANE_HEAD_PX;
  const runs = Math.min(4, Math.max(1, Math.floor(o.runs) || 1));
  const traces = Math.min(8, Math.max(1, Math.floor(o.traces) || 1));
  switch (t) {
    case "stft":
      // per run: status 20 + bands 76 each + time axis 50 + spectrum at cursor 130
      return PANE_HEAD_PX + 30 + runs * (20 + traces * 76 + 50 + 130);
    case "edge":
      return PANE_HEAD_PX + 360;
    case "fft":
    case "emc":
      return PANE_HEAD_PX + 260;
    case "wave":
      return PANE_HEAD_PX + 190 + (o.atCursor ? 30 + runs * 140 : 0);
    default:
      return PANE_HEAD_PX + 210;
  }
}

/** The maximized pane, if it still exists. */
export function paneMaxOf(set: ViewSettings): number | null {
  const m = set.paneMax;
  return m != null && m >= 0 && m < set.panes.length && set.panes.length > 1 ? m : null;
}

/** Store pane pi's options. */
export function setPaneOpts(set: ViewSettings, pi: number, o: PaneOpts): void {
  fit(set).opts[pi] = o;
}

/** Add a pane (traces, type, options); returns its index. */
export function addPane(set: ViewSettings, traces: string[], t: PaneType = "wave", o: PaneOpts = {}): number {
  fit(set);
  set.panes.push([...traces]);
  set.paneViews!.push("wave");
  set.paneOpts!.push({});
  const pi = set.panes.length - 1;
  setPaneType(set, pi, t);
  setPaneOpts(set, pi, { ...set.paneOpts![pi], ...o });
  return pi;
}

/** Remove pane pi with its type, options and AC mode. */
export function removePane(set: ViewSettings, pi: number): void {
  fit(set);
  set.panes.splice(pi, 1);
  set.paneViews!.splice(pi, 1);
  set.paneOpts!.splice(pi, 1);
  set.paneAc?.splice(pi, 1);
  set.paneUi?.splice(pi, 1);
  if (set.paneMax != null) set.paneMax = set.paneMax === pi ? undefined : set.paneMax > pi ? set.paneMax - 1 : set.paneMax;
}

/**
 * Start the pane layout from the main plot's traces when it has no traces at all (first use,
 * or a deck where none of the stored traces exist); the per-pane types and options go with it.
 */
export function ensurePanes(set: ViewSettings, mainTraces: readonly string[]): void {
  if (set.panes.length > 0 && set.panes.some((ts) => ts.length > 0)) return;
  set.panes = [[...mainTraces]];
  set.paneViews = ["wave"];
  set.paneOpts = [{}];
  set.paneAc = undefined;
  set.paneUi = undefined;
  set.paneMax = undefined;
}

/** A pane command (command.ts plot / fft / emc), reduced to what the layout needs. */
export interface PaneCommand {
  type: "wave" | "fft" | "emc" | "stft" | "edge";
  trace: string;
  /** 0-based pane, null = a new pane. */
  pane: number | null;
  window?: string;
  /** FFT points, 0 = automatic. */
  n?: number;
  range?: [number, number] | null;
  /** stft: window length (s, 0 = auto), overlap and the EMC options; undefined = keep the pane's. */
  stft?: { len?: number; rbw?: number; overlap?: number; preset?: ViewSettings["stftPreset"]; show?: ViewSettings["stftShow"]; pool?: ViewSettings["stftPool"]; pad?: number; marks?: number; scale?: ViewSettings["stftScale"]; masks?: boolean; fmax?: number | "auto" };
  /** edge: options to set on the pane (merged over its own). */
  edge?: Partial<EdgeOpts>;
}

/**
 * Apply a pane command: a new pane with the trace, or the trace added to pane `pane` (switched
 * to the command's type for fft / emc, with its window options). Returns the pane index or an
 * error text.
 */
export function applyPaneCommand(set: ViewSettings, mainTraces: readonly string[], c: PaneCommand): number | string {
  ensurePanes(set, mainTraces);
  const o: PaneOpts = {};
  if (c.type === "edge") {
    if (c.edge) o.edge = { ...(c.pane !== null ? set.paneOpts?.[c.pane]?.edge : undefined), ...c.edge };
  } else if (c.type === "stft") {
    if (c.window) o.stftWindow = c.window;
    const q = c.stft ?? {};
    if (q.len !== undefined) [o.stftLen, o.stftRbw] = [q.len, 0];
    if (q.rbw !== undefined) [o.stftRbw, o.stftLen] = [q.rbw, 0];
    if (q.overlap !== undefined) o.stftOverlap = q.overlap;
    // A length or RBW makes the preset "custom" unless the command names one
    if (q.preset !== undefined) o.stftPreset = q.preset;
    else if (q.len !== undefined || q.rbw !== undefined) o.stftPreset = "custom";
    if (q.show !== undefined) o.stftShow = q.show;
    if (q.pool !== undefined) o.stftPool = q.pool;
    if (q.pad !== undefined) o.stftPad = q.pad;
    if (q.marks !== undefined) o.stftMarks = q.marks;
    if (q.scale !== undefined) o.stftScale = q.scale;
    if (q.masks !== undefined) o.stftMasks = q.masks;
    if (q.fmax === "auto") [o.stftAutoF, o.stftFmax] = [true, 0];
    else if (q.fmax !== undefined) [o.stftAutoF, o.stftFmax] = [false, q.fmax];
  } else if (c.type !== "wave") {
    if (c.window) o.fftWindow = c.window;
    if (c.n !== undefined) o.fftN = c.n;
    if (c.range) {
      o.fftT = [c.range[0], c.range[1]];
      o.fftRange = "hint";
    } else o.fftRange = "all";
  }
  if (c.pane === null) return addPane(set, [c.trace], c.type, o);
  const pi = c.pane;
  const n = set.panes.length;
  if (pi >= n) return `there ${n === 1 ? "is 1 pane" : `are ${n} panes`}: use pane=1..${n} or pane=new`;
  if (c.type !== "wave") {
    if (fit(set).views[pi] !== c.type) setPaneType(set, pi, c.type);
    setPaneOpts(set, pi, { ...set.paneOpts![pi], ...o });
  }
  if (!set.panes[pi].includes(c.trace)) set.panes[pi].push(c.trace);
  return pi;
}
