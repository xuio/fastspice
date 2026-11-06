//! Sweep values with the LTspice 17.2.4 end rules: `.dc` levels (probes
//! `tests/decks/ac/dc_*`), shared by the core (the innermost level, `fs-core` `sweep.rs`) and the
//! front end (the outer levels of a nested `.dc`, run as step points; probes
//! `tests/decks/ac/dc_nest*`), and the `.ac`/`.noise` frequency axis (`fs-core` `ac.rs`).
//!
//! `lin` is the running sum `x += step` from `start`, `dec`/`oct` the running product with
//! `r = exp(ln(10 or 2)/points)`; a step with the wrong sign is flipped (the values run from
//! `start` towards `stop`, `reverse` set when they descend); `start == stop` is one point.
//! End rule ([`sweep_to`], 482 LTspice probe axes in
//! `tests/fixtures/sweep_end/lt17_2_4.tsv`): the sweep always ends with exactly `stop`; the last
//! grid point `g` short of `stop` is REPLACED by `stop` when `|stop - g|` is below a band
//! ([`EndBand`]), otherwise `stop` follows `g`:
//! - `.ac`/`.noise` (all kinds): `0.01 * |next(g) - g|` (the forward step at `g`), the start
//!   included (`.ac dec 1 1 1.05` is the single point 1.05). Measured: dec1 replaced at 0.978 %,
//!   kept at 1.022 % of the forward step; dec10 0.966 / 1.004 %; oct1 0.95 / 1.05 %.
//! - `.dc lin`: `1e-3 * |step|`, the start never replaced. Measured: replaced at 9.5e-4, kept at
//!   1e-3 of a step (steps 0.1 and 10, starts 0 and 0.05).
//! - `.dc dec`/`oct`: `0.1 * |stop * r - stop|` (one tenth of the step AT THE STOP), the start
//!   never replaced. Measured as the gap fraction `s` of the forward step at `g` where the rule
//!   flips (predicted `0.1/(1 - 0.1*(r - 1))`): dec2 0.125-0.13 (0.1276), dec3 and oct1
//!   0.11-0.115 (0.113, 0.111), dec5 0.105-0.11 (0.106), dec10, dec100, oct2, oct4 0.1-0.105,
//!   dec1.2 0.2-0.25 (0.239); dec1 never keeps `g` (prediction 1).
//!   Descending `.dc dec`/`oct` uses the mirrored rule. LTspice 17.2.4 itself is broken there
//!   (with three or more points it drops the second point and appends a point at 0); fs does not
//!   reproduce that (accept decision).

use fs_ir::{DcKind, DcSweep};

/// `.ac`/`.noise` end band: this fraction of the forward step at the last grid point.
pub const AC_END_TOL: f64 = 0.01;
/// `.dc lin` end band: this fraction of the step.
pub const DC_LIN_END_TOL: f64 = 1e-3;
/// `.dc dec`/`oct` end band: this fraction of the step at the stop (`|stop * r - stop|`).
pub const DC_LOG_END_TOL: f64 = 0.1;
/// Most points of one sweep level.
pub const MAX_POINTS: usize = 10_000_000;

/// Width of the end band (module docs) for the last grid point `x` and its successor `n`.
#[derive(Clone, Copy, Debug)]
pub enum EndBand {
    /// `AC_END_TOL * |n - x|`; the start may be replaced.
    AcForward,
    /// A fixed width; the start is never replaced.
    Fixed(f64),
}

/// Why a sweep could not be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SweepErr {
    /// `next` does not move towards `stop` (or leaves the finite range).
    Stall,
    /// More than [`MAX_POINTS`] values.
    TooMany,
}

