// LTspice-style measurement cursors for every chart that attaches (main plot, plot panes, Bode,
// FFT, Re/Im; Nyquist snaps to sample indices): two cursors, each {trace, x} in data space and drawn as a crosshair on its trace, plus
// one floating readout box (Horz/Vert per cursor, Diff (Cursor2 − Cursor1)). The box can be
// dragged (position in localStorage), closed (the Cursors toggle reopens it); the maths is in
// cursor.ts.
import type uPlot from "uplot";
import { lineHz } from "./hb";
import { complexAt, deltas, nearestIndex, nearestPoint, polar, snap, snapNearest, stepIndex, stepSample, wrapDeg } from "./cursor";
import { eng } from "./plot";
import { storeSet } from "./storage";

export interface CursorChart {
  u: uPlot;
  /** x unit ("s", "Hz", ...). */
  xUnit(): string;
  /** Display unit of series i >= 1 ("" when unknown). */
  unit(i: number): string;
  /** AC: the complex samples of series i (own x grid), or null. */
  complex?(i: number): { xs: ArrayLike<number>; re: ArrayLike<number>; im: ArrayLike<number> } | null;
  /**
   * The chart's x does not rise (uPlot mode 2, Nyquist): a cursor snaps to a sample INDEX of
   * its curve (nearest point in screen space; arrows step the index) and its `x` is the
   * frequency of that sample from `complex(i).xs`, so it stays put across views.
   */
  indexed?: boolean;
  /**
   * The chart shows single lines (`.hb`): a cursor sits on the nearest one, never between two, and
   * the box has the line's name ("" without one) instead of slope and group delay.
   */
  lines?(x: number): string;
}

interface Cur {
  trace: string;
  x: number;
}
interface Hit {
  c: CursorChart;
  i: number;
  label: string;
}

const STORE = "fastspice.cursorbox";
/** A pointer move shorter than this (px) is a click. */
const CLICK_MAX = 5;
/** Grab distance (px) for dragging a cursor line. */
const GRAB = 6;
const css = (n: string, f: string) => getComputedStyle(document.documentElement).getPropertyValue(n).trim() || f;
const shown = (u: uPlot) => u.root.isConnected && u.root.offsetParent !== null;
const logX = (u: uPlot) => u.scales.x?.distr === 3;
const num = (v: number | null | undefined, unit = "") => (v == null || !Number.isFinite(v) ? "--" : eng(v, unit));
const fixed = (v: number, unit: string) => `${Number(v.toPrecision(5))}${unit}`;

export class Cursors {
  on = false;
  /** The box was closed while the cursors stay on; the Cursors toggle reopens it. */
  closed = false;
  readonly cur: [Cur | null, Cur | null] = [null, null];
  /** The cursor the arrow keys move (the last one placed, dragged or clicked in the box). */
  active: 0 | 1 = 0;
  private charts: CursorChart[] = [];
  private listeners = new Set<() => void>();
  private box: HTMLElement | null = null;
  private secs: { el: HTMLElement; sel: HTMLSelectElement; tbl: HTMLTableElement }[] = [];
  private diff: HTMLTableElement | null = null;
  private optKey = "";
  private queued = false;

  subscribe(fn: () => void): void {
    this.listeners.add(fn);
  }

  unsubscribe(fn: () => void): void {
    this.listeners.delete(fn);
  }

  private changed(): void {
    for (const f of this.listeners) f();
  }

  /** Builds the readout box in `box` (absolutely positioned in its offset parent). */
  mount(box: HTMLElement): void {
    this.box = box;
    box.replaceChildren();
    box.classList.add("cursorbox");
    box.setAttribute("role", "group");
    box.setAttribute("aria-label", "Cursor readout");
    const head = document.createElement("div");
    head.className = "cb-head";
    head.title = "Drag to move";
    const title = document.createElement("span");
    title.textContent = "Cursors";
    const close = document.createElement("button");
    close.type = "button";
    close.className = "cb-close";
    close.textContent = "×";
    close.title = "Close the readout (the Cursors button reopens it)";
    close.setAttribute("aria-label", "Close the cursor readout");
    close.addEventListener("click", () => {
      this.closed = true;
      this.render();
      this.changed();
    });
    head.append(title, close);
    box.append(head);
    for (const k of [0, 1] as const) {
      const el = document.createElement("section");
      el.className = `cb-cur cb-c${k + 1}`;
      const t = document.createElement("div");
      t.className = "cb-title";
      const name = document.createElement("span");
      name.textContent = `Cursor ${k + 1}`;
      const sel = document.createElement("select");
      sel.setAttribute("aria-label", `Trace of cursor ${k + 1}`);
      sel.addEventListener("change", () => {
        const c = this.cur[k];
        if (c) c.trace = sel.value;
        this.active = k;
        this.update();
      });
      t.append(name, sel);
      const tbl = document.createElement("table");
      el.append(t, tbl);
      el.addEventListener("pointerdown", () => {
        if (this.active !== k) {
          this.active = k;
          this.render();
        }
      });
      box.append(el);
      this.secs.push({ el, sel, tbl });
    }
    const d = document.createElement("section");
    d.className = "cb-diff";
    const dt = document.createElement("div");
    dt.className = "cb-title";
    dt.textContent = "Diff (Cursor2 − Cursor1)";
    this.diff = document.createElement("table");
    d.append(dt, this.diff);
    box.append(d);
    this.restorePos();
    this.installDrag(head);
    box.hidden = true;
  }

