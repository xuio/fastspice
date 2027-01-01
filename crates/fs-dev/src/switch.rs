//! LTspice voltage-controlled switch `S` with a `SW` model. Probe `sw_tran`.
//!
//! Measured in LTspice 17.2.4:
//! - defaults Ron = 1 Ω, Roff = 1/gmin, Vt = 0, Vh = 0;
//! - gmin (1e-12 S) is in parallel with the switch in every state (not in a PSpice file's);
//! - Vh > 0: on above Vt+Vh, off below Vt-Vh, otherwise the previous state (hysteresis);
//! - Vh = 0: on iff Vc > Vt (sharp);
//! - Vh < 0: smooth transition between Vt-|Vh| and Vt+|Vh|: `ln R = ln Roff + s*(ln Ron -
//!   ln Roff)`, `s = x^2*(3 - 2x)`, `x = (Vc - Vt + |Vh|)/(2|Vh|)` clamped to [0, 1].
//!
//! The hysteresis rule is the one replaceable function [`next_state`]; "previous state" is the
//! state at the last accepted point (state1) on the first iteration of a step and in the OP,
//! and the state of the previous Newton iterate in later transient iterations (a crossing
//! latches within the step; without it a self-controlled switch can never cross, see
//! `Lane::eval`). An LTspice probe of the Newton-internal rule is still open; the relaxation
//! oscillator (tests/decks/guards/relax_osc) matches LTspice's period with this rule.
//! The state of a *rejected* attempt's last evaluation
//! is kept for the retry (the on/off slot is a `PlanCx::latch` memory: the core copies it into
//! state1 before every retry). LTspice 17.2.4, probes `tests/decks/sw_interrupt` (0 V meters keep the switch
//! voltages unsmoothed): an inductor-interrupting switch turns off at a retry point whose
//! control is inside the band (Vt=2, Vh=0.1: off at Vc = 2.003 after on at 2.247; Vh=0.5: off
//! at 1.595, gear 1.512), which only a state taken from the rejected longer attempt explains;
//! with Vh=0 the same retry point (2.003) is on. Without the latch every retry that stays in
//! the band is accepted on, the next attempt crosses again from closer by, and the step
//! creeps toward the threshold geometrically (1e-15 s on an external deck, then round-off chaos).
//! The on/off decision of a hard switch (Vh >= 0) is
//! *crossing-only* (`PlanCx::crossing`, G4): it is located like any decision, but a
//! flip does not force an order-1 restart. LTspice keeps order-2 trapezoidal LTE across the
//! jump: in `sx_base` its crossing retry (24.4 ps after a rejected 92 ps attempt) and the next
//! step (3.4 ps) follow the order-2 estimate `~ sqrt(h1*(h1+h2))`, which is scale-free in the
//! jump, while order-1 LTE across an inductor-current interruption predicts 0.46 ps / 0.1 ps
//! and collapses the step (sc_nodz: 1e-16 s steps and 1.3e12 V with the restart, 1.9e4 V and
//! the inductor current within 0.03 % of LTspice without it).
//!
//! **`Ilimit`, `Vser`, `Von`/`Voff`, `level=2`** (probes
//! `tests/decks/front/fe2/sw/`, generator `make_sw.py`, fixtures
//! `tests/fixtures/ltspice/front/fe2/sw/`; `V = V(n1) - V(n2)`, `i` = current n1 -> n2;
//! LTspice's `I(S)` is `-i`):
//! - level 1, `v' = V + Vser`: `i = clamp(gs*v', ±|Ilimit|) + gmin*v'` where `gs` is the switch
//!   conductance (1/Ron, 1/Roff or the smooth law); `Ilimit = 0` is no limit; the limit caps
//!   both states (`l1_ilim_v`, `l1_sm_ilim_*`, `px_ilim_edge_v`); a hard switch with `Vser`
//!   conducts both ways (`l1_vser_*`, `l1_vser_hyst_v`); a smooth switch (Vh < 0) with
//!   `Vser != 0` is one-way: where `Vser*v' > 0` it is `1/Roff` whatever the control
//!   (`l1_sm_vser_*`; the blocking side is limited too, `l1_sm_vser_lowroff_v`);
//! - level 1 `Von`/`Voff` (either given; defaults 1 V and 0): the PSpice VSWITCH reading
//!   (`crate::ctlswitch::Law::pspice`); `Vt`/`Vh` are then ignored (`px_vonvoff*_c`);
//! - level 2 (help: "never completely on or off"): `g(Vc) = exp(A*atan((Vc-Vt)/|Vh|) + B)`,
//!   `A = ln(Roff/Ron)/pi`, `B = ln(1/(Roff*Ron))/2`, defaults Ron = 1 mΩ, Roff = 10 MΩ (not
//!   1/gmin), no hysteresis for Vh > 0 (`l2_c`, `l2_def_c`, `l2_gmin_c`, `tr_l2_hyst`);
//!   `i = Il*tanh(g*V/Il) + gmin*V`, `Il` = Ilimit if > 0 else 10 A (`l2_v`,
//!   `px_ilim_edge_v`); one-way when `oneway`, `Vser > 0` or `epsilon > 0`: then
//!   `u = -(V + Vser)`, no conduction for `u <= 0`, `i = -Il*tanh(g*u/Il)` (`l2_vser_v`,
//!   `l2_oneway_v`, `l2_vserneg_v`); `Vser <= 0` without one-way is ignored; `epsilon > 0`
//!   rounds the knee: `i = -c*u^2` below `u = eps`, `-Il*tanh(g*(u-eps)/Il + y)` above, with
//!   `y = asinh(g*eps/Il)/2`, `c = Il*tanh(y)/eps^2` (C1 at eps; `l2_eps_v`, `l2_eps_big_v`);
//!   gmin across `V` in every case.
//!
//! Small signal and noise (probes `tests/decks/noise/nz_sw*`): the load's
//! conductance at the OP, except a level-1 switch in its current limit, which LTspice
//! linearizes as the secant `Ilimit/|V + Vser| + gmin` (its gain in `nz_swil`); `.noise` is
//! `4kT` times that conductance ([`Lane::ac_g`]), none with `noiseless`.
//!
//! **`Lser`**: at level 1 a series inductance in the switch branch; the front
//! end (fs-front `elab`) splits `n1 -[S]- x -[Lser]- n2` and marks the switch with `#lser`, so
//! the switch law here sees `V(n1) - V(x)` (`tr_lser`; `front/coverage/sw_lser_dcbias`: hard and
//! smooth laws keep the operating point's series current into the transient). Level 2 ignores
//! `Lser` (LTspice: "Unrecognized parameter", `l2_lser_v`). With `Ilimit` or `Vser`
//! (`devprobe/sw_lser_far`, `front/coverage/sw_lser_law`, `sw_lser_ilim_rt6`) the front end
//! also appends n2 as a fifth terminal: the element is `V(n1) - V(n2) = Lser di/dt + R_eff i -
//! Vser`, `R_eff = max(1/g, |V(n1) - V(n2) + Vser|/Ilimit)` with the WHOLE element's voltage,
//! one-way (smooth with Vser) on that voltage too; the transient starts with the inductor
//! current `V_OP/R_eff` (no uic) ([`Lane::far_law`]); no `.ac`/`.noise` for such lanes. Lser
//! with `Von`/`Voff` is declined by the front end (`lt:model:SW:lser:vonvoff`).
//!
//! Declined: `Lser` the front end did not place (not a positive number), level-1
//! `epsilon`/`oneway`/`rload` and level-2
//! `Von`/`Voff`/`rload` (LTspice: "Unrecognized parameter ... ignored"), levels other than 1
//! and 2, `Von`/`Voff` together with `Vser`. `noiseless` is accepted (no effect outside noise,
//! `px_noiseless_c`).

use fs_ir::{InstId, InstKind, UnknownId, Value};

use crate::api::{
    CellId, Class, DecisionId, Decisions, Decline, DeviceKind, EvalError, Group, Init, IterCx,
    IterStatus, Phase, PhaseCx, PlanCx, StateId, States, Tier,
};
use crate::params;

/// Hysteresis rule (Vh >= 0): next on/off state from the control voltage and the state at the
/// last accepted point.
pub fn next_state(vc: f64, vt: f64, vh: f64, prev_on: bool) -> bool {
    if vh > 0.0 {
        if vc > vt + vh {
            true
        } else if vc < vt - vh {
            false
        } else {
            prev_on
        }
    } else {
        vc > vt
    }
}

/// Smooth switch (Vh < 0): conductance (without gmin) and its derivative w.r.t. Vc.
pub fn smooth(vc: f64, vt: f64, vh: f64, ron: f64, roff: f64) -> (f64, f64) {
    let w = vh.abs();
    let x = (vc - (vt - w)) / (w + w);
    if !(x > 0.0) {
        return (1.0 / roff, 0.0);
    }
    if x >= 1.0 {
        return (1.0 / ron, 0.0);
    }
    let (lon, loff) = (fs_libm::log(ron), fs_libm::log(roff));
    let s = x * x * (3.0 - 2.0 * x);
    let ds = 6.0 * x * (1.0 - x);
    let g = 1.0 / fs_libm::exp(loff + s * (lon - loff));
    let dg = -g * (lon - loff) * ds / (w + w);
    (g, dg)
}

/// [`smooth`] with the parameter-only terms precomputed (same operations, same bits).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SmoothConsts {
    /// `vt - |vh|`, `|vh| + |vh|`.
    pub lo: f64,
    pub w2: f64,
    /// `1/roff`, `1/ron`.
    pub goff: f64,
    pub gon: f64,
    /// `ln roff`, `ln ron - ln roff`.
    pub loff: f64,
    pub dl: f64,
}