/// Values from `start` towards `stop` by `next` (a running sum or product that moves towards
/// `stop`), ended by the end rule of the module docs with the given band. `start == stop` is one
/// point.
pub fn sweep_to(
    start: f64,
    stop: f64,
    band: EndBand,
    next: impl Fn(f64) -> f64,
) -> Result<Vec<f64>, SweepErr> {
    let mut v = vec![start];
    if start == stop {
        return Ok(v);
    }
    let up = stop > start;
    let beyond = |a: f64, b: f64| if up { a > b } else { a < b };
    let mut x = start;
    loop {
        let n = next(x);
        if !n.is_finite() || !beyond(n, x) {
            return Err(SweepErr::Stall);
        }
        let (w, may_replace) = match band {
            EndBand::AcForward => (AC_END_TOL * (n - x).abs(), true),
            EndBand::Fixed(w) => (w, v.len() > 1),
        };
        let near = x == stop || beyond(x, if up { stop - w } else { stop + w });
        // a successor ON the stop (rounding apart) keeps `x`: only a band of a whole step or
        // more (`.dc dec` with r >= 10) reaches back that far (`.dc dec V1 1 100 1` is 1, 10, 100)
        let lands = (n - stop).abs() <= 1e-12 * stop.abs();
        if near && may_replace && !lands {
            *v.last_mut().expect("v starts with start") = stop;
            return Ok(v);
        }
        if beyond(n, stop) {
            v.push(stop);
            return Ok(v);
        }
        v.push(n);
        x = n;
        if v.len() > MAX_POINTS {
            return Err(SweepErr::TooMany);
        }
    }
}

/// The values of a `.dc ... list` level: as given, which must be strictly ascending. LTspice
/// 17.2.4 runs an ascending list as given (probes `devprobe/rs4_dl{1,2,5}`, raw flags `forward
/// linear`) but mangles any other order (`5 4 3 2 1` runs 5 3 2 1 0, `3 1 2 0.5` runs 3 2 0.5;
/// `rs4_dl5r`, `ac/dc_list`): declined, never reproduced.
pub fn list_values(list: &[f64]) -> Result<Vec<f64>, (&'static str, &'static str)> {
    if list.is_empty() {
        return Err(("syntax:dc", ".dc list without values"));
    }
    if list.iter().any(|x| !x.is_finite()) {
        return Err(("lt:dc:invalid", "non-finite .dc list value"));
    }
    if list.len() > MAX_POINTS {
        return Err(("lt:dc:too-many", ".dc has too many points"));
    }
    if list.windows(2).any(|w| w[1] <= w[0]) {
        return Err((
            "lt:dc:list-order",
            ".dc list values are not strictly ascending: LTspice 17.2.4 runs such a list in a \
             mangled order (5 4 3 2 1 runs 5 3 2 1 0), not reproduced",
        ));
    }
    Ok(list.to_vec())
}

/// Values of one `.dc` level and whether they descend. Errors: (decline key, message).
pub fn dc_values(s: &DcSweep) -> Result<(Vec<f64>, bool), (&'static str, &'static str)> {
    dc_values_with(s, |x| x)
}

/// 0 degC in kelvin (LTspice's and SPICE's `CONSTCtoK`).
const C_TO_K: f64 = 273.15;

/// Values of a single or inner `.dc temp` level: the [`dc_values`]
/// law on the temperature as LTspice holds it, in kelvin: every value, also the start, is
/// `(t + 273.15) - 273.15` and the next one continues from it (probe `devprobe/rs4_dtdec`,
/// `dec temp 1 100 2` writes 1, 3.1622776601683995, 10.000000000000057,
/// 31.622776601683995, 100, against 3.1622776601683795, 10.000000000000002 and
/// 31.6227766016838 of the plain running product). `list` values as given.
pub fn dc_temp_values(s: &DcSweep) -> Result<(Vec<f64>, bool), (&'static str, &'static str)> {
    dc_values_with(s, |t| (t + C_TO_K) - C_TO_K)
}

