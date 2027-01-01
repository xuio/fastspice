//! Junction diode: SPICE junction equations (published SPICE2/3 model, Massobrio &
//! Antognetti, "Semiconductor Device Modeling with SPICE") with LTspice's breakdown (BV/IBV),
//! series resistance on an internal node, depletion + diffusion charge, `pnjlim`, INITPRED
//! extrapolation, NONCON/CONVFAIL, decisions and exact skipping. Equations are written from the
//! model documentation, not transcribed from SPICE3 sources.
//!
//! Spec (vte = N*k*T/q, csat = IS(T)*area, gmin from the run), measured on probe d_dc:
//! - `cd = csat*(exp(vd/vte) - 1) - IBV*area*exp(-(vd + BV)/vtb)` (breakdown term only with BV),
//!   `vtb = Nbv*vt`, Nbv default 1; `gd` its derivative. LTspice has neither the SPICE3 cubic
//!   reverse region nor the tBV fit: the current is exactly IBV at -BV with slope 1/vtb (1/vt
//!   for Nbv = 1).
//!   IBV default 1e-10 A, scaled by area, not by temperature. It was
//!   SPICE3's 1e-3 A, which put a BV-only breakdown Vt*ln(1e7) = 0.417 V low at 27 C. Probes
//!   (LTspice 17.2.4, reverse current 1u/1m/4m, 27 and 100 C): BV only equals IBV=1e-10 exactly;
//!   with area 10 the knee drops by Vt*ln 10, with NBV=2 the default still holds. IBV=0 makes
//!   LTspice's sweep NaN (not reproduced).
//! - `level` (rounded half up, as LTspice): 2 declines `lt:model:D:level2`, every other value is
//!   this model. (backlog F7; was: level ignored). LTspice 17.2.4's
//!   level-2 diode is another model, not this one without breakdown: it reports IS, N, RS, CJO,
//!   VJ, M, TT, EG, XTI, FC, BV, IBV, NBV, ... as "Unrecognized parameter" (only KF, AF, TNOM
//!   pass) and gives one fixed I-V for all of them (3.3e-49 A at 0.8 V forward, -0.22 mA at 4 V
//!   and -48 A at 7.2 V reverse; probe devprobe/d_lvl2). Levels 0, 1, 2.5, 3, 4, 5 equal level 1;
//!   1.9 and 2.1 are level 2 (probes p2/p3).
//!   Each exponential term continues linearly beyond `gd = area/gmin` ([`JCap`]).
//! - High injection IKF (alias IK; PSpice's law, [`knee`]): the forward term `i` (after its
//!   [`JCap`] continuation, before the breakdown term) becomes `i*sqrt(IKF/(IKF + i))`, IKF
//!   scaled by area (and m), not by temperature; IKF = 0 is off, a negative IKF or one not above
//!   IS*area declines `lt:model:D:param:ikf:value`. The TT charge uses the reduced current.
//!   (backlog C12; was: IKF unknown, model declined). LTspice
//!   17.2.4 probes devprobe/d_ikf, d_ikf_temp, d_ikf_tt (law fit max rel. 5e-15).
//! - plus `gmin*vd`, `gmin`.
//! - Charge `q = TT*cd + qdep(vd)` (cd without gmin), depletion with the FC linearization.
//! - Model-parameter limits (accuracy over LTspice
//!   parity, each with a WARNING from `modelwarn`): FC above 0.95 is limited to 0.95 (as LTspice
//!   17.2.4; FC >= 1 is ill-posed). N below 0.1 and EG below 0.1 are used as given (LTspice
//!   limits both to 0.1; N in (0, 0.1) is well-posed and is how PSpice-style models write ideal
//!   clamps, and LTspice's limit does not make N = 0.1 at T != TNOM sane either). IS(T) of such
//!   a diode: [`n_of_is`].
//! - Limiting: pnjlim on `vd`, or on `-(vd + tBV)` when `vd < min(0, -tBV + 10*vte)`, the
//!   latter with `vtb` and the forward `vcrit`.
//! - Mode rules: INITJCT `vd = vcrit`; INITPRED `vd = (1 + xf)*vd1 - xf*vd2`, `xf = h/h_old`
//!   followed by limiting against state1.vd (the accepted point's; SPICE3 copies state1 into
//!   state0 first); INITTRAN `vd = x[a'] - x[k]` limited against state1.vd (as bjt, jfet,
//!   mos1/2/3, vdmos, bsim3: the first iteration of a step limits against the accepted
//!   point); otherwise `vd = x[a'] - x[k]` limited against state0.vd.
//!   (was: INITTRAN limited against state0, which at the transient's first
//!   step is the rotated-in oldest state vector, all zero: a forward-biased junction was
//!   limited from 0 V to ~3 vte, its current dropped by orders of magnitude and the first
//!   iterate threw the junction node to -1e7 V; with a TT charge and a clamped `Q=` table
//!   charge on that node Newton then cycled down to the step floor).
//! - CONVFAIL (FLOAT only): the linearization residual of the previous load at this load's
//!   junction voltage, `|cdhat - cd| > reltol*max(|cdhat|,|cd|) + abstol` with `cdhat =
//!   state0.cd + state0.gd*(vd - state0.vd)` (the previous load's current and conductance, both
//!   including gmin and, in TRAN, the charge current and `ag0*C`) and `cd` this load's current
//!   at `vd` (SPICE3's `cdhat`-against-`cd` test). (FSSPEC-1 fix): it
//!   was `|cdhat - state0.cd|`, i.e. `|gd*(vd - vd_prev)|`, the SPICE3 *bypass* criterion: a
//!   first-order current change over the previous Newton update, which kept every conducting
//!   diode whose voltage moved by more than ~abstol/gd from converging at iteration 2
//!   With `RunCx::conv_volt` (`.options fs_dvconv=1`, not a spec) the test also
//!   passes when `|cdhat - cd| <= (reltol*max(|vd|,|state0.vd|) + vntol)*gd` (`gd` this load's
//!   conductance: the residual's junction-voltage equivalent within the voltage tolerance).
//! - Decision: `vd > vcrit` (crossing `vd - vcrit`).
//!
//! Decline set (DEVICES-FINDINGS 3): self-heating (rth0), RSW, soft recovery (vp with tt), JSW
//! with BV but no NS, and every parameter not listed in [`KNOWN`]; ideal-diode parameters
//! (Ron/Roff/Vfwd/...) belong to the IdealDiode kind.

use fs_ir::{InstId, InstKind, UnknownId, UnknownKind};
use fs_spec::limit::{pnjlim, vcrit};

use crate::api::{
    CellId, Class, DecisionId, Decisions, Decline, DeviceKind, Diagnostic, EvalError, Group, Init,
    IterCx, IterStatus, Phase, PhaseCx, PlanCx, States, Tier,
};
use crate::lanes::{self, Chunk, Lanes, S1, Skip, Wide};
use crate::params;

/// Boltzmann constant and elementary charge: CODATA 1998 (k/q = 8.617342e-5 V/K). Probe d_dc:
/// the forward current at 0.9 V matches LTspice to 1e-9 with these and is off by 4.8e-5 with
/// the CODATA 2014 values.
pub const BOLTZ: f64 = 1.3806503e-23;
pub const CHARGE: f64 = 1.602176462e-19;
pub const CTOK: f64 = 273.15;
pub const REFTEMP: f64 = 300.15;

/// Up to this emission coefficient IS moves with the temperature as with N = 1.
pub const SMALL_N: f64 = 0.1;

/// The N in the exponent of `IS(T) = IS*exp((T/TNOM - 1)*EG/(N*vt) + XTI/N*ln(T/TNOM))`. A very
/// small N is a way to write a diode without a drop, not a property of a junction: taken by the
/// letter, N = 0.03 makes IS 1e27 times larger at 40 C and N = 0.001 overflows.
/// N up to [`SMALL_N`] counts as 1 here, and only here: the drop stays
/// `N*vt*ln(I/IS(T) + 1)`. At T = TNOM nothing changes.
fn n_of_is(n: f64) -> f64 {
    if n > 0.0 && n <= SMALL_N { 1.0 } else { n }
}

/// A diode of area 1 with a larger IS(T), A, is refused ([`floods`]).
pub const IS_MAX: f64 = 1e9;

/// IS at the temperature `t`, K, for area 1.
fn is_at(is: f64, n: f64, eg: f64, xti: f64, t: f64, tnom: f64) -> f64 {
    let (ratio, vt, nis) = (t / tnom, BOLTZ * t / CHARGE, n_of_is(n));
    is * fs_libm::exp((ratio - 1.0) * eg / (nis * vt) + xti / nis * fs_libm::log(ratio))
}

/// Why the diode `i` is none at `temp_c`: with N a little above [`SMALL_N`] the law takes IS
/// to 1e13 A and more, every voltage on the junction is then rounding noise, and so is its current.
pub fn floods(ir: &fs_ir::Circuit, i: InstId, temp_c: f64, tnom_c: f64) -> Option<String> {
    let inst = &ir.instances[i as usize];
    let mp = params::model_params(ir, inst);
    if inst.kind != InstKind::Diode || mp.iter().any(|p| IDEAL.contains(&p.key.as_str())) {
        return None;
    }
    let g = |k: &str, d: f64| params::num(mp, k).unwrap_or(d);
    let (n, tnom) = (g("n", 1.0), g("tnom", tnom_c) + CTOK);
    let is = is_at(
        g("is", 1e-14),
        n,
        g("eg", 1.11),
        g("xti", 3.0),
        temp_c + CTOK,
        tnom,
    );
    (is > IS_MAX).then(|| {
        let model = inst.model.map_or("", |m| &*ir.models[m as usize].name);
        format!(
            "diode model {}: with N={n} its IS is {is:.1e} A at {temp_c:.1} C, such a junction blocks \
             nothing. N up to {SMALL_N} keeps IS small at every temperature, a real junction has N \
             from 1 to 2",
            crate::resistor::lt_warn_model(model)
        )
    })
}

