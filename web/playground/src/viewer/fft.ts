// FFT of a time-domain trace (no DOM). Not LTspice's exact FFT: the trace is
// resampled to N evenly spaced points by linear interpolation, windowed and transformed with
// an in-place radix-2 FFT (N is a power of two).

/** The FFT pane's windows (unchanged). */
export type WindowKind = "rect" | "hann" | "hamming" | "blackman";
/** The spectrogram's windows: the FFT pane's plus the low-leakage ones. */
export type StftWindowKind = WindowKind | "bh4" | "kaiser" | "flattop";
export const WINDOWS: WindowKind[] = ["rect", "hann", "hamming", "blackman"];
/** The spectrogram's windows: low-leakage first. */
export const STFT_WINDOWS: StftWindowKind[] = ["bh4", "kaiser", "flattop", "hann", "blackman", "hamming", "rect"];
export const WINDOW_LABEL: Record<StftWindowKind, string> = { rect: "Rect", hann: "Hann", hamming: "Hamming", blackman: "Blackman", bh4: "Blackman-Harris 4", kaiser: "Kaiser", flattop: "Flat-top" };
/** Default Kaiser beta (peak sidelobe about -66 dB). */
export const KAISER_BETA = 9;
export const isStftWindow = (v: unknown): v is StftWindowKind => typeof v === "string" && (STFT_WINDOWS as string[]).includes(v);

/** Modified Bessel function I0 (power series; fine for beta <= 30). */
function besselI0(x: number): number {
  let sum = 1;
  let term = 1;
  const q = (x * x) / 4;
  for (let k = 1; k < 200; k++) {
    term *= q / (k * k);
    sum += term;
    if (term < sum * 1e-17) break;
  }
  return sum;
}

/** Symmetric window of n points; `beta` is the Kaiser parameter (other kinds ignore it). */
export function windowCoeffs(kind: StftWindowKind, n: number, beta = KAISER_BETA): Float64Array {
  const w = new Float64Array(n);
  const k = n > 1 ? (2 * Math.PI) / (n - 1) : 0;
  const i0b = kind === "kaiser" ? besselI0(beta) : 1;
  for (let i = 0; i < n; i++) {
    const c = k * i;
    if (kind === "hann") w[i] = 0.5 - 0.5 * Math.cos(c);
    else if (kind === "hamming") w[i] = 0.54 - 0.46 * Math.cos(c);
    else if (kind === "blackman") w[i] = 0.42 - 0.5 * Math.cos(c) + 0.08 * Math.cos(2 * c);
    // 4-term Blackman-Harris (Harris 1978, -92 dB sidelobes)
    else if (kind === "bh4") w[i] = 0.35875 - 0.48829 * Math.cos(c) + 0.14128 * Math.cos(2 * c) - 0.01168 * Math.cos(3 * c);
    // 5-term flat-top (amplitude accurate to about 0.01 dB between bins)
    else if (kind === "flattop") w[i] = 0.21557895 - 0.41663158 * Math.cos(c) + 0.277263158 * Math.cos(2 * c) - 0.083578947 * Math.cos(3 * c) + 0.006947368 * Math.cos(4 * c);
    else if (kind === "kaiser") {
      const r = n > 1 ? (2 * i) / (n - 1) - 1 : 0;
      w[i] = besselI0(beta * Math.sqrt(Math.max(0, 1 - r * r))) / i0b;
    } else w[i] = 1;
  }
  return w;
}

/** Window properties in bins of 1 / length (measured on a 1024-point window, 32x zero padded). */
export interface WindowInfo {
  /** Equivalent noise bandwidth: RBW = enbw / length. */
  enbw: number;
  /** -3 dB and -6 dB full widths of the main lobe. */
  bw3: number;
  bw6: number;
  /** Highest sidelobe (dB re the main lobe). */
  sidelobe: number;
  /** First null (half main-lobe width). */
  null1: number;
  /** Worst amplitude loss of a tone between two bins (scalloping, dB, <= 0). */
  scallop: number;
}

const infoCache = new Map<string, WindowInfo>();

export function windowInfo(kind: StftWindowKind, beta = KAISER_BETA): WindowInfo {
  const key = `${kind}${kind === "kaiser" ? beta : ""}`;
  const hit = infoCache.get(key);
  if (hit) return hit;
  const n = 1024;
  const pad = 32;
  const w = windowCoeffs(kind, n, beta);
  let s1 = 0;
  let s2 = 0;
  for (const v of w) {
    s1 += v;
    s2 += v * v;
  }
  const re = new Float64Array(n * pad);
  const im = new Float64Array(n * pad);
  re.set(w);
  fftInPlace(re, im);
  const half = (n * pad) / 2;
  const a = new Float64Array(half);
  for (let k = 0; k < half; k++) a[k] = 20 * Math.log10(Math.max(Math.hypot(re[k], im[k]) / s1, 1e-300));
  let k = 1;
  while (k < half - 1 && !(a[k] < a[k - 1] && a[k] <= a[k + 1])) k++;
  const null1 = k / pad;
  let side = -Infinity;
  for (let j = k; j < half; j++) side = Math.max(side, a[j]);
  const cross = (lvl: number) => {
    let j = 1;
    while (j < half && a[j] > lvl) j++;
    return (2 * (j - 1 + (a[j - 1] - lvl) / (a[j - 1] - a[j]))) / pad;
  };
  const info: WindowInfo = { enbw: (n * s2) / (s1 * s1), bw3: cross(-3.0103), bw6: cross(-6.0206), sidelobe: side, null1, scallop: a[pad / 2] };
  infoCache.set(key, info);
  return info;
}

/** Bit-reversal permutation and twiddles (cos, -sin) per FFT size, cached. */
const fftTables = new Map<number, { rev: Uint32Array; cos: Float64Array; sin: Float64Array }>();

function tables(n: number) {
  let t = fftTables.get(n);
  if (t) return t;
  const rev = new Uint32Array(n);
  for (let i = 1, j = 0; i < n; i++) {
    let bit = n >> 1;
    for (; j & bit; bit >>= 1) j ^= bit;
    j ^= bit;
    rev[i] = j;
  }
  const cos = new Float64Array(n / 2);
  const sin = new Float64Array(n / 2);
  for (let k = 0; k < n / 2; k++) {
    cos[k] = Math.cos((2 * Math.PI * k) / n);
    sin[k] = -Math.sin((2 * Math.PI * k) / n);
  }
  t = { rev, cos, sin };
  if (fftTables.size > 16) fftTables.clear();
  fftTables.set(n, t);
  return t;
}

