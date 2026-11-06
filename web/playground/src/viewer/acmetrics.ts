// AC readouts for the Measure panel: gain at the first frequency, peak, -3 dB band
// (from the peak) and, read as a loop gain, the unity-gain crossover with phase margin and the
// -180° crossing with gain margin. Crossings are interpolated linearly in log frequency.

export interface AcMetrics {
  /** Gain at the first frequency (dB). */
  g0: number;
  peakDb: number;
  peakF: number;
  /** -3 dB below the peak: the lower edge (null: the peak is at the start, a low-pass) and the upper one (null: no drop). */
  bwLo: number | null;
  bwHi: number | null;
  /** First 0 dB crossing going down, and 180° + the phase there (wrapped to (-180, 180]). */
  fc: number | null;
  pm: number | null;
  /** First crossing of the phase through -180° (mod 360) after the start, and minus the gain there. */
  f180: number | null;
  gm: number | null;
}

/** x where the line from (x0,y0) to (x1,y1) reaches y, x interpolated in log (both x > 0) or linear. */
function cross(x0: number, x1: number, y0: number, y1: number, y: number): number {
  const t = y1 === y0 ? 0 : (y - y0) / (y1 - y0);
  if (x0 > 0 && x1 > 0) return Math.exp(Math.log(x0) + t * (Math.log(x1) - Math.log(x0)));
  return x0 + t * (x1 - x0);
}

function wrap180(d: number): number {
  let v = d % 360;
  if (v > 180) v -= 360;
  if (v <= -180) v += 360;
  return v;
}

/** `db` = gain in dB, `ph` = unwrapped phase in degrees (math.ts unwrappedPhase), per frequency `f`. */
export function acMetrics(f: ArrayLike<number>, db: ArrayLike<number>, ph: ArrayLike<number>): AcMetrics | null {
  const n = Math.min(f.length, db.length, ph.length);
  if (n < 2) return null;
  let pk = 0;
  for (let i = 1; i < n; i++) if (db[i] > db[pk]) pk = i;
  const lvl = db[pk] + 20 * Math.log10(Math.SQRT1_2); // -3.01 dB: half power, as .meas ... 0.7071
  let bwHi: number | null = null;
  for (let i = pk + 1; i < n; i++)
    if (db[i] < lvl) {
      bwHi = cross(f[i - 1], f[i], db[i - 1], db[i], lvl);
      break;
    }
  let bwLo: number | null = null;
  for (let i = pk - 1; i >= 0; i--)
    if (db[i] < lvl) {
      bwLo = cross(f[i], f[i + 1], db[i], db[i + 1], lvl);
      break;
    }
  let fc: number | null = null, pm: number | null = null;
  for (let i = 1; i < n; i++)
    if (db[i - 1] >= 0 && db[i] < 0) {
      fc = cross(f[i - 1], f[i], db[i - 1], db[i], 0);
      const t = db[i] === db[i - 1] ? 0 : (0 - db[i - 1]) / (db[i] - db[i - 1]);
      pm = wrap180(180 + ph[i - 1] + t * (ph[i] - ph[i - 1]));
      break;
    }
  // -180° crossing: the unwrapped phase passes an odd multiple of 180°
  let f180: number | null = null, gm: number | null = null;
  for (let i = 1; i < n && f180 === null; i++) {
    const a = ph[i - 1], b = ph[i];
    const lo = Math.min(a, b), hi = Math.max(a, b);
    // odd multiples of 180 in (lo, hi]
    for (let k = Math.ceil((lo - 180) / 360); 180 + 360 * k <= hi; k++) {
      const target = 180 + 360 * k;
      if (target <= lo) continue;
      f180 = cross(f[i - 1], f[i], a, b, target);
      const t = b === a ? 0 : (target - a) / (b - a);
      gm = -(db[i - 1] + t * (db[i] - db[i - 1]));
      break;
    }
  }
  return { g0: db[0], peakDb: db[pk], peakF: f[pk], bwLo, bwHi, fc, pm, f180, gm };
}