impl SmoothConsts {
    pub fn new(vt: f64, vh: f64, ron: f64, roff: f64) -> SmoothConsts {
        let w = vh.abs();
        let (lon, loff) = (fs_libm::log(ron), fs_libm::log(roff));
        SmoothConsts {
            lo: vt - w,
            w2: w + w,
            goff: 1.0 / roff,
            gon: 1.0 / ron,
            loff,
            dl: lon - loff,
        }
    }

    /// [`smooth`] at `vc`.
    #[inline]
    pub fn eval(&self, vc: f64) -> (f64, f64) {
        let x = (vc - self.lo) / self.w2;
        if !(x > 0.0) {
            return (self.goff, 0.0);
        }
        if x >= 1.0 {
            return (self.gon, 0.0);
        }
        let s = x * x * (3.0 - 2.0 * x);
        let ds = 6.0 * x * (1.0 - x);
        let g = 1.0 / fs_libm::exp(self.loff + s * self.dl);
        let dg = -g * self.dl * ds / self.w2;
        (g, dg)
    }
}

/// Level-1 current with `Vser` and `Ilimit` (spec function): `v' = v + vser`,
/// `i = clamp(gs*v', ±il) + gmin*v'`; unclamped it is `(gs + gmin)*v'` (the plain switch's
/// operations). `dgs` = d gs / d control. Returns `(i, di/dv, di/dcontrol, clamped)`.
#[inline]
pub fn l1_current(
    gs: f64,
    dgs: f64,
    v: f64,
    vser: f64,
    il: f64,
    gmin: f64,
) -> (f64, f64, f64, bool) {
    let vp = v + vser;
    let it = gs * vp;
    if it.abs() > il {
        (il.copysign(it) + gmin * vp, gmin, 0.0, true)
    } else {
        let g = gs + gmin;
        (g * vp, g, dgs * vp, false)
    }
}

/// LTspice's level-2 switch (help: "Level 2 switch"; probes `l2_*`). Without gmin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Level2 {
    pub vt: f64,
    /// `|Vh|` (> 0).
    pub w: f64,
    /// `ln(Roff/Ron)/pi`, `ln(1/(Roff*Ron))/2`.
    pub a: f64,
    pub b: f64,
    /// Current limit (> 0).
    pub il: f64,
    pub vser: f64,
    /// Rounding width of the one-way knee (<= 0: none).
    pub eps: f64,
    pub oneway: bool,
}

impl Level2 {
    /// `ilimit`: the model's value (`<= 0` or absent: 10 A); `oneway`: the flag.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        vt: f64,
        vh: f64,
        ron: f64,
        roff: f64,
        ilimit: Option<f64>,
        vser: f64,
        eps: f64,
        oneway: bool,
    ) -> Level2 {
        Level2 {
            vt,
            w: vh.abs(),
            a: fs_libm::log(roff / ron) / std::f64::consts::PI,
            b: fs_libm::log(1.0 / (roff * ron)) / 2.0,
            il: match ilimit {
                Some(l) if l > 0.0 => l,
                _ => 10.0,
            },
            vser,
            eps,
            oneway: oneway || vser > 0.0 || eps > 0.0,
        }
    }

    /// Conductance `g(vc)` and `dg/dvc`.
    #[inline]
    pub fn g(&self, vc: f64) -> (f64, f64) {
        let t = (vc - self.vt) / self.w;
        let g = fs_libm::exp(self.a * fs_libm::atan(t) + self.b);
        (g, g * self.a / ((1.0 + t * t) * self.w))
    }

    /// Current n1 -> n2 (without gmin) at `v = V(n1) - V(n2)`, control `vc`:
    /// `(i, di/dv, di/dvc, blocking)`.
    pub fn current(&self, v: f64, vc: f64) -> (f64, f64, f64, bool) {
        let (g, dg) = self.g(vc);
        let il = self.il;
        if !self.oneway {
            let th = fs_libm::tanh(g * v / il);
            let s = 1.0 - th * th;
            return (il * th, g * s, v * s * dg, false);
        }
        let u = -(v + self.vser);
        if !(u > 0.0) {
            return (0.0, 0.0, 0.0, true);
        }
        let eps = self.eps;
        if eps > 0.0 {
            let x = g * eps / il;
            let y = 0.5 * fs_libm::asinh(x);
            let dy = 0.5 * (eps / il) / fs_libm::sqrt(1.0 + x * x);
            if u < eps {
                let ty = fs_libm::tanh(y);
                let e2 = eps * eps;
                let c = il * ty / e2;
                let dc = il * (1.0 - ty * ty) * dy / e2;
                // i = -c u^2, du/dv = -1
                return (-(c * u * u), 2.0 * c * u, -(u * u * dc * dg), false);
            }
            let th = fs_libm::tanh(g * (u - eps) / il + y);
            let s = 1.0 - th * th;
            return (
                -(il * th),
                g * s,
                -(il * s * ((u - eps) / il + dy) * dg),
                false,
            );
        }
        let th = fs_libm::tanh(g * u / il);
        let s = 1.0 - th * th;
        (-(il * th), g * s, -(s * u * dg), false)
    }
}

pub struct LtSwitch;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Law {
    /// Vh >= 0 (sharp or hysteresis).
    Hard,
    /// Vh < 0, level 1.
    Smooth,
    Level2,
}

/// One switch (contiguous record; the T1 loop walks these in instance order).
struct Lane {
    inst: InstId,
    t: [UnknownId; 4],
    ron: f64,
    roff: f64,
    vt: f64,
    vh: f64,
    law: Law,
    /// Control sign (-1: `Von < Voff`), applied to `V(cp) - V(cn)`.
    sign: f64,
    sm: SmoothConsts,
    l2: Level2,
    /// `1/ron`, `1/roff`.
    gr_on: f64,
    gr_off: f64,
    /// Level 1: `|Ilimit|` (+inf: none), `Vser`, smooth one-way (`Vser != 0`).
    il: f64,
    vser: f64,
    oneway: bool,
    /// Plain lane: the original SW (no Ilimit/Vser/Von<Voff/level 2), its own stamp layout
    /// and operations.
    plain: bool,
    /// The model's `noiseless` flag (no `.noise` column; probe `nz_swnl`).
    noiseless: bool,
    /// No gmin in parallel: the mark `#nogmin` on a plain hard switch (PSpice files).
    nogmin: bool,
    /// `1/ron + gmin`, `1/roff + gmin` (set per phase).
    g_on: f64,
    g_off: f64,
    st: StateId,
    dec: DecisionId,
    /// Kink decisions of extended lanes: the current limit and the one-way knee.
    dec_clamp: Option<DecisionId>,
    dec_dir: Option<DecisionId>,
    /// (p,p) (p,n) (n,p) (n,n) [(p,cp) (p,cn) (n,cp) (n,cn) rhs p, rhs n — smooth/extended]
    cells: [CellId; 10],
    /// Lser with Ilimit/Vser ([`Lane::far_law`]): the far end n2 of the series inductor (the
    /// fifth terminal), and the cells (p,f) (n,f) (f,p) (f,f) (f,cp) (f,cn) rhs f.
    far: Option<UnknownId>,
    cells_far: [CellId; 7],
    /// A hard lane controlled by no A-device output (`Group::xhard_mark`): its flips
    /// are cut by the free hard-switch cut.
    xfree: bool,
    /// `#vopen` (SIMPLIS transistor switch, front end): `Vser` acts in the closed state only.
    vopen: bool,
    /// State value of "open": 0, or -1 with `#ic` (SIMPLIS `IC=CLOSE`): 0 is then "no point
    /// computed yet", which reads as closed ([`Lane::prev_on`]).
    open: f64,
}

struct SwGroup {
    /// `(evaluated, total)` lanes of the last load (diagnostic, `Group::eval_lanes`).
    evald: (u32, u32),
    lanes: Vec<Lane>,
    gmin: f64,
    key: [u64; 4],
    key_valid: bool,
    /// T1 exact-skip records per lane: inputs of the last evaluation and its NONCON.
    last: Vec<[u64; 9]>,
    have: Vec<bool>,
    noncon: Vec<bool>,
    /// function test, smooth and extended lanes: the last evaluation's current
    /// `i = a*v + g*vc + c` as stamped (`[a, g, c]`, plain smooth lanes; the extended ones keep
    /// theirs in their states), and whether the last load's test failed.
    aff: Vec<[f64; 3]>,
    cf: Vec<bool>,
    /// The states the last evaluation of each lane wrote (its first `n_states`): a hit writes
    /// them again, as the core rewrites state0 between loads (S0 := S1 at every attempt; a
    /// retried attempt at the same step key finds the recorded inputs, not the outputs).
    post: Vec<[f64; FAR_STATES as usize]>,
    /// The phase of the loads (`currents` re-evaluates a smooth plain lane at DCOP).
    phase: Phase,
    /// Crossing-cut prediction ([`Group::xpred_step`]) per lane: armed once the lane's
    /// crossing cut fired in this phase (set by [`Group::xcut_event`], hence a `Cell`), and
    /// the last two accepted points `[t_prev, c_prev, t, c]` (control with sign; NaN: none).
    xp_armed: Vec<std::cell::Cell<bool>>,
    xp_hist: Vec<[f64; 4]>,
}

/// Outputs of one switch evaluation (the spec function, shared by both tiers).
struct Res {
    stamp: [f64; 10],
    n: usize,
    noncon: bool,
    /// FSSPEC-2 S1 (`IterCx::lin_check`, smooth lanes): the conductance moved by more than
    /// reltol since the previous load.
    lin_fail: bool,
    bit: bool,
    cross: f64,
    clamp: (bool, f64),
    dir: (bool, f64),
    /// Far-end cells of an Lser lane (`Lane::cells_far` order).
    far: Option<[f64; 7]>,
}

