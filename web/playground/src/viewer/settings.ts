// Plot settings save/restore. The viewer settings (view, Bode axis, FFT options,
// panes, measurement panel) plus the plot's grid and log-y flags persist in localStorage; the
// same plus the picked traces export to / import from a JSON file. (LTspice .plt files are not
// supported: their format is not documented.)
import type { Scope } from "../plot";
import type { PaneAc, PaneUi, ViewSettings } from "./views";
import type { ViewHint, XySettings } from "./xy";
import type { EdgeOpts } from "./edge";

/** A saved/shared edge pane option set (edgeview.ts), well-typed fields only; undefined if none. */
export function sanitizeEdge(v: unknown): Partial<EdgeOpts> | undefined {
  if (!v || typeof v !== "object" || Array.isArray(v)) return undefined;
  const s = v as Record<string, unknown>;
  const o: Partial<EdgeOpts> = {};
  const fin = (x: unknown): x is number => typeof x === "number" && Number.isFinite(x);
  if (okName(s.trig)) o.trig = s.trig;
  if (s.dir === "rise" || s.dir === "fall" || s.dir === "both") o.dir = s.dir;
  if (s.thr === null || fin(s.thr)) o.thr = s.thr as number | null;
  if (fin(s.hyst) && s.hyst > 0 && s.hyst <= 1) o.hyst = s.hyst;
  if (fin(s.spacing) && s.spacing >= 0 && s.spacing <= 1e6) o.spacing = s.spacing;
  if (s.delay === null || (fin(s.delay) && Math.abs(s.delay) <= 1e6)) o.delay = s.delay as number | null;
  if (s.len === null || (fin(s.len) && s.len > 0 && s.len <= 1e6)) o.len = s.len as number | null;
  if (Number.isInteger(s.modes) && (s.modes as number) >= 1 && (s.modes as number) <= 4) o.modes = s.modes as number;
  if (s.band === null || (fin(s.band) && s.band > 0 && s.band < 0.5)) o.band = s.band as number | null;
  if (s.maxTrans === null || (fin(s.maxTrans) && s.maxTrans >= 0 && s.maxTrans <= 1e6)) o.maxTrans = s.maxTrans as number | null;
  return Object.keys(o).length ? o : undefined;
}

/** Longest field text of the Analyze view that is kept (an eye mask has several lines). */
export const MAX_VAL = 2000;

const okName = (v: unknown): v is string => typeof v === "string" && v.length > 0 && v.length < 200;

/** A saved/shared XY view setting, or undefined when it is malformed. */
export function sanitizeXy(v: unknown): XySettings | undefined {
  if (!v || typeof v !== "object") return undefined;
  const s = v as Record<string, unknown>;
  if (!okName(s.x) || !Array.isArray(s.y)) return undefined;
  return { x: s.x, y: s.y.filter(okName).slice(0, 16), equal: s.equal !== false };
}

const isPaneAc = (v: unknown): v is PaneAc => v === "db" || v === "phase" || v === "both";

/** The AC display of pane `pi` (dB unless set). */
/** One pane's header state from untrusted JSON: only the two boolean flags, true ones kept. */
export function sanitizePaneUi(v: unknown): PaneUi {
  const o = v && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, unknown>) : {};
  const out: PaneUi = {};
  if (o.collapsed === true) out.collapsed = true;
  if (o.settings === true) out.settings = true;
  return out;
}

export function paneAcOf(set: ViewSettings, pi: number): PaneAc {
  const v = set.paneAc?.[pi];
  return isPaneAc(v) ? v : "db";
}

/** Pane view types (panespec.ts renders them; ids here so settings.ts has no runtime imports). */
export type PaneType = "wave" | "fft" | "emc" | "stft" | "edge" | "bode" | "nyquist" | "cartesian" | "xy";
const PANE_TYPE_IDS: string[] = ["wave", "fft", "emc", "stft", "edge", "bode", "nyquist", "cartesian", "xy"];
export const isPaneType = (v: unknown): v is PaneType => PANE_TYPE_IDS.includes(v as string);

