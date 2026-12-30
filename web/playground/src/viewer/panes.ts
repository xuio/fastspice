// Multiple plot panes. Each pane has its own traces and y axes (one per unit); the
// x range and the cursor are synced across panes. Traces are dragged between panes by their
// chips; each pane autoscales its y axes on its own. An AC result shows per pane magnitude (dB),
// phase (°) or both (LTspice style: dB solid on the left axis, phase dashed on the right).
// each pane has a view type (panespec.ts): waveform, FFT, EMC receiver, Bode, Nyquist,
// Re/Im or XY, drawn by the same views as the View menu but with the pane's own traces and options.
// Spectrogram panes (stftview.ts) join the waveform panes' x zoom and cursor sync
// through an StftLink; a waveform pane of a transient can show the spectrum at the time cursor,
// and the window of every spectrum at cursor is shaded on the waveform panes.
import type { RawPlot } from "fastspice";
import uPlot from "uplot";
import type { SeriesInfo } from "./adapter";
import { runShown } from "./at";
import { buildData, perTrace, stepRanges, ticks, visibleX, waveOf } from "./chart";
import type { ViewerCtx } from "./index";
import { button } from "./steps";
import { paneSplitters } from "../splitters";
import { alignPlots } from "./plotalign";
import { paneAcOf, pickPaneOpts } from "./settings";
import { AC_VIEWS, chartBox, type MountedChart, mountChart, seriesOpts, type PaneAc, type View, type ViewRender, withUpdate } from "./views";
import { FFT_VIEW } from "./fftview";
import { EDGE_VIEW, type EdgeLink } from "./edgeview";
import { XY_VIEW } from "./xyview";
import { cursors } from "../cursorbox";
import { isHb } from "../hb";
import { stemOpts } from "../stems";
import { cursorSpectrum, type CursorSpectrum, STFT_VIEW, stftFields, type StftLink, stftModels, stftOpts, TimeCursor } from "./stftview";
import { fRange, stftPlanFor } from "./fft";
import { addPane, ensurePanes, PANE_TYPES, paneMaxOf, paneMinHeight, paneSettings, paneTypeOf, paneUiOf, removePane, setPaneOpts, setPaneType, setPaneUi, viewIdOf, type PaneType } from "./panespec";
import { iconButton, setIcon } from "./icons";
import { shownRuns } from "./runstate";

/** The views a non-waveform pane renders with (by viewIdOf). */
const PANE_VIEWS: View[] = [...AC_VIEWS, FFT_VIEW, STFT_VIEW, EDGE_VIEW, XY_VIEW];

const DRAG_TYPE = "application/x-fastspice-trace";

/** Autoscale every y scale of u to the data inside the visible x range. */
export function autoscaleY(u: uPlot): void {
  const [lo, hi] = visibleX(u);
  const xs = u.data[0] as ArrayLike<number>;
  const ranges = new Map<string, [number, number]>();
  for (let i = 1; i < u.series.length; i++) {
    const s = u.series[i];
    if (!s.show || !s.scale) continue;
    const ys = u.data[i] as ArrayLike<number | null>;
    const r = ranges.get(s.scale) ?? [Infinity, -Infinity];
    for (let j = 0; j < xs.length; j++) {
      const v = ys[j];
      if (xs[j] < lo || xs[j] > hi || v == null || !Number.isFinite(v)) continue;
      if (v < r[0]) r[0] = v;
      if (v > r[1]) r[1] = v;
    }
    ranges.set(s.scale, r);
  }
  for (const [k, [a, b]] of ranges) {
    if (!(b >= a)) continue;
    const pad = b > a ? (b - a) * 0.05 : Math.abs(a) * 0.05 || 1;
    u.setScale(k, { min: a - pad, max: b + pad });
  }
}

