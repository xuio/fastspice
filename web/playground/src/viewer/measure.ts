// Measurement panel: one row per plotted signal (min, max, average, RMS, pk-pk,
// frequency) over all data or the visible x range, for every chart on screen.
// below it the command window's measurements (rms / avg / min / max / pp / integ, four
// with THD), one row per shown .step run, recomputed for every new result.
import { isHb } from "../hb";
import type uPlot from "uplot";
import { eng, seriesInfo, stepRanges, visibleX, waveOf } from "./chart";
import { acMetrics } from "./acmetrics";
import { unwrappedPhase } from "./math";
import { fourier, measure, parseCommand } from "./command";
import type { ViewerCtx } from "./index";
import { stats } from "./math";

/** Rows per command result (a Monte Carlo deck can have hundreds of runs). */
const MAX_RUN_ROWS = 64;

interface CmdRow {
  run: string;
  text: string;
  /** Harmonics table of a four result. */
  detail?: string;
}

export interface MeasurePanel {
  el: HTMLElement;
  toggle(): void;
  /** Schedule a refresh (coalesced to one per frame). */
  update(): void;
  /** Per-chart attacher: refresh when the chart's x range changes. */
  attach(u: uPlot): () => void;
}

export function createMeasurePanel(ctx: ViewerCtx, settings: { measureOpen: boolean; measureRange: "all" | "visible"; cmds?: string[] }): MeasurePanel {
  const scope = ctx.h.scope;
  const el = document.createElement("div");
  el.className = "fsv-measure";
  el.setAttribute("role", "region");
  el.setAttribute("aria-label", "Measurements");
  const title = document.createElement("span");
  title.className = "fsv-strip-title";
  title.textContent = "Measurements";
  const range = document.createElement("select");
  range.add(new Option("Visible x range", "visible"));
  range.add(new Option("All data", "all"));
  range.value = settings.measureRange;
  range.setAttribute("aria-label", "Measurement range");
  range.addEventListener("change", () => {
    settings.measureRange = range.value === "all" ? "all" : "visible";
    ctx.save();
    update();
  });
  const table = document.createElement("table");
  table.className = "fsv-mtable";
  const cmdTable = document.createElement("table");
  cmdTable.className = "fsv-mtable fsv-cmdres";
  const acTable = document.createElement("table");
  acTable.className = "fsv-mtable fsv-cmdres fsv-actable";
  const wrap = document.createElement("div");
  wrap.className = "fsv-mwrap";
  wrap.append(table, acTable, cmdTable);
  el.append(title, range, wrap);
  el.hidden = !settings.measureOpen;

  let pending = false;
  function update(): void {
    if (el.hidden || pending) return;
    pending = true;
    requestAnimationFrame(() => {
      pending = false;
      render();
    });
  }

  function render(): void {
    const timeX = scope.plot?.variables[0]?.type === "time";
    const head = ["Signal", "Min", "Max", "Average", "RMS", "Pk-pk", ...(timeX ? ["Freq"] : [])];
    const thead = document.createElement("thead");
    const hr = thead.insertRow();
    for (const h of head) {
      const th = document.createElement("th");
      th.scope = "col";
      th.textContent = h;
      hr.append(th);
    }
    const tbody = document.createElement("tbody");
    const seen = new Set<string>();
    for (const u of ctx.charts) {
      if (u.data[0] == null || !u.root.isConnected || u.root.closest("[hidden]")) continue;
      const [lo, hi] = settings.measureRange === "visible" ? visibleX(u) : [-Infinity, Infinity];
      for (let i = 1; i < u.series.length; i++) {
        if (!u.series[i].show) continue;
        const label = String(u.series[i].label ?? "");
        if (seen.has(label)) continue;
        seen.add(label);
        const info = seriesInfo(u, i, scope);
        const s = stats(u.data[0] as ArrayLike<number>, u.data[i] as ArrayLike<number | null>, lo, hi);
        const tr = tbody.insertRow();
        const th = document.createElement("th");
        th.scope = "row";
        th.textContent = label;
        tr.append(th);
        const unit = info.unit;
        const rmsOk = unit === "V" || unit === "A" || unit === "";
        const cells = s ? [eng(s.min, unit), eng(s.max, unit), eng(s.avg, unit), rmsOk ? eng(s.rms, unit) : "–", eng(s.pkpk, unit), ...(timeX ? [s.freq == null ? "–" : eng(s.freq, "Hz")] : [])] : head.slice(1).map(() => "–");
        for (const c of cells) tr.insertCell().textContent = c;
      }
    }
    table.replaceChildren(thead, tbody);
    renderAc();
    renderCmds();
  }

  /** AC readouts per shown trace and run (complex AC results only). */
  function renderAc(): void {
    const p = scope.plot;
    const ac = !!p && !isHb(p) && p.complex && !!p.imag && p.variables[0]?.type === "frequency";
    acTable.hidden = !ac;
    if (!ac || !p) {
      acTable.replaceChildren();
      return;
    }
    const cap = document.createElement("caption");
    cap.textContent = "AC (the whole sweep)";
    cap.title = "-3 dB band: half power (1/√2, -3.01 dB) below the peak gain. Crossover / margins read the trace as a loop gain: phase margin = 180° + phase at the 0 dB crossing, gain margin = -gain where the phase crosses -180°.";
    const head = ["Signal", "Run", "Gain at start", "Peak", "-3 dB band", "0 dB crossover", "Phase margin", "-180° at", "Gain margin"];
    const thead = document.createElement("thead");
    const hr = thead.insertRow();
    for (const h of head) {
      const th = document.createElement("th");
      th.scope = "col";
      th.textContent = h;
      hr.append(th);
    }
    const tbody = document.createElement("tbody");
    const runs = stepRanges(p);
    const shown = runs.map((_, i) => i).filter((i) => runs.length === 1 || !ctx.steps.hidden.has(i));
    const db = (v: number) => `${(Math.abs(v) < 0.005 ? 0 : v).toFixed(2)} dB`;
    const deg = (v: number | null) => (v == null ? "–" : `${v.toFixed(1)}°`);
    const hz = (v: number | null) => (v == null ? "–" : eng(v, "Hz"));
    let rows = 0;
    for (const t of scope.traces) {
      const w = waveOf(scope, t);
      if (!w || !w.im) continue;
      for (const si of shown) {
        if (rows++ >= MAX_RUN_ROWS) break;
        const { start, end } = runs[si];
        const re = w.re.subarray(start, end), im = w.im.subarray(start, end);
        const m = acMetrics(p.x.subarray(start, end), re.map((r, i) => 20 * Math.log10(Math.hypot(r, im[i]))), unwrappedPhase(re, im).map((r) => (r * 180) / Math.PI));
        const tr = tbody.insertRow();
        const th = document.createElement("th");
        th.scope = "row";
        th.textContent = t;
        tr.append(th);
        const band = !m ? "–" : m.bwLo == null && m.bwHi == null ? "no 3 dB drop" : m.bwLo == null ? `DC to ${hz(m.bwHi)}` : m.bwHi == null ? `from ${hz(m.bwLo)}` : `${hz(m.bwLo)} to ${hz(m.bwHi)}`;
        const cells = m ? [runs.length > 1 ? (ctx.labels[si] ?? `#${si + 1}`) : "", db(m.g0), `${db(m.peakDb)} at ${hz(m.peakF)}`, band, hz(m.fc), deg(m.pm), hz(m.f180), m.gm == null ? "–" : db(m.gm)] : head.slice(1).map(() => "–");
        for (const c of cells) tr.insertCell().textContent = c;
      }
    }
    if (rows === 0) {
      const tr = tbody.insertRow();
      const c = tr.insertCell();
      c.colSpan = head.length;
      c.textContent = "Pick a complex AC trace to see its readouts.";
    }
    acTable.replaceChildren(cap, thead, tbody);
  }

  /** One command's rows (per shown run), or an error text. */
  function evalCmd(line: string): CmdRow[] | string {
    const r = parseCommand(line);
    if (!r.ok) return r.error;
    const c = r.cmd;
    if (c.kind !== "meas" && c.kind !== "four") return "not a measurement command";
    const p = scope.plot;
    if (!p || !p.points) return "no result";
    if (p.complex) return "needs a real-valued result (transient or DC sweep)";
    if (c.kind === "four" && p.variables[0]?.type !== "time") return "four needs a transient result";
    let d: { y: Float64Array; unit: string | null };
    try {
      d = scope.traceData(c.trace);
    } catch {
      return `unknown trace or bad expression: ${c.trace}`;
    }
    const unit = d.unit ?? "";
    const xu = scope.varUnit(0).unit ?? "";
    const runs = stepRanges(p);
    const shown = runs.map((_, i) => i).filter((i) => runs.length === 1 || !ctx.steps.hidden.has(i));
    const rows: CmdRow[] = [];
    for (const si of shown.slice(0, MAX_RUN_ROWS)) {
      const { start, end } = runs[si];
      const x = p.x.subarray(start, end);
      const y = d.y.subarray(start, end);
      const run = runs.length > 1 ? (ctx.labels[si] ?? `#${si + 1}`) : "";
      const [lo, hi] = c.range ?? [-Infinity, Infinity];
      if (c.kind === "meas") {
        const v = measure(c.fn, x, y, lo, hi);
        const u = c.fn === "integ" ? (unit && xu ? `${unit}·${xu}` : unit || xu) : unit;
        rows.push({ run, text: v == null ? "no data in the range" : eng(v, u) });
      } else {
        const f = fourier(x, y, c.f0, c.nharm, c.nper, c.range);
        if (typeof f === "string") {
          rows.push({ run, text: f });
          continue;
        }
        const h1 = f.h[0];
        const detail = [
          `window ${eng(f.t0, xu)} to ${eng(f.t1, xu)}, DC ${eng(f.dc, unit)}`,
          "harmonic  frequency    amplitude    norm.      phase",
          ...f.h.map((h) =>
            `${String(h.k).padStart(8)}  ${eng(h.freq, "Hz").padEnd(11)}  ${eng(h.amp, unit).padEnd(11)}  ${(h1.amp > 0 ? (h.amp / h1.amp).toExponential(3) : "–").padEnd(9)}  ${h.phase.toFixed(2)}°`),
        ].join("\n");
        const thd = Number.isFinite(f.thd) ? `${Number(f.thd.toPrecision(4))} %` : "–";
        rows.push({ run, text: `THD ${thd} · fundamental ${eng(h1.amp, unit)} ∠ ${h1.phase.toFixed(1)}°`, detail });
      }
    }
    if (shown.length > MAX_RUN_ROWS) rows.push({ run: "", text: `… ${shown.length - MAX_RUN_ROWS} more runs (narrow the run picker)` });
    if (shown.length === 0) rows.push({ run: "", text: "no run shown (run picker)" });
    return rows;
  }

  function renderCmds(): void {
    const cmds = settings.cmds ?? [];
    cmdTable.hidden = cmds.length === 0;
    if (!cmds.length) {
      cmdTable.replaceChildren();
      return;
    }
    const cap = document.createElement("caption");
    cap.textContent = "Command results";
    const thead = document.createElement("thead");
    const hr = thead.insertRow();
    for (const h of ["Command", "Run", "Result", ""]) {
      const th = document.createElement("th");
      th.scope = "col";
      th.textContent = h;
      hr.append(th);
    }
    const tbody = document.createElement("tbody");
    cmds.forEach((line, ci) => {
      const res = evalCmd(line);
      const rows: CmdRow[] = typeof res === "string" ? [{ run: "", text: `error: ${res}` }] : res;
      rows.forEach((row, k) => {
        const tr = tbody.insertRow();
        const th = document.createElement("th");
        th.scope = "row";
        th.textContent = k === 0 ? line : "";
        tr.append(th);
        tr.insertCell().textContent = row.run;
        const cell = tr.insertCell();
        if (row.detail) {
          const det = document.createElement("details");
          const sum = document.createElement("summary");
          sum.textContent = row.text;
          const pre = document.createElement("pre");
          pre.textContent = row.detail;
          det.append(sum, pre);
          cell.append(det);
        } else cell.textContent = row.text;
        const xc = tr.insertCell();
        xc.className = "fsv-cmdx";
        if (k === 0) {
          const x = document.createElement("button");
          x.type = "button";
          x.textContent = "×";
          x.title = `Remove ${line}`;
          x.setAttribute("aria-label", `Remove ${line}`);
          x.addEventListener("click", () => {
            settings.cmds = (settings.cmds ?? []).filter((_, j) => j !== ci);
            ctx.save();
            render();
          });
          xc.append(x);
        }
      });
    });
    cmdTable.replaceChildren(cap, thead, tbody);
  }

  // results per shown run: follow the run picker
  ctx.onRuns.add(update);

  function toggle(): void {
    el.hidden = !el.hidden;
    settings.measureOpen = !el.hidden;
    ctx.save();
    update();
  }

  function attach(u: uPlot): () => void {
    const fn = (_u: uPlot, key: string) => {
      if (key === "x") update();
    };
    (u.hooks.setScale ??= []).push(fn);
    update();
    return () => {
      const a = u.hooks.setScale;
      if (a) a.splice(a.indexOf(fn), 1);
      update();
    };
  }

  return { el, toggle, update, attach };
}