/** Spectrogram overlaps and colour ranges (dB below the maximum) offered. */
export const STFT_OVERLAPS = [0, 0.5, 0.75, 0.875] as const;
export const STFT_DRS = [60, 80, 100, 120] as const;
export const STFT_PRESETS = ["auto", "edges", "harmonics", "b9k", "cd120k", "custom"] as const;
export const STFT_SHOWS = ["level", "floor", "change"] as const;
export const STFT_PADS = [1, 2, 4, 8] as const;
export const STFT_SCALES = ["rel", "abs", "limit"] as const;
export const STFT_WINDOW_IDS = ["bh4", "kaiser", "flattop", "hann", "blackman", "hamming", "rect"] as const;

/** The view settings a pane keeps for itself (the rest is shared with the main view). */
export const PANE_KEYS = ["bodeRight", "fftWindow", "fftN", "fftRange", "fftT", "fftUnit", "fftLimits", "fftRx", "fftDet", "fftCmDm", "fftPeaks", "fftLisn", "xy", "stftLen", "stftOverlap", "stftDr", "stftFmin", "stftFmax", "stftLinF", "stftAtCursor", "stftWindow", "stftRbw", "stftPreset", "stftShow", "stftPool", "stftPad", "stftBeta", "stftScale", "stftTop", "stftMarks", "stftMasks", "stftAutoF", "edge"] as const;
export type PaneOpts = Partial<Pick<ViewSettings, (typeof PANE_KEYS)[number]>>;

/** The pane options to store from a pane view's settings (PANE_KEYS only, no undefined). */
export function pickPaneOpts(s: ViewSettings): PaneOpts {
  const out: Record<string, unknown> = {};
  for (const k of PANE_KEYS) if (s[k] !== undefined) out[k] = structuredClone(s[k]);
  return out as PaneOpts;
}


/** Stored command window measurements at most. */
export const MAX_CMDS = 32;

const KEY = "fastspice-viewer-settings";
const FORMAT = "fastspice-plot-settings";

export interface SavedSettings {
  format: typeof FORMAT;
  version: 1;
  viewer: ViewSettings;
  plot: { grid: boolean; logY: boolean; traces?: string[] };
}