  private restorePos(): void {
    try {
      const p = JSON.parse(localStorage.getItem(STORE) ?? "null") as { left: number; top: number } | null;
      if (p && Number.isFinite(p.left) && Number.isFinite(p.top)) this.place(p.left, p.top);
    } catch {
      /* no stored position */
    }
  }

  /** Puts the box at (left, top) inside its container, clamped so its header stays reachable. */
  private place(left: number, top: number): void {
    const b = this.box!, host = b.offsetParent as HTMLElement | null;
    const w = host?.clientWidth ?? window.innerWidth, h = host?.clientHeight ?? window.innerHeight;
    const l = Math.max(0, Math.min(left, w - Math.min(b.offsetWidth || 120, w)));
    const t = Math.max(0, Math.min(top, h - 24));
    b.style.left = `${l}px`;
    b.style.top = `${t}px`;
    b.style.right = "auto";
  }

  private installDrag(head: HTMLElement): void {
    head.addEventListener("pointerdown", (e) => {
      if ((e.target as HTMLElement).closest("button") || e.button !== 0) return;
      const b = this.box!;
      const x0 = e.clientX - b.offsetLeft, y0 = e.clientY - b.offsetTop;
      head.setPointerCapture(e.pointerId);
      const move = (m: PointerEvent) => this.place(m.clientX - x0, m.clientY - y0);
      const up = () => {
        head.removeEventListener("pointermove", move);
        head.removeEventListener("pointerup", up);
        head.removeEventListener("pointercancel", up);
        storeSet(STORE, JSON.stringify({ left: b.offsetLeft, top: b.offsetTop }));
      };
      head.addEventListener("pointermove", move);
      head.addEventListener("pointerup", up);
      head.addEventListener("pointercancel", up);
      e.preventDefault();
    });
  }

  /** Cursors on/off; while on with the box closed it reopens the box instead. */
  toggle(): void {
    if (this.on && this.closed) this.closed = false;
    else {
      this.on = !this.on;
      this.closed = false;
      if (this.on) this.defaults(true);
    }
    this.update();
    this.changed();
  }

  /** Cursor k's x, or null (cursors off or unset). */
  xOf(k: 0 | 1): number | null {
    return this.on ? (this.cur[k]?.x ?? null) : null;
  }

  /** Places cursor k at data x on chart u (keyboard placement); turns the cursors on. */
  placeAt(u: uPlot, k: 0 | 1, x: number): void {
    const was = this.on;
    this.on = true;
    if (!was) this.defaults(false);
    this.moveTo(k, u, x);
    this.changed();
  }

  /** Moves the active cursor by one sample of its trace; false when there is nothing to move. */
  nudge(dir: 1 | -1): boolean {
    const c = this.cur[this.active];
    const h = c && this.resolve(c);
    if (!c || !h) return false;
    if (h.c.indexed) {
      const z = h.c.complex?.(h.i);
      if (!z) return true;
      const j = stepIndex(nearestIndex(z.xs, c.x), dir, z.xs.length);
      if (j >= 0) c.x = z.xs[j];
      this.update();
      this.changed();
      return true;
    }
    const x = stepSample(h.c.u.data[0] as ArrayLike<number>, h.c.u.data[h.i] as ArrayLike<number | null>, c.x, dir);
    if (x === null) return true;
    c.x = x;
    this.update();
    this.changed();
    return true;
  }

