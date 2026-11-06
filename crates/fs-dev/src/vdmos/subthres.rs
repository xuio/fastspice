//! VDMOS `subthres` without `ksubthres`: the softplus width LTspice 17.2.4 derives from it
//! ("subthres alone"; MEASURED, black-box).
//!
//! LTspice smooths the threshold exactly like `ksubthres = k` (whole Vgs sweeps match the
//! softplus law), with `k` a function of `v = sqrt(2*subthres/(tKp*(1 + lambda/mtriode)))` only,
//! with tKp = Kp*W/L at the device temperature (not m) (the square-law overdrive whose current per volt Vds at Vds = 1/mtriode is
//! `subthres`):
//! - `v^2/2 < X_CUT`: `k = 0` (sharp square law);
//! - `v >= 1`: `k = K_CLAMP`;
//! - else `k = -1/ln(z)`, where `z` is the midpoint of the bisection bracket of width 2^-52
//!   that contains `z_true = exp(-(1/v + g(v)))`: `z = (floor(z_true/2^-52) + 1/2)*2^-52`.
//!   Below `v ~ 0.0285` `z_true < 2^-52`, the plateau `k = 1/(53 ln 2)`; above it the steps
//!   `k = -1/ln((m + 1/2)*2^-52)` that LTspice shows. `g` is not identified analytically: a
//!   weighted Chebyshev fit (degree 18 on [0, 1]) of LTspice's measured `1/k - 1/v`
//!   (fit residual <= 1e-7 relative in k for v >= 0.036, LTspice's own scatter ~5e-8; every
//!   measured bisection bucket v = 0.027..0.035 reproduced).

/// Bisection bracket width.
const EPS: f64 = 1.0 / 4_503_599_627_370_496.0; // 2^-52

/// `k` for `v >= 1` (measured: v = 1.0 .. 1.2 and x = 0.56 .. 10, vdmos_sub_v/_x).
pub(super) const K_CLAMP: f64 = 0.668894868734;

/// Cutoff in `x = subthres/(tKp*(1 + lambda/mtriode))`: below, `k = 0` (measured: 3.745e-6
/// sharp, 3.75e-6 plateau; lambda 0.1/0.5, Kp 1/4, 85 C with tKp: vdmos_sub_a/_b).
pub(super) const X_CUT: f64 = 3.75e-6;

/// Chebyshev coefficients of `g(v) = 1/k - 1/v` on `v` in [0, 1] (`t = 2v - 1`),
/// fit (deg 18, LTspice data vdmos_sub_v).
const G_CHEB: [f64; 19] = [
    0.7099626981714704,
    -0.24674146274159983,
    0.035548621728155406,
    -0.004706804980870671,
    0.0016440694684697445,
    -0.0011116564488284715,
    0.0005503937285200092,
    -0.00015353515740150792,
    -1.0271913361187295e-05,
    3.358873515402958e-05,
    -1.0832504982714956e-05,
    -1.0280358229248062e-05,
    1.8047808790889857e-05,
    -1.619870460017828e-05,
    1.0724686446854709e-05,
    -5.635839939490722e-06,
    2.3165525669876307e-06,
    -6.582045880134169e-07,
    1.2199074338470552e-07,
];

/// `g(v)` by Clenshaw's recurrence (only `+`/`*`: bitwise the same on every platform).
fn g_fit(v: f64) -> f64 {
    let t = 2.0 * v - 1.0;
    let (mut b1, mut b2) = (0.0f64, 0.0f64);
    for &c in G_CHEB[1..].iter().rev() {
        let b0 = 2.0 * t * b1 - b2 + c;
        b2 = b1;
        b1 = b0;
    }
    t * b1 - b2 + G_CHEB[0]
}