/** In-place iterative radix-2 FFT; re/im length must be a power of two (cached twiddle tables). */
export function fftInPlace(re: Float64Array, im: Float64Array): void {
  const n = re.length;
  if (n !== im.length || (n & (n - 1)) !== 0) throw new Error("FFT length must be a power of two");
  if (n < 2) return;
  const { rev, cos, sin } = tables(n);
  for (let i = 1; i < n; i++) {
    const j = rev[i];
    if (i < j) {
      const a = re[i];
      re[i] = re[j];
      re[j] = a;
      const b = im[i];
      im[i] = im[j];
      im[j] = b;
    }
  }
  for (let len = 2; len <= n; len <<= 1) {
    const h = len >> 1;
    const step = n / len;
    for (let i = 0; i < n; i += len) {
      for (let j = 0, t = 0; j < h; j++, t += step) {
        const a = i + j;
        const b = a + h;
        const cr = cos[t];
        const ci = sin[t];
        const tr = re[b] * cr - im[b] * ci;
        const ti = re[b] * ci + im[b] * cr;
        re[b] = re[a] - tr;
        im[b] = im[a] - ti;
        re[a] += tr;
        im[a] += ti;
      }
    }
  }
}

/** Linear resampling of (x, y) to n evenly spaced points over [x0, x1]. */
export function resample(x: ArrayLike<number>, y: ArrayLike<number>, n: number, x0: number, x1: number): Float64Array {
  const out = new Float64Array(n);
  const dt = n > 1 ? (x1 - x0) / (n - 1) : 0;
  let j = 0;
  for (let i = 0; i < n; i++) {
    const t = x0 + i * dt;
    while (j + 1 < x.length - 1 && x[j + 1] < t) j++;
    const xa = x[j];
    const xb = x[Math.min(j + 1, x.length - 1)];
    const f = xb > xa ? Math.min(1, Math.max(0, (t - xa) / (xb - xa))) : 0;
    out[i] = y[j] + f * (y[Math.min(j + 1, x.length - 1)] - y[j]);
  }
  return out;
}

export interface Spectrum {
  /** Bin frequencies in Hz, 0 .. fs/2. */
  freq: Float64Array;
  /** Amplitude per bin (peak, window-gain corrected; DC not doubled). */
  mag: Float64Array;
  /** Same in dB (20 log10). */
  db: Float64Array;
}

/** Spectrum of y(x) over [x0, x1] with n points (power of two) and the given window. */
export function spectrum(x: ArrayLike<number>, y: ArrayLike<number>, n: number, kind: StftWindowKind, x0 = x[0], x1 = x[x.length - 1]): Spectrum {
  const re = resample(x, y, n, x0, x1);
  const im = new Float64Array(n);
  const w = windowCoeffs(kind, n);
  let gain = 0;
  for (let i = 0; i < n; i++) {
    re[i] *= w[i];
    gain += w[i];
  }
  fftInPlace(re, im);
  const half = n / 2 + 1;
  const dt = (x1 - x0) / (n - 1);
  const freq = new Float64Array(half);
  const mag = new Float64Array(half);
  const db = new Float64Array(half);
  for (let k = 0; k < half; k++) {
    freq[k] = k / (n * dt);
    const a = (Math.hypot(re[k], im[k]) / gain) * (k === 0 || k === n / 2 ? 1 : 2);
    mag[k] = a;
    db[k] = 20 * Math.log10(Math.max(a, 1e-300));
  }
  return { freq, mag, db };
}

/** Smallest power of two >= n, clamped to [min, max]. */
export function nextPow2(n: number, min = 256, max = 1 << 20): number {
  let p = min;
  while (p < n && p < max) p <<= 1;
  return p;
}

// Short-time FFT (spectrogram) core, no DOM. Each frame is resampled to `nwin`
// evenly spaced points (linear interpolation; SPICE time steps are not uniform), windowed and
// transformed like spectrum(): amplitude per bin = sine peak, window-gain corrected.

/** Frame layout of a short-time FFT over [t0, t1]. */
export interface StftPlan {
  t0: number;
  t1: number;
  /** Points per frame (power of two). */
  nwin: number;
  /** Resample step (s); frame length len = nwin * dt, bin spacing df = 1 / len. */
  dt: number;
  len: number;
  /** Time between frame starts (s). */
  hop: number;
  frames: number;
  /** The last frame is shifted back to end at t1 (the hop grid does not reach t1 exactly). */
  lastShift: boolean;
  /** The asked window was longer than the range: one frame of the whole range. */
  shrunk: boolean;
  /** More frames than maxFrames: the hop was raised (less overlap than asked). */
  capped: boolean;
  /** Mean stored time step over the range (stftPlanFor; the default f max is its Nyquist frequency). */
  meanDt?: number;
}

export interface StftAsk {
  /** Frame length in s, 0 = automatic (about 1/50 of the range, a power of two in samples). */
  len: number;
  /** Overlap 0 .. < 1 (0.75 = 75 %). */
  overlap: number;
  /** At most this many frames (about the pane's pixel width). */
  maxFrames: number;
  /** Points per frame bounds (powers of two). */
  minWin?: number;
  maxWin?: number;
}

/** Power of two nearest to v in log2, clamped to [lo, hi]. */
function pow2Near(v: number, lo: number, hi: number): number {
  const p = 2 ** Math.round(Math.log2(Math.max(v, 1)));
  return Math.min(hi, Math.max(lo, p));
}

/**
 * Frame layout for `points` samples over [t0, t1]. The resample step is the mean sample step
 * (automatic length) or len / nwin (given length; nwin = the next power of two that resolves
 * the mean step); frames start every hop = nwin (1 - overlap) steps; when the hop grid does not
 * end at t1, one more frame is added that ends at t1 (`lastShift`), so every frame holds data.
 */
