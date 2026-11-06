// Spectrogram pane (short-time FFT) and the spectrum at the time cursor.
// Spectrogram: one band per trace, x = time (joined to the waveform panes' x zoom through
// panes.ts' StftLink), y = frequency (log or linear), colour = level, drawn into the uPlot
// canvas in a draw hook. Frames are computed in workers (stft.worker.ts; fft.ts stftAnalyze),
// capped to about the pane's pixel width. For EMC use: resolution as RBW with presets
// (edges / harmonics from the detected switching period, CISPR RBWs), low-leakage windows, zero
// padding, power-mean pooling (RBW-consistent; max = peak-hold), narrowband emphasis ("above
// floor", "change vs median"), narrowband markers with interpolated peaks, absolute / limit
// colour scales, validity masks (time-step resolution, 1 / length, numerical floor) and
// an automatic f-max. Spectrum at cursor: the frame centred on the time cursor (measurement
// cursor 1 when the cursors are on, else the clicked time, else the mouse), all traces as lines
// with peak markers and a peak table; its window is shaded on the waveform panes.
import type { RawPlot } from "fastspice";
import uPlot from "uplot";
import { eng, stepRanges, ticks, traceColor } from "./chart";
import { dbuOfPeak, limitAt } from "./emc";
import {
  AUTO_EDGE_PERIODS,
  autoPreset,
  cellBins,
  fRange,
  STFT_CELL_BUDGET,
  stepQuantile,
  stftPlanFor,
  centredStart,
  detectPeriod,
  expandFloor,
  findPeaks,
  floorAnchors,
  floorAt,
  frameCentres,
  frameSpectrum,
  frameWork,
  fResolved,
  fwBins,
  isStftWindow,
  KAISER_BETA,
  localFloor,
  logSplits,
  lowerBound,
  maxPool,
  NF_MARGIN,
  peakInterp,
  peakParams,
  powerPool,
  stftAnalyze,
  stftPlan,
  STFT_WINDOWS,
  width3,
  WINDOW_LABEL,
  windowInfo,
  type FrameWork,
  type Peak,
  type StftAnalysis,
  type StftAnalyzeOpts,
  type StftPlan,
  type StftShow,
  type StftWindowKind,
} from "./fft";
import { runShown } from "./at";
import { bandRuns } from "./runstate";
import { areaZoomOpts, attachAreaZoom } from "./areazoom";
import { spiceNum } from "./command";
import { watchFit } from "../plot";
import { exactXRange } from "../zoom";
import { cursors } from "../cursorbox";
import { STFT_DRS, STFT_OVERLAPS, STFT_PADS, STFT_PRESETS } from "./settings";
import { chartBox, type MountedChart, mountChart, noData, rerenderOnRuns, themedAxes, type View, type ViewSettings, viewTraces } from "./views";
import type { ViewerCtx } from "./index";
import type { StftJob } from "./stft.worker";

/** What panes.ts gives a spectrogram / spectrum-at-cursor (x zoom, cursor sync, shaded window). */
export interface StftLink {
  /** The panes' uPlot cursor sync key. */
  sync: { key: string };
  /** Join chart u to the waveform panes' x zoom (both ways); returns the leave function. */
  join(u: uPlot): () => void;
  /** Shade [a, b] on the waveform panes for `owner` (null: remove). */
  band(owner: object, b: [number, number] | null): void;
  /** Put measurement cursor 1 at time t (only when the cursors are on). */
  place(t: number): void;
}

// ---------------------------------------------------------------- options

export type StftPreset = (typeof STFT_PRESETS)[number];
export type StftScale = "rel" | "abs" | "limit";

export interface StftOpts {
  kind: StftWindowKind;
  beta: number;
  len: number;
  rbw: number;
  overlap: number;
  dbu: boolean;
  dr: number;
  fmin: number;
  fmax: number;
  linF: boolean;
  preset: StftPreset;
  show: StftShow;
  pool: "mean" | "max";
  pad: number;
  scale: StftScale;
  top: number;
  /** Narrowband marker threshold (dB above the local floor), 0 = off. */
  marks: number;
  masks: boolean;
  /** Automatic f-max (content above the numerical floor, whole run) instead of the Nyquist frequency. */
  autoF: boolean;
}

/**
 * The options with their defaults. The defaults are the ones
 * (window = the pane's FFT window, default Hann; automatic length about 1/50 of the visible range;
 * 75 % overlap; level, peak-hold pooling, relative 80 dB colour; f up to the Nyquist frequency of
 * the run's mean time step; no markers, no masks); every option stays selectable.
*/
export function stftOpts(s: ViewSettings): StftOpts {
  const kind: StftWindowKind = isStftWindow(s.stftWindow) ? s.stftWindow : isStftWindow(s.fftWindow) ? s.fftWindow : "hann";
  return {
    kind,
    beta: s.stftBeta ?? KAISER_BETA,
    len: s.stftLen ?? 0,
    rbw: s.stftRbw ?? 0,
    overlap: s.stftOverlap ?? 0.75,
    dbu: s.fftUnit === "dbu",
    dr: s.stftDr ?? 80,
    fmin: s.stftFmin ?? 0,
    fmax: s.stftFmax ?? 0,
    linF: !!s.stftLinF,
    preset: s.stftPreset ?? "custom",
    show: s.stftShow ?? "level",
    pool: s.stftPool ?? "max",
    pad: s.stftPad ?? 1,
    scale: s.stftScale ?? "rel",
    top: s.stftTop ?? (s.fftUnit === "dbu" ? 100 : 0),
    marks: s.stftMarks ?? 0,
    masks: s.stftMasks ?? false,
    autoF: s.stftAutoF ?? false,
  };
}

/** Colour range of the emphasis modes (dB above the floor / the time median). */
export const EMPH_RANGE = 30;
/** Edges preset: window = period / EDGE_DIV; harmonics preset: window = HARM_N periods. */
export const EDGE_DIV = 8;
export const HARM_N = 16;
/** Frames x bins per trace at most (fft.ts STFT_CELL_BUDGET). */
export const CELL_BUDGET = STFT_CELL_BUDGET;

/** The resolution a preset asks for: window length (0 = automatic), overlap and why. */
export interface StftRes {
  len: number;
  overlap: number;
  period: number | null;
  why: string;
}

/** Window length and overlap of preset o.preset; `period` = the detected switching period (or null),
 * `span` = the analysed time range (the auto preset picks edges or harmonics from it). */
export function resolveRes(o: StftOpts, period: number | null, span = Infinity): StftRes {
  const enbw = windowInfo(o.kind, o.beta).enbw;
  const ov = o.overlap;
  if (o.preset === "auto") {
    if (!period) return { len: 0, overlap: ov, period, why: "auto: no switching period found, automatic length" };
    const n = span / period;
    const edges = autoPreset(span, period) === "edges";
    const r = resolveRes({ ...o, preset: edges ? "edges" : "harmonics" }, period);
    return { ...r, why: `auto (${n.toFixed(n < 10 ? 1 : 0)} periods visible ${edges ? "<=" : ">"} ${AUTO_EDGE_PERIODS}): ${r.why}` };
  }
  switch (o.preset) {
    case "b9k":
      return { len: enbw / 9e3, overlap: ov, period, why: "CISPR 16 band B RBW 9 kHz" };
    case "cd120k":
      return { len: enbw / 120e3, overlap: ov, period, why: "CISPR 16 band C/D RBW 120 kHz" };
    case "custom":
      return { len: o.rbw > 0 ? enbw / o.rbw : o.len, overlap: ov, period, why: o.rbw > 0 ? `custom RBW ${eng(o.rbw, "Hz", 3)}` : o.len > 0 ? "custom length" : "automatic length (about 1/50 of the visible range)" };
    case "harmonics":
      if (!period) return { len: 0, overlap: ov, period, why: "harmonics: no switching period found, automatic length" };
      return { len: HARM_N * period, overlap: ov, period, why: `harmonics: window = ${HARM_N} switching periods (${eng(period, "s", 4)}, ${eng(1 / period, "Hz", 4)} detected), the comb resolves` };
    default:
      if (!period) return { len: 0, overlap: 0.875, period, why: "edges: no switching period found, automatic length" };
      return { len: period / EDGE_DIV, overlap: 0.875, period, why: `edges / ringing: window = period / ${EDGE_DIV} (period ${eng(period, "s", 4)}, ${eng(1 / period, "Hz", 4)} detected), 87.5 % overlap` };
  }
}

const levelFn = (dbu: boolean) => (dbu ? dbuOfPeak : (a: number) => 20 * Math.log10(Math.max(a, 1e-300)));
/** dBµV of a sine-peak level in dB (re 1 V): + 120 - 3.01. */
const DBU_OFF = 120 - 20 * Math.log10(Math.SQRT2);
const unitLabel = (dbu: boolean, unit: string | null) => (dbu ? (unit === "V" ? "dBµV" : unit === "A" ? "dBµA" : `dBµ(${unit ?? "?"})`) : unit ? `dB(${unit})` : "dB");

function field(label: string, el: HTMLElement, title: string): HTMLLabelElement {
  const l = document.createElement("label");
  l.className = "field";
  l.title = title;
  l.append(`${label} `, el);
  return l;
}

function select(opts: [string, string][], value: string): HTMLSelectElement {
  const s = document.createElement("select");
  for (const [v, t] of opts) s.add(new Option(t, v));
  s.value = value;
  return s;
}

