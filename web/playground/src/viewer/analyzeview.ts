// The "Analyze" view: the engine's post-processing analyses (fs-analysis through
// Fastspice.analyze, the same as `fastspice analyze KIND`) on the finished run's .raw. One kind at
// a time, a few options per kind, the report as tables (analyze.ts), the spectrogram and the eye as images.
import type { AnalysisKind, AnalysisReports, EyeReport, RawPlot, StftReport } from "fastspice";
import { isHb, isRebuilt } from "../hb";
import { type AnaKind, buildOptions, cellText, familyOf, kindsFor, numbersIn, reportSections, verdictOf } from "./analyze";
import { eng, visibleX } from "./chart";
import { spiceNum } from "./command";
import { eyeFigures } from "./eyeview";
import { parseStepRef } from "./math";
import type { ViewerCtx } from "./index";
import { ramp } from "./ramp";
import { MAX_VAL } from "./settings";
import { noData, type View, viewTraces } from "./views";

/** The kinds this plot offers (.step statistics only with several runs). */
export function plotKinds(p: RawPlot): AnaKind[] {
  if (isRebuilt(p)) return [];
  // a .hb spectrum is no transfer function: only the statistics over the .step points
  return kindsFor(familyOf(p.variables, p.complex)).filter((k) => (k.id === "stats" ? p.steps.length > 1 : !isHb(p)));
}

const el = <K extends keyof HTMLElementTagNameMap>(tag: K, cls = "", text = ""): HTMLElementTagNameMap[K] => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text) e.textContent = text;
  return e;
};

