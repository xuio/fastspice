// Magnitude and angle of a complex number with the bits of the engine: hypot and atan2 of
// crates/fs-libm (misc.rs, atan.rs), because Math.hypot and Math.atan2 differ between browsers in
// the last digit. For finite values; slow (the fused multiply-add is exact integer arithmetic).

const bits = new DataView(new ArrayBuffer(8));

/** `x = m * 2^e` with an integer m. */
function split(x: number): [bigint, number] {
  bits.setFloat64(0, x);
  const b = bits.getBigUint64(0);
  const ex = Number((b >> 52n) & 0x7ffn);
  const m = (b & 0xfffffffffffffn) | (ex > 0 ? 1n << 52n : 0n);
  return [b >> 63n ? -m : m, Math.max(ex, 1) - 1075];
}

/** a b + c, rounded once (results in the normal range). */
function fma(a: number, b: number, c: number): number {
  if (a === 0 || b === 0 || c === 0) return a * b + c;
  const [ma, ea] = split(a);
  const [mb, eb] = split(b);
  const [mc, ec] = split(c);
  let e = Math.min(ea + eb, ec);
  let m = ((ma * mb) << BigInt(ea + eb - e)) + (mc << BigInt(ec - e));
  if (m === 0n) return a * b + c;
  // keep 64 bits and whether anything was cut off, so that Number() cannot overflow
  const cut = (m < 0n ? -m : m).toString(2).length - 64;
  if (cut > 0) {
    const n = BigInt(cut);
    const top = m >> n;
    m = top << n === m ? top : top | 1n;
    e += cut;
  }
  // Number() rounds to nearest, ties to even; two factors, since 2^e alone may be 0
  const half = Math.trunc(e / 2);
  return Number(m) * 2 ** half * 2 ** (e - half);
}

/** Biased exponent. */
function exponent(x: number): number {
  bits.setFloat64(0, x);
  return (bits.getUint32(0) >>> 20) & 0x7ff;
}

export function hypot(x: number, y: number): number {
  let a = Math.max(Math.abs(x), Math.abs(y));
  let b = Math.min(Math.abs(x), Math.abs(y));
  if (b === 0) return a;
  const ea = exponent(a);
  if (ea - exponent(b) > 60) return a + b;
  const k = ea > 1523 ? -600 : ea < 573 ? 600 : 0;
  a *= 2 ** k;
  b *= 2 ** k;
  const a2 = a * a;
  const b2 = b * b;
  const sh = a2 + b2;
  const sl = b2 - (sh - a2) + (fma(a, a, -a2) + fma(b, b, -b2));
  const h = Math.sqrt(sh);
  return (h + (fma(-h, h, sh) + sl) / (2 * h)) * 2 ** -k;
}

const PI = [3.141592653589793, 1.2246467991473532e-16];
const PIO2 = [1.5707963267948966, 6.123233995736766e-17];
const T = [-0.33333333333332754, 0.19999999994236317, -0.14285696492943395, 0.11089459142730755];
/** atan(j/16) as high and low part. */
// prettier-ignore
const ATAN = [
  0.0, 0.0,
  0.06241880999595735, -1.5490756308295046e-18,
  0.12435499454676144, -3.1253241424539383e-18,
  0.18534794999569476, 4.180692268843079e-18,
  0.24497866312686414, 1.0698755618734451e-17,
  0.3028848683749714, -1.1010827903001369e-17,
  0.35877067027057225, -2.4623815582638635e-17,
  0.4124104415973873, -1.587652227770689e-17,
  0.4636476090008061, 2.2698777452961687e-17,
  0.5123894603107377, -2.5462781472855804e-17,
  0.5585993153435624, -5.4556305485916264e-18,
  0.6022873461349642, 2.950430737228402e-17,
  0.6435011087932844, 1.5834785051444286e-17,
  0.6823165548747481, 6.943223671560008e-18,
  0.7188299996216245, -2.1478388444456983e-17,
  0.7531512809621944, -2.4256934659182068e-17,
  0.7853981633974483, 3.061616997868383e-17,
];

export function atan2(y: number, x: number): number {
  const a = Math.abs(x);
  const b = Math.abs(y);
  const xneg = x < 0 || Object.is(x, -0);
  const yneg = y < 0 || Object.is(y, -0);
  const swap = b > a;
  const [kh, kl] = swap ? PIO2 : xneg ? PI : [0, 0];
  const s = swap === xneg ? 1 : -1;
  // K + s (h + l)
  const combine = (h: number, l: number) => {
    const vh = kh + s * h;
    const bb = vh - kh;
    const e = kh - (vh - bb) + (s * h - bb);
    return vh + (e + kl + s * l);
  };
  let r: number;
  if (b === 0) r = kh;
  else if (a === 0) r = PIO2[0];
  else {
    const num = swap ? a : b;
    const den = swap ? b : a;
    const t = num / den;
    if (Math.abs(exponent(a) - exponent(b)) > 60) r = kh === 0 ? t : combine(t, 0);
    else {
      const [h, l] = atan01(t, fma(-t, den, num) / den);
      r = combine(h, l);
    }
  }
  return yneg ? -r : r;
}

/** atan(ah + al), ah in [0, 1], as high and low part. */
function atan01(ah: number, al: number): [number, number] {
  const j = ah * 16 + 6755399441055744 - 6755399441055744; // to nearest, ties to even
  const c = j / 16;
  const num = ah - c;
  const den = fma(ah, c, 1);
  const denl = fma(ah, c, 1 - den) + al * c;
  const d = num / den;
  const dl = (fma(-d, den, num) + (al - d * denl)) / den;
  const zz = d * d;
  const p = zz * d * fma(zz, fma(zz, fma(zz, T[3], T[2]), T[1]), T[0]);
  const s = ATAN[2 * j] + d;
  const e = d - (s - ATAN[2 * j]);
  return [s, ATAN[2 * j + 1] + fma(-zz, dl, dl) + p + e];
}