/// The Lser law at one point ([`Lane::far_law`]): the switch-part current n1 -> x with gmin and
/// its derivatives w.r.t. `V(n1) - V(x)` (`a`), `V(n1) - V(n2)` (`b`) and the raw control
/// (`gc`); the transient-OP current x -> n2 (`ip`, derivatives `c`, `gp`); region bits.
struct Far {
    i: f64,
    a: f64,
    b: f64,
    gc: f64,
    ip: f64,
    c: f64,
    gp: f64,
    clamp: bool,
    clamp_x: f64,
    block: bool,
    dir_x: f64,
}

/// The extended law at one point: current n1 -> n2 with gmin, its derivatives (w.r.t. `v` and
/// the raw control `V(cp) - V(cn)`), the region bits and their crossing values.
struct Ext {
    i: f64,
    gd: f64,
    gc: f64,
    clamp: bool,
    clamp_x: f64,
    block: bool,
    dir_x: f64,
}

/// Extended-lane states: on bit, clamp bit, blocking bit, then the last load's linearization
/// `i, gd, gc, v, vc` (consistency test).
const EXT_STATES: u32 = 8;
/// Lser lanes: the extended states plus the last load's `b` and `V(n1) - V(n2)`.
const FAR_STATES: u32 = 10;
/// G5 event of a smooth switch ([`Group::g5_event`]): conductance ratio between the candidate
/// and the last accepted point above one decade.
const G5_DECADE: f64 = 10.0;
/// Smooth-switch crossing cut ([`Group::xcut_event`]): no cut on steps at or below this
/// fraction of tstop (a control that jumps inside any step; at most `log8(h/floor)` cuts).
const SW_XCUT_FLOOR: f64 = 1e-9;
/// Crossing-cut prediction ([`Group::xpred_step`], predicted form): the next step of an
/// armed smooth lane is bounded so that its control, extrapolated linearly from the last two
/// accepted points, moves the conductance by at most this many decades (below the cut's one
/// decade, [`G5_DECADE`], so a control that curves a little still passes the cut's test).
const SW_XPRED_DECADES: f64 = 0.8;

impl Lane {
    /// function test (`IterCx::fn_test`): the lane's current at this x against the
    /// previous load's linearization, within `reltol*max + abstol`. Extended lanes computed it
    /// in `eval` (`Res::lin_fail`); a plain smooth lane compares its two stamps (`aff`); a hard
    /// lane's law is linear in its state, whose change is NONCON.
    #[inline]
    fn fn_fail(&self, r: &Res, cx: &IterCx, x: &[f64], aff: &mut [f64; 3]) -> bool {
        if !self.plain || self.far.is_some() {
            return cx.fn_test() && r.lin_fail;
        }
        if !self.is_smooth() {
            return false;
        }
        let now = [r.stamp[0], r.stamp[4], r.stamp[9]];
        let last = std::mem::replace(aff, now);
        // the same law (a lane fully on or off): no difference to test
        if !cx.fn_test() || now == last {
            return false;
        }
        let v = x[self.t[0] as usize] - x[self.t[1] as usize];
        let vc = x[self.t[2] as usize] - x[self.t[3] as usize];
        let i = |s: &[f64; 3]| s[0] * v + s[1] * vc + s[2];
        let (i1, lin) = (i(&now), i(&last));
        let tol = cx.step.run.reltol * fs_spec::fmax(i1.abs(), lin.abs()) + cx.step.run.abstol;
        !((i1 - lin).abs() <= tol)
    }

    /// The smooth law's conductance (without gmin) recorded in the states `sv` (base `s`) of
    /// the last load: plain lanes keep `g`, extended lanes the raw control. `None` for a
    /// switch without a continuous transition (Vh >= 0 at level 1, Vh = 0 at level 2).
    #[inline]
    fn smooth_g(&self, sv: &[f64], s: usize) -> Option<f64> {
        match self.law {
            Law::Hard => None,
            Law::Smooth if self.plain => Some(sv[s]),
            Law::Smooth => Some(self.sm.eval(self.sign * sv[s + 7]).0),
            Law::Level2 if self.l2.w > 0.0 => Some(self.l2.g(self.sign * sv[s + 7]).0),
            Law::Level2 => None,
        }
    }

    /// Crossing-cut prediction ([`SwGroup::xpred_step`]): the time from an accepted point with
    /// control `c` (sign applied) moving at rate `r` (per second) until the smooth law's
    /// conductance has moved by [`SW_XPRED_DECADES`] decades, if the law has such a point in
    /// the direction of motion (+inf: none: the conductance saturates within that change, or
    /// the control does not move). Exact inverse of the law along a linear control.
    fn xpred_time(&self, c: f64, r: f64) -> f64 {
        let dln = SW_XPRED_DECADES * std::f64::consts::LN_10;
        let c1 = match self.law {
            Law::Smooth => {
                let sm = &self.sm;
                if !(sm.dl != 0.0) {
                    return f64::INFINITY;
                }
                // ln g = -(loff + s*dl) with s = 3x^2 - 2x^3 monotone in x = (c - lo)/w2
                let x0 = (c - sm.lo) / sm.w2;
                let s0 = if !(x0 > 0.0) {
                    0.0
                } else if x0 >= 1.0 {
                    1.0
                } else {
                    x0 * x0 * (3.0 - 2.0 * x0)
                };
                let s1 = s0 + (dln / sm.dl.abs()).copysign(r);
                if !(s1 > 0.0 && s1 < 1.0) {
                    return f64::INFINITY;
                }
                // inverse smoothstep: x = 1/2 - sin(asin(1 - 2s)/3)
                let x1 = 0.5 - fs_libm::sin(fs_libm::asin(1.0 - 2.0 * s1) / 3.0);
                sm.lo + sm.w2 * x1
            }
            Law::Level2 if self.l2.w > 0.0 => {
                let l2 = &self.l2;
                if !(l2.a != 0.0) {
                    return f64::INFINITY;
                }
                // ln g = a*atan(t) + b, t = (c - vt)/w
                let a1 = fs_libm::atan((c - l2.vt) / l2.w) + (dln / l2.a.abs()).copysign(r);
                if !(a1.abs() < std::f64::consts::FRAC_PI_2) {
                    return f64::INFINITY;
                }
                l2.vt + l2.w * fs_libm::tan(a1)
            }
            _ => return f64::INFINITY,
        };
        let h = (c1 - c) / r;
        if h > 0.0 { h } else { f64::INFINITY }
    }

    /// Number of states (every evaluation writes all of them).
    fn n_states(&self) -> usize {
        (if self.plain {
            1
        } else if self.far.is_some() {
            FAR_STATES
        } else {
            EXT_STATES
        }) as usize
    }

    /// The on/off state of a state value; the start state before the first point.
    #[inline]
    fn prev_on(&self, v: f64) -> bool {
        v > 0.5 || (self.open < 0.0 && v == 0.0)
    }

    fn is_smooth(&self) -> bool {
        self.vh < 0.0
    }

    /// Extended law at branch voltage `v`, raw control `vcr`, hard state `on` (spec).
    #[inline]
    fn ext(&self, gmin: f64, v: f64, vcr: f64, on: bool) -> Ext {
        let vc = self.sign * vcr;
        match self.law {
            Law::Hard => {
                let gs = if on { self.gr_on } else { self.gr_off };
                let vser = if self.vopen && !on { 0.0 } else { self.vser };
                let (i, gd, _, clamp) = l1_current(gs, 0.0, v, vser, self.il, gmin);
                let it = gs * (v + vser);
                Ext {
                    i,
                    gd,
                    gc: 0.0,
                    clamp,
                    clamp_x: it.abs() - self.il,
                    block: false,
                    dir_x: 0.0,
                }
            }
            Law::Smooth => {
                let vp = v + self.vser;
                let dir_x = -(self.vser * vp);
                let block = self.oneway && dir_x < 0.0;
                let (gs, dgs) = if block {
                    (self.gr_off, 0.0)
                } else {
                    self.sm.eval(vc)
                };
                let (i, gd, gc, clamp) = l1_current(gs, dgs, v, self.vser, self.il, gmin);
                Ext {
                    i,
                    gd,
                    gc: gc * self.sign,
                    clamp,
                    clamp_x: (gs * vp).abs() - self.il,
                    block,
                    dir_x,
                }
            }
            Law::Level2 => {
                let (i, di, dc, block) = self.l2.current(v, vc);
                Ext {
                    i: i + gmin * v,
                    gd: di + gmin,
                    gc: dc * self.sign,
                    clamp: false,
                    clamp_x: 0.0,
                    block,
                    dir_x: -(v + self.l2.vser),
                }
            }
        }
    }

    /// SW with `Lser` and `Ilimit`/`Vser` (probes `devprobe/sw_lser_*`, question)
    /// the element is `V(n1) - V(n2) = Lser di/dt + R_eff i -
    /// Vser`, `R_eff = max(1/g, |vt|/Ilimit)` with `vt = V(n1) - V(n2) + Vser` of the WHOLE
    /// element (`g`: 1/Ron, 1/Roff or the smooth law; a smooth switch with Vser is one-way on
    /// `Vser*vt > 0`, then `g = 1/Roff`). In the split `n1 -[S]- x -[Lser]- n2` the switch part
    /// carries `i = (v + Vser)/R_eff + gmin (v + Vser)`, `v = V(n1) - V(x)`. In the transient
    /// OP a current `Vser/R_eff` runs from x to n2 beside the (shorted) inductor, so the
    /// transient starts with LTspice's inductor current `V/R_eff` while the OP keeps `I(S)`.
    #[inline]
    fn far_law(&self, gmin: f64, v: f64, v12: f64, vcr: f64, on: bool) -> Far {
        let vc = self.sign * vcr;
        let vt = v12 + self.vser;
        let vp = v + self.vser;
        let (g, dg, block, dir_x) = match self.law {
            Law::Smooth => {
                let dir_x = -(self.vser * vt);
                let block = self.oneway && dir_x < 0.0;
                let (g, dg) = if block {
                    (self.gr_off, 0.0)
                } else {
                    self.sm.eval(vc)
                };
                (g, dg, block, dir_x)
            }
            _ => (if on { self.gr_on } else { self.gr_off }, 0.0, false, 0.0),
        };
        let it = g * vt;
        let clamp = it.abs() > self.il;
        let (gg, dgv, dgc) = if clamp {
            let r = self.il / vt.abs();
            (r, -r / vt, 0.0)
        } else {
            (g, 0.0, dg * self.sign)
        };
        Far {
            i: vp * gg + gmin * vp,
            a: gg + gmin,
            b: vp * dgv,
            gc: vp * dgc,
            ip: self.vser * gg,
            c: self.vser * dgv,
            gp: self.vser * dgc,
            clamp,
            clamp_x: it.abs() - self.il,
            block,
            dir_x,
        }
    }

