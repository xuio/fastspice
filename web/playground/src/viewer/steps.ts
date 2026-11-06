// .step run picker (run tabs). Names each run from the .log (".step rl=1000" lines), shows the
// parameter values in the legend, and selects / highlights / hides runs on every chart.
// (`V(out)@3` for one run lives in at.ts / expr.ts.)
import type { RawPlot } from "fastspice";
import type uPlot from "uplot";
import type { Scope } from "../plot";
import { seriesInfo, stepRanges } from "./chart";
import { parseRunList, parseStepLabels } from "./math";
import { activeRunTab, legendRow, RUN_TABS_MAX, type RunTab, type RunTabMemo, selectRunTab, shownRuns, type StepState, tabKeyMove } from "./runstate";

export { legendRow, measColumns, shownRuns, type StepState, updateRuns } from "./runstate";

/** Run labels: "#2 rl=2000" (or "#2" when there is no .step name for it). */
export function runLabels(p: RawPlot, names: string[]): string[] {
  return stepRanges(p).map((_, i) => (names[i] ? `#${i + 1} ${names[i]}` : `#${i + 1}`));
}

/** Run names from a .log (".step rl=1000" lines). */
export function logStepNames(log: string): string[] {
  return parseStepLabels(log);
}

/** Apply the run state to a chart: show/hide, highlight, and run names in the legend. */
export function applySteps(u: uPlot, scope: Scope, labels: string[], st: StepState): void {
  if (labels.length < 2) return;
  const rows = u.root.querySelectorAll<HTMLElement>(".u-legend tr.u-series");
  let changed = false;
  for (let i = 1; i < u.series.length; i++) {
    const info = seriesInfo(u, i, scope);
    if (info.step == null) continue;
    const s = u.series[i] as uPlot.Series & { alpha?: number; _fsvW?: number };
    const show = !st.hidden.has(info.step);
    if (s.show !== show) u.setSeries(i, { show });
    s._fsvW ??= s.width ?? 1;
    const hl = st.highlight;
    const width = hl === info.step ? s._fsvW * 2.2 : s._fsvW;
    const alpha = hl == null || hl === info.step ? 1 : 0.25;
    if (s.width !== width || s.alpha !== alpha) {
      s.width = width;
      s.alpha = alpha;
      changed = true;
    }
    const row = rows[legendRow(u.series.length, rows.length, i)];
    // a hidden run leaves the legend (no struck-through rows that push the legend past its box)
    if (row && row.hidden === show) row.hidden = !show;
    const lab = row?.querySelector<HTMLElement>(".u-label");
    const want = `${info.name} ${labels[info.step] ?? `#${info.step + 1}`}`;
    if (lab && lab.textContent !== want) lab.textContent = want;
  }
  if (changed) u.redraw(true);
}