export function stftPlan(t0: number, t1: number, points: number, ask: StftAsk): StftPlan | null {
  const span = t1 - t0;
  if (!(span > 0) || !Number.isFinite(span)) return null;
  const lo = ask.minWin ?? 16;
  const hi = ask.maxWin ?? 1 << 16;
  const dt0 = span / Math.max(points - 1, 1);
  const fit = (t: number) => Math.min(hi, Math.max(lo, nextPow2(Math.ceil(t / dt0 - 1e-9), 1, hi)));
  let nwin: number;
  let dt: number;
  let shrunk = false;
  if (ask.len > 0 && ask.len < span) {
    nwin = fit(ask.len);
    dt = ask.len / nwin;
  } else if (ask.len > 0) {
    shrunk = true;
    nwin = fit(span);
    dt = span / nwin;
  } else {
    nwin = pow2Near(span / 50 / dt0, lo, hi);
    dt = dt0;
    if (nwin * dt > span) {
      shrunk = true;
      dt = span / nwin;
    }
  }
  const len = nwin * dt;
  const ov = Math.min(0.99, Math.max(0, ask.overlap));
  let hop = Math.max(1, Math.round(nwin * (1 - ov))) * dt;
  const room = span - len;
  const more = room > len * 1e-9;
  let frames = more ? Math.floor(room / hop + 1e-9) + 1 : 1;
  let lastShift = false;
  if (more && room - (frames - 1) * hop > dt * 0.5) {
    frames += 1;
    lastShift = true;
  }
  let capped = false;
  const maxF = Math.max(2, Math.floor(ask.maxFrames));
  if (frames > maxF) {
    capped = true;
    frames = maxF;
    hop = room / (maxF - 1);
    lastShift = false;
  }
  return { t0, t1, nwin, dt, len, hop, frames, lastShift, shrunk, capped };
}

/** Start time of frame k. */
export function frameStart(pl: StftPlan, k: number): number {
  if (pl.lastShift && k === pl.frames - 1) return pl.t1 - pl.len;
  return pl.t0 + k * pl.hop;
}

/** First index i with x[i] >= t (x rising; x.length if none). */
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

/** y(x) at ts + i dt, i = 0 .. out.length - 1 (linear interpolation; held at the ends). */
export function sampleEven(x: ArrayLike<number>, y: ArrayLike<number>, ts: number, dt: number, out: Float64Array): void {
  const n = x.length;
  let j = Math.max(0, lowerBound(x, ts) - 1);
  for (let i = 0; i < out.length; i++) {
    const t = ts + i * dt;
    while (j + 1 < n - 1 && x[j + 1] < t) j++;
    const xa = x[j];
    const k = Math.min(j + 1, n - 1);
    const xb = x[k];
    const f = xb > xa ? Math.min(1, Math.max(0, (t - xa) / (xb - xa))) : 0;
    out[i] = y[j] + f * (y[k] - y[j]);
  }
}

/** Reusable buffers of one frame transform (re / im = nwin x pad points, zero padded). */
export interface FrameWork {
  re: Float64Array;
  im: Float64Array;
  w: Float64Array;
  gain: number;
}

export function frameWork(nwin: number, kind: StftWindowKind, pad = 1, beta = KAISER_BETA): FrameWork {
  const w = windowCoeffs(kind, nwin, beta);
  let gain = 0;
  for (let i = 0; i < nwin; i++) gain += w[i];
  const nfft = nwin * Math.max(1, pad);
  return { re: new Float64Array(nfft), im: new Float64Array(nfft), w, gain };
}

/** Bins per frame of fw: nfft / 2 + 1. */
export const fwBins = (fw: FrameWork): number => fw.re.length / 2 + 1;

/** FFT of the windowed nwin points in re[0 .. nwin) (zero padded to re.length); amplitudes into out[off ..]. */
function transform(fw: FrameWork, nwin: number, out: Float32Array | Float64Array, off: number): void {
  const { re, im, w, gain } = fw;
  for (let i = 0; i < nwin; i++) re[i] *= w[i];
  re.fill(0, nwin);
  im.fill(0);
  fftInPlace(re, im);
  const half = re.length / 2;
  const g1 = 1 / gain;
  for (let k = 0; k <= half; k++) out[off + k] = Math.sqrt(re[k] * re[k] + im[k] * im[k]) * g1 * (k === 0 || k === half ? 1 : 2);
}

/** Sine-peak amplitude per bin 0 .. nfft/2 of the frame starting at ts, into out[off ..]. */
export function frameSpectrum(x: ArrayLike<number>, y: ArrayLike<number>, ts: number, pl: StftPlan, fw: FrameWork, out: Float32Array | Float64Array, off = 0): void {
  sampleEven(x, y, ts, pl.dt, fw.re.subarray(0, pl.nwin));
  transform(fw, pl.nwin, out, off);
}

export interface StftResult {
  /** Amplitude (sine peak) per frame and bin: mag[f * bins + k]. */
  mag: Float32Array;
  bins: number;
  /** Bin spacing (Hz) = 1 / (len x pad). */
  df: number;
  /** Frame centre times. */
  centres: Float64Array;
}

/** Frame centre times of plan pl. */
export function frameCentres(pl: StftPlan): Float64Array {
  return Float64Array.from({ length: pl.frames }, (_, f) => frameStart(pl, f) + pl.len / 2);
}

/** All frames of plan pl (zero padded x pad). */
export function stft(x: ArrayLike<number>, y: ArrayLike<number>, pl: StftPlan, kind: StftWindowKind, pad = 1, beta = KAISER_BETA): StftResult {
  const fw = frameWork(pl.nwin, kind, pad, beta);
  const bins = fwBins(fw);
  const mag = new Float32Array(pl.frames * bins);
  for (let f = 0; f < pl.frames; f++) frameSpectrum(x, y, frameStart(pl, f), pl, fw, mag, f * bins);
  return { mag, bins, df: 1 / (pl.len * Math.max(1, pad)), centres: frameCentres(pl) };
}

/**
 * The start of a window of length len centred on tc, kept inside [lo, hi] (the run's data):
 * near the ends the window cannot be centred on tc.
 */
export function centredStart(tc: number, len: number, lo: number, hi: number): number {
  return Math.min(Math.max(tc - len / 2, lo), Math.max(lo, hi - len));
}

/**
 * Bin span per output cell (pixel row or column) for cells whose value range is [edge(c),
 * edge(c + 1)) in bin units (fractional bin index; any order): cells covering no bin centre get
 * the nearest bin, cells outside [0, bins - 1] get -1 (lo = hi = -1).
 */