export const PANES_VIEW: View = {
  id: "panes",
  label: "Panes",
  available: (p: RawPlot) => p.points > 0,
  render(host, p, ctx) {
    const scope = ctx.h.scope;
    const set = ctx.settings;
    const known = (t: string) => {
      try {
        scope.traceData(t);
        return true;
      } catch {
        return false;
      }
    };
    set.panes = set.panes.map((ts) => ts.filter(known));
    ensurePanes(set, scope.traces);
    const head = document.createElement("div");
    head.className = "fsv-view-head";
    head.classList.add("fsv-panes-head");
    head.append(
      button("+ Pane", "Add an empty pane. Drag a trace chip to another pane to move it; each pane's menu picks its view (waveform, FFT ...); the gear opens its settings", () => {
        addPane(set, []);
        rerender();
      }),
    );
    const list = document.createElement("datalist");
    list.id = "fsv-trace-names";
    for (const n of scope.names()) list.append(new Option(n));
    host.append(head, list);
    const wrap = document.createElement("div");
    wrap.className = "fsv-panes";
    host.append(wrap);
    /** Per pane: its cleanups (charts, views). */
    let cleanups: (() => void)[][] = [];
    let syncing = false;
    /** The waveform panes' charts by pane index. */
    const charts: (uPlot | undefined)[] = [];
    /** Waveform panes: chart + setter of its series facts; other panes: their view render. */
    const paneState: ({ chart: MountedChart; setInf: (inf: (SeriesInfo | null)[]) => void } | undefined)[] = [];
    const paneViews: (ViewRender | undefined)[] = [];
    /** Panes whose view follows the waveform panes' x range (FFT / EMC on "Visible x range"). */
    let followers: { pi: number; on: () => boolean }[] = [];
    let followTimer = 0;
    const sync = { key: `fsv-panes-${Math.random().toString(36).slice(2)}` };
    /** The x range shown by the waveform panes (else the hidden main chart's). */
    const shownX = (): [number, number] | null => {
      const u = charts.find((c) => c) ?? [...extra][0];
      return u ? visibleX(u) : scope.chart ? visibleX(scope.chart) : null;
    };
    /** Spectrogram band charts (stftview.ts): x zoom synced like the waveform panes'. */
    const extra = new Set<uPlot>();
    /** Spectrum-at-cursor windows to shade on the waveform panes, by owner. */
    const spans = new Map<object, [number, number]>();
    function placeSpans(): void {
      for (const u of charts) {
        if (!u) continue;
        for (const d of Array.from(u.over.querySelectorAll(":scope > .fsv-stft-span"))) d.remove();
        for (const [a, b] of spans.values()) {
          const l = u.valToPos(a, "x");
          const r = u.valToPos(b, "x");
          const w = u.over.clientWidth;
          if (!(r > 0 && l < w)) continue;
          const d = document.createElement("div");
          d.className = "fsv-stft-span";
          d.style.left = `${Math.max(0, l)}px`;
          d.style.width = `${Math.max(1, Math.min(w, r) - Math.max(0, l))}px`;
          u.over.append(d);
        }
      }
      placeMarks();
    }
    /** switching-edge markers of the edge ringing panes (edgeview.ts), by owner. */
    const edgeMarks = new Map<object, { ts: number[]; cur: number | null }>();
    function placeMarks(): void {
      for (const u of charts) {
        if (!u) continue;
        for (const d of Array.from(u.over.querySelectorAll(":scope > .fsv-edge-mark"))) d.remove();
        const w = u.over.clientWidth;
        for (const { ts, cur } of edgeMarks.values()) {
          let n = 0;
          for (const t of ts) {
            const l = u.valToPos(t, "x");
            if (!(l >= 0 && l <= w) || n++ > 1000) continue;
            const d = document.createElement("div");
            d.className = t === cur ? "fsv-edge-mark fsv-edge-mark-cur" : "fsv-edge-mark";
            d.style.left = `${l}px`;
            u.over.append(d);
          }
        }
      }
    }
    const edgeLink: EdgeLink = {
      marks(owner, ts, cur = null) {
        if (ts) edgeMarks.set(owner, { ts, cur });
        else edgeMarks.delete(owner);
        placeMarks();
      },
      zoom(a, b) {
        const u = charts.find((c) => c) ?? [...extra][0];
        if (u && b > a) u.setScale("x", { min: a, max: b });
      },
    };
    /** An x zoom of chart u (waveform or spectrogram): every other pane chart follows. */
    const onX = (u: uPlot, key: string) => {
      if (key !== "x" || syncing) return;
      syncing = true;
      const { min, max } = u.scales.x;
      for (const o of [...charts, ...extra]) if (o && o !== u && min != null && max != null) o.setScale("x", { min, max });
      syncing = false;
      followZoom();
      placeSpans();
    };
    /** One shared plot-area left/right edge for all waveform panes and spectrogram bands. */
    let alignRaf = 0;
    const align = () => {
      if (alignRaf) return;
      alignRaf = requestAnimationFrame(() => {
        alignRaf = 0;
        alignPlots([...charts.filter((c): c is uPlot => !!c), ...extra]);
      });
    };
    const link: StftLink = {
      sync,
      join(u) {
        extra.add(u);
        (u.hooks.setScale ??= []).push(onX);
        (u.hooks.setSize ??= []).push(align);
        (u.hooks.draw ??= []).push(align);
        align();
        const x = shownX();
        if (x && Number.isFinite(x[0]) && Number.isFinite(x[1]) && x[1] > x[0]) u.setScale("x", { min: x[0], max: x[1] });
        return () => {
          extra.delete(u);
          align();
        };
      },
      band(owner, b) {
        if (b) spans.set(owner, b);
        else spans.delete(owner);
        placeSpans();
      },
      place(t) {
        const u = charts.find((c) => c);
        if (u && cursors.on) cursors.placeAt(u, 0, t);
      },
    };

    function rerender(): void {
      ctx.save();
      const keep = shownX();
      for (const cs of cleanups) for (const c of cs) c();
      cleanups = set.panes.map(() => []);
      charts.length = 0;
      paneState.length = 0;
      paneViews.length = 0;
      followers = [];
      wrap.replaceChildren();
      set.panes.forEach((traces, pi) => wrap.append(pane(traces, pi, keep)));
      paneSplitters(wrap);
      applyLayout();
    }

    /** Re-draw one pane in place (after its own option change or a zoom it follows). */
    function redrawPane(pi: number): void {
      const old = wrap.querySelectorAll(":scope > .fsv-pane")[pi];
      if (!old || pi >= set.panes.length) return;
      for (const c of cleanups[pi] ?? []) c();
      cleanups[pi] = [];
      charts[pi] = undefined;
      paneState[pi] = undefined;
      paneViews[pi] = undefined;
      followers = followers.filter((k) => k.pi !== pi);
      // new contents into the old section: the pane splitters hold it (its drop handlers read
      // the pane list at drop time, so they stay right)
      const el = pane(set.panes[pi], pi, shownX());
      old.replaceChildren(...Array.from(el.childNodes));
      applyLayout();
      align();
    }

    /** A waveform pane's x zoom changed: re-draw the panes that analyse the visible range. */
    function followZoom(): void {
      if (!followers.some((k) => k.on())) return;
      clearTimeout(followTimer);
      followTimer = window.setTimeout(() => {
        for (const k of followers.filter((k) => k.on())) redrawPane(k.pi);
      }, 250);
    }

    function move(trace: string, from: number, to: number): void {
      if (from === to) return;
      set.panes[from] = set.panes[from].filter((t) => t !== trace);
      if (!set.panes[to].includes(trace)) set.panes[to].push(trace);
      changed([from, to]);
    }

    /** Series, data and axes of a waveform pane's traces (AC: dB / phase / both). */
    function waveData(traces: string[], pi: number) {
      const ac = p.complex && !!p.imag && p.variables[0]?.type === "frequency";
      const mode = paneAcOf(set, pi);
      const xu = scope.varUnit(0).unit ?? "";
      const keepOf = (info: (SeriesInfo | null)[]) => info.map((inf, i) => i === 0 || inf!.step == null || runShown(inf!.name, inf!.step));
      const axes: uPlot.Axis[] = [{ values: ticks(xu) }];
      const scales: uPlot.Scales = { x: p.flags.includes("log") ? { time: false, distr: 3 } : { time: false } };
      const d: unknown[] = [];
      const inf: (SeriesInfo | null)[] = [null];
      const series: uPlot.Series[] = [{ label: p.variables[0]?.name ?? "x" }];
      if (ac) {
        const parts: ("db" | "phase")[] = mode === "both" ? ["db", "phase"] : [mode];
        parts.forEach((m, k) => {
          const b = buildData(p, traces.map((trace) => ({ trace, unit: m === "db" ? "dB" : "°", step: null })), perTrace((t) => scope.traceData(t, m).y));
          // Lone `V(x)@N` traces keep only run N.
          const keep = keepOf(b.info);
          const bi = b.info.filter((_, i) => keep[i]) as (SeriesInfo | null)[];
          const bd = b.data.filter((_, i) => keep[i]);
          if (k === 0) d.push(bd[0]);
          d.push(...bd.slice(1));
          inf.push(...bi.slice(1));
          const sc = m === "db" ? "db" : "ph";
          const dashed = mode === "both" && m === "phase";
          const lines = isHb(p) ? stemOpts(() => m === "db") : {};
          series.push(...seriesOpts(ctx, bi, dashed ? { scale: sc, dash: [5, 3], ...lines } : { scale: sc, ...lines }, dashed ? "∠ " : ""));
          scales[sc] = {};
          axes.push({ scale: sc, side: k === 0 ? 3 : 1, label: m === "db" ? "Magnitude (dB)" : "Phase (°)", size: 60, values: ticks(), grid: { show: k === 0 } });
        });
      } else {
        const units: string[] = [];
        const specs = traces.map((trace) => {
          let unit = "?";
          try {
            unit = scope.traceData(trace).unit ?? "?";
          } catch {
            /* filtered by known() */
          }
          if (!units.includes(unit)) units.push(unit);
          return { trace, unit: unit === "?" ? "" : unit, step: null };
        });
        const { data, info } = buildData(p, specs, perTrace((t) => scope.traceData(t).y));
        // Lone `V(x)@N` traces keep only run N.
        const keep = keepOf(info);
        d.push(...data.filter((_, i) => keep[i]));
        inf.push(...(info.filter((_, i) => keep[i]) as (SeriesInfo | null)[]).slice(1));
        const scaleOf = (u: string) => `y${units.indexOf(u || "?")}`;
        series.push(...seriesOpts(ctx, inf).map((s, i) => ({ ...s, scale: scaleOf(inf[i + 1]!.unit) })));
        units.forEach((u, i) => {
          scales[`y${i}`] = {};
          axes.push({ scale: `y${i}`, side: i % 2 === 0 ? 3 : 1, label: u === "?" ? "" : u, size: 60, values: ticks(u === "?" ? "" : u), grid: { show: i === 0 } });
        });
      }
      return { axes, scales, series, d, inf };
    }

    /**
     * A waveform pane's trace list changed: edit its chart in place (series added / removed,
     * zoom and cursors kept) and rebuild only its bar. False = the pane needs a new render.
     */
    function updatePane(pi: number): boolean {
      const st = paneState[pi];
      const traces = set.panes[pi];
      if (!st || !traces?.length || paneTypeOf(set, pi, p) !== "wave") return false;
      const w = waveData(traces, pi);
      if (!st.chart.update(w.series, w.d as unknown as uPlot.AlignedData, w.inf)) return false;
      st.setInf(w.inf);
      const el = wrap.querySelectorAll(":scope > .fsv-pane")[pi];
      el?.querySelector(":scope > .fsv-pane-bar")?.replaceWith(makeBar(traces, pi));
      return true;
    }

    /** Pane trace lists changed (chip removed, trace added or moved): in place where possible. */
    function changed(pis: number[]): void {
      ctx.save();
      for (const pi of new Set(pis)) {
        if (updatePane(pi)) continue;
        const view = paneViews[pi];
        if (view?.update && paneTypeOf(set, pi, p) !== "wave" && set.panes[pi].length && view.update()) {
          wrap.querySelectorAll(":scope > .fsv-pane")[pi]?.querySelector(":scope > .fsv-pane-bar")?.replaceWith(makeBar(set.panes[pi], pi));
          continue;
        }
        redrawPane(pi);
      }
    }

    /**
     * A pane's header: one slim line with collapse, view menu, trace chips, add
     * box and icon buttons (autoscale, settings, maximize, close). Options live in the pane's
     * settings drawer, closed by default.
*/
    function makeBar(traces: string[], pi: number): HTMLElement {
      const bar = document.createElement("div");
      bar.className = "fsv-pane-bar";
      const ui = paneUiOf(set, pi);
      const chips = document.createElement("div");
      chips.className = "fsv-pane-chips";
      for (const t of traces) {
        const chip = document.createElement("span");
        chip.className = "fsv-chip";
        chip.draggable = true;
        chip.textContent = t;
        chip.title = "Drag to another pane";
        chip.addEventListener("dragstart", (e) => e.dataTransfer?.setData(DRAG_TYPE, JSON.stringify({ t, pi })));
        const x = button("×", `Remove ${t} from this pane`, () => {
          set.panes[pi] = set.panes[pi].filter((v) => v !== t);
          changed([pi]);
        });
        x.setAttribute("aria-label", `Remove ${t}`);
        chip.append(x);
        // Keyboard alternative to dragging: move to the next pane.
        if (set.panes.length > 1) {
          const mv = button("→", `Move ${t} to the next pane`, () => move(t, pi, (pi + 1) % set.panes.length));
          mv.setAttribute("aria-label", `Move ${t} to the next pane`);
          chip.append(mv);
        }
        chips.append(chip);
      }
      const add = document.createElement("input");
      add.className = "fsv-pane-add";
      add.placeholder = "+ trace";
      add.title = "Add a trace, e.g. V(out) or V(out)@2 (one run); Enter adds";
      add.setAttribute("list", list.id);
      add.setAttribute("aria-label", `Add a trace to pane ${pi + 1}`);
      add.addEventListener("keydown", (e) => {
        if (e.key !== "Enter") return;
        e.preventDefault();
        const raw = scope.names().find((n) => n.toLowerCase() === add.value.trim().toLowerCase());
        const t = raw ?? add.value.trim();
        if (!t || !known(t)) {
          add.setCustomValidity("unknown trace or bad expression");
          add.reportValidity();
          return;
        }
        if (!set.panes[pi].includes(t)) set.panes[pi].push(t);
        changed([pi]);
      });
      add.addEventListener("input", () => add.setCustomValidity(""));
      chips.append(add);
      const type = paneTypeOf(set, pi, p);
      const tsel = document.createElement("select");
      tsel.className = "fsv-pane-type";
      for (const t of PANE_TYPES) if (t.ok(p)) tsel.add(new Option(t.label(p), t.id));
      tsel.value = type;
      tsel.title = "What this pane shows";
      tsel.setAttribute("aria-label", `View of pane ${pi + 1}`);
      tsel.addEventListener("change", () => {
        setPaneType(set, pi, tsel.value as PaneType);
        ctx.save();
        redrawPane(pi);
      });
      const fold = iconButton("chevron", ui.collapsed ? `Expand pane ${pi + 1}` : `Collapse pane ${pi + 1} to its header`, () => {
        setPaneUi(set, pi, { ...paneUiOf(set, pi), collapsed: !paneUiOf(set, pi).collapsed });
        ctx.save();
        applyLayout();
      });
      fold.classList.add("fsv-pane-fold");
      fold.setAttribute("aria-expanded", String(!ui.collapsed));
      const tools = document.createElement("div");
      tools.className = "fsv-pane-tools";
      if (type === "wave" && traces.length) {
        tools.append(
          iconButton("fity", "Autoscale this pane's y axes to the visible x range", () => {
            const u = charts[pi];
            if (u) autoscaleY(u);
          }),
        );
      }
      if (traces.length && hasSettings(type)) {
        const gear = iconButton("gear", "Pane settings", () => {
          setPaneUi(set, pi, { ...paneUiOf(set, pi), settings: !paneUiOf(set, pi).settings });
          ctx.save();
          applyLayout();
        });
        gear.classList.add("fsv-pane-gear");
        gear.setAttribute("aria-expanded", String(!!ui.settings));
        tools.append(gear);
      }
      if (set.panes.length > 1) {
        const mx = iconButton("max", `Maximize pane ${pi + 1} (Esc restores)`, () => {
          set.paneMax = paneMaxOf(set) === pi ? undefined : pi;
          ctx.save();
          applyLayout();
        });
        mx.classList.add("fsv-pane-maxbtn");
        tools.append(mx);
      }
      tools.append(
        iconButton("close", `Remove pane ${pi + 1}`, () => {
          removePane(set, pi);
          if (set.panes.length === 0) addPane(set, []);
          rerender();
        }),
      );
      bar.append(fold, tsel, chips, tools);
      return bar;
    }

    /** A pane type with options for the settings drawer (an XY pane keeps its axis menus in view). */
    function hasSettings(type: PaneType): boolean {
      if (type === "xy") return false;
      if (type !== "wave") return true;
      const ac = p.complex && !!p.imag && p.variables[0]?.type === "frequency";
      return ac || (p.variables[0]?.type === "time" && !p.complex);
    }

    /** A waveform pane's options in its drawer: AC display, spectrum at cursor. */
    function waveSettings(drawer: HTMLElement, pi: number): void {
      const ac = p.complex && !!p.imag && p.variables[0]?.type === "frequency";
      const timeReal = p.variables[0]?.type === "time" && !p.complex;
      const row = document.createElement("div");
      row.className = "fsv-view-head";
      if (ac) {
        const sel = document.createElement("select");
        sel.add(new Option("Magnitude (dB)", "db"));
        sel.add(new Option("Phase (°)", "phase"));
        sel.add(new Option("dB + phase", "both"));
        sel.value = paneAcOf(set, pi);
        sel.title = "AC display of this pane: magnitude, phase, or both (phase dashed on the right axis)";
        sel.setAttribute("aria-label", `AC display of pane ${pi + 1}`);
        sel.addEventListener("change", () => {
          const a: PaneAc[] = set.panes.map((_, k) => paneAcOf(set, k));
          a[pi] = sel.value as PaneAc;
          set.paneAc = a;
          rerender();
        });
        const l = document.createElement("label");
        l.className = "field";
        l.append("Show ", sel);
        row.append(l);
      } else if (timeReal) {
        // The short-time spectrum of the window centred on the time cursor, under the waveform
        const at = document.createElement("input");
        at.type = "checkbox";
        at.checked = !!set.paneOpts?.[pi]?.stftAtCursor;
        const atL = document.createElement("label");
        atL.className = "field";
        atL.title = "Show the short-time spectrum of this pane's traces for the window centred on the time cursor (cursor 1 when on, else the mouse); the window is shaded";
        atL.append(at, " Spectrum at cursor");
        at.addEventListener("change", () => {
          setPaneOpts(set, pi, { ...(set.paneOpts?.[pi] ?? {}), stftAtCursor: at.checked });
          ctx.save();
          redrawPane(pi);
        });
        row.append(atL);
      }
      if (row.childElementCount) drawer.append(row);
    }

    /** The shown runs a per-run pane draws (bands, at most 4), for its minimum height. */
    const bandCount = () => Math.max(1, Math.min(4, ctx.labels.length > 1 ? shownRuns(ctx.steps, ctx.labels.length).length : 1));

    /**
     * Collapse, settings drawers, maximize and minimum heights of every pane, in place (no
     * re-render: charts keep their zoom; their resize observers re-fit them).
     */
    function applyLayout(): void {
      const els = [...wrap.querySelectorAll<HTMLElement>(":scope > .fsv-pane")];
      const mx = paneMaxOf(set);
      wrap.classList.toggle("fsv-maxed", mx !== null);
      els.forEach((el, pi) => {
        const ui = paneUiOf(set, pi);
        const type = paneTypeOf(set, pi, p);
        const collapsed = !!ui.collapsed && mx !== pi;
        el.classList.toggle("fsv-pane-collapsed", collapsed);
        el.classList.toggle("fsv-pane-max", mx === pi);
        const drawer = el.querySelector<HTMLElement>(":scope > .fsv-pane-drawer");
        if (drawer) drawer.hidden = !ui.settings || !drawer.childElementCount;
        const gear = el.querySelector<HTMLElement>(":scope > .fsv-pane-bar .fsv-pane-gear");
        if (gear) {
          gear.setAttribute("aria-expanded", String(!!ui.settings));
          gear.classList.toggle("on", !!ui.settings);
        }
        const fold = el.querySelector<HTMLButtonElement>(":scope > .fsv-pane-bar .fsv-pane-fold");
        if (fold) {
          fold.setAttribute("aria-expanded", String(!collapsed));
          fold.title = collapsed ? `Expand pane ${pi + 1}` : `Collapse pane ${pi + 1} to its header`;
          fold.setAttribute("aria-label", fold.title);
        }
        const mb = el.querySelector<HTMLButtonElement>(":scope > .fsv-pane-bar .fsv-pane-maxbtn");
        if (mb) {
          setIcon(mb, mx === pi ? "restore" : "max");
          mb.title = mx === pi ? "Restore all panes (Esc)" : `Maximize pane ${pi + 1} (Esc restores)`;
          mb.setAttribute("aria-label", mb.title);
          mb.setAttribute("aria-pressed", String(mx === pi));
        }
        const min = paneMinHeight(type, { runs: bandCount(), traces: set.panes[pi]?.length ?? 1, atCursor: type === "wave" && !!set.paneOpts?.[pi]?.stftAtCursor, collapsed });
        // an open drawer adds its own height on top of the content minimum
        const dh = drawer && !drawer.hidden && !collapsed ? drawer.getBoundingClientRect().height : 0;
        el.style.setProperty("--pane-min", `${Math.round(min + dh)}px`);
      });
    }

    function pane(traces: string[], pi: number, keep: [number, number] | null): HTMLElement {
      const el = document.createElement("section");
      el.className = "fsv-pane";
      el.setAttribute("aria-label", `Pane ${pi + 1}`);
      const bar = makeBar(traces, pi);
      const type = paneTypeOf(set, pi, p);
      const ac = p.complex && !!p.imag && p.variables[0]?.type === "frequency";
      const mode = paneAcOf(set, pi);
      // the pane's options, closed by default (the gear in the header opens it)
      const drawer = document.createElement("div");
      drawer.className = "fsv-pane-drawer";
      drawer.hidden = true;
      el.append(bar, drawer);
      // one-line status texts: the full text as a tooltip when it does not fit
      el.addEventListener("mouseover", (e) => {
        const t = (e.target as HTMLElement).closest?.<HTMLElement>(".fsv-status > div, .fsv-status, .fsv-edge-notes");
        if (t && t.scrollWidth > t.clientWidth + 1 && !t.title) t.title = t.textContent ?? "";
      });
      el.addEventListener("dragover", (e) => {
        if (e.dataTransfer?.types.includes(DRAG_TYPE)) {
          e.preventDefault();
          el.classList.add("fsv-drop");
        }
      });
      el.addEventListener("dragleave", () => el.classList.remove("fsv-drop"));
      el.addEventListener("drop", (e) => {
        el.classList.remove("fsv-drop");
        const d = e.dataTransfer?.getData(DRAG_TYPE);
        if (!d) return;
        e.preventDefault();
        const { t, pi: from } = JSON.parse(d) as { t: string; pi: number };
        move(t, from, pi);
      });
      if (traces.length === 0) {
        const body = chartBox(el);
        body.textContent = "Empty pane: drop a trace here or type one above.";
        body.classList.add("fsv-empty");
        return el;
      }
      if (type !== "wave") {
        const view = PANE_VIEWS.find((v) => v.id === viewIdOf(type));
        const box = document.createElement("div");
        box.className = "fsv-pane-view";
        el.append(box);
        if (!view) return el;
        const own = paneSettings(set, set.paneOpts?.[pi], pi, type);
        const pctx: ViewerCtx = {
          ...ctx,
          // only an EMC receiver pane reports to the EMC tab (a plain FFT pane would clear it)
          h: type === "emc" ? ctx.h : { ...ctx.h, emc: undefined },
          stft: link,
          edge: edgeLink,
          // the pane's current list: its view's update hook sees chip / add / move changes
          get traces() {
            return set.panes[pi] ?? [];
          },
          settings: own,
          save: () => {
            setPaneOpts(set, pi, pickPaneOpts(own));
            ctx.save();
          },
          visibleX: shownX,
          rerender: () => redrawPane(pi),
        };
        const r = view.render(box, p, pctx);
        // the view's first option row goes into the settings drawer (an XY pane keeps it)
        const vh = hasSettings(type) ? box.querySelector<HTMLElement>(".fsv-view-head") : null;
        if (vh) drawer.append(vh);
        paneViews[pi] = r;
        cleanups[pi].push(r);
        // the view's own range menu changes own.fftRange without a re-render: read it at zoom time
        if (type === "fft" || type === "emc") followers.push({ pi, on: () => own.fftRange === "visible" });
        return el;
      }
      const body = chartBox(el);
      const xu = scope.varUnit(0).unit ?? "";
      const { axes, scales, series, d, inf: inf0 } = waveData(traces, pi);
      let inf = inf0;
      // AC cursor readouts show |H| dB and phase for every trace (from its complex samples)
      const runs = stepRanges(p);
      const complex = (i: number) => {
        const f = inf[i];
        const r = f ? (f.step != null ? runs[f.step] : runs.length === 1 ? runs[0] : null) : null;
        let w = null;
        try {
          w = f && r ? waveOf(scope, f.name) : null;
        } catch {
          w = null;
        }
        return w && w.im && r ? { xs: p.x.subarray(r.start, r.end), re: w.re.subarray(r.start, r.end), im: w.im.subarray(r.start, r.end) } : null;
      };
      const c = mountChart(body, ctx, {
        series,
        scales,
        axes,
        cursor: { sync, drag: { x: true, y: false } },
        hooks: {
          setScale: [onX],
          setSize: [() => placeSpans(), align],
          draw: [align],
        },
      }, d as unknown as uPlot.AlignedData, inf, `panes:${pi}`, xu, ac ? { complex } : {});
      charts[pi] = c.u;
      paneState[pi] = { chart: c, setInf: (next) => (inf = next) };
      if (keep && Number.isFinite(keep[0])) c.u.setScale("x", { min: keep[0], max: keep[1] });
      cleanups[pi].push(c.destroy);
      waveSettings(drawer, pi);
      if (set.paneOpts?.[pi]?.stftAtCursor && p.variables[0]?.type === "time" && !p.complex) cleanups[pi].push(spectrumAt(el, pi));
      return el;
    }

    /** The spectrum at the time cursor under waveform pane pi; returns its cleanup. */
    function spectrumAt(el: HTMLElement, pi: number): () => void {
      const box = document.createElement("div");
      box.className = "fsv-stft-spec";
      const head = document.createElement("div");
      head.className = "fsv-view-head";
      // its options sit in the pane's settings drawer
      (el.querySelector(":scope > .fsv-pane-drawer") ?? box).append(head);
      el.append(box);
      const own = paneSettings(set, set.paneOpts?.[pi], pi, "wave");
      const tc = new TimeCursor(link);
      // one spectrum per shown run (never mixed), rebuilt when the traces or the run picker change
      let specs: CursorSpectrum[] = [];
      let builtKey = "";
      const keyNow = () => `${(set.panes[pi] ?? []).join("\n")}|${[...ctx.steps.hidden].sort((a, b) => a - b).join(",")}`;
      const build = () => {
        for (const s of specs) s.destroy();
        specs = [];
        for (const el of [...box.querySelectorAll(":scope > .fsv-stft-run")]) el.remove();
        builtKey = keyNow();
        const ms = stftModels(ctx, p, set.panes[pi] ?? []);
        if (typeof ms === "string") return;
        for (const m of ms.models) {
          const sub = document.createElement("div");
          sub.className = "fsv-stft-run";
          box.append(sub);
          specs.push(
            cursorSpectrum(sub, ctx, link, tc, () => {
              if (keyNow() !== builtKey) {
                queueMicrotask(build);
                return null;
              }
              const x = shownX() ?? [-Infinity, Infinity];
              const o = stftOpts(own);
              const plan = stftPlanFor(m.x, x[0], x[1], o, 2000);
              // the frequency axis is fixed per run from the plan over the whole run, not the zoom
              const whole = stftPlanFor(m.x, m.x[0], m.x[m.x.length - 1], o, 2000);
              return plan ? { m, plan, o, range: whole ? fRange(whole, o) : null } : null;
            }),
          );
        }
      };
      head.append(
        ...stftFields(own, false, () => {
          setPaneOpts(set, pi, { ...pickPaneOpts(own), stftAtCursor: true });
          ctx.save();
          for (const s of specs) s.refresh();
        }),
      );
      build();
      const onRuns = () => {
        if (keyNow() !== builtKey) build();
      };
      ctx.onRuns.add(onRuns);
      return () => {
        ctx.onRuns.delete(onRuns);
        for (const s of specs) s.destroy();
        tc.destroy();
      };
    }

    rerender();
    // Esc restores a maximized pane (not while a menu or dialog takes it)
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented || paneMaxOf(set) === null || !wrap.isConnected) return;
      if (document.querySelector("details[open], .overlay:not([hidden])")) return;
      set.paneMax = undefined;
      ctx.save();
      applyLayout();
    };
    document.addEventListener("keydown", onKey);
    // the shown runs decide how many bands a spectrogram needs: its minimum height follows
    const onRunsLayout = () => applyLayout();
    ctx.onRuns.add(onRunsLayout);
    // A main-chart selection change: the panes hold their own trace lists, so they
    // stay as they are; only an all-empty layout re-seeds from the main traces (full render).
    const update = (): boolean => {
      const before = JSON.stringify(set.panes);
      ensurePanes(set, scope.traces);
      return JSON.stringify(set.panes) === before;
    };
    return withUpdate(() => {
      clearTimeout(followTimer);
      if (alignRaf) cancelAnimationFrame(alignRaf);
      document.removeEventListener("keydown", onKey);
      ctx.onRuns.delete(onRunsLayout);
      for (const cs of cleanups) for (const c of cs) c();
    }, update);
  },
};
