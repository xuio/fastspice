// Types and arguments of `fastspice analyze distortion` and `fastspice analyze noise` (Rust
// fs-analysis `distortion` / `noise`): THD, THD+N, SINAD, SNR, SFDR, ENOB, two-tone IMD of a
// transient; Welch PSD and band RMS of a transient, band integration of a `.noise` spectrum. The
// reports are the CLI's JSON, never recomputed here.

import type { AnalysisOptions } from "./analyze.js";

/** FFT / Welch window names. */
export type DspWindow = "rect" | "hann" | "hamming" | "blackman";

/** Options of `distortion` (defaults as `fastspice analyze distortion --help`). */
export interface DistortionOptions extends AnalysisOptions {
  /** The fundamental in Hz (default: from the signal's rising crossings). */
  freq?: number;
  /** Two-tone mode [f1, f2] in Hz (excludes `freq`). */
  tones?: [number, number];
  /** Highest harmonic order in THD (default 9, as `.four`). */
  harmonics?: number;
  /** Analyse the last N whole periods (default all in the window). */
  cycles?: number;
  /** Default rect over whole periods (as `.four`). */
  window?: DspWindow;
  /** FFT length, a power of two (default automatic). */
  points?: number;
  /** Band [lo, hi] Hz of THD+N / SINAD / SNR / SFDR (default DC to Nyquist). */
  band?: [number, number];
}

/** Options of `noise`; `from` / `to` are time limits (transient only). */
export interface NoiseOptions extends AnalysisOptions {
  /** Resampling rate in Hz (default the mean point rate of the window). */
  fs?: number;
  /** Welch segment length, a power of two (default automatic). */
  segment?: number;
  /** Default hann. */
  window?: DspWindow;
  /** Bands [lo, hi] in Hz (default the whole spectrum but DC). */
  bands?: [number, number][];
  /** Keep each segment's mean (default: removed). */
  noDetrend?: boolean;
}

export interface DistortionComponent {
  label: string;
  freq: number;
  amplitude: number;
  dbc: number | null;
  /** Degrees, `.four` convention (A cos(wt - phase)). */
  phase: number | null;
  /** Two-tone products only: 2 or 3. */
  order?: number;
}

export interface DistortionSignal {
  name: string;
  unit: string;
  status: "ok" | "failed";
  error: string | null;
  coherent: boolean;
  window: DspWindow | null;
  t0: number | null;
  t1: number | null;
  periods: number;
  points: number;
  df: number | null;
  dc: number | null;
  // sine mode
  fundamental?: DistortionComponent | null;
  harmonics?: DistortionComponent[];
  thd?: number | null;
  thd_db?: number | null;
  thd_n?: number | null;
  thd_n_db?: number | null;
  sinad_db?: number | null;
  snr_db?: number | null;
  sfdr_db?: number | null;
  spur_freq?: number | null;
  enob?: number | null;
  // two-tone mode
  tones?: DistortionComponent[];
  products?: DistortionComponent[];
  imd?: number | null;
  imd_db?: number | null;
  imd2_dbc?: number | null;
  imd3_dbc?: number | null;
}

export interface DistortionRun {
  step: number;
  label: string | null;
  status: "ok" | "failed";
  error: string | null;
  signals: DistortionSignal[];
  notices: string[];
}

export interface DistortionReport {
  format: "fastspice-analysis-1";
  kind: "distortion";
  source: string;
  options: Record<string, unknown>;
  runs: DistortionRun[];
  summary: {
    runs: number;
    ok_runs: number;
    all_ok: boolean;
    max_thd?: number | null;
    max_thd_n?: number | null;
    max_imd?: number | null;
  };
}

export interface NoiseBand {
  lo: number;
  hi: number;
  /** The part of the band the spectrum covers (null: none). */
  used: [number, number] | null;
  power: number | null;
  rms: number | null;
  /** Mean density over the band, unit / sqrt(Hz). */
  density: number | null;
}

export interface NoiseSignal {
  name: string;
  unit: string;
  status: "ok" | "failed";
  error: string | null;
  /** Transient input only. */
  welch: { fs: number; t0: number; t1: number; segment: number; segments: number; df: number; psd: number[] } | null;
  bands: NoiseBand[];
}

export interface NoiseRun {
  step: number;
  label: string | null;
  status: "ok" | "failed";
  error: string | null;
  signals: NoiseSignal[];
  notices: string[];
}

export interface NoiseReport {
  format: "fastspice-analysis-1";
  kind: "noise";
  source: string;
  options: Record<string, unknown> & { input: "transient" | "noise_spectrum" };
  runs: NoiseRun[];
  summary: { runs: number; ok_runs: number; all_ok: boolean; max_rms: number | null };
}

/** Appends the `distortion` options to `a`. */
export function distortionArgs(a: string[], o: DistortionOptions): void {
  if (o.freq != null) a.push("--freq", String(o.freq));
  if (o.tones) a.push("--tones", o.tones.join(","));
  if (o.harmonics != null) a.push("--harmonics", String(o.harmonics));
  if (o.cycles != null) a.push("--cycles", String(o.cycles));
  if (o.window != null) a.push("--window", o.window);
  if (o.points != null) a.push("--points", String(o.points));
  if (o.band) a.push("--band", o.band.join(","));
}

/** Appends the `noise` options to `a`. */
export function noiseArgs(a: string[], o: NoiseOptions): void {
  if (o.fs != null) a.push("--fs", String(o.fs));
  if (o.segment != null) a.push("--segment", String(o.segment));
  if (o.window != null) a.push("--window", o.window);
  for (const b of o.bands ?? []) a.push("--band", b.join(","));
  if (o.noDetrend) a.push("--no-detrend");
}
