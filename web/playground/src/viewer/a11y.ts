// Accessibility. Keyboard trace navigation on every chart (focus it with Tab or `T`):
// Left/Right step through the samples (Shift: 10), Home/End jump to the ends, Up/Down pick the
// trace, Enter / Shift+Enter put cursor 1 / 2 there (main plot). Every move is announced in a
// polite live region. A screen-reader-only table lists every trace's value at both cursors.
import type uPlot from "uplot";
import type { Scope } from "../plot";
import { eng, seriesInfo } from "./chart";
import { cursors } from "../cursorbox";

function srOnly<T extends HTMLElement>(el: T): T {
  el.className = "fsv-sr";
  return el;
}

export interface A11y {
  attach(u: uPlot): () => void;
  /** Refresh the cursor table (after redraws and cursor moves). */
  update(): void;
  focusMain(): void;
}

export function createA11y(scope: Scope, root: HTMLElement): A11y {
  const live = srOnly(document.createElement("div"));
  live.setAttribute("aria-live", "polite");
  live.setAttribute("role", "status");
  const table = srOnly(document.createElement("table"));
  root.append(live, table);
  let pending = 0;

  function update(): void {
    clearTimeout(pending);
    pending = window.setTimeout(render, 50);
  }
  cursors.subscribe(update);

  function render(): void {
    const cap = table.createCaption();
    const c1 = cursors.xOf(0), c2 = cursors.xOf(1);
    const xu = scope.varUnit(0).unit ?? "";
    const on = c1 != null || c2 != null;
    cap.textContent = on ? `Values at the cursors (cursor 1 at ${c1 == null ? "unset" : eng(c1, xu)}, cursor 2 at ${c2 == null ? "unset" : eng(c2, xu)})` : "Values at the cursors: cursors are off (press C, or Enter in the focused plot)";
    const head = document.createElement("thead");
    const hr = head.insertRow();
    for (const t of ["Trace", "Cursor 1", "Cursor 2"]) {
      const th = document.createElement("th");
      th.scope = "col";
      th.textContent = t;
      hr.append(th);
    }
    const body = document.createElement("tbody");
    if (on) {
      const stepped = (scope.plot?.steps.length ?? 0) > 1;
      for (const s of scope.series) {
        const tr = body.insertRow();
        const th = document.createElement("th");
        th.scope = "row";
        th.textContent = stepped ? `${s.trace} run ${s.step + 1}` : s.trace;
        tr.append(th);
        const unit = s.unit === "?" ? "" : s.unit;
        for (const c of [c1, c2]) {
          const v = c == null ? null : scope.valueAt(s, c);
          tr.insertCell().textContent = v == null ? "–" : eng(v, unit);
        }
      }
    }
    table.replaceChildren(cap, head, body);
  }

  function attach(u: uPlot): () => void {
    const el = u.root;
    const isMain = () => u === scope.chart;
    el.tabIndex = 0;
    el.setAttribute("role", "application");
    el.setAttribute("aria-roledescription", "waveform plot");
    el.setAttribute("aria-label", "Waveform plot. Left/Right: move along the trace, Up/Down: change trace, Enter/Shift+Enter: set cursor 1/2.");
    if (u.data[0] == null) return () => {}; // x-y (Nyquist) chart: no sample order to walk
    let si = 0;
    let idx = -1;
    const xs = () => u.data[0] as ArrayLike<number>;
    const shown = () => {
      const out: number[] = [];
      for (let i = 1; i < u.series.length; i++) if (u.series[i].show) out.push(i);
      return out;
    };
    const valueAt = (i: number, j: number) => (u.data[i] as ArrayLike<number | null>)[j];
    const say = () => {
      const i = shown()[si];
      if (i == null || idx < 0) return;
      const inf = seriesInfo(u, i, scope);
      const y = valueAt(i, idx);
      const xu = scope.varUnit(0).unit ?? "";
      live.textContent = `${u.series[i].label}: ${y == null ? "no value" : eng(y, inf.unit)} at ${eng(xs()[idx], xu)}`;
      const top = y == null ? -10 : u.valToPos(y, u.series[i].scale ?? "y");
      u.setCursor({ left: u.valToPos(xs()[idx], "x"), top });
    };
    const step = (dir: number, n: number) => {
      const i = shown()[si];
      if (i == null) return;
      const len = xs().length;
      if (idx < 0) idx = u.cursor.idx ?? (dir > 0 ? 0 : len - 1);
      let j = Math.min(len - 1, Math.max(0, idx + dir * n));
      // Skip samples this series does not have (other .step runs).
      while (j > 0 && j < len - 1 && valueAt(i, j) == null) j += dir;
      idx = j;
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      const n = shown().length;
      const len = xs().length;
      switch (e.key) {
        case "ArrowLeft":
          step(-1, e.shiftKey ? 10 : 1);
          break;
        case "ArrowRight":
          step(1, e.shiftKey ? 10 : 1);
          break;
        case "Home":
          idx = 0;
          step(1, 0);
          break;
        case "End":
          idx = len - 1;
          step(-1, 0);
          break;
        case "ArrowUp":
          si = (si + n - 1) % Math.max(1, n);
          if (idx < 0) step(1, 0);
          break;
        case "ArrowDown":
          si = (si + 1) % Math.max(1, n);
          if (idx < 0) step(1, 0);
          break;
        case "Enter": {
          if (!isMain() || idx < 0) return;
          cursors.placeAt(u, e.shiftKey ? 1 : 0, xs()[idx]);
          live.textContent = `Cursor ${e.shiftKey ? 2 : 1} set`;
          update();
          break;
        }
        default:
          return;
      }
      // Keep the global arrow-key panning from also firing.
      e.preventDefault();
      e.stopPropagation();
      if (e.key !== "Enter") say();
    };
    const onClick = () => update();
    el.addEventListener("keydown", onKey);
    u.over.addEventListener("click", onClick);
    u.over.addEventListener("mouseup", onClick);
    update();
    return () => {
      el.removeEventListener("keydown", onKey);
      u.over.removeEventListener("click", onClick);
      u.over.removeEventListener("mouseup", onClick);
    };
  }

  return { attach, update, focusMain: () => scope.chart?.root.focus() };
}
