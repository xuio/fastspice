//! LTspice ideal diode (`D` with a model carrying any of `Ron Roff Vfwd Vrev Rrev Ilimit
//! Revilimit epsilon revepsilon`). Evidence: probes `id_dc`, `id_fine`, `id_temp`,
//! `id_tran`, `k1_gmin`.
//!
//! Spec function ([`IdealParams::eval`]), `x = v - Vfwd` forward, `x = -Vrev - v` reverse:
//! - off (`-Vrev <= v <= Vfwd`): `i = v*goff`;
//! - forward (`v > Vfwd`): `i = Vfwd*goff + B(x; gon, epsilon, Ilimit)`;
//! - reverse (`v < -Vrev`, only with Vrev): `i = -Vrev*goff - B(x; grev, revepsilon, Revilimit)`;
//! - branch `B(x; g, eps, L)` (C1 everywhere when eps > 0):
//!   - no limit: `x*goff + (g-goff)*x^2/(2 eps)` for `x < eps`, else `x*goff + (g-goff)*(x - eps/2)`;
//!   - limit, eps = 0: `L*tanh(g*x/L)`;
//!   - limit, eps > 0: `x*goff + a*x^2` for `x < eps`, else `L*tanh(g*(x - c)/L)`, with the
//!     quadratic joined C1 to the tanh: `T` the positive root of `g T^2 + (2L/eps) T - (g+goff)`,
//!     `a = (L T - eps*goff)/eps^2`, `c = eps - atanh(T)*L/g`; without a C1 join (`g <= goff`
//!     or `T >= 1`) `c = eps/2`, `T = tanh(g*eps/(2L))`, `a = (g(1-T^2) - goff)/(2 eps)` and the
//!     current jumps at `x = eps` (an ordinary decision);
//! - zero Ron/Roff/Rrev are their defaults, limits <= 0 none, negative epsilons 0 (SPEC 1);
//! - device current `m*i + (gmin/1000)*v` (the parallel conductance is not scaled by `m`;
//!   `area` and temperature have no effect); instance `n=k` is k of them in series, I_1(V/k);
//!
//! Decisions: the forward knee (`v - Vfwd`) and, with Vrev, the reverse knee (`v + Vrev`); an
//! ordinary decision when the knee is a kink (epsilon = 0), crossing-only when it is C1.
//! Convergence: the junction diode's current-prediction test (CONVFAIL); Newton limiting only
//! out of a current limit's saturation ([`IdealParams::limit_step`]).

use fs_ir::{InstId, InstKind, UnknownId};

use crate::api::{
    CellId, Class, DecisionId, Decisions, Decline, DeviceKind, Diagnostic, EvalError, Group, Init,
    IterCx, IterStatus, Phase, PhaseCx, PlanCx, StateId, States, Tier,
};
use crate::params;

/// Model parameters of the ideal diode.
pub const IDEAL: &[&str] = &[
    "ron",
    "roff",
    "vfwd",
    "vrev",
    "rrev",
    "ilimit",
    "revilimit",
    "epsilon",
    "revepsilon",
];
/// Model meta parameters without electrical effect (accepted and ignored).
const META: &[&str] = &["mfg", "type", "iave", "ipk", "vpk", "noiseless"];

/// One conducting branch (forward or reverse) beyond its knee.
#[derive(Clone, Debug, PartialEq)]
pub struct Branch {
    /// On conductance of the branch (gon or grev).
    pub g: f64,
    pub eps: f64,
    /// Current limit (`None` = unlimited).
    pub lim: Option<f64>,
    /// `(g - goff)/eps` (unlimited quadratic) or `a` (limited quadratic), 0 without eps.
    pub quad: f64,
    /// Knee offset of the tanh argument (limited, eps > 0); 0 otherwise.
    pub c: f64,
    /// LTspice's fallback for a limited, smoothed knee without a C1 join (`g <= goff` or the
    /// join's `T >= 1`, SPEC 2): `c = eps/2` and the quadratic matches only the slope at `eps`,
    /// so the current jumps there (probes `id_val`, `id_val2`).
    pub jump: bool,
}