    /// The switch evaluation (spec). Reads x at the control terminals (and the switched
    /// terminals when smooth or extended), state0 and, outside transient FLOAT iterations,
    /// state1.
    #[inline]
    fn eval(&self, gmin: f64, cx: &IterCx, x: &[f64], st: &mut States) -> Res {
        let s = self.st as usize;
        let xv = |u: UnknownId| x[u as usize];
        let vc = xv(self.t[2]) - xv(self.t[3]);
        let float = cx.mode.init == Init::Float;
        // "previous state" inside the hysteresis band: the state at the last accepted
        // point on the first iteration of a step, then the state of the previous iterate
        // (transient only). With the accepted state alone, a self-controlled switch
        // (relaxation oscillator) can never cross: on at Vt+Vh pulls Vc back into the band,
        // where the accepted state (off) switches it off again, and every step size
        // oscillates the same way (tests/decks/guards/relax_osc: "Timestep too small").
        let latch = cx.mode.phase == Phase::Tran && float;
        let hard_state = |st: &States| -> (bool, bool, f64) {
            let prev = self.prev_on(if latch { st.s0[s] } else { st.hist[0][s] });
            let c = self.sign * vc;
            let on = next_state(c, self.vt, self.vh, prev);
            let cross = if self.vh > 0.0 {
                if on {
                    c - (self.vt - self.vh)
                } else {
                    c - (self.vt + self.vh)
                }
            } else {
                c - self.vt
            };
            (on, st.s0[s] > 0.5, cross)
        };
        if let Some(f) = self.far {
            let v = xv(self.t[0]) - xv(self.t[1]);
            let v12 = xv(self.t[0]) - xv(f);
            let (on, was, cross) = if self.law == Law::Hard {
                hard_state(&*st)
            } else {
                (false, false, 0.0)
            };
            let e = self.far_law(gmin, v, v12, vc, on);
            let (a, b, gc) = (e.a, e.b, e.gc);
            let ieq = e.i - a * v - b * v12 - gc * vc;
            let was_clamp = st.s0[s + 1] > 0.5;
            let was_block = st.s0[s + 2] > 0.5;
            let noncon = float
                && (was != on
                    || (self.dec_clamp.is_some() && was_clamp != e.clamp)
                    || (self.dec_dir.is_some() && was_block != e.block));
            let lin_fail = (cx.lin_check || cx.fn_test()) && {
                let i0 = st.s0[s + 3];
                let lin = i0
                    + st.s0[s + 4] * (v - st.s0[s + 6])
                    + st.s0[s + 5] * (vc - st.s0[s + 7])
                    + st.s0[s + 8] * (v12 - st.s0[s + 9]);
                let tol =
                    cx.step.run.reltol * fs_spec::fmax(e.i.abs(), i0.abs()) + cx.step.run.abstol;
                !((e.i - lin).abs() <= tol)
            };
            let bq = |q: bool| if q { 1.0 } else { 0.0 };
            st.s0[s] = bq(on);
            st.s0[s + 1] = bq(e.clamp);
            st.s0[s + 2] = bq(e.block);
            st.s0[s + 3] = e.i;
            st.s0[s + 4] = a;
            st.s0[s + 5] = gc;
            st.s0[s + 6] = v;
            st.s0[s + 7] = vc;
            st.s0[s + 8] = b;
            st.s0[s + 9] = v12;
            // the transient OP's current x -> n2 beside the shorted Lser (0 otherwise)
            let (ip, c, gp) = if cx.mode.phase == Phase::TranOp {
                (e.ip, e.c, e.gp)
            } else {
                (0.0, 0.0, 0.0)
            };
            let ieqp = ip - c * v12 - gp * vc;
            return Res {
                stamp: [
                    a + b,
                    -a,
                    -(a + b) + c,
                    a,
                    gc,
                    -gc,
                    -gc + gp,
                    gc - gp,
                    -ieq,
                    ieq - ieqp,
                ],
                n: 10,
                noncon,
                lin_fail,
                bit: on,
                cross,
                clamp: (e.clamp, e.clamp_x),
                dir: (e.block, e.dir_x),
                far: Some([-b, b - c, -c, c, -gp, gp, ieqp]),
            };
        }
        if !self.plain {
            let v = xv(self.t[0]) - xv(self.t[1]);
            let (on, was, cross) = if self.law == Law::Hard {
                hard_state(&*st)
            } else {
                (false, false, 0.0)
            };
            let e = self.ext(gmin, v, vc, on);
            let (gd, gc) = (e.gd, e.gc);
            let ieq = (e.i - gd * v) - gc * vc;
            let was_clamp = st.s0[s + 1] > 0.5;
            let was_block = st.s0[s + 2] > 0.5;
            let noncon = float
                && (was != on
                    || (self.dec_clamp.is_some() && was_clamp != e.clamp)
                    || (self.dec_dir.is_some() && was_block != e.block));
            // FSSPEC-2 S1 in the load (state, clamp and blocking changes are NONCON above):
            // the current against the last load's linearization, the rule of `consistency`
            let lin_fail = (cx.lin_check || cx.fn_test()) && {
                let i0 = st.s0[s + 3];
                let lin =
                    i0 + st.s0[s + 4] * (v - st.s0[s + 6]) + st.s0[s + 5] * (vc - st.s0[s + 7]);
                let tol =
                    cx.step.run.reltol * fs_spec::fmax(e.i.abs(), i0.abs()) + cx.step.run.abstol;
                !((e.i - lin).abs() <= tol)
            };
            let b = |q: bool| if q { 1.0 } else { 0.0 };
            st.s0[s] = if on { 1.0 } else { self.open };
            st.s0[s + 1] = b(e.clamp);
            st.s0[s + 2] = b(e.block);
            st.s0[s + 3] = e.i;
            st.s0[s + 4] = gd;
            st.s0[s + 5] = gc;
            st.s0[s + 6] = v;
            st.s0[s + 7] = vc;
            return Res {
                stamp: [gd, -gd, -gd, gd, gc, -gc, -gc, gc, -ieq, ieq],
                n: 10,
                noncon,
                lin_fail,
                bit: on,
                cross,
                clamp: (e.clamp, e.clamp_x),
                dir: (e.block, e.dir_x),
                far: None,
            };
        }
        if self.is_smooth() {
            let (g0, dg) = self.sm.eval(vc);
            let g = g0 + gmin;
            let v = xv(self.t[0]) - xv(self.t[1]);
            let dgv = dg * v;
            let ieq = -(dgv * vc);
            let gprev = st.s0[s];
            let lin_fail = cx.lin_check
                && !((g0 - gprev).abs()
                    <= cx.step.run.reltol * fs_spec::fmax(g0.abs(), gprev.abs()));
            st.s0[s] = g0;
            Res {
                stamp: [g, -g, -g, g, dgv, -dgv, -dgv, dgv, -ieq, ieq],
                n: 10,
                noncon: false,
                lin_fail,
                bit: false,
                cross: 0.0,
                clamp: (false, 0.0),
                dir: (false, 0.0),
                far: None,
            }
        } else {
            let (on, was, cross) = hard_state(&*st);
            // `1/R + gmin`, precomputed per phase (same operations)
            let g = if on { self.g_on } else { self.g_off };
            st.s0[s] = if on { 1.0 } else { self.open };
            Res {
                stamp: [g, -g, -g, g, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                n: 4,
                noncon: float && was != on,
                lin_fail: false,
                bit: on,
                cross,
                clamp: (false, 0.0),
                dir: (false, 0.0),
                far: None,
            }
        }
    }

    /// Exact-skip inputs: everything [`Lane::eval`] reads.
    #[inline]
    fn inputs(&self, latch: bool, x: &[f64], st: &States) -> [u64; 9] {
        let s = self.st as usize;
        let xb = |u: UnknownId| x[u as usize].to_bits();
        if !self.plain {
            let h = if latch { 0 } else { st.hist[0][s].to_bits() };
            [
                xb(self.t[0]),
                xb(self.t[1]),
                xb(self.t[2]),
                xb(self.t[3]),
                st.s0[s].to_bits(),
                h,
                st.s0[s + 1].to_bits(),
                st.s0[s + 2].to_bits(),
                self.far.map_or(0, xb),
            ]
        } else if self.is_smooth() {
            [
                xb(self.t[0]),
                xb(self.t[1]),
                xb(self.t[2]),
                xb(self.t[3]),
                st.s0[s].to_bits(),
                0,
                0,
                0,
                0,
            ]
        } else {
            let h = if latch { 0 } else { st.hist[0][s].to_bits() };
            [
                xb(self.t[2]),
                xb(self.t[3]),
                st.s0[s].to_bits(),
                h,
                0,
                0,
                0,
                0,
                0,
            ]
        }
    }

    fn write(&self, r: &Res, out: &mut [f64], dec: &mut Decisions) {
        for k in 0..r.n {
            out[self.cells[k] as usize] = r.stamp[k];
        }
        if self.law == Law::Hard {
            dec.bits[self.dec as usize] = r.bit;
            dec.cross[self.dec as usize] = r.cross;
        }
        if let Some(d) = self.dec_clamp {
            dec.bits[d as usize] = r.clamp.0;
            dec.cross[d as usize] = r.clamp.1;
        }
        if let Some(d) = self.dec_dir {
            dec.bits[d as usize] = r.dir.0;
            dec.cross[d as usize] = r.dir.1;
        }
        if let Some(f) = &r.far {
            for (c, v) in self.cells_far.iter().zip(f) {
                out[*c as usize] = *v;
            }
        }
    }
}

impl Lane {
    /// A lane of model `m` (cells, states and decisions are declared by the planner).
    fn new(inst: InstId, t: [UnknownId; 4], m: &SwModel, gmin: f64) -> Lane {
        let plain = m.law != Law::Level2 && m.sign == 1.0 && m.vser == 0.0 && m.il == f64::INFINITY;
        let gp = if m.nogmin { 0.0 } else { gmin };
        Lane {
            inst,
            t,
            ron: m.ron,
            roff: m.roff,
            vt: m.vt,
            vh: m.vh,
            law: m.law,
            sign: m.sign,
            sm: SmoothConsts::new(m.vt, m.vh, m.ron, m.roff),
            l2: m.l2,
            gr_on: 1.0 / m.ron,
            gr_off: 1.0 / m.roff,
            il: m.il,
            vser: m.vser,
            oneway: m.law == Law::Smooth && m.vser != 0.0,
            plain,
            noiseless: false,
            nogmin: m.nogmin,
            g_on: 1.0 / m.ron + gp,
            g_off: 1.0 / m.roff + gp,
            st: 0,
            dec: 0,
            dec_clamp: None,
            dec_dir: None,
            cells: [crate::api::DISCARD; 10],
            far: None,
            cells_far: [crate::api::DISCARD; 7],
            xfree: false,
            vopen: false,
            open: 0.0,
        }
    }