/**
 * The run tabs (were the run picker strip): "All" plus one tab per run with its
 * step label, above the plot. A run tab shows only that run on every chart and pane; All shows
 * the runs of the All menu (every run, or a custom selection: All / None / Invert, a run list
 * such as "1-10,25", per-run checkboxes). More than RUN_TABS_MAX runs get one run dropdown
 * instead of a tab each. `onChange` re-applies the state to every chart.
*/
export function renderRunPicker(el: HTMLElement, labels: string[], st: StepState, onChange: () => void, memo: RunTabMemo = {}): void {
  // a re-render (new runs while a run streams) keeps the menu's open/closed state
  const wasOpen = el.querySelector<HTMLDetailsElement>(".fsv-run-details")?.open;
  el.replaceChildren();
  el.hidden = labels.length < 2;
  if (el.hidden) return;
  const n = labels.length;
  const strip = document.createElement("div");
  strip.className = "fsv-runtabs";
  strip.setAttribute("role", "tablist");
  strip.setAttribute("aria-label", ".step runs");
  const tabs: HTMLButtonElement[] = [];
  const allCount = document.createElement("span");
  allCount.className = "fsv-runtab-count";
  const mkTab = (t: RunTab, text: string): HTMLButtonElement => {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "fsv-runtab";
    b.setAttribute("role", "tab");
    b.dataset.run = t === "all" ? "all" : String(t);
    const s = document.createElement("span");
    s.className = "fsv-runtab-label";
    s.textContent = text;
    b.append(s);
    b.title = t === "all" ? "Overlay the runs of the run menu (all runs, or the custom selection)" : `Show only run ${text} on every pane (Enter / click); hover highlights it`;
    b.addEventListener("click", () => pick(t));
    if (t !== "all") {
      b.addEventListener("mouseenter", () => setHl(t));
      b.addEventListener("mouseleave", () => setHl(null));
    }
    b.addEventListener("keydown", (e) => {
      const at = tabs.indexOf(b);
      const to = tabKeyMove(e.key, at, tabs.length);
      if (to === null) return;
      e.preventDefault();
      e.stopPropagation(); // not the plot's pan keys
      tabs[to].focus();
      tabs[to].scrollIntoView({ block: "nearest", inline: "nearest" });
    });
    tabs.push(b);
    strip.append(b);
    return b;
  };
  const allTab = mkTab("all", "All");
  allTab.append(allCount);
  // many runs: one dropdown instead of a tab each
  let runSel: HTMLSelectElement | null = null;
  if (n <= RUN_TABS_MAX) labels.forEach((text, i) => mkTab(i, text));
  else {
    runSel = document.createElement("select");
    runSel.className = "fsv-runtab-select";
    runSel.title = "Show only one run";
    runSel.setAttribute("aria-label", "Show only run");
    runSel.append(new Option("Run…", ""), ...labels.map((t, i) => new Option(t, String(i))));
    runSel.addEventListener("change", () => {
      if (runSel!.value !== "") pick(Number(runSel!.value));
    });
    strip.append(runSel);
  }
  const pick = (t: RunTab) => {
    selectRunTab(st, n, t, memo);
    sync();
  };
  const summary = document.createElement("div");
  summary.className = "fsv-run-summary";
  summary.setAttribute("aria-live", "polite");
  const boxes: HTMLInputElement[] = [];
  /** Show exactly these runs; runs that arrive later (a run still streaming) stay hidden. */
  const showOnly = (keep: Set<number>) => {
    labels.forEach((_, i) => (keep.has(i) ? st.hidden.delete(i) : st.hidden.add(i)));
    st.newHidden = true;
    memo.multi = null;
    sync();
  };
  const showAll = () => {
    st.hidden.clear();
    st.newHidden = false;
    memo.multi = null;
    sync();
  };
  const sync = () => {
    boxes.forEach((cb, i) => (cb.checked = !st.hidden.has(i)));
    const shown = shownRuns(st, n).length;
    const act = activeRunTab(st.hidden, n);
    tabs.forEach((b) => {
      const on = b.dataset.run === (act === "all" ? "all" : String(act));
      b.setAttribute("aria-selected", String(on));
      b.tabIndex = on ? 0 : -1;
      b.classList.toggle("active", on);
    });
    if (runSel) runSel.value = act === "all" ? "" : String(act);
    if (!tabs.some((b) => b.tabIndex === 0)) allTab.tabIndex = 0;
    allCount.textContent = act === "all" && shown < n ? `${shown}/${n}` : String(n);
    allTab.classList.toggle("partial", act === "all" && shown < n);
    summary.textContent = shown === n ? `${n} runs: all shown` : shown === 0 ? `${n} runs: none shown` : `${n} runs: ${shown} shown`;
    onChange();
  };
  const setHl = (i: number | null) => {
    st.highlight = i;
    onChange();
  };
  const range = document.createElement("input");
  range.type = "text";
  range.className = "fsv-run-range";
  range.placeholder = "1-10,25";
  range.title = "Show only these runs (1-based, e.g. 1-10,25); Enter applies";
  range.setAttribute("aria-label", "Show only runs");
  const applyRange = () => {
    const keep = parseRunList(range.value, n);
    range.setAttribute("aria-invalid", String(keep === null && range.value.trim() !== ""));
    if (!keep) return;
    showOnly(keep);
  };
  range.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      applyRange();
    }
  });
  range.addEventListener("change", applyRange);
  const menu = document.createElement("details");
  menu.className = "fsv-run-details";
  // closed by default; the menu is a popover over the plot (viewer.css)
  menu.open = wasOpen ?? false;
  const menuSum = document.createElement("summary");
  menuSum.className = "fsv-run-menu";
  menuSum.textContent = "Runs";
  menuSum.title = "Select runs: all, none, invert, a run list, per-run checkboxes (hover highlights, double-click shows only that run)";
  menuSum.setAttribute("aria-label", "Run selection menu");
  const box = document.createElement("div");
  box.className = "fsv-run-list";
  const ctl = document.createElement("div");
  ctl.className = "fsv-run-ctl";
  ctl.append(
    summary,
    button("All", "Show every run", showAll),
    button("None", "Hide every run", () => showOnly(new Set())),
    button("Invert", "Show the hidden runs, hide the shown ones", () => {
      labels.forEach((_, i) => (st.hidden.has(i) ? st.hidden.delete(i) : st.hidden.add(i)));
      memo.multi = null;
      sync();
    }),
    range,
  );
  const checks = document.createElement("div");
  checks.className = "fsv-run-checks";
  box.append(ctl, checks);
  menu.append(menuSum, box);
  menu.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && menu.open) {
      e.stopPropagation();
      menu.open = false;
      menuSum.focus();
    }
  });
  // the popover opens under "Runs" (right-aligned, viewer.css) and is never wider than the run bar
  menu.addEventListener("toggle", () => {
    if (menu.open) box.style.maxWidth = `${Math.min(640, Math.max(220, el.getBoundingClientRect().width - 16))}px`;
  });
  const outside = (e: PointerEvent) => {
    if (!menu.isConnected) return document.removeEventListener("pointerdown", outside, true);
    if (menu.open && !menu.contains(e.target as Node)) menu.open = false;
  };
  document.addEventListener("pointerdown", outside, true);
  el.append(strip, menu);
  labels.forEach((text, i) => {
    const l = document.createElement("label");
    l.className = "fsv-run";
    const cb = document.createElement("input");
    cb.type = "checkbox";
    cb.addEventListener("change", () => {
      if (cb.checked) st.hidden.delete(i);
      else st.hidden.add(i);
      memo.multi = null;
      sync();
    });
    boxes.push(cb);
    const t = document.createElement("span");
    t.textContent = text;
    l.title = "Hover: highlight this run; double-click: show only this run";
    l.append(cb, t);
    l.addEventListener("mouseenter", () => setHl(i));
    l.addEventListener("mouseleave", () => setHl(null));
    cb.addEventListener("focus", () => setHl(i));
    cb.addEventListener("blur", () => setHl(null));
    t.addEventListener("dblclick", (e) => {
      e.preventDefault();
      showOnly(new Set([i]));
    });
    checks.append(l);
  });
  sync();
}

export function button(text: string, title: string, run: () => void): HTMLButtonElement {
  const b = document.createElement("button");
  b.type = "button";
  b.textContent = text;
  b.title = title;
  b.addEventListener("click", run);
  return b;
}
