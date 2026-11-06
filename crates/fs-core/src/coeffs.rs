//! Integration coefficients and LTE spec functions. Shared by all tiers: these
//! are spec functions (declared blind spot of check mode, tested independently below).

use fs_ir::Method;
use fs_spec::defaults::XMU as XMU_TRAP;
use fs_spec::fmax;

/// LTE factors per order (index ord-1): ngspice's tables as written.
pub const TRAP_FACTOR: [f64; 2] = [0.5, 0.08333333333];
pub const GEAR_FACTOR: [f64; 2] = [0.5, 0.2222222222];

/// Integration coefficients `ag[0..=ord]` for step `h = delta_old[0]` (spec 4.3).
/// - order 1 (BE, every method): `ag0 = 1/h`, `ag1 = -1/h`;
/// - trap order 2: `ag0 = 1/h/(1 - xmu)`, `ag1 = xmu/(1 - xmu)`;
/// - Gear order 2 (variable-step BDF2), `h1 = delta_old[1]`, `s = h + h1`:
///   `ag0 = (2h + h1)/(h*s)`, `ag1 = -(s/(h*h1))`, `ag2 = h/(h1*s)`, in this operation order.
///
/// DC phases use all-zero coefficients (not this function).
pub fn coefficients(method: Method, ord: u32, delta_old: &[f64; 7]) -> [f64; 7] {
    let h = delta_old[0];
    let mut ag = [0.0; 7];
    match (method, ord) {
        (_, 1) => {
            ag[0] = 1.0 / h;
            ag[1] = -1.0 / h;
        }
        (Method::Gear, _) => {
            let h1 = delta_old[1];
            let s = h + h1;
            ag[0] = (2.0 * h + h1) / (h * s);
            ag[1] = -(s / (h * h1));
            ag[2] = h / (h1 * s);
        }
        _ => {
            ag[0] = 1.0 / h / (1.0 - XMU_TRAP);
            ag[1] = XMU_TRAP / (1.0 - XMU_TRAP);
        }
    }
    ag
}

/// History term of a linear charge state (spec 4.3, RHS from history only):
/// BE `ag1*q1`; trap `-ag1*i1 - ag0*q1`; Gear `sum ag[k]*q_k`, k = ord..1, from +0.0.
#[inline(always)]
pub fn history(method: Method, ord: u32, ag: &[f64; 7], q: [f64; 3], i1: f64) -> f64 {
    match (method, ord) {
        (Method::Gear, o) => {
            let mut acc = 0.0;
            for k in (1..=o as usize).rev() {
                acc += ag[k] * q[k - 1];
            }
            acc
        }
        (_, 1) => ag[1] * q[0],
        _ => -ag[1] * i1 - ag[0] * q[0],
    }
}

/// Current (flow) state at accept from `q0` and the history (spec 4.3, same formulas as
/// `fs_dev::api::integrate`): BE `ag0*q0 + ag1*q1`; trap `-i1*ag1 + ag0*(q0 - q1)`;
/// Gear `(sum ag[k]*q_k, k = ord..1) + ag0*q0`.
#[inline(always)]
pub fn flow(method: Method, ord: u32, ag: &[f64; 7], q0: f64, q: [f64; 3], i1: f64) -> f64 {
    match (method, ord) {
        (Method::Gear, o) => {
            let mut acc = 0.0;
            for k in (1..=o as usize).rev() {
                acc += ag[k] * q[k - 1];
            }
            acc + ag[0] * q0
        }
        (_, 1) => ag[0] * q0 + ag[1] * q[0],
        _ => -i1 * ag[1] + ag[0] * (q0 - q[0]),
    }
}

/// Per-step LTE constants: reciprocals of the divided-difference step sums, computed once per
/// step (spec 4.3, X6). `r[s][i]` is `1/deltmp_s[i]` with `deltmp_0[i] = deltaOld[i]` and
/// `deltmp_s[i] = deltmp_{s-1}[i+1] + deltaOld[i]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LteStep {
    pub ord: u32,
    pub r: [[f64; 3]; 3],
    pub factor: f64,
    pub h: f64,
    pub trtol: f64,
    pub reltol: f64,
    pub abstol: f64,
    pub chgtol: f64,
    /// Roundoff floor of the divided difference per unit charge (spec 4.3):
    /// `LTE_ROUNDOFF_K * eps * S` with `S = sum |c_k|` of the linear map `d0 = sum c_k q_k`.
    pub noise: f64,
}