impl Branch {
    fn new(g: f64, goff: f64, eps: f64, lim: Option<f64>) -> Branch {
        let (mut quad, mut c, mut jump) = (0.0, 0.0, false);
        if eps > 0.0 {
            match lim {
                None => quad = (g - goff) / eps,
                Some(l) => {
                    let b = 2.0 * l / eps;
                    let disc = b * b + 4.0 * g * (g + goff);
                    let t = (fs_libm::sqrt(disc) - b) / (2.0 * g);
                    if g > goff && t < 1.0 {
                        quad = (l * t - eps * goff) / (eps * eps);
                        c = eps - fs_libm::atanh(t) * l / g;
                    } else {
                        // no C1 join (probes id_val D5/D6/D20, id_val2 D11-D20)
                        jump = true;
                        c = 0.5 * eps;
                        let t = fs_libm::tanh(g * (eps - c) / l);
                        quad = (g * (1.0 - t * t) - goff) / (2.0 * eps);
                    }
                }
            }
        }
        Branch {
            g,
            eps,
            lim,
            quad,
            c,
            jump,
        }
    }

    /// Newton limiting of a limited branch (SPEC 3): from `xo` beyond the point `x1`
    /// where the tanh argument is 1 (not below the epsilon join), with argument `u1`: from `xo`
    /// at argument above `2*u1` (saturated, well clear of `x1`), a step `xn` that leaves the
    /// tanh part (`xn < eps`: past the knee) is cut at `x1`, once per crossing (from `x1` the
    /// next step is free). Steps that stay on the tanh part, and steps from near `x1` (where
    /// the cut would not move the iterate and only block convergence), are not limited
    /// (LTspice's iterates). `None`: not limited.
    fn limit(&self, xo: f64, xn: f64) -> Option<f64> {
        let l = self.lim?;
        let x1 = fs_spec::fmax(self.c + l / self.g, self.eps);
        let u = |x: f64| self.g * (x - self.c) / l;
        (u(xo) > 2.0 * u(x1) && xn < self.eps).then_some(x1)
    }

    /// Current beyond the knee and its derivative, `x > 0`.
    pub fn eval(&self, x: f64, goff: f64) -> (f64, f64) {
        match self.lim {
            None => {
                if x < self.eps {
                    (x * goff + 0.5 * self.quad * x * x, goff + self.quad * x)
                } else {
                    let gx = self.g - goff;
                    (x * goff + gx * (x - 0.5 * self.eps), self.g)
                }
            }
            Some(l) => {
                if x < self.eps {
                    (x * goff + self.quad * x * x, goff + 2.0 * self.quad * x)
                } else {
                    let t = fs_libm::tanh(self.g * (x - self.c) / l);
                    (l * t, self.g * (1.0 - t * t))
                }
            }
        }
    }
}

/// Resolved per-instance constants (the scalar spec function's parameters).
#[derive(Clone, Debug, PartialEq)]
pub struct IdealParams {
    pub goff: f64,
    pub vfwd: f64,
    pub fwd: Branch,
    /// Reverse knee voltage (`v < -vrev` conducts) and branch, if Vrev is given.
    pub vrev: Option<f64>,
    pub rev: Branch,
    /// Instance multiplier.
    pub m: f64,
    /// Factor on the parallel gmin/1000: `1/n` for instance `n=k` (exactly 1 without it).
    pub gpf: f64,
}

impl IdealParams {
    /// Newton limiting of a current-limited branch (SPEC 3): a step from the previous
    /// load's `v_old`, inside the branch's saturation (tanh argument > 1, where the slope
    /// underflows towards 0) and at least twice the floor's argument, that leaves the tanh part
    /// stops at argument 1 ([`Branch::limit`]). Without it the flat saturated tangent overshoots past the knee
    /// into the off branch, whose tangent jumps back into saturation: a 2-cycle.
    /// From the right a tangent step of the concave tanh lands left of the root, and from
    /// the left Newton converges monotonically. `None`: not limited.
    pub fn limit_step(&self, v: f64, v_old: f64) -> Option<f64> {
        if let Some(xf) = self.fwd.limit(v_old - self.vfwd, v - self.vfwd) {
            return Some(self.vfwd + xf);
        }
        let vr = self.vrev?;
        let xf = self.rev.limit(-vr - v_old, -vr - v)?;
        Some(-vr - xf)
    }