  /** Attaches the cursors to a chart; returns the detach function. */
  attach(c: CursorChart): () => void {
    const u = c.u;
    this.charts.push(c);
    const draw = (uu: uPlot) => this.draw(uu);
    (u.hooks.draw ??= []).push(draw);
    const over = u.over;
    if (c.indexed) return this.attachIndexed(c, draw);
    let drag = -1, downX = 0, downY = 0;
    const onDown = (e: MouseEvent) => {
      downX = e.clientX;
      downY = e.clientY;
      drag = -1;
      if (!this.on || e.button !== 0) return;
      const px = e.clientX - over.getBoundingClientRect().left;
      this.cur.forEach((cur, k) => {
        if (cur && Math.abs(u.valToPos(this.shownX(cur), "x") - px) < GRAB) drag = k;
      });
      if (drag < 0) return;
      e.stopImmediatePropagation(); // no zoom box while moving a cursor
      e.preventDefault();
      const k = drag as 0 | 1;
      this.active = k;
      const move = (m: MouseEvent) => this.moveTo(k, u, u.posToVal(m.clientX - over.getBoundingClientRect().left, "x"));
      const up = () => {
        window.removeEventListener("mousemove", move);
        window.removeEventListener("mouseup", up);
        this.changed();
      };
      window.addEventListener("mousemove", move);
      window.addEventListener("mouseup", up);
    };
    const onClick = (e: MouseEvent) => {
      if (!this.on || drag >= 0) return;
      if (Math.abs(e.clientX - downX) >= CLICK_MAX || Math.abs(e.clientY - downY) >= CLICK_MAX) return;
      const px = e.clientX - over.getBoundingClientRect().left;
      // first click places cursor 1, the second cursor 2, later clicks move the nearer one
      const [a, b] = this.cur;
      let k: 0 | 1 = !a ? 0 : !b ? 1 : 0;
      if (a && b) k = Math.abs(u.valToPos(this.shownX(a), "x") - px) <= Math.abs(u.valToPos(this.shownX(b), "x") - px) ? 0 : 1;
      this.active = k;
      this.moveTo(k, u, u.posToVal(px, "x"));
      this.changed();
    };
    over.addEventListener("mousedown", onDown, true);
    over.addEventListener("click", onClick);
    this.update();
    return () => {
      this.charts = this.charts.filter((x) => x !== c);
      const hs = u.hooks.draw;
      if (hs) hs.splice(hs.indexOf(draw) >>> 0, 1);
      over.removeEventListener("mousedown", onDown, true);
      over.removeEventListener("click", onClick);
      this.schedule();
    };
  }

  /** attach() for an indexed chart (Nyquist): click/drag pick the nearest sample in screen space. */
  private attachIndexed(c: CursorChart, draw: (u: uPlot) => void): () => void {
    const u = c.u, over = u.over;
    let drag = -1, downX = 0, downY = 0;
    const local = (e: MouseEvent): [number, number] => {
      const r = over.getBoundingClientRect();
      return [e.clientX - r.left, e.clientY - r.top];
    };
    const dist = (k: number, px: number, py: number) => {
      const p = this.pointOf(this.cur[k], u, false);
      return p ? Math.hypot(p[0] - px, p[1] - py) : Infinity;
    };
    const onDown = (e: MouseEvent) => {
      downX = e.clientX;
      downY = e.clientY;
      drag = -1;
      if (!this.on || e.button !== 0) return;
      const [px, py] = local(e);
      [0, 1].forEach((k) => {
        if (dist(k, px, py) < GRAB * 1.5 && (drag < 0 || dist(k, px, py) < dist(drag, px, py))) drag = k;
      });
      if (drag < 0) return;
      e.stopImmediatePropagation(); // no zoom box while moving a cursor
      e.preventDefault();
      const k = drag as 0 | 1;
      this.active = k;
      const move = (m: MouseEvent) => this.moveToPoint(k, c, ...local(m));
      const up = () => {
        window.removeEventListener("mousemove", move);
        window.removeEventListener("mouseup", up);
        this.changed();
      };
      window.addEventListener("mousemove", move);
      window.addEventListener("mouseup", up);
    };
    const onClick = (e: MouseEvent) => {
      if (!this.on || drag >= 0) return;
      if (Math.abs(e.clientX - downX) >= CLICK_MAX || Math.abs(e.clientY - downY) >= CLICK_MAX) return;
      const [px, py] = local(e);
      const [a, b] = this.cur;
      let k: 0 | 1 = !a ? 0 : !b ? 1 : 0;
      if (a && b) k = dist(0, px, py) <= dist(1, px, py) ? 0 : 1;
      this.active = k;
      this.moveToPoint(k, c, px, py);
      this.changed();
    };
    over.addEventListener("mousedown", onDown, true);
    over.addEventListener("click", onClick);
    this.update();
    return () => {
      this.charts = this.charts.filter((x) => x !== c);
      const hs = u.hooks.draw;
      if (hs) hs.splice(hs.indexOf(draw) >>> 0, 1);
      over.removeEventListener("mousedown", onDown, true);
      over.removeEventListener("click", onClick);
      this.schedule();
    };
  }