export const ANALYZE_VIEW: View = {
  id: "analyze",
  label: "Analyze",
  available: (p) => plotKinds(p).length > 0,
  render(host, p, ctx) {
    const set = ctx.settings;
    const kinds = plotKinds(p);
    const kind = kinds.find((k) => k.id === set.analyzeKind) ?? kinds[0];
    const vals = (set.analyzeVals ??= {});
    const head = el("div", "fsv-view-head fsv-ana-head");
    const kindSel = el("select");
    kindSel.setAttribute("aria-label", "Analysis");
    for (const k of kinds) {
      const o = new Option(k.label, k.id);
      o.title = k.title;
      kindSel.add(o);
    }
    kindSel.value = kind.id;
    kindSel.title = kind.title;
    kindSel.addEventListener("change", () => {
      set.analyzeKind = kindSel.value;
      ctx.save();
      ctx.rerender();
    });
    head.append(kindSel);
    const inputs: [string, HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement][] = [];
    for (const f of kind.fields) {
      const key = `${kind.id}.${f.key}`;
      const lab = el("label", "field");
      lab.title = f.title;
      let inp: HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement;
      if (f.type === "choice") {
        inp = el("select");
        for (const [v, t] of f.choices ?? []) inp.add(new Option(t, v));
      } else if (f.type === "lines") {
        inp = el("textarea");
        inp.rows = 2;
        inp.cols = 34;
        inp.maxLength = MAX_VAL - 1;
        inp.placeholder = f.placeholder ?? "";
        inp.spellcheck = false;
      } else {
        inp = el("input");
        inp.type = "text";
        inp.size = f.type === "text" ? 14 : 7;
        inp.placeholder = f.placeholder ?? "";
        inp.spellcheck = false;
      }
      inp.value = vals[key] ?? "";
      inputs.push([key, inp]);
      lab.append(`${f.label} `, inp);
      head.append(lab);
    }
    const timeX = familyOf(p.variables, p.complex) === "time" && kind.window;
    const range = el("select");
    range.add(new Option("Visible x range", "visible"));
    range.add(new Option("Whole run", "all"));
    range.value = set.analyzeRange ?? "all";
    if (timeX) head.append(range);
    const go = el("button", "", "Analyse");
    go.type = "button";
    go.title = "Run the analysis with these options (Enter in a field does the same)";
    head.append(go);
    host.append(head);
    const status = el("div", "fsv-ana-status");
    const body = el("div", "fsv-ana-body");
    host.append(status, body);

    let abort: AbortController | null = null;
    let gen = 0;
    const run = () => {
      for (const [k, i] of inputs) {
        if (i.value.trim()) vals[k] = i.value.trim();
        else delete vals[k];
      }
      set.analyzeRange = range.value === "visible" ? "visible" : "all";
      ctx.save();
      abort?.abort();
      abort = null;
      const g = ++gen;
      body.replaceChildren();
      status.replaceChildren();
      const say = (text: string, cls = "fsv-empty") => body.replaceChildren(el("div", cls, text));
      // raw traces only (an expression is not in the .raw); "V(x)@2" names run 2 of V(x)
      const rawName = new Map(p.variables.slice(1).map((v) => [v.name.toLowerCase(), v.name]));
      const traces: string[] = [];
      const skipped: string[] = [];
      for (const t of viewTraces(ctx)) {
        const n = rawName.get(parseStepRef(t).name.toLowerCase());
        if (n && !traces.includes(n)) traces.push(n);
        else if (!n) skipped.push(t);
      }
      const runs = p.steps.length;
      const shown = Array.from({ length: runs }, (_, i) => i).filter((i) => !ctx.steps.hidden.has(i));
      if (runs > 1 && !shown.length) return say("No run shown.");
      const steps = runs > 1 && shown.length < runs ? shown.map((i) => i + 1) : undefined;
      let win: [number, number] | null = null;
      if (timeX && range.value === "visible") {
        const v = ctx.visibleX?.() ?? (ctx.h.scope.chart ? visibleX(ctx.h.scope.chart) : null);
        if (v && Number.isFinite(v[0]) && Number.isFinite(v[1]) && v[1] > v[0]) win = v;
      }
      const parsed = buildOptions(kind.id, vals_of(kind.id), traces, win, steps, spiceNum);
      if ("error" in parsed) return say(parsed.error);
      const job = ctx.h.analyze?.(parsed.kind, parsed.opts, (abort = new AbortController()).signal);
      if (!job) return say("The analyses read the finished run's .raw: they show when the run ends.");
      const wait = el("span", "fsv-badge", `${kind.label}: analysing…`);
      status.append(wait);
      if (skipped.length) status.append(el("span", "fsv-ana-note", `Not analysed (not in the .raw): ${skipped.join(", ")}`));
      job.then(
        (rep) => {
          if (g !== gen) return;
          wait.remove();
          show(rep);
        },
        (e: unknown) => {
          if (g !== gen) return;
          wait.remove();
          if (e instanceof Error && e.name === "CancelledError") return;
          say(`${kind.label}: ${numbersIn(e instanceof Error ? e.message : String(e), eng)}`, "fsv-empty fsv-ana-error");
        },
      );
    };
    const vals_of = (id: string): Record<string, string> => {
      const o: Record<string, string> = {};
      for (const [k, v] of Object.entries(vals)) if (k.startsWith(`${id}.`)) o[k.slice(id.length + 1)] = v;
      return o;
    };
    const show = (rep: AnalysisReports[AnalysisKind]) => {
      const v = verdictOf(rep);
      if (v.text) {
        const b = el("span", `fsv-badge ${v.ok === true ? "fsv-badge-ok" : v.ok === false ? "fsv-badge-warn" : ""}`, v.text);
        status.prepend(b);
      }
      if ((rep as { kind: string }).kind === "stft") body.append(...spectrograms(rep as StftReport));
      if ((rep as { kind: string }).kind === "eye") body.append(...eyeFigures(rep as EyeReport, eng));
      for (const sec of reportSections(rep)) {
        if (!sec.tables.length && !sec.notices.length && !sec.error) continue;
        const s = el("section", "fsv-ana-sec");
        const h = el("h4", "", sec.title);
        if (sec.status === "failed") h.append(" ", el("span", "fsv-badge fsv-badge-warn", "failed"));
        s.append(h);
        if (sec.error) s.append(el("div", "fsv-ana-error", numbersIn(sec.error, eng)));
        for (const n of sec.notices) s.append(el("div", "fsv-ana-note", numbersIn(n, eng)));
        for (const t of sec.tables) {
          const tb = el("table", "fsv-mtable fsv-ana-table");
          if (t.caption) tb.createCaption().textContent = t.caption;
          if (t.head.some((x) => x)) {
            const tr = tb.createTHead().insertRow();
            for (const hcell of t.head) tr.append(el("th", "", hcell));
          }
          const tbody = tb.createTBody();
          for (const r of t.rows) {
            const tr = tbody.insertRow();
            const th = el("th", "", r.name);
            th.scope = "row";
            tr.append(th);
            // the field name (for the unit) is the row header or the column header
            r.cells.forEach((c, i) => tr.append(el("td", "", cellText(c, t.byField ? r.name : t.head[i + 1], eng))));
          }
          s.append(tb);
        }
        body.append(s);
      }
    };
    go.addEventListener("click", run);
    for (const [, i] of inputs) {
      i.addEventListener("keydown", (e) => {
        const k = e as KeyboardEvent;
        // in a field of several lines Enter is a new line
        if (k.key === "Enter" && (!(i instanceof HTMLTextAreaElement) || k.ctrlKey || k.metaKey)) run();
      });
      if (i instanceof HTMLSelectElement) i.addEventListener("change", run);
    }
    range.addEventListener("change", run);
    // a run-picker change re-runs the analysis on the shown runs
    const onRuns = () => run();
    ctx.onRuns.add(onRuns);
    if (!kinds.length) return noData(host, "No analysis for this result.");
    run();
    return () => {
      gen++;
      abort?.abort();
      ctx.onRuns.delete(onRuns);
    };
  },
};

