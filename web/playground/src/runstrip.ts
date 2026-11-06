// Run status strip next to the progress line: engine memory, JS heap, CPU, main-thread load and
// throughput. Updated about every 500 ms during a run; the last values stay after it. Values
// that cannot be measured show "n/a" (or are hidden where the browser has no such API).

import { eng } from "./plot";
import { busyShare, compactRate, frameDelayShare, mib, type Rates, type RunSample, runRates, windowRates } from "./runstats";

const WINDOW_MS = 1000;
const FRAME_MS = 1000 / 60;

/** Main-thread load over the last second: long tasks where reported, else frame delays (estimate). */
class LoadMeter {
  private tasks: [number, number][] = [];
  private gaps: [number, number][] = []; // [frame time, gap]
  private observer: PerformanceObserver | null = null;
  private raf = 0;
  private lastFrame = 0;
  readonly kind: "longtask" | "frames" | "none";

  constructor() {
    const types = typeof PerformanceObserver !== "undefined" ? (PerformanceObserver.supportedEntryTypes ?? []) : [];
    this.kind = types.includes("longtask") ? "longtask" : typeof requestAnimationFrame === "function" ? "frames" : "none";
  }

  start(): void {
    this.stop();
    this.tasks = [];
    this.gaps = [];
    if (this.kind === "longtask") {
      this.observer = new PerformanceObserver((list) => {
        for (const e of list.getEntries()) this.tasks.push([e.startTime, e.duration]);
      });
      this.observer.observe({ type: "longtask" });
    } else if (this.kind === "frames") {
      this.lastFrame = performance.now();
      const frame = (t: number) => {
        this.gaps.push([t, t - this.lastFrame]);
        this.lastFrame = t;
        this.raf = requestAnimationFrame(frame);
      };
      this.raf = requestAnimationFrame(frame);
    }
  }

  stop(): void {
    this.observer?.disconnect();
    this.observer = null;
    if (this.raf) cancelAnimationFrame(this.raf);
    this.raf = 0;
  }

  /** Share 0..1 of the last second, or null when not measurable (no API, hidden tab). */
  share(now: number): number | null {
    const lo = now - WINDOW_MS;
    if (this.kind === "longtask") {
      this.tasks = this.tasks.filter(([s, d]) => s + d > lo);
      return busyShare(this.tasks, now, WINDOW_MS);
    }
    if (this.kind === "frames") {
      // frames stop in a hidden tab: a gap would read as load
      if (document.hidden) return null;
      this.gaps = this.gaps.filter(([t]) => t > lo);
      if (this.gaps.length === 0) return null;
      return frameDelayShare(
        this.gaps.map(([, g]) => g),
        FRAME_MS,
      );
    }
    return null;
  }
}

interface Field {
  el: HTMLElement;
  set(text: string): void;
}

/**
 * One value of the strip. The strip is a single line that ends in an ellipsis when it is too
 * narrow, so its tooltip lists every shown value with what it means.
 */
function field(parent: HTMLElement, title: string): Field {
  const el = document.createElement("span");
  el.className = "rs-field";
  el.dataset.help = title;
  parent.append(el);
  return {
    el,
    set: (text: string) => {
      el.textContent = text;
      parent.title = [...parent.querySelectorAll<HTMLElement>(".rs-field")]
        .filter((f) => !f.hidden && f.textContent)
        .map((f) => `${f.textContent} — ${f.dataset.help ?? ""}`)
        .join("\n");
    },
  };
}

type PerfMemory = { usedJSHeapSize: number };

export class RunStrip {
  private readonly mem: Field;
  private readonly heap: Field;
  private readonly cpu: Field;
  private readonly main: Field;
  private readonly sim: Field;
  private readonly pts: Field;
  private readonly load = new LoadMeter();
  private wasmBytes: number | null = null;
  private prev: RunSample | null = null;
  private rates: Rates = { simPerSec: null, rowsPerSec: null };
  private timer = 0;

