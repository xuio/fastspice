//! Correctly rounded software `fma` out of double-precision additions and multiplications, for
//! WebAssembly hosts without a fused instruction (Safari before relaxed SIMD: the integer
//! routine of the C library was half of the run time there). Same bits as a hardware fma for
//! every input: round to nearest even, subnormals, overflow, infinities, signed zeros; a NaN is
//! a NaN. Three steps, the first that can decide returns:
//!
//! 0. **`c == 0`**: the result is the rounded product (a quarter of the engine's calls).
//! 1. **Rounding test** (Ziv 1991; half of the calls: `|c|` well above `|a b|`): the sum
//!    `s = RN(c + RN(a b))` is the result unless the rounding error of the product could move it.
//! 2. **Exact product and rounding to odd**: `a b = p + pl` (Veltkamp's splitting, Dekker 1971),
//!    `c + p = s + sl` (2Sum, Knuth), result `RN(s + z)`, `z = RN(sl + pl)`, with `z` rounded to
//!    odd in the rare case where that matters (Boldo + Melquiond 2008, "Emulation of FMA and
//!    correctly rounded sums: proved algorithms using rounding to odd"; the order of the sums
//!    here differs from theirs, so the argument is given in full below).
//!
//! Everything out of the exponent range of step 2 takes `f64::mul_add` (the C library).
//!
//! Notation: `RN` round to nearest even, `ulp(x)` the spacing of the doubles in the binade of
//! `x`, at least `2^-1074`. An addition whose result is below `2^-1021` is exact.
//!
//! # 2Sum
//! `sl` is exact whenever `s` is finite and no intermediate overflows. Only the first subtraction
//! `s - p` can overflow then, for `|c|` = the largest double (Boldo, Graillat, Muller 2017, "On
//! the robustness of the 2Sum and Fast2Sum algorithms"); `sl` is then `inf - inf` = NaN, as it is
//! for an infinite `s`. |sl| <= min(|c|, |p|).
//!
//! # Step 1
//! `e = RN(E p)`, `E = 2^-52 (1 + 2^-20)`; if `RN(s + RN(sl - e)) = RN(s + RN(sl + e))` and
//! `|s| >= 2^-900`, the result is `s`. NaN and infinity fail the comparison (above).
//! - `|p| >= 2^-960`: `|pl| <= 2^-53 |p|`, and since `|sl| <= |p|` the rounding error of
//!   `sl ± e` is at most `2^-53 (|p| + |e|)`, so `RN(sl + |e|) >= sl + 2^-53 |p| >= sl + pl` and
//!   likewise below. Rounding is monotonic: `RN(s + sl + pl)` = the result and `RN(s + sl) = s`
//!   both lie between the two equal values.
//! - `|p| < 2^-960`: `|a b|` and `|p|` are less than a quarter of `ulp(c)` (as `|c| > 2^-901`), so
//!   the result and `s` are both `c`.
//!
//! # Step 2
//! `2^-968 <= |p| <= 2^1020`. The product of the last places of `a` and `b` is at least
//! `2^-1074` (`|a b| < 2^106` times it), so all partial products and `pl` are exact; a splitting
//! that overflows gives NaN. Let `w = sl + pl` (exact), `z = RN(w)`.
//! - `sl = 0`: `z = w`, the last addition is the only rounding.
//! - `sl != 0`: let `m = min(ulp(c), ulp(p))`. `c + p` is a multiple of `m` and not a double, so
//!   `|c + p| > 2^53 m` and `ulp(s) >= 2 m`. If `m = ulp(p)`, `|pl| <= m / 2 <= ulp(s) / 4`. Else
//!   `m = ulp(c)`, `|c| < 2^53 m < |c + p|`, so `|p| < 2 |c + p|`, `|p| <= 2 |s|` and
//!   `|pl| <= ulp(p) / 2 <= ulp(s)`. With `|sl| <= ulp(s) / 2`: `|w| <= 1.5 ulp(s)`. The points
//!   where the rounding of `s + w` changes (doubles and midpoints) are then
//!   `s + k ulp(s) / 4` with integers `|k| <= 6`. The numbers `k ulp(s) / 4` are doubles, so `z` is
//!   on the same side of each as `w`, or on it. `RN(s + z)` can thus differ from `RN(s + w)` only
//!   if `z` is one of them and not equal to `w`. An inexact `z` is a normal number, and `k` has at
//!   most three bits, so the low 48 bits of such a `z` are zero: [`on_boundary`] looks at these
//!   only. There `z` is replaced by its neighbour with an odd last bit on the side of `w`: it is
//!   strictly on the side of `w`, and the next such point is far away.
//!
//! A NaN out of an overflow above (the canonical one: WebAssembly core specification, "NaN
//! propagation") and an infinity have zeros in the low 48 bits too, so the fast path needs no
//! test for them.