pub(crate) const KNOWN: &[&str] = &[
    "is",
    "n",
    "rs",
    "cjo",
    "cj0",
    "cj",
    "vj",
    "pb",
    "m",
    "mj",
    "fc",
    "tt",
    "bv",
    "ibv",
    "eg",
    "xti",
    "tnom",
    "kf",
    "af",
    "nbv",
    "trs1",
    "trs",
    "trs2",
    "tbv1",
    "tbv2",
    "mfg",
    "type",
    "iave",
    "ipk",
    "vpk",
    "vds",
    "qg",
    "noiseless",
    "level",
    "ikf",
    "ik",
    "isr",
    "tikf",
    "ibvl",
    "nbvl",
    "nr",
];
const IDEAL: &[&str] = &[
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

/// Resolved per-instance diode constants (the scalar spec function's parameters).
#[derive(Clone, Debug, PartialEq)]
pub struct DiodeParams {
    pub csat: f64,
    pub vte: f64,
    /// Breakdown slope voltage `Nbv*vt` (LTspice; Nbv default 1, probe d_dc_temp).
    pub vtb: f64,
    pub vcrit: f64,
    /// Breakdown voltage BV(T), if BV is given.
    pub tbv: Option<f64>,
    /// IBV * area.
    pub ibv: f64,
    /// Series conductance (0 = no internal node).
    pub gspr: f64,
    pub czero: f64,
    pub vj: f64,
    pub mj: f64,
    pub fc: f64,
    pub tt: f64,
    /// Forward knee current IKF*area (0: none); see [`junction_with`].
    pub ikf: f64,
    /// Conductance cap of the junction exponentials ([`JCap::NONE`]: none).
    pub cap: JCap,
    /// Scale of the run's gmin across the junction: `1/n` for an instance `n=` (series stack,
    /// see [`resolve`]), 1 otherwise.
    pub gs: f64,
    /// Recombination current (`Isr`, `Nr`; [`Rec::NONE`]: none).
    pub rec: Rec,
    /// Low-level breakdown current (`Ibvl`, `Nbvl`; [`Bvl::NONE`]: none).
    pub bvl: Bvl,
}

/// The low-level breakdown term (PSpice's `Ibvl`/`Nbvl`; LTspice 17.2.4 probes decl1/d_ibvl,
/// d_ibvl_t, d_ibvl_lowbv, max rel. 2e-13): `-(f(-(vd + BV)) - f(-BV))` with `f(x) =
/// Ibvl*area*exp(x/(Nbvl*vt))`, zero at `vd = 0`; BV(T) as the IBV term's (TBV1/TBV2), and
/// BV = 0 without BV (unlike the IBV term, which needs BV); Ibvl is not scaled by temperature,
/// Nbvl default 1. `f` continues linearly beyond the conductance `gmax` like [`JCap`] (its own
/// knee `xkl`, `ckl`; measured: each breakdown term has its own knee).
/// (was: IBVL/NBVL declined `lt:model:D:param:ibvl`/`nbvl`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bvl {
    pub ibvl: f64,
    /// `Nbvl*vt` (times the instance `n`).
    pub vtl: f64,
    pub xkl: f64,
    pub ckl: f64,
    /// `f(-BV)`: the offset that makes the term zero at `vd = 0`.
    pub cl0: f64,
}

impl Bvl {
    /// No low-level breakdown term.
    pub const NONE: Bvl = Bvl {
        ibvl: 0.0,
        vtl: 1.0,
        xkl: f64::INFINITY,
        ckl: 0.0,
        cl0: 0.0,
    };

    /// The term for `Ibvl*area` (> 0), `vtl`, the breakdown voltage `bv` (0 without BV) and the
    /// cap slope `gmax`.
    pub fn new(ibvl: f64, vtl: f64, bv: f64, gmax: f64) -> Bvl {
        if !(ibvl > 0.0) {
            return Bvl::NONE;
        }
        let (xkl, ckl) = if gmax.is_finite() && gmax > 0.0 {
            let x = vtl * fs_libm::log(gmax * vtl / ibvl);
            (x, ibvl * fs_libm::exp(x / vtl))
        } else {
            (f64::INFINITY, 0.0)
        };
        let mut b = Bvl {
            ibvl,
            vtl,
            xkl,
            ckl,
            cl0: 0.0,
        };
        b.cl0 = b.f(-bv, fs_libm::exp(-bv / vtl), gmax).0;
        b
    }

    /// `f(x)` and its derivative from `ex = exp(x/vtl)` (unused beyond the knee).
    #[inline]
    pub fn f(&self, x: f64, ex: f64, gmax: f64) -> (f64, f64) {
        if x > self.xkl {
            (self.ckl + gmax * (x - self.xkl), gmax)
        } else {
            let eb = self.ibvl * ex;
            (eb, eb / self.vtl)
        }
    }
}

/// The recombination term (PSpice's `Isr`/`Nr`; LTspice 17.2.4 probes decl1/d_isr, d_isr_t75,
/// d_isr_temp, d_isr_tran): `Isr(T)*(exp(vd/(Nr*vt)) - 1)*Kgen`, `Kgen = ((1 - vd/VJ(T))^2 +
/// 0.005)^(M/2)`, with `Isr(T) = Isr*area*exp((T/Tnom - 1)*EG/(Nr*vt))*(T/Tnom)^(XTI/Nr)`
/// (VJ(T) and M of the depletion charge). It is added after the IKF knee ([`knee`] reduces the
/// IS term only; LTspice 17.2.4 probes decl1/d_isr_ikf, d_isr_ikf_t75: max rel. 1e-13, while
/// the knee of the sum is 1.5e-2 off; was: Isr with IKF declined
/// `lt:model:D:param:isr:ikf`). The TT charge uses the sum. The exponential continues linearly beyond the
/// conductance `gmax` like [`JCap`] (`vkr`, `ckr`; a guard against overflow, far beyond the
/// probed range: LTspice's behaviour there is not probed).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rec {
    pub isr: f64,
    /// `Nr*vt` (times the instance `n`).
    pub vtr: f64,
    pub vkr: f64,
    pub ckr: f64,
}

impl Rec {
    /// No recombination term.
    pub const NONE: Rec = Rec {
        isr: 0.0,
        vtr: 1.0,
        vkr: f64::INFINITY,
        ckr: 0.0,
    };

    /// The term for `Isr(T)*area` (> 0), `vtr` and the cap slope `gmax`.
    pub fn new(isr: f64, vtr: f64, gmax: f64) -> Rec {
        if !(isr > 0.0) {
            return Rec::NONE;
        }
        let (vkr, ckr) = if gmax.is_finite() && gmax > 0.0 {
            let x = vtr * fs_libm::log(gmax * vtr / isr);
            (x, isr * (fs_libm::exp(x / vtr) - 1.0))
        } else {
            (f64::INFINITY, 0.0)
        };
        Rec { isr, vtr, vkr, ckr }
    }
}

/// LTspice's junction conductance cap
/// (probes `tests/decks/devprobe/dcap_*`): each exponential term continues linearly with slope
/// `gmax = area/gmin` (S) beyond the voltage where its conductance reaches `gmax`: forward
/// `vd > vkf = vte*ln(gmax*vte/csat)`: `csat*(exp(vkf/vte) - 1) + gmax*(vd - vkf)`; breakdown
/// likewise in `x = -(vd + BV)` with `vtb` and `ibv`. Measured: slope 1e12 S at the default
/// gmin 1e-12, 1e10 S at gmin 1e-10, 1e13 S at area 10, independent of N, IS, temperature.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JCap {
    pub gmax: f64,
    /// Forward knee voltage and the term's current there (`csat*(exp(vkf/vte) - 1)`).
    pub vkf: f64,
    pub ckf: f64,
    /// Breakdown knee in `x = -(vd + BV)` and the term's current there (`ibv*exp(xkb/vtb)`).
    pub xkb: f64,
    pub ckb: f64,
}

impl JCap {
    /// No cap (knees at +inf).
    pub const NONE: JCap = JCap {
        gmax: f64::INFINITY,
        vkf: f64::INFINITY,
        ckf: 0.0,
        xkb: f64::INFINITY,
        ckb: 0.0,
    };

    /// The cap `gmax` for the junction constants `csat`, `vte`, `ibv`, `vtb` (no cap unless
    /// `gmax` is finite and positive).
    pub fn new(gmax: f64, csat: f64, vte: f64, ibv: f64, vtb: f64) -> JCap {
        if !(gmax.is_finite() && gmax > 0.0) {
            return JCap::NONE;
        }
        let vkf = vte * fs_libm::log(gmax * vte / csat);
        let ckf = csat * (fs_libm::exp(vkf / vte) - 1.0);
        let (xkb, ckb) = if ibv > 0.0 {
            let x = vtb * fs_libm::log(gmax * vtb / ibv);
            (x, ibv * fs_libm::exp(x / vtb))
        } else {
            (f64::INFINITY, 0.0)
        };
        JCap {
            gmax,
            vkf,
            ckf,
            xkb,
            ckb,
        }
    }
}

/// DC junction current and conductance at `vd` (without gmin).
pub fn junction(p: &DiodeParams, vd: f64) -> (f64, f64) {
    let e = fs_libm::exp(vd / p.vte);
    let eb = match p.tbv {
        Some(bv) => fs_libm::exp(-(bv + vd) / p.vtb),
        None => 0.0,
    };
    junction_with(p, vd, e, eb)
}

/// High injection (IKF, PSpice's law; LTspice 17.2.4 probe devprobe/d_ikf, max rel. error 5e-15
/// over -6..1.2 V incl. N, area, m, IK alias, .temp 100): the forward term `i` (after the
/// [`JCap`] continuation) becomes `i*k`, `k = sqrt(ikf/(ikf + i))`, with conductance
/// `g*k*(ikf + i/2)/(ikf + i)`; the breakdown term is not affected.
#[inline]
pub fn knee(ikf: f64, i: f64, g: f64) -> (f64, f64) {
    let s = ikf + i;
    let k = (ikf / s).sqrt();
    (i * k, g * (k * (ikf + 0.5 * i) / s))
}

/// [`junction`] from its exponentials: `e = exp(vd/vte)`, `ebx = exp(-(BV + vd)/vtb)` (ignored
/// without BV; each unused beyond its [`JCap`] knee). The T1 kernel computes the exponentials
/// for many lanes at once (`fs_libm::array`, bit-identical to the scalar function) and finishes
/// here.
#[inline]
pub fn junction_with(p: &DiodeParams, vd: f64, e: f64, ebx: f64) -> (f64, f64) {
    let vte = p.vte;
    let c = &p.cap;
    let (mut cd, mut gd) = if vd > c.vkf {
        (c.ckf + c.gmax * (vd - c.vkf), c.gmax)
    } else {
        (p.csat * (e - 1.0), p.csat * e / vte)
    };
    if p.ikf > 0.0 {
        (cd, gd) = knee(p.ikf, cd, gd);
    }
    let r = &p.rec;
    if r.isr > 0.0 {
        let (fr, gr) = if vd > r.vkr {
            (r.ckr + c.gmax * (vd - r.vkr), c.gmax)
        } else {
            let er = fs_libm::exp(vd / r.vtr);
            (r.isr * (er - 1.0), r.isr * er / r.vtr)
        };
        let u = 1.0 - vd / p.vj;
        let x = u * u + 0.005;
        let kg = fs_libm::exp(0.5 * p.mj * fs_libm::log(x));
        let dkg = -(kg * p.mj * u) / (p.vj * x);
        cd += fr * kg;
        gd += gr * kg + fr * dkg;
    }
    if let Some(bv) = p.tbv {
        let x = -(bv + vd);
        let (cb, gb) = if x > c.xkb {
            (c.ckb + c.gmax * (x - c.xkb), c.gmax)
        } else {
            let eb = p.ibv * ebx;
            (eb, eb / p.vtb)
        };
        cd -= cb;
        gd += gb;
    }
    let l = &p.bvl;
    if l.ibvl > 0.0 {
        let x = -(p.tbv.unwrap_or(0.0) + vd);
        let (cb, gb) = l.f(x, fs_libm::exp(x / l.vtl), c.gmax);
        cd -= cb - l.cl0;
        gd += gb;
    }
    (cd, gd)
}

/// Constants of the depletion charge (functions of the parameters only), computed once with
/// exactly the operations [`charge`] used to repeat per evaluation, so precomputing them changes
/// no bit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChargeConsts {
    /// `fc*vj`: the branch point.
    pub fcvj: f64,
    /// `vj*czero` (left operand of the below-FC charge).
    pub vjcz: f64,
    /// `1 - m`.
    pub one_m: f64,
    /// `-m`.
    pub neg_m: f64,
    /// `czero*f1`, `czero/f2`, `f3`, `fv = fc*vj`, `m/(vj + vj)`, `fv*fv` (above FC).
    pub czf1: f64,
    pub czof2: f64,
    pub f3: f64,
    pub fv: f64,
    pub mh: f64,
    pub fv2: f64,
}

