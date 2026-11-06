// Waveform viewer features for the playground. Wiring in main.ts:
//   const viewer = createViewer({ scope, log, plotEl, toolbarEl });   // once
//   viewer.onChart();   // in scope.onChange (after every redraw of the main chart)
// Shortcuts are registered in shortcuts.ts.
import type { StftLink } from "./stftview";
import type { EdgeLink } from "./edgeview";
import type uPlot from "uplot";
import { register } from "../shortcuts";
import type { ViewerHost } from "./adapter";
import { createA11y } from "./a11y";
import { attachAvgRms } from "./avgrms";
import { applySteps, button, logStepNames, renderRunPicker, runLabels, type StepState, updateRuns } from "./steps";
import { activeRunTab, runKeyHash, type RunTabMemo, selectRunTab } from "./runstate";
import { FFT_VIEW } from "./fftview";
import { createMeasurePanel } from "./measure";
import { exportFile, importFile, loadLocal, MAX_CMDS, mergeSettings, saveLocal } from "./settings";
import { PANES_VIEW } from "./panes";
import { commandText, HELP, parseCommand } from "./command";
import { applyPaneCommand } from "./panespec";
import { emcUpdate, isStale, keepPrevious } from "./swap";
import { AC_VIEWS, type View, type ViewRender, type ViewSettings } from "./views";
import { applyHint as hintSettings, type ViewHint } from "./xy";
import { XY_VIEW } from "./xyview";
import { ANALYZE_VIEW } from "./analyzeview";
import { createSettledHint } from "./settled";
import "./viewer.css";

export type { ViewerHost } from "./adapter";

export interface Viewer {
  /** Call after every redraw of the main chart (scope.onChange). */
  onChart(): void;
  /** Viewer state for share links: settings plus hidden .step runs (JSON-safe). */
  getViewState(): ViewSettings & { hiddenRuns: number[] };
  /** Apply a state from getViewState (unknown/bad fields ignored). */
  setViewState(s: unknown): void;
  /** An example's view hint (null: leave the XY view, if shown, for the plot). */
  applyHint(h: ViewHint | null): void;
  /** A run starts (true) or ends (false): the panel marks an older result as "updating". */
  setRunning(on: boolean): void;
  /**
   * A command window line (command.ts). `handled` false: a plain trace expression for the
   * caller; else `error` or `info` is the text to show under the input.
   */
  command(line: string): CommandResult;
}

export interface CommandResult {
  handled: boolean;
  error?: string;
  info?: string;
}

/** Things attached to one chart; each returns its detach function. */
export type Attacher = (u: uPlot) => () => void;

/** Shared viewer state handed to the views and panels. */
export interface ViewerCtx {
  h: ViewerHost;
  /** Every live chart: the main one and the viewer's own. */
  charts: Set<uPlot>;
  /** Attach the per-chart features to a chart; returns the detach function. */
  adopt(u: uPlot): () => void;
  steps: StepState;
  labels: string[];
  /** Panel strip below the plot area. */
  strip: HTMLElement;
  settings: ViewSettings;
  save(): void;
  /** Re-apply run state etc. to every chart. */
  refresh(): void;
  /** Called on every run-picker change (views that compute per run, e.g. the FFT receiver, redraw when the shown runs change). */
  onRuns: Set<() => void>;
  /** A pane's own trace list (panes.ts); views fall back to the main plot's traces. */
  traces?: readonly string[];
  /** A pane's visible x range (panes.ts: the waveform panes' zoom); views fall back to the main chart's. */
  visibleX?: () => [number, number] | null;
  /** Re-render the current view (after a change of its own settings). */
  rerender(): void;
  /** A spectrogram pane's link to the waveform panes (panes.ts; stftview.ts). */
  stft?: StftLink;
  /** An edge ringing pane's link to the waveform panes: edge markers, x zoom (panes.ts; edgeview.ts). */
  edge?: EdgeLink;
}

export const DEFAULT_SETTINGS: ViewSettings = { view: "plot", bodeRight: "phase", fftWindow: "hann", fftN: 0, fftRange: "visible", panes: [], measureOpen: false, measureRange: "visible" };

function sameList(a: string[], b: string[]): boolean {
  return a.length === b.length && a.every((v, i) => v === b[i]);
}