/** Copy the known, well-typed fields of `src` onto `dst` (ignores anything else). */
export function mergeSettings(dst: ViewSettings, src: unknown): void {
  if (!src || typeof src !== "object") return;
  const s = src as Record<string, unknown>;
  const str = (k: keyof ViewSettings, ok: (v: string) => boolean) => {
    if (typeof s[k] === "string" && ok(s[k] as string)) (dst as unknown as Record<string, unknown>)[k] = s[k];
  };
  str("view", (v) => v.length < 32);
  str("bodeRight", (v) => v === "phase" || v === "gd");
  str("fftWindow", (v) => ["rect", "hann", "hamming", "blackman"].includes(v));
  str("stftWindow", (v) => (STFT_WINDOW_IDS as readonly string[]).includes(v));
  str("fftRange", (v) => v === "all" || v === "visible" || v === "hint");
  str("fftUnit", (v) => v === "db" || v === "dbu");
  str("fftLimits", (v) => v === "off" || v === "cispr32b" || v === "cispr32a" || v === "iec61000-6-3-lf");
  if (typeof s.fftRx === "boolean") dst.fftRx = s.fftRx;
  if (typeof s.fftCmDm === "boolean") dst.fftCmDm = s.fftCmDm;
  if (typeof s.fftPeaks === "boolean") dst.fftPeaks = s.fftPeaks;
  if (Array.isArray(s.fftDet)) dst.fftDet = s.fftDet.filter((v): v is string => v === "pk" || v === "qp" || v === "av");
  const t = s.fftT;
  if (Array.isArray(t) && t.length === 2 && t.every((v) => typeof v === "number" && Number.isFinite(v)) && t[1] > t[0]) dst.fftT = [t[0], t[1]];
  const lp = s.fftLisn;
  if (Array.isArray(lp) && lp.length === 2 && lp.every(okName)) dst.fftLisn = [lp[0], lp[1]];
  if (dst.fftRange === "hint" && !dst.fftT) dst.fftRange = "visible";
  // spectrogram (stftview.ts): window length (s, 0 = auto), overlap, colour range, f range (Hz, 0 = auto)
  const num = (k: "stftLen" | "stftFmin" | "stftFmax" | "stftRbw", max: number) => {
    const v = s[k];
    if (typeof v === "number" && Number.isFinite(v) && v >= 0 && v <= max) dst[k] = v;
  };
  num("stftLen", 1e6);
  num("stftFmin", 1e15);
  num("stftFmax", 1e15);
  num("stftRbw", 1e15);
  if (typeof s.stftOverlap === "number" && (STFT_OVERLAPS as readonly number[]).includes(s.stftOverlap)) dst.stftOverlap = s.stftOverlap;
  if (typeof s.stftDr === "number" && (STFT_DRS as readonly number[]).includes(s.stftDr)) dst.stftDr = s.stftDr;
  if (typeof s.stftLinF === "boolean") dst.stftLinF = s.stftLinF;
  if (typeof s.stftAtCursor === "boolean") dst.stftAtCursor = s.stftAtCursor;
  // Preset, show, pooling, padding, Kaiser beta, colour scale, markers, masks
  const inList = <T extends string | number>(k: keyof ViewSettings, list: readonly T[]) => {
    if ((list as readonly unknown[]).includes(s[k])) (dst as unknown as Record<string, unknown>)[k] = s[k];
  };
  inList("stftPreset", STFT_PRESETS);
  inList("stftShow", STFT_SHOWS);
  inList("stftPool", ["mean", "max"] as const);
  inList("stftPad", STFT_PADS);
  inList("stftScale", STFT_SCALES);
  if (typeof s.stftBeta === "number" && s.stftBeta >= 0 && s.stftBeta <= 30) dst.stftBeta = s.stftBeta;
  if (typeof s.stftTop === "number" && Number.isFinite(s.stftTop) && Math.abs(s.stftTop) <= 400) dst.stftTop = s.stftTop;
  if (typeof s.stftMarks === "number" && s.stftMarks >= 0 && s.stftMarks <= 60) dst.stftMarks = s.stftMarks;
  if (typeof s.stftMasks === "boolean") dst.stftMasks = s.stftMasks;
  if (typeof s.stftAutoF === "boolean") dst.stftAutoF = s.stftAutoF;
  const edge = sanitizeEdge(s.edge);
  if (edge) dst.edge = edge;
  str("measureRange", (v) => v === "all" || v === "visible");
  str("analyzeKind", (v) => v.length < 32);
  str("analyzeRange", (v) => v === "all" || v === "visible");
  const av = s.analyzeVals;
  if (av && typeof av === "object" && !Array.isArray(av)) {
    const e = Object.entries(av as Record<string, unknown>).filter(([k, v]) => k.length < 64 && typeof v === "string" && v.length < MAX_VAL);
    if (e.length <= 64) dst.analyzeVals = Object.fromEntries(e) as Record<string, string>;
  }
  if (typeof s.fftN === "number" && (s.fftN === 0 || (Number.isInteger(s.fftN) && s.fftN >= 2 && s.fftN <= 1 << 20 && (s.fftN & (s.fftN - 1)) === 0))) dst.fftN = s.fftN;
  if (typeof s.measureOpen === "boolean") dst.measureOpen = s.measureOpen;
  // command texts only (measure.ts re-parses them and shows an error row for a bad one)
  if (Array.isArray(s.cmds)) dst.cmds = s.cmds.filter(okName).slice(0, MAX_CMDS);
  const xy = sanitizeXy(s.xy);
  if (xy) dst.xy = xy;
  if (Array.isArray(s.paneAc) && s.paneAc.length <= 16) dst.paneAc = s.paneAc.map((v) => (isPaneAc(v) ? v : "db"));
  // run tab, pane header state, maximized pane
  const rt = s.runTab as { key?: unknown; run?: unknown } | undefined;
  if (rt && typeof rt === "object" && typeof rt.key === "string" && rt.key.length < 40 && Number.isInteger(rt.run) && (rt.run as number) >= 0 && (rt.run as number) < 10000) dst.runTab = { key: rt.key, run: rt.run as number };
  else if (rt === null) dst.runTab = undefined;
  if (Array.isArray(s.paneUi) && s.paneUi.length <= 16) dst.paneUi = s.paneUi.map(sanitizePaneUi);
  if (Number.isInteger(s.paneMax) && (s.paneMax as number) >= 0 && (s.paneMax as number) < 16) dst.paneMax = s.paneMax as number;
  else if (s.paneMax === null) dst.paneMax = undefined;
  if (Array.isArray(s.paneViews) && s.paneViews.length <= 16) dst.paneViews = s.paneViews.map((v) => (isPaneType(v) ? v : "wave"));
  if (Array.isArray(s.paneOpts) && s.paneOpts.length <= 16) {
    dst.paneOpts = s.paneOpts.map((o) => {
      // the same checks as the shared settings, then only the per-pane keys
      const tmp = {} as ViewSettings;
      mergeSettings(tmp, o && typeof o === "object" ? { ...(o as object), paneOpts: undefined, paneViews: undefined, panes: undefined } : null);
      return pickPaneOpts(tmp);
    });
  }
  if (Array.isArray(s.panes) && s.panes.length <= 16) {
    dst.panes = s.panes.filter(Array.isArray).map((ts) => (ts as unknown[]).filter((t): t is string => typeof t === "string" && t.length < 200).slice(0, 64));
  }
}

