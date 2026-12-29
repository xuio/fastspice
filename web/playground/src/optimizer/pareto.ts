import { el, fmt } from "./plots.ts";
import { dollars } from "./parts.ts";
import type { Point } from "./studies.ts";

export type Mode = "ripple" | "cost" | "budget";
const ripple = (p: Point) => 1000 * p.measures.ripple;
const cost = (p: Point) => p.parts!.cents / 100;
const efficiency = (p: Point) => p.value;
const axes = (mode: Mode) => ({
  x: mode === "ripple" ? ripple : cost,
  y: mode === "budget" ? ripple : efficiency,
  sign: mode === "budget" ? -1 : 1,
});

// Minimize x, then keep strict improvements in y. Exact ties share one
// plotted coordinate, with the lowest design index as its representative.
export function frontier(points: Point[], mode: Mode) {
  const { x, y, sign } = axes(mode);
  const sorted = points
    .filter((p) => p.pass)
    .sort((a, b) => x(a) - x(b) || sign * (y(b) - y(a)) || a.index - b.index);
  let best = -Infinity;
  return sorted.filter((p) => {
    const v = sign * y(p);
    if (v <= best) return false;
    best = v;
    return true;
  });
}

export function tradeoffs(points: Point[], current: Point | undefined, inspect: (p: Point) => void) {
  const feasible = points.filter((p) => p.pass);
  const select = el("axes-mode") as HTMLSelectElement;
  const parts = !!points[0]?.parts;
  if (!parts) select.value = "ripple";
  select.hidden = !parts;
  const mode = select.value as Mode;
  const graph = el("pareto"),
    list = el("shortlist");
  const scroll = list.scrollTop,
    focus = list.contains(document.activeElement);
  graph.onclick = null;
  el("trade").hidden = false;
  list.replaceChildren();
  graph.replaceChildren();
  graph.toggleAttribute("hidden", !feasible.length);
  if (!feasible.length) {
    el("frontier").textContent = "No qualifying designs. Relax a limit to compare tradeoffs.";
    return;
  }
  const front = frontier(feasible, mode);
  const { x, y } = axes(mode);
  function scale(f: (p: Point) => number, start: number, end: number) {
    const values = feasible.map(f);
    const lo = Math.min(...values),
      hi = Math.max(...values);
    const margin = hi === lo ? Math.abs(lo) * 0.02 || 0.01 : (hi - lo) * 0.07;
    const low = lo - margin,
      span = hi - lo + 2 * margin;
    return {
      pos: (p: Point) => start + ((end - start) * (f(p) - low)) / span,
      tick: (i: number) => fmt(low + (i * span) / 4),
    };
  }
  const X = scale(x, 62, 444),
    Y = scale(y, 182, 32);
  let svg = `<text x="12" y="13">${mode === "budget" ? "Ripple (mV)" : "Efficiency (%)"}</text>
 <text x="254" y="223" text-anchor="middle">${mode === "ripple" ? "Ripple (mV p-p)" : "L1 + C1 cost (USD)"}</text>`;
  for (let i = 0; i < 5; i++) {
    const a = 62 + i * 95.5,
      b = 182 - i * 37.5;
    svg += `<path d="M62 ${b}H444M${a} 32V182" stroke="var(--line)"/>
   <text x="54" y="${b + 4}" text-anchor="end">${Y.tick(i)}</text>
   <text x="${a}" y="201" text-anchor="${i === 4 ? "end" : "middle"}">${X.tick(i)}</text>`;
  }
  const pos = (p: Point) => [X.pos(p), Y.pos(p)].map((v) => v.toFixed(2)).join(",");
  svg += `<path stroke="var(--muted)" stroke-opacity=".5" stroke-linecap="round" stroke-width="5" d="${feasible.map((p) => "M" + pos(p) + "h0.01").join("")}"/>
 <path stroke="var(--accent)" fill="none" stroke-width="2" d="M${front.map(pos).join("L")}"/>`;
  for (const p of front) svg += `<circle cx="${X.pos(p)}" cy="${Y.pos(p)}" r="4" fill="var(--accent)"/>`;
  if (current?.pass)
    svg += `<circle cx="${X.pos(current)}" cy="${Y.pos(current)}" r="7" stroke="var(--fg)" fill="none" stroke-width="2"/>`;
  graph.innerHTML = svg;
  graph.onclick = (e) => {
    const matrix = (graph as unknown as SVGSVGElement).getScreenCTM();
    if (!matrix) return;
    const at = new DOMPoint(e.clientX, e.clientY).matrixTransform(matrix.inverse());
    const distance = (p: Point) => Math.hypot(X.pos(p) - at.x, Y.pos(p) - at.y);
    const nearest = feasible.reduce((a, b) => (distance(a) < distance(b) ? a : b));
    if (distance(nearest) < 16) inspect(nearest);
  };
  el("frontier").textContent =
    `${feasible.length} passing · ${front.length} Pareto points in blue. Select a point to inspect it.`;
  for (const p of front) {
    const button = document.createElement("button");
    button.type = "button";
    button.setAttribute("aria-pressed", String(p === current));
    const title = document.createElement("strong");
    title.textContent = `#${p.index + 1}   ${p.value.toFixed(3)}%  ·  ${ripple(p).toFixed(3)} mV`;
    const sub = document.createElement("span");
    sub.textContent = p.parts
      ? `${p.parts.l.value} µH · ${p.parts.c.value} µF · ${dollars(p.parts.cents)}`
      : `${fmt(p.x)} ns · ${fmt(p.y)} µH`;
    button.append(title, sub);
    button.onclick = () => inspect(p);
    list.append(button);
  }
  list.scrollTop = scroll;
  if (focus) list.querySelector<HTMLButtonElement>('[aria-pressed="true"]')?.focus({ preventScroll: true });
}