  /** Indexed chart: the cursor's sample {i, re, im, f} on its trace, or null. */
  private sampleOf(cur: Cur | null): { h: Hit; j: number; f: number; re: number; im: number } | null {
    const h = cur && this.resolve(cur);
    const z = h?.c.indexed ? h.c.complex?.(h.i) : null;
    if (!cur || !h || !z) return null;
    const j = nearestIndex(z.xs, cur.x);
    return j < 0 ? null : { h, j, f: z.xs[j], re: z.re[j], im: z.im[j] };
  }

  /** Indexed chart u: the cursor's point in px (canvas px when `canvas`), or null. */
  private pointOf(cur: Cur | null, u: uPlot, canvas: boolean): [number, number] | null {
    const s = this.sampleOf(cur);
    if (!s || s.h.c.u !== u) return null;
    const [xs, ys] = u.data[s.h.i] as unknown as [ArrayLike<number>, ArrayLike<number>];
    const px = u.valToPos(xs[s.j], "x", canvas), py = u.valToPos(ys[s.j], u.series[s.h.i].scale ?? "y", canvas);
    return Number.isFinite(px) && Number.isFinite(py) ? [px, py] : null;
  }

  /** Indexed chart: moves cursor k to the sample of its trace nearest (px, py) on screen. */
  private moveToPoint(k: 0 | 1, c: CursorChart, px: number, py: number): void {
    const u = c.u;
    const own = this.traces().filter((h) => h.c === c);
    const h = own.find((o) => o.label === this.cur[k]?.trace) ?? own[0];
    const z = h && c.complex?.(h.i);
    if (!h || !z) return;
    const [xs, ys] = u.data[h.i] as unknown as [ArrayLike<number>, ArrayLike<number>];
    const sc = u.series[h.i].scale ?? "y";
    const j = nearestPoint(xs, ys, (v) => u.valToPos(v, "x"), (v) => u.valToPos(v, sc), px, py);
    if (j < 0) return;
    this.cur[k] = { trace: h.label, x: z.xs[j] };
    this.update();
  }

  /** Every shown series of every shown chart, in chart order. */
  private traces(): Hit[] {
    const out: Hit[] = [];
    for (const c of this.charts) {
      if (!shown(c.u)) continue;
      c.u.series.forEach((s, i) => {
        if (i > 0 && s.show !== false) out.push({ c, i, label: String(s.label ?? `#${i}`) });
      });
    }
    return out;
  }

  /** The cursor's trace, or the first shown trace when it is not shown (kept for later). */
  private resolve(c: Cur): Hit | null {
    const all = this.traces();
    return all.find((h) => h.label === c.trace) ?? all[0] ?? null;
  }

  private at(h: Hit, x: number): { x: number; y: number } | null {
    if (h.c.indexed) return null;
    if (h.c.lines) return snapNearest(h.c.u.data[0] as ArrayLike<number>, h.c.u.data[h.i] as ArrayLike<number | null>, x);
    return snap(h.c.u.data[0] as ArrayLike<number>, h.c.u.data[h.i] as ArrayLike<number | null>, x, logX(h.c.u));
  }

  /** The x the cursor is drawn at: snapped onto its trace's sample range. */
  private shownX(c: Cur): number {
    const h = this.resolve(c);
    return (h && this.at(h, c.x)?.x) ?? c.x;
  }

  private moveTo(k: 0 | 1, u: uPlot, x: number): void {
    if (!Number.isFinite(x)) return;
    const own = this.traces().filter((h) => h.c.u === u);
    const prev = this.cur[k];
    const h = own.find((o) => o.label === prev?.trace) ?? own[0];
    if (!h) return;
    const s = this.at(h, x);
    this.cur[k] = { trace: h.label, x: s ? s.x : x };
    this.update();
  }

