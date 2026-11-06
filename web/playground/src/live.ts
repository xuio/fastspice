// Live waveform while a run is going: the package's onStream feeds an FsrsReader; this
// redraws the plot from it at most ~10 times per second and formats the progress line.

import type { StreamUpdate } from "fastspice";
import { eng, type Scope } from "./plot";
import type { RunSample } from "./runstats";

const SUFFIX: Record<string, number> = { t: 1e12, g: 1e9, meg: 1e6, k: 1e3, m: 1e-3, u: 1e-6, "µ": 1e-6, n: 1e-9, p: 1e-12, f: 1e-15 };

/** A plain SPICE number (`5m`, `1.5u`, `2e-3`); null for expressions or parameters. */
export function spiceNumber(s: string): number | null {
  const m = /^([+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)(meg|[tgkmuµnpf])?[a-z]*$/i.exec(s);
  if (!m) return null;
  const v = Number(m[1]) * (m[2] ? SUFFIX[m[2].toLowerCase()] : 1);
  return Number.isFinite(v) ? v : null;
}

/** The stop time of the deck's `.tran` (`.tran Tstop` or `.tran Tstep Tstop ...`), if it is a plain number. */
export function tranStop(netlist: string): number | null {
  let stop: number | null = null;
  for (const line of netlist.split(/\r?\n/)) {
    const m = /^\s*\.tran\b(.*)$/i.exec(line);
    if (!m) continue;
    const args = m[1].replace(/;.*$/, "").trim().split(/[\s,]+/).filter((a) => a !== "" && !/^[a-z]/i.test(a));
    if (args.length === 0) continue;
    stop = spiceNumber(args.length === 1 ? args[0] : args[1]);
  }
  return stop !== null && stop > 0 ? stop : null;
}

const FRAME_MS = 100;
/**
 * A live redraw may use at most 1 / BUSY_SHARE of the main thread: the next one waits
 * BUSY_SHARE times the last draw's duration. A .step run or the FFT / EMI receiver view
 * redraws everything (up to ~1 s for 3 runs of 340k rows), which otherwise ran back to back
 * and kept the page busy for the whole run. The final plot is drawn as before.
 */
const BUSY_SHARE = 4;

export class LiveRun {
  /** True once a streamed row was drawn: the final plot then replaces it in place. */
  shown = false;
  private latest: StreamUpdate | null = null;
  private timer: number | null = null;
  private lastDraw = 0;
  private lastCost = 0;
  /** Main-thread time of the live redraws (count, total, max), for the `perf` debug flag. */
  readonly drawStats = { count: 0, totalMs: 0, maxMs: 0 };
  private readonly stop: number | null;

  constructor(
    private readonly scope: Scope,
    private readonly preferred: () => string[],
    /** The deck text of this run (the viewer's run identity, see ViewerHost.runKey). */
    readonly netlist: string,
  ) {
    this.stop = tranStop(netlist);
  }

  /** `RunOptions.onStream`: keep the newest state, draw at most every FRAME_MS. */
  update = (u: StreamUpdate): void => {
    this.latest = u;
    if (this.timer !== null) return;
    const gap = Math.max(FRAME_MS, BUSY_SHARE * this.lastCost);
    const wait = Math.max(0, gap - (performance.now() - this.lastDraw));
    this.timer = window.setTimeout(() => this.draw(), wait);
  };

  private draw(): void {
    this.timer = null;
    this.lastDraw = performance.now();
    const u = this.latest;
    if (!u || u.reader.ended || u.reader.error) return; // the final .raw follows
    const p = u.reader.plot();
    if (!p || p.points === 0) return;
    const isTime = (p.variables[0]?.type ?? "") === "time";
    const t = performance.now();
    this.scope.setLivePlot(p, this.preferred(), isTime ? this.stop : null);
    this.shown = true;
    const end = performance.now();
    this.lastCost = end - t;
    this.lastDraw = end;
    const s = this.drawStats;
    s.count++;
    s.totalMs += this.lastCost;
    s.maxMs = Math.max(s.maxMs, this.lastCost);
  }

  /** Names of the .step runs streamed so far (the stream's STEP labels; [] when unlabelled). */
  stepNames(): string[] {
    return this.latest?.reader.steps.map((s) => s.label) ?? [];
  }

  /** Progress line: simulated x / stop time, step, rows, elapsed seconds. */
  status(elapsedMs: number): string {
    const secs = `${(elapsedMs / 1000).toFixed(1)} s`;
    const r = this.latest?.reader;
    const p = r?.plot();
    if (!r || !p || p.points === 0) return `Running… ${secs}`;
    const v0 = p.variables[0];
    const unit = v0?.type === "time" ? "s" : v0?.type === "frequency" ? "Hz" : v0?.type === "voltage" ? "V" : "";
    const x = p.x[p.points - 1];
    const stop = v0?.type === "time" && this.stop !== null ? ` / ${short(this.stop, "s")}` : "";
    const step = r.steps.length > 1 ? ` · step ${r.steps.length}` : "";
    // one short line in the header, e.g. "118 ms / 1 s · 7.2 s" (the status colour says busy)
    return `${short(x, unit)}${stop}${step} · ${secs}`;
  }

  /** Progress for the status strip: last x (time axis only), rows and .step runs so far. */
  sample(t: number): RunSample | null {
    const r = this.latest?.reader;
    const p = r?.plot();
    if (!r || !p) return null;
    const isTime = (p.variables[0]?.type ?? "") === "time";
    const x = isTime && p.points > 0 ? p.x[p.points - 1] : null;
    return { t, x, rows: r.rows, steps: r.steps.length };
  }

  /** Stop drawing (the run ended or was stopped). */
  dispose(): void {
    if (this.timer !== null) window.clearTimeout(this.timer);
    this.timer = null;
    this.latest = null;
  }
}

/** 3 significant digits with a space before the prefixed unit: 0.1184 s -> "118 ms". */
export function short(v: number, unit: string): string {
  const s = eng(v, unit, 3);
  const m = /^(-?[\d.]+(?:e[+-]?\d+)?)(\D.*)$/.exec(s);
  return m ? `${m[1]} ${m[2]}` : s;
}