    /// Device current and conductance at `v` without the parallel gmin/1000 term.
    pub fn eval(&self, v: f64) -> (f64, f64) {
        let goff = self.goff;
        // forward first: with overlapping knees (-Vrev > Vfwd) the forward branch wins
        // (probe id_val3 D5); otherwise the regions are disjoint
        let (i, g) = match self.vrev {
            _ if v > self.vfwd => {
                let (b, db) = self.fwd.eval(v - self.vfwd, goff);
                (self.vfwd * goff + b, db)
            }
            Some(vr) if v < -vr => {
                let (b, db) = self.rev.eval(-vr - v, goff);
                (-vr * goff - b, db)
            }
            _ => (v * goff, goff),
        };
        (self.m * i, self.m * g)
    }
}

fn num_param(mp: &[fs_ir::Param], i: InstId, key: &str) -> Result<Option<f64>, Decline> {
    match params::get(mp, key) {
        None => Ok(None),
        Some(fs_ir::Value::Num(v)) => Ok(Some(*v)),
        Some(_) => Err(Decline::new(
            format!("lt:model:D:ideal:{key}:nonnumeric"),
            Some(i),
            format!("ideal diode parameter `{key}` is not a number"),
        )),
    }
}

/// Resolve the ideal-diode parameters of instance `i` (gmin = the run's gmin).
pub fn resolve(ir: &fs_ir::Circuit, i: InstId, gmin: f64) -> Result<IdealParams, Decline> {
    let inst = &ir.instances[i as usize];
    let mp = params::model_params(ir, inst);
    for p in mp {
        let k = p.key.as_str();
        // the parameters of the junction diode have no effect on an ideal diode, neither on its
        // current nor as a capacitance (probes ltcards/id_mixed*)
        if !IDEAL.contains(&k) && !META.contains(&k) && !crate::diode::KNOWN.contains(&k) {
            return Err(Decline::new(
                format!("lt:model:D:ideal-mixed:{k}"),
                Some(i),
                format!("unknown parameter `{k}` on an ideal-diode model"),
            ));
        }
    }
    params::check_known(inst, i, &["area", "n"], "lt:inst:D:ideal")?;
    let bad = |what: &str| {
        Decline::new(
            "lt:model:D:ideal:value",
            Some(i),
            format!("ideal diode: {what}"),
        )
    };
    // LTspice reads a zero resistance as its default (Ron 1 mOhm, Roff 1/gmin, Rrev = Ron), a
    // limit <= 0 as no limit and a negative epsilon as 0 (probes id_val, id_val3; SPEC 1)
    let nonzero = |v: Option<f64>| v.filter(|v| *v != 0.0);
    let ron = nonzero(num_param(mp, i, "ron")?).unwrap_or(1e-3);
    let roff = nonzero(num_param(mp, i, "roff")?).unwrap_or(1.0 / gmin);
    let vfwd = num_param(mp, i, "vfwd")?.unwrap_or(0.0);
    let vrev = num_param(mp, i, "vrev")?;
    let rrev = nonzero(num_param(mp, i, "rrev")?).unwrap_or(ron);
    let limit = |v: Option<f64>| v.filter(|v| !(*v <= 0.0));
    let ilim = limit(num_param(mp, i, "ilimit")?);
    let rilim = limit(num_param(mp, i, "revilimit")?);
    let clamp0 = |v: f64| if v < 0.0 { 0.0 } else { v };
    let eps = clamp0(num_param(mp, i, "epsilon")?.unwrap_or(0.0));
    let reps = clamp0(num_param(mp, i, "revepsilon")?.unwrap_or(0.0));
    let pos = |v: f64| v > 0.0 && v.is_finite();
    // negative resistances: LTspice uses them as given (id_val3 D1, D2, D4, D7); declined, no
    // corpus model has one and a negative branch slope is not a diode
    if !(pos(ron) && pos(roff) && pos(rrev)) {
        return Err(bad("Ron, Roff and Rrev must be positive and finite"));
    }
    if !(vfwd.is_finite() && eps.is_finite() && reps.is_finite()) {
        return Err(bad("Vfwd, epsilon and revepsilon must be finite"));
    }
    if ilim.is_some_and(|l| !l.is_finite()) || rilim.is_some_and(|l| !l.is_finite()) {
        return Err(bad("Ilimit and Revilimit must be finite"));
    }
    if let Some(vr) = vrev {
        if !vr.is_finite() {
            return Err(bad("Vrev must be finite"));
        }
    }
    let (gon, goff, grev) = (1.0 / ron, 1.0 / roff, 1.0 / rrev);
    let m = inst.m;
    if !pos(m) {
        return Err(bad("m must be positive"));
    }
    // Instance `n=k`: k identical ideal diodes in series (LTspice 17.2.4 probe
    // devprobe/rs2_dideal_n, n=3 equals three explicit diodes, n=2.5 and n=3 with m=2
    // follow the same law), I(V) = I_1(V/k) incl. the parallel gmin/1000. Exactly that law for
    // any real k > 0: the knee voltages and epsilons scale by k, the conductances (and gmin/1000)
    // by 1/k; the limits stay. Without `n` every constant is bit-identical to before.
    let ns = params::opt_num(inst, i, "n", "lt:inst:D:ideal")?.unwrap_or(1.0);
    if !pos(ns) {
        return Err(bad("instance n must be positive"));
    }
    let (vfwd, vrev, eps, reps, gpf) = if ns == 1.0 {
        (vfwd, vrev, eps, reps, 1.0)
    } else {
        (
            vfwd * ns,
            vrev.map(|v| v * ns),
            eps * ns,
            reps * ns,
            1.0 / ns,
        )
    };
    let (gon, goff, grev) = if ns == 1.0 {
        (gon, goff, grev)
    } else {
        (gon / ns, goff / ns, grev / ns)
    };
    let p = IdealParams {
        goff,
        vfwd,
        fwd: Branch::new(gon, goff, eps, ilim),
        vrev,
        rev: Branch::new(grev, goff, reps, rilim),
        m,
        gpf,
    };
    let finite = |b: &Branch| b.quad.is_finite() && b.c.is_finite();
    if !(finite(&p.fwd) && finite(&p.rev)) {
        return Err(bad("non-finite smoothing constants"));
    }
    Ok(p)
}