/** One spectrogram image per run and trace (time right, frequency up, dB colour). */
function spectrograms(rep: StftReport): HTMLElement[] {
  const out: HTMLElement[] = [];
  const bins = rep.options.bins ?? 0;
  const df = rep.options.df ?? 0;
  const k0 = rep.options.k0 ?? 0;
  for (const run of rep.runs) {
    const frames = run.frames ?? 0;
    for (const s of run.signals) {
      if (!s.grid || !frames || !bins) continue;
      let max = -Infinity;
      for (const x of s.grid) if (Number.isFinite(x) && x > max) max = x;
      const lo = max - 80;
      const c = document.createElement("canvas");
      c.width = frames;
      c.height = bins;
      c.className = "fsv-ana-spec";
      const g = c.getContext("2d");
      if (!g) continue;
      const img = g.createImageData(frames, bins);
      for (let f = 0; f < frames; f++) {
        for (let b = 0; b < bins; b++) {
          const x = s.grid[f * bins + b];
          const u = Number.isFinite(x) ? Math.min(1, Math.max(0, (x - lo) / 80)) : 0;
          const [r, gg, bb] = ramp(u);
          const i = ((bins - 1 - b) * frames + f) * 4;
          img.data[i] = r;
          img.data[i + 1] = gg;
          img.data[i + 2] = bb;
          img.data[i + 3] = 255;
        }
      }
      g.putImageData(img, 0, 0);
      const fig = el("figure", "fsv-ana-fig");
      const t0 = run.t?.[0];
      const t1 = run.t?.[frames - 1];
      const cap = `${s.name}${rep.runs.length > 1 ? ` run ${run.step}` : ""}: ${t0 != null && t1 != null ? `${eng(t0, "s")} to ${eng(t1, "s")}` : ""}, ${eng(k0 * df, "Hz")} (bottom) to ${eng((k0 + bins - 1) * df, "Hz")} (top), ${Number(lo.toPrecision(3))} to ${Number(max.toPrecision(3))} dB`;
      fig.append(c, el("figcaption", "", cap));
      c.setAttribute("role", "img");
      c.setAttribute("aria-label", `Spectrogram of ${cap}`);
      out.push(fig);
    }
  }
  return out;
}