/** A SPICE-number input ("auto" / empty = 0); invalid text is marked and not stored. */
function numInput(value: number, placeholder: string, store: (v: number) => void, signed = false): HTMLInputElement {
  const i = document.createElement("input");
  i.type = "text";
  i.size = 6;
  i.className = "fsv-stft-num";
  i.placeholder = placeholder;
  i.value = value > 0 || (signed && value !== 0) ? eng(value) : signed ? "0" : "";
  i.addEventListener("change", () => {
    const t = i.value.trim().toLowerCase();
    const v = t === "" || t === "auto" ? 0 : spiceNum(t.replace(/\s+/g, ""));
    const ok = v !== null && Number.isFinite(v) && (signed || v >= 0);
    i.setAttribute("aria-invalid", String(!ok));
    if (ok) store(v);
  });
  return i;
}

function checkbox(label: string, on: boolean, title: string, store: (v: boolean) => void): HTMLLabelElement {
  const b = document.createElement("input");
  b.type = "checkbox";
  b.checked = on;
  b.addEventListener("change", () => store(b.checked));
  const l = document.createElement("label");
  l.className = "field";
  l.title = title;
  l.append(b, ` ${label}`);
  return l;
}

const PRESET_LABEL: Record<StftPreset, string> = { auto: "Auto (EMC)", edges: "Edges / ringing", harmonics: "Harmonics", b9k: "CISPR band B RBW 9 kHz", cd120k: "CISPR band C/D RBW 120 kHz", custom: "Custom (default: automatic length)" };

/**
 * The option fields (stored in `set`, then `changed`): preset, window, RBW / length, overlap, unit,
 * f axis and range; the spectrogram adds show, pooling, colour scale, markers and masks.
 */
export function stftFields(set: ViewSettings, spectrogram: boolean, changed: () => void): HTMLElement[] {
  const o = stftOpts(set);
  const preset = select(STFT_PRESETS.map((p) => [p, PRESET_LABEL[p]]), o.preset);
  preset.addEventListener("change", () => ((set.stftPreset = preset.value as StftPreset), changed()));
  const win = select(STFT_WINDOWS.map((w) => [w, WINDOW_LABEL[w]]), o.kind);
  win.addEventListener("change", () => ((set.stftWindow = win.value), changed()));
  const custom = (f: () => void) => () => ((set.stftPreset = "custom"), f(), changed());
  const rbw = numInput(o.rbw, "RBW", (v) => custom(() => ((set.stftRbw = v), (set.stftLen = 0)))());
  const len = numInput(o.len, "auto", (v) => custom(() => ((set.stftLen = v), (set.stftRbw = 0)))());
  const ov = select(STFT_OVERLAPS.map((v) => [String(v), `${v * 100} %`]), String(o.overlap));
  ov.addEventListener("change", () => ((set.stftOverlap = Number(ov.value)), changed()));
  const pad = select(STFT_PADS.map((v) => [String(v), `×${v}`]), String(o.pad));
  pad.addEventListener("change", () => ((set.stftPad = Number(pad.value)), changed()));
  const unit = select([["db", "dB (sine peak)"], ["dbu", "dBµV / dBµA (RMS)"]], o.dbu ? "dbu" : "db");
  unit.addEventListener("change", () => ((set.fftUnit = unit.value === "dbu" ? "dbu" : "db"), changed()));
  const fax = select([["log", "Log f"], ["lin", "Linear f"]], o.linF ? "lin" : "log");
  fax.addEventListener("change", () => ((set.stftLinF = fax.value === "lin"), changed()));
  const fmin = numInput(o.fmin, "auto", (v) => ((set.stftFmin = v), changed()));
  const fmax = numInput(o.fmax, o.autoF ? "auto" : "Nyquist", (v) => ((set.stftFmax = v), changed()));
  const info = windowInfo(o.kind, o.beta);
  const out: HTMLElement[] = [
    field("Resolution", preset, `Custom (default): the RBW or length fields; both empty = automatic length, about 1/50 of the visible range. Auto (EMC): Edges / ringing while the visible range spans at most ${AUTO_EDGE_PERIODS} switching periods, Harmonics otherwise; the frequency axis stays the whole-run (Harmonics) range, bins a zoomed Edges window cannot resolve are masked. Edges / ringing: window = 1/${EDGE_DIV} of the detected switching period (an edge and its ringing in one frame), 87.5 % overlap. Harmonics: window = ${HARM_N} switching periods, so the harmonic comb resolves. CISPR: the receiver's resolution bandwidth (RBW = window ENBW / length).`),
    field("Window", win, `Window function of each frame. ENBW (bins of 1/length) / highest sidelobe: Blackman-Harris 4 2.00 / -92 dB, Kaiser (β 9) 1.76 / -66 dB, flat-top 3.77 / -93 dB (amplitude within 0.01 dB between bins, poor frequency readout), Hann 1.50 / -31 dB, Blackman 1.73 / -58 dB, Hamming 1.36 / -43 dB, rect 1.00 / -13 dB. This window: ENBW ${info.enbw.toFixed(2)}, -3 dB width ${info.bw3.toFixed(2)} bins, sidelobes ${info.sidelobe.toFixed(0)} dB`),
  ];
  if (o.kind === "kaiser") out.push(field("β", numInput(o.beta, "9", (v) => ((set.stftBeta = Math.min(30, v)), changed())), "Kaiser window parameter: larger = lower sidelobes, wider main lobe (β 9: -66 dB)"));
  out.push(
    field("RBW", rbw, "Resolution bandwidth in Hz (sets the window length = ENBW / RBW; preset Custom)"),
    field("Length", len, "Window (frame) length, e.g. 20u (preset Custom); empty or auto = about 1/50 of the visible range. Bin spacing = 1 / length, RBW = ENBW / length"),
    field("Overlap", ov, "Overlap of consecutive frames; time resolution = hop = length × (1 − overlap) (the edges preset uses 87.5 %)"),
    field("Pad", pad, "Zero padding of each frame: finer bins (smoother lines), same RBW; peak readouts are interpolated either way"),
    field("Unit", unit, "dB: 20 log10 of the sine peak amplitude (re 1 V or 1 A); dBµV / dBµA: RMS re 1 µV / 1 µA, like an EMI receiver"),
    fax,
    field("f", fmin, "Lowest frequency shown (Hz; auto = the first bin, 1 / length)"),
    field("to", fmax, `Highest frequency shown (Hz; empty = the Nyquist frequency of the run's mean time step, or with Auto f-max the highest frequency with a level ${NF_MARGIN} dB above the numerical floor, at most what the run's time step resolves)`),
    checkbox("Auto f-max", o.autoF, `Empty "to": the highest frequency with content ${NF_MARGIN} dB above the numerical floor over the whole run (at most what its time step resolves) instead of the Nyquist frequency of the mean time step`, (v) => ((set.stftAutoF = v), changed())),
  );
  fax.title = "Frequency axis";
  fax.setAttribute("aria-label", "Frequency axis");
  if (spectrogram) {
    const show = select([["level", "Level"], ["floor", "Above floor"], ["change", "Change vs median"]], o.show);
    show.addEventListener("change", () => ((set.stftShow = show.value as StftShow), changed()));
    const pool = select([["mean", "Power mean"], ["max", "Peak-hold (max)"]], o.pool);
    pool.addEventListener("change", () => ((set.stftPool = pool.value === "max" ? "max" : "mean"), changed()));
    const scale = select([["rel", "Relative"], ["abs", "Absolute"], ["limit", "Margin to CISPR 32 B QP"]], o.scale);
    scale.addEventListener("change", () => ((set.stftScale = scale.value as StftScale), changed()));
    const dr = select(STFT_DRS.map((v) => [String(v), `${v} dB`]), String(o.dr));
    dr.addEventListener("change", () => ((set.stftDr = Number(dr.value)), changed()));
    const top = numInput(o.top, "top", (v) => ((set.stftTop = v), changed()), true);
    top.disabled = o.scale !== "abs";
    const markDb = numInput(o.marks || 10, "10", (v) => ((set.stftMarks = Math.min(60, v)), changed()));
    out.splice(
      2,
      0,
      field("Show", show, `Level: the level per pixel. Above floor: each frame's level minus its local floor (30th percentile over 1/3 octave), clipped at 0, colour 0 to ${EMPH_RANGE} dB: tones, comb lines and ringing stand out, the broadband edge envelope goes dark. Change vs median: each bin's level minus its median over time: what an edge or a burst adds.`),
    );
    out.push(
      field("Pool", pool, "Bins per pixel row (and frames per pixel column) are combined by power mean (the level an RBW-wide receiver reads; total power kept) or by maximum (peak-hold: no line vanishes, but broadband levels read high by about 10 log10(bins per pixel))"),
      field("Colour", scale, "Relative: top = the band's maximum. Absolute: fixed top (dB or dBµV). Margin to CISPR 32 class B QP: colour = dBµV level − the QP limit at that frequency (150 kHz - 30 MHz; top = +10 dB); a peak reading at the frame's RBW, not a quasi-peak measurement"),
      field("Range", dr, "Colour range: from the top down to this many dB below it"),
      field("Top", top, "Top of the absolute colour scale (dB or dBµV)"),
      checkbox("Markers", o.marks > 0, "Narrowband markers: interpolated peaks at least the given dB above the local floor; click one to put the time cursor there and show the spectrum at cursor", (v) => ((set.stftMarks = v ? Number(markDb.value) || 10 : 0), changed())),
      field("≥", markDb, "Marker threshold: dB above the local floor (30th percentile over 1/3 octave)"),
      checkbox("Masks", o.masks, `Hatch frequencies above what the run's time step resolves, grey out the DC main lobe (below the window's first null / length, e.g. 4 / length for Blackman-Harris 4), dim levels within ${NF_MARGIN} dB of the numerical floor`, (v) => ((set.stftMasks = v), changed())),
    );
  }
  return out;
}

// ---------------------------------------------------------------- data

interface Src {
  name: string;
  y: Float64Array;
  unit: string | null;
  color: string;
}

