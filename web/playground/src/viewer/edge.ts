// switching-edge ringing analysis for EMC work: find the edges of a trigger trace,
// measure each edge (10-90 % transition, peak slew, overshoot, trapezoid knee frequencies) and fit
// the ringing that follows it (gated, low-leakage spectrum + damped-sinusoid fit by the matrix
// pencil method). No DOM and no imports at run time (node --test loads this file directly; the
// small FFT and the Blackman-Harris window are local for that reason, fft.ts belongs to the
// spectrogram). edgeview.ts draws the pane, edge.worker.ts runs analyseRun off the page's thread.

export type EdgeDir = "rise" | "fall" | "both";

/** The edge pane's options (stored per pane as ViewSettings.edge; settings.ts sanitizes). */
export interface EdgeOpts {
  /** Trigger trace; undefined = the pane's first trace. */
  trig?: string;
  dir: EdgeDir;
  /** Threshold; null = auto (50 % between the 5th and 95th percentile levels). */
  thr: number | null;
  /** Hysteresis as a fraction of the 5 %-95 % level span. */
  hyst: number;
  /** Minimum time between two edges (s); a closer edge is ignored. */
  spacing: number;
  /** Gate start after the edge (s); null = auto (the end of the edge's 10-90 % transition). */
  delay: number | null;
  /** Gate length (s); null = auto (until the ringing envelope falls 40 dB, or the next edge). */
  len: number | null;
  /** Damped-sine modes to fit (1..4). */
  modes: number;
  /**
   * Edge validity band: null = the hysteresis band; b = base + b·(top - base) .. top - b·(top - base).
   * An edge must pass it within maxTrans.
   */
  band: number | null;
  /** Max time through the band (s); null = auto (1/20 of the median spacing of the threshold crossings); 0 = no check. */
  maxTrans: number | null;
}

export const EDGE_DEFAULTS: EdgeOpts = { dir: "both", thr: null, hyst: 0.2, spacing: 0, delay: null, len: null, modes: 2, band: null, maxTrans: null };
export const EDGE_HYSTS = [0.02, 0.05, 0.1, 0.2, 0.3] as const;
/** Edges analysed per run at most (the rest are listed in a notice). */
export const MAX_EDGES = 200;

export function edgeOpts(o: Partial<EdgeOpts> | undefined): EdgeOpts {
  return { ...EDGE_DEFAULTS, ...(o ?? {}) };
}

// ---------------------------------------------------------------- levels and detection

/** Time-weighted 5th / 95th percentile levels of y over x (histogram, O(n)). */
export function levels(x: ArrayLike<number>, y: ArrayLike<number>): { lo: number; hi: number } {
  const n = Math.min(x.length, y.length);
  let mn = Infinity;
  let mx = -Infinity;
  for (let i = 0; i < n; i++) {
    const v = y[i];
    if (v < mn) mn = v;
    if (v > mx) mx = v;
  }
  if (!(mx > mn)) return { lo: mn, hi: mx };
  const B = 4096;
  const h = new Float64Array(B);
  const k = (B - 1) / (mx - mn);
  let tot = 0;
  for (let i = 0; i < n; i++) {
    const w = n === 1 ? 1 : (x[Math.min(n - 1, i + 1)] - x[Math.max(0, i - 1)]) / 2;
    h[Math.round((y[i] - mn) * k)] += w;
    tot += w;
  }
  const at = (q: number) => {
    let c = 0;
    for (let b = 0; b < B; b++) {
      c += h[b];
      if (c >= q * tot) return mn + b / k;
    }
    return mx;
  };
  return { lo: at(0.05), hi: at(0.95) };
}

/**
 * Base and top levels of a two-level (switching) waveform like a scope's (IEEE 181 histogram
 * method): the most frequent level (time weighted, 64 bins over the 1 %-99 % range) below and
 * above the middle of the 5 %-95 % range, each refined to the mean inside its bin. Ringing and
 * spikes spend little time at one level, so they do not move these as they move the 95th
 * percentile. Falls back to the 5 % / 95 % levels when a half has no samples.
 */
export function baseTop(x: ArrayLike<number>, y: ArrayLike<number>): { base: number; top: number; lo: number; hi: number } {
  const { lo, hi } = levels(x, y);
  const n = Math.min(x.length, y.length);
  if (!(hi > lo)) return { base: lo, top: hi, lo, hi };
  const mid = (lo + hi) / 2;
  const pad = (hi - lo) * 0.25;
  const a = lo - pad;
  const b = hi + pad;
  const B = 64;
  const w = new Float64Array(B);
  const s = new Float64Array(B);
  for (let i = 0; i < n; i++) {
    const v = y[i];
    if (v < a || v > b) continue;
    const dt = (x[Math.min(n - 1, i + 1)] - x[Math.max(0, i - 1)]) / 2;
    const k = Math.min(B - 1, Math.floor(((v - a) / (b - a)) * B));
    w[k] += dt;
    s[k] += dt * v;
  }
  const best = (upper: boolean) => {
    let kb = -1;
    for (let k = 0; k < B; k++) {
      const c = a + ((k + 0.5) * (b - a)) / B;
      if (upper !== c > mid || !(w[k] > 0)) continue;
      if (kb < 0 || w[k] > w[kb]) kb = k;
    }
    return kb < 0 ? NaN : s[kb] / w[kb];
  };
  const base = best(false);
  const top = best(true);
  return { base: Number.isFinite(base) ? base : lo, top: Number.isFinite(top) ? top : hi, lo, hi };
}

export interface Edge {
  /** Threshold crossing time (linear interpolation). */
  t: number;
  /** First sample at or past the threshold. */
  i: number;
  dir: 1 | -1;
}

/**
 * Edges of y: a rising edge is a crossing of thr upwards after y was below thr - h/2 and before
 * it reaches thr + h/2 (h = hysteresis; falling the mirror). The edge time is the last threshold
 * crossing inside that excursion, so noise or ringing around thr gives one edge. An edge closer
 * than `spacing` to the previous one is dropped. O(n).
 */
export function detectEdges(x: ArrayLike<number>, y: ArrayLike<number>, thr: number, hyst: number, spacing = 0): Edge[] {
  const n = Math.min(x.length, y.length);
  const lo = thr - Math.abs(hyst) / 2;
  const hi = thr + Math.abs(hyst) / 2;
  const out: Edge[] = [];
  let state = 0; // -1 low, 1 high, 0 unknown
  let cross = -1; // index of the last threshold crossing (first sample past it)
  for (let i = 0; i < n; i++) {
    const v = y[i];
    if (i > 0 && (y[i - 1] < thr) !== (v < thr)) cross = i;
    if (v >= hi && state !== 1) {
      if (state === -1 && cross > 0) push(cross, 1);
      state = 1;
    } else if (v <= lo && state !== -1) {
      if (state === 1 && cross > 0) push(cross, -1);
      state = -1;
    }
  }
  return out;
  function push(i: number, dir: 1 | -1): void {
    const a = y[i - 1];
    const b = y[i];
    const t = b !== a ? x[i - 1] + ((thr - a) / (b - a)) * (x[i] - x[i - 1]) : x[i];
    if (out.length && t - out[out.length - 1].t < spacing) return;
    out.push({ t, i, dir });
  }
}