/// Ulps of the largest history charge below which a divided difference is roundoff (spec 4.3
/// G20). The computed `d0` of order `ord + 1` passes through at most 9
/// roundings on its deepest path (3 subtractions, 3 products, the 3 reciprocals of step sums
/// with their own sum and division), so its error on exact stored charges is below
/// `~5 eps * S * max|q_k|`; 8 leaves ~3 eps for the error the charges carry from their own
/// evaluation (`q = C*v`, a device charge expression). Below it, the estimate is noise whose
/// size grows like `1/h^(ord+1)` (S does), so no smaller step can resolve it: the step would
/// crawl to the floor (a 520 fF cap with an `h`-independent estimate 8.69e-19).
pub const LTE_ROUNDOFF_K: f64 = 8.0;

impl LteStep {
    #[allow(clippy::needless_range_loop)] // index form mirrors the spec text
    pub fn new(
        method: Method,
        ord: u32,
        delta_old: &[f64; 7],
        trtol: f64,
        reltol: f64,
        abstol: f64,
        chgtol: f64,
    ) -> Self {
        let mut r = [[0.0; 3]; 3];
        let mut dt = [0.0; 3];
        dt[..=ord as usize].copy_from_slice(&delta_old[..=ord as usize]);
        for i in 0..=ord as usize {
            r[0][i] = 1.0 / dt[i];
        }
        for s in 1..=ord as usize {
            for i in 0..=(ord as usize - s) {
                dt[i] = dt[i + 1] + delta_old[i];
                r[s][i] = 1.0 / dt[i];
            }
        }
        let factor = match method {
            Method::Gear => GEAR_FACTOR[ord as usize - 1],
            _ => TRAP_FACTOR[ord as usize - 1],
        };
        // S = sum |c_k| of d0 = sum c_k q_k (every r > 0): ord 1 c = r10*(r00, -(r00+r01), r01);
        // ord 2 c = r20*(r10*r00, -(r10*(r00+r01) + r11*r01), r10*r01 + r11*(r01+r02), -r11*r02)
        let s = if ord == 1 {
            2.0 * (r[0][0] + r[0][1]) * r[1][0]
        } else {
            2.0 * r[2][0] * (r[1][0] * (r[0][0] + r[0][1]) + r[1][1] * (r[0][1] + r[0][2]))
        };
        let noise = LTE_ROUNDOFF_K * f64::EPSILON * s;
        LteStep {
            ord,
            r,
            factor,
            h: delta_old[0],
            trtol,
            reltol,
            abstol,
            chgtol,
            noise,
        }
    }

    /// `tol = max(vtol, ctol)` of one charge state (spec 4.3; also used by G3).
    #[inline(always)]
    pub fn tol(&self, q0: f64, q1: f64, i0: f64, i1: f64) -> f64 {
        let vtol = self.abstol + self.reltol * fmax(i0.abs(), i1.abs());
        let ctol = self.reltol * fmax(fmax(q0.abs(), q1.abs()), self.chgtol) / self.h;
        fmax(vtol, ctol)
    }

    /// Ratio `r = trtol*tol/max(abstol, factor*|d0|)` of one charge state with history
    /// `q = [q0, q1, q2, q3]` and flows `i0, i1`. The step estimate is the root of the minimum
    /// ratio over all states ([`LteStep::root`]).
    #[inline(always)]
    pub fn ratio(&self, q: [f64; 4], i0: f64, i1: f64) -> f64 {
        self.ratio_x(q, i0, i1).0
    }

    /// [`LteStep::ratio`] with the unresolved flag of [`LteStep::ratio_u`].
    #[inline(always)]
    pub fn ratio_x(&self, q: [f64; 4], i0: f64, i1: f64) -> (f64, bool) {
        if self.ord == 1 {
            self.ratio_u::<true>(q, i0, i1)
        } else {
            self.ratio_u::<false>(q, i0, i1)
        }
    }

    /// [`LteStep::ratio`] with the order test resolved (`ORD1`: `ord == 1`), for loops that
    /// test the order once, and whether the state's divided difference was unresolved: a
    /// nonzero `|d0| <= noise * max|q_k|` (roundoff, spec 4.3) is taken as `d0 = 0`.
    /// A non-finite `d0` or threshold never fires (G1 sees the NaN/Inf as before).
    #[inline(always)]
    pub fn ratio_u<const ORD1: bool>(&self, q: [f64; 4], i0: f64, i1: f64) -> (f64, bool) {
        debug_assert_eq!(ORD1, self.ord == 1);
        let tol = self.tol(q[0], q[1], i0, i1);
        let r = &self.r;
        let mq = fmax(fmax(q[0].abs(), q[1].abs()), q[2].abs());
        let mq = if ORD1 { mq } else { fmax(mq, q[3].abs()) };
        let lim = self.noise * mq;
        let d0 = if ORD1 {
            let d0 = (q[0] - q[1]) * r[0][0];
            let d1 = (q[1] - q[2]) * r[0][1];
            (d0 - d1) * r[1][0]
        } else {
            let d0 = (q[0] - q[1]) * r[0][0];
            let d1 = (q[1] - q[2]) * r[0][1];
            let d2 = (q[2] - q[3]) * r[0][2];
            let d0 = (d0 - d1) * r[1][0];
            let d1 = (d1 - d2) * r[1][1];
            (d0 - d1) * r[2][0]
        };
        let ad = d0.abs();
        let unres = ad != 0.0 && ad <= lim && lim < f64::INFINITY;
        let ad = if unres { 0.0 } else { ad };
        (
            self.trtol * tol / fmax(self.abstol, self.factor * ad),
            unres,
        )
    }