export function cellBins(cells: number, bins: number, edge: (c: number) => number): { lo: Int32Array; hi: Int32Array } {
  const lo = new Int32Array(cells);
  const hi = new Int32Array(cells);
  for (let c = 0; c < cells; c++) {
    let a = edge(c);
    let b = edge(c + 1);
    if (a > b) [a, b] = [b, a];
    if (!(b >= -0.5 && a <= bins - 0.5)) {
      lo[c] = hi[c] = -1;
      continue;
    }
    let ka = Math.ceil(a - 1e-9);
    let kb = Math.ceil(b - 1e-9) - 1;
    if (kb < ka) ka = kb = Math.round((a + b) / 2);
    lo[c] = Math.max(0, ka);
    hi[c] = Math.min(bins - 1, kb);
  }
  return { lo, hi };
}

/** Largest src[off + k] per cell over its bins lo[c] .. hi[c] (-Infinity for -1), so a peak never vanishes. */
export function maxPool(src: ArrayLike<number>, off: number, span: { lo: Int32Array; hi: Int32Array }, out: Float32Array): void {
  const { lo, hi } = span;
  for (let c = 0; c < out.length; c++) {
    let m = -Infinity;
    if (lo[c] >= 0) for (let k = lo[c]; k <= hi[c]; k++) if (src[off + k] > m) m = src[off + k];
    out[c] = m;
  }
}

/**
 * Tick values of a log frequency axis over [min, max] with room for one label per `minPx`
 * of `px`: the decades (every n-th when they do not fit), plus 2x / 5x when fewer than three
 * decades show. uPlot's own log splits start at min's mantissa (10.18 kHz, 101.8 kHz ...).
 */
export function logSplits(min: number, max: number, px: number, minPx = 18): number[] {
  if (!(min > 0) || !(max > min)) return [];
  const room = Math.max(2, Math.floor(px / minPx));
  const k0 = Math.ceil(Math.log10(min) - 1e-9);
  const k1 = Math.floor(Math.log10(max) + 1e-9);
  const decades: number[] = [];
  for (let k = k0; k <= k1; k++) decades.push(Number(`1e${k}`));
  if (decades.length < 3) {
    const fine: number[] = [];
    for (let k = k0 - 1; k <= k1; k++) for (const m of [1, 2, 5]) {
      const v = m * Number(`1e${k}`);
      if (v >= min * (1 - 1e-9) && v <= max * (1 + 1e-9)) fine.push(v);
    }
    if (fine.length <= room) return fine;
  }
  const step = Math.max(1, Math.ceil(decades.length / room));
  return decades.filter((_, i) => i % step === 0);
}

// ---------------------------------------------------------------- EMC analysis
// Narrowband emphasis, peaks, validity and pooling for the spectrogram v2. All levels here are in
// dB of the sine-peak amplitude (20 log10); the viewer converts units.

/** Power-mean pooling: sqrt(mean(src^2)) per cell over its bins (RBW-consistent; -Infinity for -1). */
export function powerPool(src: ArrayLike<number>, off: number, span: { lo: Int32Array; hi: Int32Array }, out: Float32Array): void {
  const { lo, hi } = span;
  for (let c = 0; c < out.length; c++) {
    if (lo[c] < 0) {
      out[c] = -Infinity;
      continue;
    }
    let p = 0;
    for (let k = lo[c]; k <= hi[c]; k++) p += src[off + k] * src[off + k];
    out[c] = Math.sqrt(p / (hi[c] - lo[c] + 1));
  }
}

/** Largest stored step of x inside [a, b] (every segment overlapping it; rule). */
export function maxStep(x: ArrayLike<number>, a: number, b: number): number {
  let i = Math.max(0, lowerBound(x, a) - 1);
  let h = 0;
  for (; i + 1 < x.length && x[i] < b; i++) {
    const d = x[i + 1] - x[i];
    if (d > h && x[i + 1] > a) h = d;
  }
  return h;
}

/** Highest frequency the stored points of [a, b] resolve: 1 / (2 max step) (engine receiver). */
export const fResolved = (x: ArrayLike<number>, a: number, b: number): number => {
  const h = maxStep(x, a, b);
  return h > 0 ? 1 / (2 * h) : Infinity;
};

/**
 * Anchor bins of the local floor: 1 .. bins - 1, geometric (24 per octave) above the bins where
 * that is finer than minStep bins (about half the floor's smallest span). The floor is evaluated at the anchors and interpolated between.
 */
export function floorAnchors(bins: number, minStep = 1): Int32Array {
  const out: number[] = [];
  let k = 1;
  const st = Math.max(1, Math.round(minStep));
  while (k < bins) {
    out.push(k);
    k = Math.max(k + st, Math.round(k * 2 ** (1 / 24)));
  }
  if (bins > 2 && out[out.length - 1] !== bins - 1) out.push(bins - 1);
  return Int32Array.from(out);
}

const MED_N = 31;
/**
 * Quantile of the local floor: the 30th percentile, not the median. With the
 * harmonics preset (16 periods per window) the comb lines' main lobes and skirts cover about half
 * the bins, so the median sat on the skirts (10 dB over the noise between lines, a 15 dB spur read
 * 9 dB); on a smooth envelope the 30th percentile is < 1 dB below the median.
*/
export const FLOOR_Q = 0.3;

/** FLOOR_Q quantile of v[i0 .. i1) (insertion sort into tmp; <= 31 values, no allocation). */
function quantQ(v: Float64Array, i0: number, i1: number, tmp: Float64Array): number {
  const m = i1 - i0;
  for (let i = 0; i < m; i++) {
    const x = v[i0 + i];
    let j = i - 1;
    for (; j >= 0 && tmp[j] > x; j--) tmp[j + 1] = tmp[j];
    tmp[j + 1] = x;
  }
  const q = FLOOR_Q * (m - 1);
  const i = Math.floor(q);
  return i + 1 < m ? tmp[i] + (q - i) * (tmp[i + 1] - tmp[i]) : tmp[i];
}