/** Time where y crosses v between samples j and j+1 (linear). */
function crossAt(x: ArrayLike<number>, y: ArrayLike<number>, j: number, v: number): number {
  const a = y[j];
  const b = y[j + 1];
  return b !== a ? x[j] + ((v - a) / (b - a)) * (x[j + 1] - x[j]) : x[j];
}

/**
 * Valid edges: an edge must traverse the band [low, high] (rising low -> high, falling
 * high -> low) within maxTrans, measured from the last band-edge crossing before the threshold
 * crossing to the first one after it. Slow excursions that cross the threshold (e.g. DCM ringing
 * in the off time) take longer and are dropped. maxTrans <= 0 or not finite keeps every edge.
 */
export function validEdges(x: ArrayLike<number>, y: ArrayLike<number>, edges: Edge[], low: number, high: number, maxTrans: number): Edge[] {
  if (!(maxTrans > 0) || !Number.isFinite(maxTrans)) return edges;
  const n = Math.min(x.length, y.length);
  return edges.filter((e) => {
    const from = e.dir > 0 ? low : high;
    const to = e.dir > 0 ? high : low;
    const notFrom = (v: number) => (e.dir > 0 ? v > from : v < from);
    const notTo = (v: number) => (e.dir > 0 ? v < to : v > to);
    const tc = x[e.i];
    let j = e.i - 1;
    while (j >= 0 && notFrom(y[j]) && tc - x[j] <= maxTrans) j--;
    if (j < 0 || notFrom(y[j])) return false;
    let k = e.i;
    while (k < n && notTo(y[k]) && x[k] - x[j] <= maxTrans) k++;
    if (k >= n || notTo(y[k])) return false;
    return crossAt(x, y, k - 1, to) - crossAt(x, y, j, from) <= maxTrans;
  });
}

/**
 * The transition segment of an edge: samples jS..jE (the fast part), jP = the end of the
 * monotonic walk (the first local extremum after the crossing, the first ring peak; >= jE), and
 * the peak |dy/dt|.
 */
export interface Segment {
  jS: number;
  jE: number;
  jP: number;
  peak: number;
}

/**
 * The monotonic transition segment around a crossing between samples i-1 and i:
 * walk back and forward from the crossing while the slope keeps the edge's sign (so the walk ends
 * at the first local extremum) and while |slope| stays at or above `slow` (5 %) of the segment's
 * peak slope; never past samples iMin / iMax. jP: the first ring peak (see below).
*/
export function edgeSegment(x: ArrayLike<number>, y: ArrayLike<number>, i: number, dir: 1 | -1, iMin: number, iMax: number, slow = 0.05): Segment {
  const n = Math.min(x.length, y.length);
  const lo = Math.max(1, iMin + 1);
  const hi = Math.min(n - 1, iMax);
  const sl = (k: number) => {
    const dx = x[k] - x[k - 1];
    return dx > 0 ? (y[k] - y[k - 1]) / dx : NaN;
  };
  // a zero-length step (NaN slope) neither ends nor measures the segment
  const same = (k: number) => {
    const s = sl(k);
    return Number.isNaN(s) || s * dir > 0;
  };
  let ka = i;
  let kb = i;
  while (ka - 1 >= lo && same(ka - 1)) ka--;
  while (kb + 1 <= hi && same(kb + 1)) kb++;
  let peak = 0;
  for (let k = ka; k <= kb; k++) {
    const s = Math.abs(sl(k));
    if (s > peak) peak = s;
  }
  const fast = (k: number) => {
    const s = sl(k);
    return Number.isNaN(s) || Math.abs(s) >= slow * peak;
  };
  let a = i;
  let b = i;
  while (a - 1 >= ka && fast(a - 1)) a--;
  while (b + 1 <= kb && fast(b + 1)) b++;
  // the first ring peak: the running extreme after the segment until the trace moves back from it
  // by more than `slow` of the edge's swing (small reversals, e.g. a clamp that conducts, do not end
  // it), at most 10 segment durations after the segment (a slow drift is not a ring)
  const jS = Math.max(0, a - 1);
  const back = slow * Math.abs(y[b] - y[jS]);
  let jP = b;
  const tMax = x[b] + 10 * (x[b] - x[jS]);
  for (let k = b + 1; k <= hi && x[k] <= tMax; k++) {
    if ((y[k] - y[jP]) * dir > 0) jP = k;
    else if ((y[jP] - y[k]) * dir > back) break;
  }
  return { jS, jE: b, jP, peak };
}

/** Median of m evenly spaced (interpolated) samples of y over [t0, t1]; NaN if t1 <= t0. */
function windowMedian(x: ArrayLike<number>, y: ArrayLike<number>, t0: number, t1: number, m = 33): number {
  if (!(t1 > t0)) return NaN;
  return median(Array.from(sampleEven(x, y, t0, (t1 - t0) / (m - 1), m)));
}

/** One edge measured on one trace (its own crossing and segment). */
export interface EdgeMeas {
  /** Direction of this trace's edge (may differ from the trigger edge's). */
  dir: 1 | -1;
  /** This trace's threshold crossing. */
  t: number;
  /** Transition segment start / end, and the first ring peak (the gate starts there unless a delay is set). */
  s0: number;
  s1: number;
  sP: number;
  /** Local start / end levels (rising: base / top; falling: top / base). */
  base: number;
  top: number;
  /** false: a local window was too short, the global (histogram) level was used. */
  local: boolean;
  /** 10-90 % of the local swing (rising: 10 % then 90 %; falling: 90 % then 10 %); NaN = not found. */
  tA: number;
  tB: number;
  rise: number;
  /** Peak |dy/dt| in the segment (per s). */
  slew: number;
  /** Overshoot past the end level in the gate, % of |top - base|. */
  over: number;
  g0: number;
  g1: number;
}

/** Global context of one trace for measureEdge. */
export interface TraceLevels {
  thr: number;
  base: number;
  top: number;
}

/** Trapezoid spectrum corner ("knee") frequencies: 1/(π t_r) and 1/(π t_on). */
export function kneeFreqs(rise: number, ton: number): { fr: number; fon: number } {
  return { fr: rise > 0 ? 1 / (Math.PI * rise) : NaN, fon: ton > 0 ? 1 / (Math.PI * ton) : NaN };
}