impl ChargeConsts {
    pub fn new(p: &DiodeParams) -> ChargeConsts {
        let (vj, m, fc) = (p.vj, p.mj, p.fc);
        let f1 = vj * (1.0 - fs_libm::exp((1.0 - m) * fs_libm::log(1.0 - fc))) / (1.0 - m);
        let f2 = fs_libm::exp((1.0 + m) * fs_libm::log(1.0 - fc));
        let fv = fc * vj;
        ChargeConsts {
            fcvj: fc * vj,
            vjcz: vj * p.czero,
            one_m: 1.0 - m,
            neg_m: -m,
            czf1: p.czero * f1,
            czof2: p.czero / f2,
            f3: 1.0 - fc * (1.0 + m),
            fv,
            mh: m / (vj + vj),
            fv2: fv * fv,
        }
    }
}

/// Junction charge and capacitance at `vd` given the DC current/conductance (without gmin).
pub fn charge(p: &DiodeParams, vd: f64, cd: f64, gd: f64) -> (f64, f64) {
    charge_c(p, &ChargeConsts::new(p), vd, cd, gd)
}

/// [`charge`] with precomputed constants.
pub fn charge_c(p: &DiodeParams, k: &ChargeConsts, vd: f64, cd: f64, gd: f64) -> (f64, f64) {
    let sarg = if p.czero != 0.0 && vd < k.fcvj {
        fs_libm::exp(k.neg_m * fs_libm::log(1.0 - vd / p.vj))
    } else {
        0.0
    };
    charge_with(p, k, vd, cd, gd, sarg)
}

/// [`charge`] from `sarg = exp(-m*log(1 - vd/vj))` (used only below FC*VJ).
#[inline]
pub fn charge_with(
    p: &DiodeParams,
    k: &ChargeConsts,
    vd: f64,
    cd: f64,
    gd: f64,
    sarg: f64,
) -> (f64, f64) {
    let (mut q, mut c) = (p.tt * cd, p.tt * gd);
    if p.czero != 0.0 {
        if vd < k.fcvj {
            let arg = 1.0 - vd / p.vj;
            q += k.vjcz * (1.0 - arg * sarg) / k.one_m;
            c += p.czero * sarg;
        } else {
            q += k.czf1 + k.czof2 * (k.f3 * (vd - k.fv) + k.mh * (vd * vd - k.fv2));
            c += k.czof2 * (k.f3 + p.mj * vd / p.vj);
        }
    }
    (q, c)
}

/// Limited junction voltage (`vold` = state0.vd).
pub fn limit(p: &DiodeParams, vd: f64, vold: f64) -> (f64, bool) {
    if let Some(bv) = p.tbv {
        let lim = -bv + 10.0 * p.vte;
        if vd < if 0.0 < lim { 0.0 } else { lim } {
            let (t, l) = pnjlim(-(vd + bv), -(vold + bv), p.vtb, p.vcrit);
            return (-(t + bv), l);
        }
    }
    pnjlim(vd, vold, p.vte, p.vcrit)
}

/// Resolve model + instance parameters at temperature `temp` (°C).
pub fn resolve(
    ir: &fs_ir::Circuit,
    i: InstId,
    temp_c: f64,
    tnom_c: f64,
    gmin: f64,
) -> Result<DiodeParams, Decline> {
    let inst = &ir.instances[i as usize];
    let mp = params::model_params(ir, inst);
    for p in mp {
        let k = p.key.as_str();
        if IDEAL.contains(&k) {
            return Err(Decline::new(
                "lt:model:D:ideal",
                Some(i),
                "ideal diode (IdealDiode kind)",
            ));
        }
        if !KNOWN.contains(&k) {
            return Err(Decline::new(
                format!("lt:model:D:param:{k}"),
                Some(i),
                format!("diode model parameter `{k}`"),
            ));
        }
    }
    // `noiseless` is a bare flag (stored as 1); other values are not probed
    if params::num(mp, "noiseless").is_some_and(|v| v != 1.0) {
        return Err(Decline::new(
            "lt:model:D:param:noiseless:value",
            Some(i),
            "diode `noiseless` with a value",
        ));
    }
    // LTspice's `level` rounds half up; level 2 is another diode model (module doc), any other
    // level is this one (probes p2/p3: levels 0, 1, 2.5, 3, 4, 5 identical)
    if let Some(level) = params::num(mp, "level")
        && (level + 0.5).floor() == 2.0
    {
        return Err(Decline::new(
            "lt:model:D:level2",
            Some(i),
            "diode model level=2 (LTspice's level-2 diode is another model: it ignores IS, N, RS, \
             CJO, BV, IBV, ...; not implemented)",
        ));
    }
    params::check_known(inst, i, &["area", "n"], "lt:inst:D")?;
    // Instance `n=k`: LTspice treats the element as k identical diodes in series (probes
    // decl1/d_inst_n (k = 2, 2.6), d_n_op (k = 0.5, 2 with area/m, breakdown), d_n_ac,
    // d_inst_n_tran): terminal current I(V) = I_1(V/k) including gmin, charge q_1(V/k), Rs*k.
    // Exactly that law (any real k > 0) by scaling the constants below: vte, vtb, BV, VJ by k;
    // Rs by k; CJO and gmin by 1/k (the cap slope area/gmin likewise, so its knees scale by k).
    let ns = params::num(&inst.params, "n").unwrap_or(1.0);
    if !(ns.is_finite() && ns > 0.0) {
        return Err(Decline::new(
            "lt:inst:D:n:value",
            Some(i),
            "diode instance n= not positive and finite",
        ));
    }
    let g = |keys: &[&str], d: f64| -> f64 {
        keys.iter().find_map(|k| params::num(mp, k)).unwrap_or(d)
    };
    let area = params::num(&inst.params, "area").unwrap_or(1.0) * inst.m;
    let is = g(&["is"], 1e-14);
    let n = g(&["n"], 1.0);
    let rs = g(&["rs"], 0.0);
    let cjo = g(&["cjo", "cj0", "cj"], 0.0);
    let vj = g(&["vj", "pb"], 1.0);
    let mj = g(&["m", "mj"], 0.5);
    // FC >= 1 is ill-posed (the depletion law's FC branch point at or beyond VJ: the transient
    // fails with a device evaluation error) and [0.95, 1) is near-singular; LTspice 17.2.4
    // limits FC to 0.95, and so does fastspice, with a WARNING
    // (probes d3_*: fc=0.99 was 24 % below LTspice's vmax)
    let fc = g(&["fc"], 0.5);
    let fc = if fc > 0.95 { 0.95 } else { fc };
    let tt = g(&["tt"], 0.0);
    let eg = g(&["eg"], 1.11);
    let xti = g(&["xti"], 3.0);
    let tnom = g(&["tnom"], tnom_c) + CTOK;
    let t = inst.temp.unwrap_or(temp_c) + CTOK;
    let dt = t - tnom;
    let trs1 = g(&["trs1", "trs"], 0.0);
    let trs2 = g(&["trs2"], 0.0);
    let vt = BOLTZ * t / CHARGE;
    let vte = n * vt;
    let vtb = g(&["nbv"], 1.0) * vt * ns;
    // saturation current temperature law
    let ratio = t / tnom;
    let csat = is_at(is, n, eg, xti, t, tnom) * area;
    // the stack's junction voltage scale (after the IS(T) law, which uses the single diode's)
    let vte = vte * ns;
    // junction potential and capacitance temperature laws (SPICE2/3 model documentation)
    let egfet = |tk: f64| 1.16 - (7.02e-4 * tk * tk) / (tk + 1108.0);
    let pbfact = |tk: f64| {
        let vtk = BOLTZ * tk / CHARGE;
        let arg = -egfet(tk) / (2.0 * BOLTZ * tk) + 1.1150877 / (BOLTZ * (REFTEMP + REFTEMP));
        -2.0 * vtk * (1.5 * fs_libm::log(tk / REFTEMP) + CHARGE * arg)
    };
    let fact1 = tnom / REFTEMP;
    let fact2 = t / REFTEMP;
    let pbo = (vj - pbfact(tnom)) / fact1;
    let tvj = pbfact(t) + fact2 * pbo;
    let gmaold = (vj - pbo) / pbo;
    let cjunc = cjo / (1.0 + mj * (4e-4 * (tnom - REFTEMP) - gmaold));
    let gmanew = (tvj - pbo) / pbo;
    let tcjo = cjunc * (1.0 + mj * (4e-4 * (t - REFTEMP) - gmanew));
    let tbv = match params::num(mp, "bv") {
        None => None,
        Some(bv0) => {
            let bv = bv0 * (1.0 + g(&["tbv1"], 0.0) * dt + g(&["tbv2"], 0.0) * dt * dt);
            Some(bv * ns)
        }
    };
    let rst = rs * (1.0 + trs1 * dt + trs2 * dt * dt) * ns;
    // IBV default 1e-10 A (LTspice; was the SPICE3 1e-3), scaled by area,
    // not by temperature (probe ibv27/ibv100).
    let ibv = g(&["ibv"], 1e-10) * area;
    // IKF (alias IK): forward knee current, scaled by area (and m), not by temperature; 0 = none
    // (probes devprobe/d_ikf, d_ikf_temp). Negative or below IS(T)*area: not probed.
    // TIKF (probe decl1/d_tikf, max rel. 2e-9): IKF(T) = IKF*(1 + TIKF*(T - Tnom))
    // (was: declined `lt:model:D:param:tikf`). A factor <= 0 declines (not probed).
    let ikf = g(&["ikf", "ik"], 0.0) * area * (1.0 + g(&["tikf"], 0.0) * dt);
    // Isr (> 0: the recombination term [`Rec`]; default 0, then Nr is unused). With IKF the knee
    // applies to the IS term only, the recombination term is added after it (PSpice's law;
    // probes decl1/d_isr_ikf, d_isr_ikf_t75, d_isr_ikf_tran).
    let isr = g(&["isr"], 0.0);
    let nr = g(&["nr"], 2.0);
    if isr < 0.0 || !isr.is_finite() || (isr > 0.0 && (!(nr > 0.0) || !nr.is_finite())) {
        return Err(Decline::new(
            "lt:model:D:param:isr:value",
            Some(i),
            "diode ISR negative or non-finite, or NR not positive",
        ));
    }
    let vtr = nr * vt;
    let isrt = isr * fs_libm::exp((ratio - 1.0) * eg / vtr + xti / nr * fs_libm::log(ratio)) * area;
    if ikf < 0.0 || (ikf > 0.0 && ikf <= csat) || !ikf.is_finite() {
        return Err(Decline::new(
            "lt:model:D:param:ikf:value",
            Some(i),
            "diode IKF(T) negative, non-finite or not above IS",
        ));
    }
    let (ibvl, nbvl) = (g(&["ibvl"], 0.0), g(&["nbvl"], 1.0));
    if ibvl < 0.0 || !ibvl.is_finite() || (ibvl > 0.0 && (!(nbvl > 0.0) || !nbvl.is_finite())) {
        return Err(Decline::new(
            "lt:model:D:param:ibvl:value",
            Some(i),
            "diode IBVL negative or non-finite, or NBVL not positive",
        ));
    }
    let p = DiodeParams {
        csat,
        vte,
        vtb,
        vcrit: vcrit(vte, csat),
        tbv,
        ibv,
        gspr: if rst > 0.0 { area / rst } else { 0.0 },
        czero: tcjo * area / ns,
        vj: tvj * ns,
        mj,
        fc,
        tt,
        ikf,
        cap: JCap::new(area / gmin / ns, csat, vte, ibv, vtb),
        gs: 1.0 / ns,
        rec: Rec::new(isrt, vtr * ns, area / gmin / ns),
        bvl: Bvl::new(
            ibvl * area,
            nbvl * vt * ns,
            tbv.unwrap_or(0.0),
            area / gmin / ns,
        ),
    };
    if ![p.csat, p.vte, p.vcrit, p.gspr, p.czero, p.vj]
        .iter()
        .all(|v| v.is_finite())
        || p.csat <= 0.0
        || p.tbv.is_some_and(|b| !b.is_finite())
    {
        return Err(Decline::new(
            "lt:model:D:value",
            Some(i),
            "non-finite diode constants",
        ));
    }
    Ok(p)
}