    /// Static current n1 -> n2 at branch voltage `v`, raw control `vc` and hysteresis memory
    /// `prev_on` (what the evaluation stamps at a converged point; returns the new state).
    fn dc(&self, gmin: f64, v: f64, vc: f64, prev_on: bool) -> (f64, bool) {
        let on = self.law == Law::Hard && next_state(self.sign * vc, self.vt, self.vh, prev_on);
        if !self.plain {
            return (self.ext(gmin, v, vc, on).i, on);
        }
        if self.is_smooth() {
            ((self.sm.eval(vc).0 + gmin) * v, false)
        } else {
            ((if on { self.g_on } else { self.g_off }) * v, on)
        }
    }
}

/// The SW model `mp` resolved and evaluated statically, exactly as the device stamps it at a
/// converged point: current n1 -> n2 at `v = V(n1) - V(n2)`, control `vc = V(cp) - V(cn)`,
/// hysteresis memory `prev_on`; returns `(i, on)`. For checks against LTspice `.dc` sweeps
/// (`crates/fs-cli/tests/e2e_fe2_sw.rs`).
pub fn dc_current(
    mp: &[fs_ir::Param],
    gmin: f64,
    v: f64,
    vc: f64,
    prev_on: bool,
) -> Result<(f64, bool), Decline> {
    let m = resolve(mp, gmin, 0)?;
    Ok(Lane::new(0, [0; 4], &m, gmin).dc(gmin, v, vc, prev_on))
}

impl Lane {
    /// A hard lane whose control pins include one of `outs` (sorted).
    fn driven_by(&self, outs: &[UnknownId]) -> bool {
        self.law == Law::Hard
            && self.t[2..4]
                .iter()
                .any(|&c| c != fs_ir::GROUND && outs.binary_search(&c).is_ok())
    }

    /// Level 1 in its current limit at the OP (extended lanes; state bit `clamp`).
    fn clamped(&self, st: &States) -> bool {
        !self.plain && self.law != Law::Level2 && st.s0[self.st as usize + 1] > 0.5
    }

    /// The small-signal conductance n1-n2 at the OP, gmin included, as LTspice's `.ac` and
    /// `.noise` read it (probes `tests/decks/noise/nz_sw*`): the conductance
    /// of the last load (hard `1/R`, smooth `g(Vc)`, level 2 `di/dv` of its tanh law), except
    /// that a level-1 switch in its current limit is the secant `Ilimit/|V + Vser|` (LTspice's
    /// gain in `nz_swil`, `nz_swsmil`, `nz_swilvs`; the tangent would be gmin alone).
    fn ac_g(&self, gmin: f64, st: &States) -> f64 {
        let s = self.st as usize;
        if self.plain {
            if self.is_smooth() {
                st.s0[s] + gmin
            } else if st.s0[s] > 0.5 {
                self.g_on
            } else {
                self.g_off
            }
        } else if self.clamped(st) {
            self.il / (st.s0[s + 6] + self.vser).abs() + gmin
        } else {
            st.s0[s + 4]
        }
    }
}

impl Group for SwGroup {
    /// The evaluation records and the crossing prediction only spare work.
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::States
    }
    fn eval_lanes(&self) -> Option<(u32, u32)> {
        Some(self.evald)
    }
    /// NONCON here is an on/off region flip, not voltage limiting (limiting cut, 4.2 16).
    fn noncon_class(&self) -> crate::api::NonconClass {
        crate::api::NonconClass::Flip
    }
    /// Small signal: the DC load at the OP is the small-signal model,
    /// except for a level-1 switch in its current limit ([`Lane::ac_g`]).
    /// Lser lanes with Ilimit/Vser ([`Lane::far_law`]) have no probed small-signal model.
    fn ac_support(&self) -> crate::api::AcSupport {
        if self.lanes.iter().any(|l| l.far.is_some()) {
            crate::api::AcSupport::No
        } else {
            crate::api::AcSupport::Static
        }
    }
    /// Level-1 lanes in their current limit: the secant conductance replaces the load's
    /// tangent (gmin) at the four n1/n2 cells; the control columns are 0 there already.
    fn ac_load(
        &mut self,
        _cx: &crate::api::AcCx,
        _x: &[f64],
        st: &mut States,
        ac: &mut crate::api::AcStamp,
    ) -> Result<(), EvalError> {
        let g = ac.g(Class::Iter);
        for l in &self.lanes {
            if l.clamped(st) {
                let gs = l.ac_g(self.gmin, st);
                for (&c, sg) in l.cells[..4].iter().zip([1.0, -1.0, -1.0, 1.0]) {
                    g[c as usize] = sg * gs;
                }
            }
        }
        Ok(())
    }