// ---------------------------------------------------------------- sampling, window, FFT

/** Index of the first x >= t. */
export function lowerBound(x: ArrayLike<number>, t: number): number {
  let a = 0;
  let b = x.length;
  while (a < b) {
    const m = (a + b) >> 1;
    if (x[m] < t) a = m + 1;
    else b = m;
  }
  return a;
}

/** n samples of y at t0 + k·dt (linear interpolation, held at the ends). */
export function sampleEven(x: ArrayLike<number>, y: ArrayLike<number>, t0: number, dt: number, n: number): Float64Array {
  const out = new Float64Array(n);
  const m = x.length;
  let j = Math.max(0, lowerBound(x, t0) - 1);
  for (let k = 0; k < n; k++) {
    const t = t0 + k * dt;
    while (j < m - 2 && x[j + 1] < t) j++;
    if (t <= x[0]) out[k] = y[0];
    else if (t >= x[m - 1]) out[k] = y[m - 1];
    else {
      const d = x[j + 1] - x[j];
      out[k] = d > 0 ? y[j] + ((t - x[j]) / d) * (y[j + 1] - y[j]) : y[j];
    }
  }
  return out;
}

/** 4-term Blackman-Harris window (-92 dB side lobes). */
export function blackmanHarris(n: number): Float64Array {
  const w = new Float64Array(n);
  const a = [0.35875, 0.48829, 0.14128, 0.01168];
  for (let i = 0; i < n; i++) {
    const p = (2 * Math.PI * i) / Math.max(1, n - 1);
    w[i] = a[0] - a[1] * Math.cos(p) + a[2] * Math.cos(2 * p) - a[3] * Math.cos(3 * p);
  }
  return w;
}

/** In-place radix-2 FFT (length a power of two). */
function fft(re: Float64Array, im: Float64Array): void {
  const n = re.length;
  for (let i = 1, j = 0; i < n; i++) {
    let bit = n >> 1;
    for (; j & bit; bit >>= 1) j ^= bit;
    j ^= bit;
    if (i < j) {
      [re[i], re[j]] = [re[j], re[i]];
      [im[i], im[j]] = [im[j], im[i]];
    }
  }
  for (let len = 2; len <= n; len <<= 1) {
    const ang = (-2 * Math.PI) / len;
    const wr = Math.cos(ang);
    const wi = Math.sin(ang);
    for (let i = 0; i < n; i += len) {
      let cr = 1;
      let ci = 0;
      for (let k = 0; k < len / 2; k++) {
        const a = i + k;
        const b = a + len / 2;
        const tr = re[b] * cr - im[b] * ci;
        const ti = re[b] * ci + im[b] * cr;
        re[b] = re[a] - tr;
        im[b] = im[a] - ti;
        re[a] += tr;
        im[a] += ti;
        const nr = cr * wr - ci * wi;
        ci = cr * wi + ci * wr;
        cr = nr;
      }
    }
  }
}

const pow2 = (n: number) => 1 << Math.ceil(Math.log2(Math.max(2, n)));

/** Least-squares line a + b·k through v (k = 0 .. n-1). */
function lineFit(v: ArrayLike<number>): [number, number] {
  const n = v.length;
  let sk = 0;
  let sv = 0;
  let skk = 0;
  let skv = 0;
  for (let k = 0; k < n; k++) {
    sk += k;
    sv += v[k];
    skk += k * k;
    skv += k * v[k];
  }
  const den = n * skk - sk * sk;
  const b = den !== 0 ? (n * skv - sk * sv) / den : 0;
  return [(sv - b * sk) / n, b];
}

export interface GateSpectrum {
  /** Bin spacing (Hz); bin k is at k·df. */
  df: number;
  /** Sine-peak amplitude per bin 0 .. nfft/2 (window coherent gain corrected). */
  amp: Float64Array;
}

/**
 * Spectrum of y over the gate [g0, g1]: resampled to n even points, linear trend removed,
 * Blackman-Harris 4-term window, zero-padded 4×. Amplitudes are sine peaks.
 */
export function gateSpectrum(x: ArrayLike<number>, y: ArrayLike<number>, g0: number, g1: number, n: number): GateSpectrum {
  const dt = (g1 - g0) / (n - 1);
  const v = sampleEven(x, y, g0, dt, n);
  const [a, b] = lineFit(v);
  const w = blackmanHarris(n);
  let sw = 0;
  for (let k = 0; k < n; k++) sw += w[k];
  const nf = pow2(4 * n);
  const re = new Float64Array(nf);
  const im = new Float64Array(nf);
  for (let k = 0; k < n; k++) re[k] = (v[k] - a - b * k) * w[k];
  fft(re, im);
  const amp = new Float64Array(nf / 2 + 1);
  for (let k = 0; k <= nf / 2; k++) amp[k] = ((k === 0 ? 1 : 2) * Math.hypot(re[k], im[k])) / sw;
  return { df: 1 / (nf * dt), amp };
}

/** Frequency of the largest spectrum bin above f > fMin (parabolic peak interpolation on dB). */
export function peakFreq(s: GateSpectrum, fMin = 0): number {
  let best = -1;
  for (let k = Math.max(1, Math.ceil(fMin / s.df)); k < s.amp.length - 1; k++) if (best < 0 || s.amp[k] > s.amp[best]) best = k;
  if (best < 1) return NaN;
  const l = Math.log(Math.max(s.amp[best - 1], 1e-300));
  const c = Math.log(Math.max(s.amp[best], 1e-300));
  const r = Math.log(Math.max(s.amp[best + 1], 1e-300));
  const d = l - 2 * c + r;
  return (best + (d < 0 ? (0.5 * (l - r)) / d : 0)) * s.df;
}

// ---------------------------------------------------------------- damped-sinusoid fit

export interface Mode {
  /** Ring frequency (Hz). */
  f: number;
  /** Damping ratio ζ = -σ/|s|. */
  zeta: number;
  q: number;
  /** Decay time constant τ = -1/σ (s; Infinity if not decaying). */
  tau: number;
  /** Amplitude (sine peak) and phase (rad, cosine) at the gate start. */
  amp: number;
  phase: number;
  /** Share of the gated signal's energy (trend removed), 0..1. */
  energy: number;
}

export interface ModeFit {
  modes: Mode[];
  /** Offset and slope (per s) of the fitted trend. */
  offset: number;
  slope: number;
  /** RMS of the residual relative to the RMS of the detrended signal. */
  resid: number;
}