  /** Fills unset cursors at 1/3 and 2/3 of the view (log axis: in log space); `reset` also moves cursors outside the view. */
  private defaults(reset: boolean): void {
    const hits = this.traces();
    if (!hits.length) return;
    const u = hits[0].c.u;
    const z = hits[0].c.indexed ? hits[0].c.complex?.(hits[0].i) : null;
    if (z) {
      // indexed (Nyquist): 1/3 and 2/3 along the curve's samples; x is the sample's frequency
      ([0, 1] as const).forEach((k) => {
        const c = this.cur[k];
        if (c && !reset) return;
        const n = z.xs.length;
        if (n) this.cur[k] = { trace: c?.trace ?? hits[0].label, x: z.xs[Math.round(((k + 1) / 3) * (n - 1))] };
      });
      return;
    }
    const { min, max } = u.scales.x;
    if (min == null || max == null) return;
    const log = logX(u) && min > 0 && max > 0;
    const pos = (f: number) => (log ? min * Math.pow(max / min, f) : min + (max - min) * f);
    ([0, 1] as const).forEach((k) => {
      const c = this.cur[k];
      const inView = !!c && c.x >= Math.min(min, max) && c.x <= Math.max(min, max);
      if (c && (inView || !reset)) return;
      this.cur[k] = { trace: c?.trace ?? hits[0].label, x: pos((k + 1) / 3) };
    });
  }

  /** Redraws every shown chart (their draw hooks refresh the box). */
  update(): void {
    let any = false;
    for (const c of this.charts) {
      if (!shown(c.u)) continue;
      c.u.redraw(false);
      any = true;
    }
    if (!any) this.schedule();
  }

  private schedule(): void {
    if (this.queued) return;
    this.queued = true;
    requestAnimationFrame(() => {
      this.queued = false;
      this.render();
    });
  }

  private draw(u: uPlot): void {
    this.schedule();
    if (!this.on) return;
    if (this.cur[0] === null || this.cur[1] === null) this.defaults(false);
    const ctx = u.ctx, dpr = devicePixelRatio;
    const { left, top, width, height } = u.bbox;
    ctx.save();
    ctx.beginPath();
    ctx.rect(left, top, width, height);
    ctx.clip();
    ctx.font = `${12 * dpr}px sans-serif`;
    this.cur.forEach((c, k) => {
      if (!c) return;
      const color = k === 0 ? css("--cursor", "#c2410c") : css("--cursor2", "#1d4ed8");
      ctx.strokeStyle = color;
      ctx.fillStyle = color;
      ctx.lineWidth = (k === this.active ? 1.75 : 1.25) * dpr;
      // cursor 1 long dashes, cursor 2 short dots: distinct also without colour
      const dash = k === 0 ? [6 * dpr, 4 * dpr] : [2 * dpr, 3 * dpr];
      const h = this.resolve(c);
      if (h?.c.indexed) {
        const p = this.pointOf(c, u, true);
        if (!p) return;
        const [px, py] = p;
        ctx.setLineDash(dash);
        ctx.beginPath();
        ctx.moveTo(px, top);
        ctx.lineTo(px, top + height);
        ctx.moveTo(left, py);
        ctx.lineTo(left + width, py);
        ctx.stroke();
        ctx.setLineDash([]);
        ctx.beginPath();
        ctx.arc(px, py, 4.5 * dpr, 0, 2 * Math.PI);
        ctx.stroke();
        ctx.fillText(String(k + 1), px + 6 * dpr, py - 6 * dpr);
        return;
      }
      const s = h && h.c.u === u ? this.at(h, c.x) : null;
      const px = u.valToPos(s ? s.x : (h && this.at(h, c.x)?.x) ?? c.x, "x", true);
      if (px < left - 1 || px > left + width + 1) return;
      ctx.setLineDash(dash);
      ctx.beginPath();
      ctx.moveTo(px, top);
      ctx.lineTo(px, top + height);
      if (s && h) {
        const py = u.valToPos(s.y, u.series[h.i].scale ?? "y", true);
        if (Number.isFinite(py)) {
          // crosshair on the trace: the horizontal line plus a ring at the point
          ctx.moveTo(left, py);
          ctx.lineTo(left + width, py);
          ctx.stroke();
          ctx.setLineDash([]);
          ctx.beginPath();
          ctx.arc(px, py, 4.5 * dpr, 0, 2 * Math.PI);
        }
      }
      ctx.stroke();
      ctx.fillText(String(k + 1), px + 4 * dpr, top + 14 * dpr);
    });
    ctx.restore();
  }

