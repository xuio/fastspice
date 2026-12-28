import type { RawPlot, StabilityRun } from "fastspice";

export type Metric = [string, string, boolean?];
export const fixed = (n: number | null | undefined, unit: string, digits = 1) =>
  n != null && Number.isFinite(n) ? n.toFixed(digits) + unit : "—";
function frequency(n?: number | null) {
  if (n == null) return "—";
  const i = Math.max(0, Math.min(3, Math.floor(Math.log10(n) / 3)));
  return Number((n / 1000 ** i).toPrecision(4)) + " " + ["Hz", "kHz", "MHz", "GHz"][i];
}
export function metrics(...items: Metric[]) {
  document.getElementById("metrics")!.replaceChildren(
    ...items.map(([name, value, pass]) => {
      const d = document.createElement("div"),
        s = document.createElement("span"),
        b = document.createElement("strong");
      s.textContent = name;
      b.textContent = value;
      if (pass != null) b.dataset.pass = String(pass);
      d.append(s, b);
      return d;
    }),
  );
}
type Sample = { re: number; im: number; db: number; phase: number };
export function response(plot: RawPlot, signal: string): Sample[] {
  const idx = plot.variables.findIndex((v) => v.name.toLowerCase() === signal.toLowerCase());
  if (idx < 0 || !plot.imag || !plot.x.length) throw Error("Missing AC trace " + signal);
  let last = 0;
  return Array.from(plot.columns[idx], (re, i) => {
    const im = plot.imag![idx][i];
    if (!Number.isFinite(re) || !Number.isFinite(im)) throw Error("Invalid AC sample");
    let phase = (Math.atan2(im, re) * 180) / Math.PI;
    phase += 360 * Math.round((last - phase) / 360);
    last = phase;
    return { re, im, phase, db: 20 * Math.log10(Math.max(1e-15, Math.hypot(re, im))) };
  });
}
export function impedance({ re, im }: Sample) {
  const d = (1 - re) ** 2 + im ** 2;
  if (d < 1e-15) return "Open circuit";
  return (
    fixed((50 * (1 - re ** 2 - im ** 2)) / d, "") +
    (im >= 0 ? " + j" : " − j") +
    fixed(Math.abs((100 * im) / d), " Ω")
  );
}

const teal = "#47e3cb",
  violet = "#b4a1ff";
const line = (pts: string, color: string) =>
  '<polyline points="' +
  pts +
  '" fill="none" stroke="' +
  color +
  '" stroke-width="2" vector-effect="non-scaling-stroke"/>';
const marker = (color: string) =>
  '<circle class="marker" r="5" fill="' + color + '" stroke="#0c1c31" stroke-width="2"/>';
const ticks = (count: number, fn: (i: number) => string) => Array.from({ length: count }, (_, i) => fn(i)).join("");
function localPoint(svg: SVGSVGElement, ev: MouseEvent) {
  return new DOMPoint(ev.clientX, ev.clientY).matrixTransform(svg.getScreenCTM()!.inverse());
}
type Series = { label: string; values: number[]; color: string };
type Cursor = (i: number) => void;

