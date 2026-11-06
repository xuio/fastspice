// "Edge ringing" pane. Finds the switching edges of a trigger trace (edge.ts),
// fits the ringing after each edge on the pane's traces and shows: a summary per run and
// direction (ring f, ζ, Q, rise time, overshoot, knee frequencies), the trigger trace with the
// edges (x zoom joined to the waveform panes), the gated waveforms of the edges aligned at the
// edge with the fitted damped sines dashed, the gated spectra (per edge, power average, max hold;
// peaks marked) and a sortable table, one row per edge. Edges are marked on the waveform panes
// (panes.ts EdgeLink); prev / next / a table row move the time cursor, double-click or "Zoom to
// edge" zooms the waveform panes to the edge. Each run is analysed in a worker (edge.worker.ts).
import type { RawPlot } from "fastspice";
import uPlot from "uplot";
import { eng, stepRanges, ticks, traceColor } from "./chart";
import { runShown } from "./at";
import { spiceNum } from "./command";
import { analyseRun, combineSpectra, dbuOfPeak, EDGE_HYSTS, edgeOpts, evalFit, peaks, sampleEven, summarize, type EdgeOpts, type EdgeRow, type RunAnalysis } from "./edge";
import { TimeCursor } from "./stftview";
import { chartBox, mountChart, noData, rerenderOnRuns, type MountedChart, type View, viewTraces } from "./views";
import type { ViewerCtx } from "./index";
import type { EdgeJob } from "./edge.worker";

/** What panes.ts gives an edge pane besides the StftLink (x zoom join, cursor). */
export interface EdgeLink {
  /** Mark edges at times ts on the waveform panes for `owner` (null: remove); `cur` is highlighted. */
  marks(owner: object, ts: number[] | null, cur?: number | null): void;
  /** Zoom the waveform panes (and every joined chart) to [a, b]. */
  zoom(a: number, b: number): void;
}

// ---------------------------------------------------------------- worker

type Pending = { ok: (r: RunAnalysis) => void; fail: (e: Error) => void };
let worker: { w: Worker; id: number; pending: Map<number, Pending> } | null = null;
let workerFailed = false;

function getWorker(): typeof worker {
  if (worker || workerFailed || typeof Worker === "undefined") return worker;
  try {
    const w = new Worker(new URL("./edge.worker.ts", import.meta.url), { type: "module" });
    const pending = new Map<number, Pending>();
    w.onmessage = (e: MessageEvent<{ id: number; res?: RunAnalysis; error?: string }>) => {
      const q = pending.get(e.data.id);
      pending.delete(e.data.id);
      if (q) e.data.res ? q.ok(e.data.res) : q.fail(new Error(e.data.error ?? "edge worker failed"));
    };
    worker = { w, id: 0, pending };
  } catch {
    workerFailed = true;
  }
  return worker;
}

async function analyse(x: Float64Array, trig: Float64Array, ys: Float64Array[], o: EdgeOpts): Promise<RunAnalysis> {
  const w = getWorker();
  if (!w) return analyseRun(x, trig, ys, o);
  const job: EdgeJob = { id: ++w.id, x: x.slice(), trig: trig.slice(), ys: ys.map((y) => y.slice()), opts: o };
  return new Promise<RunAnalysis>((ok, fail) => {
    w.pending.set(job.id, { ok, fail });
    w.w.postMessage(job, [job.x.buffer, job.trig.buffer, ...job.ys.map((y) => y.buffer)]);
  }).catch(() => analyseRun(x, trig, ys, o));
}

// ---------------------------------------------------------------- model

interface RunModel {
  si: number;
  label: string;
  x: Float64Array;
  trig: Float64Array;
  /** Analysed traces of this run (indices into EdgeModel.traces). */
  tis: number[];
  ys: Float64Array[];
  res?: RunAnalysis;
}

interface EdgeModel {
  trig: string;
  trigUnit: string;
  traces: { name: string; unit: string }[];
  runs: RunModel[];
  notes: string[];
}