    /// One root of the minimum ratio: `rmin` (ord 1), `sqrt(rmin)` (ord 2).
    #[inline(always)]
    pub fn root(&self, rmin: f64) -> f64 {
        if self.ord == 1 { rmin } else { rmin.sqrt() }
    }
}

/// One-entry memo of [`LteStep::new`]: the transient loop builds the same step constants
/// several times per point (prediction, iteration, LTE test). `new` is a pure function of its
/// inputs, so a call whose inputs have the bits of the stored one returns the stored value
/// (the same bits); any other call recomputes and stores. Cost only: saves the divisions.
#[derive(Clone, Copy, Debug, Default)]
pub struct LteMemo {
    last: Option<(LteKey, LteStep)>,
}

/// The inputs of one `LteStep::new` call: method, order, `delta_old[..=ord]` and tolerance bits.
type LteKey = (Method, u32, [u64; 3], [u64; 4]);

impl LteMemo {
    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub fn get(
        &mut self,
        method: Method,
        ord: u32,
        delta_old: &[f64; 7],
        trtol: f64,
        reltol: f64,
        abstol: f64,
        chgtol: f64,
    ) -> LteStep {
        // `new` reads delta_old[..=ord] (ord <= 2)
        let mut d = [0u64; 3];
        for (k, v) in d.iter_mut().enumerate().take(ord as usize + 1) {
            *v = delta_old[k].to_bits();
        }
        let tols = [trtol, reltol, abstol, chgtol].map(f64::to_bits);
        let key = (method, ord, d, tols);
        if let Some((k, l)) = self.last {
            if k == key {
                return l;
            }
        }
        let l = LteStep::new(method, ord, delta_old, trtol, reltol, abstol, chgtol);
        self.last = Some((key, l));
        l
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The memo returns `LteStep::new`'s value (bits) for repeated, changed and alternating
    /// inputs.
    #[test]
    fn lte_memo_equals_new() {
        let mut m = LteMemo::default();
        let ds = [
            [1e-6, 2e-6, 1.5e-6, 0.0, 0.0, 0.0, 0.0],
            [1e-6, 2e-6, 3e-6, 0.0, 0.0, 0.0, 0.0],
            [1e-6, 1e-6, 1e-6, 0.0, 0.0, 0.0, 0.0],
            [0.0, 2e-6, 1.5e-6, 0.0, 0.0, 0.0, 0.0],
        ];
        let bits = |l: &LteStep| {
            let mut v = vec![l.ord as u64];
            v.extend(l.r.iter().flatten().map(|x| x.to_bits()));
            v.extend([l.factor, l.h, l.trtol, l.reltol, l.abstol, l.chgtol].map(f64::to_bits));
            v
        };
        for k in 0..64 {
            let d = &ds[(k * 7 / 3) % ds.len()];
            let method = [Method::Trap, Method::Gear, Method::ModTrap][k % 3];
            let ord = 1 + (k / 2 % 2) as u32;
            let trtol = [7.0, 1.0][k / 8 % 2];
            for _ in 0..2 {
                let a = m.get(method, ord, d, trtol, 1e-3, 1e-12, 1e-14);
                let b = LteStep::new(method, ord, d, trtol, 1e-3, 1e-12, 1e-14);
                assert_eq!(bits(&a), bits(&b), "case {k}");
            }
        }
    }

    #[test]
    fn be_trap_coefficients() {
        let d = [1e-3, 2e-3, 0.0, 0.0, 0.0, 0.0, 0.0];
        let a = coefficients(Method::Trap, 1, &d);
        assert_eq!((a[0], a[1]), (1e3, -1e3));
        let a = coefficients(Method::ModTrap, 2, &d);
        assert_eq!((a[0], a[1]), (2e3, 1.0));
    }

    #[test]
    fn gear2_constant_step_is_bdf2() {
        let h = 0.25;
        let d = [h, h, h, h, h, h, h];
        let a = coefficients(Method::Gear, 2, &d);
        assert_eq!(a[0], 1.5 / h);
        assert_eq!(a[1], -2.0 / h);
        assert_eq!(a[2], 0.5 / h);
    }

    #[test]
    fn gear2_exact_on_quadratics() {
        // BDF2 differentiates a quadratic exactly on a variable grid.
        let (h, h1) = (0.3, 0.7);
        let d = [h, h1, 0.0, 0.0, 0.0, 0.0, 0.0];
        let a = coefficients(Method::Gear, 2, &d);
        let q = |t: f64| 2.0 + 3.0 * t + 5.0 * t * t;
        let t0 = 1.0;
        let est = a[0] * q(t0) + a[1] * q(t0 - h) + a[2] * q(t0 - h - h1);
        assert!((est - (3.0 + 10.0 * t0)).abs() < 1e-12);
    }

    #[test]
    fn lte_second_difference() {
        // q = t^2 on a uniform grid: second divided difference = 1, ratio from the formula.
        let h = 0.1;
        let d = [h, h, h, h, h, h, h];
        let l = LteStep::new(Method::Trap, 1, &d, 2.0, 1e-3, 1e-12, 1e-14);
        let q = [0.09, 0.04, 0.01, 0.0];
        let d0: f64 = ((0.09 - 0.04) / h - (0.04 - 0.01) / h) / (2.0 * h);
        assert!((d0 - 1.0).abs() < 1e-9);
        let r = l.ratio(q, 0.0, 0.0);
        let tol = 1e-3 * 0.09 / h;
        let want = 2.0 * tol / (0.5 * d0.abs());
        assert!((r - want).abs() < 1e-12 * want);
    }

    /// G20: a divided difference made of last-bit noise on a large charge is taken as
    /// zero and flagged; a resolved one is unchanged; non-finite values are never hidden.
    #[test]
    fn lte_roundoff_floor() {
        let h = 1e-12;
        let d = [h, h, h, h, h, h, h];
        let q: f64 = 1e-12; // 520 fF at ~2 V: |q| >> its per-step change
        let up = f64::from_bits(q.to_bits() + 1);
        for ord in 1..=2u32 {
            let l = LteStep::new(Method::Trap, ord, &d, 7.0, 1e-3, 1e-12, 1e-14);
            // one ulp of noise in q1: |d0| = O(eps*q/h^(ord+1)), nonzero
            let (r, u) = l.ratio_x([q, up, q, q], 0.0, 0.0);
            assert!(u, "ord {ord}: roundoff difference flagged");
            let tol = l.tol(q, up, 0.0, 0.0);
            assert_eq!(
                r.to_bits(),
                (7.0 * tol / 1e-12).to_bits(),
                "ord {ord}: d0 := 0"
            );
            // without the floor it would set a step limit from noise
            let (r1, u1) = l.ratio_x([27.0 * q, 8.0 * q, q, 0.0], 0.0, 0.0);
            assert!(!u1 && r1 < r, "ord {ord}: a resolved difference is kept");
            // exact zero difference: no flag
            assert!(!l.ratio_x([q, q, q, q], 0.0, 0.0).1);
            // non-finite: never flagged, NaN still reaches G1
            assert!(!l.ratio_x([f64::INFINITY, q, q, q], 0.0, 0.0).1);
            let (rn, un) = l.ratio_x([f64::NAN, q, q, q], 0.0, 0.0);
            assert!(rn.is_nan() && !un);
            assert!(!l.ratio_x([q, q, f64::INFINITY, q], 0.0, 0.0).1);
        }
        // the floor at ord 1: |d0| = dq1/h^2 against 8*eps*q*S, S = 2/h^2, i.e. dq1 <= 16 eps q
        // (~17.6 ulps of this q): 20 ulps of q1 noise are resolved
        let l = LteStep::new(Method::Trap, 1, &d, 7.0, 1e-3, 1e-12, 1e-14);
        let q20 = f64::from_bits(q.to_bits() + 20);
        assert!(!l.ratio_x([q, q20, q, q], 0.0, 0.0).1);
    }

    #[test]
    fn flow_matches_device_integrate() {
        let ag = coefficients(Method::Trap, 2, &[1e-6, 1e-6, 0.0, 0.0, 0.0, 0.0, 0.0]);
        let i = flow(Method::Trap, 2, &ag, 2.0, [1.0, 0.5, 0.0], 0.3);
        assert_eq!(i, -0.3 * ag[1] + ag[0] * (2.0 - 1.0));
        // history + ag0*q0 equals the flow up to the cancellation the spec avoids
        let hst = history(Method::Trap, 2, &ag, [1.0, 0.5, 0.0], 0.3);
        assert!((hst + ag[0] * 2.0 - i).abs() < 1e-9 * i.abs());
    }
}
