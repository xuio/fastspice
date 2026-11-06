//! Junction and FET limiting spec functions, written from the published SPICE
//! algorithm (L. W. Nagel, "SPICE2: A computer program to simulate semiconductor circuits",
//! 1975, junction voltage limiting) with fs-libm.

/// `vcrit = vt * ln(vt / (sqrt(2) * is))`: the voltage of minimum curvature radius.
pub fn vcrit(vt: f64, is: f64) -> f64 {
    vt * fs_libm::log(vt / (std::f64::consts::SQRT_2 * is))
}

/// pn-junction limiting: returns `(v, limited)`.
///
/// If `vnew > vcrit` and `|vnew - vold| > 2*vt`: for `vold > 0`, `arg = 1 + (vnew - vold)/vt`,
/// `v = vold + vt*ln(arg)` if `arg > 0`, else `vcrit`; for `vold <= 0`, `v = vt*ln(vnew/vt)`.
/// Otherwise `vnew` unchanged. (The original SPICE algorithm; ngspice's additional
/// negative-voltage branch is not part of FSSPEC-1.)
///
/// the `vold <= 0` step applies only for
/// `vnew > vt`. Below, `vt*ln(vnew/vt)` is `<= 0`: NaN for `vnew < 0`, -inf at 0, a step away
/// from `vnew` up to `vt`. Reachable only where `vcrit < vt`, i.e. `is > vt/(sqrt(2)*e)` (a
/// junction at high temperature: Is(200 C) = 0.41 A, vcrit = -0.108 V); LTspice converges there
/// (probes dq_*: a diode across 1 mV, -10 mV at .temp 200).
#[inline]
pub fn pnjlim(vnew: f64, vold: f64, vt: f64, vcrit: f64) -> (f64, bool) {
    // the test inline in every device kernel, the (rare) limiting step out of line
    if vnew > vcrit && (vnew - vold).abs() > vt + vt && (vold > 0.0 || vnew > vt) {
        pnjlim_fire(vnew, vold, vt, vcrit)
    } else {
        (vnew, false)
    }
}

/// The limiting branch of [`pnjlim`].
#[cold]
#[inline(never)]
fn pnjlim_fire(vnew: f64, vold: f64, vt: f64, vcrit: f64) -> (f64, bool) {
    if vold > 0.0 {
        let arg = 1.0 + (vnew - vold) / vt;
        if arg > 0.0 {
            (vold + vt * fs_libm::log(arg), true)
        } else {
            (vcrit, true)
        }
    } else {
        (vt * fs_libm::log(vnew / vt), true)
    }
}

// ---------------------------------------------------------------------------------------------
// FET limiting. The two functions below follow Berkeley SPICE3f5's DEVfetlim and
// DEVlimvds (devsup.c):
//
//   Copyright (c) 1985-1993 The Regents of the University of California. All rights reserved.
//   Redistribution and use in source and binary forms, with or without modification, are
//   permitted provided that the following conditions are met: (1) redistributions of source code
//   must retain the above copyright notice, this list of conditions and the following
//   disclaimer; (2) redistributions in binary form must reproduce the above copyright notice,
//   this list of conditions and the following disclaimer in the documentation and/or other
//   materials provided with the distribution; (3) neither the name of the University nor the
//   names of its contributors may be used to endorse or promote products derived from this
//   software without specific prior written permission. THIS SOFTWARE IS PROVIDED BY THE
//   REGENTS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
//   LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
//   ARE DISCLAIMED. IN NO EVENT SHALL THE REGENTS OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT,
//   INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES ARISING IN ANY WAY OUT OF
//   THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// FSSPEC-1 uses SPICE3f5's `vtstlo = vtsthi/2 + 2` (ngspice later changed it to
// `|vold - vto| + 1`; LTspice's choice is not observable in converged results).
// ---------------------------------------------------------------------------------------------