// ------------------------------------------------------------------ lane kernel

crate::lane_table! {
    /// Per-instance diode constants and their per-chunk view ([`DiodeKL`]): the
    /// [`DiodeParams`] and [`ChargeConsts`] fields the evaluation reads (`bv` = 0 without BV).
    pub struct DiodeK / DiodeKL {
        csat, vte, vtb, vcrit, bv, ibv, czero, vj, mj, tt, ikf, gs,
        isr, vtr, vkr, ckr,
        ibvl, vtl, xkl, ckl, cl0,
        gmax, vkf, ckf, xkb, ckb,
        fcvj, vjcz, one_m, neg_m, czf1, czof2, f3, fv, mh, fv2,
    }
}

impl DiodeK {
    /// The constants of one diode.
    pub fn of(p: &DiodeParams, k: &ChargeConsts) -> Self {
        DiodeK {
            csat: p.csat,
            vte: p.vte,
            vtb: p.vtb,
            vcrit: p.vcrit,
            bv: p.tbv.unwrap_or(0.0),
            ibv: p.ibv,
            czero: p.czero,
            vj: p.vj,
            mj: p.mj,
            tt: p.tt,
            ikf: p.ikf,
            gs: p.gs,
            isr: p.rec.isr,
            vtr: p.rec.vtr,
            vkr: p.rec.vkr,
            ckr: p.rec.ckr,
            ibvl: p.bvl.ibvl,
            vtl: p.bvl.vtl,
            xkl: p.bvl.xkl,
            ckl: p.bvl.ckl,
            cl0: p.bvl.cl0,
            gmax: p.cap.gmax,
            vkf: p.cap.vkf,
            ckf: p.cap.ckf,
            xkb: p.cap.xkb,
            ckb: p.cap.ckb,
            fcvj: k.fcvj,
            vjcz: k.vjcz,
            one_m: k.one_m,
            neg_m: k.neg_m,
            czf1: k.czf1,
            czof2: k.czof2,
            f3: k.f3,
            fv: k.fv,
            mh: k.mh,
            fv2: k.fv2,
        }
    }
}

/// [`junction_with`] per lane; `bvm`: the lanes with BV (the breakdown term only if some lane
/// has one). Each capped region is computed only if some lane is in it.
#[inline(always)]
pub fn junction_l<L: Lanes>(
    r: &DiodeKL<L>,
    bvm: L::M,
    vd: L::F,
    e: L::F,
    ebx: L::F,
) -> (L::F, L::F) {
    let cd = r.csat() * (e - L::splat(1.0));
    let gd = r.csat() * e / r.vte();
    let fk = L::gt(vd, r.vkf());
    let (cd, gd) = lanes::region::<L, _>(
        fk,
        || {
            let cl = r.ckf() + r.gmax() * (vd - r.vkf());
            (L::sel(fk, cl, cd), L::sel(fk, r.gmax(), gd))
        },
        || (cd, gd),
    );
    // IKF lanes ([`knee`], same operation order)
    let km = L::gt(r.ikf(), L::splat(0.0));
    let (cd, gd) = lanes::region::<L, _>(
        km,
        || {
            let s = r.ikf() + cd;
            let k = L::sqrt(r.ikf() / s);
            let kc = cd * k;
            let kg = gd * (k * (r.ikf() + L::splat(0.5) * cd) / s);
            (L::sel(km, kc, cd), L::sel(km, kg, gd))
        },
        || (cd, gd),
    );
    // recombination lanes ([`Rec`], same operation order as [`junction_with`])
    let rm = L::gt(r.isr(), L::splat(0.0));
    let (cd, gd) = lanes::region::<L, _>(
        rm,
        || {
            let er = L::exp(vd / r.vtr());
            let rk = L::gt(vd, r.vkr());
            let fr = L::sel(
                rk,
                r.ckr() + r.gmax() * (vd - r.vkr()),
                r.isr() * (er - L::splat(1.0)),
            );
            let gr = L::sel(rk, r.gmax(), r.isr() * er / r.vtr());
            let u = L::splat(1.0) - vd / r.vj();
            let x = u * u + L::splat(0.005);
            let kg = L::exp(L::splat(0.5) * r.mj() * L::log(x));
            let dkg = -(kg * r.mj() * u) / (r.vj() * x);
            (
                L::sel(rm, cd + fr * kg, cd),
                L::sel(rm, gd + (gr * kg + fr * dkg), gd),
            )
        },
        || (cd, gd),
    );
    let (cd, gd) = lanes::region::<L, _>(
        bvm,
        || {
            let x = -(r.bv() + vd);
            let bk = L::mand(bvm, L::gt(x, r.xkb()));
            let eb = r.ibv() * ebx;
            let (cb, gb) = lanes::region::<L, _>(
                bk,
                || {
                    let cl = r.ckb() + r.gmax() * (x - r.xkb());
                    (L::sel(bk, cl, eb), L::sel(bk, r.gmax(), eb / r.vtb()))
                },
                || (eb, eb / r.vtb()),
            );
            (L::sel(bvm, cd - cb, cd), L::sel(bvm, gd + gb, gd))
        },
        || (cd, gd),
    );
    // low-level breakdown lanes ([`Bvl`], same operation order as [`junction_with`]; `bv` is 0
    // on lanes without BV)
    let lm = L::gt(r.ibvl(), L::splat(0.0));
    lanes::region::<L, _>(
        lm,
        || {
            let x = -(r.bv() + vd);
            let ex = L::exp(x / r.vtl());
            let lk = L::gt(x, r.xkl());
            let eb = r.ibvl() * ex;
            let cb = L::sel(lk, r.ckl() + r.gmax() * (x - r.xkl()), eb);
            let gb = L::sel(lk, r.gmax(), eb / r.vtl());
            (L::sel(lm, cd - (cb - r.cl0()), cd), L::sel(lm, gd + gb, gd))
        },
        || (cd, gd),
    )
}

/// [`charge_with`] per lane; `hasc`: the lanes with `czero != 0`; `sarg` as there (used only
/// below FC*VJ). Each depletion region is computed only if some lane is in it.
#[inline(always)]
pub fn charge_l<L: Lanes>(
    r: &DiodeKL<L>,
    hasc: L::M,
    vd: L::F,
    cd: L::F,
    gd: L::F,
    sarg: L::F,
) -> (L::F, L::F) {
    let one = L::splat(1.0);
    let (q0, c0) = (r.tt() * cd, r.tt() * gd);
    let below = L::lt(vd, r.fcvj());
    let bm = L::mand(hasc, below);
    let am = L::mand(hasc, L::mnot(below));
    let (q, c) = lanes::region::<L, _>(
        bm,
        || {
            let arg = one - vd / r.vj();
            let qb = q0 + r.vjcz() * (one - arg * sarg) / r.one_m();
            (L::sel(bm, qb, q0), L::sel(bm, c0 + r.czero() * sarg, c0))
        },
        || (q0, c0),
    );
    lanes::region::<L, _>(
        am,
        || {
            let qa = q0
                + (r.czf1() + r.czof2() * (r.f3() * (vd - r.fv()) + r.mh() * (vd * vd - r.fv2())));
            let ca = c0 + r.czof2() * (r.f3() + r.mj() * vd / r.vj());
            (L::sel(am, qa, q), L::sel(am, ca, c))
        },
        || (q, c),
    )
}

/// `exp(-m*log(1 - vd/vj))` for the lanes below FC*VJ with a depletion capacitance (`below`),
/// 0 elsewhere (computed only if some lane is below).
#[inline(always)]
pub fn sarg_l<L: Lanes>(r: &DiodeKL<L>, below: L::M, vd: L::F) -> L::F {
    let one = L::splat(1.0);
    lanes::region::<L, _>(
        below,
        || {
            let a = L::sel(below, one - vd / r.vj(), one);
            L::sel0(below, L::exp(r.neg_m() * L::log(a)))
        },
        || L::splat(0.0),
    )
}

pub struct Diode;

const S_VD: u32 = 0;
const S_CD: u32 = 1;
const S_GD: u32 = 2;
const S_Q: u32 = 3;
const S_IQ: u32 = 4;

/// One diode as the kernel reads it: constants, unknowns, state base, decision, ITER cells
/// ((a',a') (a',k) (k,a') (k,k), rhs a', rhs k) and flags.
struct DLane {
    k: DiodeK,
    ap: u32,
    kn: u32,
    st: u32,
    dec: DecisionId,
    cells: [CellId; 6],
    has_q: bool,
    has_bv: bool,
    /// `has_q` and a depletion capacitance (`czero != 0`): the lanes that need the below-FC
    /// power.
    dep: bool,
}

/// Per-position scratch of one evaluation (sized n + MAX_N at S1).
struct Scratch {
    vd: Vec<f64>,
    lim: Vec<bool>,
    cf: Vec<bool>,
    eb: Vec<f64>,
    sarg: Vec<f64>,
    /// The junction capacitance per position (transient with device bypass on only).
    cap: Vec<f64>,
    /// A bucket (positions) and its argument / result columns.
    sub: Vec<u32>,
    sa: Vec<f64>,
    sb: Vec<f64>,
}

impl Scratch {
    fn new(n: usize) -> Scratch {
        let m = n + lanes::MAX_N;
        Scratch {
            vd: vec![0.0; m],
            lim: vec![false; m],
            cf: vec![false; m],
            eb: vec![0.0; m],
            sarg: vec![0.0; m],
            cap: vec![0.0; m],
            sub: vec![0; m],
            sa: vec![0.0; m],
            sb: vec![0.0; m],
        }
    }
}

/// Device bypass: SPICE3's dioload bypass with the voltage test
/// scaled by `kappa`, on records of the last transient evaluation of each lane under one step
/// key (`post` holds its states, `cap` its junction capacitance).
struct DByp {
    /// `RunCx::bypass_diode` (0 = off).
    kappa: f64,
    /// Instances of the grouping-time group (`PlanCx::group_insts`): the size rule
    /// `BYPASS_MIN_LANES` uses it, so MT-1 chunking does not change results.
    group_n: usize,
    vntol: f64,
    /// The step key of the records, without the init mode (records serve every mode of a step).
    key: [u64; 9],
    have: Vec<bool>,
    cap: Vec<f64>,
    /// Lane loads bypassed; lane evaluations while bypass was on (diagnostics).
    n_byp: u64,
    n_eval: u64,
}