function snapshot(settings: ViewSettings, scope: Scope, withTraces: boolean): SavedSettings {
  return {
    format: FORMAT,
    version: 1,
    viewer: structuredClone(settings),
    plot: { grid: scope.grid, logY: scope.logY, ...(withTraces ? { traces: [...scope.traces] } : {}) },
  };
}

function applyPlot(scope: Scope, plot: unknown, withTraces: boolean): void {
  if (!plot || typeof plot !== "object") return;
  const p = plot as Record<string, unknown>;
  if (typeof p.grid === "boolean") scope.grid = p.grid;
  if (typeof p.logY === "boolean") scope.logY = p.logY;
  if (withTraces && Array.isArray(p.traces) && scope.plot) {
    const ts = p.traces.filter((t): t is string => typeof t === "string");
    scope.traces.splice(0, scope.traces.length);
    for (const t of ts) {
      try {
        scope.traceData(t);
        scope.traces.push(t);
      } catch {
        /* a trace this deck does not have */
      }
    }
  }
}

/**
 * Viewer fields localStorage does not keep: the view mode (a page open or a loaded
 * example shows the example's hinted view, else the Plot view; a restored Analyze or FFT view
 * left a freshly loaded deck without its plot) and the fields an example's view hint sets (FFT
 * time window, LISN pair, limit line, receiver): they belong to that example, not to other decks.
 * "Save view" files keep them.
*/
export const SESSION_ONLY_KEYS = ["view", "fftT", "fftLisn", "fftLimits", "fftRx"] as const;

/** The user preferences in a saved viewer object (localStorage); also cleans older saves. */
export function localPrefs(v: unknown): Record<string, unknown> | undefined {
  if (!v || typeof v !== "object") return undefined;
  const o: Record<string, unknown> = { ...(v as Record<string, unknown>) };
  for (const k of SESSION_ONLY_KEYS) delete o[k];
  if (o.fftRange === "hint") delete o.fftRange; // an example's FFT time window
  return o;
}