    /// Noise (probes `tests/decks/noise/nz_sw*`, `nz_psw2`, `nz_pswnl`): one
    /// thermal source `4kT*G` across n1-n2 per switch, `G` the small-signal conductance
    /// ([`Lane::ac_g`], gmin included; `nz_swoff`), at the circuit temperature (`nz_swt`); a
    /// model with `noiseless` has none (`nz_swnl`).
    fn noise_support(&self) -> bool {
        self.lanes.iter().all(|l| l.far.is_none())
    }
    fn noise_names(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for l in self.lanes.iter().filter(|l| !l.noiseless) {
            sink(l.inst, "");
        }
    }
    fn ac_noise(
        &mut self,
        cx: &crate::api::AcCx,
        _x: &[f64],
        st: &States,
        sink: &mut dyn FnMut(u32, UnknownId, UnknownId, crate::api::noise::Psd),
    ) {
        for (k, l) in self.lanes.iter().filter(|l| !l.noiseless).enumerate() {
            let psd = crate::api::noise::thermal(cx.run.temp, l.ac_g(self.gmin, st));
            sink(k as u32, l.t[0], l.t[1], crate::api::noise::Psd::White(psd));
        }
    }
    /// `I(S1)` flows from the second terminal to the first (into the element at terminal 1).
    fn ac_probe(&self, _k: usize) -> crate::api::AcProbe {
        crate::api::AcProbe::Terminal(1)
    }
    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for l in &self.lanes {
            sink(l.inst, "I");
        }
    }

    /// Plain lanes: the conductance of the last load (gmin included) times the converged
    /// branch voltage; extended lanes: the law at the converged point with the last load's
    /// on/off state. A smooth plain lane at a `.op`/`.dc` point (phase DCOP) takes its
    /// conductance at the returned solution's control voltage instead of the last load's
    /// (as /LTspice 17.2.4 reports the law at the final point,
    /// probe tests/decks/core/opcur_sw_op.net KCL 1.3e-15 vs the last load's 1.1e-3 relative);
    /// a hard lane's state stays the last load's. **From the second terminal to the first**: LTspice's `I(S1)` has the
    /// opposite sign of the other two-terminal elements (devprobe sw_tran: `S1 a o1 ...`
    /// conducting from `a` at 1 V into `o1` reports -0.5 A).
    fn currents(&self, x: &[f64], st: &States, out: &mut [f64]) {
        for (o, l) in out.iter_mut().zip(&self.lanes) {
            let s = st.s0[l.st as usize];
            if let Some(f) = l.far {
                let v = x[l.t[0] as usize] - x[l.t[1] as usize];
                let v12 = x[l.t[0] as usize] - x[f as usize];
                let vc = x[l.t[2] as usize] - x[l.t[3] as usize];
                *o = -l.far_law(self.gmin, v, v12, vc, s > 0.5).i;
                continue;
            }
            if !l.plain {
                let v = x[l.t[0] as usize] - x[l.t[1] as usize];
                let vc = x[l.t[2] as usize] - x[l.t[3] as usize];
                *o = -l.ext(self.gmin, v, vc, s > 0.5).i;
                continue;
            }
            // the stamp conductance of the last load, rebuilt from its state: `g0 + gmin`
            // (smooth, state = g0) or the precomputed `1/R + gmin` of the state's position
            let g = if l.is_smooth() {
                if self.phase == Phase::DcOp {
                    let vc = x[l.t[2] as usize] - x[l.t[3] as usize];
                    l.sm.eval(vc).0 + self.gmin
                } else {
                    s + self.gmin
                }
            } else if s > 0.5 {
                l.g_on
            } else {
                l.g_off
            };
            *o = g * (x[l.t[1] as usize] - x[l.t[0] as usize]);
        }
    }

    /// FSSPEC-2 S1 inside the load: a hard switch whose state changes reports NONCON; a smooth
    /// switch reports a conductance change beyond reltol in `lin_fail`.
    fn lin_check(&self) -> bool {
        true
    }

    fn fn_test(&self) -> bool {
        true
    }

    fn convfail_insts(&self, sink: &mut dyn FnMut(InstId)) {
        for (l, &cf) in self.lanes.iter().zip(&self.cf) {
            if cf {
                sink(l.inst);
            }
        }
    }

    /// G5: a smooth plain switch whose conductance moved
    /// by more than a decade since the last accepted point (state `s` holds `g(Vc)` of the
    /// last load). LTspice accepts such switch transitions only above `0.9·h` (measured on
    /// an external deck and the public probe `tests/decks/devprobe/g5_switch`). Smooth lanes with Vser/Ilimit
    /// keep no conductance state and never report.
    fn g5_event(&self, _cx: &crate::api::StepCx, _x: &[f64], st: &States) -> bool {
        self.lanes.iter().any(|l| {
            if !(l.plain && l.is_smooth()) {
                return false;
            }
            let s = l.st as usize;
            let (g, gp) = (st.s0[s], st.hist[0][s]);
            g > G5_DECADE * gp || gp > G5_DECADE * g
        })
    }

    /// Driven-switch cut: a hard lane whose
    /// control pins include one of `outs`.
    fn xdrv_possible(&self, outs: &[UnknownId]) -> bool {
        self.lanes.iter().any(|l| l.driven_by(outs))
    }

    /// A hard lane controlled by one of `outs` changed its on/off state at the candidate (state
    /// `s` holds the hard state: `st.s0` the candidate's, `st.hist[0]` the last accepted point's).
    fn xdrv_switched(&self, st: &States, outs: &[UnknownId]) -> bool {
        self.lanes.iter().any(|l| {
            let s = l.st as usize;
            l.driven_by(outs) && (st.s0[s] > 0.5) != (st.hist[0][s] > 0.5)
        })
    }

    /// Free hard-switch cut of the step controller: the hard
    /// lanes no A-device output controls (those are the driven-switch cut's).
    fn xhard_mark(&mut self, outs: &[UnknownId]) -> bool {
        let mut any = false;
        for l in &mut self.lanes {
            l.xfree = l.law == Law::Hard && !l.driven_by(outs);
            any |= l.xfree;
        }
        any
    }

    /// A marked hard lane changed its on/off state at the candidate (state `s` as in
    /// [`Group::xdrv_switched`]).
    fn xhard_switched(&self, st: &States) -> bool {
        self.lanes.iter().any(|l| {
            let s = l.st as usize;
            l.xfree && (st.s0[s] > 0.5) != (st.hist[0][s] > 0.5)
        })
    }

    /// Inductor-current interruption cut (`.options fs_xhbe`): the
    /// on/off states of the marked hard lanes (collected once per run).
    fn xhard_states(&self, f: &mut dyn FnMut(StateId)) {
        for l in self.lanes.iter().filter(|l| l.xfree) {
            f(l.st);
        }
    }

    /// Hard-switch rule (`.options fs_xhard=2`): a
    /// marked hard lane's flip in a rejected attempt is not carried into the retry (the
    /// retry decides the crossing from the accepted state, as LTspice homes in on it).
    fn xhard_unlatch(&self, st: &mut States) -> bool {
        let mut any = false;
        for l in self.lanes.iter().filter(|l| l.xfree) {
            let s = l.st as usize;
            if (st.s0[s] > 0.5) != (st.hist[0][s] > 0.5) {
                st.s0[s] = st.hist[0][s];
                any = true;
            }
        }
        any
    }

    /// Switch-crossing location (`.options fs_swloc`)
    /// the control as the load sees it (`Lane::eval`: plain lanes the raw `V(c+) -
    /// V(c-)`, the others times `sign`), linear over the step; the threshold the flip
    /// crossed (`next_state`). A control already past it at `xn` (a hysteresis band left from
    /// the far side) gives 0; a candidate control that is not past it: see the trait.
    fn xhard_cross(
        &self,
        st: &States,
        xn: &[f64],
        x: &[f64],
        prev: Option<(&[f64], f64)>,
    ) -> Option<f64> {
        let mut best: Option<f64> = None;
        for l in self.lanes.iter().filter(|l| l.xfree) {
            let s = l.st as usize;
            let on = st.s0[s] > 0.5;
            if on == (st.hist[0][s] > 0.5) {
                continue;
            }
            let vc = |v: &[f64]| {
                let d = v[l.t[2] as usize] - v[l.t[3] as usize];
                if l.plain { d } else { l.sign * d }
            };
            let (c0, c1) = (vc(xn), vc(x));
            let w = if l.vh > 0.0 { l.vh } else { 0.0 };
            let thr = if on { l.vt + w } else { l.vt - w };
            // fraction of the step from the accepted control to the threshold
            let past = |c: f64| if on { c >= thr } else { c <= thr };
            let f = if past(c0) {
                0.0
            } else if past(c1) {
                ((thr - c0) / (c1 - c0)).clamp(0.0, 1.0)
            } else {
                match prev.map(|(xm, r)| c0 + (c0 - vc(xm)) * r) {
                    Some(ce) if past(ce) => ((thr - c0) / (ce - c0)).clamp(0.0, 1.0),
                    _ => 1.0,
                }
            };
            let f = if f.is_finite() { f } else { 0.0 };
            best = Some(best.map_or(f, |b| fs_spec::fmin(b, f)));
        }
        best
    }

    fn xcut_possible(&self) -> bool {
        self.lanes
            .iter()
            .any(|l| l.smooth_g(&[0.0; FAR_STATES as usize], 0).is_some())
    }

    /// Only smooth lanes predict ([`SwGroup::xpred_step`] skips the others), so the same set
    /// as [`Group::xcut_possible`].
    fn xpred_possible(&self) -> bool {
        self.xcut_possible()
    }

    /// Crossing cut of a smooth switch:
    /// a smooth switch (level 1 with Vh < 0, level 2 with Vh != 0) whose conductance moved by
    /// more than a decade ([`G5_DECADE`]) between the last accepted point and the candidate, on
    /// a step longer than [`SW_XCUT_FLOOR`]` * tstop`. Smooth switches have no crossing
    /// decision, so without this a step can jump the whole Roff -> Ron transition and place it
    /// up to a whole step early or late (`tests/decks/front/fe2/sw/tr_l2_xcut.net` and
    /// `tr_sm_xcut.net`: without the cut the clamped node's peak is 2.477 V on tr_l2_xcut
    /// against LTspice's 2.999 V, -17 %). The core retries at h/8, order 1, until
    /// the transition is resolved one decade per point (a continuous control) or the step
    /// reaches the floor (a control that jumps).
    fn xcut_event(&self, cx: &crate::api::StepCx, _x: &[f64], st: &States) -> bool {
        if !(cx.h > SW_XCUT_FLOOR * cx.run.tstop) {
            return false;
        }
        // every lane is tested (no short cut): each firing lane arms its prediction
        let mut cut = false;
        for (l, armed) in self.lanes.iter().zip(&self.xp_armed) {
            let s = l.st as usize;
            if let (Some(g), Some(gp)) = (l.smooth_g(st.s0, s), l.smooth_g(st.hist[0], s))
                && (g > G5_DECADE * gp || gp > G5_DECADE * g)
            {
                armed.set(true);
                cut = true;
            }
        }
        cut
    }

    /// Crossing-cut prediction (predicted form
    /// `.options fs_xpred`): records the accepted point's control of every smooth lane;
    /// for each lane whose crossing cut has fired in this phase (armed), extrapolates the
    /// control linearly from the last two accepted points and bounds the next step by the time
    /// at which the conductance would have moved [`SW_XPRED_DECADES`] decades
    /// ([`Lane::xpred_time`]): the transition is then crossed in steps that pass the cut's test
    /// instead of in solves that the cut rejects. Never below the cut's floor
    /// (`SW_XCUT_FLOOR * tstop`, where the cut is silent). Lanes that never cut, and so decks
    /// on which the cut never fires, are not bounded (their results are unchanged). Bound:
    /// one value per accepted point, no retry.
    fn xpred_step(&mut self, cx: &crate::api::StepCx, x: &[f64], _st: &States) -> f64 {
        let mut h = f64::INFINITY;
        for ((l, armed), hp) in self.lanes.iter().zip(&self.xp_armed).zip(&mut self.xp_hist) {
            if l.smooth_g(&[0.0; FAR_STATES as usize], 0).is_none() {
                continue;
            }
            let c = l.sign * (x[l.t[2] as usize] - x[l.t[3] as usize]);
            *hp = [hp[2], hp[3], cx.t, c];
            if armed.get() && hp[0] < hp[2] {
                let r = (hp[3] - hp[1]) / (hp[2] - hp[0]);
                if r != 0.0 && r.is_finite() {
                    h = fs_spec::fmin(h, l.xpred_time(c, r));
                }
            }
        }
        if h < f64::INFINITY {
            fs_spec::fmax(h, SW_XCUT_FLOOR * cx.run.tstop)
        } else {
            h
        }
    }

    fn consistency(&mut self, cx: &IterCx, x: &[f64], st: &mut States) -> Option<bool> {
        for l in &self.lanes {
            let s = l.st as usize;
            let xv = |u: UnknownId| x[u as usize];
            let vc = xv(l.t[2]) - xv(l.t[3]);
            if !l.plain {
                // hard state unchanged, then the current against the last load's linearization
                let on = l.law == Law::Hard
                    && next_state(l.sign * vc, l.vt, l.vh, l.prev_on(st.hist[0][s]));
                if l.law == Law::Hard && on != (st.s0[s] > 0.5) {
                    return Some(false);
                }
                let v = xv(l.t[0]) - xv(l.t[1]);
                let (ei, far_lin) = match l.far {
                    Some(f) => {
                        let v12 = xv(l.t[0]) - xv(f);
                        let e = l.far_law(self.gmin, v, v12, vc, on);
                        (e.i, st.s0[s + 8] * (v12 - st.s0[s + 9]))
                    }
                    None => (l.ext(self.gmin, v, vc, on).i, 0.0),
                };
                let i0 = st.s0[s + 3];
                let lin = i0
                    + st.s0[s + 4] * (v - st.s0[s + 6])
                    + st.s0[s + 5] * (vc - st.s0[s + 7])
                    + far_lin;
                let tol =
                    cx.step.run.reltol * fs_spec::fmax(ei.abs(), i0.abs()) + cx.step.run.abstol;
                if !((ei - lin).abs() <= tol) {
                    return Some(false);
                }
            } else if l.vh < 0.0 {
                // conductance only: the stamp is linear in v for fixed vc
                let (g1, _) = smooth(vc, l.vt, l.vh, l.ron, l.roff);
                let g0 = st.s0[s];
                let tol = cx.step.run.reltol * fs_spec::fmax(g1.abs(), g0.abs());
                if !((g1 - g0).abs() <= tol) {
                    return Some(false);
                }
            } else {
                let on = next_state(vc, l.vt, l.vh, l.prev_on(st.hist[0][s]));
                if on != (st.s0[s] > 0.5) {
                    return Some(false);
                }
            }
        }
        Some(true)
    }

    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.phase = cx.phase;
        // the crossing-cut prediction learns per phase (a new transient starts unarmed)
        for (a, hp) in self.xp_armed.iter().zip(&mut self.xp_hist) {
            a.set(false);
            *hp = [f64::NAN; 4];
        }
        self.defcon_gmin(cx.run.gmin);
    }

    /// G6 Def Con (LTspice probe q-dcsw): the gmin across the switch becomes
    /// `gmin * 2^(level+1)` in every state and law; the hard state rule is unchanged.
    fn defcon_gmin_vmax(&self, x: &[f64]) -> Option<f64> {
        let xv = |u: UnknownId| x[u as usize];
        let mut m = 0.0f64;
        for l in &self.lanes {
            // gmin across the switch terminals; with a series-L far end, n1 -> far
            m = fs_spec::fmax(m, (xv(l.t[0]) - xv(l.t[1])).abs());
            if let Some(f) = l.far {
                m = fs_spec::fmax(m, (xv(l.t[0]) - xv(f)).abs());
            }
        }
        Some(m)
    }

    fn defcon_gmin(&mut self, gmin: f64) {
        self.gmin = gmin;
        self.key_valid = false;
        for l in &mut self.lanes {
            if !l.nogmin {
                l.g_on = l.gr_on + self.gmin;
                l.g_off = l.gr_off + self.gmin;
            }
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
        let mut status = IterStatus::default();
        if tier == Tier::Ref {
            self.key_valid = false;
            for (i, l) in self.lanes.iter().enumerate() {
                let r = l.eval(self.gmin, cx, x, st);
                if r.stamp[..r.n].iter().any(|v| !v.is_finite()) {
                    return Err(EvalError {
                        inst: l.inst,
                        what: "switch stamp not finite",
                    });
                }
                l.write(&r, out, dec);
                status.noncon += r.noncon as u32;
                status.lin_fail += r.lin_fail as u32;
                self.cf[i] = l.fn_fail(&r, cx, x, &mut self.aff[i]);
                status.convfail += self.cf[i] as u32;
            }
            if cx.step.hb_load() {
                status.noncon = 0; // as below
            }
            return Ok(status);
        }
        // T1: lanes in instance order; a hit (inputs bitwise unchanged under the same step
        // key) writes no cell or decision (they hold its last evaluation's values) and writes
        // its recorded states again (`post`: the core may have rewritten state0 meanwhile).
        // The mode is part of the key: a non-FLOAT evaluation (no NONCON, previous state from
        // the history) is not described by its recorded inputs and must not be reused.
        let key = [
            cx.step.t.to_bits(),
            cx.step.h.to_bits(),
            self.gmin.to_bits(),
            (cx.mode.init == Init::Float) as u64,
        ];
        let skip_ok = cx.mode.init == Init::Float && self.key_valid && self.key == key;
        self.key = key;
        self.key_valid = true;
        let latch = cx.mode.phase == Phase::Tran && cx.mode.init == Init::Float;
        let float = cx.mode.init == Init::Float;
        let gmin = self.gmin;
        let mut ne = 0u32;
        for (i, l) in self.lanes.iter().enumerate() {
            let s = l.st as usize;
            if l.plain && !l.is_smooth() {
                // hard switch, inlined (the common case: a few compares and four stores);
                // exactly `Lane::eval`'s operations
                let (a, b) = (x[l.t[2] as usize], x[l.t[3] as usize]);
                let s0v = st.s0[s];
                let hv = if latch { 0.0 } else { st.hist[0][s] };
                let inp = [
                    a.to_bits(),
                    b.to_bits(),
                    s0v.to_bits(),
                    hv.to_bits(),
                    0,
                    0,
                    0,
                    0,
                    0,
                ];
                if !(skip_ok && self.have[i] && self.last[i] == inp) {
                    ne += 1;
                    let vc = a - b;
                    let prev = l.prev_on(if latch { s0v } else { hv });
                    let on = next_state(vc, l.vt, l.vh, prev);
                    let g = if on { l.g_on } else { l.g_off };
                    if !g.is_finite() {
                        self.key_valid = false;
                        return Err(EvalError {
                            inst: l.inst,
                            what: "switch stamp not finite",
                        });
                    }
                    out[l.cells[0] as usize] = g;
                    out[l.cells[1] as usize] = -g;
                    out[l.cells[2] as usize] = -g;
                    out[l.cells[3] as usize] = g;
                    st.s0[s] = if on { 1.0 } else { l.open };
                    dec.bits[l.dec as usize] = on;
                    dec.cross[l.dec as usize] = if l.vh > 0.0 {
                        if on {
                            vc - (l.vt - l.vh)
                        } else {
                            vc - (l.vt + l.vh)
                        }
                    } else {
                        vc - l.vt
                    };
                    self.last[i] = inp;
                    self.have[i] = true;
                    self.noncon[i] = float && (s0v > 0.5) != on;
                    self.post[i][0] = st.s0[s];
                } else {
                    st.s0[s] = self.post[i][0];
                }
            } else {
                // smooth and extended lanes: the shared spec function
                let inp = l.inputs(latch, x, st);
                // no reuse in an FSSPEC-2 S1 load (`lin_check`): the residual reads state0
                // values outside the record (extended: the last linearization), and after the
                // core rewrote state0 (S0 := S1 on a retried attempt) it is not 0
                if !(skip_ok && !cx.lin_check && self.have[i] && self.last[i] == inp) {
                    ne += 1;
                    let r = l.eval(gmin, cx, x, st);
                    if r.stamp[..r.n].iter().any(|v| !v.is_finite()) {
                        self.key_valid = false;
                        return Err(EvalError {
                            inst: l.inst,
                            what: "switch stamp not finite",
                        });
                    }
                    l.write(&r, out, dec);
                    self.last[i] = inp;
                    self.have[i] = true;
                    self.noncon[i] = r.noncon;
                    // a hit (below) is never a `lin_check` load: no residual
                    status.lin_fail += r.lin_fail as u32;
                    self.cf[i] = l.fn_fail(&r, cx, x, &mut self.aff[i]);
                    let ns = l.n_states();
                    self.post[i][..ns].copy_from_slice(&st.s0[s..s + ns]);
                } else {
                    let ns = l.n_states();
                    st.s0[s..s + ns].copy_from_slice(&self.post[i][..ns]);
                    // the inputs of the last load: its linearization is exact here
                    self.cf[i] = false;
                }
                status.convfail += self.cf[i] as u32;
            }
            status.noncon += self.noncon[i] as u32;
        }
        self.evald = (ne, self.lanes.len() as u32);
        if cx.step.hb_load() {
            status.noncon = 0; // no limiting: `.hb` takes only laws without a memory
        }
        Ok(status)
    }
}