// Frequency response on a log axis. All labels are local literals or numeric
// measurements. The imported Touchstone filename and comments never enter SVG.
function curves(parent: HTMLElement, f: Float64Array, series: Series[], select: Cursor): Cursor {
  const min = Math.floor(Math.min(0, ...series.flatMap((s) => s.values)) / 10) * 10;
  const max = Math.max(min + 10, Math.ceil(Math.max(0, ...series.flatMap((s) => s.values)) / 10) * 10);
  const W = 500,
    H = 206,
    span = Math.log(f[f.length - 1] / f[0]) || 1;
  const x = (i: number) => 52 + (W * Math.log(f[i] / f[0])) / span;
  const y = (n: number) => 16 + (H * (max - n)) / (max - min);
  const el = document.createElement("div");
  el.innerHTML =
    '<div class="legend">' +
    series.map((s) => '<b style="color:' + s.color + '">' + s.label + "</b>").join("") +
    "</div>" +
    '<svg class="curves sweep-plot" viewBox="0 0 604 259" role="img" aria-label="' +
    series.map((s) => s.label).join(" and ") +
    ' against frequency">' +
    ticks(6, (i) => {
      const v = min + ((max - min) * i) / 5;
      return `<path stroke="${v === 0 ? "#627995" : "#2b425f"}" d="M52 ${y(v)}h${W}"/><text x="43" y="${y(v) + 4}" text-anchor="end">${+v.toFixed(1)}</text>`;
    }) +
    ticks(5, (i) => {
      const pos = 52 + (W * i) / 4;
      return `<path stroke="#2b425f" d="M${pos} 16v${H}"/><text x="${pos}" y="245" text-anchor="middle">${frequency(f[0] * Math.exp((span * i) / 4))}</text>`;
    }) +
    series.map((s) => line(s.values.map((n, i) => x(i) + "," + y(n)).join(" "), s.color)).join("") +
    '<path class="guide" stroke="#9ebad5" stroke-dasharray="4 4"/>' +
    series.map((s) => marker(s.color)).join("") +
    "</svg>";
  parent.append(el);
  const svg = el.querySelector("svg")!;
  svg.onclick = (ev) => {
    const target = localPoint(svg, ev).x;
    select(nearest(f.length, (i) => Math.abs(x(i) - target)));
  };
  return (i) => {
    svg.querySelector(".guide")!.setAttribute("d", "M" + x(i) + " 16v" + H);
    svg
      .querySelectorAll(".marker")
      .forEach((m, j) => m.setAttribute("transform", "translate(" + x(i) + " " + y(series[j].values[i]) + ")"));
  };
}
function nearest(n: number, distance: (i: number) => number) {
  let index = 0,
    d = Infinity;
  for (let i = 0; i < n; i++) {
    const v = distance(i);
    if (v < d) {
      d = v;
      index = i;
    }
  }
  return index;
}
function smith(parent: HTMLElement, data: Sample[], select: Cursor): Cursor {
  const x = (i: number) => 180 + 158 * data[i].re,
    y = (i: number) => 180 - 158 * data[i].im;
  const circle = (a: number, b: number, r: number) =>
    `<circle cx="${180 + 158 * a}" cy="${180 - 158 * b}" r="${158 * r}"/>`;
  const grid = [0.2, 0.5, 1, 2, 5];
  const unit = circle(0, 0, 1);
  const el = document.createElement("div");
  el.innerHTML = `<h2>Smith chart · S11</h2>
  <svg class="smith" viewBox="0 0 360 360" role="img" aria-label="Input reflection coefficient on a 50 ohm Smith chart">
    <defs><clipPath id="disk">${unit}</clipPath></defs>
    <g fill="none" stroke="#6582a6">${unit}<path d="M22 180h316"/></g>
    <g clip-path="url(#disk)" stroke="#385476" fill="none">
      ${grid.map((r) => circle(r / (1 + r), 0, 1 / (1 + r)) + circle(1, 1 / r, 1 / r) + circle(1, -1 / r, 1 / r)).join("")}
    </g>
    <g text-anchor="middle"><text x="180" y="12">+jX</text><text x="180" y="357">−jX</text>
      ${[0, 0.2, 0.5, 1, 2, 5].map((r) => '<text x="' + (180 + (158 * (r - 1)) / (r + 1)) + '" y="196">' + r * 50 + "Ω</text>").join("")}</g>
    ${line(data.map((_, i) => x(i) + "," + y(i)).join(" "), teal)}${marker(teal)}
  </svg>`;
  parent.append(el);
  const svg = el.querySelector("svg")!;
  svg.onclick = (ev) => {
    const point = localPoint(svg, ev);
    select(nearest(data.length, (i) => Math.hypot(x(i) - point.x, y(i) - point.y)));
  };
  return (i) => svg.querySelector(".marker")!.setAttribute("transform", "translate(" + x(i) + " " + y(i) + ")");
}
function slider(el: HTMLElement, f: Float64Array, initial: number, build: (select: Cursor) => Cursor) {
  const label = document.createElement("label"),
    range = document.createElement("input"),
    value = document.createElement("span");
  label.className = "axis-label";
  range.type = "range";
  range.min = "0";
  range.max = String(f.length - 1);
  const update = build((i) => {
    range.value = String(i);
    range.dispatchEvent(new Event("input"));
  });
  range.oninput = () => {
    const i = +range.value;
    value.textContent = "Frequency · " + frequency(f[i]);
    range.setAttribute("aria-valuetext", frequency(f[i]));
    update(i);
  };
  label.append(value, range);
  el.append(label);
  range.value = String(initial);
  range.dispatchEvent(new Event("input"));
}
function powerRatio(db: number) {
  const percent = 100 * 10 ** (db / 10);
  return percent < 0.001 ? "<0.001%" : fixed(percent, "%", percent < 1 ? 3 : 1);
}

export function rfChart(el: HTMLElement, plot: RawPlot) {
  const a = response(plot, "s11(v1)"),
    b = response(plot, "s21(v1)");
  const split = document.createElement("div"),
    left = document.createElement("div"),
    info = document.createElement("p");
  el.append(split);
  split.className = "rf";
  split.append(left);
  slider(
    el,
    plot.x,
    nearest(a.length, (i) => a[i].db),
    (select) => {
      const plotCursor = curves(
        left,
        plot.x,
        [
          { label: "S11 · dB", values: a.map((p) => p.db), color: teal },
          { label: "S21 · dB", values: b.map((p) => p.db), color: violet },
        ],
        select,
      );
      const smithCursor = smith(split, a, select);
      info.className = "readout";
      left.append(info);
      return (i) => {
        plotCursor(i);
        smithCursor(i);
        metrics(
          ["S11", fixed(a[i].db, " dB")],
          ["S21", fixed(b[i].db, " dB")],
          ["Reflected", powerRatio(a[i].db)],
          ["Transmitted", powerRatio(b[i].db)],
        );
        info.textContent = "Input impedance · " + impedance(a[i]);
      };
    },
  );
}
export function loopChart(el: HTMLElement, plot: RawPlot, run: StabilityRun) {
  const a = response(plot, "loopgain(vp)"),
    loop = run.loop!;
  metrics(
    ["Phase margin", fixed(loop.phase_margin, "°"), run.pass],
    ["Gain margin", fixed(loop.gain_margin, " dB")],
    ["Unity gain", frequency(loop.crossover_freq)],
    ["Bandwidth", frequency(run.closed_loop?.bw_freq)],
  );
  const info = document.createElement("p");
  info.className = "readout";
  slider(
    el,
    plot.x,
    nearest(a.length, (i) => Math.abs(a[i].db)),
    (select) => {
      const gain = curves(
        el,
        plot.x,
        [{ label: "Loop gain · dB", values: a.map((p) => p.db), color: teal }],
        select,
      );
      const phase = curves(
        el,
        plot.x,
        [{ label: "Phase · degrees", values: a.map((p) => p.phase), color: violet }],
        select,
      );
      return (i) => {
        gain(i);
        phase(i);
        info.textContent =
          "At " + frequency(plot.x[i]) + " · " + fixed(a[i].db, " dB") + " · " + fixed(a[i].phase, "°");
      };
    },
  );
  el.append(info);
}