/// Softplus width `k` LTspice uses for `subthres` alone. Inputs: `subthres >= 0`, `tkp > 0`
/// (Kp*W/L at the device temperature, without m), `lambda >= 0`, `mtr > 0` (the caller declines
/// everything else). `Err` (a loud decline) for the one region not probed: the cutoff edge
/// with lambda > 0 and mtriode != 1.
pub(super) fn width(subthres: f64, tkp: f64, lambda: f64, mtr: f64) -> Result<f64, &'static str> {
    // lambda enters as the current at Vds = 1/mtriode (vdmos_sub_a r100_*: lambda/mtriode)
    let x = subthres / (tkp * (1.0 + lambda / mtr));
    if lambda > 0.0 && mtr != 1.0 && (X_CUT * 0.95..=X_CUT * 1.05).contains(&x) {
        return Err("cutoff edge with lambda > 0 and mtriode != 1 not probed");
    }
    if x < X_CUT {
        return Ok(0.0);
    }
    let v = fs_libm::sqrt(2.0 * x);
    if v >= 1.0 {
        return Ok(K_CLAMP);
    }
    let z_true = fs_libm::exp(-(1.0 / v + g_fit(v)));
    // z_true < 1 here, so z_true/EPS < 2^52 and m + 1/2 is exact
    let z = ((z_true / EPS).floor() + 0.5) * EPS;
    Ok(-1.0 / fs_libm::log(z))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LTspice 17.2.4 widths (k from Id at Vgs = Vto; vdmos_sub_v/_x, vdmos_sub_a): plateau,
    /// bisection steps, mid range, clamp, cutoff, lambda/mtriode, W/L via tkp.
    #[test]
    fn width_matches_ltspice() {
        let w = |s: f64, kp: f64, lam: f64, mtr: f64| width(s, kp, lam, mtr).unwrap();
        let rel = |a: f64, b: f64| (a / b - 1.0).abs();
        // plateau 1/(53 ln 2) (LTspice 0.0272206614886, its scatter 1.2e-8)
        let plateau = 1.0 / (53.0 * std::f64::consts::LN_2);
        assert!(rel(w(1e-5, 1.0, 0.0, 1.0), plateau) < 1e-15);
        assert_eq!(w(3.75e-6, 1.0, 0.0, 1.0), w(1e-5, 1.0, 0.0, 1.0)); // probe c0_3.7500e-06
        assert!(rel(plateau, 0.0272206614886) < 2e-8);
        // cutoff: 3.745e-6 sharp, with lambda in subthres/(Kp(1+lambda)) (c0.1_4.100e-6: 0)
        assert_eq!(w(3.745e-6, 1.0, 0.0, 1.0), 0.0);
        assert_eq!(w(4.10e-6, 1.0, 0.1, 1.0), 0.0);
        assert_eq!(w(4.15e-6, 1.0, 0.1, 1.0), w(1e-5, 1.0, 0.0, 1.0));
        assert_eq!(w(0.0, 1.0, 0.0, 1.0), 0.0);
        // bisection buckets m = 1, 7, 668 (v = 0.0286, 0.0302, 0.035): k = -1/ln((m+1/2) 2^-52)
        for (v, m) in [(0.0286f64, 1.0f64), (0.0302, 7.0), (0.035, 668.0)] {
            let k = w(v * v / 2.0, 1.0, 0.0, 1.0);
            assert_eq!(k, -1.0 / fs_libm::log((m + 0.5) * EPS), "v {v}");
        }
        // measured k (LTspice), fit within 2e-7
        for (s, kp, lam, mtr, k_lt) in [
            (0.0005, 1.0, 0.0, 1.0, 0.030680808),
            (0.01, 1.0, 0.0, 1.0, 0.1257337291),
            (0.1, 1.0, 0.0, 1.0, 0.3404434598),
            (0.01, 2.0, 0.0, 1.0, 0.091636747), // W/L = 2
            (40e-6, 0.0362, 0.002, 1.0, 0.044945062),
            (40e-6, 0.019, 0.002, 1.0, 0.061097658),
            (100e-6, 0.01, 0.002, 0.25, 0.125282838),
            (100e-6, 0.03, 0.002, 0.25, 0.075622174),
        ] {
            let k = w(s, kp, lam, mtr);
            assert!(rel(k, k_lt) < 2e-7, "subthres {s} kp {kp}: {k} vs {k_lt}");
        }
        // clamp v >= 1 (x >= 0.5)
        assert_eq!(w(0.5, 1.0, 0.0, 1.0), K_CLAMP);
        assert_eq!(w(10.0, 1.0, 0.0, 1.0), K_CLAMP);
        assert!(rel(w(0.4999, 1.0, 0.0, 1.0), K_CLAMP) < 1e-4);
        // not probed: cutoff edge with lambda and mtriode != 1
        assert!(width(3.76e-6, 1.0, 0.002, 0.25).is_err());
    }
}
