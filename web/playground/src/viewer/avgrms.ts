// Ctrl/Cmd-click a trace label -> average and RMS over the visible x range.
// LTspice integration rule: the trace is piecewise linear between samples (see math.ts avgRms);
// RMS is shown for voltages and currents, the integral for anything else.
import type uPlot from "uplot";
import type { Scope } from "../plot";
import { eng, seriesInfo, visibleX } from "./chart";
import { avgRms } from "./math";

/** Result text for series i of chart u over its visible x range, or null. */
export function avgRmsText(u: uPlot, i: number, scope: Scope): string | null {
  if (u.data[0] == null) return null; // mode-2 (x-y) chart: no x axis to integrate over
  const info = seriesInfo(u, i, scope);
  const [lo, hi] = visibleX(u);
  const r = avgRms(u.data[0] as ArrayLike<number>, u.data[i] as ArrayLike<number | null>, lo, hi);
  if (!r) return null;
  const unit = info.unit;
  const xu = scope.varUnit(0).unit ?? "";
  const run = info.step != null ? ` (run ${info.step + 1})` : "";
  const lines = [`${info.name}${run}`, `Interval: ${eng(r.x0, xu)} to ${eng(r.x1, xu)}`, `Average: ${eng(r.avg, unit)}`];
  if (unit === "V" || unit === "A") lines.push(`RMS: ${eng(r.rms, unit)}`);
  else lines.push(`Integral: ${eng(r.integral)}`);
  return lines.join("\n");
}

/** Attach the Ctrl/Cmd-click handler to a chart's legend. Returns a detach function. */
export function attachAvgRms(u: uPlot, scope: Scope): () => void {
  const legend = u.root.querySelector<HTMLElement>(".u-legend");
  if (!legend) return () => {};
  let box: HTMLDivElement | null = null;
  const show = (i: number) => {
    const text = avgRmsText(u, i, scope);
    if (!text) return;
    box?.remove();
    box = document.createElement("div");
    box.className = "fsv-avgbox";
    box.setAttribute("role", "status");
    const pre = document.createElement("pre");
    pre.textContent = text;
    const close = document.createElement("button");
    close.type = "button";
    close.textContent = "×";
    close.setAttribute("aria-label", "Close");
    close.addEventListener("click", () => {
      box?.remove();
      box = null;
    });
    box.append(close, pre);
    u.root.append(box);
  };
  const seriesOf = (e: Event): number => {
    const tr = (e.target as HTMLElement).closest("tr.u-series");
    if (!tr || !tr.parentElement) return -1;
    return Array.prototype.indexOf.call(tr.parentElement.children, tr);
  };
  const onClick = (e: MouseEvent) => {
    if (!(e.ctrlKey || e.metaKey)) return;
    const i = seriesOf(e);
    if (i < 1) return;
    // Capture phase on the legend: stop uPlot's own click (which would hide the trace).
    e.preventDefault();
    e.stopPropagation();
    show(i);
  };
  // macOS turns Ctrl-click into a context-menu event.
  const onMenu = (e: MouseEvent) => {
    if (e.ctrlKey) onClick(e);
  };
  legend.addEventListener("click", onClick, true);
  legend.addEventListener("contextmenu", onMenu, true);
  legend.title = "Ctrl/Cmd-click a trace: average and RMS over the visible range";
  return () => {
    legend.removeEventListener("click", onClick, true);
    legend.removeEventListener("contextmenu", onMenu, true);
    box?.remove();
  };
}
