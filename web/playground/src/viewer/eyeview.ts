// The eye diagrams of the Analyze view: one density picture per run and signal with the
// mask, the sampling point and the threshold drawn over it (geometry and colours: eyeplot.ts).
import type { EyeReport } from "fastspice";
import { numbersIn } from "./analyze";
import { EYE_DECADES, EYE_X, eyeLevels, eyeOverlay, eyePixels } from "./eyeplot";
import { ramp } from "./ramp";

const NS = "http://www.w3.org/2000/svg";

const svgEl = (tag: string, attrs: Record<string, string>): SVGElement => {
  const e = document.createElementNS(NS, tag);
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v);
  return e;
};

const div = (cls: string, texts: string[]): HTMLElement => {
  const d = document.createElement("div");
  d.className = cls;
  d.append(...texts.map((t) => Object.assign(document.createElement("span"), { textContent: t })));
  return d;
};

/** One figure per run and signal that has a grid. */
export function eyeFigures(rep: EyeReport, eng: (v: number, unit: string) => string): HTMLElement[] {
  const out: HTMLElement[] = [];
  const eq = rep.options.equalizer;
  for (const run of rep.runs) {
    for (const s of run.signals) {
      const g = s.grid;
      const over = eyeOverlay(s);
      if (!g?.values || !over || s.ui == null) continue;
      const c = document.createElement("canvas");
      c.width = g.time_bins;
      c.height = g.level_bins;
      const cx = c.getContext("2d");
      if (!cx) continue;
      const img = cx.createImageData(c.width, c.height);
      img.data.set(eyePixels(g.values, g.time_bins, g.level_bins, ramp));
      cx.putImageData(img, 0, 0);
      const svg = svgEl("svg", { viewBox: "0 0 100 100", preserveAspectRatio: "none", "aria-hidden": "true" });
      for (const r of over.regions) {
        const p = svgEl("polygon", { points: r.points.map((q) => q.join(",")).join(" "), class: r.hit ? "fsv-eye-mask fsv-eye-hit" : "fsv-eye-mask" });
        const t = svgEl("title", {});
        t.textContent = `Mask ${r.name}: ${r.hit ? "hit" : "clear"}`;
        p.append(t);
        svg.append(p);
      }
      svg.append(svgEl("line", { x1: String(over.sample), x2: String(over.sample), y1: "0", y2: "100", class: "fsv-eye-line" }));
      if (over.threshold != null) svg.append(svgEl("line", { x1: "0", x2: "100", y1: String(over.threshold), y2: String(over.threshold), class: "fsv-eye-line" }));
      const plot = document.createElement("div");
      plot.className = "fsv-eye-plot";
      plot.append(c, svg);
      const box = document.createElement("div");
      box.className = "fsv-eye";
      const [a, b] = EYE_X;
      box.append(
        div("fsv-eye-y", eyeLevels(g.level_lo, g.level_hi).map((v) => eng(v, s.unit))),
        plot,
        div("fsv-eye-x", [0, 1, 2, 3, 4].map((i) => `${a + ((b - a) * i) / 4} UI`)),
      );
      const name = `${s.name}${rep.runs.length > 1 ? ` run ${run.step}${run.label ? ` (${run.label})` : ""}` : ""}`;
      const mask = s.mask ? `; mask ${s.mask.pass ? "passes" : `hit by ${s.mask.hits} of ${s.mask.bits} bits`}` : "";
      const cap = `${name}: ${s.bits} bits, 1 UI = ${eng(s.ui, "s")}; colour: share of the time, ${EYE_DECADES} decades; dashed: sampling point and threshold${mask}`;
      const fig = document.createElement("figure");
      fig.className = "fsv-ana-fig";
      const fc = document.createElement("figcaption");
      fc.textContent = cap;
      fig.append(box, fc);
      if (eq) {
        const n = document.createElement("figcaption");
        n.className = "fsv-eye-own";
        n.textContent = `Behind your equaliser (${numbersIn(eq.settings, eng)}): ${eq.note}.`;
        fig.append(n);
      }
      c.setAttribute("role", "img");
      c.setAttribute("aria-label", `Eye diagram of ${cap}${eq ? `. ${eq.note}` : ""}`);
      out.push(fig);
    }
  }
  return out;
}