/**
 * Local floor (dB) at each anchor: the FLOOR_Q quantile of the levels over 1/3 octave around it (at least
 * +-minHalf bins), from at most 31 evenly strided bins of that span (tones and comb lines cover
 * few bins, so the quantile follows the broadband envelope or the noise between lines).
 * The levels are detrended in log frequency first (slope from the quantiles of the lower
 * and the upper half of the span), so a steep envelope (a trapezoid's 1/f^2) over a span wider
 * than 1/3 octave (the low bins, where +-minHalf bins cover octaves) reads near 0 dB above the
 * floor instead of +20 dB; bins inside the DC main lobe (below minHalf / 2, the window's first
 * null) are left out.
 */
export function localFloor(db: ArrayLike<number>, off: number, bins: number, anchors: Int32Array, out: Float32Array, ooff = 0, minHalf = 4): void {
  const tmp = new Float64Array(MED_N);
  const v = new Float64Array(MED_N);
  const u = new Float64Array(MED_N);
  const r = 2 ** (1 / 6) - 1;
  const kmin = Math.max(1, Math.ceil(minHalf / 2));
  for (let a = 0; a < anchors.length; a++) {
    const k = anchors[a];
    const half = Math.max(minHalf, Math.round(k * r));
    let lo = Math.max(kmin, k - half);
    const hi = Math.min(bins - 1, k + half);
    if (hi - lo < 2) lo = Math.max(1, hi - 2);
    const n = hi - lo + 1;
    const m = Math.min(MED_N, n);
    const step = n / m;
    for (let i = 0; i < m; i++) {
      const b = lo + Math.floor(i * step);
      v[i] = db[off + b];
      u[i] = Math.log(b / k);
    }
    const h = m >> 1;
    let s = 0;
    if (h >= 2) {
      let ua = 0;
      let ub = 0;
      for (let i = 0; i < h; i++) ua += u[i];
      for (let i = m - h; i < m; i++) ub += u[i];
      const du = (ub - ua) / h;
      if (du > 0) s = (quantQ(v, m - h, m, tmp) - quantQ(v, 0, h, tmp)) / du;
    }
    if (s !== 0) for (let i = 0; i < m; i++) v[i] -= s * u[i];
    out[ooff + a] = quantQ(v, 0, m, tmp);
  }
}

/** Floor per bin 0 .. bins - 1 (linear between anchors, held at the ends) into out[ooff ..]. */
export function expandFloor(anchors: Int32Array, vals: ArrayLike<number>, voff: number, bins: number, out: Float32Array | Float64Array, ooff = 0): void {
  let a = 0;
  const na = anchors.length;
  for (let k = 0; k < bins; k++) {
    while (a + 1 < na && anchors[a + 1] <= k) a++;
    if (k <= anchors[0] || a + 1 >= na) out[ooff + k] = vals[voff + a];
    else {
      const k0 = anchors[a];
      const k1 = anchors[a + 1];
      out[ooff + k] = vals[voff + a] + ((k - k0) / (k1 - k0)) * (vals[voff + a + 1] - vals[voff + a]);
    }
  }
}

/** The floor at fractional bin k (same interpolation as expandFloor). */
export function floorAt(anchors: Int32Array, vals: ArrayLike<number>, voff: number, k: number): number {
  const na = anchors.length;
  if (!na) return -Infinity;
  if (k <= anchors[0]) return vals[voff];
  if (k >= anchors[na - 1]) return vals[voff + na - 1];
  const j = lowerBound(anchors, k);
  const k0 = anchors[j - 1];
  const k1 = anchors[j];
  return vals[voff + j - 1] + ((k - k0) / (k1 - k0)) * (vals[voff + j] - vals[voff + j - 1]);
}

/** Vertex of the parabola through the dB levels at k - 1, k, k + 1 (Gaussian interpolation of the main lobe). */
export function peakInterp(db: ArrayLike<number>, off: number, bins: number, k: number): { bin: number; level: number } {
  if (k <= 0 || k >= bins - 1) return { bin: k, level: db[off + k] };
  const a = db[off + k - 1];
  const b = db[off + k];
  const c = db[off + k + 1];
  const den = a - 2 * b + c;
  if (!(den < 0)) return { bin: k, level: b };
  const p = Math.max(-0.5, Math.min(0.5, (0.5 * (a - c)) / den));
  return { bin: k + p, level: b - 0.25 * (a - c) * p };
}

/** Full width (bins) where the level stays above `level - 3 dB` around bin k (linear interpolation per side). */
export function width3(db: ArrayLike<number>, off: number, bins: number, k: number, level: number): number {
  const lvl = level - 3.0103;
  let i = k;
  while (i > 0 && db[off + i - 1] > lvl) i--;
  const left = i > 0 ? i - (db[off + i] - lvl) / (db[off + i] - db[off + i - 1]) : 0;
  let j = k;
  while (j < bins - 1 && db[off + j + 1] > lvl) j++;
  const right = j < bins - 1 ? j + (db[off + j] - lvl) / (db[off + j] - db[off + j + 1]) : bins - 1;
  return Math.max(0, right - left);
}

export interface Peak {
  /** Interpolated bin, level (dB), dB above the local floor, -3 dB width (bins). */
  bin: number;
  level: number;
  above: number;
  width: number;
}

const floorAt1 = (fb: ArrayLike<number>, foff: number, bins: number, k: number): number => {
  const i = Math.max(0, Math.min(bins - 2, Math.floor(k)));
  return fb[foff + i] + (k - i) * (fb[foff + i + 1] - fb[foff + i]);
};

/**
 * Local maxima of db[off .. off + bins) that are the largest within +-guard bins and at least
 * `minAbove` dB above the floor (per bin, floorBins), bins kmin .. kmax; the `max` highest above
 * the floor, sorted by bin; levels below minLevel are ignored.
 */
export function findPeaks(db: ArrayLike<number>, off: number, bins: number, floorBins: ArrayLike<number>, foff: number, minAbove: number, guard: number, kmin: number, kmax: number, max: number, minLevel = -Infinity): Peak[] {
  const out: Peak[] = [];
  const g = Math.max(1, Math.round(guard));
  const a1 = Math.min(bins - 2, kmax);
  for (let k = Math.max(1, kmin); k <= a1; k++) {
    const v = db[off + k];
    if (!(v - floorBins[foff + k] >= minAbove) || !(v >= minLevel)) continue;
    let top = true;
    const j1 = Math.min(bins - 1, k + g);
    for (let j = Math.max(0, k - g); j <= j1 && top; j++) if (j !== k && (db[off + j] > v || (db[off + j] === v && j < k))) top = false;
    if (!top) continue;
    const p = peakInterp(db, off, bins, k);
    out.push({ bin: p.bin, level: p.level, above: p.level - floorAt1(floorBins, foff, bins, p.bin), width: width3(db, off, bins, k, p.level) });
  }
  if (out.length > max) {
    out.sort((a, b) => b.above - a.above);
    out.length = max;
    out.sort((a, b) => a.bin - b.bin);
  }
  return out;
}