const fn pow2(e: i64) -> f64 {
    f64::from_bits(((1023 + e) as u64) << 52)
}
/// Veltkamp's constant for 53 bits: `2^27 + 1`.
const SPLIT: f64 = 134_217_729.0;
/// `2^-52 (1 + 2^-20)`.
const E: f64 = pow2(-52) + pow2(-72);
/// Smallest `|s|` of step 1.
const S_MIN: f64 = pow2(-900);
/// Range of `|p|` of step 2.
const P_MIN: f64 = pow2(-968);
const P_MAX: f64 = pow2(1020);

/// Single-rounding `a * b + c`. Steps 0 and 1 are inlined into the caller (they decide most
/// calls, and the caller goes on with `s` ahead of the test: 10 % of the engine's time in jsc,
/// 15 % in V8, for 9 % more module), step 2 is one function.
#[inline(always)]
pub(crate) fn fma(a: f64, b: f64, c: f64) -> f64 {
    let p = a * b;
    if c == 0.0 && p != 0.0 {
        return p;
    }
    let (s, sl) = two_sum(c, p);
    let e = p * E;
    #[allow(clippy::float_cmp)] // exact by design
    if s + (sl - e) == s + (sl + e) && s.abs() >= S_MIN {
        return s;
    }
    exact(a, b, c, p, s, sl)
}

/// Step 2. `p = RN(a b)`, `(s, sl)` = 2Sum of `c` and `p`.
#[inline(never)]
fn exact(a: f64, b: f64, c: f64, p: f64, s: f64, sl: f64) -> f64 {
    if !(p.abs() >= P_MIN && p.abs() <= P_MAX) {
        return extreme(a, b, c);
    }
    let (ta, tb) = (SPLIT * a, SPLIT * b);
    let (ah, bh) = (ta - (ta - a), tb - (tb - b));
    let (al, bl) = (a - ah, b - bh);
    let pl = ((ah * bh - p) + ah * bl + al * bh) + al * bl;
    let z = sl + pl;
    if z.to_bits() << 16 == 0 {
        return on_boundary(a, b, c, s, sl, pl);
    }
    s + z
}

/// `(RN(c + p), error)`.
#[inline(always)]
fn two_sum(c: f64, p: f64) -> (f64, f64) {
    let s = c + p;
    let cc = s - p;
    (s, (c - cc) + (p - (s - cc)))
}

/// Step 2 with `z = RN(sl + pl)` possibly on a rounding boundary of `s + z`, or not finite.
#[cold]
#[inline(never)]
fn on_boundary(a: f64, b: f64, c: f64, s: f64, sl: f64, pl: f64) -> f64 {
    let (z, t) = two_sum(sl, pl);
    if !z.is_finite() {
        return extreme(a, b, c);
    }
    let mut bits = z.to_bits();
    if t != 0.0 && bits & 1 == 0 {
        // towards the exact sum: away from zero if the error has the sign of z
        if (t > 0.0) == (z > 0.0) {
            bits += 1;
        } else {
            bits -= 1;
        }
    }
    s + f64::from_bits(bits)
}

