// "Settled?" hint: after a finished transient, the engine's settle analysis (fs-analysis,
// `fastspice analyze settle` with its defaults) on the shown traces; a toolbar badge says whether
// the final cycles are settled. Shown only when a period was found (a non-periodic run gets none).
import type { RawPlot } from "fastspice";
import { settledHint } from "./analyze";
import type { ViewerHost } from "./adapter";
import { eng } from "./chart";
import { parseStepRef } from "./math";

/** Most traces judged (the first shown ones). */
const MAX_TRACES = 4;

export function createSettledHint(h: ViewerHost, open: () => void): { el: HTMLElement; update(p: RawPlot | null): void } {
  const el = document.createElement("button");
  el.type = "button";
  el.className = "fsv-badge fsv-settled";
  el.hidden = true;
  el.addEventListener("click", open);
  let abort: AbortController | null = null;
  let gen = 0;
  function update(p: RawPlot | null): void {
    abort?.abort();
    abort = null;
    const g = ++gen;
    el.hidden = true;
    if (!p || !p.points || p.complex || p.variables[0]?.type !== "time" || !h.analyze) return;
    const raw = new Map(p.variables.slice(1).map((v) => [v.name.toLowerCase(), v.name]));
    const signals = [...new Set(h.scope.traces.map((t) => raw.get(parseStepRef(t).name.toLowerCase())).filter((n): n is string => !!n))].slice(0, MAX_TRACES);
    if (!signals.length) return;
    const job = h.analyze("settle", { signals }, (abort = new AbortController()).signal);
    if (!job) return;
    job.then(
      (rep) => {
        if (g !== gen) return;
        const hint = settledHint(rep, eng);
        if (!hint) return;
        el.textContent = hint.text;
        el.title = hint.title;
        el.classList.toggle("fsv-badge-ok", hint.state === "settled");
        el.classList.toggle("fsv-badge-warn", hint.state === "unsettled");
        el.hidden = false;
      },
      () => {}, // no hint on an error (a cancelled or failed analysis says nothing about settling)
    );
  }
  return { el, update };
}