/// The group: the lanes, cold per-lane data, the exact-skip records, the per-lane flags a
/// skipped lane reuses, the active list and the scratch (sized at S1; the time loop never
/// allocates).
struct DiodeGroup {
    /// `(evaluated, total)` lanes of the last load (diagnostic, `Group::eval_lanes`).
    evald: (u32, u32),
    lanes: Vec<DLane>,
    inst: Vec<InstId>,
    p: Vec<DiodeParams>,
    kq: Vec<ChargeConsts>,
    /// (a,a) (a,a') (a',a) (a',a') CONST rs cells per lane.
    rs_cells: Vec<[CellId; 4]>,
    /// Skip inputs of the last evaluation: bits of x[a'], x[k] and of every state0 value the
    /// evaluation reads (vd for limiting, cd and gd for the CONVFAIL residual: with only vd, a
    /// lane whose voltage is a fixed point but whose state0 current changed, e.g. at the start
    /// of a step where cd still holds the previous step's charge current, would reuse a stale
    /// CONVFAIL flag; found by check mode under FSSPEC-2 on gen_100646).
    skip: Skip<5>,
    /// The states `[vd, cd, gd, q, iq]` the last evaluation of each lane wrote: a hit writes
    /// them again (the core rewrites state0 between loads, S0 := S1 at every attempt, so a
    /// retried attempt at the same step key finds the recorded inputs but not the outputs;
    /// T0/T1 mismatch on gen_3000144).
    post: Vec<[f64; 5]>,
    noncon: Vec<bool>,
    convfail: Vec<bool>,
    act: Vec<u32>,
    sc: Scratch,
    /// Noise constants per lane: thermal PSD of Rs `4kT*gspr`, KF, AF, m;
    /// the anode unknown.
    /// Per lane: `[4kT*gspr, KF, AF, m, 2*csat, noise temperature]`, the anode, and whether
    /// the instance has noise sources (false: `noiseless` model flag, probe nz_dnl).
    noise: Vec<([f64; 6], UnknownId, bool)>,
    phase: Phase,
    key: [u64; 9],
    key_valid: bool,
    gmin: f64,
    reltol: f64,
    abstol: f64,
    /// Volt-form tolerance `vntol` with `RunCx::conv_volt`, else -1 (off).
    vtol: f64,
    byp: DByp,
}

/// [`limit`] on a lane's constants (the same operations).
#[inline]
fn limit_k(l: &DLane, vd: f64, vold: f64) -> (f64, bool) {
    let k = &l.k;
    if l.has_bv {
        let bv = k.bv;
        let lim = -bv + 10.0 * k.vte;
        if vd < if 0.0 < lim { 0.0 } else { lim } {
            let (t, li) = pnjlim(-(vd + bv), -(vold + bv), k.vtb, k.vcrit);
            return (-(t + bv), li);
        }
    }
    pnjlim(vd, vold, k.vte, k.vcrit)
}

/// The junction voltage of this iteration and whether limiting fired (mode rules, module docs).
#[inline]
fn limited_vd(l: &DLane, cx: &IterCx, raw: f64, vold: f64, st: &States, s: usize) -> (f64, bool) {
    match cx.mode.init {
        Init::Jct => (l.k.vcrit, false),
        Init::Pred => {
            let xf = cx.step.h / cx.step.delta_old[1];
            let v1 = st.hist[0][s + S_VD as usize];
            let v2 = st.hist[1][s + S_VD as usize];
            let pred = (1.0 + xf) * v1 - xf * v2;
            limit_k(l, pred, v1)
        }
        // the first iteration of a step limits against the accepted point (state0 is the
        // rotated-in oldest vector there; module docs, t0fix1)
        Init::Tran => limit_k(l, raw, st.hist[0][s + S_VD as usize]),
        _ => limit_k(l, raw, vold),
    }
}

/// CONVFAIL (FLOAT only): the previous load's linearization `(vold, cd0, gd0)` against this
/// load's current `cd` at `vd` (module docs); `tol`: (reltol, abstol, vntol of the volt form or
/// -1); `gd` this load's conductance (volt form only).
#[inline]
#[allow(clippy::too_many_arguments)]
fn conv_test(
    tol: (f64, f64, f64),
    vd: f64,
    vold: f64,
    cd0: f64,
    gd0: f64,
    cd: f64,
    gd: f64,
) -> bool {
    let cdhat = cd0 + gd0 * (vd - vold);
    let t = tol.0 * fs_spec::fmax(cdhat.abs(), cd.abs()) + tol.1;
    let r = (cdhat - cd).abs();
    if r <= t {
        return false;
    }
    !(tol.2 >= 0.0 && r <= (tol.0 * fs_spec::fmax(vd.abs(), vold.abs()) + tol.2) * gd.abs())
}

/// SPICE3's diode bypass test (dioload.c) on lane `l`'s record `rec` = `[vd, cd, gd, ..]` at
/// the raw junction voltage `vd`, the voltage test scaled by `kappa`: `|vd - vd_rec|` within
/// `kappa*(reltol*max(|vd|, |vd_rec|) + vntol)` and within the limiting thresholds (`vte`, and
/// `vtb` with breakdown: no limiting can fire), and the linear current change
/// `|gd_rec*(vd - vd_rec)|` within `reltol*max(|cdhat|, |cd_rec|) + abstol`.
#[inline]
fn bypass_ok(l: &DLane, b: &DByp, rt: f64, at: f64, vd: f64, rec: &[f64; 5]) -> bool {
    let (v0, c0, g0) = (rec[S_VD as usize], rec[S_CD as usize], rec[S_GD as usize]);
    let dv = vd - v0;
    let d = dv.abs();
    let vlim = if l.has_bv {
        fs_spec::fmin(l.k.vte, l.k.vtb)
    } else {
        l.k.vte
    };
    let tol = b.kappa * (rt * fs_spec::fmax(vd.abs(), v0.abs()) + b.vntol);
    if !(d <= tol && d <= vlim) {
        return false;
    }
    let cdhat = c0 + g0 * dv;
    (cdhat - c0).abs() <= rt * fs_spec::fmax(cdhat.abs(), c0.abs()) + at
}

impl DiodeGroup {
    /// Everything outside the lane inputs the evaluation depends on. The mode is part of it:
    /// a PRED/TRAN/JCT evaluation takes vd from the history or vcrit, not from x, so its
    /// recorded inputs do not describe it and a FLOAT iteration must not reuse it (T0/T1
    /// mismatch on generated circuits otherwise, `xtask e2e`).
    fn step_key(cx: &IterCx, gmin: f64) -> [u64; 9] {
        let s = cx.step;
        [
            s.t.to_bits(),
            s.h.to_bits(),
            s.ag[0].to_bits(),
            s.ag[1].to_bits(),
            s.ag[2].to_bits(),
            gmin.to_bits(),
            s.src_fact.to_bits(),
            s.order as u64,
            (cx.mode.init == Init::Float) as u64,
        ]
    }

    /// The evaluation with chunk width `L` and bucket width `V` (T0: both [`S1`], without
    /// skipping; T1: `L` = [`S1`], `V` = [`Wide`]; every width gives the same bits):
    /// 1. exact-skip test, compacting the changed lanes into the active list (a hit writes
    ///    nothing: its cells, decisions and states still hold the values of its last
    ///    evaluation, which are the values this one would produce);
    /// 2. limiting and the convergence test per active lane (scalar), into per-position scratch;
    /// 3. the breakdown exponential and the below-FC depletion power over buckets of the
    ///    positions that need them, in whole vectors;
    /// 4. per chunk: junction, charge, integration and stamps as vectors, then the chunk's lanes
    ///    committed in lane order (states, finiteness test, cells, decisions).
    #[allow(clippy::too_many_arguments)]
    fn eval<L: Lanes, V: Lanes>(
        &mut self,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
        skip_ok: bool,
        byp: (bool, bool),
    ) -> Result<IterStatus, EvalError> {
        // device bypass: (records kept, bypass allowed in this load)
        let (rec, byp_on) = byp;
        // (1) skip test
        let float = cx.mode.init == Init::Float;
        // the states an evaluation writes (vd, cd, gd; q when charged; iq in the transient):
        // a hit writes exactly these, from its record
        let nw = |l: &DLane| match (l.has_q, self.phase) {
            (true, Phase::Tran) => 5,
            (true, Phase::DcOp) | (false, _) => 3,
            (true, _) => 4,
        };
        let mut na = 0;
        for (i, l) in self.lanes.iter().enumerate() {
            let s = l.st as usize;
            let s0 = &st.s0[s..s + 3];
            let inp = [
                x[l.ap as usize].to_bits(),
                x[l.kn as usize].to_bits(),
                s0[S_VD as usize].to_bits(),
                s0[S_CD as usize].to_bits(),
                s0[S_GD as usize].to_bits(),
            ];
            // only a FLOAT evaluation may be reused (the PRED path limits the predictor;
            // same pattern as MOS1); branch-free compaction of the misses
            let mut hit = self.skip.test(i, inp, skip_ok, float);
            if hit {
                let n = nw(l);
                st.s0[s..s + n].copy_from_slice(&self.post[i][..n]);
            } else if byp_on && self.byp.have[i] {
                let vd = x[l.ap as usize] - x[l.kn as usize];
                let r = &self.post[i];
                if bypass_ok(l, &self.byp, self.reltol, self.abstol, vd, r) {
                    // the record's states (charge first-order exact at vd, as the BJT's), cells
                    // and decisions; no NONCON or CONVFAIL; the exact-skip record is not this
                    // load's (its states differ from `post`)
                    self.skip.forget(i);
                    let n = nw(l);
                    st.s0[s..s + n].copy_from_slice(&r[..n]);
                    let dq = self.byp.cap[i] * (vd - r[S_VD as usize]);
                    if n == 5 && dq != 0.0 {
                        st.s0[s + S_Q as usize] = r[S_Q as usize] + dq;
                        st.s0[s + S_IQ as usize] = r[S_IQ as usize] + cx.step.ag[0] * dq;
                    }
                    let (v0, gd) = (r[S_VD as usize], r[S_GD as usize]);
                    let cdeq = r[S_CD as usize] - gd * v0;
                    for (c, v) in l.cells.iter().zip(&[gd, -gd, -gd, gd, -cdeq, cdeq]) {
                        out[*c as usize] = *v;
                    }
                    let d = l.dec as usize;
                    dec.bits[d] = v0 > l.k.vcrit;
                    dec.cross[d] = v0 - l.k.vcrit;
                    self.noncon[i] = false;
                    self.convfail[i] = false;
                    self.byp.n_byp += 1;
                    hit = true;
                }
            }
            self.act[na] = i as u32;
            na += usize::from(!hit);
        }
        self.evald = (na as u32, self.lanes.len() as u32);
        if na > 0 {
            self.active::<L, V>(na, cx, x, st, out, dec, rec)?;
            for (j, &i) in self.act[..na].iter().enumerate() {
                let s = self.lanes[i as usize].st as usize;
                self.post[i as usize].copy_from_slice(&st.s0[s..s + 5]);
                if rec {
                    self.byp.have[i as usize] = true;
                    self.byp.cap[i as usize] = self.sc.cap[j];
                }
            }
            if rec {
                self.byp.n_eval += na as u64;
            }
        }
        let mut status = IterStatus::default();
        for (&nc, &cf) in self.noncon.iter().zip(&self.convfail) {
            status.noncon += nc as u32;
            status.convfail += cf as u32;
        }
        Ok(status)
    }

