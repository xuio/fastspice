// FFT view of time-domain traces (window, N points, visible or whole range).
// Not LTspice's exact FFT: each run is resampled to N evenly spaced points (linear
// interpolation), windowed and transformed with a radix-2 FFT (fft.ts).
// units dB (sine peak) or dBuV/dBuA (RMS per line, like an EMI receiver), optional
// CISPR 32 limit lines, the engine's CISPR 16-1-1 receiver (fs-emi through Fastspice.emi, the
// same as `fastspice emi`: peak / QP / AVG detectors, final table, verdict) and an optional
// CM/DM split of the two LISN voltages.
import type { EmiDetector, EmiLine, EmiReport, EmiVerdict, RawPlot } from "fastspice";
import type uPlot from "uplot";
import type { SeriesInfo } from "./adapter";
import { eng, stepRanges, ticks, traceColor, visibleX } from "./chart";
import { dbuOfPeak, hasAvgLimit, isLimitClass, LIMIT_CLASSES, LIMIT_LABEL, LIMIT_RANGE, limitAt, peakMarkers, worstMargin, type FinalRow, type LimitClass, type PeakMarker } from "./emc";
import { nextPow2, spectrum, WINDOWS, type WindowKind } from "./fft";
import { parseStepRef } from "./math";
import type { ViewerCtx } from "./index";
import { runShown } from "./at";
import { chartBox, mountChart, noData, type View, viewTraces, withUpdate } from "./views";

const N_CHOICES = [0, 1024, 4096, 16384, 65536, 262144];
const DETS = [
  ["pk", "Peak"],
  ["qp", "QP"],
  ["av", "AVG"],
] as const;
type Det = (typeof DETS)[number][0];
const DET_DASH: Record<Det, number[] | undefined> = { pk: [2, 3], qp: undefined, av: [7, 3] };
const LIMIT_COLOR = { qp: "#d62728", avg: "#ff7f0e" };
/** The engine's detector name and scan field of each view detector. */
const ENGINE_DET: Record<Det, EmiDetector> = { pk: "pk", qp: "qp", av: "avg" };

/** One verdict over lines: FAIL beats INCOMPLETE beats PASS; null without any. */
function combine(a: EmiVerdict | null, b: EmiVerdict | null): EmiVerdict | null {
  if (a === "FAIL" || b === "FAIL") return "FAIL";
  if (a === "INCOMPLETE" || b === "INCOMPLETE") return "INCOMPLETE";
  return a ?? b;
}

/** A final-table row of the engine report in the view's form. */
const finalRow = (r: EmiLine["rows"][number]): FinalRow => ({ f: r.f, qp: r.qp, qpLimit: r.qp_limit, qpMargin: r.qp_margin, av: r.avg, avLimit: r.avg_limit, avMargin: r.avg_margin, pass: r.pass, resolved: r.resolved });

/** Final-measurement table (worst points per line and run) plus a one-line verdict; plain table, copyable. */
function finalTableEl(finals: { line: string; run: string; rows: FinalRow[]; verdict: EmiVerdict | null }[], lim: LimitClass): [HTMLElement, HTMLElement] {
  const stepped = finals.some((q) => q.run);
  const db = (v: number | null) => (v == null ? "–" : v.toFixed(1));
  const cell = (tag: "td" | "th", text: string, cls?: string) => Object.assign(document.createElement(tag), { textContent: text, ...(cls ? { className: cls } : {}) });
  const t = document.createElement("table");
  t.className = "fsv-mtable fsv-final-table";
  const cap = document.createElement("caption");
  cap.textContent = `Final measurement (engine receiver, worst points per line${stepped ? " and run" : ""}), ${LIMIT_LABEL[lim]}, margins in dB (limit - reading; negative = over the limit)`;
  t.append(cap);
  const head = document.createElement("tr");
  for (const h of ["#", "Line", ...(stepped ? ["Run"] : []), "Frequency", "QP dBµV", "QP limit", "QP margin", "AVG dBµV", "AVG limit", "AVG margin", "Result"]) head.append(cell("th", h));
  t.createTHead().append(head);
  const tb = t.createTBody();
  const verdict = new Map<string, number>(); // run -> worst margin over lines
  const runVerdict = new Map<string, EmiVerdict | null>(); // run -> engine verdict over lines
  for (const q of finals) {
    runVerdict.set(q.run, combine(runVerdict.get(q.run) ?? null, q.verdict));
    const num = new Map(peakMarkers(q.rows).map((m) => [m.row, m.n]));
    for (const [ri, r] of q.rows.entries()) {
      const tr = document.createElement("tr");
      tr.append(cell("td", String(num.get(ri) ?? "–")), cell("td", q.line), ...(stepped ? [cell("td", q.run)] : []), cell("td", eng(r.f, "Hz")), cell("td", db(r.qp)), cell("td", db(r.qpLimit)), cell("td", db(r.qpMargin)), cell("td", db(r.av)), cell("td", db(r.avLimit)), cell("td", db(r.avMargin)), cell("td", r.pass ? "PASS" : "FAIL", r.pass ? "fsv-pass" : "fsv-fail"));
      if (r.resolved === false) {
        const c = tr.lastElementChild as HTMLElement;
        c.textContent += " *";
        c.title = "Above the frequency the run's time step resolves: the reading is not reliable";
      }
      tb.append(tr);
      const m = Math.min(r.qpMargin ?? Infinity, r.avMargin ?? Infinity);
      verdict.set(q.run, Math.min(verdict.get(q.run) ?? Infinity, m));
    }
  }
  const v = document.createElement("div");
  v.className = "fsv-final-verdict";
  v.append("Verdict: ");
  [...verdict].forEach(([run, m], i) => {
    if (i) v.append("; ");
    const rv = runVerdict.get(run) ?? (m >= 0 ? "PASS" : "FAIL");
    v.append(run ? `${run} ` : "", Object.assign(document.createElement("strong"), { textContent: rv, className: rv === "PASS" ? "fsv-pass" : rv === "FAIL" ? "fsv-fail" : "" }), ` (worst margin ${m.toFixed(1)} dB)`);
  });
  v.title = v.textContent ?? "";
  return [v, t];
}