/** Symmetric eigen decomposition (cyclic Jacobi); returns eigenvalues and column eigenvectors (row-major n×n). */
function jacobiEig(a: Float64Array, n: number): { val: Float64Array; vec: Float64Array } {
  const v = new Float64Array(n * n);
  for (let i = 0; i < n; i++) v[i * n + i] = 1;
  for (let sweep = 0; sweep < 60; sweep++) {
    let off = 0;
    let diag = 0;
    for (let i = 0; i < n; i++) {
      diag += a[i * n + i] * a[i * n + i];
      for (let j = i + 1; j < n; j++) off += a[i * n + j] * a[i * n + j];
    }
    if (off <= 1e-30 * diag || off === 0) break;
    for (let p = 0; p < n; p++)
      for (let q = p + 1; q < n; q++) {
        const apq = a[p * n + q];
        if (Math.abs(apq) < 1e-300) continue;
        const app = a[p * n + p];
        const aqq = a[q * n + q];
        const th = (aqq - app) / (2 * apq);
        const t = Math.sign(th || 1) / (Math.abs(th) + Math.sqrt(th * th + 1));
        const c = 1 / Math.sqrt(t * t + 1);
        const s = t * c;
        for (let k = 0; k < n; k++) {
          const akp = a[k * n + p];
          const akq = a[k * n + q];
          a[k * n + p] = c * akp - s * akq;
          a[k * n + q] = s * akp + c * akq;
        }
        for (let k = 0; k < n; k++) {
          const apk = a[p * n + k];
          const aqk = a[q * n + k];
          a[p * n + k] = c * apk - s * aqk;
          a[q * n + k] = s * apk + c * aqk;
        }
        for (let k = 0; k < n; k++) {
          const vkp = v[k * n + p];
          const vkq = v[k * n + q];
          v[k * n + p] = c * vkp - s * vkq;
          v[k * n + q] = s * vkp + c * vkq;
        }
      }
  }
  const val = new Float64Array(n);
  for (let i = 0; i < n; i++) val[i] = a[i * n + i];
  return { val, vec: v };
}

/** Solve the n×n system a·x = b (Gauss, partial pivoting; a, b overwritten). Null if singular. */
function solve(a: Float64Array, b: Float64Array, n: number, m = 1): Float64Array | null {
  let scale = 0;
  for (let i = 0; i < n * n; i++) scale = Math.max(scale, Math.abs(a[i]));
  for (let c = 0; c < n; c++) {
    let p = c;
    for (let r = c + 1; r < n; r++) if (Math.abs(a[r * n + c]) > Math.abs(a[p * n + c])) p = r;
    if (!(Math.abs(a[p * n + c]) > 1e-13 * scale)) return null;
    if (p !== c) {
      for (let k = 0; k < n; k++) [a[c * n + k], a[p * n + k]] = [a[p * n + k], a[c * n + k]];
      for (let k = 0; k < m; k++) [b[c * m + k], b[p * m + k]] = [b[p * m + k], b[c * m + k]];
    }
    for (let r = c + 1; r < n; r++) {
      const f = a[r * n + c] / a[c * n + c];
      if (f === 0) continue;
      for (let k = c; k < n; k++) a[r * n + k] -= f * a[c * n + k];
      for (let k = 0; k < m; k++) b[r * m + k] -= f * b[c * m + k];
    }
  }
  for (let c = n - 1; c >= 0; c--)
    for (let k = 0; k < m; k++) {
      let s = b[c * m + k];
      for (let j = c + 1; j < n; j++) s -= a[c * n + j] * b[j * m + k];
      b[c * m + k] = s / a[c * n + c];
    }
  return b;
}

/** Eigenvalues (re, im) of the real n×n matrix a (characteristic polynomial + Aberth iteration; n small). */
export function eigenvalues(a: Float64Array, n: number): [number, number][] {
  // Faddeev-LeVerrier: c[k] = coefficient of λ^k, c[n] = 1
  const c = new Float64Array(n + 1);
  c[n] = 1;
  let mk = new Float64Array(n * n);
  for (let k = 1; k <= n; k++) {
    const am = new Float64Array(n * n);
    for (let i = 0; i < n; i++)
      for (let j = 0; j < n; j++) {
        let s = 0;
        for (let l = 0; l < n; l++) s += a[i * n + l] * mk[l * n + j];
        am[i * n + j] = s;
      }
    // M_k = A·M_{k-1} + c_{n-k+1} I
    for (let i = 0; i < n; i++) am[i * n + i] += c[n - k + 1];
    mk = am;
    let tr = 0;
    for (let i = 0; i < n; i++) for (let l = 0; l < n; l++) tr += a[i * n + l] * mk[l * n + i];
    c[n - k] = -tr / k;
  }
  return polyRoots(c);
}

/** Roots of Σ c[k] z^k (c[deg] ≠ 0), Aberth-Ehrlich iteration with Newton polish. */
export function polyRoots(c: ArrayLike<number>): [number, number][] {
  const n = c.length - 1;
  if (n < 1) return [];
  let r = 0;
  for (let k = 0; k < n; k++) r = Math.max(r, Math.abs(c[k] / c[n]) ** (1 / (n - k)));
  r = Math.max(r, 1e-3);
  const zr = new Float64Array(n);
  const zi = new Float64Array(n);
  for (let k = 0; k < n; k++) {
    const ph = (2 * Math.PI * k) / n + 0.4;
    zr[k] = r * Math.cos(ph);
    zi[k] = r * Math.sin(ph);
  }
  const ev = (xr: number, xi: number): [number, number, number, number] => {
    // p and p' by Horner
    let pr = c[n];
    let pi = 0;
    let dr = 0;
    let di = 0;
    for (let k = n - 1; k >= 0; k--) {
      const ndr = dr * xr - di * xi + pr;
      di = dr * xi + di * xr + pi;
      dr = ndr;
      const npr = pr * xr - pi * xi + c[k];
      pi = pr * xi + pi * xr;
      pr = npr;
    }
    return [pr, pi, dr, di];
  };
  for (let it = 0; it < 500; it++) {
    let moved = 0;
    for (let k = 0; k < n; k++) {
      const [pr, pi, dr, di] = ev(zr[k], zi[k]);
      // ratio = p / p'
      const dd = dr * dr + di * di;
      if (dd === 0) continue;
      const qr = (pr * dr + pi * di) / dd;
      const qi = (pi * dr - pr * di) / dd;
      // sum 1/(z_k - z_j)
      let sr = 0;
      let si = 0;
      for (let j = 0; j < n; j++) {
        if (j === k) continue;
        const ar = zr[k] - zr[j];
        const ai = zi[k] - zi[j];
        const aa = ar * ar + ai * ai || 1e-300;
        sr += ar / aa;
        si += -ai / aa;
      }
      // w = q / (1 - q·s)
      const br = 1 - (qr * sr - qi * si);
      const bi = -(qr * si + qi * sr);
      const bb = br * br + bi * bi || 1e-300;
      const wr = (qr * br + qi * bi) / bb;
      const wi = (qi * br - qr * bi) / bb;
      zr[k] -= wr;
      zi[k] -= wi;
      moved = Math.max(moved, Math.hypot(wr, wi) / Math.max(1e-300, Math.hypot(zr[k], zi[k])));
    }
    if (moved < 1e-15) break;
  }
  const out: [number, number][] = [];
  for (let k = 0; k < n; k++) out.push([zr[k], zi[k]]);
  return out;
}