/// [`dc_values`] with `fix` applied to every value before it is stored and continued from
/// (not to a `list` level's values nor to the end rule's exact `stop`).
fn dc_values_with(
    s: &DcSweep,
    fix: impl Fn(f64) -> f64,
) -> Result<(Vec<f64>, bool), (&'static str, &'static str)> {
    if s.kind == DcKind::List {
        return list_values(&s.list).map(|v| (v, false));
    }
    let (a, b, st) = (s.start, s.stop, s.step);
    if !(a.is_finite() && b.is_finite() && st.is_finite()) {
        return Err(("lt:dc:invalid", "non-finite .dc parameter"));
    }
    if a == b {
        return Ok((vec![fix(a)], false));
    }
    let up = b > a;
    // `fix` runs inside sweep_to (start and every successor) so the end band tests, stores and
    // continues from the values LTspice holds (kelvin round-trip, rs4_dtdec); `stop` stays exact.
    let a = fix(a);
    let res = match s.kind {
        DcKind::Plain | DcKind::Lin => {
            if st == 0.0 {
                return Err(("lt:dc:step", ".dc increment is zero"));
            }
            let d = if up { st.abs() } else { -st.abs() };
            sweep_to(a, b, EndBand::Fixed(DC_LIN_END_TOL * st.abs()), |x| {
                fix(x + d)
            })
        }
        // handled above
        DcKind::List => return Err(("lt:dc:invalid", ".dc list level")),
        DcKind::Dec | DcKind::Oct => {
            if a <= 0.0 || b <= 0.0 || st <= 0.0 {
                return Err(("lt:dc:log-range", ".dc dec/oct needs positive values"));
            }
            let base: f64 = if s.kind == DcKind::Dec { 10.0 } else { 2.0 };
            let mut r = fs_libm::exp(fs_libm::log(base) / st);
            if !up {
                r = 1.0 / r;
            }
            let w = DC_LOG_END_TOL * (b * r - b).abs();
            sweep_to(a, b, EndBand::Fixed(w), |x| fix(x * r))
        }
    };
    match res {
        Ok(v) => Ok((v, !up)),
        Err(SweepErr::Stall) => Err(("lt:dc:step", ".dc sweep does not advance")),
        Err(SweepErr::TooMany) => Err(("lt:dc:too-many", ".dc has too many points")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dc(start: f64, stop: f64, step: f64, kind: DcKind) -> Vec<f64> {
        let s = DcSweep {
            source: "v1".into(),
            start,
            stop,
            step,
            kind,
            list: Vec::new(),
        };
        dc_values(&s).unwrap().0
    }

    /// Descending `.dc dec`/`oct`: the mirrored band (module docs). LTspice 17.2.4 axes for
    /// these decks are the same lists without their second point plus a point at 0.
    #[test]
    fn dc_log_descending_mirrored() {
        let v = dc(10.0, 0.9985, 10.0, DcKind::Dec);
        assert_eq!(v.len(), 11);
        assert_eq!(*v.last().unwrap(), 0.9985);
        assert!((v[9] - 1.258_925_411_794_167).abs() < 1e-12);
        assert_eq!(dc(10.0, 0.5, 1.0, DcKind::Dec).len(), 3); // 10, 1, 0.5
        assert_eq!(dc(10.0, 0.9905, 1.0, DcKind::Dec), vec![10.0, 0.9905]);
        assert_eq!(dc(8.0, 0.9, 1.0, DcKind::Oct).len(), 5); // 8, 4, 2, 1, 0.9
        assert_eq!(dc(100.0, 1.0, 1.0, DcKind::Dec).len(), 3); // 100, 10, 1
    }

    /// `.ac` replaces the start, `.dc` never does (`tests/fixtures/sweep_end/lt17_2_4.tsv`).
    #[test]
    fn start_edge() {
        let ac = sweep_to(1.0, 1.05, EndBand::AcForward, |x| x * 10.0).unwrap();
        assert_eq!(ac, vec![1.05]);
        assert_eq!(dc(1.0, 1.05, 1.0, DcKind::Dec), vec![1.0, 1.05]);
    }

    fn sweep(kind: DcKind, start: f64, stop: f64, step: f64) -> DcSweep {
        DcSweep {
            source: "temp".into(),
            start,
            stop,
            step,
            kind,
            list: Vec::new(),
        }
    }

    /// stage 2: LTspice's `dec temp 1 100 2` axis (probe `devprobe/rs4_dtdec`)
    /// bit for bit; the plain law differs from it at points 1-3.
    #[test]
    fn dc_temp_values_follow_the_kelvin_round_trip() {
        let s = sweep(DcKind::Dec, 1.0, 100.0, 2.0);
        let lt: [f64; 5] = [
            1.0,
            3.1622776601683995,
            10.000000000000057,
            31.622776601683995,
            100.0,
        ];
        let (t, rev) = dc_temp_values(&s).unwrap();
        assert!(!rev);
        assert_eq!(
            t.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            lt.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
        );
        let (plain, _) = dc_values(&s).unwrap();
        assert_eq!(plain.len(), 5);
        assert_ne!(plain[1].to_bits(), lt[1].to_bits());
        // integer temperatures are unchanged (`rs4_dtneg`: 50 .. -50 step 25, descending)
        let (t, rev) = dc_temp_values(&sweep(DcKind::Plain, 50.0, -50.0, -25.0)).unwrap();
        assert!(rev);
        assert_eq!(t, [50.0, 25.0, 0.0, -25.0, -50.0]);
    }
}
