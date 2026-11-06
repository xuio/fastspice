// Extras of the .meas panel (D4/D5): the .four / THD tables read from the run's log,
// the .meas CSV export, and a .meas-vs-step plot. Pure parts first (node tests).

/** One harmonic row of a "Fourier components of" block (crates/fs-out/src/four.rs block_lines). */
export interface FourRow {
  n: number;
  freq: number;
  mag: number;
  norm: number;
  phase: number;
  normPhase: number;
}

export interface FourBlock {
  /** The trace text after "Fourier components of". */
  trace: string;
  /** The N-Period line's value (text). */
  periods: string;
  dc: number;
  rows: FourRow[];
  /** Partial / total harmonic distortion, %. */
  phd: number;
  thd: number;
  /** Power factor (sine sources only). */
  pf?: number;
}

const num = (s: string | undefined): number => {
  const v = Number.parseFloat((s ?? "").replace(/°/g, "").trim());
  return Number.isFinite(v) ? v : Number.NaN;
};

/** The .four blocks of a log, in log order (one per trace and .step run). */
export function parseFour(log: string): FourBlock[] {
  const lines = log.split(/\r?\n/);
  const out: FourBlock[] = [];
  for (let i = 0; i < lines.length; i++) {
    const m = /^Fourier components of (.*)$/.exec(lines[i].trim());
    if (!m) continue;
    const prev = i > 0 ? /^N-Period=(.*)$/.exec(lines[i - 1].trim()) : null;
    const b: FourBlock = { trace: m[1].trim(), periods: prev ? prev[1] : "", dc: Number.NaN, rows: [], phd: Number.NaN, thd: Number.NaN };
    let j = i + 1;
    for (; j < lines.length; j++) {
      const l = lines[j];
      const t = l.trim();
      const dc = /^DC component:\s*(\S+)/.exec(t);
      if (dc) {
        b.dc = num(dc[1]);
        continue;
      }
      const d = /^(Partial|Total) Harmonic Distortion:\s*([^%]+)%(?:\s*PF=(\S+))?/.exec(t);
      if (d) {
        if (d[1] === "Partial") b.phd = num(d[2]);
        else {
          b.thd = num(d[2]);
          if (d[3] !== undefined) b.pf = num(d[3]);
          break; // the block's last line
        }
        continue;
      }
      if (/^Fourier components of /.test(t)) {
        j--;
        break;
      }
      const c = l.split("\t");
      if (c.length >= 6 && /^\d+$/.test(c[0].trim())) {
        b.rows.push({ n: Number(c[0].trim()), freq: num(c[1]), mag: num(c[2]), norm: num(c[3]), phase: num(c[4]), normPhase: num(c[5]) });
      }
    }
    out.push(b);
    i = j;
  }
  return out;
}

/** A CSV field: quoted when it holds a comma, quote or line break. */
function csvField(s: string): string {
  return /[",\r\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
}

/**
 * The .meas results as CSV: one row per .step run (all runs, not only the shown ones), one
 * column per measurement, the engine's exact text (empty: no value in that run).
 */
export function measCsv(measAll: Record<string, { text: string }[] | readonly { text: string }[]>): string {
  const names = Object.keys(measAll);
  const runs = Math.max(0, ...names.map((n) => measAll[n].length));
  const rows = [["step", ...names].map(csvField).join(",")];
  for (let i = 0; i < runs; i++) rows.push([String(i + 1), ...names.map((n) => csvField(measAll[n][i]?.text ?? ""))].join(","));
  return `${rows.join("\n")}\n`;
}

/** SVG path points of `ys` (NaN/null leave gaps) in a w x h box with `pad`; null: nothing to draw. */
export function stepPlotPath(ys: readonly (number | null)[], w: number, h: number, pad: number): { d: string; min: number; max: number } | null {
  const ok = ys.filter((y): y is number => y !== null && Number.isFinite(y));
  if (ok.length === 0) return null;
  let min = Math.min(...ok);
  let max = Math.max(...ok);
  if (min === max) {
    const e = Math.abs(min) * 0.05 || 1;
    min -= e;
    max += e;
  }
  const n = ys.length;
  const x = (i: number) => pad + (n === 1 ? (w - 2 * pad) / 2 : (i * (w - 2 * pad)) / (n - 1));
  const y = (v: number) => h - pad - ((v - min) * (h - 2 * pad)) / (max - min);
  let d = "";
  let pen = false;
  ys.forEach((v, i) => {
    if (v === null || !Number.isFinite(v)) {
      pen = false;
      return;
    }
    d += `${pen ? "L" : "M"}${x(i).toFixed(1)},${y(v).toFixed(1)}`;
    pen = true;
  });
  return { d, min, max };
}