/**
 * Damped-sinusoid fit of the evenly sampled y (step dt) by the matrix pencil method on the
 * first difference (which removes an offset; a ramp leaves one real pole at 1): Hankel matrix,
 * its leading 2·modes+1 right singular vectors (Jacobi on the Gram matrix), the pencil's
 * eigenvalues z = e^{s·dt}. Amplitudes by least squares on y with an offset + ramp. Modes with
 * ζ > 0.5, an energy share < 1 %, or near the Nyquist frequency are dropped; sorted by energy.
 */
export function fitModes(y: Float64Array, dt: number, nModes: number): ModeFit {
  const N = y.length;
  const empty: ModeFit = { modes: [], offset: y[0] ?? 0, slope: 0, resid: 1 };
  const M = 2 * Math.max(1, Math.min(4, Math.round(nModes))) + 1;
  const nd = N - 1;
  if (nd < 3 * M + 3) return empty;
  const d = new Float64Array(nd);
  for (let k = 0; k < nd; k++) d[k] = y[k + 1] - y[k];
  const L = Math.max(M + 2, Math.min(40, Math.floor(nd / 3)));
  const C = L + 1;
  const R = nd - L;
  const g = new Float64Array(C * C);
  for (let a = 0; a < C; a++)
    for (let b = a; b < C; b++) {
      let s = 0;
      for (let r = 0; r < R; r++) s += d[r + a] * d[r + b];
      g[a * C + b] = s;
      g[b * C + a] = s;
    }
  const { val, vec } = jacobiEig(g, C);
  const order = Array.from({ length: C }, (_, i) => i).sort((p, q) => val[q] - val[p]);
  if (!(val[order[0]] > 0)) return empty;
  // signal subspace: the leading M eigenvectors (fewer if the rest is round-off)
  let m = M;
  while (m > 1 && !(val[order[m - 1]] > 1e-20 * val[order[0]])) m--;
  // V1 = rows 0..L-1, V2 = rows 1..L of the C×m matrix V; A = (V1ᵀV1)⁻¹ V1ᵀV2
  const v1v1 = new Float64Array(m * m);
  const v1v2 = new Float64Array(m * m);
  for (let i = 0; i < m; i++)
    for (let j = 0; j < m; j++) {
      let s1 = 0;
      let s2 = 0;
      for (let r = 0; r < L; r++) {
        const a = vec[r * C + order[i]];
        s1 += a * vec[r * C + order[j]];
        s2 += a * vec[(r + 1) * C + order[j]];
      }
      v1v1[i * m + j] = s1;
      v1v2[i * m + j] = s2;
    }
  const A = solve(v1v1, v1v2, m, m);
  if (!A) return empty;
  const poles = eigenvalues(A, m);
  // basis: 1, u (u = k/(N-1)), per oscillating pole e^{σt}cos ωt, e^{σt}sin ωt, per real pole e^{σt}
  type P = { sig: number; om: number };
  const osc: P[] = [];
  const real: P[] = [];
  for (const [re, im] of poles) {
    const mag = Math.hypot(re, im);
    if (!(mag > 0) || !Number.isFinite(mag)) continue;
    const ang = Math.atan2(im, re);
    const sig = Math.log(mag) / dt;
    if (ang > 1e-6 && ang < 0.9 * Math.PI) osc.push({ sig, om: ang / dt });
    else if (Math.abs(ang) <= 1e-6 && Math.abs(mag - 1) > 1e-4 && sig < 0) real.push({ sig, om: 0 });
  }
  const nb = 2 + 2 * osc.length + real.length;
  const T = (N - 1) * dt;
  const basis = (k: number, out: Float64Array) => {
    const t = k * dt;
    out[0] = 1;
    out[1] = t / T;
    let c = 2;
    for (const p of osc) {
      const e = Math.exp(p.sig * t);
      out[c++] = e * Math.cos(p.om * t);
      out[c++] = e * Math.sin(p.om * t);
    }
    for (const p of real) out[c++] = Math.exp(p.sig * t);
  };
  const ata = new Float64Array(nb * nb);
  const aty = new Float64Array(nb);
  const row = new Float64Array(nb);
  for (let k = 0; k < N; k++) {
    basis(k, row);
    for (let i = 0; i < nb; i++) {
      aty[i] += row[i] * y[k];
      for (let j = i; j < nb; j++) ata[i * nb + j] += row[i] * row[j];
    }
  }
  for (let i = 0; i < nb; i++) for (let j = 0; j < i; j++) ata[i * nb + j] = ata[j * nb + i];
  const coef = solve(ata, aty, nb);
  if (!coef) return empty;
  // energies: detrended signal, each mode, the residual
  let eSig = 0;
  let eRes = 0;
  const eMode = new Float64Array(osc.length);
  for (let k = 0; k < N; k++) {
    basis(k, row);
    const trend = coef[0] + coef[1] * row[1];
    eSig += (y[k] - trend) ** 2;
    let fit = 0;
    for (let i = 0; i < nb; i++) fit += coef[i] * row[i];
    eRes += (y[k] - fit) ** 2;
    for (let q = 0; q < osc.length; q++) eMode[q] += (coef[2 + 2 * q] * row[2 + 2 * q] + coef[3 + 2 * q] * row[3 + 2 * q]) ** 2;
  }
  const modes: Mode[] = [];
  osc.forEach((p, q) => {
    const a = coef[2 + 2 * q];
    const b = coef[3 + 2 * q];
    const wn = Math.hypot(p.sig, p.om);
    const zeta = -p.sig / wn;
    const energy = eSig > 0 ? eMode[q] / eSig : 0;
    if (!(zeta <= 0.5) || !(energy >= 0.01)) return;
    modes.push({ f: p.om / (2 * Math.PI), zeta, q: zeta > 0 ? 1 / (2 * zeta) : Infinity, tau: p.sig < 0 ? -1 / p.sig : Infinity, amp: Math.hypot(a, b), phase: Math.atan2(-b, a), energy });
  });
  modes.sort((u, v) => v.energy - u.energy);
  return { modes, offset: coef[0], slope: coef[1] / T, resid: eSig > 0 ? Math.sqrt(eRes / eSig) : 0 };
}

