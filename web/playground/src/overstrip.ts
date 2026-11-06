// Overview strip under the main plot: every shown trace over the full x bounds (min/max per pixel
// column) with a shaded rectangle for the current view (x and y). Drag inside = pan x and y, drag
// the left/right edge = zoom x, the top/bottom edge = zoom y, click outside = centre the view
// there. The view goes through Scope.setView (zoom.ts clamp in both axes).

import { centreWindow, centreY, decimate, dragEdgeBy, dragYEdgeBy, hitRect, panWindow, panY, windowRect, type Rect, type XRange } from "./overview";
import type { Scope } from "./plot";
import type { Range } from "./zoom";

const css = (name: string, fallback: string) => getComputedStyle(document.documentElement).getPropertyValue(name).trim() || fallback;

type Gesture = { kind: "inside" | "edge0" | "edge1" | "top" | "bottom"; x0: number; y0: number; view: Range; pushed: boolean };

export class OverviewStrip {
  readonly el: HTMLCanvasElement;
  private on = false;
  private raf = 0;
  private gesture: Gesture | null = null;
  private perSeries: { key: unknown[]; map: Map<unknown, { min: Float64Array; max: Float64Array }> } = { key: [], map: new Map() };
  private cache: { key: unknown[]; lines: { min: Float64Array; max: Float64Array; stroke: string; scale: string }[] } | null = null;

  constructor(private readonly scope: Scope, anchor: HTMLElement) {
    this.el = document.createElement("canvas");
    this.el.className = "overview";
    this.el.hidden = true;
    this.el.setAttribute("role", "img");
    this.el.setAttribute("aria-label", "Overview of all data; the bright rectangle is the current view");
    this.el.title = "Overview: drag the rectangle to pan, drag its left/right edges to zoom x, top/bottom edges to zoom y, click to centre the view there";
    anchor.after(this.el);
    scope.onView(() => this.schedule());
    new ResizeObserver(() => this.schedule()).observe(this.el);
    this.el.addEventListener("pointerdown", (e) => this.down(e));
    this.el.addEventListener("pointermove", (e) => this.move(e));
    this.el.addEventListener("pointerup", (e) => this.up(e));
    this.el.addEventListener("pointercancel", (e) => this.up(e));
    this.el.addEventListener("dblclick", (e) => e.stopPropagation());
  }

  get shown(): boolean {
    return this.on;
  }

  setShown(on: boolean): void {
    this.on = on;
    this.el.hidden = !on;
    this.schedule();
  }

  /** Repaint at the next frame (streaming redraws arrive at the live throttle already). */
  schedule(): void {
    if (!this.on || this.raf) return;
    this.raf = requestAnimationFrame(() => {
      this.raf = 0;
      this.paint();
    });
  }