pub struct IdealDiode;

const S_V: u32 = 0;
const S_I: u32 = 1;
const S_G: u32 = 2;

struct Lane {
    inst: InstId,
    p: IdealParams,
    a: UnknownId,
    k: UnknownId,
    st: StateId,
    /// Forward knee, then reverse knee (if Vrev).
    /// Forward knee, reverse knee, forward and reverse epsilon jumps ([`Branch::jump`]).
    dec: [Option<DecisionId>; 4],
    /// (a,a) (a,k) (k,a) (k,k), rhs a, rhs k.
    cells: [CellId; 6],
    last: [u64; 5],
    /// States written by the last evaluation (restored on a skip).
    post: [f64; 3],
    have_last: bool,
    stamp: [f64; 6],
    /// `stamp` is finite (set with it: a skip reuses the stamp and its verdict).
    finite: bool,
    convfail: bool,
    /// The last evaluation was limited ([`IdealParams::limit_step`]).
    noncon: bool,
    /// Loads whose status reported this instance limited (statistics only, counted
    /// where `status.noncon` takes `noncon`, so a skipped load counts like the evaluation it
    /// stands for and the count is the same in every tier).
    limit_fires: u64,
    bits: [bool; 4],
    cross: [f64; 4],
    /// Noise temperature (Celsius; instance `temp` or the run's), `None` for `noiseless`.
    noise_t: Option<f64>,
}

struct IdGroup {
    /// `(evaluated, total)` lanes of the last load (diagnostic, `Group::eval_lanes`).
    evald: (u32, u32),
    lanes: Vec<Lane>,
    /// Parallel conductance gmin/1000 (probe k1_gmin).
    gp: f64,
    reltol: f64,
    abstol: f64,
    key: [u64; 1],
    key_valid: bool,
    /// The phase of the loads (`currents` re-evaluates at a DCOP point).
    phase: Phase,
}