/** y(x) at ts + i dt by cubic Hermite interpolation (finite-difference slopes; non-uniform x; held at the ends). */
export function sampleEvenCubic(x: ArrayLike<number>, y: ArrayLike<number>, ts: number, dt: number, out: Float64Array): void {
  const n = x.length;
  if (n < 3) return sampleEven(x, y, ts, dt, out);
  const slope = (i: number) => {
    const a = Math.max(0, i - 1);
    const b = Math.min(n - 1, i + 1);
    return x[b] > x[a] ? (y[b] - y[a]) / (x[b] - x[a]) : 0;
  };
  let j = Math.max(0, lowerBound(x, ts) - 1);
  for (let i = 0; i < out.length; i++) {
    const t = ts + i * dt;
    while (j + 1 < n - 1 && x[j + 1] < t) j++;
    const k = Math.min(j + 1, n - 1);
    const h = x[k] - x[j];
    if (!(h > 0) || t <= x[j] || t >= x[k]) {
      out[i] = t <= x[j] ? y[j] : y[k];
      continue;
    }
    const s = (t - x[j]) / h;
    const s2 = s * s;
    const s3 = s2 * s;
    out[i] = (2 * s3 - 3 * s2 + 1) * y[j] + (s3 - 2 * s2 + s) * h * slope(j) + (-2 * s3 + 3 * s2) * y[k] + (s3 - s2) * h * slope(k);
  }
}

export type StftShow = "level" | "floor" | "change";

export interface StftAnalyzeOpts {
  kind: StftWindowKind;
  beta?: number;
  pad?: number;
  show?: StftShow;
  /** Narrowband markers: peaks at least this many dB above the local floor (0 = none). */
  marks?: number;
  /** Estimate the numerical floor (linear vs cubic resample difference). */
  numFloor?: boolean;
}

export interface StftMarks {
  /** Per marker: frame, interpolated bin, level (dB), dB above floor, -3 dB width (bins). */
  frame: Int32Array;
  bin: Float32Array;
  level: Float32Array;
  above: Float32Array;
  width: Float32Array;
}

export interface StftAnalysis extends StftResult {
  /** Emphasis values (amplitude ratio >= 1: 20 log10 = dB above the floor / the time median), or null for "level". */
  disp: Float32Array | null;
  anchors: Int32Array;
  /** Local floor (dB) per frame and anchor: floor[f * anchors.length + a]. */
  floor: Float32Array;
  /** Numerical floor (dB) per frame and anchor, or null. */
  nf: Float32Array | null;
  /** Highest resolved frequency per frame (Hz, rule). */
  fres: Float64Array;
  marks: StftMarks;
  /** Highest resolved bin with a level NF_MARGIN above the numerical floor (or the highest resolved bin), -1 if none. */
  topBin: number;
}

/** Margin above the numerical floor for a level to count as valid (dB). */
export const NF_MARGIN = 10;
/** Markers only within this many dB of the frame's strongest bin (below: window sidelobes / round-off). */
export const MARK_RANGE = 100;
/** At most this many markers per frame. */
export const MARKS_PER_FRAME = 48;

/** Peak search guard (bins) and floor minimum half width (bins) for a window and padding. */
export function peakParams(kind: StftWindowKind, pad: number, beta = KAISER_BETA): { guard: number; minHalf: number } {
  const info = windowInfo(kind, beta);
  return { guard: Math.max(1, Math.round(info.bw3 * pad * 0.75)), minHalf: Math.ceil(info.null1 * pad * 2) };
}

/** Numerical floor (dB per anchor) of the frame at ts: the spectrum of linear minus cubic resampling. */
export function numFloorFrame(x: ArrayLike<number>, y: ArrayLike<number>, ts: number, pl: StftPlan, fw: FrameWork, tmp: Float64Array, dbN: Float32Array, anchors: Int32Array, out: Float32Array, ooff: number, minHalf: number): void {
  const lin = fw.re.subarray(0, pl.nwin);
  sampleEven(x, y, ts, pl.dt, lin);
  sampleEvenCubic(x, y, ts, pl.dt, tmp);
  for (let i = 0; i < pl.nwin; i++) lin[i] -= tmp[i];
  transform(fw, pl.nwin, dbN, 0);
  for (let k = 0; k < dbN.length; k++) dbN[k] = 20 * Math.log10(Math.max(dbN[k], 1e-30));
  localFloor(dbN, 0, dbN.length, anchors, out, ooff, minHalf);
}

const median = (t: Float64Array): number => {
  t.sort();
  const m = t.length;
  return m % 2 ? t[(m - 1) >> 1] : 0.5 * (t[m / 2 - 1] + t[m / 2]);
};