  constructor(private readonly host: HTMLElement) {
    const cores = navigator.hardwareConcurrency;
    this.mem = field(
      host,
      "Engine memory: size of the engine's WebAssembly linear memory (exact). Wasm memory only grows, so this is also the run's peak.",
    );
    this.heap = field(host, "JS heap in use on this page (performance.memory; Chromium only, coarse, includes the page's own data).");
    this.cpu = field(
      host,
      `CPU: the engine runs single-threaded in a Web Worker, so it keeps 1 core busy while it runs${
        cores ? `, of ${cores} logical cores (navigator.hardwareConcurrency)` : ""
      }. Browsers do not expose per-thread CPU time.`,
    );
    this.main = field(
      host,
      this.load.kind === "longtask"
        ? "Main-thread load over the last second: share of time in long tasks (> 50 ms, PerformanceObserver 'longtask'). High values mean the page is slow to respond."
        : "Main-thread load over the last second, estimated (≈) from animation-frame delays (this browser does not report long tasks).",
    );
    this.sim = field(host, "Simulated time per wall-clock second (last ~0.5 s during the run; whole-run average after it). Transient runs only.");
    this.pts = field(host, "Output points (rows) per wall-clock second (last ~0.5 s during the run; whole-run average after it).");
    host.hidden = true;
  }

  /** A run starts: reset, show the strip, sample every 500 ms. */
  start(sample: (t: number) => RunSample | null, t0: number): void {
    this.stop();
    this.wasmBytes = null;
    this.prev = null;
    this.rates = { simPerSec: null, rowsPerSec: null };
    this.host.hidden = false;
    this.load.start();
    const tick = () => {
      const now = performance.now();
      const cur = sample(now - t0);
      if (cur && this.prev) {
        const r = windowRates(this.prev, cur);
        // keep the previous value when a window cannot be measured (e.g. a new .step run)
        this.rates = {
          simPerSec: r.simPerSec ?? this.rates.simPerSec,
          rowsPerSec: r.rowsPerSec ?? this.rates.rowsPerSec,
        };
      }
      if (cur) this.prev = cur;
      this.render(true, this.load.share(now));
    };
    tick();
    this.timer = window.setInterval(tick, 500);
  }

  /** `RunOptions.onMemory`. */
  memory = (p: { wasmBytes: number }): void => {
    this.wasmBytes = p.wasmBytes;
  };

  /** The run ended: whole-run averages from the last sample; the values stay shown. */
  finish(last: RunSample | null, elapsedMs: number): void {
    const share = this.load.share(performance.now());
    this.stop();
    if (last) this.rates = runRates(last, elapsedMs);
    this.render(false, share);
  }

  private stop(): void {
    if (this.timer) window.clearInterval(this.timer);
    this.timer = 0;
    this.load.stop();
  }

  private render(running: boolean, mainShare: number | null): void {
    this.mem.set(`mem ${this.wasmBytes === null ? "n/a" : mib(this.wasmBytes)}`);
    const pm = (performance as unknown as { memory?: PerfMemory }).memory;
    this.heap.el.hidden = !pm;
    if (pm) this.heap.set(`heap ${mib(pm.usedJSHeapSize)}`);
    const cores = navigator.hardwareConcurrency;
    this.cpu.set(`engine: ${running ? "1 core busy" : "idle"}${cores ? ` of ${cores}` : ""}`);
    const approx = this.load.kind === "frames" ? "≈" : "";
    this.main.set(`main ${mainShare === null ? "n/a" : `${approx}${Math.round(mainShare * 100)} %`}`);
    const { simPerSec, rowsPerSec } = this.rates;
    this.sim.set(simPerSec === null ? "sim n/a" : `${eng(simPerSec, "s")}/s`);
    this.pts.set(rowsPerSec === null ? "pts n/a" : `${compactRate(rowsPerSec)} pts/s`);
  }
}