impl Lane {
    /// Scalar spec evaluation (T0 and T1).
    fn eval(&mut self, gp: f64, reltol: f64, abstol: f64, cx: &IterCx, x: &[f64], st: &mut States) {
        let s = self.st as usize;
        let mut v = x[self.a as usize] - x[self.k as usize];
        let float = cx.mode.init == Init::Float;
        // Newton limiting out of a current limit's saturation: the device is
        // evaluated and stamped at the limited voltage, and the iteration is not converged
        self.noncon = false;
        if float {
            if let Some(vl) = self.p.limit_step(v, st.s0[s + S_V as usize]) {
                v = vl;
                self.noncon = true;
            }
        }
        // one evaluation serves the convergence test and the stamp (the test's current is the
        // stamp's `i`, the same operations)
        let (i, g) = self.p.eval(v);
        let gp = gp * self.p.gpf;
        let (i, g) = (i + gp * v, g + gp);
        let s0 = &mut st.s0[s..s + 3];
        self.convfail = false;
        if float {
            let (v0, i0, g0) = (s0[S_V as usize], s0[S_I as usize], s0[S_G as usize]);
            let ihat = i0 + g0 * (v - v0);
            // the tolerance scales with this load's current `i` (SPICE3 DIOconvTest, diode.rs
            // `conv_test`), not the previous load's `i0`: after a Newton jump out of the linear
            // branch `i0` is large and passed a non-converged knee iterate
            let tol = reltol * fs_spec::fmax(ihat.abs(), i.abs()) + abstol;
            self.convfail = !((ihat - i).abs() <= tol);
        }
        s0[S_V as usize] = v;
        s0[S_I as usize] = i;
        s0[S_G as usize] = g;
        let ieq = i - g * v;
        self.stamp = [g, -g, -g, g, -ieq, ieq];
        self.finite = crate::lanes::all_finite(&self.stamp);
        self.bits[0] = v > self.p.vfwd;
        self.cross[0] = v - self.p.vfwd;
        if let Some(vr) = self.p.vrev {
            self.bits[1] = v < -vr;
            self.cross[1] = v + vr;
            // the reverse branch's epsilon point (a current jump, Branch::jump)
            let x = -vr - v;
            self.bits[3] = !(x < self.p.rev.eps);
            self.cross[3] = self.p.rev.eps - x;
        }
        let x = v - self.p.vfwd;
        self.bits[2] = !(x < self.p.fwd.eps);
        self.cross[2] = x - self.p.fwd.eps;
    }
}

