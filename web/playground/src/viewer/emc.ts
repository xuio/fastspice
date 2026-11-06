// conducted-emissions helpers for the FFT view (no DOM, no imports): dBuV/dBuA levels,
// the conducted mains-port limit lines (CISPR 32 / EN 55032 classes B and A; IEC 61000-6-3:2026
// below 150 kHz), margins, peak markers. The CISPR 16-1-1 EMI receiver is the engine's (fs-emi,
// `Fastspice.emi`).


export type LimitClass = "cispr32b" | "cispr32a" | "iec61000-6-3-lf";
export const LIMIT_CLASSES: readonly LimitClass[] = ["cispr32b", "cispr32a", "iec61000-6-3-lf"];
export const LIMIT_LABEL: Record<LimitClass, string> = {
  cispr32b: "CISPR 32 Class B",
  cispr32a: "CISPR 32 Class A",
  "iec61000-6-3-lf": "IEC 61000-6-3:2026 9-150 kHz",
};
/** Lowest and highest frequency (Hz) with a limit of the class. */
export const LIMIT_RANGE: Record<LimitClass, [number, number]> = {
  cispr32b: [150e3, 30e6],
  cispr32a: [150e3, 30e6],
  "iec61000-6-3-lf": [9e3, 150e3],
};
/** Whether the class has AVG limits (without them the AVG verdict is "not applicable"). */
export const hasAvgLimit = (cls: LimitClass): boolean => cls !== "iec61000-6-3-lf";
export const isLimitClass = (v: unknown): v is LimitClass => (LIMIT_CLASSES as readonly unknown[]).includes(v);

/** Linear in log f from l0 at f0 to l1 at f1. */
const logInterp = (f: number, f0: number, l0: number, f1: number, l1: number): number => l0 + (l1 - l0) * (Math.log10(f / f0) / Math.log10(f1 / f0));

/**
 * Conducted mains-port limits (dBuV) at frequency f (Hz), or null outside the class's range
 * (same as fs-emi `limit_at`). CISPR 32 / EN 55032 (150 kHz - 30 MHz): Class B 150-500 kHz
 * QP 66 -> 56, AVG 56 -> 46 (linear in log f), 0.5-5 MHz QP 56 / AVG 46, 5-30 MHz QP 60 / AVG 50;
 * Class A QP 79 / AVG 66 below 500 kHz, QP 73 / AVG 60 above. IEC 61000-6-3:2026 Table 4 below
 * 150 kHz, QP only (avg null): 9-50 kHz 120.5 -> 110, 50-150 kHz 104 -> 80, linear in log f. At a
 * break frequency the lower limit applies.
 */
export function limitAt(cls: LimitClass, f: number): { qp: number; avg: number | null } | null {
  const [lo, hi] = LIMIT_RANGE[cls];
  if (!(f >= lo && f <= hi)) return null;
  if (cls === "iec61000-6-3-lf") return { qp: f < 50e3 ? logInterp(f, 9e3, 120.5, 50e3, 110) : logInterp(f, 50e3, 104, 150e3, 80), avg: null };
  if (cls === "cispr32a") return f < 500e3 ? { qp: 79, avg: 66 } : { qp: 73, avg: 60 };
  if (f < 500e3) {
    const r = Math.log10(f / 150e3) / Math.log10(500e3 / 150e3);
    return { qp: 66 - 10 * r, avg: 56 - 10 * r };
  }
  return f <= 5e6 ? { qp: 56, avg: 46 } : { qp: 60, avg: 50 };
}

/** dB re 1 uV (or uA) RMS of a sine with peak amplitude `peak`. */
export const dbuOfPeak = (peak: number): number => 20 * Math.log10(Math.max(peak, 1e-300) / Math.SQRT2 / 1e-6);

/** Worst (smallest) margin limit - level over the points with a limit; null if none. */
export function worstMargin(freq: ArrayLike<number>, levelDb: ArrayLike<number>, limit: (f: number) => number | null): { margin: number; f: number } | null {
  let best: { margin: number; f: number } | null = null;
  for (let i = 0; i < freq.length; i++) {
    const l = limit(freq[i]);
    if (l == null || !Number.isFinite(levelDb[i])) continue;
    const m = l - levelDb[i];
    if (!best || m < best.margin) best = { margin: m, f: freq[i] };
  }
  return best;
}

/** One row of the final-measurement table; detector fields are null when that detector was not scanned. */
export interface FinalRow {
  f: number;
  qp: number | null;
  qpLimit: number;
  qpMargin: number | null;
  av: number | null;
  /** Null for a class without AVG limits. */
  avLimit: number | null;
  avMargin: number | null;
  pass: boolean;
  /** False when f is above what the run's time step resolves (engine receiver). */
  resolved?: boolean;
}

/** One peak marker (EMI-receiver marker table): the deciding detector of a final-table row. */
export interface PeakMarker {
  /** Marker number, 1 = worst margin of its line and run. */
  n: number;
  /** Index of the row in the final table (rows stay sorted by frequency). */
  row: number;
  f: number;
  det: "QP" | "AVG";
  reading: number;
  limit: number;
  margin: number;
}

/**
 * Peak markers of one line and run from its final-table rows: one per row with a reading, placed
 * at the detector with the smaller margin (QP on a tie); numbered 1..N by margin, worst first
 * (ties by frequency), so the numbering is stable while the rows do not change. Returned in row order.
 */
export function peakMarkers(rows: readonly FinalRow[]): PeakMarker[] {
  const out: PeakMarker[] = [];
  rows.forEach((r, row) => {
    const q = r.qp != null && r.qpMargin != null && Number.isFinite(r.qp) ? r.qpMargin : Infinity;
    const a = r.av != null && r.avMargin != null && r.avLimit != null && Number.isFinite(r.av) ? r.avMargin : Infinity;
    if (q === Infinity && a === Infinity) return;
    out.push(q <= a ? { n: 0, row, f: r.f, det: "QP", reading: r.qp!, limit: r.qpLimit, margin: q } : { n: 0, row, f: r.f, det: "AVG", reading: r.av!, limit: r.avLimit!, margin: a });
  });
  [...out].sort((x, y) => x.margin - y.margin || x.f - y.f).forEach((m, i) => (m.n = i + 1));
  return out;
}
