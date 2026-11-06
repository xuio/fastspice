// Resizable panels: pointer-event splitters (no dependency). Focusable, arrow keys move them,
// double-click resets, sizes are kept in localStorage and clamped to minimum sizes. The plots
// re-fit through their ResizeObservers (fitChart/watchFit).

import { clampSize, dragPair, keyStep, parseShares, parseSize } from "./split";

const PREFIX = "fastspice.split.";

function store(key: string, v: string | null): void {
  try {
    if (v === null) localStorage.removeItem(PREFIX + key);
    else localStorage.setItem(PREFIX + key, v);
  } catch {
    /* storage full or blocked: the size just is not remembered */
  }
}
function load(key: string): string | null {
  try {
    return localStorage.getItem(PREFIX + key);
  } catch {
    return null;
  }
}

export interface SizeSplit {
  /** "col": a vertical bar between columns (drag in x); "row": a horizontal bar (drag in y). */
  kind: "col" | "row";
  label: string;
  storeKey: string;
  /** Size in px of the controlled side now. */
  size(): number;
  /** [min, max] px for the controlled side now. */
  limits(): [number, number];
  /** Apply a size in px (null: back to the CSS default). */
  apply(px: number | null): void;
  /** +1 when dragging right/down grows the controlled side, -1 when it shrinks it. */
  sign: 1 | -1;
}

function bar(kind: "col" | "row", label: string): HTMLDivElement {
  const el = document.createElement("div");
  el.className = `splitter splitter-${kind}`;
  el.tabIndex = 0;
  el.setAttribute("role", "separator");
  // a vertical bar separates columns
  el.setAttribute("aria-orientation", kind === "col" ? "vertical" : "horizontal");
  el.setAttribute("aria-label", label);
  el.title = `${label}: drag or use the arrow keys; double-click resets`;
  return el;
}

/** Wires drag, keys, reset and storage for one size-controlling splitter; returns its element. */
export function sizeSplitter(o: SizeSplit): HTMLDivElement {
  const el = bar(o.kind, o.label);
  const aria = () => {
    const [lo, hi] = o.limits();
    el.setAttribute("aria-valuemin", String(Math.round(lo)));
    el.setAttribute("aria-valuemax", String(Math.round(Math.max(lo, hi))));
    el.setAttribute("aria-valuenow", String(Math.round(o.size())));
  };
  const set = (px: number, save: boolean) => {
    const [lo, hi] = o.limits();
    const v = Math.round(clampSize(px, lo, hi));
    o.apply(v);
    if (save) store(o.storeKey, String(v));
    aria();
  };
  const saved = parseSize(load(o.storeKey));
  if (saved !== null) o.apply(saved); // re-clamped once the layout exists (below)
  requestAnimationFrame(() => {
    if (saved !== null) set(saved, false);
    aria();
  });
  let start: { p: number; size: number } | null = null;
  const pos = (e: PointerEvent) => (o.kind === "col" ? e.clientX : e.clientY);
  el.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    start = { p: pos(e), size: o.size() };
    el.setPointerCapture(e.pointerId);
    el.classList.add("active");
    e.preventDefault();
  });
  el.addEventListener("pointermove", (e) => {
    if (start) set(start.size + o.sign * (pos(e) - start.p), false);
  });
  const end = (e: PointerEvent) => {
    if (!start) return;
    start = null;
    el.classList.remove("active");
    if (el.hasPointerCapture(e.pointerId)) el.releasePointerCapture(e.pointerId);
    set(o.size(), true);
  };
  el.addEventListener("pointerup", end);
  el.addEventListener("pointercancel", end);
  el.addEventListener("keydown", (e) => {
    const d = keyStep(e.key, e.shiftKey, o.kind === "row");
    if (d === null) return;
    e.preventDefault();
    e.stopPropagation(); // not the plot's pan keys
    set(o.size() + o.sign * d, true);
  });
  el.addEventListener("dblclick", () => {
    store(o.storeKey, null);
    o.apply(null);
    aria();
  });
  window.addEventListener("resize", () => {
    const v = parseSize(load(o.storeKey));
    if (v !== null) set(v, false);
    else aria();
  });
  return el;
}

/**
 * Splitters between stacked panes (`.fsv-pane` children of `wrap`): each moves the border
 * between its two neighbours; the shares of all panes are stored per pane count.
 */
export function paneSplitters(wrap: HTMLElement, minPx = 120): void {
  const panes = Array.from(wrap.children).filter((c): c is HTMLElement => c instanceof HTMLElement && c.classList.contains("fsv-pane"));
  const n = panes.length;
  if (n < 2) return;
  const key = `panes.${n}`;
  const applyShares = (s: number[] | null) => panes.forEach((p, i) => (p.style.flex = s ? `${s[i]} 1 0` : ""));
  applyShares(parseShares(load(key), n));
  const heights = () => panes.map((p) => p.getBoundingClientRect().height);
  const save = () => {
    const h = heights();
    const sum = h.reduce((s, v) => s + v, 0);
    if (sum > 0) store(key, JSON.stringify(h.map((v) => +(v / sum).toFixed(4))));
  };
  for (let i = 0; i < n - 1; i++) {
    const el = bar("row", `Resize panes ${i + 1} and ${i + 2}`);
    const aria = () => {
      el.setAttribute("aria-valuemin", String(minPx));
      el.setAttribute("aria-valuenow", String(Math.round(panes[i].getBoundingClientRect().height)));
    };
    const move = (h0: number[], delta: number) => {
      const [a, b] = dragPair(h0[i], h0[i + 1], delta, minPx);
      const h = h0.slice();
      h[i] = a;
      h[i + 1] = b;
      panes.forEach((p, k) => (p.style.flex = `${h[k]} 1 0`)); // px heights as flex shares
      aria();
    };
    let start: { y: number; h: number[] } | null = null;
    el.addEventListener("pointerdown", (e) => {
      if (e.button !== 0) return;
      start = { y: e.clientY, h: heights() };
      el.setPointerCapture(e.pointerId);
      el.classList.add("active");
      e.preventDefault();
    });
    el.addEventListener("pointermove", (e) => {
      if (start) move(start.h, e.clientY - start.y);
    });
    const end = (e: PointerEvent) => {
      if (!start) return;
      start = null;
      el.classList.remove("active");
      if (el.hasPointerCapture(e.pointerId)) el.releasePointerCapture(e.pointerId);
      save();
    };
    el.addEventListener("pointerup", end);
    el.addEventListener("pointercancel", end);
    el.addEventListener("keydown", (e) => {
      const d = keyStep(e.key, e.shiftKey, true);
      if (d === null) return;
      e.preventDefault();
      e.stopPropagation();
      move(heights(), d);
      save();
    });
    el.addEventListener("dblclick", () => {
      store(key, null);
      applyShares(null);
      aria();
    });
    panes[i].after(el);
    requestAnimationFrame(aria);
  }
}