    /// Steps 2-4 of [`DiodeGroup::eval`] over the `na > 0` active lanes.
    #[allow(clippy::too_many_arguments)]
    fn active<L: Lanes, V: Lanes>(
        &mut self,
        na: usize,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
        rec_cap: bool,
    ) -> Result<(), EvalError> {
        let charged = self.phase != Phase::DcOp;
        let tran = self.phase == Phase::Tran;
        let sc = &mut self.sc;
        let ls = &self.lanes;
        let act = &self.act[..na];
        // (2) limiting (the convergence test needs this load's current: in the commit, step 4)
        let pos = (sc.vd[..na].iter_mut())
            .zip(&mut sc.lim[..na])
            .zip(&mut sc.eb[..na])
            .zip(&mut sc.sarg[..na]);
        for (&i, (((vdj, limj), ebj), sargj)) in act.iter().zip(pos) {
            let l = &ls[i as usize];
            let s = l.st as usize;
            let raw = x[l.ap as usize] - x[l.kn as usize];
            let vold = st.s0[s + S_VD as usize];
            let (vd, lim) = limited_vd(l, cx, raw, vold, st, s);
            *vdj = vd;
            *limj = lim;
            *ebj = 0.0;
            *sargj = 0.0;
        }
        lanes::pad(&mut sc.vd, na);
        // (3) breakdown exponential and depletion power over buckets
        let nb = lanes::bucket(na, |j| ls[act[j] as usize].has_bv, &mut sc.sub);
        if nb > 0 {
            for t in 0..nb {
                let j = sc.sub[t] as usize;
                let k = &ls[act[j] as usize].k;
                sc.sa[t] = -(k.bv + sc.vd[j]) / k.vtb;
            }
            lanes::pad(&mut sc.sa, nb);
            lanes::map::<V>(nb, &mut sc.sb, &sc.sa, V::exp);
            for t in 0..nb {
                sc.eb[sc.sub[t] as usize] = sc.sb[t];
            }
        }
        if charged {
            let vd = &sc.vd;
            let nq = lanes::bucket(
                na,
                |j| {
                    let l = &ls[act[j] as usize];
                    l.dep & (vd[j] < l.k.fcvj)
                },
                &mut sc.sub,
            );
            if nq > 0 {
                for t in 0..nq {
                    let j = sc.sub[t] as usize;
                    sc.sa[t] = 1.0 - sc.vd[j] / ls[act[j] as usize].k.vj;
                }
                lanes::pad(&mut sc.sa, nq);
                lanes::map::<V>(nq, &mut sc.sb, &sc.sa, V::log);
                for t in 0..nq {
                    let k = &ls[act[sc.sub[t] as usize] as usize].k;
                    sc.sa[t] = k.neg_m * sc.sb[t];
                }
                lanes::pad(&mut sc.sa, nq);
                lanes::map::<V>(nq, &mut sc.sb, &sc.sa, V::exp);
                for t in 0..nq {
                    sc.sarg[sc.sub[t] as usize] = sc.sb[t];
                }
            }
        }
        lanes::pad(&mut sc.eb, na);
        lanes::pad(&mut sc.sarg, na);
        // (4) vector math and commit, per chunk
        let gmin = self.gmin;
        let conv = (cx.mode.init == Init::Float).then_some((self.reltol, self.abstol, self.vtol));
        for ch in lanes::chunks::<L>(act) {
            let r = chunk::<L>(
                ls, sc, &ch, cx, st, out, dec, charged, tran, gmin, conv, rec_cap,
            );
            if let Err(i) = r {
                // the lanes after the failing one were not evaluated: never reuse their records
                self.key_valid = false;
                return Err(EvalError {
                    inst: self.inst[i],
                    what: "diode stamp not finite",
                });
            }
            for k in 0..ch.n {
                let (i, j) = (ch.idx[k], ch.j0 + k);
                self.noncon[i] = sc.lim[j];
                self.convfail[i] = sc.cf[j];
            }
        }
        Ok(())
    }
}

/// Vector math of one chunk and the commit of its lanes in lane order, with each lane's
/// CONVFAIL (`conv`: (reltol, abstol) in FLOAT, else none) against the state0 values before the
/// commit; `Err(lane)` for the first lane whose stamp is not finite (its states are written,
/// its cells are not, the later lanes are not committed: as the width-1 path does).
#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn chunk<L: Lanes>(
    ls: &[DLane],
    sc: &mut Scratch,
    ch: &Chunk,
    cx: &IterCx,
    st: &mut States,
    out: &mut [f64],
    dec: &mut Decisions,
    charged: bool,
    tran: bool,
    gmin: f64,
    conv: Option<(f64, f64, f64)>,
    rec_cap: bool,
) -> Result<(), usize> {
    let l = ch.refs::<L, _, _>(ls, |l| l);
    let r = DiodeKL::<L>::of(ch.refs::<L, _, _>(ls, |l| &l.k));
    let vd = ch.at::<L>(&sc.vd);
    let bvm = L::mfrom_fn(|k| l[k].has_bv);
    let e = L::exp(vd / r.vte());
    let (cdj, gdj) = junction_l(&r, bvm, vd, e, ch.at::<L>(&sc.eb));
    let gmin = L::splat(gmin) * r.gs();
    let mut cd = cdj + gmin * vd;
    let mut gd = gdj + gmin;
    let qm = L::mfrom_fn(|k| l[k].has_q);
    let (mut q, mut iq) = (L::splat(0.0), L::splat(0.0));
    // rounding of the charge current, for CONVFAIL
    let mut qn = L::splat(0.0);
    if charged && L::any(qm) {
        let hasc = L::mnot(L::eq(r.czero(), L::splat(0.0)));
        let (qv, cap) = charge_l(&r, hasc, vd, cdj, gdj, ch.at::<L>(&sc.sarg));
        q = qv;
        if tran {
            let hq = |h: &[f64]| L::from_fn(|k| h[(l[k].st + S_Q) as usize]);
            let hi0 = L::from_fn(|k| st.hist[0][(l[k].st + S_IQ) as usize]);
            let hist = [hq(st.hist[0]), hq(st.hist[1]), hq(st.hist[2])];
            if rec_cap {
                let c = L::arr(cap);
                sc.cap[ch.j0..ch.j0 + ch.n].copy_from_slice(&c[..ch.n]);
            }
            let (geq, i0) = lanes::integrate::<L>(cx.step, q, hist, hi0, cap);
            iq = i0;
            qn = L::sel(qm, lanes::charge_noise::<L>(cx.step, q, geq), qn);
            gd = L::sel(qm, gd + geq, gd);
            cd = L::sel(qm, cd + i0, cd);
        }
    }
    let cdeq = cd - gd * vd;
    let cross = L::arr(vd - r.vcrit());
    let bit = L::marr(L::gt(vd, r.vcrit()));
    let (vd, cd, gd, cdeq, q, iq, qn) = (
        L::arr(vd),
        L::arr(cd),
        L::arr(gd),
        L::arr(cdeq),
        L::arr(q),
        L::arr(iq),
        L::arr(qn),
    );
    for k in 0..ch.n {
        let lk = l[k];
        let s = lk.st as usize;
        // the lane's five states (allocated for every lane, `plan`): one bounds check
        let s0 = &mut st.s0[s..s + 5];
        if lk.has_q && charged {
            s0[S_Q as usize] = q[k];
            if tran {
                s0[S_IQ as usize] = iq[k];
            }
        }
        let gdk = gd[k];
        sc.cf[ch.j0 + k] = conv.is_some_and(|t| {
            let (vold, cd0, gd0) = (s0[S_VD as usize], s0[S_CD as usize], s0[S_GD as usize]);
            conv_test((t.0, t.1 + qn[k], t.2), vd[k], vold, cd0, gd0, cd[k], gdk)
        });
        s0[S_VD as usize] = vd[k];
        s0[S_CD as usize] = cd[k];
        s0[S_GD as usize] = gdk;
        let cdeqk = cdeq[k];
        let stamp = [gdk, -gdk, -gdk, gdk, -cdeqk, cdeqk];
        // the stamp is finite iff gd and cdeq are (negation keeps finiteness); no branch
        // per value
        if !(gdk.is_finite() & cdeqk.is_finite()) {
            return Err(ch.idx[k]);
        }
        for (c, v) in lk.cells.iter().zip(&stamp) {
            out[*c as usize] = *v;
        }
        let d = lk.dec as usize;
        dec.bits[d] = bit[k];
        dec.cross[d] = cross[k];
    }
    Ok(())
}