/// Model parameters LTspice's SW reads, per level (probes `px_*`, `l2_lser_v`, fe2/elem
/// `sw_level1_eps`): numeric ones and flags (a bare word on the card is `Num(1)`).
const L1_NUM: &[&str] = &[
    "ron", "roff", "vt", "vh", "von", "voff", "ilimit", "vser", "level",
];
const L2_NUM: &[&str] = &[
    "ron", "roff", "vt", "vh", "ilimit", "vser", "epsilon", "level",
];
const L1_FLAGS: &[&str] = &["noiseless"];
const L2_FLAGS: &[&str] = &["noiseless", "oneway"];

/// Resolved SW model of one instance.
struct SwModel {
    law: Law,
    ron: f64,
    roff: f64,
    vt: f64,
    vh: f64,
    sign: f64,
    il: f64,
    vser: f64,
    l2: Level2,
    nogmin: bool,
}

fn resolve(mp: &[fs_ir::Param], gmin: f64, i: InstId) -> Result<SwModel, Decline> {
    let dec = |k: String, m: &str| Decline::new(k, Some(i), m.to_string());
    let level = match params::get(mp, "level") {
        None => 1.0,
        Some(Value::Num(l)) => *l,
        Some(_) => return Err(dec("lt:model:SW:level:nonnumeric".into(), "switch level")),
    };
    if level != 1.0 && level != 2.0 {
        // level=3 reads like level 1 for a sharp switch (px_level3_v), level=1.5 like level 2
        // (px_level15_v): not measured beyond that
        return Err(dec(
            "lt:model:SW:level".into(),
            "switch level other than 1 or 2",
        ));
    }
    let l2 = level == 2.0;
    let (nums, flags) = if l2 {
        (L2_NUM, L2_FLAGS)
    } else {
        (L1_NUM, L1_FLAGS)
    };
    for p in mp {
        let k = p.key.as_str();
        if nums.contains(&k) {
            if !matches!(p.value, Value::Num(v) if v.is_finite()) {
                return Err(dec(
                    format!("lt:model:SW:{k}:nonnumeric"),
                    "switch model parameter is not a number",
                ));
            }
        } else if flags.contains(&k) {
            if p.value != Value::Num(1.0) {
                return Err(dec(
                    format!("lt:model:SW:{k}:value"),
                    "switch model flag with a value",
                ));
            }
        } else if !l2 && k == "#nogmin" {
            // the front end's mark (see below)
        } else if !l2 && k == "lser" && p.value == Value::Num(0.0) {
            // no series inductance (px_noiseless_c S2)
        } else if l2 && k == "lser" && matches!(p.value, Value::Num(v) if v.is_finite()) {
            // level 2 ignores Lser (LTspice: "Unrecognized parameter"; probe l2_lser_v)
        } else {
            // Lser at level 1 other than the front end's series inductor (Lser > 0, see
            // fs-front elab: negative or non-numeric), epsilon/oneway/rload at level 1 and
            // Von/Voff/rload at level 2 (LTspice: "Unrecognized parameter")
            return Err(dec(format!("lt:model:SW:{k}"), "switch model parameter"));
        }
    }
    let n = |k: &str| params::num(mp, k);
    let vser = n("vser").unwrap_or(0.0);
    if l2 {
        let ron = n("ron").unwrap_or(1e-3);
        let roff = n("roff").unwrap_or(1e7);
        let vt = n("vt").unwrap_or(0.0);
        let vh = n("vh").unwrap_or(0.0);
        if !(ron > 0.0 && roff > 0.0) {
            return Err(dec("lt:model:SW:value".into(), "invalid Ron/Roff"));
        }
        if vh == 0.0 {
            return Err(dec("lt:model:SW:level2-vh".into(), "level=2 needs Vh != 0"));
        }
        let oneway = params::get(mp, "oneway").is_some();
        let law2 = Level2::new(
            vt,
            vh,
            ron,
            roff,
            n("ilimit"),
            vser,
            n("epsilon").unwrap_or(0.0),
            oneway,
        );
        if !(law2.a.is_finite() && law2.b.is_finite()) {
            return Err(dec("lt:model:SW:value".into(), "invalid Ron/Roff"));
        }
        return Ok(SwModel {
            law: Law::Level2,
            ron,
            roff,
            vt,
            vh,
            sign: 1.0,
            il: f64::INFINITY,
            vser,
            l2: law2,
            nogmin: false,
        });
    }
    let ron = n("ron").unwrap_or(1.0);
    let roff = n("roff").unwrap_or(1.0 / gmin);
    if !(ron > 0.0 && roff > 0.0 && ron.is_finite() && roff.is_finite()) {
        return Err(dec("lt:model:SW:value".into(), "invalid Ron/Roff/Vt/Vh"));
    }
    let (vt, vh, sign) = if n("von").is_some() || n("voff").is_some() {
        if vser != 0.0 {
            return Err(dec(
                "lt:model:SW:von:vser".into(),
                "Von/Voff with Vser (not measured)",
            ));
        }
        let l = crate::ctlswitch::Law::pspice(
            n("von").unwrap_or(1.0),
            n("voff").unwrap_or(0.0),
            ron,
            roff,
        );
        (l.vt, l.vh, l.sign)
    } else {
        (n("vt").unwrap_or(0.0), n("vh").unwrap_or(0.0), 1.0)
    };
    let il = match n("ilimit") {
        Some(l) if l != 0.0 => l.abs(),
        _ => f64::INFINITY,
    };
    let nogmin = n("#nogmin").is_some();
    if nogmin && !(vh >= 0.0 && sign == 1.0 && vser == 0.0 && il == f64::INFINITY) {
        return Err(dec("lt:model:SW:nogmin".into(), "not a plain switch"));
    }
    Ok(SwModel {
        law: if vh < 0.0 { Law::Smooth } else { Law::Hard },
        ron,
        roff,
        vt,
        vh,
        sign,
        il,
        vser,
        l2: Level2::new(0.0, 1.0, 1.0, 1.0, None, 0.0, 0.0, false),
        nogmin,
    })
}