/** The fitted damped sines (plus trend) at time t from the gate start. */
export function evalFit(fit: ModeFit, t: number): number {
  let v = fit.offset + fit.slope * t;
  for (const m of fit.modes) {
    const sig = Number.isFinite(m.tau) ? -1 / m.tau : 0;
    v += m.amp * Math.exp(sig * t) * Math.cos(2 * Math.PI * m.f * t + m.phase);
  }
  return v;
}

// ---------------------------------------------------------------- gates

/**
 * The automatic gate length from g0: until the ringing envelope (per ring period, around the
 * local mean) falls 40 dB below its maximum, or a new excursion starts after it had decayed,
 * at most to `end`. The ring period comes from the mean crossings near the start. Returns the
 * length and the ring period estimate (NaN = no ringing found).
 */
export function autoGateLen(x: ArrayLike<number>, y: ArrayLike<number>, g0: number, end: number, minLen: number): { len: number; period: number } {
  const W = end - g0;
  if (!(W > 0)) return { len: Math.max(0, W), period: NaN };
  const n = 4096;
  const dt = W / (n - 1);
  const v = sampleEven(x, y, g0, dt, n);
  // ring period: mean crossings in the first quarter, around its own mean
  const q = n >> 2;
  let mean = 0;
  for (let k = 0; k < q; k++) mean += v[k];
  mean /= q;
  const xs: number[] = [];
  for (let k = 1; k < q && xs.length < 9; k++) if (v[k - 1] < mean !== v[k] < mean) xs.push(k);
  if (xs.length < 3) return { len: Math.min(W, Math.max(minLen, W / 4)), period: NaN };
  const half: number[] = [];
  for (let k = 1; k < xs.length; k++) half.push(xs[k] - xs[k - 1]);
  half.sort((a, b) => a - b);
  const per = Math.max(2, 2 * half[half.length >> 1]);
  // envelope per period window
  const env: number[] = [];
  for (let s = 0; s + per <= n && env.length < 2000; s += per) {
    let m = 0;
    for (let k = s; k < s + per; k++) m += v[k];
    m /= per;
    let e = 0;
    for (let k = s; k < s + per; k++) e = Math.max(e, Math.abs(v[k] - m));
    env.push(e);
  }
  let emax = 0;
  for (const e of env) emax = Math.max(emax, e);
  let stop = env.length;
  let low = Infinity;
  for (let w = 0; w < env.length; w++) {
    const e = env[w];
    if (e < 0.01 * emax) {
      stop = w;
      break;
    }
    if (low < 0.1 * emax && e > 3 * low) {
      stop = w;
      break;
    }
    if (w > 0) low = Math.min(low, e);
  }
  return { len: Math.min(W, Math.max(minLen, stop * per * dt)), period: per * dt };
}

// ---------------------------------------------------------------- one run

export interface TraceFit {
  /** The edge measured on this trace. */
  m: EdgeMeas;
  fit: ModeFit;
  /** Gate spectrum resampled on the run's common log-f grid (sine-peak amplitudes). */
  spec: Float64Array;
  /** Strongest spectrum peak in the gate (Hz). */
  fpk: number;
}

export interface EdgeRow {
  /** Index in the run's edge list (all directions). */
  k: number;
  /** Trigger edge time and direction. */
  t: number;
  dir: 1 | -1;
  /** Time to the next trigger edge of the other direction (pulse width), NaN at the end. */
  ton: number;
  /** Per analysed trace: its own edge near t (null = no crossing of that trace near t). */
  fits: (TraceFit | null)[];
}

export interface RunAnalysis {
  /** Trigger: 5 % / 95 % levels (auto threshold, hysteresis span) and base / top (IEEE 181 histogram). */
  lo: number;
  hi: number;
  base: number;
  top: number;
  thr: number;
  hyst: number;
  /** Edge validity: max time through the band (s; NaN = no check) and the band. */
  maxTrans: number;
  band: [number, number];
  /** Threshold crossings before the validity check. */
  candidates: number;
  /** Valid edges (both directions; markers). */
  edges: Edge[];
  /** Analysed edges (direction filter, at most MAX_EDGES). */
  rows: EdgeRow[];
  /** Common log-f grid of the spectra. */
  f: Float64Array;
  notes: string[];
}

/** Median of the finite values (NaN if none). */
export function median(v: number[]): number {
  const s = v.filter(Number.isFinite).sort((a, b) => a - b);
  if (!s.length) return NaN;
  const m = s.length >> 1;
  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
}

/** The crossing of thr nearest to t between samples i0..i1: index of the first sample past it, or -1. */
function nearestCrossing(x: ArrayLike<number>, y: ArrayLike<number>, thr: number, t: number, i0: number, i1: number): number {
  const a = Math.max(1, i0);
  const b = Math.min(y.length - 1, i1);
  const c = Math.min(b, Math.max(a, lowerBound(x, t)));
  const hit = (i: number) => i >= a && i <= b && y[i - 1] < thr !== y[i] < thr;
  for (let d = 0; c - d >= a || c + d <= b; d++) {
    if (hit(c + d)) return c + d;
    if (d > 0 && hit(c - d)) return c - d;
  }
  return -1;
}

/**
 * Edge detection on trig (threshold with hysteresis, then the validity check), then per analysed
 * edge and per trace in ys: that trace's own edge near the trigger edge (its crossing of its own
 * threshold within a quarter of the spacing to the neighbouring edges), measured locally (segment,
 * levels, 10-90 %, overshoot), its gate, gated spectrum and damped-sine fit. x must rise (one run).
 */