/** The spectrogram's frames plus floor, emphasis, numerical floor, validity and markers (one trace). */
export function stftAnalyze(x: ArrayLike<number>, y: ArrayLike<number>, pl: StftPlan, o: StftAnalyzeOpts): StftAnalysis {
  const pad = Math.max(1, o.pad ?? 1);
  const beta = o.beta ?? KAISER_BETA;
  const r = stft(x, y, pl, o.kind, pad, beta);
  const { mag, bins, df } = r;
  const F = pl.frames;
  const { guard, minHalf } = peakParams(o.kind, pad, beta);
  // no markers inside the DC main lobe (its slope peaks read as "narrowband" below the axis and took marker slots)
  const kDc = Math.max(pad, Math.ceil(windowInfo(o.kind, beta).null1 * pad));
  const anchors = floorAnchors(bins, minHalf / 2);
  const nA = anchors.length;
  const floor = new Float32Array(F * nA);
  const db = new Float32Array(bins);
  const fb = new Float32Array(bins);
  const show = o.show ?? "level";
  const disp = show === "level" ? null : new Float32Array(F * bins);
  const mk: number[][] = [[], [], [], [], []];
  const fres = new Float64Array(F);
  const nf = o.numFloor ? new Float32Array(F * nA) : null;
  const fwN = nf ? frameWork(pl.nwin, o.kind, pad, beta) : null;
  const tmp = new Float64Array(nf ? pl.nwin : 0);
  const dbN = new Float32Array(nf ? bins : 0);
  let topBin = -1;
  for (let f = 0; f < F; f++) {
    const ts = frameStart(pl, f);
    fres[f] = fResolved(x, ts, ts + pl.len);
    const off = f * bins;
    let top = -Infinity;
    for (let k = 0; k < bins; k++) {
      db[k] = 20 * Math.log10(Math.max(mag[off + k], 1e-30));
      if (db[k] > top) top = db[k];
    }
    localFloor(db, 0, bins, anchors, floor, f * nA, minHalf);
    expandFloor(anchors, floor, f * nA, bins, fb);
    const kres = Math.min(bins - 1, Math.floor(fres[f] / df));
    if (disp && show === "floor") for (let k = 0; k < bins; k++) disp[off + k] = 10 ** (Math.max(0, db[k] - fb[k]) / 20);
    if (o.marks && o.marks > 0) {
      for (const p of findPeaks(db, 0, bins, fb, 0, o.marks, guard, kDc, kres, MARKS_PER_FRAME, top - MARK_RANGE)) {
        mk[0].push(f);
        mk[1].push(p.bin);
        mk[2].push(p.level);
        mk[3].push(p.above);
        mk[4].push(p.width);
      }
    }
    if (nf && fwN) {
      numFloorFrame(x, y, ts, pl, fwN, tmp, dbN, anchors, nf, f * nA, minHalf);
      for (let k = kres; k > topBin; k--)
        if (db[k] > floorAt(anchors, nf, f * nA, k) + NF_MARGIN) {
          topBin = k;
          break;
        }
    } else topBin = Math.max(topBin, kres);
  }
  if (disp && show === "change") {
    // per bin: level minus its median over time (<= 31 strided frames)
    const m = Math.min(MED_N, F);
    const t = new Float64Array(m);
    for (let k = 0; k < bins; k++) {
      for (let i = 0; i < m; i++) t[i] = 20 * Math.log10(Math.max(mag[Math.floor((i * F) / m) * bins + k], 1e-30));
      const med = median(t);
      for (let f = 0; f < F; f++) disp[f * bins + k] = 10 ** (Math.max(0, 20 * Math.log10(Math.max(mag[f * bins + k], 1e-30)) - med) / 20);
    }
  }
  const marks: StftMarks = { frame: Int32Array.from(mk[0]), bin: Float32Array.from(mk[1]), level: Float32Array.from(mk[2]), above: Float32Array.from(mk[3]), width: Float32Array.from(mk[4]) };
  return { ...r, disp, anchors, floor, nf, fres, marks, topBin };
}

/**
 * Switching period of y over [t0, t1] from rising mid-level crossings (hysteresis 40 / 60 % of
 * the 5 .. 95 % level span): the median crossing interval, or null with fewer than 3 crossings.
 */
export function detectPeriod(x: ArrayLike<number>, y: ArrayLike<number>, t0: number, t1: number): number | null {
  const i0 = Math.max(0, lowerBound(x, t0));
  const i1 = Math.min(x.length, lowerBound(x, t1) + 1);
  const n = i1 - i0;
  if (n < 8) return null;
  const m = Math.min(4096, n);
  const smp = new Float64Array(m);
  for (let i = 0; i < m; i++) smp[i] = y[i0 + Math.floor((i * n) / m)];
  smp.sort();
  const lo = smp[Math.floor(m * 0.05)];
  const hi = smp[Math.min(m - 1, Math.floor(m * 0.95))];
  const span = hi - lo;
  if (!(span > 0) || !Number.isFinite(span)) return null;
  const thLo = lo + 0.4 * span;
  const thHi = lo + 0.6 * span;
  const mid = lo + 0.5 * span;
  const cross: number[] = [];
  let low = y[i0] < thLo;
  let lastMid = NaN;
  for (let i = i0 + 1; i < i1; i++) {
    const a = y[i - 1];
    const b = y[i];
    if (a < mid && b >= mid) lastMid = x[i - 1] + ((mid - a) / (b - a)) * (x[i] - x[i - 1]);
    if (low && b > thHi) {
      if (Number.isFinite(lastMid)) cross.push(lastMid);
      low = false;
    } else if (!low && b < thLo) low = true;
  }
  if (cross.length < 3) return null;
  const d = cross.slice(1).map((c, i) => c - cross[i]).sort((a, b) => a - b);
  // Post-edge ringing that swings through the hysteresis band adds crossings inside each cycle
  // (led_boost DCM ring 4.3 MHz vs 300 kHz switching: the median interval was the ring). The period
  // is the smallest lag P at which (almost) every crossing repeats: candidates = the most frequent
  // lags over 1 .. 8 crossings (1 % log bins), score = share of crossings with a partner at c + P
  // (+-2 %); the smallest candidate within 90 % of the best score wins (multiples of P score as
  // high). Without a candidate scoring >= 0.6 (frequency varies over the run): the median interval.
  const cs = cross.length > 4000 ? cross.slice(0, 4000) : cross;
  const lb = Math.log(1.01);
  const hist = new Map<number, number>();
  for (let k = 1; k <= 8; k++)
    for (let i = 0; i + k < cs.length; i++) {
      const v = cs[i + k] - cs[i];
      if (v > 0) {
        const b = Math.round(Math.log(v) / lb);
        hist.set(b, (hist.get(b) ?? 0) + 1);
      }
    }
  const cands = [...hist.entries()].sort((a, b) => b[1] - a[1]).slice(0, 12).map(([b]) => Math.exp(b * lb));
  const last = cs[cs.length - 1];
  const score = (P: number): [number, number] => {
    const lo = P * 0.98;
    const hi = P * 1.02;
    let n = 0;
    let hit = 0;
    const dd: number[] = [];
    for (let i = 0; i < cs.length && cs[i] + hi <= last; i++) {
      n++;
      const j = lowerBound(cs, cs[i] + lo);
      if (j < cs.length && cs[j] <= cs[i] + hi) {
        hit++;
        dd.push(cs[j] - cs[i]);
      }
    }
    dd.sort((a, b) => a - b);
    return [n >= 2 ? hit / n : 0, dd.length ? dd[dd.length >> 1] : P];
  };
  const scored = cands.map((P) => score(P));
  const best = Math.max(0, ...scored.map((q) => q[0]));
  if (best >= 0.6) {
    let pick = Infinity;
    for (const [sc, P] of scored) if (sc >= 0.9 * best && P < pick) pick = P;
    if (Number.isFinite(pick)) return pick;
  }
  return d[d.length >> 1];
}