impl Group for IdGroup {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::States
    }
    fn eval_lanes(&self) -> Option<(u32, u32)> {
        Some(self.evald)
    }
    /// Small signal: the DC load at the OP is the small-signal model.
    fn ac_support(&self) -> crate::api::AcSupport {
        crate::api::AcSupport::Static
    }
    /// Noise (LTspice probes rs3_nid_*; SPEC 5): per instance the columns `rs`
    /// (thermal `4kT*g` of the total incremental conductance at the OP, gmin/1000 term, `m`
    /// and `n` included), `sid` (shot `2q|I|/n`, I the total current) and `fid` (always 0).
    /// `noiseless` gives no columns.
    fn noise_support(&self) -> bool {
        true
    }
    fn noise_names(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for l in self.lanes.iter().filter(|l| l.noise_t.is_some()) {
            sink(l.inst, "rs");
            sink(l.inst, "sid");
            sink(l.inst, "fid");
        }
    }
    fn ac_noise(
        &mut self,
        _cx: &crate::api::AcCx,
        _x: &[f64],
        st: &States,
        sink: &mut dyn FnMut(u32, UnknownId, UnknownId, crate::api::noise::Psd),
    ) {
        use crate::api::noise::{Psd, shot, thermal};
        for (j, (l, t)) in self
            .lanes
            .iter()
            .filter_map(|l| l.noise_t.map(|t| (l, t)))
            .enumerate()
        {
            let k = 3 * j as u32;
            let s = l.st as usize;
            sink(k, l.a, l.k, Psd::White(thermal(t, st.s0[s + S_G as usize])));
            let i = st.s0[s + S_I as usize] * l.p.gpf;
            sink(k + 1, l.a, l.k, Psd::White(shot(i)));
        }
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.gp = cx.run.gmin / 1000.0;
        self.phase = cx.phase;
        self.reltol = cx.run.reltol;
        self.abstol = cx.run.abstol;
        self.key_valid = false;
    }
    /// No heightened-gmin shunt estimate yet: G6 keeps the hard level cap.
    fn defcon_gmin_vmax(&self, _x: &[f64]) -> Option<f64> {
        None
    }
    /// G6 Def Con heightened gmin (LTspice probe
    /// tests/decks/g6/defcon_gmin_dev.net: the parallel `gmin/1000` scales like every gmin
    /// stamp); `roff`'s default `1/gmin` keeps the run's gmin.
    fn defcon_gmin(&mut self, gmin: f64) {
        let gp = gmin / 1000.0;
        if gp.to_bits() != self.gp.to_bits() {
            self.gp = gp;
            self.key_valid = false;
        }
    }

    fn eval_iter(
        &mut self,
        tier: Tier,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        // the evaluation reads no step quantity (no charge): the group key is gp only
        let key = [self.gp.to_bits()];
        let skip_ok =
            tier == Tier::Fast && cx.mode.init == Init::Float && self.key_valid && self.key == key;
        self.key = key;
        self.key_valid = true;
        let mut status = IterStatus::default();
        let (gp, reltol, abstol) = (self.gp, self.reltol, self.abstol);
        self.evald = (0, self.lanes.len() as u32);
        for l in &mut self.lanes {
            let s = l.st as usize;
            let inputs = [
                x[l.a as usize].to_bits(),
                x[l.k as usize].to_bits(),
                st.s0[s + S_V as usize].to_bits(),
                st.s0[s + S_I as usize].to_bits(),
                st.s0[s + S_G as usize].to_bits(),
            ];
            // skip only when every input of the evaluation (x at a and k, the three states of
            // the last load read by the convergence test) is bitwise unchanged
            if skip_ok & l.have_last & crate::lanes::same_bits(&l.last, &inputs) {
                // a skip equals a fresh evaluation: restore the states it would write
                st.s0[s..s + 3].copy_from_slice(&l.post);
            } else {
                self.evald.0 += 1;
                l.eval(gp, reltol, abstol, cx, x, st);
                l.last = inputs;
                l.post.copy_from_slice(&st.s0[s..s + 3]);
                // only a FLOAT evaluation is reusable (the convergence flags are computed in
                // FLOAT only)
                l.have_last = cx.mode.init == Init::Float;
            }
            if !l.finite {
                return Err(EvalError {
                    inst: l.inst,
                    what: "ideal diode stamp not finite",
                });
            }
            for (c, v) in l.cells.iter().zip(&l.stamp) {
                out[*c as usize] = *v;
            }
            for (k, d) in l.dec.iter().enumerate() {
                if let Some(d) = d {
                    dec.bits[*d as usize] = l.bits[k];
                    dec.cross[*d as usize] = l.cross[k];
                }
            }
            status.convfail += l.convfail as u32;
            status.noncon += l.noncon as u32;
            l.limit_fires += l.noncon as u64;
        }
        Ok(status)
    }

    /// FSSPEC-2 S1 inside the load: CONVFAIL is the residual of the previous load's
    /// linearization at this load's voltage (the device has no charge).
    fn lin_check(&self) -> bool {
        true
    }

    /// The limiter's fire count per instance (statistics only, `id_limit_fires`).
    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        for l in self.lanes.iter().filter(|l| l.limit_fires > 0) {
            sink(&Diagnostic {
                inst: l.inst,
                key: "fs:D:ideal:limit",
                count: l.limit_fires,
                message: "ideal-diode Newton limiting out of a current limit's saturation",
            });
        }
    }

    fn convfail_insts(&self, sink: &mut dyn FnMut(InstId)) {
        for l in self.lanes.iter().filter(|l| l.convfail) {
            sink(l.inst);
        }
    }

    fn consistency(&mut self, cx: &IterCx, x: &[f64], st: &mut States) -> Option<bool> {
        for l in &self.lanes {
            let s = l.st as usize;
            let v0 = st.s0[s + S_V as usize];
            let v1 = x[l.a as usize] - x[l.k as usize];
            let (i0, g0) = l.p.eval(v0);
            let (i1, _) = l.p.eval(v1);
            let gp = self.gp * l.p.gpf;
            let f0 = i0 + gp * v0;
            let f1 = i1 + gp * v1;
            let r = f1 - (f0 + (g0 + gp) * (v1 - v0));
            let tol = cx.step.run.reltol * fs_spec::fmax(f1.abs(), f0.abs()) + cx.step.run.abstol;
            if !(r.abs() <= tol) {
                return Some(false);
            }
        }
        Some(true)
    }

    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for l in &self.lanes {
            sink(l.inst, "I");
        }
    }

    /// Anode to cathode, with the parallel `gmin/1000`: the last load's current. A `.op`/`.dc`
    /// point (phase DCOP) reports it at the returned solution `x` instead
    /// (as for diodes for B sources): where `x`'s branch voltage differs bitwise
    /// from the last load's, the law is evaluated once more at `x` (stateless; no state is
    /// written). LTspice 17.2.4 reports f(V) at the final point (probes
    /// tests/decks/core/opcur_id_op.net, opcur_idl_op.net: KCL to 1e-9 with the same V(x)
    /// bits, while the last load's value was one Newton iterate stale, 4.1e-5 relative).
    /// A transient row reports the current of the last
    /// load's linearization at `x`, `i0 + g0*(v - v0)`: the current the accepted linear solve
    /// carries, so KCL holds with the other branch currents of the row (LTspice 17.2.4 writes
    /// I(D1) == I(R7) for a series pair). The last load's `i0` alone was up to 7.0e-4 relative
    /// stale on the saturated limit (Newton limiting loads at the limited voltage), and the law
    /// at `x` is no better there: an accepted point whose last load sat on the off branch
    /// while `x` crossed the knee by 5e-8 V gives 2.7e-6 A against I(R7) = 5e-17 A (probe
    /// tests/decks/devprobe/idiode_ilim_tran.net).
    fn currents(&self, x: &[f64], st: &States, out: &mut [f64]) {
        let dcop = self.phase == Phase::DcOp;
        for (o, l) in out.iter_mut().zip(&self.lanes) {
            let s = l.st as usize;
            let v = x[l.a as usize] - x[l.k as usize];
            let (v0, i0) = (st.s0[s + S_V as usize], st.s0[s + S_I as usize]);
            *o = if v.to_bits() == v0.to_bits() {
                i0
            } else if dcop {
                l.p.eval(v).0 + self.gp * l.p.gpf * v
            } else {
                i0 + st.s0[s + S_G as usize] * (v - v0)
            };
        }
    }
}