export function analyseRun(x: Float64Array, trig: Float64Array, ys: Float64Array[], o: EdgeOpts): RunAnalysis {
  const notes: string[] = [];
  const { lo, hi, base, top } = baseTop(x, trig);
  const span = hi - lo;
  const bt = top - base > 0 ? top - base : span;
  const thr = o.thr ?? (lo + hi) / 2;
  const hyst = o.hyst * (span > 0 ? span : Math.abs(thr) || 1);
  const band: [number, number] = o.band != null ? [base + o.band * bt, base + (1 - o.band) * bt] : [thr - hyst / 2, thr + hyst / 2];
  let maxTrans = NaN;
  let candidates = 0;
  const empty = (msg: string): RunAnalysis => ({ lo, hi, base, top, thr, hyst, maxTrans, band, candidates, edges: [], rows: [], f: new Float64Array(0), notes: [...notes, msg] });
  if (!(span > 0)) return empty("The trigger trace is constant: no edges.");
  const cand = detectEdges(x, trig, thr, hyst, o.spacing);
  candidates = cand.length;
  if (!cand.length) return empty(`No edges crossing ${thr.toPrecision(4)} with ${hyst.toPrecision(3)} hysteresis.`);
  // validity: through the band within maxTrans (auto: 1/20 of the median spacing of all
  // threshold crossings; false crossings shorten the spacing, so the auto limit only gets
  // stricter with more of them; a second pass with the spacing of the kept edges would let a
  // majority of fast false crossings back in, measured on led_boost: 9360 of 9564 kept)
  const spacing = (es: Edge[]) => median(es.slice(1).map((e, k) => e.t - es[k].t));
  maxTrans = o.maxTrans ?? spacing(cand) / 20;
  const edges = validEdges(x, trig, cand, band[0], band[1], maxTrans);
  if (edges.length < cand.length)
    notes.push(`${cand.length - edges.length} of ${cand.length} threshold crossings are not edges: slower than ${maxTrans.toPrecision(3)} s through ${band[0].toPrecision(4)} .. ${band[1].toPrecision(4)}.`);
  if (!edges.length) return empty(`No edge passes ${band[0].toPrecision(4)} .. ${band[1].toPrecision(4)} within ${maxTrans.toPrecision(3)} s.`);
  const n = x.length;
  const tEnd = x[n - 1];
  const want = edges.map((e, k) => ({ e, k })).filter(({ e }) => o.dir === "both" || (o.dir === "rise") === (e.dir > 0));
  if (!want.length) return { ...empty(`No ${o.dir === "rise" ? "rising" : "falling"} edges (${edges.length} of the other direction).`), edges };
  if (want.length > MAX_EDGES) notes.push(`${want.length} edges: the first ${MAX_EDGES} are analysed.`);
  const sel = want.slice(0, MAX_EDGES);
  // switching period (median spacing of same-direction edges) caps the automatic gate
  const sp: number[] = [];
  for (let k = 2; k < edges.length; k++) sp.push(edges[k].t - edges[k - 2].t);
  const period = median(sp);
  // per trace: its levels, and its edge near trigger edge k (memoized: the gate needs the next one)
  const lvs: TraceLevels[] = ys.map((y) => {
    if (y === trig) return { thr, base, top: base + bt };
    const b = baseTop(x, y);
    return { thr: (b.lo + b.hi) / 2, base: b.base, top: b.top > b.base ? b.top : b.hi };
  });
  type Loc = { i: number; dir: 1 | -1; tc: number; sg: Segment; tPrev: number; tNext: number } | null;
  const memo = ys.map(() => new Map<number, Loc>());
  const locate = (ti: number, k: number): Loc => {
    const hit = memo[ti].get(k);
    if (hit !== undefined) return hit;
    const y = ys[ti];
    const lv = lvs[ti];
    const e = edges[k];
    const tPrev = k > 0 ? edges[k - 1].t : x[0];
    const tNext = k + 1 < edges.length ? edges[k + 1].t : tEnd;
    const i0 = lowerBound(x, e.t - 0.25 * (e.t - tPrev));
    const i1 = Math.min(n - 1, lowerBound(x, e.t + 0.25 * (tNext - e.t)));
    let loc: Loc = null;
    const i = y === trig ? e.i : nearestCrossing(x, y, lv.thr, e.t, i0, i1);
    if (i > 0) {
      const dir: 1 | -1 = y === trig ? e.dir : y[i] >= lv.thr ? 1 : -1;
      loc = { i, dir, tc: crossAt(x, y, i - 1, lv.thr), sg: edgeSegment(x, y, i, dir, i0, i1), tPrev, tNext };
    }
    memo[ti].set(k, loc);
    return loc;
  };
  const measure = (ti: number, k: number): EdgeMeas | null => {
    const L = locate(ti, k);
    if (!L) return null;
    const y = ys[ti];
    const lv = lvs[ti];
    const { dir, sg } = L;
    const s0 = x[sg.jS];
    const s1 = x[sg.jE];
    const seg = s1 - s0;
    // the gate starts at the first ring peak: after a slow approach the segment's fast part ends
    // earlier (e.g. a clamp that holds the node before the ring starts)
    const sP = x[sg.jP];
    const g0 = o.delay != null ? L.tc + o.delay : sP;
    let g1: number;
    let ring = true;
    if (o.len != null) g1 = Math.min(tEnd, g0 + o.len);
    else {
      // the gate ends before this trace's next edge starts, at most half a switching period
      const nx = k + 1 < edges.length ? locate(ti, k + 1) : null;
      const nextStart = nx ? x[nx.sg.jS] : L.tNext;
      const cap = Math.min(nextStart, Number.isFinite(period) ? g0 + 0.5 * period : tEnd, tEnd);
      const minLen = seg > 0 ? 5 * seg : (cap - g0) / 10;
      const gl = autoGateLen(x, y, g0, cap, minLen);
      g1 = g0 + gl.len;
      ring = Number.isFinite(gl.period);
    }
    // local levels: start = median of a short pre-edge window (the transition cannot start before
    // its segment does), end = median of the late part of the gate (the settled level after the
    // ring); the trace's histogram levels when a window is shorter than the segment
    let local = true;
    const wPre = Math.min(0.25 * (s0 - L.tPrev), 10 * seg);
    let start = seg > 0 && wPre >= seg && s0 - wPre >= x[0] ? windowMedian(x, y, s0 - wPre, s0) : NaN;
    if (Number.isFinite(start)) start = dir > 0 ? Math.max(start, y[sg.jS]) : Math.min(start, y[sg.jS]);
    else {
      start = dir > 0 ? lv.base : lv.top;
      local = false;
    }
    // (no ring found: the level right after the edge, 10 segment durations from the peak)
    const glen = g1 - g0;
    let end = !ring ? windowMedian(x, y, sP, Math.min(tEnd, sP + 10 * seg)) : glen > 0 && glen >= 2 * seg ? windowMedian(x, y, g0 + 0.6 * glen, g1) : NaN;
    if (!Number.isFinite(end)) {
      end = dir > 0 ? lv.top : lv.base;
      local = false;
    }
    const sw = end - start;
    const iG = Math.min(n - 1, Math.max(sg.jE, lowerBound(x, g1)));
    let tA = NaN;
    let tB = NaN;
    let over = NaN;
    if (sw * dir > 0) {
      const l1 = start + 0.1 * sw;
      const l9 = start + 0.9 * sw;
      const past = (v: number, l: number) => (dir > 0 ? v >= l : v <= l);
      let j = sg.jS;
      while (j <= iG && !past(y[j], l1)) j++;
      if (j <= iG) {
        tA = j > sg.jS ? crossAt(x, y, j - 1, l1) : x[j];
        while (j <= iG && !past(y[j], l9)) j++;
        if (j <= iG) tB = j > sg.jS ? crossAt(x, y, j - 1, l9) : x[j];
      }
      // overshoot inside the gate (no ring: inside the post-edge window, a slow drift is not one)
      const iO = ring ? iG : Math.min(iG, lowerBound(x, sP + 10 * seg));
      let ext = y[sg.jE];
      for (let q = sg.jE; q <= iO; q++) ext = dir > 0 ? Math.max(ext, y[q]) : Math.min(ext, y[q]);
      over = (100 * (ext - end) * dir) / Math.abs(sw);
    }
    return { dir, t: L.tc, s0, s1, sP, base: dir > 0 ? start : end, top: dir > 0 ? end : start, local, tA, tB, rise: tB - tA, slew: sg.peak, over, g0, g1 };
  };
  const rows: EdgeRow[] = [];
  const meas: (EdgeMeas | null)[][] = [];
  for (const { e, k } of sel) {
    let ton = NaN;
    for (let j = k + 1; j < edges.length; j++)
      if (edges[j].dir !== e.dir) {
        ton = edges[j].t - e.t;
        break;
      }
    rows.push({ k, t: e.t, dir: e.dir, ton, fits: [] });
    meas.push(ys.map((_, ti) => measure(ti, k)));
  }
  // spectra on a common log-f grid: 1 / longest gate .. the lowest Nyquist of the gates
  const specs: (GateSpectrum | null)[][] = [];
  let fLo = Infinity;
  let fHi = Infinity;
  for (const ms of meas)
    specs.push(
      ms.map((m, ti) => {
        if (!m || !(m.g1 > m.g0)) return null;
        const i0 = lowerBound(x, m.g0);
        const i1 = lowerBound(x, m.g1);
        const ns = Math.max(256, Math.min(4096, pow2(2 * (i1 - i0))));
        fLo = Math.min(fLo, 1 / (m.g1 - m.g0));
        fHi = Math.min(fHi, (ns - 1) / (m.g1 - m.g0) / 2);
        return gateSpectrum(x, ys[ti], m.g0, m.g1, ns);
      }),
    );
  const NF = 400;
  const f = new Float64Array(fHi > fLo && Number.isFinite(fHi) ? NF : 0);
  for (let i = 0; i < f.length; i++) f[i] = fLo * (fHi / fLo) ** (i / (NF - 1));
  rows.forEach((r, ri) => {
    r.fits = ys.map((y, ti) => {
      const m = meas[ri][ti];
      const gs = specs[ri][ti];
      if (!m || !gs) return null;
      const spec = new Float64Array(f.length);
      for (let i = 0; i < f.length; i++) {
        const b = f[i] / gs.df;
        const k0 = Math.floor(b);
        const fr = b - k0;
        spec[i] = k0 + 1 < gs.amp.length ? gs.amp[k0] * (1 - fr) + gs.amp[k0 + 1] * fr : 0;
      }
      const glen = m.g1 - m.g0;
      const fpk = peakFreq(gs, 2 / glen);
      // fit samples: about 16 per period of the strongest peak, at most 160 samples
      const NMAX = 160;
      let dt = glen / (NMAX - 1);
      if (Number.isFinite(fpk) && fpk > 0) dt = Math.min(dt, 1 / (16 * fpk));
      const nfit = Math.max(2, Math.min(NMAX, Math.floor(glen / dt) + 1));
      const fit = fitModes(sampleEven(x, y, m.g0, dt, nfit), dt, o.modes);
      return { m, fit, spec, fpk };
    });
  });
  return { lo, hi, base, top, thr, hyst, maxTrans, band, candidates, edges, rows, f, notes };
}

