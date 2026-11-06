// DOM of the .meas panel extras (D4/D5): CSV export button, .meas-vs-step plot, .four tables.
import { fmtMeas } from "./measunits";
import { type FourBlock, measCsv, stepPlotPath } from "./measx";

const el = <K extends keyof HTMLElementTagNameMap>(tag: K, cls = "", text = ""): HTMLElementTagNameMap[K] => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text) e.textContent = text;
  return e;
};

/** Toolbar above the .meas table: CSV download (built on click) and, for .step runs, the plot. */
export function measTools(details: Record<string, { text: string; value: number | null }[]>, units: (name: string) => string): HTMLElement {
  const bar = el("div", "measx-bar");
  const csv = el("button", "", "CSV");
  csv.type = "button";
  csv.title = "Download the .meas results as CSV (one row per .step run, exact values)";
  csv.addEventListener("click", () => {
    const url = URL.createObjectURL(new Blob([measCsv(details)], { type: "text/csv" }));
    const a = el("a");
    a.href = url;
    a.download = "meas.csv";
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  });
  bar.append(csv);
  const names = Object.keys(details);
  const runs = Math.max(0, ...names.map((n) => details[n].length));
  if (runs > 1) {
    const sel = el("select");
    sel.title = "Plot a measurement against the .step run";
    for (const n of names) sel.append(new Option(n, n));
    const box = el("div", "measx-plot");
    const draw = () => box.replaceChildren(stepPlot(sel.value, details[sel.value].map((d) => d.value), units(sel.value)));
    sel.addEventListener("change", draw);
    bar.append(" vs step: ", sel);
    draw();
    const wrap = el("div");
    wrap.append(bar, box);
    return wrap;
  }
  return bar;
}

const SVG = "http://www.w3.org/2000/svg";

function stepPlot(name: string, ys: (number | null)[], unit: string): Element {
  const w = 420;
  const h = 150;
  const pad = 14;
  const p = stepPlotPath(ys, w, h, pad);
  if (!p) return el("div", "measx-empty", `${name}: no values to plot`);
  const svg = document.createElementNS(SVG, "svg");
  svg.setAttribute("viewBox", `0 0 ${w} ${h}`);
  svg.setAttribute("width", String(w));
  svg.setAttribute("height", String(h));
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", `${name} per .step run`);
  const path = document.createElementNS(SVG, "path");
  path.setAttribute("d", p.d);
  path.setAttribute("class", "measx-line");
  svg.append(path);
  // the points themselves (a one-point segment draws no line)
  for (const m of p.d.matchAll(/[ML]([\d.]+),([\d.]+)/g)) {
    const c = document.createElementNS(SVG, "circle");
    c.setAttribute("cx", m[1]);
    c.setAttribute("cy", m[2]);
    c.setAttribute("r", "2.5");
    c.setAttribute("class", "measx-dot");
    svg.append(c);
  }
  const label = (x: number, y: number, text: string, anchor = "start") => {
    const t = document.createElementNS(SVG, "text");
    t.setAttribute("x", String(x));
    t.setAttribute("y", String(y));
    t.setAttribute("text-anchor", anchor);
    t.setAttribute("class", "measx-label");
    t.textContent = text;
    svg.append(t);
  };
  label(2, 11, fmtMeas(p.max, unit));
  label(2, h - 3, fmtMeas(p.min, unit));
  label(w - 2, h - 3, `step 1..${ys.length}`, "end");
  return svg;
}

/** The .four / THD tables of the run's log. */
export function fourTables(blocks: FourBlock[]): HTMLElement {
  const box = el("div", "measx-four");
  const MAX = 20;
  for (const b of blocks.slice(0, MAX)) {
    const t = el("table", "measx-four-table");
    const pf = b.pf !== undefined ? `, PF ${fmtMeas(b.pf)}` : "";
    t.createCaption().textContent = `Fourier components of ${b.trace}: THD ${fmtMeas(b.thd)} %, DC ${fmtMeas(b.dc)}${pf}${b.periods ? `, N-Period ${b.periods}` : ""}`;
    const hr = t.createTHead().insertRow();
    for (const s of ["H", "Frequency", "Magnitude", "Normalized", "Phase", "Norm. phase"]) hr.append(el("th", "", s));
    const body = t.createTBody();
    for (const r of b.rows) {
      const tr = body.insertRow();
      for (const s of [String(r.n), fmtMeas(r.freq, "Hz"), fmtMeas(r.mag), fmtMeas(r.norm), fmtMeas(r.phase, "°"), fmtMeas(r.normPhase, "°")]) tr.insertCell().textContent = s;
    }
    box.append(t);
  }
  if (blocks.length > MAX) box.append(el("div", "measx-empty", `${blocks.length - MAX} more .four blocks in the Log`));
  return box;
}