impl DeviceKind for IdealDiode {
    fn key(&self) -> &'static str {
        "lt:model:D:ideal"
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::IdealDiode
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let run = *cx.run();
        let mut lanes = Vec::new();
        for &i in insts {
            let p = resolve(cx.circuit(), i, run.gmin)?;
            let inst = &cx.circuit().instances[i as usize];
            let noise_t = params::get(params::model_params(cx.circuit(), inst), "noiseless")
                .is_none()
                .then(|| inst.temp.unwrap_or(run.temp));
            let t = &cx.circuit().instances[i as usize].terminals;
            let (a, k) = (t[0], t[1]);
            let cells = [
                cx.matrix(i, a, a, Class::Iter),
                cx.matrix(i, a, k, Class::Iter),
                cx.matrix(i, k, a, Class::Iter),
                cx.matrix(i, k, k, Class::Iter),
                cx.rhs(i, a, Class::Iter),
                cx.rhs(i, k, Class::Iter),
            ];
            let st = cx.states(i, 3);
            let knee = |cx: &mut dyn PlanCx, eps: f64| {
                if eps > 0.0 {
                    cx.crossing(i)
                } else {
                    // a sharp knee: held by the G4 rate rule without probation (SPEC 3)
                    cx.knee_decision(i)
                }
            };
            let d0 = knee(cx, p.fwd.eps);
            let d1 = if p.vrev.is_some() {
                Some(knee(cx, p.rev.eps))
            } else {
                None
            };
            // a jump at epsilon is an ordinary decision (allocated after the knees, so a
            // device without one plans as before)
            let d2 = p.fwd.jump.then(|| cx.decision(i));
            let d3 = (p.vrev.is_some() && p.rev.jump).then(|| cx.decision(i));
            lanes.push(Lane {
                inst: i,
                p,
                a,
                k,
                st,
                dec: [Some(d0), d1, d2, d3],
                cells,
                last: [0; 5],
                post: [0.0; 3],
                have_last: false,
                stamp: [0.0; 6],
                finite: true,
                convfail: false,
                noncon: false,
                limit_fires: 0,
                bits: [false; 4],
                cross: [0.0; 4],
                noise_t,
            });
        }
        Ok(Some(Box::new(IdGroup {
            evald: (0, 0),
            lanes,
            gp: run.gmin / 1000.0,
            reltol: run.reltol,
            abstol: run.abstol,
            key: [0],
            key_valid: false,
            phase: Phase::Tran,
        })))
    }
}

#[cfg(test)]
mod tests;