// Spectrogram frame layout over a run and its frequency axis (here, not in stftview.ts, so
// node --test can check them).

/** The options the frame layout and the frequency axis depend on (stftview StftOpts has them). */
export interface StftAxisOpts {
  len: number;
  overlap: number;
  pad: number;
  linF: boolean;
  fmin: number;
  fmax: number;
}

/** Auto preset: "edges" (window = period / 8) while the analysed range spans at most this many switching periods, "harmonics" (16 periods) beyond. */
export const AUTO_EDGE_PERIODS = 20;

/** The preset the auto preset uses for an analysed range of `span` seconds at switching period `period`. */
export function autoPreset(span: number, period: number): "edges" | "harmonics" {
  return span <= AUTO_EDGE_PERIODS * period ? "edges" : "harmonics";
}

/** Resample rate over the Nyquist rate of the shown f max (stftPlanFor fTop): content between f max and (2 x this - 1) f max does not fold into the shown band. */
export const STFT_OVERSAMPLE = 2;

/** Frames x bins per trace at most (memory of one band: 4 M floats = 16 MB per array). */
export const STFT_CELL_BUDGET = 1 << 22;

/** The q quantile of the stored steps of x inside [a, b] (at most 4096 sampled). */
export function stepQuantile(x: ArrayLike<number>, a: number, b: number, q: number): number {
  const i0 = Math.max(0, lowerBound(x, a));
  const i1 = Math.min(x.length - 1, lowerBound(x, b));
  const n = i1 - i0;
  if (n < 1) return (b - a) / 1;
  const m = Math.min(4096, n);
  const d = new Float64Array(m);
  for (let i = 0; i < m; i++) {
    const j = i0 + Math.floor((i * n) / m);
    d[i] = x[j + 1] - x[j];
  }
  d.sort();
  return d[Math.min(m - 1, Math.floor(q * m))];
}

/**
 * The frame layout over the visible part [lo, hi] of the run. The resample step follows the
 * fine steps (10th percentile of the stored steps; SPICE refines around edges, where the fast
 * content is), not the mean step; `res` (a preset's length / overlap) overrides o's. `fTop` (Hz,
 * the highest frequency shown; 0 / omitted = no cap) caps the points per frame.
 */
export function stftPlanFor(x: Float64Array, lo: number, hi: number, o: StftAxisOpts, maxFrames: number, res?: { len: number; overlap: number }, fTop = 0): StftPlan | null {
  const a = Math.max(Number.isFinite(lo) ? lo : -Infinity, x[0]);
  const b = Math.min(Number.isFinite(hi) ? hi : Infinity, x[x.length - 1]);
  if (!(b > a)) return null;
  const mean = Math.max(2, lowerBound(x, b) - lowerBound(x, a) + 1);
  const fine = stepQuantile(x, a, b, 0.1);
  const pts = fine > 0 ? Math.max(mean, Math.min(1e9, (b - a) / fine + 1)) : mean;
  let len = res ? res.len : o.len;
  const overlap = res ? res.overlap : o.overlap;
  // the automatic length is the rule, about 1/50 of the range as a power of
  // two of MEAN steps (the same window length as before); its frames are resampled at the fine step
  if (!(len > 0)) {
    const auto = stftPlan(a, b, mean, { len: 0, overlap, maxFrames });
    if (auto && !auto.shrunk) len = auto.len;
  }
  const meanDt = (b - a) / Math.max(1, mean - 1);
  let pl = stftPlan(a, b, pts, { len, overlap, maxFrames });
  if (!pl) return null;
  // points per frame only as many as the shown f axis needs (STFT_OVERSAMPLE x its
  // Nyquist rate over the window), never fewer than the mean-step count nor more than the
  // fine-step count. 65536-point frames cost ~1 s per band and their bins pushed the cell
  // budget below the pane width (127 instead of 166 frames on flyback run 1).
  if (fTop && fTop > 0 && !pl.shrunk) {
    const floor = stftPlan(a, b, mean, { len: pl.len, overlap, maxFrames })?.nwin ?? pl.nwin;
    const want = nextPow2(Math.ceil(STFT_OVERSAMPLE * 2 * fTop * pl.len - 1e-9), 1, pl.nwin);
    const nwin = Math.min(pl.nwin, Math.max(floor, want));
    if (nwin < pl.nwin) pl = stftPlan(a, b, (b - a) / (pl.len / nwin) + 1, { len: pl.len, overlap, maxFrames }) ?? pl;
  }
  const bins = (pl.nwin * Math.max(1, o.pad)) / 2 + 1;
  if (pl.frames * bins > STFT_CELL_BUDGET) pl = stftPlan(a, b, pts, { len, overlap, maxFrames: Math.max(2, Math.floor(STFT_CELL_BUDGET / bins)) });
  return pl ? { ...pl, meanDt } : null;
}

/** The frequency range shown (the view passes the whole-run plan: fixed per run): auto = the first bin (log) or 0 Hz (linear) to `autoHi` (else the Nyquist frequency of the mean stored step, at most that of the resample step). */
export function fRange(pl: StftPlan, o: StftAxisOpts, autoHi = 0): [number, number] {
  const ny = 0.5 / pl.dt;
  const df = 1 / pl.len;
  // default top (rule): the Nyquist frequency of the mean stored step (the resample step is finer)
  const nyMean = pl.meanDt && pl.meanDt > 0 ? Math.min(ny, 0.5 / pl.meanDt) : ny;
  let hi = o.fmax > 0 ? Math.min(o.fmax, ny) : autoHi > 0 ? Math.min(autoHi, ny) : nyMean;
  // "f from" is honoured as given (a fixed axis; bins below 1 / length are greyed)
  let lo = o.fmin > 0 ? o.fmin : o.linF ? 0 : df;
  if (!(hi > lo)) [lo, hi] = [o.linF ? 0 : df, ny];
  return [lo, hi];
}