  private paint(): void {
    const src = this.scope.overviewSource();
    const W = this.el.clientWidth, H = this.el.clientHeight;
    if (!(W > 0 && H > 0)) return;
    const dpr = window.devicePixelRatio || 1;
    if (this.el.width !== Math.round(W * dpr) || this.el.height !== Math.round(H * dpr)) {
      this.el.width = Math.round(W * dpr);
      this.el.height = Math.round(H * dpr);
    }
    const ctx = this.el.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, W, H);
    if (!src) return;
    const b = src.bounds.x;
    const cols = Math.max(1, Math.floor(W));
    const key = [src.xs, src.xs.length, cols, b[0], b[1], src.logX, ...src.series.flatMap((s) => [s.data, s.stroke])];
    const c = this.cache;
    let lines = c && c.key.length === key.length && c.key.every((v, i) => v === key[i]) ? c.lines : null;
    if (!lines) {
      // per series (by data array): a trace toggle decimates only the new series
      const prev = this.perSeries;
      const next = new Map<unknown, { min: Float64Array; max: Float64Array }>();
      const live = this.scope.live; // a live run fills its columns in place: never reuse those
      lines = src.series.map((s) => {
        const d = (!live && prev.key.length === 6 && prev.key.every((v, i) => v === key[i]) && prev.map.get(s.data)) || decimate(src.xs, s.data, b, cols, src.logX);
        next.set(s.data, d);
        return { ...d, stroke: s.stroke, scale: s.scale };
      });
      this.perSeries = { key: key.slice(0, 6), map: next };
      this.cache = { key, lines };
    }
    const pad = 0; // the bounds carry the 5 % margin; the view rectangle uses the same mapping
    for (const l of lines) {
      const yr = src.bounds.y[l.scale];
      if (!yr) continue;
      const ty = (v: number) => (src.logY ? Math.log10(Math.max(v, 1e-300)) : v);
      const y0 = ty(yr[0]), y1 = ty(yr[1]);
      const k = y1 > y0 ? (H - 2 * pad) / (y1 - y0) : 0;
      const py = (v: number) => H - pad - (ty(v) - y0) * k;
      ctx.strokeStyle = l.stroke;
      ctx.lineWidth = 1;
      ctx.beginPath();
      let open = false;
      for (let i = 0; i < cols; i++) {
        const lo = l.min[i], hi = l.max[i];
        if (Number.isNaN(lo)) continue; // empty column: bridge to the next one
        const x = i + 0.5;
        if (!open) ctx.moveTo(x, py(lo));
        else ctx.lineTo(x, py(lo));
        ctx.lineTo(x, py(hi));
        open = true;
      }
      ctx.stroke();
    }
    const g = this.geometry();
    if (!g) return;
    const { x: [w0, w1], y: [h0, h1] } = g.rect;
    // shade everything outside the view rectangle
    ctx.fillStyle = css("--overlay", "rgba(0,0,0,0.35)");
    ctx.globalAlpha = 0.45;
    ctx.fillRect(0, 0, w0, H);
    ctx.fillRect(w1, 0, W - w1, H);
    ctx.fillRect(w0, 0, w1 - w0, h0);
    ctx.fillRect(w0, h1, w1 - w0, H - h1);
    ctx.globalAlpha = 1;
    ctx.fillStyle = css("--select", "rgba(31,95,191,0.1)");
    ctx.fillRect(w0, h0, w1 - w0, h1 - h0);
    ctx.strokeStyle = css("--select-line", "#1f5fbf");
    ctx.lineWidth = 1.5;
    ctx.strokeRect(w0 + 0.75, h0 + 0.75, Math.max(1, w1 - w0 - 1.5), Math.max(1, h1 - h0 - 1.5));
  }

  /**
   * The strip geometry. The rectangle's y comes from the reference scale (the first shown
   * trace's scale): every scale maps its own bounds onto the strip height, so a y gesture moves
   * each scale by the same fraction of its bounds.
   */
  private geometry(): { b: Range; logX: boolean; logY: boolean; view: Range; rect: Rect; W: number; H: number } | null {
    const src = this.scope.overviewSource();
    const v = this.scope.view();
    if (!src || !v) return null;
    const W = this.el.clientWidth, H = this.el.clientHeight;
    const ref = [...src.series.map((s) => s.scale), ...Object.keys(v.y)].find((k) => v.y[k] && src.bounds.y[k]);
    const rect = windowRect(
      { x: v.x, y: ref ? v.y[ref] : null },
      { x: src.bounds.x, y: ref ? src.bounds.y[ref] : null },
      W,
      H,
      src.logX,
      src.logY,
    );
    return { b: src.bounds, logX: src.logX, logY: src.logY, view: v, rect, W, H };
  }

  private pos(e: PointerEvent): [number, number] {
    const r = this.el.getBoundingClientRect();
    return [e.clientX - r.left, e.clientY - r.top];
  }

  /** Applies `fy` to the y range of every scale that has bounds (the others stay). */
  private mapY(g: { b: Range; view: Range }, fy: (v: XRange, b: XRange) => XRange): Range["y"] {
    const y: Range["y"] = {};
    for (const [k, v] of Object.entries(g.view.y)) y[k] = g.b.y[k] ? fy(v, g.b.y[k]) : v;
    return y;
  }

  private down(e: PointerEvent): void {
    if (e.button !== 0) return;
    const g = this.geometry();
    if (!g) return;
    const [px, py] = this.pos(e);
    const hit = hitRect(px, py, g.rect);
    let view = g.view;
    if (hit === "outside") {
      view = {
        x: centreWindow(g.view.x, g.b.x, px, g.W, g.logX),
        y: this.mapY(g, (v, b) => centreY(v, b, py, g.H, g.logY)),
      };
      this.scope.setView(view, true);
    }
    // one Undo entry per gesture: the centring click made it, else the first move does
    this.gesture = { kind: hit === "outside" ? "inside" : hit, x0: px, y0: py, view, pushed: hit === "outside" };
    this.el.setPointerCapture(e.pointerId);
    e.preventDefault();
  }

  private move(e: PointerEvent): void {
    const [px, py] = this.pos(e);
    const gs = this.gesture;
    if (!gs) {
      const g = this.geometry();
      const hit = g ? hitRect(px, py, g.rect) : "outside";
      this.el.style.cursor =
        hit === "edge0" || hit === "edge1" ? "ew-resize" : hit === "top" || hit === "bottom" ? "ns-resize" : hit === "inside" ? "move" : "pointer";
      return;
    }
    const g = this.geometry();
    if (!g) return;
    const dx = px - gs.x0, dy = py - gs.y0;
    if (dx === 0 && dy === 0 && !gs.pushed) return;
    const base = { b: g.b, view: gs.view };
    let next: Range;
    if (gs.kind === "inside") {
      next = { x: panWindow(gs.view.x, g.b.x, dx, g.W, g.logX), y: this.mapY(base, (v, b) => panY(v, b, dy, g.H, g.logY)) };
    } else if (gs.kind === "edge0" || gs.kind === "edge1") {
      next = { x: dragEdgeBy(gs.view.x, g.b.x, gs.kind === "edge0" ? 0 : 1, dx, g.W, g.logX), y: gs.view.y };
    } else {
      const edge = gs.kind;
      next = { x: gs.view.x, y: this.mapY(base, (v, b) => dragYEdgeBy(v, b, edge, dy, g.H, g.logY)) };
    }
    this.scope.setView(next, !gs.pushed);
    gs.pushed = true;
  }

  private up(e: PointerEvent): void {
    if (!this.gesture) return;
    this.gesture = null;
    if (this.el.hasPointerCapture(e.pointerId)) this.el.releasePointerCapture(e.pointerId);
  }
}
