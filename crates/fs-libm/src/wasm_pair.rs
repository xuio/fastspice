//! Two-lane Wasm math for W2. Return None to evaluate both lanes with the scalar
//! functions if either needs special handling or the existing FMA probe fails.
//! Match the rounding order of exp_dd / exp_t and log_dd / log_fast_core.
//! FAST selects the scalar function to match, independent of the SIMD choice.
use crate::{consts::*, tables::EXP_TAB};
use core::arch::wasm32::*;
use core::arch::wasm32::{
    f64x2_add as add, f64x2_mul as mul, f64x2_neg as neg, f64x2_relaxed_madd as mad,
    f64x2_splat as c, f64x2_sub as sub,
};

#[inline(always)]
fn two_sum(a: v128, b: v128) -> (v128, v128) {
    let s = add(a, b);
    let bb = sub(s, a);
    (s, add(sub(a, sub(s, bb)), sub(b, bb)))
}

#[inline(always)]
fn unpack(x: v128) -> [f64; 2] {
    [f64x2_extract_lane::<0>(x), f64x2_extract_lane::<1>(x)]
}

#[inline]
pub(crate) fn exp<const FAST: bool>(v: [f64; 2]) -> Option<[f64; 2]> {
    let x = f64x2(v[0], v[1]);
    // Stay in the central interval of exp_dd to avoid rescaling the result.
    let bound = if FAST {
        f64::from_bits(crate::exp::EXP_LIM_BITS)
    } else {
        512.0
    };
    if !i64x2_all_true(f64x2_le(f64x2_abs(x), c(bound))) || !crate::fma::fused() {
        return None;
    }
    let z = mad(x, c(INVLN2N), c(EXP_SHIFT));
    let nk = neg(sub(z, c(EXP_SHIFT)));
    let rh = mad(nk, c(LN2N_HI), x);
    // The low seven bits index the table. As in exp_dd, shift the remaining
    // exponent contribution into place and add it to the stored scale bits.
    let a = ((u64x2_extract_lane::<0>(z) & (EXP_N - 1)) * 2) as usize;
    let b = ((u64x2_extract_lane::<1>(z) & (EXP_N - 1)) * 2) as usize;
    let tail = u64x2(EXP_TAB[a], EXP_TAB[b]);
    let scale = i64x2_add(u64x2(EXP_TAB[a + 1], EXP_TAB[b + 1]), i64x2_shl(z, 45));
    let r = if FAST { mad(nk, c(LN2N_LO), rh) } else { rh };
    let rr = mul(r, r);
    let p = mad(
        rr,
        mad(r, c(EXP_C3), c(EXP_C2)),
        mad(r, c(EXP_C1), c(EXP_C0)),
    );
    if FAST {
        return Some(unpack(mad(scale, mad(rr, p, add(tail, r)), scale)));
    }
    let rl = mad(nk, c(LN2N_LO), c(0.));
    let (th, te) = two_sum(rh, tail);
    let tl = add(add(mad(rh, add(rl, tail), mul(rr, p)), rl), te);
    let ph = mul(scale, th);
    let pe = mad(scale, th, neg(ph));
    let s = add(scale, ph);
    let se = add(sub(scale, s), ph);
    Some(unpack(add(s, add(se, add(pe, mul(scale, tl))))))
}

#[inline]
pub(crate) fn log<const FAST: bool>(v: [f64; 2]) -> Option<[f64; 2]> {
    let [a, b] = v;
    if crate::log::log_is_special(a.to_bits())
        || crate::log::log_is_special(b.to_bits())
        || !crate::fma::fused()
    {
        return None;
    }
    let (z0, k0, i0, h0, l0) = crate::log::log_front(a.to_bits());
    let (z1, k1, i1, h1, l1) = crate::log::log_front(b.to_bits());
    let r = mad(f64x2(z0, z1), f64x2(i0, i1), c(-1.));
    let kd = f64x2(k0, k1);
    let t1 = mad(kd, c(LN2HI_LOG), f64x2(h0, h1));
    let hi = add(t1, r);
    let lo1 = add(sub(t1, hi), r);
    let lo2 = mad(kd, c(LN2LO_LOG), f64x2(l0, l1));
    let r2 = mul(r, r);
    let q0 = mad(r, c(POWLOG_A2), c(POWLOG_A1));
    let q1 = mad(r, c(POWLOG_A4), c(POWLOG_A3));
    let q2 = mad(r, c(POWLOG_A6), c(POWLOG_A5));
    if FAST {
        let q = mad(r2, mad(r2, q2, q1), q0);
        let p = mad(r2, q, mad(r, c(POWLOG_A0), c(-0.5)));
        return Some(unpack(add(hi, mad(r2, p, add(lo1, lo2)))));
    }
    let ar = mul(c(-0.5), r);
    let ar2 = mul(r, ar);
    let ar2l = mad(r, ar, neg(ar2));
    let h = add(hi, ar2);
    let lo3 = add(sub(hi, h), ar2);
    let r2l = mad(r, r, neg(r2));
    let r3 = mul(r2, r);
    let r3l = add(mad(r2, r, neg(r3)), mul(r2l, r));
    let q = mad(mul(r2, r2), q2, mad(r2, q1, q0));
    let ph = mul(r3, c(POWLOG_A0));
    let pe = mad(r3, c(POWLOG_A0), neg(ph));
    let (h2, lo4) = two_sum(h, ph);
    let p = add(mad(r3, mul(r, q), pe), mul(r3l, c(POWLOG_A0)));
    Some(unpack(add(
        h2,
        add(add(add(add(add(ar2l, p), lo2), lo1), lo3), lo4),
    )))
}
