import type { RawPlot } from "fastspice";
import { buckMargins, type Point, type Spec } from "./studies.ts";

export const fmt = (n: number) => Number(n.toPrecision(5)).toString();
export const el = (id: string) => document.getElementById(id)!;
export type Trace = { samples: [number, number][]; axis: string; unit: string; log: boolean };
export function extract(s: Spec, w: RawPlot): Trace {
  const idx = w.variables.findIndex((v) => v.name.toLowerCase() === s.trace.toLowerCase());
  if (idx < 0) throw Error("Trace not found: " + s.trace + ". Choose a saved trace such as V(out).");
  const tran = w.variables[0].name.toLowerCase() === "time";
  const rc = ["rc-timing", "monte-carlo"].includes(s.slug);
  const buck = s.slug === "buck-converter";
  const samples: [number, number][] = [];
  // Show the last four measured switching periods in either settling window.
  const end = s.endMs ?? 3;
  const start = buck ? w.x.findIndex((t) => t >= (end - 0.02) / 1000) : 0;
  if (start < 0) throw Error("Missing switching periods");
  const stride = Math.max(1, Math.floor((w.x.length - start) / 1200));
  for (let i = start; i < w.x.length; i += stride) {
    const t = w.x[i];
    if (buck && t > end / 1000) break;
    const x = tran ? t * 1e6 - (rc ? 1 : buck ? end * 1000 - 20 : 0) : t;
    if (rc && x < 0) continue;
    const v = w.columns[idx][i];
    const y = w.imag ? 20 * Math.log10(Math.max(1e-15, Math.hypot(v, w.imag[idx][i]))) : v;
    if (Number.isFinite(x) && Number.isFinite(y) && (!w.complex || x > 0)) samples.push([x, y]);
  }
  if (!samples.length) throw Error("No numeric samples for " + s.trace);
  return {
    samples,
    axis: tran ? (buck ? `µs from ${end - 0.02} ms` : "µs") : w.complex ? "Hz" : w.variables[0].name,
    unit: w.complex ? "dB" : s.trace.toLowerCase().startsWith("i(") ? "A" : "V",
    log: w.complex,
  };
}

export function plot(s: Spec, show?: Trace, ref?: Trace) {
  const axes = el("axes");
  axes.replaceChildren();
  for (const name of ["wave", "guide", "band", "overlay"]) el(name).removeAttribute("d");
  el("sample").setAttribute("visibility", "hidden");
  const rc = ["rc-timing", "monte-carlo"].includes(s.slug);
  const all = [...(show?.samples ?? []), ...(ref?.samples ?? [])];
  const log = show?.log ?? false;
  const xs = all.map(([x]) => (log ? Math.log10(x) : x)),
    ys = all.map(([, y]) => y);
  const buck = s.slug === "buck-converter";
  const x0 = rc || buck || !xs.length ? 0 : Math.min(...xs),
    x1 = rc ? 300 : buck ? 20 : !xs.length ? 1 : Math.max(...xs);
  let y0 = rc || !ys.length ? 0 : Math.min(...ys),
    y1 = rc || !ys.length ? 1 : Math.max(...ys);
  const margin = rc ? 0 : (y1 - y0 || 1) * 0.07;
  y0 -= margin;
  y1 += margin;
  const X = (x: number) => 47 + (340 * (x - x0)) / (x1 - x0 || 1);
  const Y = (v: number) => 211 - (194 * (v - y0)) / (y1 - y0 || 1);
  function node(tag: string, attrs: Record<string, string | number>, label?: string) {
    const n = document.createElementNS("http://www.w3.org/2000/svg", tag);
    for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, String(v));
    if (label) n.textContent = label;
    axes.append(n);
  }
  const short = (n: number) => (Math.abs(n) < 1e-12 ? "0" : Number(n.toPrecision(4)).toString());
  for (let i = 0; i <= 4; i++) {
    const y = 211 - i * 48.5,
      x = 47 + i * 85;
    node("path", { stroke: "#304865", d: "M47 " + y + "H387M" + x + " 17V211" });
    if (!show) continue;
    const a = x0 + ((x1 - x0) * i) / 4;
    node("text", { x: 41, y: y + 4, "text-anchor": "end" }, short(y0 + ((y1 - y0) * i) / 4));
    node("text", { x, y: 230, "text-anchor": i === 4 ? "end" : "middle" }, short(log ? 10 ** a : a));
  }
  if (!show) {
    node("text", { x: 217, y: 116, "text-anchor": "middle" }, "Run to inspect the response");
    return;
  }
  const line = (t: Trace) =>
    "M" + t.samples.map(([x, y]) => X(log ? Math.log10(x) : x).toFixed(2) + "," + Y(y).toFixed(2)).join(" L");
  el("wave").setAttribute("d", line(show));
  if (ref) el("overlay").setAttribute("d", line(ref));
  if (rc) {
    const high = Y(Math.min(1, s.target + s.tolerance)),
      low = Y(Math.max(0, s.target - s.tolerance));
    el("band").setAttribute("d", `M47 ${high}H387V${low}H47Z`);
    el("guide").setAttribute("d", `M47 ${Y(s.target)}H387M${X(100)} 17V211`);
  }
}
export function heatmap(
  s: Spec,
  points: Map<number, Point>,
  cols: number,
  rows: number,
  best?: Point,
  selected?: Point,
) {
  const ctx = (el("grid") as HTMLCanvasElement).getContext("2d")!;
  const dx = 1000 / cols,
    dy = 600 / rows;
  ctx.clearRect(0, 0, 1000, 600);
  const buck = s.slug === "buck-converter";
  let min = Infinity,
    max = -Infinity;
  for (const p of points.values()) {
    min = Math.min(p.value, min);
    max = Math.max(p.value, max);
  }
  for (let i = 0; i < s.size; i++) {
    const p = points.get(i);
    const x = (i % cols) * dx,
      y = (rows - 1 - Math.floor(i / cols)) * dy;
    const f = p ? Math.round((100 * (p.value - min)) / (max - min || 1)) / 100 : 0;
    ctx.fillStyle = !p
      ? "#233e5d"
      : p === best && (!buck || p.pass)
        ? "#ffd077"
        : p.pass
          ? `hsl(167 76% ${44 + f * 22}%)`
          : (buck ? buckMargins(s, p).voltage < 0 : s.goal === "target" ? p.value < s.target : f < 0.5)
            ? `hsl(212 83% ${30 + f * 43}%)`
            : `hsl(258 78% ${41 + f * 32}%)`;
    const gap = cols > 200 ? 0 : cols > 50 ? 1 : 3;
    ctx.fillRect(x + gap / 2, y + gap / 2, dx - gap, dy - gap);
  }
  for (const p of [buck && !best?.pass ? undefined : best, selected])
    if (p) {
      const x = (p.index % cols) * dx,
        y = (rows - 1 - Math.floor(p.index / cols)) * dy;
      ctx.lineWidth = cols > 50 ? 3 : 5;
      ctx.strokeStyle = p === selected ? "#fff" : "#ffd077";
      ctx.strokeRect(x, y, dx, dy);
    }
}