impl DeviceKind for LtSwitch {
    fn key(&self) -> &'static str {
        "lt:model:SW"
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        let i = &ir.instances[inst as usize];
        i.kind == InstKind::LtSwitch
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let gmin = cx.run().gmin;
        let mut lanes = Vec::new();
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            params::check_known(&inst, i, &["#lser", "#ic", "#vopen"], "lt:inst:S")?;
            let mut mp = params::model_params(cx.circuit(), &inst).to_vec();
            if params::num(&inst.params, "#lser").is_some() {
                // the front end placed the model's Lser as a series inductor
                mp.retain(|p| p.key != "lser");
            }
            if let Some(m) = inst.model {
                let tn = &cx.circuit().models[m as usize].type_name;
                if tn != "sw" {
                    return Err(Decline::new(
                        format!("lt:model:S:{tn}"),
                        Some(i),
                        "not an SW model",
                    ));
                }
            }
            let m = resolve(&mp, gmin, i)?;
            let t = [
                inst.terminals[0],
                inst.terminals[1],
                inst.terminals[2],
                inst.terminals[3],
            ];
            let mut l = Lane::new(i, t, &m, gmin);
            // Lser with Ilimit/Vser: the front end appended the inductor's far end n2
            if let Some(&f) = inst.terminals.get(4) {
                if m.law == Law::Level2 || l.plain {
                    return Err(Decline::new(
                        "lt:model:SW:lser:far",
                        Some(i),
                        "SW Lser far-end law only for level 1 with Ilimit/Vser",
                    ));
                }
                l.far = Some(f);
                l.cells_far = [
                    cx.matrix(i, t[0], f, Class::Iter),
                    cx.matrix(i, t[1], f, Class::Iter),
                    cx.matrix(i, f, t[0], Class::Iter),
                    cx.matrix(i, f, f, Class::Iter),
                    cx.matrix(i, f, t[2], Class::Iter),
                    cx.matrix(i, f, t[3], Class::Iter),
                    cx.rhs(i, f, Class::Iter),
                ];
            }
            l.noiseless = params::get(&mp, "noiseless").is_some();
            l.vopen = params::get(&inst.params, "#vopen").is_some();
            if params::get(&inst.params, "#ic").is_some() {
                l.open = -1.0;
            }
            l.cells[..4].copy_from_slice(&[
                cx.matrix(i, t[0], t[0], Class::Iter),
                cx.matrix(i, t[0], t[1], Class::Iter),
                cx.matrix(i, t[1], t[0], Class::Iter),
                cx.matrix(i, t[1], t[1], Class::Iter),
            ]);
            if m.vh < 0.0 || !l.plain {
                l.cells[4..].copy_from_slice(&[
                    cx.matrix(i, t[0], t[2], Class::Iter),
                    cx.matrix(i, t[0], t[3], Class::Iter),
                    cx.matrix(i, t[1], t[2], Class::Iter),
                    cx.matrix(i, t[1], t[3], Class::Iter),
                    cx.rhs(i, t[0], Class::Iter),
                    cx.rhs(i, t[1], Class::Iter),
                ]);
            }
            l.st = cx.states(i, l.n_states() as u32);
            if m.law == Law::Hard {
                // crossing-only: a flip keeps the integration order (no G4 restart; module doc)
                l.dec = cx.crossing(i);
                // the hysteresis memory survives a rejected attempt (module doc)
                if m.vh > 0.0 {
                    cx.latch(i, l.st);
                }
            }
            // kinks: the current limit (level 1) and the one-way knee (level-1 smooth with
            // Vser, level-2 one-way without epsilon; with epsilon the knee is C1)
            if !l.plain && m.law != Law::Level2 && m.il.is_finite() {
                l.dec_clamp = Some(cx.decision(i));
            }
            if l.oneway || (m.law == Law::Level2 && m.l2.oneway && !(m.l2.eps > 0.0)) {
                l.dec_dir = Some(cx.decision(i));
            }
            lanes.push(l);
        }
        let n = lanes.len();
        Ok(Some(Box::new(SwGroup {
            evald: (0, 0),
            lanes,
            gmin,
            key: [0; 4],
            key_valid: false,
            last: vec![[0; 9]; n],
            have: vec![false; n],
            noncon: vec![false; n],
            aff: vec![[0.0; 3]; n],
            cf: vec![false; n],
            post: vec![[0.0; FAR_STATES as usize]; n],
            phase: Phase::Tran,
            xp_armed: (0..n).map(|_| std::cell::Cell::new(false)).collect(),
            xp_hist: vec![[f64::NAN; 4]; n],
        })))
    }
}

#[cfg(test)]
#[path = "switch_tests.rs"]
mod tests;