impl Group for DiodeGroup {
    /// The evaluation records are no memory: they only spare work.
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::States
    }
    fn eval_lanes(&self) -> Option<(u32, u32)> {
        Some(self.evald)
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.phase = cx.phase;
        self.gmin = cx.run.gmin;
        self.reltol = cx.run.reltol;
        self.abstol = cx.run.abstol;
        self.vtol = if cx.run.conv_volt { cx.run.vntol } else { -1.0 };
        self.key_valid = false;
        self.byp.kappa = cx.run.bypass_diode;
        self.byp.vntol = cx.run.vntol;
        self.byp.have.fill(false);
    }
    /// G6 Def Con heightened gmin (LTspice probe
    /// tests/decks/g6/defcon_gmin_dev.net): the gmin stamped across the junction only; the
    /// `area/gmin` limits (JCap, Rec) keep the run's gmin (resolved at build).
    /// `|vd|` across the junction gmin stamp, scaled by its multiple `gs`.
    fn defcon_gmin_vmax(&self, x: &[f64]) -> Option<f64> {
        let m = self.lanes.iter().zip(&self.p).fold(0.0f64, |m, (l, p)| {
            fs_spec::fmax(m, (x[l.ap as usize] - x[l.kn as usize]).abs() * p.gs)
        });
        Some(m)
    }
    fn defcon_gmin(&mut self, gmin: f64) {
        if gmin.to_bits() != self.gmin.to_bits() {
            self.gmin = gmin;
            self.key_valid = false;
            self.byp.have.fill(false);
        }
    }

    fn eval_const(&self, out: &mut [f64]) {
        for (p, c) in self.p.iter().zip(&self.rs_cells) {
            let g = p.gspr;
            out[c[0] as usize] = g;
            out[c[1] as usize] = -g;
            out[c[2] as usize] = -g;
            out[c[3] as usize] = g;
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
        // device bypass (both tiers alike, so T0 == T1): records under the step key without
        // the init mode; bypass in FLOAT loads outside S1's lin_check
        let rec = self.byp.kappa > 0.0
            && self.phase == Phase::Tran
            && self.byp.group_n >= fs_spec::guards::BYPASS_MIN_LANES;
        if rec {
            let mut bk = Self::step_key(cx, self.gmin);
            bk[8] = 0;
            if bk != self.byp.key {
                self.byp.key = bk;
                self.byp.have.fill(false);
            }
        }
        let byp = (rec, rec && cx.mode.init == Init::Float && !cx.lin_check);
        if tier == Tier::Ref {
            // T0: the same kernel at width 1, never skips; T1 must not reuse records across a
            // T0 evaluation
            self.key_valid = false;
            return self.eval::<S1, S1>(cx, x, st, out, dec, false, byp);
        }
        let key = Self::step_key(cx, self.gmin);
        let skip_ok = cx.mode.init == Init::Float && self.key_valid && self.key == key;
        self.key = key;
        self.key_valid = true;
        // chunk math at width 1, the bucketed exponentials at the wide width: the diode's
        // per-lane math is too short for the lane transposition to pay (dev_bench: 2-lane
        // chunks 110-135 cycles per evaluation, 1-lane 93-118; README "Lane framework")
        self.eval::<S1, Wide>(cx, x, st, out, dec, skip_ok, byp)
    }

    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        let b = &self.byp;
        if let Some(&inst) = self.inst.first().filter(|_| b.n_byp + b.n_eval > 0) {
            for (key, count, message) in [
                ("fs:bypass:D:bypassed", b.n_byp, "lane loads bypassed"),
                (
                    "fs:bypass:D:evaluated",
                    b.n_eval,
                    "lane evaluations while bypass was on",
                ),
            ] {
                sink(&Diagnostic {
                    inst,
                    key,
                    count,
                    message,
                });
            }
        }
    }

    /// FSSPEC-2 S1 inside the load: CONVFAIL is the residual of the previous load's
    /// linearization of the total current (junction + charge) at this load's voltage, and
    /// limiting is NONCON, so a load at x1 tests exactly [`Group::consistency`]'s rule.
    fn lin_check(&self) -> bool {
        true
    }

    fn convfail_insts(&self, sink: &mut dyn FnMut(InstId)) {
        for (&inst, &cf) in self.inst.iter().zip(&self.convfail) {
            if cf {
                sink(inst);
            }
        }
    }

    fn consistency(&mut self, cx: &IterCx, x: &[f64], st: &mut States) -> Option<bool> {
        for (i, l) in self.lanes.iter().enumerate() {
            let (p, kq) = (&self.p[i], &self.kq[i]);
            let s = l.st as usize;
            let vd0 = st.s0[s + S_VD as usize];
            let vd1 = x[l.ap as usize] - x[l.kn as usize];
            let (c0, g0) = junction(p, vd0);
            let (c1, _) = junction(p, vd1);
            let del = vd1 - vd0;
            let gmin = self.gmin * p.gs;
            let (mut f0, mut f1) = (c0 + gmin * vd0, c1 + gmin * vd1);
            let mut r = f1 - (f0 + (g0 + gmin) * del);
            if l.has_q && self.phase == Phase::Tran {
                let ag0 = cx.step.ag[0];
                let (q0, cap0) = charge_c(p, kq, vd0, c0, g0);
                let (q1, _) = charge_c(p, kq, vd1, c1, 0.0);
                r += ag0 * (q1 - q0 - cap0 * del);
                // the tolerance is relative to the device current incl. the charge current
                // (as CONVFAIL's `cd`): the load's, and affinely continued to x
                let iq0 = st.s0[s + S_IQ as usize];
                f0 += iq0;
                f1 += iq0 + ag0 * (q1 - q0);
            }
            let tol = cx.step.run.reltol * fs_spec::fmax(f1.abs(), f0.abs()) + cx.step.run.abstol;
            if !(r.abs() <= tol) {
                return Some(false);
            }
        }
        Some(true)
    }

    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for &i in &self.inst {
            sink(i, "I");
        }
    }

    /// Small signal: `G` is the DC load at the OP (junction conductance incl.
    /// gmin, Rs); `C = dQ/dv` at the OP junction voltage of that load: the depletion
    /// capacitance plus `TT*gd` (gd without gmin), the transient's charge model (probe
    /// `tests/decks/ac/ac_diode`).
    fn ac_support(&self) -> crate::api::AcSupport {
        crate::api::AcSupport::Static
    }
    fn ac_load(
        &mut self,
        _cx: &crate::api::AcCx,
        _x: &[f64],
        st: &mut States,
        ac: &mut crate::api::AcStamp,
    ) -> Result<(), EvalError> {
        let c = ac.c(Class::Iter);
        for (i, l) in self.lanes.iter().enumerate() {
            if !l.has_q {
                continue;
            }
            let vd = st.s0[(l.st + S_VD) as usize];
            let (cdj, gdj) = junction(&self.p[i], vd);
            let (_, cap) = charge_c(&self.p[i], &self.kq[i], vd, cdj, gdj);
            if !cap.is_finite() {
                return Err(EvalError {
                    inst: self.inst[i],
                    what: "diode AC capacitance not finite",
                });
            }
            for (cell, v) in l.cells[..4].iter().zip([cap, -cap, -cap, cap]) {
                c[*cell as usize] = v;
            }
        }
        Ok(())
    }

    /// Noise (LTspice probes tests/decks/noise/nz_d, nz_dti, nz_drev,
    /// nz_subflat): per diode `rs` = thermal `4kT*gspr` across the series resistance (a, a'),
    /// `sid` = shot `2q*I'` plus the thermal noise `4kT*gmin` of the junction's gmin, and `fid`
    /// = flicker `m*KF*(I'/m)^AF/f` (area does not enter) across the junction (a', k), with
    /// `I' = |I + 2*Is*area*m|`, `I` the OP current incl. gmin (state `cd`, as `I(D)`): LTspice's
    /// junction noise current, `2*Is` above the current (zero bias: `4kT*gd`).
    /// Not for an instance `n=` (series stack): its noise is not probed.
    fn noise_support(&self) -> bool {
        self.p.iter().all(|p| p.gs == 1.0)
    }
    /// A `noiseless` diode has no columns and adds nothing (LTspice probe nz_dnl).
    fn noise_names(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for (&i, _) in self.inst.iter().zip(&self.noise).filter(|(_, n)| n.2) {
            sink(i, "rs");
            sink(i, "sid");
            sink(i, "fid");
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
        for (j, (l, &([th, kf, af, m, csat2, t], a, _))) in self
            .lanes
            .iter()
            .zip(&self.noise)
            .filter(|(_, n)| n.2)
            .enumerate()
        {
            let k = 3 * j as u32;
            if l.ap != a {
                sink(k, a, l.ap, Psd::White(th));
            }
            // LTspice's junction noise current |I + 2*Is| (I with gmin*v; nz_drev, nz_subflat)
            let id = (st.s0[(l.st + S_CD) as usize] + csat2).abs();
            sink(k + 1, l.ap, l.kn, Psd::White(shot(id)));
            sink(k + 1, l.ap, l.kn, Psd::White(thermal(t, self.gmin)));
            if kf != 0.0 {
                sink(
                    k + 2,
                    l.ap,
                    l.kn,
                    Psd::OverF(m * kf * fs_libm::pow(id / m, af)),
                );
            }
        }
    }

    /// Flicker noise follows the junction current of [`Self::ac_noise`].
    fn noise_moving(
        &mut self,
        cx: &crate::api::AcCx,
        x: &[f64],
        st: &States,
        sink: &mut dyn FnMut(crate::api::noise::Moving),
    ) {
        let sign: Vec<f64> = (self.lanes.iter().zip(&self.noise))
            .filter(|(_, n)| n.2)
            .map(|(l, n)| 1f64.copysign(st.s0[(l.st + S_CD) as usize] + n.0[4]))
            .collect();
        self.ac_noise(cx, x, st, &mut |k, a, b, psd| {
            let mut m = crate::api::noise::Moving::new(k, a, b, psd);
            m.sign = Some(sign[k as usize / 3]);
            sink(m);
        });
    }

    /// Anode to cathode (LTspice's `I(D)`; devprobe d_tran): the junction current incl. gmin
    /// and, in the transient, the charge current of the last load. A `.op`/`.dc` point (phase
    /// DCOP) reports the junction current at the returned solution `x` instead
    /// (LTspice 17.2.4's `.op` device currents are exact at the final point, probe
    /// d1_0.8 8e-15 relative; its transient rows, also the t = 0 row, keep the last load's):
    /// re-evaluated without limiting where the last load was not at `x`; no state is written.
    fn currents(&self, x: &[f64], st: &States, out: &mut [f64]) {
        let dcop = self.phase == Phase::DcOp;
        for (i, (o, l)) in out.iter_mut().zip(&self.lanes).enumerate() {
            let s = l.st as usize;
            let vd = x[l.ap as usize] - x[l.kn as usize];
            *o = if dcop && vd != st.s0[s + S_VD as usize] {
                let p = &self.p[i];
                junction(p, vd).0 + self.gmin * p.gs * vd
            } else {
                st.s0[s + S_CD as usize]
            };
        }
    }
}

impl DeviceKind for Diode {
    fn key(&self) -> &'static str {
        "lt:model:D"
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Diode
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let run = *cx.run();
        let n = insts.len();
        let mut g = DiodeGroup {
            evald: (0, 0),
            lanes: Vec::with_capacity(n),
            inst: Vec::with_capacity(n),
            p: Vec::with_capacity(n),
            kq: Vec::with_capacity(n),
            rs_cells: Vec::with_capacity(n),
            skip: Skip::new(n),
            post: vec![[0.0; 5]; n],
            noncon: vec![false; n],
            convfail: vec![false; n],
            act: vec![0; n],
            sc: Scratch::new(n),
            noise: Vec::with_capacity(n),
            phase: Phase::Tran,
            key: [0; 9],
            key_valid: false,
            gmin: run.gmin,
            reltol: run.reltol,
            abstol: run.abstol,
            vtol: if run.conv_volt { run.vntol } else { -1.0 },
            byp: DByp {
                kappa: run.bypass_diode,
                group_n: cx.group_insts().unwrap_or(n),
                vntol: run.vntol,
                key: [0; 9],
                have: vec![false; n],
                cap: vec![0.0; n],
                n_byp: 0,
                n_eval: 0,
            },
        };
        for &i in insts {
            let p = resolve(cx.circuit(), i, run.temp, run.tnom, run.gmin)?;
            let inst = cx.circuit().instances[i as usize].clone();
            // (the search for the temperature of a heated part may pass such a one: heat.rs looks
            // at what it found)
            let t = inst.temp.unwrap_or(run.temp);
            if let Some(why) = floods(cx.circuit(), i, t, run.tnom).filter(|_| !cx.heated()) {
                return Err(Decline::new("lt:model:D:value", Some(i), why));
            }
            {
                let mp = params::model_params(cx.circuit(), &inst);
                g.noise.push((
                    [
                        crate::api::noise::thermal(t, p.gspr),
                        params::num(mp, "kf").unwrap_or(0.0),
                        params::num(mp, "af").unwrap_or(1.0),
                        inst.m,
                        2.0 * p.csat,
                        t,
                    ],
                    inst.terminals[0],
                    params::get(mp, "noiseless").is_none(),
                ));
            }
            let (a, k) = (inst.terminals[0], inst.terminals[1]);
            let ap = if p.gspr > 0.0 {
                cx.internal(i, "a'", UnknownKind::Internal)
            } else {
                a
            };
            let rs_cells = if p.gspr > 0.0 {
                [
                    cx.matrix(i, a, a, Class::Const),
                    cx.matrix(i, a, ap, Class::Const),
                    cx.matrix(i, ap, a, Class::Const),
                    cx.matrix(i, ap, ap, Class::Const),
                ]
            } else {
                [crate::api::DISCARD; 4]
            };
            let cells = [
                cx.matrix(i, ap, ap, Class::Iter),
                cx.matrix(i, ap, k, Class::Iter),
                cx.matrix(i, k, ap, Class::Iter),
                cx.matrix(i, k, k, Class::Iter),
                cx.rhs(i, ap, Class::Iter),
                cx.rhs(i, k, Class::Iter),
            ];
            let st = cx.states(i, 5);
            let has_q = p.czero != 0.0 || p.tt != 0.0;
            if has_q {
                cx.charge(i, st + S_Q, st + S_IQ);
            }
            let dec = cx.decision(i);
            let kq = ChargeConsts::new(&p);
            let kq_czero_nonzero = p.czero != 0.0;
            g.lanes.push(DLane {
                k: DiodeK::of(&p, &kq),
                ap,
                kn: k,
                st,
                dec,
                cells,
                has_q,
                has_bv: p.tbv.is_some(),
                dep: has_q && kq_czero_nonzero,
            });
            g.inst.push(i);
            g.p.push(p);
            g.kq.push(kq);
            g.rs_cells.push(rs_cells);
        }
        Ok(Some(Box::new(g)))
    }
}