/**
 * Compact one-line banner for an incomplete receiver measurement (skipped bands, unresolved
 * range): an "INCOMPLETE" badge plus the first reason; every reason is in the tooltip.
 */
export function incompleteBanner(reasons: string[]): HTMLElement {
  const d = document.createElement("div");
  d.className = "fsv-incomplete";
  const b = Object.assign(document.createElement("span"), { className: "fsv-badge fsv-badge-warn", textContent: "INCOMPLETE" });
  const first = reasons[0]?.replace(/^.*?INCOMPLETE:\s*/, "") ?? "";
  const more = reasons.length > 1 ? ` (+${reasons.length - 1} more)` : "";
  d.append(b, ` ${first}${more}`);
  d.title = reasons.join("\n");
  return d;
}

type Mark = PeakMarker & { color: string; line: string; run: string };
const FAIL_COLOR = "#b42318"; // = .fsv-fail

/**
 * uPlot hooks for EMI-receiver-style peak markers: a numbered diamond per final-table
 * point at (frequency, reading), series colour or the fail colour when over the limit; points
 * outside the zoomed x / y range are skipped; the cursor within 8 px of a marker shows its reading.
 */
function markerHooks(get: () => Mark[]): uPlot.Hooks.Arrays {
  let tip: HTMLDivElement | null = null;
  const inView = (u: uPlot, m: Mark) => {
    const x = u.scales.x;
    const y = u.scales.y;
    return x.min != null && x.max != null && y.min != null && y.max != null && m.f >= x.min && m.f <= x.max && m.reading >= y.min && m.reading <= y.max;
  };
  return {
    draw: [
      (u) => {
        const ms = get();
        if (!ms.length) return;
        const c = u.ctx;
        const r = globalThis.devicePixelRatio || 1;
        const s = 4.5 * r;
        c.save();
        c.beginPath();
        c.rect(u.bbox.left, u.bbox.top, u.bbox.width, u.bbox.height);
        c.clip();
        c.font = `600 ${Math.round(11 * r)}px sans-serif`;
        c.textAlign = "center";
        c.textBaseline = "bottom";
        c.lineWidth = r;
        for (const m of ms) {
          if (!inView(u, m)) continue;
          const x = u.valToPos(m.f, "x", true);
          const y = u.valToPos(m.reading, "y", true);
          const col = m.margin < 0 ? FAIL_COLOR : m.color;
          c.fillStyle = col;
          c.strokeStyle = "#fff";
          c.beginPath();
          c.moveTo(x, y - s);
          c.lineTo(x + s, y);
          c.lineTo(x, y + s);
          c.lineTo(x - s, y);
          c.closePath();
          c.fill();
          c.stroke();
          c.fillText(String(m.n), x, y - s - 2 * r);
        }
        c.restore();
      },
    ],
    setCursor: [
      (u) => {
        const cx = u.cursor.left ?? -1;
        const cy = u.cursor.top ?? -1;
        let best: Mark | null = null;
        let bd = 64; // (8 px)^2
        if (cx >= 0 && cy >= 0) {
          for (const m of get()) {
            if (!inView(u, m)) continue;
            const dx = u.valToPos(m.f, "x") - cx;
            const dy = u.valToPos(m.reading, "y") - cy;
            if (dx * dx + dy * dy <= bd) {
              bd = dx * dx + dy * dy;
              best = m;
            }
          }
        }
        if (!best) {
          if (tip) tip.hidden = true;
          return;
        }
        if (!tip) {
          tip = document.createElement("div");
          tip.className = "fsv-peak-tip";
          u.over.append(tip);
        }
        tip.hidden = false;
        tip.textContent = `#${best.n} ${best.line}${best.run ? ` ${best.run}` : ""}: ${eng(best.f, "Hz")}, ${best.det} ${best.reading.toFixed(1)} dBµV, limit ${best.limit.toFixed(1)} dBµV, margin ${best.margin.toFixed(1)} dB${best.margin < 0 ? " (FAIL)" : ""}`;
        const x = u.valToPos(best.f, "x");
        const y = u.valToPos(best.reading, "y");
        const right = x > u.over.clientWidth / 2;
        tip.style.left = right ? "" : `${x + 10}px`;
        tip.style.right = right ? `${u.over.clientWidth - x + 10}px` : "";
        tip.style.top = `${y + 10}px`;
      },
    ],
  };
}