/// Gate-voltage limiting of FETs (SPICE3 `DEVfetlim`): limits the change of a gate-source (or
/// gate-drain) voltage from `vold` to `vnew` around the threshold `vto`. Returns
/// `(v, limited)`; `limited` is true when `v != vnew` (FSSPEC-1 reports it as NONCON, see the
/// MOS).
pub fn fetlim(vnew: f64, vold: f64, vto: f64) -> (f64, bool) {
    let vtsthi = (2.0 * (vold - vto)).abs() + 2.0;
    let vtstlo = vtsthi / 2.0 + 2.0;
    let vtox = vto + 3.5;
    let delv = vnew - vold;
    let mut v = vnew;
    if vold >= vto {
        if vold >= vtox {
            if delv <= 0.0 {
                // going off
                if vnew >= vtox {
                    if -delv > vtstlo {
                        v = vold - vtstlo;
                    }
                } else {
                    v = crate::fmax(vnew, vto + 2.0);
                }
            } else if delv >= vtsthi {
                // staying on
                v = vold + vtsthi;
            }
        } else if delv <= 0.0 {
            // middle region, decreasing
            v = crate::fmax(vnew, vto - 0.5);
        } else {
            // middle region, increasing
            v = crate::fmin(vnew, vto + 4.0);
        }
    } else if delv <= 0.0 {
        // off, going further off
        if -delv > vtsthi {
            v = vold - vtsthi;
        }
    } else {
        let vtemp = vto + 0.5;
        if vnew <= vtemp {
            if delv > vtstlo {
                v = vold + vtstlo;
            }
        } else {
            v = vtemp;
        }
    }
    (v, v.to_bits() != vnew.to_bits())
}

/// Drain-source voltage limiting of FETs (SPICE3 `DEVlimvds`). Returns `(v, limited)`.
pub fn limvds(vnew: f64, vold: f64) -> (f64, bool) {
    let v = if vold >= 3.5 {
        if vnew > vold {
            crate::fmin(vnew, 3.0 * vold + 2.0)
        } else if vnew < 3.5 {
            crate::fmax(vnew, 2.0)
        } else {
            vnew
        }
    } else if vnew > vold {
        crate::fmin(vnew, 4.0)
    } else {
        crate::fmax(vnew, -0.5)
    };
    (v, v.to_bits() != vnew.to_bits())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetlim_limvds_cases() {
        // off -> far on: clamped to vto + 0.5
        assert_eq!(fetlim(10.0, 0.0, 1.0), (1.5, true));
        // off, small increase below vto + 0.5: unchanged
        assert_eq!(fetlim(1.2, 0.9, 1.0), (1.2, false));
        // on (above vto + 3.5), large increase: vold + vtsthi
        let (v, l) = fetlim(50.0, 6.0, 1.0);
        assert!(l && v == 6.0 + (2.0 * 5.0 + 2.0));
        // middle region increasing: at most vto + 4
        assert_eq!(fetlim(9.0, 2.0, 1.0), (5.0, true));
        // middle region decreasing: at least vto - 0.5
        assert_eq!(fetlim(-3.0, 2.0, 1.0), (0.5, true));
        // going off from far on, below vtox: at least vto + 2
        assert_eq!(fetlim(0.0, 8.0, 1.0), (3.0, true));
        // limvds
        assert_eq!(limvds(100.0, 1.0), (4.0, true));
        assert_eq!(limvds(-5.0, 1.0), (-0.5, true));
        assert_eq!(limvds(100.0, 5.0), (17.0, true));
        assert_eq!(limvds(0.0, 5.0), (2.0, true));
        assert_eq!(limvds(4.0, 5.0), (4.0, false));
    }

    #[test]
    fn pnjlim_cases() {
        let vt = 0.025875;
        let vc = vcrit(vt, 1e-14);
        // vt*ln(vt/(sqrt2*is)) = 0.025875*ln(1.8296e12)
        assert!((vc - 0.730584).abs() < 1e-5, "{vc}");
        // small step: unchanged
        assert_eq!(pnjlim(0.70, 0.69, vt, vc), (0.70, false));
        // below vcrit: unchanged
        assert_eq!(pnjlim(0.5, -5.0, vt, vc), (0.5, false));
        // large forward step from a forward point: logarithmic
        let (v, l) = pnjlim(5.0, 0.7, vt, vc);
        assert!(l && v > 0.7 && v < 0.85, "{v}");
        // from a reverse point
        let (v, l) = pnjlim(5.0, -1.0, vt, vc);
        assert!(l && (v - vt * fs_libm::log(5.0 / vt)).abs() == 0.0);
        // vcrit < 0 (is > vt/sqrt2): from a reverse point to at most vt no step (was NaN/-inf
        // or a step backwards), above vt the logarithmic step
        let vc = vcrit(vt, 0.41);
        assert!(vc < 0.0);
        for vnew in [-1e-3, 0.0, 1e-3, vt] {
            assert_eq!(pnjlim(vnew, vc, vt, vc), (vnew, false), "{vnew}");
        }
        let (v, l) = pnjlim(0.3, vc, vt, vc);
        assert!(l && v == vt * fs_libm::log(0.3 / vt), "{v}");
    }
}