  /** Refreshes the box (no chart redraw). */
  render(): void {
    const box = this.box;
    if (!box) return;
    const hits = this.traces();
    box.hidden = !this.on || this.closed || hits.length === 0;
    if (box.hidden) return;
    const key = hits.map((h) => h.label).join("\n");
    const vals: ({ x: number; y: number; h: Hit; ac: { db: number; deg: number } | null } | null)[] = [];
    this.secs.forEach((sec, k) => {
      if (key !== this.optKey) {
        const seen = new Set<string>();
        sec.sel.replaceChildren(...hits.filter((h) => !seen.has(h.label) && seen.add(h.label)).map((h) => new Option(h.label, h.label)));
      }
      const c = this.cur[k];
      const h = c && this.resolve(c);
      sec.el.classList.toggle("active", this.active === k);
      if (!c || !h) {
        sec.tbl.replaceChildren();
        vals.push(null);
        return;
      }
      sec.sel.value = h.label;
      if (h.c.indexed) {
        const q = this.sampleOf(c);
        const ac = q ? polar(q.re, q.im) : null;
        vals.push(q && ac ? { x: q.f, y: NaN, h, ac } : null);
        fill(sec.tbl, [
          ["Freq", num(q?.f, "Hz")],
          ["Re", num(q?.re)],
          ["Im", num(q?.im)],
          ["Mag", ac ? fixed(ac.db, " dB") : "--"],
          ["Phase", ac ? fixed(ac.deg, "°") : "--"],
        ]);
        return;
      }
      const s = this.at(h, c.x);
      const z = h.c.complex?.(h.i);
      const ac = s && z ? complexAt(z.xs, z.re, z.im, s.x, logX(h.c.u)) : null;
      vals.push(s ? { ...s, h, ac } : null);
      const xu = h.c.xUnit();
      const rows: [string, string][] = [
        ["Horz", h.c.lines && s ? lineHz(s.x) : num(s?.x, xu)],
        ["Vert", num(s?.y, h.c.unit(h.i))],
      ];
      if (h.c.lines) rows.push(["Line", (s && h.c.lines(s.x)) || "--"]);
      if (ac) rows.push(["Mag", fixed(ac.db, " dB")], ["Phase", fixed(ac.deg, "°")]);
      fill(sec.tbl, rows);
    });
    this.optKey = key;
    const [a, b] = vals;
    if (!a || !b || !this.diff) {
      this.diff?.replaceChildren();
      return;
    }
    if ((a.h.c.indexed || b.h.c.indexed) && a.ac && b.ac) {
      fill(this.diff, [
        ["Δf", num(b.x - a.x, "Hz")],
        ["Mag", fixed(b.ac.db - a.ac.db, " dB")],
        ["Phase", fixed(wrapDeg(b.ac.deg - a.ac.deg), "°")],
      ]);
      return;
    }
    const xu = a.h.c.xUnit();
    const ua = a.h.c.unit(a.h.i), ub = b.h.c.unit(b.h.i);
    const yu = ua === ub ? ua : "";
    const d = deltas(a, b, xu === "s");
    const lines = !!a.h.c.lines && !!b.h.c.lines;
    const rows: [string, string][] = [
      ["Horz", lines ? `${d.dx < 0 ? "-" : ""}${lineHz(Math.abs(d.dx))}` : num(d.dx, xu)],
      ["Vert", num(d.dy, yu)],
    ];
    if (d.freq !== null) rows.push(["Freq", `${num(d.freq, "Hz")} (1/Δx)`]);
    if (!lines) rows.push(["Slope", num(d.slope, yu && xu ? `${yu}/${xu}` : "")]);
    if (a.ac && b.ac) {
      const dph = wrapDeg(b.ac.deg - a.ac.deg);
      rows.push(["Mag", fixed(b.ac.db - a.ac.db, " dB")], ["Phase", fixed(dph, "°")]);
      // group delay between the cursors: −Δφ/Δω
      if (xu === "Hz" && d.dx !== 0 && !lines) rows.push(["Group delay", num(-(dph / 360) / d.dx, "s")]);
    }
    fill(this.diff, rows);
  }
}

function fill(t: HTMLTableElement, rows: [string, string][]): void {
  t.replaceChildren(
    ...rows.map(([k, v]) => {
      const tr = document.createElement("tr");
      const th = document.createElement("th");
      th.scope = "row";
      th.textContent = `${k}:`;
      const td = document.createElement("td");
      td.textContent = v;
      tr.append(th, td);
      return tr;
    }),
  );
}

/** The playground's one cursor pair (shared by the main plot and the viewer's charts). */
export const cursors = new Cursors();