function field(label: string, sel: HTMLElement): HTMLLabelElement {
  const l = document.createElement("label");
  l.className = "field";
  l.append(`${label} `, sel);
  return l;
}

function select(opts: [string, string][], value: string): HTMLSelectElement {
  const s = document.createElement("select");
  for (const [v, t] of opts) s.add(new Option(t, v));
  s.value = value;
  return s;
}

function check(label: string, on: boolean, title: string): [HTMLLabelElement, HTMLInputElement] {
  const b = document.createElement("input");
  b.type = "checkbox";
  b.checked = on;
  const l = document.createElement("label");
  l.className = "field";
  l.title = title;
  l.append(b, ` ${label}`);
  return [l, b];
}

/** "dBuV" for V, "dBuA" for A, "dBu(x)" otherwise. */
const dbuUnit = (unit: string | null): string => (unit === "V" ? "dBµV" : unit === "A" ? "dBµA" : `dBµ(${unit ?? "?"})`);

export const FFT_VIEW: View = {
  id: "fft",
  label: "FFT",
  available: (p: RawPlot) => p.variables[0]?.type === "time" && !p.complex,
  render(host, p, ctx) {
    const scope = ctx.h.scope;
    const set = ctx.settings;
    let names = [...viewTraces(ctx)];
    if (!names.length) return noData(host, "Pick traces to plot.");
    const head = document.createElement("div");
    head.className = "fsv-view-head";
    const win = select(WINDOWS.map((w) => [w, w[0].toUpperCase() + w.slice(1)]), set.fftWindow);
    const nsel = select(N_CHOICES.map((n) => [String(n), n ? n.toLocaleString() : "Auto"]), String(set.fftN));
    const ranges: [string, string][] = [["visible", "Visible x range"], ["all", "Whole run"]];
    if (set.fftT) ranges.push(["hint", `Window ${eng(set.fftT[0], "s")} to ${eng(set.fftT[1], "s")}`]);
    const range = select(ranges, set.fftRange === "hint" && !set.fftT ? "visible" : set.fftRange);
    const unitSel = select([["db", "dB (sine peak)"], ["dbu", "dBµV / dBµA (RMS)"]], set.fftUnit ?? "db");
    unitSel.title = "dB: 20 log10 of the sine peak amplitude per line (re 1 V or 1 A). dBµV/dBµA: RMS of each line re 1 µV or 1 µA, like an EMI receiver";
    const limSel = select([["off", "No limits"], ...LIMIT_CLASSES.map((c): [string, string] => [c, LIMIT_LABEL[c]])], set.fftLimits ?? "off");
    limSel.title = "Conducted mains-port limits as dashed lines, only for voltages in dBµV: CISPR 32 / EN 55032 (150 kHz to 30 MHz, QP and AVG) or IEC 61000-6-3:2026 Table 4 below 150 kHz (9 to 150 kHz, QP only, no AVG limit; the receiver scans band A, 200 Hz RBW, which needs a window of at least 25 ms)";
    const [rxL, rxBox] = check("EMI receiver", !!set.fftRx, "Emulated CISPR 16-1-1 receiver: 9 kHz RBW (200 Hz in band A below 150 kHz), peak / quasi-peak / average detectors, instead of the plain FFT lines");
    const det = new Set<Det>((set.fftDet ?? ["qp", "av"]).filter((d): d is Det => DETS.some(([k]) => k === d)));
    const detBoxes = DETS.map(([k, t]) => check(t, det.has(k), `${t} detector`));
    const [cmL, cmBox] = check("CM / DM", !!set.fftCmDm, "Add the common-mode (L + N) / 2 and differential-mode (L - N) / 2 parts of the two LISN voltages");
    const [pkL, pkBox] = check("Peaks", !!set.fftPeaks, "Numbered peak markers like an EMI receiver: the worst points of the final-measurement table (EMC tab, column #; 1 = worst margin per line and run); hover a marker for its reading");
    head.append(field("Window", win), field("Points", nsel), field("Range", range), field("Unit", unitSel), limSel, rxL, ...detBoxes.map(([l]) => l), pkL, cmL);
    // Explanations live in a collapsed <details> beside the controls; one short status line
    // (worst margin) stays visible; the chart comes first and gets the space.
    const about = document.createElement("details");
    about.className = "fsv-about";
    const aboutSum = document.createElement("summary");
    const note = document.createElement("div");
    note.className = "fsv-note";
    about.append(aboutSum, note);
    head.append(about);
    host.append(head);
    const status = document.createElement("div");
    status.className = "fsv-status";
    host.append(status);
    const body = chartBox(host);
    body.classList.add("fsv-chart-main");
    const verdictEl = document.createElement("div");
    verdictEl.className = "fsv-final-verdict-slot";
    host.append(verdictEl);
    // The final-measurement table goes to the playground's "EMC" bottom tab.
    let chart: ReturnType<typeof mountChart> | null = null;
    // peak markers of the current chart (final-table points of the shown lines and runs)
    let marks: Mark[] = [];
    const shownMarks = () => (pkBox.checked && !pkL.hidden ? marks : []);
    // The main chart keeps its zoom while hidden: its x scale is the "visible" range.
    // In a plot pane (panes.ts) the waveform panes' x range is the visible one.
    const vis = ctx.visibleX?.() ?? (scope.chart ? visibleX(scope.chart) : ([-Infinity, Infinity] as [number, number]));
    // receiver jobs: each draw (or the cleanup) supersedes the running one and cancels its worker
    let gen = 0;
    let abort: AbortController | null = null;
    /** Drop the chart (an empty state or a settings change replaces it). */
    const drop = () => {
      chart?.destroy();
      chart = null;
      body.replaceChildren();
    };
    /** An empty state instead of the chart. */
    const empty = (text: string) => {
      drop();
      noData(body, text);
    };
    // A selection change (traces, runs) keeps the chart and edits its series in place;
    // the receiver keeps showing the previous readings until the new scan arrives.
    const draw = () => {
      gen += 1;
      abort?.abort();
      abort = null;
      marks = [];
      verdictEl.replaceChildren();
      status.replaceChildren();
      ctx.h.emc?.(null); // early "no data" returns leave the EMC tab empty
      const dbu = unitSel.value === "dbu";
      const rx = dbu && rxBox.checked;
      const lim = dbu && limSel.value !== "off" ? (limSel.value as LimitClass) : null;
      limSel.hidden = !dbu;
      rxL.hidden = !dbu;
      for (const [l] of detBoxes) l.hidden = !rx;
      pkL.hidden = !(rx && lim); // the final table (and so the markers) needs the receiver and limits
      cmL.hidden = !dbu;
      win.disabled = nsel.disabled = rx;
      const runs = stepRanges(p);
      const fixed = range.value === "hint" && set.fftT ? set.fftT : null;
      let lo = fixed ? fixed[0] : range.value === "visible" ? vis[0] : -Infinity;
      let hi = fixed ? fixed[1] : range.value === "visible" ? vis[1] : Infinity;
      for (const r of runs) {
        lo = Math.max(lo, p.x[r.start]);
        hi = Math.min(hi, p.x[r.end - 1]);
      }
      if (!(hi > lo)) return void empty("Empty x range.");
      let maxPts = 0;
      for (const r of runs) {
        let c = 0;
        for (let i = r.start; i < r.end; i++) if (p.x[i] >= lo && p.x[i] <= hi) c++;
        maxPts = Math.max(maxPts, c);
      }
      const n = set.fftN || nextPow2(maxPts, 1024, 1 << 18);
      const notes: string[] = [];
      const data: ArrayLike<number | null>[] = [];
      const series: uPlot.Series[] = [{ label: "frequency" }];
      const info: (SeriesInfo | null)[] = [null];
      const margins: { det: string; name: string; margin: number; f: number }[] = [];
      const finals: { line: string; run: string; rows: FinalRow[]; color: string; verdict: EmiVerdict | null }[] = [];
      const runName = (si: number) => ctx.labels[si]?.replace(/^#\d+ /, "") || `#${si + 1}`;
      const shownRun = (t: string, si: number) => runs.length === 1 || (runShown(t, si) && !ctx.steps.hidden.has(si));
      if (rx) {
        // The engine's receiver on the run's .raw: raw traces only (an expression has no column).
        const rawName = new Map(p.variables.slice(1).map((v) => [v.name.toLowerCase(), v.name]));
        const picks = names.flatMap((t) => {
          const r = rawName.get(parseStepRef(t).name.toLowerCase());
          return r ? [{ t, raw: r }] : [];
        });
        const skipped = names.filter((t) => !picks.some((q) => q.t === t));
        if (skipped.length) notes.push(`The receiver measures raw traces only; not measured: ${skipped.join(", ")}.`);
        const traces = [...new Set(picks.map((q) => q.raw))];
        let lisn: [string, string] | undefined;
        if (cmBox.checked) {
          const fl = set.fftLisn?.map((t) => rawName.get(t.toLowerCase()));
          const pair = fl && fl[0] && fl[1] ? ([fl[0], fl[1]] as [string, string]) : traces.length >= 2 ? ([traces[0], traces[1]] as [string, string]) : undefined;
          if (pair) {
            lisn = pair;
            notes.push(`CM = (L + N) / 2, DM = (L − N) / 2 with L = ${pair[0]}, N = ${pair[1]}: the mathematical split a CM/DM separator network makes; the limits apply to the L and N lines, not to CM / DM.`);
          } else status.append(Object.assign(document.createElement("div"), { textContent: "CM / DM needs two traces (L first, then N)." }));
        }
        const shownSteps = runs.map((_, si) => si).filter((si) => picks.some((q) => shownRun(q.t, si)) || (lisn && shownRun("CM", si)));
        if (!traces.length) return void empty("The receiver needs a raw trace (e.g. V(lisn_l)); expressions are not measured.");
        if (!shownSteps.length) return void empty("No run shown.");
        const dets = DETS.filter((_, i) => detBoxes[i][1].checked);
        if (!dets.length) return void empty("Pick a detector.");
        const job = ctx.h.emi?.(
          {
            traces,
            lisn,
            from: lo,
            to: hi,
            detectors: dets.map(([d]) => ENGINE_DET[d]),
            limits: lim ?? "none",
            scan: true,
            steps: runs.length > 1 ? shownSteps.map((si) => si + 1) : undefined,
          },
          (abort = new AbortController()).signal,
        );
        if (!job) return void empty("The receiver measures the finished run's .raw: it shows when the run ends.");
        const g = gen;
        const wait = Object.assign(document.createElement("div"), { className: chart ? "" : "fsv-empty", textContent: "Receiver measuring…" });
        if (chart) status.append(wait);
        else body.append(wait);
        job.then(
          (rep) => {
            if (g !== gen) return;
            wait.remove();
            showRx(rep);
          },
          (e: unknown) => {
            if (g !== gen) return;
            wait.remove();
            empty(`Receiver: ${e instanceof Error ? e.message : String(e)}`);
          },
        );
        const showRx = (rep: EmiReport) => {
          let freq: Float64Array | null = null;
          const extra = new Set<string>();
          // displayed lines in pick order (a raw trace once per pick, e.g. V(x) and V(x)@2), then CM, DM
          const shown = [...picks.map((q) => ({ t: q.t, key: q.raw.toLowerCase() })), ...(lisn ? ["CM", "DM"].map((t) => ({ t, key: t.toLowerCase() })) : [])];
          for (const run of rep.runs) {
            const si = run.step - 1;
            const step = runs.length > 1 ? si : null;
            const rn = step != null ? runName(si) : "";
            shown.forEach((d, k) => {
              const line = run.lines.find((l) => l.name.toLowerCase() === d.key);
              if (!line || (step != null && !shownRun(d.t, si))) return;
              for (const b of line.skipped) extra.add(`Band ${b.band}: ${b.reason}`);
              for (const n of line.notices) extra.add(`${d.t}${rn ? ` ${rn}` : ""}: ${n}`);
              const scan = line.scan ?? [];
              const fl = scan.reduce((a, b) => a + b.f.length, 0);
              if (!fl) return;
              if (!freq) {
                freq = new Float64Array(fl);
                let o = 0;
                for (const b of scan) {
                  freq.set(b.f, o);
                  o += b.f.length;
                }
              } else if (freq.length !== fl) return; // one frequency grid per chart (same window and bands)
              const label = step != null ? `${d.t} ${rn}` : d.t;
              const color = traceColor(scope, d.t, step);
              const u = dbuUnit(line.unit === "dBuV" ? "V" : line.unit === "dBuA" ? "A" : null);
              for (const [det, dname] of dets) {
                const lv = new Float64Array(fl);
                let o = 0;
                for (const b of scan) {
                  const v = b[ENGINE_DET[det]];
                  if (v) lv.set(v, o);
                  else lv.fill(NaN, o, o + b.f.length);
                  o += b.f.length;
                }
                data.push(lv);
                series.push({ label: `${label} ${dname}`, stroke: color, width: det === "qp" ? 1.5 : 1.15, dash: DET_DASH[det], points: { show: false } });
                info.push({ name: `${d.t} ${dname}`, step, unit: u });
              }
              if (lim && line.limits) {
                for (const w of line.worst) margins.push({ det: `${w.det} vs ${w.det} limit`, name: label, margin: w.margin, f: w.f });
                finals.push({ line: d.t, run: rn, rows: line.rows.map(finalRow), color, verdict: line.verdict });
              }
            });
          }
          const fx = freq as Float64Array | null;
          // skipped bands and INCOMPLETE notices: one compact banner line (full text in its
          // tooltip and under "About"), never a text wall over the plot area (item 2)
          const gaps = [...extra].filter((t) => t.startsWith("Band ") || /\bINCOMPLETE\b/.test(t));
          if (gaps.length) status.append(incompleteBanner(gaps));
          if (!fx) {
            empty(gaps.length ? "No receiver band could be measured in this window (see the INCOMPLETE banner above)." : extra.size ? [...extra][0] : "No data.");
            note.replaceChildren(...[...notes, ...extra].map((t) => Object.assign(document.createElement("div"), { textContent: t })));
            aboutSum.textContent = "About this receiver";
            return;
          }
          notes.unshift(
            `The engine's CISPR 16-1-1 receiver (fs-emi, the same as \`fastspice emi\` on this .raw): 9 kHz RBW (Gaussian), 4.5 kHz steps in band B. Final-table readings are re-tuned to the local maximum (+-4.5 kHz), like a receiver's final measurement; the plotted scan is the pre-scan. The window ${eng(lo, "s")} to ${eng(hi, "s")} is assumed to repeat: a real test sweeps whole mains cycles, and the bridge conducts only near the mains peaks, so true QP / AVG readings are lower than for a window inside the conduction interval.`,
            ...extra,
          );
          finish(fx);
        };
        return;
      }
      // FFT lines: the picked traces, plus CM / DM of the LISN pair
      type Src = { name: string; y: Float64Array; unit: string | null; limits: boolean };
      const srcs: Src[] = [];
      const get = (t: string) => {
        try {
          return scope.traceData(t);
        } catch {
          return null;
        }
      };
      for (const t of names) {
        const d = get(t);
        if (d) srcs.push({ name: t, y: d.y, unit: d.unit, limits: d.unit === "V" });
      }
      let lisnPair: [string, string] | null = null;
      if (dbu && cmBox.checked) {
        const pair = set.fftLisn && get(set.fftLisn[0]) && get(set.fftLisn[1]) ? set.fftLisn : names.length >= 2 ? ([names[0], names[1]] as [string, string]) : null;
        const l = pair && get(pair[0]);
        const nn = pair && get(pair[1]);
        if (pair && l && nn && l.y.length === nn.y.length) {
          const cm = new Float64Array(l.y.length);
          const dm = new Float64Array(l.y.length);
          for (let i = 0; i < cm.length; i++) {
            cm[i] = 0.5 * (l.y[i] + nn.y[i]);
            dm[i] = 0.5 * (l.y[i] - nn.y[i]);
          }
          srcs.push({ name: "CM", y: cm, unit: l.unit, limits: false }, { name: "DM", y: dm, unit: l.unit, limits: false });
          lisnPair = pair;
          notes.push(`CM = (L + N) / 2, DM = (L − N) / 2 with L = ${pair[0]}, N = ${pair[1]}: the mathematical split a CM/DM separator network makes; the limits apply to the L and N lines, not to CM / DM.`);
        } else status.append(Object.assign(document.createElement("div"), { textContent: "CM / DM needs two traces (L first, then N)." }));
      }
      const isWin = (w: string): w is WindowKind => (WINDOWS as string[]).includes(w);
      const wk: WindowKind = isWin(win.value) ? win.value : "hann";
      let freq: Float64Array | null = null;
      // one line per shown (source, run); `spec` gives its amplitude per bin 0 .. n/2 (null: no line)
      const draw = (spec: (s: Src, si: number) => { freq: Float64Array; mag: Float64Array } | null): void => {
        srcs.forEach((s, k) => {
          runs.forEach((r, si) => {
            if (!shownRun(s.name, si)) return;
            const sp = spec(s, si);
            if (!sp) return;
            const step = runs.length > 1 ? si : null;
            const label = step != null ? `${s.name} ${runName(si)}` : s.name;
            const color = traceColor(scope, s.name, step);
            const u = dbu ? dbuUnit(s.unit) : s.unit ? `dB(${s.unit})` : "dB";
            freq ??= sp.freq.subarray(1);
            const lv = dbu ? Float64Array.from(sp.mag.subarray(1), dbuOfPeak) : Float64Array.from(sp.mag.subarray(1), (a) => 20 * Math.log10(Math.max(a, 1e-300)));
            data.push(lv);
            series.push({ label, stroke: color, width: 1.25, points: { show: false } });
            info.push({ name: s.name, step, unit: u });
            if (lim && s.limits) {
              const fq = freq;
              for (const which of ["qp", "avg"] as const) {
                const m = worstMargin(fq, lv, (f) => limitAt(lim, f)?.[which] ?? null);
                if (m) margins.push({ det: `FFT lines vs ${which === "qp" ? "QP" : "AVG"} limit`, name: label, ...m });
              }
            }
          });
        });
      };
      const done = (): void => {
        const fx = freq as Float64Array | null;
        if (!fx) return void empty("No data.");
        if (dbu) {
          notes.unshift(
            "FFT lines approximate a PEAK detector (each switching harmonic is wider apart than the 9 kHz receiver bandwidth): below the AVG limit = pass, above the QP limit = fail, in between = needs QP / AVG (tick EMI receiver).",
          );
        } else notes.unshift("Approximation, not LTspice's FFT: resampled to N even steps (linear interpolation), then windowed.");
        finish(fx);
      };
      // the view's own FFT on the page's thread (live runs, expressions, engine errors)
      const drawTs = (): void => {
        draw((s, si) => {
          const r = runs[si];
          return spectrum(p.x.subarray(r.start, r.end), s.y.subarray(r.start, r.end), n, wk, lo, hi);
        });
        done();
      };
      // The engine's FFT (fs-dsp, same definition) in a worker when the work is large and every
      // line is a raw trace (or CM / DM of a raw pair): the page stays responsive.
      const rawName = new Map(p.variables.slice(1).map((v) => [v.name.toLowerCase(), v.name]));
      const rawOf = (t: string) => (parseStepRef(t).step == null ? rawName.get(t.toLowerCase()) : undefined);
      const plain = srcs.filter((s) => s.name !== "CM" && s.name !== "DM");
      const pair = lisnPair ? lisnPair.map(rawOf) : null;
      const shownSteps = runs.map((_, si) => si).filter((si) => srcs.some((s) => shownRun(s.name, si)));
      const lines = srcs.reduce((c, s) => c + runs.filter((_, si) => shownRun(s.name, si)).length, 0);
      const allRaw = plain.every((s) => rawOf(s.name)) && (!pair || (pair[0] && pair[1]));
      const job =
        allRaw && lines * n > 1 << 20
          ? ctx.h.fft?.(
              {
                traces: [...new Set(plain.map((s) => rawOf(s.name) as string))],
                lisn: pair ? [pair[0] as string, pair[1] as string] : undefined,
                from: lo,
                to: hi,
                points: n,
                window: wk,
                steps: runs.length > 1 ? shownSteps.map((si) => si + 1) : undefined,
              },
              (abort = new AbortController()).signal,
            )
          : null;
      if (!job) return void drawTs();
      const g = gen;
      const wait = Object.assign(document.createElement("div"), { className: "fsv-empty", textContent: "Computing spectra…" });
      body.append(wait);
      job.then(
        (rep) => {
          if (g !== gen) return;
          wait.remove();
          const by = new Map(rep.series.map((e) => [`${e.name.toLowerCase()}@${e.run}`, e.mag]));
          const fq = Float64Array.from({ length: rep.n / 2 + 1 }, (_, k) => k * rep.df);
          let miss = false;
          draw((s, si) => {
            const key = (s.name === "CM" || s.name === "DM" ? s.name : (rawOf(s.name) as string)).toLowerCase();
            const mag = by.get(`${key}@${si + 1}`);
            if (!mag) miss = true;
            return mag ? { freq: fq, mag } : null;
          });
          if (!miss) return done();
          // a line the engine did not return: redraw everything with the view's own FFT
          data.length = 0;
          series.length = info.length = 1;
          margins.length = 0;
          freq = null;
          drawTs();
        },
        () => {
          if (g !== gen) return;
          wait.remove();
          drawTs(); // engine error: the view's own FFT
        },
      );

      // limit lines, margin readout, notes, EMC table, peak markers, the chart
      function finish(fx: Float64Array): void {
        if (lim) {
          for (const which of hasAvgLimit(lim) ? (["qp", "avg"] as const) : (["qp"] as const)) {
            data.push(Array.from(fx, (f) => limitAt(lim, f)?.[which] ?? null));
            const lab = `${LIMIT_LABEL[lim]} ${which === "qp" ? "QP" : "AVG"} limit`;
            series.push({ label: lab, stroke: LIMIT_COLOR[which], width: 1.5, dash: [8, 4], points: { show: false } });
            info.push({ name: lab, step: null, unit: "dBµV" });
          }
        }
        const worst = new Map<string, (typeof margins)[number]>();
        for (const m of margins) if (!worst.has(m.det) || m.margin < worst.get(m.det)!.margin) worst.set(m.det, m);
        if (lim && worst.size) {
          const parts = [...worst.values()].map((m) => `${m.det}: ${m.margin >= 0 ? "" : "FAIL "}${m.margin.toFixed(1)} dB at ${eng(m.f, "Hz")} (${m.name})`);
          const w = `Worst margin to ${LIMIT_LABEL[lim]}, ${eng(LIMIT_RANGE[lim][0], "Hz")} to ${eng(LIMIT_RANGE[lim][1], "Hz")}: ${parts.join("; ")}${hasAvgLimit(lim) ? "" : "; AVG: no limit (N/A)"}.`;
          status.append(Object.assign(document.createElement("div"), { textContent: w, title: w }));
        }
        aboutSum.textContent = rx ? "About this receiver" : "About this view";
        note.replaceChildren(...notes.map((t) => Object.assign(document.createElement("div"), { textContent: t })));
        if (lim && finals.some((q) => q.rows.length)) {
          const [v, t] = finalTableEl(finals, lim);
          verdictEl.append(v);
          ctx.h.emc?.({ verdict: v.cloneNode(true) as HTMLElement, table: t });
          marks = finals.flatMap((q) => peakMarkers(q.rows).map((m) => ({ ...m, color: q.color, line: q.line, run: q.run })));
        }
        const yLabel = rx ? "Receiver reading (dBµV / dBµA)" : dbu ? "Level (dBµV / dBµA, RMS per line)" : "Magnitude (dB, sine peak amplitude, window-gain corrected)";
        const xLabel = rx ? `Frequency (receiver, ${eng(lo, "s")} to ${eng(hi, "s")})` : `Frequency (N = ${n.toLocaleString()}, ${eng(lo, "s")} to ${eng(hi, "s")})`;
        const all = [fx, ...data] as unknown as uPlot.AlignedData;
        if (chart && chart.u.axes[0]?.label === xLabel && chart.u.axes[1]?.label === yLabel && chart.update(series, all, info)) return;
        drop();
        chart = mountChart(body, ctx, {
          series,
          scales: { x: { time: false, distr: 3 } },
          axes: [{ label: xLabel, values: ticks("Hz") }, { label: yLabel, values: ticks(), size: 70 }],
          // receiver runs carry many series (line x detector x step): names only, no live values
          legend: { live: false },
          hooks: markerHooks(shownMarks),
        }, all, info, undefined, "Hz");
      }
    };
    const onSet = () => {
      set.fftWindow = win.value;
      set.fftN = Number(nsel.value);
      set.fftRange = range.value === "all" ? "all" : range.value === "hint" ? "hint" : "visible";
      set.fftUnit = unitSel.value === "dbu" ? "dbu" : "db";
      set.fftLimits = isLimitClass(limSel.value) ? limSel.value : "off";
      set.fftRx = rxBox.checked;
      set.fftDet = DETS.filter((_, i) => detBoxes[i][1].checked).map(([k]) => k);
      set.fftCmDm = cmBox.checked;
      ctx.save();
      drop();
      draw();
    };
    for (const s of [win, nsel, range, unitSel, limSel, rxBox, cmBox, ...detBoxes.map(([, b]) => b)]) s.addEventListener("change", onSet);
    // markers only: redraw the chart, no new receiver scan
    pkBox.addEventListener("change", () => {
      set.fftPeaks = pkBox.checked;
      ctx.save();
      chart?.u.redraw(false);
    });
    // The run picker (e.g. "Show: one step") limits the spectra, receiver readings and the EMC
    // table to the shown runs; hover highlights alone do not recompute.
    const runsKey = () => [...ctx.steps.hidden].sort((a, b) => a - b).join(",");
    let shown = runsKey();
    const onRuns = () => {
      if (runsKey() === shown) return;
      shown = runsKey();
      draw();
    };
    ctx.onRuns.add(onRuns);
    draw();
    return withUpdate(() => {
      gen += 1;
      abort?.abort();
      ctx.onRuns.delete(onRuns);
      chart?.destroy();
      ctx.h.emc?.(null);
    }, () => {
      names = [...viewTraces(ctx)];
      if (!names.length) return false;
      draw();
      return true;
    });
  },
};