/** The viewer settings to start with: `defaults` plus the preferences of a localStorage value. */
export function restoredSettings(defaults: ViewSettings, stored: unknown): ViewSettings {
  const s = structuredClone(defaults);
  const v = stored && typeof stored === "object" && (stored as Partial<SavedSettings>).format === FORMAT ? (stored as Partial<SavedSettings>).viewer : undefined;
  mergeSettings(s, localPrefs(v));
  return s;
}

/** Restore from localStorage at start-up. */
export function loadLocal(settings: ViewSettings, scope: Scope): void {
  try {
    const s = JSON.parse(localStorage.getItem(KEY) ?? "null") as Partial<SavedSettings> | null;
    if (s?.format !== FORMAT) return;
    Object.assign(settings, restoredSettings(settings, s));
    applyPlot(scope, s.plot, false);
  } catch {
    /* storage blocked or bad JSON: keep the defaults */
  }
}

export function saveLocal(settings: ViewSettings, scope: Scope): void {
  try {
    const snap = snapshot(settings, scope, false);
    localStorage.setItem(KEY, JSON.stringify({ ...snap, viewer: localPrefs(snap.viewer) }));
  } catch {
    /* storage full or blocked */
  }
}

export function exportFile(settings: ViewSettings, scope: Scope): void {
  const blob = new Blob([JSON.stringify(snapshot(settings, scope, true), null, 2)], { type: "application/json" });
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob);
  a.download = "plot-settings.json";
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
}

/** Ask for a JSON file and apply it; `done` redraws. Errors go to `fail`. */
export function importFile(settings: ViewSettings, scope: Scope, done: () => void, fail: (msg: string) => void): void {
  const input = document.createElement("input");
  input.type = "file";
  input.accept = ".json,application/json";
  input.addEventListener("change", async () => {
    const f = input.files?.[0];
    if (!f) return;
    try {
      if (f.size > 1 << 20) throw new Error("file too large");
      const s = JSON.parse(await f.text()) as Partial<SavedSettings>;
      if (s.format !== FORMAT) throw new Error("not a fastspice plot settings file");
      mergeSettings(settings, s.viewer);
      applyPlot(scope, s.plot, true);
      done();
    } catch (e) {
      fail(`Plot settings: ${e instanceof Error ? e.message : String(e)}`);
    }
  });
  input.click();
}

/**
 * Applies an example's view hint (null: the example has none) to `s`; true when something
 * changed. Loading an example (default, dropdown or link) always sets the view: the
 * hinted one, else the Plot view (a view left over from before, e.g. Analyze, hid the new
 * deck's plot); an earlier example's hint-only FFT fields (time window, LISN pair, limit line,
 * receiver) are cleared so they do not carry over to another deck.
*/
export function applyViewHint(s: ViewSettings, hint: ViewHint | null): boolean {
  const before = JSON.stringify(s);
  if (s.fftRange === "hint") s.fftRange = "visible";
  s.fftT = undefined;
  s.fftLisn = undefined;
  s.fftLimits = undefined;
  s.fftRx = undefined;
  if (hint?.mode === "xy") {
    s.xy = { x: hint.x, y: [...hint.y], equal: s.xy?.equal ?? true }; // as xy.ts applyHint (no runtime import here)
    s.view = "xy";
  } else if (hint?.mode === "fft") {
    s.view = "fft";
    if (hint.unit === "dBuV") s.fftUnit = "dbu";
    s.fftLimits = hint.limits ?? "off";
    s.fftRx = !!hint.receiver;
    if (hint.x) {
      s.fftT = [hint.x[0], hint.x[1]];
      s.fftRange = "hint";
    }
    if (hint.lisn) s.fftLisn = [hint.lisn[0], hint.lisn[1]];
  } else s.view = "plot";
  return JSON.stringify(s) !== before;
}