/** The traces of one run (time x of that run). */
export interface StftModel {
  x: Float64Array;
  /** Band labels: the trace name, plus the run name when the plot has several runs. */
  srcs: Src[];
  notes: string[];
  /** The run (0-based) and its name; null name for a plot without .step runs. */
  run: number;
  runName: string | null;
}

/**
 * The pane's traces per shown run: one model per run the run picker shows (at
 * most RUN_BAND_CAP; runs are never mixed in a band), each with that run's samples only. A
 * string = why there is nothing to show.
*/
export function stftModels(ctx: ViewerCtx, p: RawPlot, names: readonly string[]): { models: StftModel[]; notes: string[] } | string {
  if (!names.length) return "Pick traces to plot.";
  const runs = stepRanges(p);
  const pick = bandRuns(runs.length, ctx.steps.hidden, names, runShown);
  if (!pick.runs.length) return "No run shown.";
  const notes: string[] = [];
  const nameOf = (si: number) => ctx.labels[si]?.replace(/^#\d+ /, "") || `#${si + 1}`;
  if (pick.more) notes.push(`${pick.runs.length + pick.more} runs shown: the spectrogram shows the first ${pick.runs.length} (${pick.runs.map(nameOf).join(", ")}), one band each; pick runs with the run picker (Show) for others.`);
  const models: StftModel[] = [];
  const skipped = new Set<string>();
  for (const si of pick.runs) {
    const r = runs[si];
    if (r.end - r.start < 2) continue;
    const runName = runs.length > 1 ? nameOf(si) : null;
    const srcs: Src[] = [];
    for (const t of names) {
      if (runs.length > 1 && !runShown(t, si)) continue;
      try {
        const d = ctx.h.scope.traceData(t);
        srcs.push({ name: runName ? `${t} · ${runName}` : t, y: d.y.subarray(r.start, r.end), unit: d.unit, color: traceColor(ctx.h.scope, t, null) });
      } catch {
        skipped.add(t);
      }
    }
    if (srcs.length) models.push({ x: p.x.subarray(r.start, r.end), srcs, notes: [], run: si, runName });
  }
  if (skipped.size) notes.push(`Not shown (no data): ${[...skipped].join(", ")}.`);
  if (runs.length > 1) notes.push(models.length === 1 ? `Run ${models[0].runName}.` : `Runs ${models.map((q) => q.runName).join(", ")}: one band per run and trace.`);
  if (!models.length) return "No trace of the shown runs (or not enough points).";
  for (const q of models) q.notes = notes;
  return { models, notes };
}

/** The q-quantile of the stored steps of x inside [a, b] (at most 4096 strided steps). */
/** "RBW 2 kHz, bin Δf 1 kHz, Δt 50 µs, 200 frames" plus the plan's caveats. */
export function resolutionText(pl: StftPlan, o: StftOpts, res?: StftRes): string {
  const info = windowInfo(o.kind, o.beta);
  const parts = [
    `RBW ${eng(info.enbw / pl.len, "Hz", 3)} (ENBW; −6 dB ${eng(info.bw6 / pl.len, "Hz", 3)})`,
    `bin Δf ${eng(1 / pl.len / Math.max(1, o.pad), "Hz", 3)}${o.pad > 1 ? ` (×${o.pad} padded)` : ""}`,
    `Δt ${eng(pl.hop, "s", 3)} (hop)`,
    `window ${eng(pl.len, "s", 3)} = ${pl.nwin} points ${WINDOW_LABEL[o.kind]}${o.kind === "kaiser" ? ` β ${o.beta}` : ""}`,
    `${pl.frames} frame${pl.frames === 1 ? "" : "s"}`,
    `resample step ${eng(pl.dt, "s", 3)}`,
  ];
  if (res) parts.unshift(res.why);
  if (pl.shrunk) parts.push("window = whole visible range");
  if (pl.capped) parts.push(`hop raised to fit the pane width (overlap ${Math.max(0, Math.round((1 - pl.hop / pl.len) * 100))} %)`);
  return parts.join(", ");
}

const NOTE = `Approximation, not LTspice's FFT: each frame is resampled to N even steps (linear interpolation; SPICE time steps are not uniform), windowed and transformed. Level = sine peak (dB) or RMS (dBµV / dBµA) per bin, window-gain corrected (a tone between two bins reads lower: Blackman-Harris up to 0.8 dB, Hann 1.4 dB, flat-top 0.01 dB). RBW = window ENBW / length; time resolution = hop. Switching edges are broadband by nature (a trapezoid's spectrum falls 20 then 40 dB/decade): in "Level" they light the whole column. "Above floor" removes that envelope (level minus the 1/3-octave 30th percentile of the frame), so narrowband content shows: harmonic comb lines (Harmonics preset), post-edge ringing (Edges preset) and spurs. Pooling "power mean" shows the level an RBW-wide receiver reads per pixel; "peak-hold" keeps the largest bin. Masks: hatched = above 1 / (2 × the largest stored time step in the frame), what the run's time step resolves (as the engine's EMI receiver); grey = inside the DC main lobe (below the window's first null / length); dim = within ${NF_MARGIN} dB of the numerical floor (the spectrum of linear minus cubic resampling of the same frame, 1/3-octave 30th percentile). Peak readouts are interpolated (parabola on the dB levels of the main lobe; flat-top windows read the frequency poorly).`;

// ---------------------------------------------------------------- workers

type Pending = { ok: (m: StftAnalysis) => void; fail: (e: Error) => void };
let pool: { ws: Worker[]; next: number; id: number; pending: Map<number, Pending> } | null = null;
let poolFailed = false;

function getPool(): typeof pool {
  if (pool || poolFailed || typeof Worker === "undefined") return pool;
  try {
    const n = Math.max(1, Math.min(4, (navigator.hardwareConcurrency || 2) - 1));
    const pending = new Map<number, Pending>();
    const ws = Array.from({ length: n }, () => {
      const w = new Worker(new URL("./stft.worker.ts", import.meta.url), { type: "module" });
      w.onmessage = (e: MessageEvent<{ id: number; r?: StftAnalysis; error?: string }>) => {
        const q = pending.get(e.data.id);
        pending.delete(e.data.id);
        if (q) e.data.r ? q.ok(e.data.r) : q.fail(new Error(e.data.error ?? "stft worker failed"));
      };
      return w;
    });
    pool = { ws, next: 0, id: 0, pending };
  } catch {
    poolFailed = true;
  }
  return pool;
}

/** All frames of one trace with floor / markers / masks, in a worker when there is one (else on this thread). */
function runStft(x: Float64Array, y: Float64Array, plan: StftPlan, ao: StftAnalyzeOpts): Promise<StftAnalysis> {
  // only the samples the frames read (plus one on each side), copied for the transfer
  const i0 = Math.max(0, lowerBound(x, plan.t0) - 1);
  const i1 = Math.min(x.length, lowerBound(x, plan.t1) + 1);
  const pl = getPool();
  const here = () => stftAnalyze(x.subarray(i0, i1), y.subarray(i0, i1), plan, ao);
  if (!pl) return Promise.resolve(here());
  const job: StftJob = { id: ++pl.id, x: x.slice(i0, i1), y: y.slice(i0, i1), plan, opts: ao };
  const w = pl.ws[pl.next++ % pl.ws.length];
  return new Promise<StftAnalysis>((ok, fail) => {
    pl.pending.set(job.id, { ok, fail });
    w.postMessage(job, [job.x.buffer, job.y.buffer]);
  }).catch(here);
}
// ---------------------------------------------------------------- colours

/** Viridis-like colour map, 256 entries (r, g, b). */
const LUT: Uint8Array = (() => {
  const c = [[68, 1, 84], [72, 40, 120], [62, 74, 137], [49, 104, 142], [38, 130, 142], [31, 158, 137], [53, 183, 121], [109, 205, 89], [180, 222, 44], [253, 231, 37]];
  const out = new Uint8Array(256 * 3);
  for (let i = 0; i < 256; i++) {
    const u = (i / 255) * (c.length - 1);
    const k = Math.min(c.length - 2, Math.floor(u));
    const f = u - k;
    for (let j = 0; j < 3; j++) out[i * 3 + j] = Math.round(c[k][j] + f * (c[k + 1][j] - c[k][j]));
  }
  return out;
})();

function colourBar(cv: HTMLCanvasElement): void {
  const h = Math.max(2, cv.clientHeight);
  cv.width = 1;
  cv.height = h;
  const g = cv.getContext("2d");
  if (!g) return;
  const img = g.createImageData(1, h);
  for (let r = 0; r < h; r++) {
    const i = Math.round((1 - r / (h - 1)) * 255) * 3;
    img.data.set([LUT[i], LUT[i + 1], LUT[i + 2], 255], r * 4);
  }
  g.putImageData(img, 0, 0);
}

// ---------------------------------------------------------------- time cursor

/**
 * The time the spectrum at cursor is centred on: measurement cursor 1 when the cursors are on,
 * else the time clicked in the spectrogram (pinned), else the mouse in any synced pane.
 */
/** Clicked time per pane set (one StftLink per render of the panes view): shared by its panes' TimeCursors. */
const pins = new WeakMap<StftLink, number>();
const live = new Set<TimeCursor>();

export class TimeCursor {
  hover: number | null = null;
  get pinned(): number | null {
    return pins.get(this.link) ?? null;
  }
  private fns = new Set<() => void>();
  private client: { pub: (type: string, src: uPlot, x: number) => void };
  private onCursors = () => this.fire();

  constructor(readonly link: StftLink) {
    this.client = {
      pub: (type, src, x) => {
        if (type !== "mousemove" || !(x >= 0)) return;
        const t = src.posToVal(x, "x");
        if (Number.isFinite(t)) {
          this.hover = t;
          if (this.pinned === null) this.fire();
        }
      },
    };
    uPlot.sync(link.sync.key).sub(this.client as unknown as uPlot);
    cursors.subscribe(this.onCursors);
    live.add(this);
  }

  get(fallback: number): { t: number; how: string } {
    const c = cursors.xOf(0);
    if (c !== null) return { t: c, how: "cursor 1" };
    if (this.pinned !== null) return { t: this.pinned, how: "clicked" };
    if (this.hover !== null) return { t: this.hover, how: "mouse" };
    return { t: fallback, how: "range centre" };
  }

  /** Pins (or with null releases) the time for every spectrum of this pane set. */
  pin(t: number | null): void {
    if (t === null) pins.delete(this.link);
    else pins.set(this.link, t);
    if (t !== null) this.link.place(t);
    for (const c of live) if (c.link === this.link) c.fire();
  }

  on(fn: () => void): () => void {
    this.fns.add(fn);
    return () => this.fns.delete(fn);
  }

  fire(): void {
    for (const f of this.fns) f();
  }

  destroy(): void {
    live.delete(this);
    uPlot.sync(this.link.sync.key).unsub(this.client as unknown as uPlot);
    cursors.unsubscribe(this.onCursors);
    this.fns.clear();
  }
}

// ---------------------------------------------------------------- spectrum at cursor

export interface CursorSpectrum {
  /** The model or plan changed: recompute now. */
  refresh(): void;
  destroy(): void;
}

/** A peak of the spectrum at cursor (or a spectrogram marker) for the table and the readout. */
export interface PeakRow {
  trace: string;
  f: number;
  level: number;
  above: number;
  /** -3 dB width (Hz). */
  width: number;
  narrow: boolean;
}

/** Narrowband call: the -3 dB width is at most 1.5 x the window's own (a tone's) -3 dB width. */
export const isNarrow = (widthHz: number, o: StftOpts, len: number): boolean => widthHz <= (1.5 * windowInfo(o.kind, o.beta).bw3) / len;

/** Peaks of one frame (amplitudes amp[0 .. bins)) at least minAbove dB above the local floor, bins kmin .. kmax. */
export function framePeaks(amp: ArrayLike<number>, bins: number, o: StftOpts, minAbove: number, kmin: number, kmax: number, max = 24): { peaks: Peak[]; floor: Float32Array; db: Float64Array } {
  const db = new Float64Array(bins);
  let top = -Infinity;
  for (let k = 0; k < bins; k++) {
    db[k] = 20 * Math.log10(Math.max(amp[k], 1e-30));
    if (db[k] > top) top = db[k];
  }
  const { guard, minHalf } = peakParams(o.kind, o.pad, o.beta);
  const anchors = floorAnchors(bins, minHalf / 2);
  const fa = new Float32Array(anchors.length);
  localFloor(db, 0, bins, anchors, fa, 0, minHalf);
  const floor = new Float32Array(bins);
  expandFloor(anchors, fa, 0, bins, floor);
  return { peaks: findPeaks(db, 0, bins, floor, 0, minAbove, guard, kmin, kmax, max, top - 100), floor, db };
}

const peakCell = (t: string, cls = "") => Object.assign(document.createElement("td"), { textContent: t, className: cls });

/**
 * The short-time spectrum of the window centred on the time cursor (all traces as lines, peak
 * markers, a peak table) in `host`; `get` gives the traces, the frame layout and the options.
 */
export function cursorSpectrum(host: HTMLElement, ctx: ViewerCtx, link: StftLink, tc: TimeCursor, get: () => { m: StftModel; plan: StftPlan; o: StftOpts; autoHi?: number; range?: [number, number] | null } | null): CursorSpectrum {
  const status = document.createElement("div");
  status.className = "fsv-status fsv-stft-at";
  status.setAttribute("role", "status");
  const unpin = document.createElement("button");
  unpin.type = "button";
  unpin.textContent = "Follow mouse";
  unpin.title = "Release the clicked time: the spectrum follows the mouse again";
  unpin.addEventListener("click", () => tc.pin(null));
  const line = document.createElement("span");
  status.append(line, " ", unpin);
  host.append(status);
  const row = document.createElement("div");
  row.className = "fsv-stft-specrow";
  host.append(row);
  const body = chartBox(row);
  const tableBox = document.createElement("div");
  tableBox.className = "fsv-stft-peaks";
  row.append(tableBox);
  let chart: MountedChart | null = null;
  let chartKey = "";
  let fw: FrameWork | null = null;
  let fwKey = "";
  let buf = new Float64Array(0);
  let yTop = -Infinity;
  let raf = 0;
  let marks: { f: number; level: number; color: string }[] = [];
  let fresNow = Infinity;
  let xr: [number, number] = [1, 10];
  const owner = {};
  const drawMarks = (u: uPlot) => {
    const cx = u.ctx;
    const dpr = devicePixelRatio || 1;
    cx.save();
    // hatch what the window's time step does not resolve
    if (fresNow < (u.scales.x.max ?? 0)) {
      const x0 = Math.max(u.bbox.left, u.valToPos(fresNow, "x", true));
      cx.fillStyle = "rgba(128,128,128,0.18)";
      cx.fillRect(x0, u.bbox.top, u.bbox.left + u.bbox.width - x0, u.bbox.height);
      cx.strokeStyle = "rgba(128,128,128,0.6)";
      cx.beginPath();
      for (let x = x0; x < u.bbox.left + u.bbox.width; x += 8 * dpr) {
        cx.moveTo(x, u.bbox.top + u.bbox.height);
        cx.lineTo(x + 8 * dpr, u.bbox.top + u.bbox.height - 8 * dpr);
      }
      cx.stroke();
    }
    for (const q of marks) {
      const x = u.valToPos(q.f, "x", true);
      const y = u.valToPos(q.level, "y", true);
      if (!(x >= u.bbox.left && x <= u.bbox.left + u.bbox.width)) continue;
      cx.fillStyle = q.color;
      cx.beginPath();
      cx.moveTo(x, y - 3 * dpr);
      cx.lineTo(x - 4 * dpr, y - 10 * dpr);
      cx.lineTo(x + 4 * dpr, y - 10 * dpr);
      cx.closePath();
      cx.fill();
    }
    cx.restore();
  };
  const update = () => {
    raf = 0;
    const g = get();
    if (!g) {
      link.band(owner, null);
      chart?.destroy();
      chart = null;
      body.replaceChildren();
      tableBox.replaceChildren();
      line.textContent = "No data in the visible range.";
      return;
    }
    const t0 = performance.now();
    const { m, plan, o } = g;
    const x = m.x;
    const { t, how } = tc.get((plan.t0 + plan.t1) / 2);
    const s = centredStart(t, plan.len, x[0], x[x.length - 1]);
    link.band(owner, [s, s + plan.len]);
    unpin.hidden = how !== "clicked";
    const fk = `${plan.nwin}${o.kind}${o.beta}|${o.pad}`;
    if (!fw || fwKey !== fk) {
      fw = frameWork(plan.nwin, o.kind, o.pad, o.beta);
      fwKey = fk;
    }
    const bins = fwBins(fw);
    if (buf.length !== bins) buf = new Float64Array(bins);
    const df = 1 / plan.len / Math.max(1, o.pad);
    // the frequency axis is fixed per run the pane's axis range, not this window's bins
    const [flo, fhi] = g.range ?? fRange(plan, o, g.autoHi);
    xr = [flo, fhi];
    const k0 = Math.max(1, Math.ceil(flo / df - 1e-9));
    const k1 = Math.min(bins - 1, Math.floor(fhi / df + 1e-9));
    fresNow = o.masks ? fResolved(x, s, s + plan.len) : Infinity;
    const kres = Math.min(k1, Math.floor(fresNow / df));
    const freq = Float64Array.from({ length: Math.max(0, k1 - k0 + 1) }, (_, i) => (k0 + i) * df);
    const lv = levelFn(o.dbu);
    const off = o.dbu ? DBU_OFF : 0;
    const data: Float64Array[] = [freq];
    const rows: PeakRow[] = [];
    marks = [];
    for (const src of m.srcs) {
      frameSpectrum(x, src.y, s, plan, fw, buf);
      const out = new Float64Array(freq.length);
      for (let i = 0; i < out.length; i++) out[i] = lv(buf[k0 + i]);
      for (const v of out) if (v > yTop) yTop = v;
      data.push(out);
      const { peaks } = o.marks > 0 ? framePeaks(buf, bins, o, o.marks, Math.max(k0, o.pad), kres) : { peaks: [] };
      for (const p of peaks) {
        const f = p.bin * df;
        const w = p.width * df;
        rows.push({ trace: src.name, f, level: p.level + off, above: p.above, width: w, narrow: isNarrow(w, o, plan.len) });
        marks.push({ f, level: p.level + off, color: src.color });
      }
    }
    const shift = Math.abs(s + plan.len / 2 - t) > plan.dt ? " (window kept inside the run)" : "";
    const rbw = windowInfo(o.kind, o.beta).enbw / plan.len;
    line.textContent = `Spectrum at ${eng(t, "s")} (${how}): window ${eng(s, "s")} to ${eng(s + plan.len, "s")}${shift}, RBW ${eng(rbw, "Hz", 3)}, bin Δf ${eng(df, "Hz", 3)}, ${WINDOW_LABEL[o.kind]}${o.masks ? `; resolved up to ${eng(fresNow, "Hz", 3)} (hatched above)` : ""}${o.marks > 0 ? `; ▼ = peaks ≥ ${o.marks} dB above the local floor` : ""}`;
    // peak table: the strongest above the floor, by frequency
    rows.sort((a, b) => b.above - a.above);
    const shown = rows.slice(0, 16).sort((a, b) => a.f - b.f);
    const units = [...new Set(m.srcs.map((q) => unitLabel(o.dbu, q.unit)))].join(", ");
    const tbl = document.createElement("table");
    tbl.className = "fsv-table fsv-stft-peaktable";
    const head = document.createElement("tr");
    for (const [h, title] of [["trace", ""], ["f", "interpolated peak frequency"], [units, "level at the peak (interpolated)"], ["above floor", "dB above the local floor (1/3-octave 30th percentile)"], ["−3 dB width", "full width at 3 dB below the peak"], ["call", "narrowband: the width is at most 1.5 × the window's own −3 dB width (a pure tone); broadband: wider"]]) {
      const th = document.createElement("th");
      th.textContent = h;
      th.title = title;
      head.append(th);
    }
    tbl.append(head);
    for (const r of shown) {
      const tr = document.createElement("tr");
      tr.append(peakCell(r.trace), peakCell(eng(r.f, "Hz", 5)), peakCell(r.level.toFixed(1)), peakCell(`${r.above.toFixed(1)} dB`), peakCell(eng(r.width, "Hz", 3)), peakCell(r.narrow ? "narrowband" : "broadband", r.narrow ? "fsv-pass" : ""));
      tbl.append(tr);
    }
    tableBox.replaceChildren(...(o.marks <= 0 ? [] : shown.length ? [tbl] : [Object.assign(document.createElement("div"), { className: "fsv-note", textContent: "No peak above the threshold." })]));
    const key = `${plan.nwin}${o.kind}|${o.pad}|${o.dbu}|${o.linF}|${o.dr}|${m.srcs.map((q) => q.name).join(",")}`;
    const all = data as unknown as uPlot.AlignedData;
    if (chart && key === chartKey) {
      chart.u.setData(all, false);
      chart.u.setScale("y", { min: yTop - o.dr, max: yTop + 5 });
      chart.u.setScale("x", { min: xr[0], max: xr[1] });
    } else {
      chart?.destroy();
      body.replaceChildren();
      chartKey = key;
      chart = mountChart(
        body,
        ctx,
        {
          series: [{ label: "frequency" }, ...m.srcs.map((q) => ({ label: q.name, stroke: q.color, width: 1.25, points: { show: false } }))],
          scales: { x: { time: false, distr: o.linF ? 1 : 3, range: () => xr }, y: { range: () => [yTop - o.dr, yTop + 5] as [number, number] } },
          axes: [{ label: "Frequency (short-time spectrum at the cursor)", values: ticks("Hz"), ...(o.linF ? {} : { splits: (u: uPlot) => logSplits(u.scales.x.min ?? 1, u.scales.x.max ?? 10, u.bbox.width / devicePixelRatio, 60) }) }, { label: units, values: ticks(), size: 60 }],
          legend: { live: true },
          hooks: { draw: [drawMarks] },
        },
        all,
        [null, ...m.srcs.map((q) => ({ name: q.name, step: null, unit: unitLabel(o.dbu, q.unit) }))],
        `stftat:${ctx.settings.view}`,
      );
    }
    host.dataset.stftCursorMs = (performance.now() - t0).toFixed(2);
  };
  const schedule = () => {
    if (!raf) raf = requestAnimationFrame(update);
  };
  const off = tc.on(schedule);
  schedule();
  return {
    refresh: () => {
      yTop = -Infinity;
      schedule();
    },
    destroy: () => {
      off();
      if (raf) cancelAnimationFrame(raf);
      link.band(owner, null);
      chart?.destroy();
    },
  };
}
// ---------------------------------------------------------------- spectrogram view

interface RunView {
  relayout(): void;
  showSpec(): void;
  destroy(): void;
}

interface BandCache {
  key: string;
  a: StftAnalysis;
  /** Colour source (disp or mag) and level (mag) pooled per frame and pixel row. */
  rows: Float32Array;
  lvRows: Float32Array;
  /** Numerical floor (dB) per frame and row (NaN without). */
  nfRows: Float32Array | null;
  fRow: Float64Array;
  max: number;
}

interface Band {
  u: uPlot;
  el: HTMLElement;
  bar: HTMLCanvasElement;
  barTop: HTMLElement;
  barBot: HTMLElement;
  cache: BandCache | null;
  leave: () => void;
  unwatch: () => void;
  unzoom: () => void;
}

/** Pixel colours of the masks. */
const HATCH = [170, 170, 170];
const GREY = [96, 96, 96];

const MASK_LEGEND: [string, string, string][] = [
  ["fsv-mask-res", "▨ not resolved", "Hatched: above 1 / (2 × the largest stored time step in the frame), the frequency the run's time step resolves (the engine's EMI receiver rule). Content there is interpolation, not the circuit"],
  ["fsv-mask-len", "▒ near DC", "Grey: inside the DC main lobe (below the window's first null / length: 4 / length for Blackman-Harris 4, 2 / length for Hann): the window cannot separate these frequencies from DC"],
  ["fsv-mask-nf", "░ numerical floor", `Dimmed: within ${NF_MARGIN} dB of the numerical floor (the spectrum of linear minus cubic resampling of the same frame): resampling error, not emission`],
  ["fsv-mask-mark", "▼ narrowband marker", "Peaks at least the marker threshold above the local floor; click one to put the time cursor on its frame and show the spectrum at cursor"],
];

export const STFT_VIEW: View = {
  id: "stft",
  label: "Spectrogram",
  available: (p: RawPlot) => p.variables[0]?.type === "time" && !p.complex,
  render(host, p, ctx) {
    const maybe = ctx.stft;
    if (!maybe) return noData(host, "The spectrogram is a pane type: View Panes, then the pane's view menu.");
    const link: StftLink = maybe;
    const set = ctx.settings;
    const names = [...viewTraces(ctx)];
    const ms0 = stftModels(ctx, p, names);
    if (typeof ms0 === "string") {
      const off = rerenderOnRuns(ctx);
      noData(host, ms0);
      return off;
    }
    const ms = ms0;
    const head = document.createElement("div");
    head.className = "fsv-view-head";
    const atBox = document.createElement("input");
    atBox.type = "checkbox";
    atBox.checked = !!set.stftAtCursor;
    const atL = document.createElement("label");
    atL.className = "field";
    atL.title = "Show the short-time spectrum of the window centred on the time cursor (cursor 1 when on, else the clicked time, else the mouse), with peak markers and a peak table; the window is shaded on the waveform panes";
    atL.append(atBox, " Spectrum at cursor");
    const about = document.createElement("details");
    about.className = "fsv-about";
    const sum = document.createElement("summary");
    sum.textContent = "About this view";
    const note = document.createElement("div");
    note.className = "fsv-note";
    about.append(sum, note);
    const fieldsBox = document.createElement("span");
    fieldsBox.className = "fsv-stft-fields";
    head.append(fieldsBox, atL, about);
    host.append(head);
    const legend = document.createElement("div");
    legend.className = "fsv-status fsv-stft-legend";
    host.append(legend);
    const tc = new TimeCursor(link);
    let o = stftOpts(set);
    const multi = ms.models.length > 1;
    const views: RunView[] = [];
    const showSpecAll = () => views.forEach((v) => v.showSpec());

    /** One run's bands (one per trace), status, hover line and spectrum at cursor (a band never mixes runs). */
    function runView(m: StftModel, ri: number): RunView {
    const sect = document.createElement("div");
    sect.className = "fsv-stft-run";
    sect.dataset.run = String(m.run);
    const pre = multi ? `${m.runName}: ` : "";
    const ds = (k: string, v: string) => {
      sect.dataset[k] = v;
      if (ri === 0) host.dataset[k] = v;
    };
    const res = document.createElement("div");
    res.className = "fsv-status";
    const hoverEl = document.createElement("div");
    hoverEl.className = "fsv-status fsv-stft-hover";
    hoverEl.setAttribute("role", "status");
    hoverEl.setAttribute("aria-live", "polite");
    sect.append(res, hoverEl);
    const bandsEl = document.createElement("div");
    bandsEl.className = "fsv-stft-bands";
    sect.append(bandsEl);
    const specEl = document.createElement("div");
    specEl.className = "fsv-stft-spec";
    sect.append(specEl);
    host.append(sect);
    let plan: StftPlan | null = null;
    let rs: StftRes | undefined;
    let centres: Float64Array<ArrayBufferLike> = new Float64Array(0);
    let an: (StftAnalysis | null)[] = m.srcs.map(() => null);
    let autoHi = 0;
    // The frequency axis is fixed per run and options, not per time zoom: its
    // range comes from the plan over the whole run (lowest bin 1 / length there, Nyquist of its
    // resample step) and the automatic f-max is found once over the whole run. A zoom that changes
    // the window masks the bins it cannot resolve (grey near DC, hatched above the
    // resolved limit) instead of rescaling the axis.
    let axisKey = "";
    let axisPlan: StftPlan | null = null;
    let axisGen = 0;
    let autoRes = 0;
    const axisRange = (): [number, number] | null => (axisPlan ? fRange(axisPlan, o, autoHi) : null);
    let gen = 0;
    let timer = 0;
    // the range and width the frames were last planned for: only a change of these recomputes (before:
    // a height change from a re-wrapped status line re-planned every 420 ms in a resize loop)
    let lastView: [number, number, number] = [NaN, NaN, NaN];
    let hoverBand = -1;
    let spec: CursorSpectrum | null = null;
    const bands: Band[] = [];
    let off: HTMLCanvasElement | null = null;
    // switching period per trace (whole run; cached): the edges / harmonics presets
    let period: number | null | undefined;
    const periodOf = (): number | null => {
      if (period !== undefined) return period;
      period = null;
      for (const s of m.srcs) {
        const T = detectPeriod(m.x, s.y, m.x[0], m.x[m.x.length - 1]);
        if (T && T > 0) {
          period = T;
          break;
        }
      }
      return period;
    };

    const visible = (): [number, number] => {
      const u = bands[0]?.u;
      const a = u?.scales.x.min;
      const b = u?.scales.x.max;
      if (a != null && b != null) return [a, b];
      return ctx.visibleX?.() ?? [m.x[0], m.x[m.x.length - 1]];
    };

    const dfOf = (pl: StftPlan) => 1 / pl.len / Math.max(1, o.pad);
    const emph = () => o.show !== "level";
    const limitMode = () => o.scale === "limit" && !emph();

    const paintBody = (bi: number) => (u: uPlot) => {
      const a = an[bi];
      const b = bands[bi];
      if (!a || !plan || !b) return;
      const w = Math.floor(u.over.clientWidth);
      const h = Math.floor(u.over.clientHeight);
      if (w < 2 || h < 2) return;
      const bins = a.bins;
      const df = a.df;
      const lv = levelFn(o.dbu);
      const nF = plan.frames;
      const nA = a.anchors.length;
      const key = `${h}|${u.scales.f.min}|${u.scales.f.max}|${o.linF}|${o.pool}`;
      if (!b.cache || b.cache.key !== key || b.cache.a !== a) {
        const span = cellBins(h, bins, (r) => u.posToVal(r, "f") / df);
        const poolFn = o.pool === "max" ? maxPool : powerPool;
        const rows = new Float32Array(nF * h);
        const lvRows = a.disp ? new Float32Array(nF * h) : rows;
        const fRow = Float64Array.from({ length: h }, (_, r) => u.posToVal(r + 0.5, "f"));
        const nfRows = a.nf ? new Float32Array(nF * h) : null;
        let max = -Infinity;
        for (let f = 0; f < nF; f++) {
          const sub = rows.subarray(f * h, (f + 1) * h);
          poolFn(a.disp ?? a.mag, f * bins, span, sub);
          if (a.disp) poolFn(a.mag, f * bins, span, lvRows.subarray(f * h, (f + 1) * h));
          const lsub = lvRows.subarray(f * h, (f + 1) * h);
          for (let r = 0; r < h; r++) if (lsub[r] > max && (!o.masks || fRow[r] <= a.fres[f])) max = lsub[r];
          if (nfRows && a.nf) for (let r = 0; r < h; r++) nfRows[f * h + r] = floorAt(a.anchors, a.nf, f * nA, fRow[r] / df);
        }
        if (max === -Infinity) for (const v of lvRows) if (v > max) max = v;
        b.cache = { key, a, rows, lvRows, nfRows, fRow, max };
      }
      const { rows, lvRows, nfRows, fRow, max } = b.cache;
      // colour scale: value -> 0 .. 1
      const unit = unitLabel(o.dbu, m.srcs[bi].unit);
      let top: number;
      let range: number;
      let topTxt: string;
      let botTxt: string;
      if (emph()) {
        top = EMPH_RANGE;
        range = EMPH_RANGE;
        topTxt = `+${EMPH_RANGE} dB`;
        botTxt = o.show === "floor" ? "0 dB above floor" : "0 dB vs median";
      } else if (limitMode()) {
        top = 10;
        range = o.dr;
        topTxt = "+10 dB over QP limit";
        botTxt = `${(10 - o.dr).toFixed(0)} dB margin`;
      } else {
        top = o.scale === "abs" ? o.top : lv(max);
        range = o.dr;
        topTxt = `${top.toFixed(1)} ${unit}`;
        botTxt = `${(top - range).toFixed(1)}`;
      }
      const bottom = top - range;
      const lim = limitMode() ? Float64Array.from(fRow, (f) => limitAt("cispr32b", f)?.qp ?? NaN) : null;
      const valDb = (v: number, r: number): number => (emph() ? 20 * Math.log10(Math.max(v, 1)) : lim ? dbuOfPeak(v) - lim[r] : lv(v));
      off ??= document.createElement("canvas");
      off.width = w;
      off.height = h;
      const g = off.getContext("2d");
      if (!g) return;
      const img = g.createImageData(w, h);
      const px = img.data;
      const lo = centres[0] - plan.hop / 2;
      const hi = centres[nF - 1] + plan.hop / 2;
      // the DC main lobe: below the window's first null (was 1 / length, which left bins 1 .. 3 of Blackman-Harris 4 as DC leakage)
      const f1 = windowInfo(o.kind, o.beta).null1 / plan.len;
      // the frozen f axis (always on): a zoomed window's bins below its first bin are greyed, not rescaled
      const fz = axisPlan && plan.len < axisPlan.len * (1 - 1e-9) ? 1 / plan.len : 0;
      const fTop = 0.5 / plan.dt;
      const mean = o.pool === "mean";
      for (let c = 0; c < w; c++) {
        const ta = u.posToVal(c, "x");
        const tb = u.posToVal(c + 1, "x");
        const tm = (ta + tb) / 2;
        if (tm < lo || tm > hi) continue;
        let fa = lowerBound(centres, ta);
        let fb = lowerBound(centres, tb) - 1;
        if (fb < fa) {
          const k = Math.min(nF - 1, Math.max(0, fa));
          fa = fb = k > 0 && Math.abs(centres[k - 1] - tm) < Math.abs(centres[k] - tm) ? k - 1 : k;
        }
        let fres = Infinity;
        for (let f = fa; f <= fb; f++) fres = Math.min(fres, a.fres[f]);
        for (let r = 0; r < h; r++) {
          let v = -Infinity;
          let lvl = -Infinity;
          let nfv = -Infinity;
          if (mean) {
            let p = 0;
            let q = 0;
            for (let f = fa; f <= fb; f++) {
              p += rows[f * h + r] * rows[f * h + r];
              q += lvRows[f * h + r] * lvRows[f * h + r];
            }
            v = Math.sqrt(p / (fb - fa + 1));
            lvl = Math.sqrt(q / (fb - fa + 1));
          } else
            for (let f = fa; f <= fb; f++) {
              if (rows[f * h + r] > v) v = rows[f * h + r];
              if (lvRows[f * h + r] > lvl) lvl = lvRows[f * h + r];
            }
          if (!(v > -Infinity) || Number.isNaN(v)) {
            // no bin of this window here (above its Nyquist frequency on the run's fixed axis): masked, not cropped
            if (fRow[r] > fTop && (c + r) % 6 < 2) {
              const at = (r * w + c) * 4;
              px.set([HATCH[0], HATCH[1], HATCH[2], 255], at);
            }
            continue;
          }
          if (nfRows) for (let f = fa; f <= fb; f++) nfv = Math.max(nfv, nfRows[f * h + r]);
          const at = (r * w + c) * 4;
          const fr = fRow[r];
          let col: number[] | null = null;
          if (o.masks ? fr < f1 : fr < fz) col = GREY;
          else if (o.masks && fr > fres) col = (c + r) % 6 < 2 ? HATCH : null;
          const vd = valDb(v, r);
          if (col === null && Number.isNaN(vd)) col = GREY;
          if (col) {
            px[at] = col[0];
            px[at + 1] = col[1];
            px[at + 2] = col[2];
            px[at + 3] = 255;
            continue;
          }
          const q = Math.round(Math.min(1, Math.max(0, (vd - bottom) / range)) * 255) * 3;
          let k = 1;
          if (o.masks && fr > fres) k = 0.45;
          else if (o.masks && nfRows && 20 * Math.log10(Math.max(lvl, 1e-30)) < nfv + NF_MARGIN) k = (c + r) % 3 === 0 ? 0.75 : 0.35;
          px[at] = LUT[q] * k;
          px[at + 1] = LUT[q + 1] * k;
          px[at + 2] = LUT[q + 2] * k;
          px[at + 3] = 255;
        }
      }
      g.putImageData(img, 0, 0);
      const cx = u.ctx;
      cx.save();
      cx.imageSmoothingEnabled = false;
      cx.drawImage(off, u.bbox.left, u.bbox.top, u.bbox.width, u.bbox.height);
      // narrowband markers (one per device pixel pair at most)
      if (o.marks > 0 && a.marks.frame.length) {
        const dpr = devicePixelRatio || 1;
        const seen = new Set<number>();
        cx.fillStyle = "#ffffff";
        cx.strokeStyle = "#000000";
        cx.lineWidth = 1;
        const fmin = u.scales.f.min ?? 0;
        const fmax = u.scales.f.max ?? Infinity;
        let n = 0;
        for (let i = 0; i < a.marks.frame.length && n < 4000; i++) {
          const fq = a.marks.bin[i] * df;
          if (fq < fmin || fq > fmax) continue;
          const x = u.valToPos(centres[a.marks.frame[i]], "x", true);
          const y = u.valToPos(fq, "f", true);
          if (x < u.bbox.left || x > u.bbox.left + u.bbox.width) continue;
          const cell = Math.round(x / (3 * dpr)) * 100000 + Math.round(y / (3 * dpr));
          if (seen.has(cell)) continue;
          seen.add(cell);
          n++;
          cx.beginPath();
          cx.moveTo(x, y + 1 * dpr);
          cx.lineTo(x - 2.5 * dpr, y - 3.5 * dpr);
          cx.lineTo(x + 2.5 * dpr, y - 3.5 * dpr);
          cx.closePath();
          cx.fill();
          cx.stroke();
        }
      }
      cx.restore();
      b.barTop.textContent = topTxt;
      b.barBot.textContent = botTxt;
      b.bar.parentElement!.title = emph() ? `Colour of ${m.srcs[bi].name}: dB ${o.show === "floor" ? "above the local floor (1/3-octave 30th percentile of the frame)" : "above the bin's median over time"}, 0 (dark) to ${EMPH_RANGE} dB` : limitMode() ? `Colour of ${m.srcs[bi].name}: dBµV level minus the CISPR 32 class B QP limit (grey: no limit at that frequency)` : `Colour scale of ${m.srcs[bi].name}: ${o.scale === "abs" ? "fixed top" : "maximum"} (top) to ${o.dr} dB below it (bottom)`;
    };

    // performance entries "stft:paint" / "stft:compute" (main-thread time of the spectrogram code; browser checks)
    const paint = (bi: number) => {
      const f = paintBody(bi);
      return (u: uPlot) => {
        const t = performance.now();
        f(u);
        performance.measure("stft:paint", { start: t });
      };
    };

    /** The analysis, frame and peak near (time tt, frequency f) of band bi, within +-4 pixel rows. */
    const peakNear = (bi: number, u: uPlot, tt: number, top: number) => {
      const a = an[bi];
      if (!a || !plan || !centres.length) return null;
      let k = Math.min(centres.length - 1, lowerBound(centres, tt));
      if (k > 0 && Math.abs(centres[k - 1] - tt) < Math.abs(centres[k] - tt)) k -= 1;
      if (Math.abs(centres[k] - tt) > plan.len / 2) return null;
      const bins = a.bins;
      const fa = u.posToVal(top + 4, "f") / a.df;
      const fb = u.posToVal(top - 4, "f") / a.df;
      const ka = Math.max(1, Math.floor(Math.min(fa, fb)));
      const kb = Math.min(bins - 2, Math.ceil(Math.max(fa, fb)));
      if (kb < ka) return null;
      const off = k * bins;
      let best = ka;
      for (let j = ka; j <= kb; j++) if (a.mag[off + j] > a.mag[off + best]) best = j;
      // the local maximum: climb to it if the window edge is on a slope
      while (best + 1 < bins - 1 && a.mag[off + best + 1] > a.mag[off + best]) best++;
      while (best > 1 && a.mag[off + best - 1] > a.mag[off + best]) best--;
      const db = new Float64Array(bins);
      for (let j = 0; j < bins; j++) db[j] = 20 * Math.log10(Math.max(a.mag[off + j], 1e-30));
      const pk = peakInterp(db, 0, bins, best);
      const width = width3(db, 0, bins, best, pk.level) * a.df;
      const above = pk.level - floorAt(a.anchors, a.floor, k * a.anchors.length, pk.bin);
      const nf = a.nf ? floorAt(a.anchors, a.nf, k * a.anchors.length, pk.bin) : -Infinity;
      return { k, f: pk.bin * a.df, level: pk.level, width, above, nf, fres: a.fres[k] };
    };

    const hover = (bi: number) => (u: uPlot) => {
      if (bi !== hoverBand || !plan) return;
      const l = u.cursor.left ?? -1;
      const t = u.cursor.top ?? -1;
      if (!(l >= 0) || !(t >= 0)) return void (hoverEl.textContent = "");
      const tt = u.posToVal(l, "x");
      const f = u.posToVal(t, "f");
      const pk = peakNear(bi, u, tt, t);
      let txt = `${m.srcs[bi].name}: t ${eng(tt, "s")}, f ${eng(f, "Hz")}`;
      if (pk) {
        const off = o.dbu ? DBU_OFF : 0;
        const unit = unitLabel(o.dbu, m.srcs[bi].unit);
        const call = isNarrow(pk.width, o, plan.len) ? "narrowband" : "broadband";
        txt += `; peak ${eng(pk.f, "Hz", 5)} (interpolated), ${(pk.level + off).toFixed(1)} ${unit}, ${pk.above.toFixed(1)} dB above floor, −3 dB width ${eng(pk.width, "Hz", 3)} (${call}); frame at ${eng(centres[pk.k], "s")}`;
        const warn: string[] = [];
        if (f > pk.fres) warn.push(`above what the time step resolves (${eng(pk.fres, "Hz", 3)})`);
        if (f < windowInfo(o.kind, o.beta).null1 / plan.len) warn.push("inside the DC main lobe");
        if (pk.level < pk.nf + NF_MARGIN) warn.push("near the numerical floor");
        if (warn.length) txt += ` — masked: ${warn.join(", ")}`;
      }
      txt += `; pooling ${o.pool === "max" ? "peak-hold (max)" : "power mean (RBW-consistent)"}`;
      hoverEl.textContent = txt;
    };

    /** Frames for the visible range (all bands), then a redraw per band as each arrives. */
    const computeBody = () => {
      clearTimeout(timer);
      const [lo, hi] = visible();
      const width = Math.max(100, Math.floor(bands[0]?.u.over.clientWidth || bandsEl.clientWidth || 800));
      lastView = [lo, hi, width];
      const x0 = m.x[0];
      const xN = m.x[m.x.length - 1];
      const per = o.preset === "edges" || o.preset === "harmonics" || o.preset === "auto" ? periodOf() : null;
      rs = resolveRes(o, per, hi - lo);
      // the axis comes from the whole run's resolution (for auto: the preset the whole run picks), not the zoom's
      const rsAxis = resolveRes(o, per, xN - x0);
      // Custom preset without auto f-max, the points per frame follow the
      // shown f max (given, else the Nyquist frequency of the whole run's mean step, the frozen axis top)
      const fTop = o.preset === "custom" && !o.autoF ? (o.fmax > 0 ? o.fmax : (0.5 * (m.x.length - 1)) / (xN - x0)) : 0;
      const pl = stftPlanFor(m.x, lo, hi, o, width, rs, fTop);
      gen += 1;
      const g = gen;
      plan = pl;
      an = m.srcs.map(() => null);
      for (const b of bands) b.cache = null;
      const aKey = [o.preset, o.len, o.rbw, o.overlap, o.kind, o.beta, o.pad, o.linF, o.fmin, o.fmax, o.autoF, rsAxis.len].join("|");
      if (aKey !== axisKey) {
        axisKey = aKey;
        axisPlan = stftPlanFor(m.x, x0, xN, o, width, rsAxis, fTop);
        autoHi = 0;
        axisGen += 1;
      }
      const whole = !!axisPlan && Math.abs(lo - x0) <= (xN - x0) * 1e-9 && Math.abs(Math.min(hi, xN) - xN) <= (xN - x0) * 1e-9;
      if (!pl) {
        res.textContent = `${pre}No data in the visible range.`;
        for (const b of bands) b.u.redraw(false);
        return;
      }
      centres = frameCentres(pl);
      const [flo, fhi] = axisRange() ?? fRange(pl, o);
      for (const b of bands) b.u.setScale("f", { min: flo, max: fhi });
      ds("stftF", `${flo},${fhi}`); // the axis range (browser checks of the fixed f axis)
      // automatic f-max over the whole run, once per axis key (a zoomed first view runs the whole-run frames for it)
      const needHi = o.autoF && o.fmax <= 0 && autoHi <= 0 && !!axisPlan;
      if (needHi && !whole && axisPlan) {
        const ag = axisGen;
        const ap = axisPlan;
        const ao0: StftAnalyzeOpts = { kind: o.kind, beta: o.beta, pad: o.pad, show: "level", marks: 0, numFloor: true };
        void Promise.all(m.srcs.map((s) => runStft(m.x, s.y, ap, ao0))).then((as) => {
          if (ag !== axisGen) return;
          applyAutoHi(as, ap);
        });
      }
      res.textContent = `${pre}${resolutionText(pl, o, rs)}; computing…`;
      const t0 = performance.now();
      let left = m.srcs.length;
      const ao: StftAnalyzeOpts = { kind: o.kind, beta: o.beta, pad: o.pad, show: o.show, marks: o.marks, numFloor: o.masks || needHi };
      m.srcs.forEach((s, i) => {
        void runStft(m.x, s.y, pl, ao).then((a) => {
          if (g !== gen) return;
          an[i] = a;
          bands[i]?.u.redraw(false);
          if (--left === 0) {
            const ms = performance.now() - t0;
            ds("stftMs", ms.toFixed(1));
            // browser checks: the 12 strongest markers of the first band, "t_s:f_Hz:dB above floor"
            const mk = an[0]?.marks;
            if (mk) {
              const ix = Array.from(mk.frame.keys()).sort((p, q) => mk.above[q] - mk.above[p]).slice(0, 12);
              ds("stftMarks", ix.map((j) => `${centres[mk.frame[j]].toPrecision(6)}:${(mk.bin[j] * an[0]!.df).toPrecision(5)}:${mk.above[j].toFixed(1)}`).join(" "));
            }
            if (needHi && whole && axisPlan) applyAutoHi(an, pl);
            res.textContent = statusText(pl);
            res.title = `computed in ${ms.toFixed(0)} ms`;
            spec?.refresh();
          }
        });
      });
      spec?.refresh();
    };
    const compute = () => {
      const t = performance.now();
      computeBody();
      performance.measure("stft:compute", { start: t });
    };
    /** The status line: resolution, the run's automatic f-max, marker count. */
    const statusText = (pl: StftPlan): string => {
      const nMarks = an.reduce((n, q) => n + (q?.marks.frame.length ?? 0), 0);
      return `${pre}${resolutionText(pl, o, rs)}${o.fmax <= 0 && autoHi > 0 ? `; f-max auto ${eng(autoHi, "Hz", 3)} (whole run: content ${NF_MARGIN} dB above the numerical floor${autoRes > 0 ? `, resolved up to ${eng(autoRes, "Hz", 3)}` : ""})` : ""}${o.marks > 0 ? `; ${nMarks} narrowband markers` : ""}`;
    };
    /** Automatic f-max from whole-run analyses: the highest valid content (any trace), at most the resolved limit. */
    const applyAutoHi = (as: (StftAnalysis | null)[], pl: StftPlan) => {
      let topF = 0;
      let resF = 0;
      for (const q of as) {
        if (!q) continue;
        if (q.topBin > 0) topF = Math.max(topF, q.topBin * q.df);
        for (const v of q.fres) if (v > resF && Number.isFinite(v)) resF = v;
      }
      const ny = 0.5 / pl.dt;
      const want = Math.min(ny, resF > 0 ? resF * 1.05 : ny, topF > 0 ? topF * 1.25 : ny);
      autoHi = Math.max(want, Math.min(ny, fRange(pl, o)[0] * 20));
      autoRes = resF;
      const [a2, b2] = fRange(pl, o, autoHi);
      for (const b of bands) {
        b.cache = null;
        b.u.setScale("f", { min: a2, max: b2 });
      }
      ds("stftF", `${a2},${b2}`);
      spec?.refresh();
      if (plan) res.textContent = statusText(plan);
    };
    const later = () => {
      clearTimeout(timer);
      timer = window.setTimeout(compute, 250);
    };

    /** The marker of band bi nearest to the overlay point (px, py) within 6 px, as its frame index. */
    const markerAt = (bi: number, u: uPlot, px: number, py: number): number | null => {
      const a = an[bi];
      if (!a || o.marks <= 0 || !a.marks.frame.length) return null;
      let best = -1;
      let bd = 36;
      for (let i = 0; i < a.marks.frame.length; i++) {
        const dx = u.valToPos(centres[a.marks.frame[i]], "x") - px;
        if (dx * dx > bd) continue;
        const dy = u.valToPos(a.marks.bin[i] * a.df, "f") - py;
        const d = dx * dx + dy * dy;
        if (d < bd) {
          bd = d;
          best = i;
        }
      }
      return best >= 0 ? a.marks.frame[best] : null;
    };

    const showSpec = () => {
      spec?.destroy();
      spec = null;
      specEl.replaceChildren();
      specEl.hidden = !set.stftAtCursor;
      if (set.stftAtCursor) spec = cursorSpectrum(specEl, ctx, link, tc, () => (plan ? { m, plan, o: { ...o, pad: Math.max(o.pad, 1) }, autoHi, range: axisRange() } : null));
    };

    const makeBand = (s: Src, bi: number): Band => {
      const el = document.createElement("div");
      el.className = "fsv-stft-band";
      el.tabIndex = 0;
      el.setAttribute("role", "img");
      el.setAttribute("aria-label", `Spectrogram of ${s.name}: time across, frequency up, colour = level. Left / Right: move the time cursor by one hop (Shift: 10), Escape: follow the mouse`);
      const box = document.createElement("div");
      box.className = "fsv-stft-chart";
      const side = document.createElement("div");
      side.className = "fsv-stft-scale";
      const barTop = document.createElement("span");
      const bar = document.createElement("canvas");
      const barBot = document.createElement("span");
      side.append(barTop, bar, barBot);
      el.append(box, side);
      bandsEl.append(el);
      const last = bi === m.srcs.length - 1;
      const sz = box.getBoundingClientRect();
      const opts: uPlot.Options = areaZoomOpts({
        series: [{ label: "time" }, { label: s.name, scale: "f", stroke: "transparent", points: { show: false } }],
        scales: { x: { time: false, range: (_u, a, b) => exactXRange(a, b) }, f: { distr: o.linF ? 1 : 3, range: (u) => [u.scales.f.min ?? 1, u.scales.f.max ?? 10] as [number, number] } },
        axes: themedAxes([{ values: ticks("s"), show: last }, { scale: "f", values: ticks("Hz"), size: 70, ...(o.linF ? {} : { splits: (u: uPlot) => logSplits(u.scales.f.min ?? 1, u.scales.f.max ?? 10, u.bbox.height / devicePixelRatio) }) }]),
        // small top/bottom padding: uPlot's default half-label room (17 px each) would take half a 60 px band
        padding: [6, 12, last ? null : 6, null],
        cursor: { sync: { key: link.sync.key }, drag: { x: true, y: false }, points: { show: false } },
        legend: { show: false },
        hooks: {
          draw: [paint(bi)],
          setCursor: [hover(bi)],
          setScale: [
            (u, k) => {
              if (k !== "x" || bi !== 0 || !plan) return;
              const [a, b] = visible();
              const tol = plan.dt;
              if (Math.abs(a - lastView[0]) > tol || Math.abs(b - lastView[1]) > tol) later();
            },
          ],
          setSize: [
            (uu: uPlot) => {
              colourBar(bar);
              if (bi === 0 && Math.max(100, Math.floor(uu.over.clientWidth)) !== lastView[2]) later();
            },
          ],
        },
      } as Omit<uPlot.Options, "width" | "height">) as uPlot.Options;
      const u = new uPlot({ ...opts, width: Math.max(200, sz.width), height: Math.max(60, sz.height) }, [Float64Array.from([m.x[0], m.x[m.x.length - 1]]), [null, null]] as unknown as uPlot.AlignedData, box);
      const chip = document.createElement("div");
      chip.className = "fsv-stft-label";
      chip.textContent = s.name;
      chip.style.color = s.color;
      u.over.append(chip);
      u.over.addEventListener("mouseenter", () => (hoverBand = bi));
      u.over.addEventListener("mouseleave", () => {
        if (hoverBand === bi) hoverBand = -1;
        hoverEl.textContent = "";
      });
      // a click (no drag) pins the time cursor there; on a narrowband marker: its frame, and the spectrum at cursor opens
      let downX = NaN;
      u.over.addEventListener("mousedown", (e) => (downX = e.clientX));
      u.over.addEventListener("mouseup", (e) => {
        if (Math.abs(e.clientX - downX) > 3) return;
        const r = u.over.getBoundingClientRect();
        const px = e.clientX - r.left;
        const fr = markerAt(bi, u, px, e.clientY - r.top);
        if (fr !== null) {
          tc.pin(centres[fr]);
          if (!set.stftAtCursor) {
            set.stftAtCursor = true;
            atBox.checked = true;
            ctx.save();
            showSpecAll();
          }
          return;
        }
        const t = u.posToVal(px, "x");
        if (Number.isFinite(t)) tc.pin(t);
      });
      el.addEventListener("keydown", (e) => {
        if (!plan) return;
        if (e.key === "Escape") return void tc.pin(null);
        if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
        e.preventDefault();
        const cur = tc.get((plan.t0 + plan.t1) / 2).t;
        const t = Math.min(plan.t1, Math.max(plan.t0, cur + (e.key === "ArrowRight" ? 1 : -1) * plan.hop * (e.shiftKey ? 10 : 1)));
        tc.pin(t);
        let k = Math.min(centres.length - 1, lowerBound(centres, t));
        if (k > 0 && Math.abs(centres[k - 1] - t) < Math.abs(centres[k] - t)) k -= 1;
        const a = an[bi];
        if (a) {
          const bins = a.bins;
          const kres = Math.min(bins - 1, Math.floor(a.fres[k] / a.df));
          let best = 1;
          for (let j = 1; j <= kres; j++) if (a.mag[k * bins + j] > a.mag[k * bins + best]) best = j;
          hoverEl.textContent = `${s.name} at ${eng(t, "s")}: strongest line ${eng(best * a.df, "Hz")}, ${levelFn(o.dbu)(a.mag[k * bins + best]).toFixed(1)} ${unitLabel(o.dbu, s.unit)}`;
        }
      });
      const leave = link.join(u);
      const unzoom = attachAreaZoom(u, `stft:${ctx.settings.view}:${ri}:${bi}`);
      const unwatch = watchFit(u, box, 60);
      requestAnimationFrame(() => colourBar(bar));
      return { u, el, bar, barTop, barBot, cache: null, leave, unwatch, unzoom };
    };

    const dropBands = () => {
      for (const b of bands) {
        b.leave();
        b.unzoom();
        b.unwatch();
        b.u.destroy();
      }
      bands.length = 0;
      bandsEl.replaceChildren();
    };

    /** (Re)build this run's bands and spectrum at cursor from the current options. */
    const relayoutRun = (): void => {
      const keep = visible();
      dropBands();
      m.srcs.forEach((s, i) => bands.push(makeBand(s, i)));
      if (Number.isFinite(keep[0]) && Number.isFinite(keep[1])) for (const b of bands) b.u.setScale("x", { min: keep[0], max: keep[1] });
      showSpec();
      compute();
    };
    return {
      relayout: relayoutRun,
      showSpec,
      destroy: () => {
        gen += 1;
        clearTimeout(timer);
        spec?.destroy();
        dropBands();
      },
    };
    }

    /** (Re)build fields, legend and every run's bands from the current options. */
    function relayout(): void {
      o = stftOpts(set);
      fieldsBox.replaceChildren(...stftFields(set, true, () => (ctx.save(), relayout())));
      note.replaceChildren(...[NOTE, ...ms.notes, "Not in the SVG export (the export covers the main plot)."].map((t) => Object.assign(document.createElement("div"), { textContent: t })));
      legend.replaceChildren(
        ...MASK_LEGEND.filter(([cls]) => (cls === "fsv-mask-mark" ? o.marks > 0 : o.masks)).map(([cls, t, title]) => Object.assign(document.createElement("span"), { className: `fsv-stft-mask ${cls}`, textContent: t, title })),
      );
      legend.hidden = !legend.childElementCount;
      for (const v of views) v.relayout();
    }
    atBox.addEventListener("change", () => {
      set.stftAtCursor = atBox.checked;
      ctx.save();
      showSpecAll();
    });
    ms.models.forEach((m, ri) => views.push(runView(m, ri)));
    relayout();
    // the run picker changes which runs have bands: rebuild
    const offRuns = rerenderOnRuns(ctx);
    return () => {
      offRuns();
      for (const v of views) v.destroy();
      tc.destroy();
    };
  },
};
