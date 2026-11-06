// The interface between the playground and the waveform viewer features. The viewer
// never creates or changes the main chart: it reads the Scope (plot, traces, series, chart) and
// attaches listeners to the uPlot instance Scope draws.
import type { AnalysisKind, AnalysisOptionsOf, AnalysisReports, EmiOptions, EmiReport, FftOptions, FftReport } from "fastspice";
import type { Scope } from "../plot";

export interface ViewerHost {
  scope: Scope;
  /** The run's .log text (".step a=1" lines name the runs). */
  log(): string;
  /**
   * Names of the shown plot's .step runs, when they do not come from log() (a live run's
   * stream, whose log does not exist yet). Undefined/null: parse log().
   */
  stepNames?(): string[] | null;
  /**
   * Identity of the simulation the shown plot comes from (e.g. its deck text). The run picker
   * keeps its selection while this stays the same (live redraws, the final result, re-runs).
   */
  runKey?(): string | null;
  /** Called whenever the run picker's selection changes (e.g. the .meas table follows it). */
  onRuns?(hidden: ReadonlySet<number>): void;
  /** The main chart's container. Hidden while a viewer view (panes, Bode, FFT ...) is active. */
  plotEl: HTMLElement;
  /** Where the viewer puts its toolbar controls (the plot header). */
  toolbarEl: HTMLElement;
  /**
   * The FFT view's EMC results (one-line verdict + final-measurement table) for a bottom tab;
   * null when the last FFT draw had none or the view went away.
   */
  emc?(content: { verdict: HTMLElement; table: HTMLElement } | null): void;
  /**
   * The engine's EMI receiver (`Fastspice.emi`, the same as `fastspice emi`) on the .raw of the
   * shown plot; null when the shown plot has no final .raw (a live run, another plot).
   */
  emi?(opts: EmiOptions, signal?: AbortSignal): Promise<EmiReport> | null;
  /**
   * The engine's FFT (`Fastspice.fft`, the same as `fastspice fft`) on the .raw of the shown plot,
   * off the page's thread; null when the shown plot has no final .raw (a live run, another plot).
   */
  fft?(opts: FftOptions, signal?: AbortSignal): Promise<FftReport> | null;
  /**
   * An analysis of the engine (`Fastspice.analyze`, the same as `fastspice analyze KIND`) on the
   * .raw of the shown plot (with its .log); null when the shown plot has no final .raw.
   */
  analyze?<K extends AnalysisKind>(kind: K, opts: AnalysisOptionsOf[K], signal?: AbortSignal): Promise<AnalysisReports[K]> | null;
}

/** Per-series facts the viewer needs about any chart (main or its own). */
export interface SeriesInfo {
  /** Trace name or expression without the run suffix, e.g. "V(out)". */
  name: string;
  /** 0-based .step run, or null for an unstepped series. */
  step: number | null;
  /** Display unit ("V", "A", "dB", "" when unknown). */
  unit: string;
}