#[cfg(test)]
mod lane_tests {
    use super::*;
    use crate::lanes::W2;

    /// The lane kernels at two lanes equal the scalar spec functions bitwise, per lane, over
    /// both junction regions, breakdown and depletion branches (lanes mixed).
    #[test]
    fn lane_math_equals_scalar_functions() {
        let mk = |tbv: Option<f64>, czero: f64, tt: f64, mj: f64, ikf: f64| {
            let p = DiodeParams {
                csat: 2.3e-14,
                vte: 0.0312,
                vtb: 0.0259,
                vcrit: 0.71,
                tbv,
                ibv: 1e-3,
                gspr: 0.0,
                czero,
                vj: 0.73,
                mj,
                fc: 0.5,
                tt,
                ikf,
                cap: JCap::new(1e12, 2.3e-14, 0.0312, 1e-3, 0.0259),
                gs: 1.0,
                rec: Rec::NONE,
                bvl: Bvl::NONE,
            };
            let k = ChargeConsts::new(&p);
            (p, k)
        };
        let rec = |(mut p, k): (DiodeParams, ChargeConsts), isr: f64, vtr: f64| {
            p.rec = Rec::new(isr, vtr, p.cap.gmax);
            (p, k)
        };
        let bvl = |(mut p, k): (DiodeParams, ChargeConsts), ibvl: f64, vtl: f64, bv: f64| {
            p.bvl = Bvl::new(ibvl, vtl, bv, p.cap.gmax);
            (p, k)
        };
        let ps = [
            mk(None, 5e-12, 0.0, 0.5, 0.0),
            mk(Some(5.1), 1e-12, 4e-9, 0.33, 0.0),
            mk(None, 0.0, 1e-9, 0.5, 0.0),
            mk(Some(30.0), 0.0, 0.0, 0.5, 0.0),
            // IKF lanes (with and without breakdown and transit time)
            mk(None, 5e-12, 1e-9, 0.5, 1e-3),
            mk(Some(5.1), 0.0, 0.0, 0.5, 1e-6),
            // Isr lanes (with breakdown, depletion and transit time; one beyond its cap knee)
            rec(mk(Some(5.1), 1e-12, 1e-9, 0.33, 0.0), 1e-10, 0.0518),
            rec(mk(None, 0.0, 0.0, 0.5, 0.0), 1.7e-12, 0.0518),
            rec(mk(None, 1e-12, 0.0, 0.4, 0.0), 1e-3, 0.0259),
            // Isr with IKF
            rec(mk(Some(5.1), 1e-12, 1e-9, 0.33, 1e-3), 1e-10, 0.0518),
            // Ibvl lanes (with BV, without BV (bv 0), with Isr and IKF; beyond their knees)
            bvl(mk(Some(5.1), 1e-12, 1e-9, 0.5, 0.0), 1e-6, 0.0777, 5.1),
            bvl(mk(None, 0.0, 0.0, 0.5, 0.0), 1e-6, 0.0518, 0.0),
            bvl(
                rec(mk(Some(30.0), 1e-12, 0.0, 0.4, 1e-3), 1e-10, 0.0518),
                1e-3,
                0.0259,
                30.0,
            ),
        ];
        let vs = [
            -40.0, -5.2, -5.1, -1.0, 0.0, 0.2, 0.36, 0.365, 0.6, 0.9, 1.4, 1.81, 2.5, 30.0,
        ];
        for (a, (pa, ka)) in ps.iter().enumerate() {
            for (pb, kb) in &ps[a..] {
                for &va in &vs {
                    for &vb in &vs {
                        let t = [DiodeK::of(pa, ka), DiodeK::of(pb, kb)];
                        let ch = lanes::chunks::<W2>(&[0, 1]).next().unwrap();
                        let r = DiodeKL::<W2>::new(&t, &ch);
                        let bvm = W2::mfrom_fn(|k| [pa, pb][k].tbv.is_some());
                        let vd = W2::from_fn(|k| [va, vb][k]);
                        let e = W2::exp(vd / r.vte());
                        let eb = W2::exp(W2::sel0(bvm, -(r.bv() + vd) / r.vtb()));
                        let (cd, gd) = junction_l(&r, bvm, vd, e, eb);
                        let hasc = W2::mnot(W2::eq(r.czero(), W2::splat(0.0)));
                        let below = W2::mand(hasc, W2::lt(vd, r.fcvj()));
                        let sarg = sarg_l(&r, below, vd);
                        let (q, c) = charge_l(&r, hasc, vd, cd, gd, sarg);
                        let lanes = [(pa, ka, va), (pb, kb, vb)];
                        for (k, (p, kq, v)) in lanes.into_iter().enumerate() {
                            let (cs, gs) = junction(p, v);
                            let (qs, csc) = charge_c(p, kq, v, cs, gs);
                            let got = [cd, gd, q, c].map(|x| W2::get(x, k).to_bits());
                            let want = [cs, gs, qs, csc].map(f64::to_bits);
                            assert_eq!(got, want, "lane {k} vd {v}");
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod knee_tests {
    use super::*;

    /// [`Rec`]: the junction conductance with an Isr term is the derivative of its current
    /// (central difference; reverse, depletion, forward and beyond the term's cap knee).
    #[test]
    fn rec_conductance_is_the_derivative() {
        let mut p = DiodeParams {
            csat: 1e-14,
            vte: 0.0259,
            vtb: 0.0259,
            vcrit: 0.7,
            tbv: None,
            ibv: 1e-10,
            gspr: 0.0,
            czero: 0.0,
            vj: 0.6,
            mj: 0.4,
            fc: 0.5,
            tt: 0.0,
            ikf: 0.0,
            cap: JCap::new(1e12, 1e-14, 0.0259, 1e-10, 0.0259),
            gs: 1.0,
            rec: Rec::NONE,
            bvl: Bvl::NONE,
        };
        p.rec = Rec::new(1e-3, 0.0518, 1e12);
        assert!(p.rec.vkr < 2.0);
        for v in [-3.0, -0.5, 0.0, 0.3, 0.6, 0.65, 0.9, 1.2, 1.5, 2.0, 2.5] {
            let h = 1e-6;
            let num = (junction(&p, v + h).0 - junction(&p, v - h).0) / (2.0 * h);
            let g = junction(&p, v).1;
            assert!(
                (num - g).abs() <= 1e-5 * g.abs() + 1e-18,
                "v {v}: {num:e} vs {g:e}"
            );
        }
    }

    /// [`knee`]: the current is the PSpice high-injection law `i*sqrt(ikf/(ikf+i))` and the
    /// conductance its exact derivative through `i(vd)` (central difference over the forward
    /// exponential, both regions of the knee, and the reverse side down to `-IS`).
    #[test]
    fn knee_current_and_conductance() {
        let (is, vt, ikf) = (1e-14, 0.025_852, 1e-3);
        let f = |v: f64| {
            let e = fs_libm::exp(v / vt);
            knee(ikf, is * (e - 1.0), is * e / vt)
        };
        for v in [-5.0, -0.1, 0.0, 0.3, 0.5, 0.6, 0.7, 0.75, 0.8, 0.9, 1.1] {
            let (i, g) = f(v);
            let i0 = is * (fs_libm::exp(v / vt) - 1.0);
            let want = i0 * (ikf / (ikf + i0)).sqrt();
            assert!(
                (i - want).abs() <= 1e-15 * want.abs() + 1e-30,
                "v {v}: {i} vs {want}"
            );
            let h = 1e-6;
            let fd = (f(v + h).0 - f(v - h).0) / (2.0 * h);
            assert!(
                (g - fd).abs() <= 1e-6 * g.abs() + 1e-24,
                "v {v}: g {g} vs fd {fd}"
            );
        }
        // far below the knee the law is the plain junction, far above it i ~ sqrt(ikf*i)
        let (i, _) = knee(ikf, 1e-12, 1e-11);
        assert!((i / 1e-12 - 1.0).abs() < 1e-9);
        let (i, g) = knee(ikf, 1e3, 1e4);
        assert!((i / (1e3f64 * 1e-3).sqrt() - 1.0).abs() < 1e-6);
        assert!((g / (0.5 * 1e4 * (1e-3f64 / 1e3).sqrt()) - 1.0).abs() < 1e-6);
        // zero current: the knee is the identity
        assert_eq!(knee(ikf, 0.0, 2.0), (0.0, 2.0));
    }
}

#[cfg(test)]
mod conv_tests {
    use super::conv_test;

    /// `fs_dvconv`: the volt form only loosens the current form, by the residual's
    /// junction-voltage equivalent `r/gd` against `reltol*|vd| + vntol`; off (-1) is the
    /// current form alone.
    #[test]
    fn volt_form_loosens_only() {
        // forward diode: gd 0.4 S; residual 50 uA (> 1e-3*|cd| + 1e-12 with cd ~ 10 mA: the
        // current form fails), r/gd = 125 uV (< 1e-3*0.7 V + 1e-6: the volt form passes)
        let (vd, vold, cd0, gd0) = (0.7, 0.69, 0.006, 0.4);
        let cdhat = cd0 + gd0 * (vd - vold);
        let cd = cdhat + 5e-5;
        assert!(conv_test((1e-3, 1e-12, -1.0), vd, vold, cd0, gd0, cd, 0.4));
        assert!(!conv_test((1e-3, 1e-12, 1e-6), vd, vold, cd0, gd0, cd, 0.4));
        // residual 1 mA: r/gd = 2.5 mV fails both forms
        let cd = cdhat + 1e-3;
        assert!(conv_test((1e-3, 1e-12, 1e-6), vd, vold, cd0, gd0, cd, 0.4));
        // within the current form: passes either way
        let cd = cdhat + 1e-6;
        assert!(!conv_test((1e-3, 1e-12, -1.0), vd, vold, cd0, gd0, cd, 0.4));
        assert!(!conv_test((1e-3, 1e-12, 1e-6), vd, vold, cd0, gd0, cd, 0.4));
        // a NaN current fails
        assert!(conv_test(
            (1e-3, 1e-12, 1e-6),
            vd,
            vold,
            cd0,
            gd0,
            f64::NAN,
            0.4
        ));
    }
}