/** The pane's traces over every shown run (the FFT view's rule) and the trigger trace. */
function edgeModel(ctx: ViewerCtx, p: RawPlot, names: readonly string[], o: EdgeOpts): EdgeModel | string {
  if (!names.length) return "Pick traces to analyse.";
  const scope = ctx.h.scope;
  const data = (t: string) => {
    try {
      return scope.traceData(t);
    } catch {
      return null;
    }
  };
  const notes: string[] = [];
  let trig = o.trig && data(o.trig) ? o.trig : names[0];
  if (o.trig && trig !== o.trig) notes.push(`Trigger ${o.trig} not found: using ${trig}.`);
  const td = data(trig);
  if (!td) return `${trig}: no data.`;
  const runs = stepRanges(p);
  const shownRun = (t: string, si: number) => runs.length === 1 || (runShown(t, si) && !ctx.steps.hidden.has(si));
  const traces = names.map((n) => ({ name: n, unit: data(n)?.unit ?? "" }));
  const out: RunModel[] = [];
  runs.forEach((r, si) => {
    if (r.end - r.start < 8 || !shownRun(trig, si)) return;
    const tis: number[] = [];
    const ys: Float64Array[] = [];
    traces.forEach((t, ti) => {
      if (!shownRun(t.name, si)) return;
      const d = data(t.name);
      if (!d) return;
      tis.push(ti);
      ys.push(d.y.subarray(r.start, r.end));
    });
    if (!tis.length) return;
    const label = runs.length > 1 ? ctx.labels[si]?.replace(/^#\d+ /, "") || `#${si + 1}` : "";
    out.push({ si, label, x: p.x.subarray(r.start, r.end), trig: td.y.subarray(r.start, r.end), tis, ys });
  });
  if (!out.length) return "No run shown.";
  return { trig, trigUnit: td.unit ?? "", traces, runs: out, notes };
}

// ---------------------------------------------------------------- fields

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

/** A SPICE-number input; "auto" / empty = null (when `auto`), invalid text is marked and not stored. */
function numField(value: number | null, auto: boolean, neg: boolean, store: (v: number | null) => void): HTMLInputElement {
  const i = document.createElement("input");
  i.type = "text";
  i.size = 6;
  i.className = "fsv-stft-num";
  i.placeholder = auto ? "auto" : "0";
  i.value = value != null && (auto || value !== 0) ? eng(value) : "";
  i.addEventListener("change", () => {
    const t = i.value.trim().toLowerCase().replace(/\s+/g, "");
    const v = t === "" || t === "auto" ? (auto ? null : 0) : spiceNum(t);
    const ok = (v === null && auto) || (v !== null && Number.isFinite(v) && (neg || v >= 0));
    i.setAttribute("aria-invalid", String(!ok));
    if (ok) store(v);
  });
  return i;
}

// ---------------------------------------------------------------- formatting

const fmt = (v: number, unit = "", d = 3) => (Number.isFinite(v) ? eng(v, unit, d) : "–");
const pct = (v: number) => (Number.isFinite(v) ? `${v.toFixed(1)} %` : "–");
const num = (v: number, d = 3) => (Number.isFinite(v) ? String(Number(v.toPrecision(d))) : "–");
const dbuLabel = (unit: string) => (unit === "V" ? "dBµV" : unit === "A" ? "dBµA" : `dBµ(${unit || "?"})`);
const dirWord = (d: 1 | -1, cap = false) => (d > 0 ? (cap ? "Rising" : "rising") : cap ? "Falling" : "falling");

/** A row of the edge table: run + edge + the fit of the shown trace. */
interface Row {
  run: RunModel;
  r: EdgeRow;
  /** Index into r.fits for the shown trace (-1 = not in this run). */
  fi: number;
}

const COLS: { key: string; label: string; title: string; val: (w: Row) => number; text: (w: Row, unit: string, tu: string) => string }[] = [
  { key: "t", label: "Time", title: "Threshold crossing of the trigger trace", val: (w) => w.r.t, text: (w) => fmt(w.r.t, "s", 6) },
  { key: "dir", label: "Edge", title: "Direction", val: (w) => w.r.dir, text: (w) => (w.r.dir > 0 ? "↑ rise" : "↓ fall") },
  { key: "tdir", label: "Trace", title: "Direction and delay of the shown trace's own edge (its threshold crossing) after the trigger edge", val: (w) => meas(w)?.t ?? NaN, text: (w) => (meas(w) ? `${meas(w)!.dir > 0 ? "↑" : "↓"} ${fmt(meas(w)!.t - w.r.t, "s", 3)}` : "–") },
  { key: "rise", label: "10-90 %", title: "Rise / fall time of the shown trace's edge: 10-90 % of its local swing (pre-edge level to the settled level after the ring)", val: (w) => meas(w)?.rise ?? NaN, text: (w) => fmt(meas(w)?.rise ?? NaN, "s") },
  { key: "slew", label: "Peak slope", title: "Peak dV/dt (or dI/dt) of the shown trace inside its transition", val: (w) => meas(w)?.slew ?? NaN, text: (w, u) => fmt(meas(w)?.slew ?? NaN, `${u}/s`) },
  { key: "over", label: "Overshoot", title: "Overshoot of the shown trace past its settled level in the gate, % of the local swing", val: (w) => meas(w)?.over ?? NaN, text: (w) => pct(meas(w)?.over ?? NaN) },
  { key: "f", label: "f ring", title: "Frequency of the strongest fitted mode", val: (w) => mode(w)?.f ?? NaN, text: (w) => fmt(mode(w)?.f ?? NaN, "Hz") },
  { key: "zeta", label: "ζ", title: "Damping ratio of the strongest mode", val: (w) => mode(w)?.zeta ?? NaN, text: (w) => num(mode(w)?.zeta ?? NaN, 2) },
  { key: "q", label: "Q", title: "Quality factor 1/(2ζ)", val: (w) => mode(w)?.q ?? NaN, text: (w) => num(mode(w)?.q ?? NaN, 3) },
  { key: "tau", label: "τ", title: "Decay time constant of the strongest mode", val: (w) => mode(w)?.tau ?? NaN, text: (w) => fmt(mode(w)?.tau ?? NaN, "s") },
  { key: "amp", label: "Ring amp.", title: "Amplitude (peak) of the strongest mode at the gate start", val: (w) => mode(w)?.amp ?? NaN, text: (w, u) => fmt(mode(w)?.amp ?? NaN, u) },
  { key: "dbu", label: "Level", title: "Level of a sine with the ring amplitude (RMS re 1 µV / 1 µA)", val: (w) => mode(w)?.amp ?? NaN, text: (w) => (mode(w) ? `${dbuOfPeak(mode(w)!.amp).toFixed(1)}` : "–") },
  { key: "modes", label: "Modes", title: "Fitted modes kept (ζ ≤ 0.5, ≥ 1 % of the energy): f / ζ", val: (w) => fitOf(w)?.modes.length ?? 0, text: (w) => fitOf(w)?.modes.slice(1).map((m) => `${fmt(m.f, "Hz")}/${num(m.zeta, 2)}`).join(" ") || "" },
];

const fitOf = (w: Row) => (w.fi >= 0 ? w.r.fits[w.fi]?.fit : undefined);
const meas = (w: Row) => (w.fi >= 0 ? w.r.fits[w.fi]?.m : undefined);
const mode = (w: Row) => fitOf(w)?.modes[0];

// ---------------------------------------------------------------- view

const NOTE =
  "Edges: crossings of the trigger threshold with hysteresis (auto = 50 % between the 5th and 95th percentile levels, time weighted) that pass the hysteresis band within the max transition time (auto = 1/20 of the median spacing of the threshold crossings), so slow ringing through the threshold is not an edge. Each shown trace is measured on its own edge near the trigger edge (its crossing of its own 50 % level within a quarter of the edge spacing): the transition is the monotonic segment around the crossing (slope above 5 % of its peak), the 10-90 % levels are local (median of a short pre-edge window, and the settled level: median of the late part of the gate; the histogram base / top when a window is too short). Gate: from the first ring peak (or the delay) until the ringing envelope falls 40 dB (or the next edge, at most half a switching period). Fit: matrix pencil on the gate resampled to even steps (linear interpolation), 2·modes+1 poles, offset + ramp removed; modes with ζ > 0.5 or < 1 % of the gated energy are dropped. Spectra: Blackman-Harris 4-term over the gate, zero-padded 4×, sine level as RMS (dBµV). Knee frequencies: 1/(π t_r) and 1/(π t_on) of the trapezoid. Approximation for comparing edges and runs, not a receiver measurement.";

export const EDGE_VIEW: View = {
  id: "edge",
  label: "Edge ringing",
  available: (p: RawPlot) => p.variables[0]?.type === "time" && !p.complex,
  render(host, p, ctx) {
    const set = ctx.settings;
    const names = viewTraces(ctx);
    const o = edgeOpts(set.edge);
    const store = (patch: Partial<EdgeOpts>) => {
      set.edge = { ...(set.edge ?? {}), ...patch };
      ctx.save();
      ctx.rerender();
    };
    const root = document.createElement("div");
    root.className = "fsv-edge";
    host.append(root);
    const head = document.createElement("div");
    head.className = "fsv-view-head";
    root.append(head);
    const trigSel = select([["", `First trace (${names[0] ?? "–"})`], ...ctx.h.scope.names().map((n): [string, string] => [n, n])], o.trig ?? "");
    trigSel.addEventListener("change", () => store({ trig: trigSel.value || undefined }));
    const dirSel = select([["both", "Both"], ["rise", "Rising"], ["fall", "Falling"]], o.dir);
    dirSel.addEventListener("change", () => store({ dir: dirSel.value as EdgeOpts["dir"] }));
    const hystSel = select(EDGE_HYSTS.map((v) => [String(v), `${v * 100} %`]), String(o.hyst));
    if (!(EDGE_HYSTS as readonly number[]).includes(o.hyst)) hystSel.add(new Option(`${o.hyst * 100} %`, String(o.hyst)), 0);
    hystSel.value = String(o.hyst);
    hystSel.addEventListener("change", () => store({ hyst: Number(hystSel.value) }));
    const modeSel = select(["1", "2", "3", "4"].map((v) => [v, v]), String(o.modes));
    modeSel.addEventListener("change", () => store({ modes: Number(modeSel.value) }));
    head.append(
      field("Trigger", trigSel, "Trace whose threshold crossings are the edges (default: the pane's first trace)"),
      field("Edges", dirSel, "Edge direction to analyse"),
      field("Threshold", numField(o.thr, true, true, (v) => store({ thr: v })), "Level (auto = 50 % between the 5th and 95th percentile levels)"),
      field("Hyst.", hystSel, "Hysteresis, % of the 5 %-95 % level span: noise or ringing smaller than this gives no extra edge"),
      field("Min spacing", numField(o.spacing, false, false, (v) => store({ spacing: v ?? 0 })), "An edge closer than this to the previous one is ignored"),
      field("Max trans.", numField(o.maxTrans, true, false, (v) => store({ maxTrans: v })), "An edge must pass the hysteresis band within this time (auto = 1/20 of the median spacing of the threshold crossings; 0 = keep every crossing): slow ringing through the threshold is not an edge"),
      field("Delay", numField(o.delay, true, true, (v) => store({ delay: v })), "Gate start after the trace's edge crossing (auto = its first ring peak)"),
      field("Length", numField(o.len, true, false, (v) => store({ len: v })), "Gate length (auto = until the ringing envelope falls 40 dB, or the next edge)"),
      field("Modes", modeSel, "Damped sines fitted per gate"),
    );
    const got = edgeModel(ctx, p, names, o);
    // the run picker changes which runs are measured: re-render (was stale until another change)
    const offRuns = rerenderOnRuns(ctx);
    if (typeof got === "string") {
      noData(root, got);
      return offRuns;
    }
    const model: EdgeModel = got;
    // view state (not stored): shown trace, overlay set, current row, table sort
    let ti = 0;
    let overlay: "all" | "cur" = "all";
    let cur: Row | null = null;
    let sortKey = "t";
    let sortUp = true;
    const tc = ctx.stft ? new TimeCursor(ctx.stft) : null;
    const owner = {};
    const nav = document.createElement("div");
    nav.className = "fsv-view-head";
    root.append(nav);
    const status = document.createElement("div");
    status.className = "fsv-edge-notes";
    status.textContent = "Analysing edges …";
    root.append(status);
    const body = document.createElement("div");
    body.className = "fsv-edge-body";
    root.append(body);
    const charts: MountedChart[] = [];
    const leaves: (() => void)[] = [];
    let gone = false;
    const cleanup = () => {
      gone = true;
      for (const c of charts) c.destroy();
      for (const l of leaves) l();
      charts.length = 0;
      ctx.edge?.marks(owner, null);
      tc?.destroy();
      offRuns();
    };
    const t0 = performance.now();
    let lastMs = 0;
    void Promise.all(model.runs.map(async (run) => (run.res = await analyse(run.x, run.trig, run.ys, o)))).then(() => {
      if (gone) return;
      lastMs = performance.now() - t0;
      draw(lastMs);
    });

    function rowsOf(): Row[] {
      const out: Row[] = [];
      for (const run of model.runs) {
        const fi = run.tis.indexOf(ti);
        for (const r of run.res?.rows ?? []) out.push({ run, r, fi });
      }
      return out;
    }

    function draw(ms: number): void {
      const mdl = model;
      for (const c of charts) c.destroy();
      for (const l of leaves) l();
      charts.length = 0;
      leaves.length = 0;
      body.replaceChildren();
      const rows = rowsOf();
      const multi = mdl.runs.length > 1;
      const tr = mdl.traces[ti];
      const nEdges = rows.length;
      const notes = [...mdl.notes];
      for (const run of mdl.runs) for (const n of run.res?.notes ?? []) notes.push(multi ? `${run.label}: ${n}` : n);
      const thr = mdl.runs[0].res;
      if (thr) notes.unshift(`Trigger ${mdl.trig}: threshold ${fmt(thr.thr, mdl.trigUnit, 4)}, hysteresis ${fmt(thr.hyst, mdl.trigUnit, 3)}, base / top ${fmt(thr.base, mdl.trigUnit, 4)} / ${fmt(thr.top, mdl.trigUnit, 4)}${multi ? " (first run)" : ""}; ${nEdges} edges analysed in ${ms.toFixed(0)} ms.`);
      status.textContent = notes.join(" ");
      status.title = NOTE;
      if (!cur || !rows.some((w) => w.r === cur!.r)) cur = rows[0] ?? null;
      if (cur) cur = rows.find((w) => w.r === cur!.r) ?? null;
      // navigation and view choices
      const trSel = select(mdl.traces.map((t, i): [string, string] => [String(i), t.name]), String(ti));
      trSel.addEventListener("change", () => ((ti = Number(trSel.value)), draw(ms)));
      const ovSel = select([["all", "All edges"], ["cur", "Current edge"]], overlay);
      ovSel.addEventListener("change", () => ((overlay = ovSel.value as "all" | "cur"), draw(ms)));
      const step = (d: 1 | -1) => {
        if (!cur) return;
        const same = rows.filter((w) => w.run === cur!.run).sort((a, b) => a.r.t - b.r.t);
        const k = same.findIndex((w) => w.r === cur!.r);
        const nx = same[k + d];
        if (nx) pick(nx, false);
      };
      const btn = (text: string, title: string, fn: () => void) => {
        const b = document.createElement("button");
        b.type = "button";
        b.textContent = text;
        b.title = title;
        b.addEventListener("click", fn);
        return b;
      };
      nav.replaceChildren(
        field("Trace", trSel, "Trace whose ringing the table, overlay and spectrum show"),
        btn("◀ Prev edge", "Move the time cursor to the previous edge of this run", () => step(-1)),
        btn("Next edge ▶", "Move the time cursor to the next edge of this run", () => step(1)),
        btn("Zoom to edge", "Zoom the waveform panes to the current edge (± a few ring periods); double-click a table row does the same", () => cur && zoomTo(cur)),
        field("Overlay", ovSel, "Gated waveforms to overlay: every analysed edge (first 40 per run) or the current one"),
      );
      if (!rows.length) return;
      // summary per run and direction
      body.append(summaryTable(mdl, tr));
      const charts2 = document.createElement("div");
      charts2.className = "fsv-edge-charts";
      body.append(timeline(mdl), charts2);
      const ov = document.createElement("div");
      ov.className = "fsv-edge-chart";
      const sp = document.createElement("div");
      sp.className = "fsv-edge-chart";
      charts2.append(ov, sp);
      overlayChart(ov, rows, tr);
      spectrumChart(sp, mdl, tr);
      body.append(table(rows, tr, mdl));
      marks();
    }

    function marks(): void {
      const run = cur?.run ?? model.runs[0];
      const ts = run?.res?.rows.map((r) => r.t) ?? [];
      ctx.edge?.marks(owner, ts, cur?.r.t ?? null);
      for (const c of charts) c.u.redraw(false, false);
    }

    function pick(w: Row, zoom: boolean): void {
      cur = w;
      tc?.pin(w.r.t);
      if (zoom) zoomTo(w);
      marks();
      for (const tr of Array.from(body.querySelectorAll("tr.fsv-edge-cur"))) tr.classList.remove("fsv-edge-cur");
      body.querySelector(`tr[data-k="${w.run.si}:${w.r.k}"]`)?.classList.add("fsv-edge-cur");
      if (overlay === "cur") draw(lastMs);
    }

    function zoomTo(w: Row): void {
      const f = mode(w)?.f;
      const per = f && f > 0 ? 1 / f : NaN;
      const m = meas(w);
      const span = Number.isFinite(per) ? per : m ? Math.max(20 * (m.rise || 0), m.g1 - m.g0, 1e-12) : 1e-9;
      const a = Math.min(m && Number.isFinite(m.tA) ? m.tA : w.r.t, w.r.t) - 2 * span;
      const b = Math.max(m?.g0 ?? w.r.t, w.r.t) + 6 * span;
      ctx.edge?.zoom(a, b);
    }

    function summaryTable(mdl: EdgeModel, tr: { name: string; unit: string }): HTMLElement {
      const box = document.createElement("div");
      box.className = "fsv-edge-sum";
      const t = document.createElement("table");
      t.className = "fsv-mtable";
      const multi = mdl.runs.length > 1;
      const hd = ["Run", "Edges", "n", `f ring (${tr.name})`, "ζ", "Q", "Ring amp.", dbuLabel(tr.unit), "10-90 %", "Overshoot", "Peak slope", "Knee 1/(π t_r)", "Knee 1/(π t_on)"];
      const thead = t.createTHead().insertRow();
      for (const h of multi ? hd : hd.slice(1)) {
        const th = document.createElement("th");
        th.textContent = h;
        thead.append(th);
      }
      const tb = t.createTBody();
      const lines: string[] = [];
      for (const run of mdl.runs) {
        const fi = run.tis.indexOf(ti);
        if (!run.res || fi < 0) continue;
        for (const s of summarize(run.res.rows, fi)) {
          const tr2 = tb.insertRow();
          const cells = [run.label, dirWord(s.dir, true), String(s.count), fmt(s.f, "Hz"), num(s.zeta, 2), num(s.q, 3), fmt(s.amp, tr.unit), Number.isFinite(s.amp) ? dbuOfPeak(s.amp).toFixed(1) : "–", fmt(s.rise, "s"), pct(s.over), fmt(s.slew, `${tr.unit}/s`), fmt(s.kneeR, "Hz"), fmt(s.kneeOn, "Hz")];
          for (const c of multi ? cells : cells.slice(1)) tr2.insertCell().textContent = c;
          if (lines.length < 4)
            lines.push(`${multi ? `${run.label}: ` : ""}${dirWord(s.dir, true)} edges: ring ${fmt(s.f, "Hz")} (ζ ${num(s.zeta, 2)}, Q ${num(s.q, 3)}), rise ${fmt(s.rise, "s")}, overshoot ${pct(s.over)}, knee ${fmt(s.kneeR, "Hz")} / ${fmt(s.kneeOn, "Hz")}`);
        }
      }
      const line = document.createElement("div");
      line.className = "fsv-edge-line";
      line.textContent = lines.join(" · ") + (lines.length ? "." : "");
      line.title = "Medians over the analysed edges of the strongest fitted mode and of the edge measurements";
      box.append(line, t);
      return box;
    }

    function timeline(mdl: EdgeModel): HTMLElement {
      const box = document.createElement("div");
      box.className = "fsv-edge-time";
      const run = cur?.run ?? mdl.runs[0];
      const c = mountChart(
        chartBox(box),
        ctx,
        {
          series: [{ label: "time" }, { label: `${mdl.trig}${mdl.runs.length > 1 ? ` (${run.label})` : ""}`, stroke: traceColor(ctx.h.scope, mdl.trig, mdl.runs.length > 1 ? run.si : null), width: 1, points: { show: false } }],
          scales: { x: { time: false }, y: {} },
          axes: [{ values: ticks("s") }, { values: ticks(mdl.trigUnit), size: 60 }],
          cursor: ctx.stft ? { sync: ctx.stft.sync, drag: { x: true, y: false } } : { drag: { x: true, y: false } },
          legend: { show: false },
          hooks: {
            draw: [
              (u: uPlot) => {
                const g = u.ctx;
                const rs = run.res?.rows ?? [];
                g.save();
                for (const r of rs) {
                  const x = u.valToPos(r.t, "x", true);
                  if (!(x >= u.bbox.left && x <= u.bbox.left + u.bbox.width)) continue;
                  const on = cur?.r === r;
                  g.strokeStyle = on ? "#d62728" : r.dir > 0 ? "rgba(31,95,191,0.55)" : "rgba(160,90,0,0.55)";
                  g.lineWidth = on ? 2 : 1;
                  g.beginPath();
                  g.moveTo(x, u.bbox.top);
                  g.lineTo(x, u.bbox.top + u.bbox.height);
                  g.stroke();
                }
                g.restore();
              },
            ],
          },
        },
        [run.x, run.trig] as unknown as uPlot.AlignedData,
        undefined,
        `${set.view}:edgetime`,
      );
      charts.push(c);
      if (ctx.stft) leaves.push(ctx.stft.join(c.u));
      // a click picks the nearest edge
      c.u.over.addEventListener("click", (e) => {
        const t = c.u.posToVal(e.offsetX, "x");
        const rows = rowsOf().filter((w) => w.run === run);
        let best: Row | null = null;
        for (const w of rows) if (!best || Math.abs(w.r.t - t) < Math.abs(best.r.t - t)) best = w;
        if (best) pick(best, false);
      });
      return box;
    }

    function overlayChart(host: HTMLElement, rows: Row[], tr: { name: string; unit: string }): void {
      const multi = model.runs.length > 1;
      const show: Row[] = overlay === "cur" ? (cur ? [cur] : []) : [];
      if (overlay === "all") {
        const per = new Map<RunModel, number>();
        for (const w of rows) {
          const n = per.get(w.run) ?? 0;
          if (n < 40 && meas(w)) show.push(w);
          per.set(w.run, n + 1);
        }
      }
      if (!show.length) return;
      // aligned at each trace edge's own crossing
      const tE = (w: Row) => meas(w)!.t;
      const pre = Math.max(...show.map((w) => tE(w) - (Number.isFinite(meas(w)!.tA) ? Math.min(meas(w)!.tA, meas(w)!.s0) : meas(w)!.s0))) * 1.5 || 1e-9;
      const post = Math.max(...show.map((w) => meas(w)!.g1 - tE(w)));
      const N = 600;
      const xs = new Float64Array(N);
      for (let k = 0; k < N; k++) xs[k] = -pre + ((pre + post) * k) / (N - 1);
      const data: ArrayLike<number | null>[] = [xs];
      const series: uPlot.Series[] = [{ label: "t − t_edge" }];
      const fits = show.length <= 12 || overlay === "cur";
      for (const w of show) {
        const y = w.run.ys[w.fi];
        const v = sampleEven(w.run.x, y, tE(w) - pre, (pre + post) / (N - 1), N);
        const on = cur?.r === w.r;
        const col = traceColor(ctx.h.scope, tr.name, multi ? w.run.si : null);
        data.push(v);
        series.push({ label: `${multi ? `${w.run.label} ` : ""}${fmt(w.r.t, "s", 5)}`, stroke: col, width: on ? 2 : 1, alpha: on || show.length === 1 ? 1 : 0.45, points: { show: false } } as uPlot.Series);
        const fit = fitOf(w);
        if (fits && fit) {
          const m = meas(w)!;
          const off = m.g0 - tE(w);
          const fv = new Array<number | null>(N);
          for (let k = 0; k < N; k++) fv[k] = xs[k] >= off && xs[k] <= m.g1 - tE(w) ? evalFit(fit, xs[k] - off) : null;
          data.push(fv);
          series.push({ label: `fit ${fmt(w.r.t, "s", 5)}`, stroke: on ? "#d62728" : col, dash: [5, 3], width: 1.25, points: { show: false } });
        }
      }
      const c = mountChart(
        chartBox(host),
        ctx,
        { series, scales: { x: { time: false }, y: {} }, axes: [{ values: ticks("s"), label: "time from edge" }, { values: ticks(tr.unit), size: 60, label: tr.name }], legend: { show: show.length <= 6 }, cursor: { drag: { x: true, y: false } } },
        data as unknown as uPlot.AlignedData,
        undefined,
        `${set.view}:edgeov`,
      );
      charts.push(c);
    }

    function spectrumChart(host: HTMLElement, mdl: EdgeModel, tr: { name: string; unit: string }): void {
      const multi = mdl.runs.length > 1;
      // one common f grid: the first run's (runs of one deck share their gate lengths roughly)
      const f = mdl.runs.find((r) => r.res && r.res.f.length)?.res?.f;
      if (!f) return;
      const db = (a: number) => (a > 0 ? dbuOfPeak(a) : null);
      const data: ArrayLike<number | null>[] = [f];
      const series: uPlot.Series[] = [{ label: "f" }];
      const peakSets: { f: number; v: number; col: string }[] = [];
      for (const run of mdl.runs) {
        const fi = run.tis.indexOf(ti);
        const res = run.res;
        if (!res || fi < 0 || res.f.length !== f.length) continue;
        const col = traceColor(ctx.h.scope, tr.name, multi ? run.si : null);
        const rs = mdl.runs.length === 1 ? res.rows.filter((r) => cur == null || r.dir === cur.r.dir || o.dir !== "both") : res.rows;
        if (!multi)
          for (const r of rs.slice(0, 40)) {
            const s = r.fits[fi]?.spec;
            if (!s) continue;
            data.push(Array.from(s, db));
            series.push({ label: `edge ${fmt(r.t, "s", 5)}`, stroke: col, width: 0.75, alpha: 0.25, points: { show: false } } as uPlot.Series);
          }
        const cmb = combineSpectra(rs, fi, f.length);
        const avg = Array.from(cmb.avg, db);
        data.push(avg);
        series.push({ label: `${multi ? `${run.label} ` : ""}power average (${cmb.n})`, stroke: col, width: 2.25, points: { show: false } });
        data.push(Array.from(cmb.max, db));
        series.push({ label: `${multi ? `${run.label} ` : ""}max hold`, stroke: col, width: 1.5, dash: [6, 3], points: { show: false } });
        for (const i of peaks(cmb.avg, multi ? 2 : 4)) peakSets.push({ f: f[i], v: avg[i] ?? 0, col });
      }
      const c = mountChart(
        chartBox(host),
        ctx,
        {
          series,
          scales: { x: { time: false, distr: 3 }, y: {} },
          axes: [{ values: ticks("Hz"), label: "frequency" }, { values: (_u, t) => t.map((v) => `${v}`), size: 50, label: dbuLabel(tr.unit) }],
          legend: { show: multi || series.length <= 4 },
          cursor: { drag: { x: true, y: false } },
          hooks: {
            draw: [
              (u: uPlot) => {
                const g = u.ctx;
                g.save();
                g.font = `${11 * devicePixelRatio}px sans-serif`;
                for (const pk of peakSets) {
                  const x = u.valToPos(pk.f, "x", true);
                  const y = u.valToPos(pk.v, "y", true);
                  if (!Number.isFinite(x) || !Number.isFinite(y)) continue;
                  g.fillStyle = pk.col;
                  g.beginPath();
                  g.arc(x, y, 3 * devicePixelRatio, 0, 2 * Math.PI);
                  g.fill();
                  g.fillText(eng(pk.f, "Hz", 3), x + 5 * devicePixelRatio, y - 5 * devicePixelRatio);
                }
                g.restore();
              },
            ],
          },
        },
        data as unknown as uPlot.AlignedData,
        undefined,
        `${set.view}:edgesp`,
      );
      charts.push(c);
    }

    function table(rows: Row[], tr: { name: string; unit: string }, mdl: EdgeModel): HTMLElement {
      const box = document.createElement("div");
      box.className = "fsv-edge-table";
      const t = document.createElement("table");
      t.className = "fsv-mtable";
      const multi = mdl.runs.length > 1;
      const cols = multi ? [{ key: "run", label: "Run", title: "The .step run", val: (w: Row) => w.run.si, text: (w: Row) => w.run.label }, ...COLS] : COLS;
      const h = t.createTHead().insertRow();
      for (const c of cols) {
        const th = document.createElement("th");
        th.textContent = c.label + (sortKey === c.key ? (sortUp ? " ▲" : " ▼") : "");
        th.title = `${c.title} (click to sort)`;
        th.style.cursor = "pointer";
        th.addEventListener("click", () => {
          if (sortKey === c.key) sortUp = !sortUp;
          else (sortKey = c.key), (sortUp = true);
          box.replaceWith(table(rows, tr, mdl));
        });
        h.append(th);
      }
      const col = cols.find((c) => c.key === sortKey) ?? cols[0];
      const sorted = [...rows].sort((a, b) => {
        const va = col.val(a);
        const vb = col.val(b);
        const d = Number.isFinite(va) && Number.isFinite(vb) ? va - vb : Number.isFinite(va) ? -1 : Number.isFinite(vb) ? 1 : 0;
        return (sortUp ? d : -d) || a.r.t - b.r.t;
      });
      const tb = t.createTBody();
      for (const w of sorted) {
        const r = tb.insertRow();
        r.dataset.k = `${w.run.si}:${w.r.k}`;
        if (cur?.r === w.r) r.classList.add("fsv-edge-cur");
        for (const c of cols) r.insertCell().textContent = c.text(w, tr.unit, mdl.trigUnit);
        r.addEventListener("click", () => pick(w, false));
        r.addEventListener("dblclick", () => pick(w, true));
      }
      box.append(t);
      return box;
    }

    return Object.assign(cleanup, { update: () => false });
  },
};