/// Zero products, and what is out of the range of step 2.
#[cold]
#[inline(never)]
#[allow(clippy::disallowed_methods)] // the reference routine
fn extreme(a: f64, b: f64, c: f64) -> f64 {
    if a == 0.0 || b == 0.0 {
        return a * b + c; // exact product
    }
    if c == 0.0 {
        return a * b; // also with the sign of a product that rounds to zero
    }
    a.mul_add(b, c)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // the reference is f64::mul_add
mod tests {
    use super::{P_MAX, P_MIN, S_MIN, pow2};

    fn same(x: f64, y: f64) -> bool {
        x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan())
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            // xorshift64* (Vigna 2016)
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }
        fn below(&mut self, n: u64) -> i64 {
            (((self.next() >> 32) * n) >> 32) as i64
        }
        fn pick<T: Copy>(&mut self, x: &[T]) -> T {
            x[self.below(x.len() as u64) as usize]
        }
        /// Random sign, biased exponent `e` (clamped), and a mantissa that is random, has only
        /// high bits, only low bits, long runs of ones, or two bits.
        fn num(&mut self, e: i64) -> f64 {
            const M: u64 = (1 << 52) - 1;
            let (r, k) = (self.next(), self.below(53) as u32);
            let m = match self.below(8) {
                0..=3 => r & M,
                4 => r & M & !(M >> k),
                5 => (r & M) >> k,
                6 => M ^ ((r & M) >> k),
                _ => ((1u64 << k) >> 1) ^ (1 << self.below(52)),
            };
            f64::from_bits(((e.clamp(0, 2047) as u64) << 52) | m | (r & (1 << 63)))
        }
        fn triple(&mut self) -> (f64, f64, f64) {
            match self.below(16) {
                // like exponents
                0..=2 => {
                    let (ea, eb) = (1003 + self.below(41), 1003 + self.below(41));
                    let ec = ea + eb - 1023 - 60 + self.below(121);
                    (self.num(ea), self.num(eb), self.num(ec))
                }
                // cancellation: c some ulps from -a b, or a relative 2^-j away
                3 | 4 => {
                    let (a, b) = (self.num(1023), self.num(1023));
                    let d = self.below(9) as u64;
                    let c = (-(a * b)).to_bits().wrapping_add(d).wrapping_sub(4);
                    (a, b, f64::from_bits(c))
                }
                5 => {
                    let (a, b) = (self.num(1023), self.num(1023));
                    (a, b, -(a * b) * (1.0 + pow2(-self.below(60))))
                }
                // a b near k / 4 ulp of c, exactly or a little off
                6..=8 => {
                    let c = self.num(1083);
                    let h = pow2(6) * self.pick(&[0.5, 1.0, 1.5, 2.0, 3.0, -0.5, -1.0, -1.5, -3.0]);
                    let x = 1.0 + pow2(-self.below(53));
                    let y = self.pick(&[1.0, 2.0 - x, 1.0 / x, 1.0 - pow2(-53), 1.0 + pow2(-52)]);
                    (h * x, y, c)
                }
                // subnormal products, addends and results
                9 | 10 => {
                    let ea = self.below(1100);
                    let eb = 1023 - ea - 90 + self.below(140);
                    let ec = self.below(4) / 2 * self.below(120);
                    (self.num(ea), self.num(eb), self.num(ec))
                }
                // around the lower limits of the steps
                11 => {
                    let ea = self.below(1100);
                    let eb = 1023 - ea + self.below(190);
                    let ec = self.below(260);
                    (self.num(ea), self.num(eb), self.num(ec))
                }
                // overflow edge and the upper limit of step 2
                12 | 13 => {
                    let ea = 1023 + self.below(1024);
                    let eb = 1023 + 2048 - ea - self.below(8);
                    let ec = 2046 - self.below(8);
                    let c = self.num(ec);
                    let c = if self.below(16) == 0 {
                        f64::MAX.copysign(c)
                    } else {
                        c
                    };
                    (self.num(ea), self.num(eb), c)
                }
                14 => (self.special(), self.special(), self.special()),
                _ => (self.any(), self.any(), self.any()),
            }
        }
        fn any(&mut self) -> f64 {
            f64::from_bits(self.next())
        }
        fn special(&mut self) -> f64 {
            let x = self.any();
            let v = self.pick(&[
                0.0,
                f64::INFINITY,
                f64::NAN,
                f64::MAX,
                f64::MIN_POSITIVE,
                f64::from_bits(f64::MIN_POSITIVE.to_bits() - 1),
                5e-324,
                1.0,
                2.0,
                pow2(-53),
                P_MIN,
                P_MAX,
                S_MIN,
                x,
                x,
                x,
            ]);
            if self.next() & 1 == 0 { v } else { -v }
        }
    }

    /// Count from the environment, for the long runs.
    fn count(default: u64) -> u64 {
        std::env::var("FS_SOFTFMA_N").map_or(default, |s| s.parse().unwrap())
    }

    /// Against `f64::mul_add`: the hardware instruction natively, the C library on wasm.
    #[test]
    fn random_triples() {
        let seed = std::env::var("FS_SOFTFMA_SEED").map_or(1, |s| s.parse().unwrap());
        let mut r = Rng(0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(2 * seed + 1));
        for _ in 0..count(4_000_000) {
            let (a, b, c) = r.triple();
            let (x, y) = (super::fma(a, b, c), a.mul_add(b, c));
            // the C library of wasm loses the sign of a product that rounds to zero, plus zero
            let known = cfg!(target_family = "wasm") && c == 0.0 && x == 0.0 && y == 0.0;
            assert!(same(x, y) || known, "{a:e} {b:e} {c:e}: {x:e}, not {y:e}");
        }
    }

    /// The same triples give the same bits natively (hardware) and on wasm (this module).
    #[test]
    fn digest_of_the_hardware() {
        let mut r = Rng(0x0123_4567_89ab_cdef);
        let mut h = 0u64;
        for _ in 0..10_000_000 {
            let (a, b, c) = r.triple();
            let x = crate::fma(a, b, c);
            let bits = if x.is_nan() { 1 } else { x.to_bits() };
            h = (h.rotate_left(5) ^ bits).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
        assert_eq!(h, 0xdd12_4d16_a950_e641, "{h:#x}");
    }

    /// One case for each way through step 2, with the result worked out by hand.
    #[test]
    fn by_hand() {
        let (one, h) = (1.0, pow2(-27));
        let up = |x: f64| f64::from_bits(x.to_bits() + 1);
        let down = |x: f64| f64::from_bits(x.to_bits() - 1);
        for (a, b, c, r) in [
            // 1 - 2^-54 -+ 2^-150: next to the midpoint below 1 (needs rounding to odd), and on it
            (one + h, one - h, -pow2(-150), down(one)),
            (one + h, one - h, pow2(-150), one),
            (one + h, one - h, 0.0, one),
            // next to the midpoint above 1, on both sides, and on it
            (up(one), pow2(-53), one, up(one)),
            (one - pow2(-53), pow2(-53), one, one),
            (one, pow2(-53), one, one),
            (3.0, pow2(-53), one, one + pow2(-51)), // tie to even
            // the error of a product, exact cancellation, an exact product
            (one + h, one + h, -(one + 2.0 * h), pow2(-54)),
            (3.0, 5.0, -15.0, 0.0),
            (-3.0, 5.0, 15.0, 0.0),
            // zeros: the sum of opposite ones is +0, a product that rounds to zero keeps its sign
            (0.0, -5.0, 0.0, 0.0),
            (0.0, -5.0, -0.0, -0.0),
            (-pow2(-600), pow2(-600), 0.0, -0.0),
            // finite although the product alone overflows; an overflow
            (pow2(512), pow2(512), -1.5 * pow2(1023), pow2(1022)),
            (pow2(1000), pow2(24), f64::MAX, f64::INFINITY),
        ] {
            let x = super::fma(a, b, c);
            assert_eq!(
                x.to_bits(),
                r.to_bits(),
                "{a:e} {b:e} {c:e}: {x:e}, not {r:e}"
            );
        }
    }

    /// All products of special operands.
    #[test]
    fn special_operands() {
        let mut v = vec![0.0, f64::INFINITY, f64::NAN, 1.5, 3.0, 1.0 / 3.0];
        let small = [-1022, -1021, -970, -968, -960, -901, -900, -899, -537, -512];
        let large = [
            -53, 0, 53, 512, 995, 996, 997, 1018, 1019, 1020, 1021, 1022, 1023,
        ];
        for x in small.into_iter().chain(large).map(pow2) {
            v.extend([x, x * (1.0 + pow2(-52)), x * (1.0 - pow2(-53))]);
        }
        v.extend([1, 2, 3, (1 << 52) - 1, (1 << 51) + 1].map(f64::from_bits));
        v.push(f64::MAX);
        let all: Vec<f64> = v.iter().flat_map(|&x| [x, -x]).collect();
        for &a in &all {
            for &b in &all {
                for &c in &all {
                    let (x, y) = (super::fma(a, b, c), a.mul_add(b, c));
                    let known = cfg!(target_family = "wasm") && c == 0.0 && x == 0.0 && y == 0.0;
                    assert!(same(x, y) || known, "{a:e} {b:e} {c:e}: {x:e}, not {y:e}");
                }
            }
        }
    }
}
