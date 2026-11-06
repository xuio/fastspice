// SVG export of the main plot. The geometry (plot box, axis positions, ticks,
// labels) comes from the drawn chart; this module only writes it as SVG, so it is unit-tested
// without a DOM. Dense traces are reduced per pixel column (first, min, max, last point of the
// column): the picture is the same as the canvas, the file stays small (~4 points per pixel).

export interface SvgTick {
  /** Position in px (x for a horizontal axis, y for a vertical one). */
  at: number;
  label: string;
}

export interface SvgAxis {
  /** uPlot sides: 0 top, 1 right, 2 bottom, 3 left. */
  side: 0 | 1 | 2 | 3;
  /** The axis line: y for top/bottom, x for left/right (px). */
  pos: number;
  ticks: SvgTick[];
  label: string;
  /** Draw grid lines across the plot box at the ticks. */
  grid: boolean;
}

export interface SvgSeries {
  label: string;
  stroke: string;
  width: number;
  dash?: number[];
  /** Path data from `tracePath`. */
  d: string;
}

export interface SvgModel {
  width: number;
  height: number;
  /** Plot box in px. */
  box: { left: number; top: number; width: number; height: number };
  title: string;
  bg: string;
  fg: string;
  gridColor: string;
  axes: SvgAxis[];
  series: SvgSeries[];
}

const FONT = "ui-sans-serif, system-ui, -apple-system, 'Segoe UI', Roboto, Helvetica, Arial, sans-serif";

export function esc(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

function num(v: number): string {
  return String(Math.round(v * 100) / 100);
}

/**
 * Path data of one trace: `px(i)`/`py(i)` give the point's position in px, or NaN for a gap
 * (null value, outside the x range). Points in the same pixel column are reduced to the first,
 * min, max and last of the column; a gap starts a new subpath, except a missing y with
 * `spanGaps` (stepped runs on a merged x grid: the other runs' rows are null).
 */
export function tracePath(n: number, px: (i: number) => number, py: (i: number) => number, spanGaps = false): string {
  const out: string[] = [];
  let pen = false; // a subpath is open
  let col = NaN; // current pixel column
  let first = 0, lo = 0, hi = 0, last = 0, cx = 0, cnt = 0;
  const order = [0, 0]; // index of the min and of the max within the column
  const flush = (): void => {
    if (cnt === 0) return;
    const pts = cnt === 1 ? [first] : [first, lo, hi, last];
    // min/max in the order they keep the column's shape: whichever came first is drawn first
    if (cnt > 1 && order[0] > order[1]) [pts[1], pts[2]] = [hi, lo];
    for (const y of pts) {
      out.push(`${pen ? "L" : "M"}${num(cx)} ${num(y)}`);
      pen = true;
    }
    cnt = 0;
  };
  for (let i = 0; i < n; i++) {
    const x = px(i), y = py(i);
    if (!Number.isFinite(x) || !Number.isFinite(y)) {
      if (spanGaps && Number.isFinite(x)) continue; // a missing value is bridged (uPlot spanGaps)
      flush();
      pen = false;
      col = NaN;
      continue;
    }
    const c = Math.round(x);
    if (c !== col) {
      flush();
      col = c;
      cx = x;
      first = lo = hi = last = y;
      order[0] = order[1] = i;
      cnt = 1;
      continue;
    }
    if (y < lo) (lo = y), (order[0] = i);
    if (y > hi) (hi = y), (order[1] = i);
    last = y;
    cnt++;
  }
  flush();
  return out.join("");
}

/** The SVG document. */
export function plotSvg(m: SvgModel): string {
  const { box } = m;
  const legendRows = Math.max(1, Math.ceil(m.series.length / 4));
  const H = m.height + legendRows * 16 + 6;
  const o: string[] = [];
  o.push(`<svg xmlns="http://www.w3.org/2000/svg" width="${num(m.width)}" height="${num(H)}" viewBox="0 0 ${num(m.width)} ${num(H)}" font-family="${esc(FONT)}" font-size="11">`);
  o.push(`<title>${esc(m.title)}</title>`);
  o.push(`<rect width="100%" height="100%" fill="${esc(m.bg)}"/>`);
  o.push(`<defs><clipPath id="fs-plot"><rect x="${num(box.left)}" y="${num(box.top)}" width="${num(box.width)}" height="${num(box.height)}"/></clipPath></defs>`);
  // grid
  const grid: string[] = [];
  for (const a of m.axes) {
    if (!a.grid) continue;
    for (const t of a.ticks) {
      if (a.side === 0 || a.side === 2) grid.push(`M${num(t.at)} ${num(box.top)}V${num(box.top + box.height)}`);
      else grid.push(`M${num(box.left)} ${num(t.at)}H${num(box.left + box.width)}`);
    }
  }
  if (grid.length) o.push(`<path d="${grid.join("")}" stroke="${esc(m.gridColor)}" stroke-width="1" fill="none"/>`);
  o.push(`<rect x="${num(box.left)}" y="${num(box.top)}" width="${num(box.width)}" height="${num(box.height)}" fill="none" stroke="${esc(m.gridColor)}"/>`);
  // axes: tick labels and the axis label
  for (const a of m.axes) {
    const horiz = a.side === 0 || a.side === 2;
    const g: string[] = [];
    for (const t of a.ticks) {
      if (!t.label) continue;
      if (horiz) g.push(`<text x="${num(t.at)}" y="${num(a.side === 2 ? a.pos + 14 : a.pos - 6)}" text-anchor="middle">${esc(t.label)}</text>`);
      else g.push(`<text x="${num(a.side === 3 ? a.pos - 6 : a.pos + 6)}" y="${num(t.at + 4)}" text-anchor="${a.side === 3 ? "end" : "start"}">${esc(t.label)}</text>`);
    }
    if (a.label) {
      if (horiz) g.push(`<text x="${num(box.left + box.width / 2)}" y="${num(a.side === 2 ? a.pos + 32 : a.pos - 24)}" text-anchor="middle" font-weight="600">${esc(a.label)}</text>`);
      else {
        const x = a.side === 3 ? a.pos - 58 : a.pos + 58;
        const y = box.top + box.height / 2;
        g.push(`<text x="${num(x)}" y="${num(y)}" text-anchor="middle" font-weight="600" transform="rotate(${a.side === 3 ? -90 : 90} ${num(x)} ${num(y)})">${esc(a.label)}</text>`);
      }
    }
    o.push(`<g fill="${esc(m.fg)}">${g.join("")}</g>`);
  }
  // traces
  o.push(`<g clip-path="url(#fs-plot)" fill="none" stroke-linejoin="round" stroke-linecap="round">`);
  for (const s of m.series) {
    if (!s.d) continue;
    const dash = s.dash && s.dash.length ? ` stroke-dasharray="${s.dash.map(num).join(" ")}"` : "";
    o.push(`<path d="${s.d}" stroke="${esc(s.stroke)}" stroke-width="${num(s.width)}"${dash}><title>${esc(s.label)}</title></path>`);
  }
  o.push(`</g>`);
  // legend under the plot, 4 entries per row
  const colW = m.width / 4;
  m.series.forEach((s, i) => {
    const x = 8 + (i % 4) * colW, y = m.height + 12 + Math.floor(i / 4) * 16;
    o.push(`<path d="M${num(x)} ${num(y - 4)}h16" stroke="${esc(s.stroke)}" stroke-width="2"/><text x="${num(x + 20)}" y="${num(y)}" fill="${esc(m.fg)}">${esc(s.label)}</text>`);
  });
  o.push(`</svg>`);
  return o.join("\n") + "\n";
}