// ---------------------------------------------------------------- summaries

/** dBµV (or dBµA) of a sine with this peak amplitude (RMS re 1 µ). */
export const dbuOfPeak = (peak: number): number => 20 * Math.log10(Math.max(peak, 1e-300) / Math.SQRT2 / 1e-6);

export interface DirSummary {
  dir: 1 | -1;
  count: number;
  f: number;
  zeta: number;
  q: number;
  amp: number;
  rise: number;
  over: number;
  slew: number;
  kneeR: number;
  kneeOn: number;
}

/** Medians per direction of the dominant mode of trace ti and of the edge measurements. */
export function summarize(rows: EdgeRow[], ti: number): DirSummary[] {
  const out: DirSummary[] = [];
  for (const dir of [1, -1] as const) {
    const rs = rows.filter((r) => r.dir === dir);
    if (!rs.length) continue;
    const ms = rs.map((r) => r.fits[ti]?.m).filter((m): m is EdgeMeas => !!m);
    const dom = rs.map((r) => r.fits[ti]?.fit.modes[0]).filter((m): m is Mode => !!m);
    const rise = median(ms.map((m) => m.rise));
    const ton = median(rs.map((r) => r.ton));
    const k = kneeFreqs(rise, ton);
    out.push({
      dir,
      count: rs.length,
      f: median(dom.map((m) => m.f)),
      zeta: median(dom.map((m) => m.zeta)),
      q: median(dom.map((m) => m.q)),
      amp: median(dom.map((m) => m.amp)),
      rise,
      over: median(ms.map((m) => m.over)),
      slew: median(ms.map((m) => m.slew)),
      kneeR: k.fr,
      kneeOn: k.fon,
    });
  }
  return out;
}

/** Power average and max hold of the spectra of trace ti over the given rows. */
export function combineSpectra(rows: EdgeRow[], ti: number, nf: number): { avg: Float64Array; max: Float64Array; n: number } {
  const avg = new Float64Array(nf);
  const max = new Float64Array(nf);
  let n = 0;
  for (const r of rows) {
    const s = r.fits[ti]?.spec;
    if (!s || s.length !== nf) continue;
    n++;
    for (let i = 0; i < nf; i++) {
      avg[i] += s[i] * s[i];
      if (s[i] > max[i]) max[i] = s[i];
    }
  }
  for (let i = 0; i < nf; i++) avg[i] = n ? Math.sqrt(avg[i] / n) : 0;
  return { avg, max, n };
}

/** Local maxima of a (at most `count`, each the highest within ±`sep` points, above max·10^(-dr/20)). */
export function peaks(a: ArrayLike<number>, count = 4, sep = 6, dr = 40): number[] {
  let mx = 0;
  for (let i = 0; i < a.length; i++) mx = Math.max(mx, a[i]);
  const out: number[] = [];
  for (let i = 1; i < a.length - 1; i++) {
    if (!(a[i] > mx * 10 ** (-dr / 20))) continue;
    let ok = true;
    for (let j = Math.max(0, i - sep); j <= Math.min(a.length - 1, i + sep) && ok; j++) if (a[j] > a[i] || (a[j] === a[i] && j < i)) ok = false;
    if (ok) out.push(i);
  }
  return out.sort((p, q) => a[q] - a[p]).slice(0, count);
}