export function createViewer(h: ViewerHost): Viewer {
  const { scope } = h;
  const area = h.plotEl.closest(".plot-area") ?? h.plotEl;
  const strip = document.createElement("div");
  strip.className = "fsv-strip";
  area.after(strip);
  // the run tabs sit above the plot (were the run picker strip under it)
  const runsEl = document.createElement("div");
  runsEl.className = "fsv-runs";
  runsEl.hidden = true;
  h.plotEl.before(runsEl);
  /** What the run tabs' All returns to (runstate.ts selectRunTab). */
  const runMemo: RunTabMemo = {};
  /** The simulation whose stored run tab was already brought back (once per deck). */
  let restoredKey: string | null = null;
  const viewsEl = document.createElement("div");
  viewsEl.className = "fsv-views";
  viewsEl.hidden = true;
  h.plotEl.after(viewsEl);

  const views: View[] = [...AC_VIEWS, FFT_VIEW, XY_VIEW, PANES_VIEW, ANALYZE_VIEW];
  const viewSel = document.createElement("select");
  viewSel.setAttribute("aria-label", "Plot view");
  const viewWrap = document.createElement("label");
  viewWrap.className = "field fsv-viewsel";
  viewWrap.append("View ", viewSel);
  viewWrap.hidden = true;
  const measureBtn = button("Measure", "Measurements panel (M)", () => measure.toggle());
  const saveBtn = button("Save view", "Export the plot settings (view, panes, traces ...) as JSON", () => exportFile(ctx.settings, scope));
  const loadBtn = button("Load view", "Import plot settings from a JSON file", () =>
    importFile(ctx.settings, scope, () => {
      measure.el.hidden = !ctx.settings.measureOpen;
      ctx.save();
      fillViewSelect();
      scope.draw(true);
    }, (msg) => scope.onError(msg)),
  );
  // shown while the panel still shows the previous result during a run
  const badge = document.createElement("span");
  badge.className = "fsv-badge";
  badge.textContent = "updating…";
  badge.title = "A run is going: the plot shows the previous result until new data replaces it";
  badge.hidden = true;
  // "Settled?" hint: click opens the Analyze view on the settle analysis
  const settled = createSettledHint(h, () => {
    ctx.settings.analyzeKind = "settle";
    setView("analyze");
  });
  h.toolbarEl.append(viewWrap, measureBtn, saveBtn, loadBtn, badge, settled.el);

  const ctx: ViewerCtx = {
    h,
    charts: new Set(),
    adopt,
    steps: { hidden: new Set(), highlight: null },
    labels: [],
    strip,
    settings: { ...DEFAULT_SETTINGS },
    save: () => saveLocal(ctx.settings, scope),
    refresh,
    onRuns: new Set(),
    rerender: () => renderView(),
  };
  loadLocal(ctx.settings, scope);
  // new series of hidden runs start hidden; the main chart's y fit skips them
  scope.runHidden = (si) => ctx.steps.hidden.has(si);
  let saveTimer = 0;
  const measure = createMeasurePanel(ctx, ctx.settings);
  strip.append(measure.el);
  const a11y = createA11y(scope, strip);
  const attachers: Attacher[] = [
    (u) => attachAvgRms(u, scope),
    (u) => (applySteps(u, scope, ctx.labels, ctx.steps), () => {}),
    (u) => measure.attach(u),
    (u) => a11y.attach(u),
  ];
  let mainChart: uPlot | null = null;
  let mainDetach: (() => void) | null = null;
  let lastPlot: unknown = null;
  let viewCleanup: ViewRender | null = null;
  /** The plot the shown view render was made from (an in-place update needs the same data). */
  let viewPlot: unknown = null;
  /** The current view render's box and view id (see renderView). */
  let viewBox: HTMLElement | null = null;
  let viewId: string | null = null;
  /** A run is going (setRunning) and the plot it started with (the previous result). */
  let running = false;
  let runStartPlot: unknown = null;
  /** The shown view render was made from the running simulation's data. */
  let viewFresh = false;

  function adopt(u: uPlot): () => void {
    ctx.charts.add(u);
    const ds = attachers.map((f) => f(u));
    return () => {
      ctx.charts.delete(u);
      for (const d of ds) d();
    };
  }

  function refresh(): void {
    rememberRunTab();
    for (const u of ctx.charts) applySteps(u, scope, ctx.labels, ctx.steps);
    scope.runsChanged();
    for (const f of ctx.onRuns) f();
    h.onRuns?.(ctx.steps.hidden);
  }

  /** Keep the active run tab in the settings (per deck: a hash of its text), saved debounced. */
  function rememberRunTab(): void {
    const act = activeRunTab(ctx.steps.hidden, ctx.labels.length);
    const key = runKeyHash(h.runKey?.() ?? null);
    const want = act === "all" ? undefined : { key, run: act };
    const cur = ctx.settings.runTab;
    if (cur?.key === want?.key && cur?.run === want?.run) return;
    // another deck's stored tab stays until this deck picks one of its own
    if (!want && cur && cur.key !== key) return;
    ctx.settings.runTab = want;
    clearTimeout(saveTimer);
    saveTimer = window.setTimeout(ctx.save, 500);
  }

  function available(): View[] {
    const p = scope.plot;
    return p && p.points ? views.filter((v) => v.available(p)) : [];
  }

  /**
   * (Re-)render the current view. Each render goes into its own box; a data update during a
   * run that has nothing to show yet keeps the previous box (swap.ts), so the panel
   * never blanks between .step runs or at the start of a re-run.
   */
  function renderView(dataUpdate = false): void {
    const p = scope.plot;
    const v = available().find((x) => x.id === ctx.settings.view);
    const oldBox = viewBox;
    const oldCleanup = viewCleanup;
    const oldView = viewId;
    viewBox = null;
    viewCleanup = null;
    viewId = null;
    // the old cleanup and the new render report the EMC table: collect, then apply once
    // (the cleanup runs after the render but counts as before it: its null must not win)
    type EmcArg = Parameters<NonNullable<ViewerHost["emc"]>>[0];
    const emcCalls: EmcArg[] = [];
    const cleanupCalls: EmcArg[] = [];
    let sink = emcCalls;
    const runOldCleanup = () => {
      sink = cleanupCalls;
      oldCleanup?.();
      sink = emcCalls;
    };
    const realEmc = h.emc;
    if (realEmc) h.emc = (c) => void sink.push(c);
    try {
      viewsEl.hidden = !v;
      h.plotEl.hidden = !!v;
      if (!v || !p) {
        runOldCleanup();
        viewsEl.replaceChildren();
        viewFresh = false;
      } else {
        const box = document.createElement("div");
        box.className = "fsv-viewbox";
        // synchronous hide/show: the old box's size observers never see the change
        if (oldBox) oldBox.hidden = true;
        viewsEl.append(box);
        const cleanup = v.render(box, p, ctx);
        const hasChart = (b: HTMLElement | null) => !!b?.querySelector(".uplot");
        if (oldBox && keepPrevious({ live: scope.live, dataUpdate: dataUpdate && oldView === v.id, oldHasChart: hasChart(oldBox), newHasChart: hasChart(box) })) {
          cleanup();
          box.remove();
          oldBox.hidden = false;
          viewBox = oldBox;
          viewCleanup = oldCleanup;
          viewId = oldView;
          emcCalls.length = 0;
          viewFresh = false;
        } else {
          runOldCleanup();
          oldBox?.remove();
          viewBox = box;
          viewCleanup = cleanup;
          viewId = v.id;
          viewPlot = p;
          viewFresh = running && scope.plot !== runStartPlot;
        }
      }
    } finally {
      if (realEmc) h.emc = realEmc;
    }
    const e = emcUpdate(cleanupCalls, emcCalls, scope.live);
    if (e !== undefined) realEmc?.(e);
    showStale();
  }

  /**
   * A selection change on the shown view, in place: its charts add/remove series
   * instead of a new render. False when the view cannot (other data, no update hook, a
   * structure change such as an empty selection): the caller renders it again.
   */
  function updateView(): boolean {
    const v = viewCleanup;
    if (!v?.update || !viewBox || viewId !== ctx.settings.view || viewPlot !== scope.plot) return false;
    if (!v.update()) return false;
    for (const u of ctx.charts) applySteps(u, scope, ctx.labels, ctx.steps);
    showStale();
    return true;
  }

  /** Dim the panel and show the badge while it shows an older result than the running one. */
  function showStale(): void {
    const stale = isStale(running, !viewsEl.hidden, viewFresh, scope.plot !== runStartPlot);
    area.classList.toggle("fsv-updating", stale);
    badge.hidden = !stale;
  }

  function fillViewSelect(): void {
    const av = available();
    const ids = ["plot", ...av.map((v) => v.id)];
    // same options: leave the element alone (a live run calls this every redraw; rebuilding
    // the options would close the list while the user has it open)
    if (!sameList(ids, [...viewSel.options].map((o) => o.value))) {
      viewSel.replaceChildren(new Option("Plot", "plot"), ...av.map((v) => new Option(v.label, v.id)));
    }
    viewSel.value = av.some((v) => v.id === ctx.settings.view) ? ctx.settings.view : "plot";
    viewWrap.hidden = av.length === 0;
  }

  viewSel.addEventListener("change", () => setView(viewSel.value));
  function setView(id: string): void {
    ctx.settings.view = id;
    ctx.save();
    viewSel.value = available().some((v) => v.id === id) ? id : "plot";
    renderView();
  }

  function onChart(): void {
    const p = scope.plot;
    if (p !== lastPlot) {
      lastPlot = p;
      // The run selection belongs to the simulation, not to this RawPlot object (a
      // live run makes a new plot every redraw, which used to clear the selection each time).
      const labels = p ? runLabels(p, h.stepNames?.() ?? logStepNames(h.log())) : [];
      const reset = updateRuns(ctx.steps, h.runKey?.() ?? null, labels.length);
      if (reset) runMemo.multi = null;
      // the run tab this deck had (a reload, the same .raw again): once, when its run exists
      const key = runKeyHash(h.runKey?.() ?? null);
      const rt = ctx.settings.runTab;
      let restored = false;
      if (restoredKey !== key && rt?.key === key && rt.run < labels.length) {
        restoredKey = key;
        selectRunTab(ctx.steps, labels.length, rt.run, runMemo);
        restored = true;
      }
      if (reset || restored || !sameList(labels, ctx.labels)) {
        ctx.labels = labels;
        renderRunPicker(runsEl, ctx.labels, ctx.steps, refresh, runMemo);
      }
      if (reset) h.onRuns?.(ctx.steps.hidden);
      fillViewSelect();
      settled.update(p);
    }
    if (scope.chart !== mainChart) {
      mainDetach?.();
      mainDetach = null;
      mainChart = scope.chart;
      if (mainChart) mainDetach = adopt(mainChart);
    }
    // a selection change edited the main chart in place: the run picker state goes onto its
    // new series, and the shown view updates in place too when it can
    const selection = scope.lastChange === "select";
    if (selection && mainChart) applySteps(mainChart, scope, ctx.labels, ctx.steps);
    if (ctx.settings.view !== "plot" || !viewsEl.hidden) {
      if (!(selection && updateView())) renderView(true);
    } else showStale();
    measure.update();
    a11y.update();
    // Grid / log-y changes arrive here too: persist them (debounced).
    clearTimeout(saveTimer);
    saveTimer = window.setTimeout(ctx.save, 500);
  }

  register({ keys: ["t", "T"], label: "T", help: "Focus the plot: arrows walk the trace, Enter sets a cursor", run: () => a11y.focusMain() });
  register({ keys: ["m", "M"], label: "M", help: "Measurements panel on/off", run: () => measure.toggle() });
  register({
    keys: ["v", "V"],
    label: "V",
    help: "Next plot view (Plot, Bode, Nyquist, Re/Im, FFT, XY, Panes)",
    run: () => {
      const ids = ["plot", ...available().map((v) => v.id)];
      setView(ids[(ids.indexOf(viewSel.value) + 1) % ids.length]);
    },
  });

  function getViewState() {
    return { ...structuredClone(ctx.settings), hiddenRuns: [...ctx.steps.hidden] };
  }
  function setViewState(st: unknown): void {
    mergeSettings(ctx.settings, st);
    const hr = (st as { hiddenRuns?: unknown } | null)?.hiddenRuns;
    if (Array.isArray(hr)) {
      ctx.steps.hidden.clear();
      for (const i of hr) if (Number.isInteger(i) && i >= 0 && i < 10000) ctx.steps.hidden.add(i);
      renderRunPicker(runsEl, ctx.labels, ctx.steps, refresh, runMemo);
    }
    measure.el.hidden = !ctx.settings.measureOpen;
    fillViewSelect();
    renderView();
    refresh();
  }

  function applyHint(hint: ViewHint | null): void {
    const s = ctx.settings;
    if (hint?.mode === "xy") {
      s.xy = hintSettings(s.xy, hint);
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
    } else if (s.view === "xy") s.view = "plot";
    else if (s.view === "fft" && s.fftRange === "hint") {
      // an example's FFT window does not apply to another deck
      s.view = "plot";
      s.fftRange = "visible";
      s.fftT = undefined;
      s.fftLisn = undefined;
    } else return;
    ctx.save();
    fillViewSelect();
    renderView();
  }

  function setRunning(on: boolean): void {
    running = on;
    runStartPlot = on ? scope.plot : null;
    if (on) viewFresh = false;
    showStale();
  }

  function command(line: string): CommandResult {
    const r = parseCommand(line);
    if (!r.ok) return { handled: true, error: r.error };
    const c = r.cmd;
    if (c.kind === "trace") return { handled: false };
    if (c.kind === "help") return { handled: true, info: HELP };
    const s = ctx.settings;
    if (c.kind === "clear") {
      s.cmds = [];
      ctx.save();
      measure.update();
      return { handled: true, info: "Command results cleared." };
    }
    const p = scope.plot;
    if (!p || !p.points) return { handled: true, error: "No result yet: run the simulation first." };
    if (c.kind === "stft") {
      if (!(p.variables[0]?.type === "time" && !p.complex)) return { handled: true, error: `stft needs a transient result (this plot is ${p.plotname}).` };
      const names: string[] = [];
      for (const t of c.traces) {
        const n = scope.names().find((v) => v.toLowerCase() === t.toLowerCase()) ?? t;
        try {
          scope.traceData(n);
        } catch (e) {
          return { handled: true, error: `${n}: ${e instanceof Error ? e.message : "unknown trace or bad expression"}` };
        }
        names.push(n);
      }
      const first = applyPaneCommand(s, scope.traces, { type: "stft", trace: names[0], pane: c.pane, window: c.window, stft: { len: c.len, rbw: c.rbw, overlap: c.overlap, preset: c.preset, show: c.show, pool: c.pool, pad: c.pad, marks: c.marks, scale: c.scale, masks: c.masks, fmax: c.fmax } });
      if (typeof first === "string") return { handled: true, error: first };
      for (const n of names.slice(1)) applyPaneCommand(s, scope.traces, { type: "stft", trace: n, pane: first });
      setView("panes");
      return { handled: true, info: `stft ${names.join(" ")}: pane ${first + 1}.` };
    }
    if (c.kind === "edge") {
      if (!(p.variables[0]?.type === "time" && !p.complex)) return { handled: true, error: `edge needs a transient result (this plot is ${p.plotname}).` };
      const resolve = (t: string): string | { error: string } => {
        const n = scope.names().find((v) => v.toLowerCase() === t.toLowerCase()) ?? t;
        try {
          scope.traceData(n);
        } catch (e) {
          return { error: `${n}: ${e instanceof Error ? e.message : "unknown trace or bad expression"}` };
        }
        return n;
      };
      const names: string[] = [];
      for (const t of c.traces) {
        const n = resolve(t);
        if (typeof n !== "string") return { handled: true, error: n.error };
        names.push(n);
      }
      const eo = { ...c.edge };
      if (eo.trig !== undefined) {
        const n = resolve(eo.trig);
        if (typeof n !== "string") return { handled: true, error: n.error };
        eo.trig = n;
      }
      const first = applyPaneCommand(s, scope.traces, { type: "edge", trace: names[0], pane: c.pane, edge: eo });
      if (typeof first === "string") return { handled: true, error: first };
      for (const n of names.slice(1)) applyPaneCommand(s, scope.traces, { type: "edge", trace: n, pane: first });
      setView("panes");
      return { handled: true, info: `edge ${names.join(" ")}: pane ${first + 1}.` };
    }
    // the trace as the plot names it (case-insensitive), and it must evaluate
    const trace = scope.names().find((n) => n.toLowerCase() === c.trace.toLowerCase()) ?? c.trace;
    try {
      scope.traceData(trace);
    } catch (e) {
      return { handled: true, error: `${trace}: ${e instanceof Error ? e.message : "unknown trace or bad expression"}` };
    }
    const timeReal = p.variables[0]?.type === "time" && !p.complex;
    if (c.kind === "plot" || c.kind === "fft") {
      if (c.kind === "fft" && !timeReal) return { handled: true, error: `${c.type} needs a transient result (this plot is ${p.plotname}).` };
      const pc = c.kind === "plot" ? { type: "wave" as const, trace, pane: c.pane } : { type: c.type, trace, pane: c.pane, window: c.window, n: c.n, range: c.range };
      const pi = applyPaneCommand(s, scope.traces, pc);
      if (typeof pi === "string") return { handled: true, error: pi };
      setView("panes");
      return { handled: true, info: `${c.kind === "plot" ? "plot" : c.type} ${trace}: pane ${pi + 1}.` };
    }
    if (p.complex) return { handled: true, error: `${c.kind === "four" ? "four" : c.fn} needs a real-valued result (transient or DC sweep).` };
    if (c.kind === "four" && !timeReal) return { handled: true, error: "four needs a transient result." };
    const text = commandText({ ...c, trace });
    s.cmds = [...(s.cmds ?? []).filter((t) => t !== text), text].slice(-MAX_CMDS);
    ctx.save();
    if (measure.el.hidden) measure.toggle();
    else measure.update();
    return { handled: true, info: `${text}: see Command results in the Measurements panel.` };
  }

  return { onChart, getViewState, setViewState, applyHint, setRunning, command };
}
