//! The MOS1 group on the lane framework (`crate::lanes`, README "Lane framework"): one generic
//! kernel; T0 runs it at width 1 without skipping, T1 at width 1 with exact skipping (2-lane
//! chunks measured slower, see `eval_iter`; every width gives the same bits). Per evaluation: (1) the exact-skip
//! test; (2) the convergence test and limiting per active lane (scalar, into per-position
//! scratch); (3) per chunk the junctions, channel, junction charges, intrinsic (TOX) charges,
//! integration and the dense stamp as vectors, then the chunk's lanes committed in lane order.
//! The lane functions below are the scalar spec functions of `mod.rs` with the same operations
//! (branches on lane values become selects of both arms; expensive arms are computed only if a
//! lane of the chunk takes them); `kernel_tests` checks them against the scalar functions.
//!
//! Like `mod.rs`, this code is transcribed from Berkeley SPICE3 / ngspice (`mos1load.c`,
//! `mos1temp.c`, `mos1set.c`, `mos1conv.c`; authors T. L. Quarles 1985 and the ngspice team),
//! changed where LTspice probes differ:
//!
//!   Copyright (c) 1985-1993 The Regents of the University of California. All rights reserved.
//!   Redistribution and use in source and binary forms, with or without modification, are
//!   permitted provided that the following conditions are met: (1) redistributions of source
//!   code must retain the above copyright notice, this list of conditions and the following
//!   disclaimer; (2) redistributions in binary form must reproduce the above copyright notice,
//!   this list of conditions and the following disclaimer in the documentation and/or other
//!   materials provided with the distribution; (3) neither the name of the University nor the
//!   names of its contributors may be used to endorse or promote products derived from this
//!   software without specific prior written permission. THIS SOFTWARE IS PROVIDED BY THE
//!   REGENTS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
//!   LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
//!   ARE DISCLAIMED. IN NO EVENT SHALL THE REGENTS OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT,
//!   INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES ARISING IN ANY WAY OUT
//!   OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

use fs_ir::{InstId, Method, UnknownKind};
use fs_spec::limit::{fetlim, limvds, pnjlim};

use super::{B, DP, G, MAX_EXP_ARG, Mos1Params, QM_K1, QM_VFB, SP};
use super::{
    N_STATES, S_CBD, S_CBS, S_CD, S_GBD, S_GBS, S_GDS, S_GM, S_GMBS, S_IQB, S_IQBD, S_IQBS, S_IQD,
    S_IQG, S_IQS, S_MODE, S_QB, S_QBD, S_QBS, S_QD, S_QG, S_QS, S_VBD, S_VBS, S_VDS, S_VGS, S_VON,
};
use crate::api::{
    CellId, Class, DISCARD, DecisionId, Decisions, Decline, EvalError, Group, Init, IterCx,
    IterStatus, Phase, PhaseCx, PlanCx, States, Tier,
};
use crate::lanes::{self, Chunk, Lanes, S1};

crate::lane_table! {
    /// Per-instance MOS1 constants (type frame) as the kernel reads them; derived values are
    /// computed once with the operations the scalar spec performs per evaluation
    /// (`tvbi*typ`, `sqrt(tphi)`, `1 - mj`, `f3/2`), so they carry the same bits.
    pub struct Mos1K / Mos1KL {
        typ, vt, tvbi_typ, tphi, sqrt_tphi, gamma, lambda, beta, oxide_cap, m,
        source_sat, drain_sat,
        cbd, cbdsw, cbs, cbssw, mj, mjsw, one_mj, one_mjsw, tbulkpot, tdepcap,
        f2d, f3d, f3d_2, f4d, f2s, f3s, f3s_2, f4s,
    }
}

impl Mos1K {
    pub fn of(p: &Mos1Params) -> Mos1K {
        Mos1K {
            typ: p.typ,
            vt: p.vt,
            tvbi_typ: p.tvbi * p.typ,
            tphi: p.tphi,
            sqrt_tphi: fs_libm::sqrt(p.tphi),
            gamma: p.gamma,
            lambda: p.lambda,
            beta: p.beta,
            oxide_cap: p.oxide_cap,
            m: p.m,
            source_sat: p.source_sat,
            drain_sat: p.drain_sat,
            cbd: p.cbd,
            cbdsw: p.cbdsw,
            cbs: p.cbs,
            cbssw: p.cbssw,
            mj: p.mj,
            mjsw: p.mjsw,
            one_mj: 1.0 - p.mj,
            one_mjsw: 1.0 - p.mjsw,
            tbulkpot: p.tbulkpot,
            tdepcap: p.tdepcap,
            f2d: p.f2d,
            f3d: p.f3d,
            f3d_2: p.f3d / 2.0,
            f4d: p.f4d,
            f2s: p.f2s,
            f3s: p.f3s,
            f3s_2: p.f3s / 2.0,
            f4s: p.f4s,
        }
    }
}

/// [`super::Channel`] per lane: (cdrain, gm, gds, gmbs, von, vgst).
pub struct ChannelL<L: Lanes> {
    pub cdrain: L::F,
    pub gm: L::F,
    pub gds: L::F,
    pub gmbs: L::F,
    pub von: L::F,
    pub vgst: L::F,
}

/// [`super::channel`] per lane.
#[inline(always)]
pub fn channel_l<L: Lanes>(r: &Mos1KL<L>, vgs: L::F, vds: L::F, vbs: L::F) -> ChannelL<L> {
    let zero = L::splat(0.0);
    let one = L::splat(1.0);
    let fwd = L::ge(vds, zero);
    let mode = L::sel(fwd, one, L::splat(-1.0));
    let vbd = vbs - vds;
    let vgd = vgs - vds;
    let vbx = L::sel(fwd, vbs, vbd);
    let s = r.sqrt_tphi();
    let neg = L::le(vbx, zero);
    let sarg = L::sel(
        neg,
        L::sqrt(L::sel(neg, r.tphi() - vbx, one)),
        L::fmax(zero, s - vbx / (s + s)),
    );
    let gamma = r.gamma();
    let von = r.tvbi_typ() + gamma * sarg;
    let vgst = L::sel(fwd, vgs, vgd) - von;
    let arg = L::sel(L::le(sarg, zero), zero, gamma / (sarg + sarg));
    let on = L::gt(vgst, zero);
    let (cdrain, gm, gds) = lanes::region::<L, _>(
        on,
        || {
            let vdsm = vds * mode;
            let (beta, lambda) = (r.beta(), r.lambda());
            let betap = beta * (one + lambda * vdsm);
            let half = L::splat(0.5);
            let sat = L::le(vgst, vdsm);
            let cd_s = betap * vgst * vgst * half;
            let gm_s = betap * vgst;
            let gds_s = lambda * beta * vgst * vgst * half;
            let cd_l = betap * vdsm * (vgst - half * vdsm);
            let gm_l = betap * vdsm;
            let gds_l = betap * (vgst - vdsm) + lambda * beta * vdsm * (vgst - half * vdsm);
            (
                L::sel0(on, L::sel(sat, cd_s, cd_l)),
                L::sel0(on, L::sel(sat, gm_s, gm_l)),
                L::sel0(on, L::sel(sat, gds_s, gds_l)),
            )
        },
        || (zero, zero, zero),
    );
    let gmbs = L::sel0(on, gm * arg);
    ChannelL {
        cdrain,
        gm,
        gds,
        gmbs,
        von,
        vgst,
    }
}

/// [`super::junction`] per lane.
#[inline(always)]
pub fn junction_l<L: Lanes>(sat: L::F, vt: L::F, gmin: L::F, v: L::F) -> (L::F, L::F) {
    junction_e::<L>(
        sat,
        vt,
        gmin,
        v,
        L::exp(L::fmin(L::splat(MAX_EXP_ARG), v / vt)),
    )
}

/// [`junction_l`] from its exponential `e = exp(min(709, v/vt))`.
#[inline(always)]
pub fn junction_e<L: Lanes>(sat: L::F, vt: L::F, gmin: L::F, v: L::F, e: L::F) -> (L::F, L::F) {
    (sat * (e - L::splat(1.0)) + gmin * v, sat * e / vt + gmin)
}

/// `pw(m)` of [`super::jct_charge`] per lane: `1/sqrt(arg)` where `m == 0.5`, else
/// `exp(-m*log(arg))`; only for the lanes in `on` (others: 0), each form only if a lane needs it.
#[inline(always)]
fn pw_l<L: Lanes>(on: L::M, m: L::F, arg: L::F) -> L::F {
    let one = L::splat(1.0);
    let half = L::eq(m, L::splat(0.5));
    let sq = L::mand(on, half);
    let ex = L::mand(on, L::mnot(half));
    let a = lanes::region::<L, _>(
        sq,
        || L::sel0(sq, one / L::sqrt(L::sel(sq, arg, one))),
        || L::splat(0.0),
    );
    lanes::region::<L, _>(
        ex,
        || L::sel(ex, L::exp(-m * L::log(L::sel(ex, arg, one))), a),
        || a,
    )
}

/// [`super::jct_charge`] per lane: `drain` selects the drain-side constants.
#[inline(always)]
pub fn jct_charge_l<L: Lanes>(r: &Mos1KL<L>, v: L::F, drain: bool) -> (L::F, L::F) {
    let (cz, czsw, f2, f3, f3_2, f4) = if drain {
        (r.cbd(), r.cbdsw(), r.f2d(), r.f3d(), r.f3d_2(), r.f4d())
    } else {
        (r.cbs(), r.cbssw(), r.f2s(), r.f3s(), r.f3s_2(), r.f4s())
    };
    let zero = L::splat(0.0);
    let one = L::splat(1.0);
    let none = L::mand(L::eq(cz, zero), L::eq(czsw, zero));
    let below = L::mand(L::mnot(none), L::lt(v, r.tdepcap()));
    let above = L::mand(L::mnot(none), L::mnot(L::lt(v, r.tdepcap())));
    let (qb, cb) = lanes::region::<L, _>(
        below,
        || {
            let tb = r.tbulkpot();
            let arg = one - v / tb;
            let sarg = pw_l::<L>(below, r.mj(), arg);
            let sargsw = pw_l::<L>(below, r.mjsw(), arg);
            let q = tb
                * (cz * (one - arg * sarg) / r.one_mj()
                    + czsw * (one - arg * sargsw) / r.one_mjsw());
            (q, cz * sarg + czsw * sargsw)
        },
        || (zero, zero),
    );
    let (qa, ca) = lanes::region::<L, _>(
        above,
        || (f4 + v * (f2 + v * f3_2), f2 + f3 * v),
        || (zero, zero),
    );
    (
        L::sel(below, qb, L::sel0(above, qa)),
        L::sel(below, cb, L::sel0(above, ca)),
    )
}

/// [`super::Intrinsic`] per lane (charges and the transient Jacobian `d`).
pub struct IntrinsicL<L: Lanes> {
    pub q: [L::F; 3],
    pub d: [[L::F; 3]; 3],
}

/// [`super::intrinsic`] per lane: the four regions with selects, each region only if a lane
/// of the chunk is in it.
#[inline(always)]
#[allow(clippy::needless_range_loop)]
pub fn intrinsic_l<L: Lanes>(phi: L::F, vgs: L::F, vds: L::F, vbs: L::F) -> IntrinsicL<L> {
    let zero = L::splat(0.0);
    let one = L::splat(1.0);
    let half = L::splat(0.5);
    let k1 = L::splat(QM_K1);
    let vfb = L::splat(QM_VFB);
    let clamped = L::gt(vbs, zero);
    let vpb = L::sel(clamped, phi, phi - vbs);
    let s = L::sqrt(vpb);
    let den = L::splat(1.744) + L::splat(0.8364) * vpb;
    let gfac = one - one / den;
    let a = one + half * k1 * gfac / s;
    let vth0 = vfb + phi + k1 * s;
    let ds = half / s;
    let dg = L::splat(0.8364) / (den * den);
    let da = half * k1 * (dg * s - gfac * ds) / vpb;
    let dvth = k1 * ds;
    let vgbvfb = vgs - vbs - vfb;
    let z3 = [zero; 3];
    let acc = L::lt(vgbvfb, zero);
    let dep = L::mand(L::mnot(acc), L::lt(vgs, vth0));
    let inv = L::mand(L::mnot(acc), L::mnot(L::lt(vgs, vth0)));
    let vgst = vgs - vth0;
    let tri = L::mand(inv, L::lt(vds, vgst / a));
    let sat = L::mand(inv, L::mnot(L::lt(vds, vgst / a)));
    // per region: (q, dgs, dds, dgb, dpb)
    type R<L> = ([<L as Lanes>::F; 3], [[<L as Lanes>::F; 3]; 4]);
    let pick = |m: L::M, x: R<L>, y: R<L>| -> R<L> {
        let mut q = y.0;
        let mut d = y.1;
        for k in 0..3 {
            q[k] = L::sel(m, x.0[k], y.0[k]);
            for j in 0..4 {
                d[j][k] = L::sel(m, x.1[j][k], y.1[j][k]);
            }
        }
        (q, d)
    };
    let mut res: R<L> = ([zero; 3], [z3; 4]);
    // accumulation
    res = lanes::region::<L, _>(
        acc,
        || {
            let x: R<L> = ([vgbvfb, -vgbvfb, zero], [z3, z3, [one, -one, zero], z3]);
            pick(acc, x, res)
        },
        || res,
    );
    // depletion
    res = lanes::region::<L, _>(
        dep,
        || {
            let k2 = k1 * k1;
            let r = L::sqrt(one + L::splat(4.0) * vgbvfb / k2);
            let qg = half * k2 * (r - one);
            let c = one / r;
            let x: R<L> = ([qg, -qg, zero], [z3, z3, [c, -c, zero], z3]);
            pick(dep, x, res)
        },
        || res,
    );
    // triode
    res = lanes::region::<L, _>(
        tri,
        || {
            let arg1 = a * vds;
            let arg2 = vgst - half * arg1;
            let argl5 = arg1 / arg2;
            let argl7 = argl5 / L::splat(12.0);
            let arg3 = vds - arg1;
            let d_arg1 = [zero, a, vds * da];
            let d_arg2 = [one, -half * a, -dvth - half * vds * da];
            let d_arg3 = [zero, one - a, -vds * da];
            let d_vgst = [one, zero, -dvth];
            let d_vth = [zero, zero, dvth];
            let mut dl5 = z3;
            for k in 0..3 {
                dl5[k] = (d_arg1[k] - argl5 * d_arg2[k]) / arg2;
            }
            let qg = vgs - vfb - phi - half * vds + vds * argl7;
            let qb = -vth0 + vfb + phi + half * arg3 - arg3 * argl7;
            let qd = -(half * vgst - L::splat(0.75) * arg1 + L::splat(0.125) * arg1 * argl5);
            let mut dq = [z3; 3];
            for k in 0..3 {
                let dl7 = dl5[k] / L::splat(12.0);
                dq[0][k] = vds * dl7;
                dq[1][k] = -d_vth[k] + (half - argl7) * d_arg3[k] - arg3 * dl7;
                dq[2][k] = -(half * d_vgst[k] - L::splat(0.75) * d_arg1[k]
                    + L::splat(0.125) * (d_arg1[k] * argl5 + arg1 * dl5[k]));
            }
            dq[0][0] = dq[0][0] + one;
            dq[0][1] = dq[0][1] + (-half + argl7);
            let mut dgs = z3;
            let mut dds = z3;
            let mut dpb = z3;
            for k in 0..3 {
                dgs[k] = dq[k][0];
                dds[k] = dq[k][1];
                dpb[k] = dq[k][2];
            }
            let x: R<L> = ([qg, qb, qd], [dgs, dds, z3, dpb]);
            pick(tri, x, res)
        },
        || res,
    );
    // saturation
    res = lanes::region::<L, _>(
        sat,
        || {
            let a1 = one / (L::splat(3.0) * a);
            let da1 = -a1 * da / a;
            let qg = vgs - vfb - phi - vgst * a1;
            let qb = vfb + phi - vth0 + (one - a) * vgst * a1;
            let dgs = [one - a1, (one - a) * a1, zero];
            let dpb = [
                dvth * a1 - vgst * da1,
                -dvth - da * vgst * a1 - (one - a) * dvth * a1 + (one - a) * vgst * da1,
                zero,
            ];
            let x: R<L> = ([qg, qb, zero], [dgs, z3, z3, dpb]);
            pick(sat, x, res)
        },
        || res,
    );
    let (q, [dgs, dds, dgb, dpb]) = res;
    let mut d = [z3; 3];
    for k in 0..3 {
        d[k][0] = dgs[k] + dgb[k];
        d[k][1] = dds[k];
        d[k][2] = L::sel(clamped, -dgb[k], -dgb[k] - dpb[k]);
    }
    IntrinsicL { q, d }
}

// ------------------------------------------------------------------ the group

/// One MOS1 as the kernel reads it.
struct M1Lane {
    k: Mos1K,
    /// d', g, s', b.
    u: [u32; 4],
    st: u32,
    dec: [DecisionId; 3],
    /// ITER: 16 matrix cells row-major over (d', g, s', b), then 4 RHS cells.
    cells: [CellId; 20],
    has_jq: bool,
    /// Charges on the g, d', s', b states: TOX, or `gd`.
    tox: bool,
    gd: Option<super::GateDrain>,
    off: bool,
    /// Limiting: vcrits, `typ*tvto`, instance `ic` (real frame).
    source_vcrit: f64,
    drain_vcrit: f64,
    tvto: f64,
    ic: [f64; 3],
}

/// Inputs of the exact-skip test: x at the four nodes and the whole state0 slice (main's key,
/// kept as is so the pending skip fixes on other branches apply unchanged; merge-p3).
const N_IN: usize = 4 + N_STATES;

/// Exact-skip record of one lane: inputs and every state of its last evaluation and its flags
/// (cells and decisions stay in the core's arrays).
struct Rec {
    last_in: [u64; N_IN],
    have: bool,
    st_out: [f64; N_STATES],
    noncon: bool,
    convfail: bool,
    /// FSSPEC-2 S1: the intrinsic-charge residual failed (meaningful only if `lin_chk`: the
    /// evaluation ran with `IterCx::lin_check`).
    lin_fail: bool,
    lin_chk: bool,
    /// Step generation of the lane's last evaluation (bypass; 0: none).
    step_gen: u64,
    /// Bypass: the last evaluation's ITER cells and decisions (kept only while bypass is on;
    /// T0 poisons the cells before every load, so a bypass writes them again).
    stamp: [f64; 20],
    dec: [(bool, f64); 3],
}

/// Per-position scratch (sized n + MAX_N).
struct Scratch {
    vbs: Vec<f64>,
    vgs: Vec<f64>,
    vds: Vec<f64>,
    noncon: Vec<bool>,
}

pub(super) struct Mos1Group {
    /// `(evaluated, total)` lanes of the last load (diagnostic, `Group::eval_lanes`).
    evald: (u32, u32),
    lanes: Vec<M1Lane>,
    inst: Vec<InstId>,
    p: Vec<Mos1Params>,
    /// CONST: (d,d) (d,d') (d',d) (d',d') (s,s) (s,s') (s',s) (s',s'), RDS: (d',d') (d',s') (s',d') (s',s').
    rcells: Vec<[CellId; 12]>,
    /// External d, s (noise of the series resistances).
    ext: Vec<[u32; 2]>,
    /// Terminal probes: declared overlap capacitors (g-s', g-d', g-b),
    /// AC forms, and the small-signal stamp `(G, C)` over (d', g, s', b) of the last
    /// `ac_load`.
    ovl: Vec<[bool; 3]>,
    acp: Vec<[crate::api::AcProbe; 4]>,
    acm: Vec<[[[f64; 4]; 4]; 2]>,
    rec: Vec<Rec>,
    act: Vec<u32>,
    sc: Scratch,
    phase: Phase,
    key: [u64; 10],
    key_valid: bool,
    gmin: f64,
    reltol: f64,
    abstol: f64,
    // bypass (`RunCx::bypass`)
    vntol: f64,
    /// Step generation: advanced whenever the step key changes, so a record with this
    /// generation was evaluated at the same time point, step and coefficients (this attempt).
    step_gen: u64,
    /// Bypassed lane loads and evaluated lanes while bypass was on.
    n_byp: u64,
    n_eval: u64,
    /// Bypass is on in this load's phase (records keep their cells and decisions).
    keep: bool,
    /// The grouping-time group has at least `fs_spec::guards::BYPASS_MIN_LANES` lanes
    /// (`PlanCx::group_insts`, so MT-1 chunking does not change results); smaller groups
    /// never bypass.
    byp_big: bool,
}

/// Charge history of a bypassed lane (as BSIM3's `Lane::byp_charges`): the
/// record's states hold the charges at its voltages; left there, the next step integrates from
/// `q(v_rec)` instead of `q(v)`, a systematic capacitive current error `ag0 * C * (v - v_rec)`
/// per step. The junction and intrinsic charges become first-order exact at the actual
/// voltages, `q + C (v - v_rec)` (C: `jct_charge` and `intrinsic_charges` at the record's
/// voltages, as the S1 check linearizes them), and their currents `iq + ag0 C (v - v_rec)`
/// (`integrate` and the flat-charge rule are linear in `q0` with coefficient `ag0`). Voltages,
/// DC currents and the stamp stay the record's. A zero change keeps the record's bits (T1's
/// exact skip restores them unchanged; -0.0 + 0.0 would flip a sign).
fn byp_charges(p: &Mos1Params, l: &M1Lane, r: &Rec, s0: &mut [f64], x: &[f64], ag0: f64) {
    // dv against the record's node voltages by the same formula (identical x: dv = 0 exactly,
    // as T1's exact skip; the stored S_V* went through the limiting arithmetic)
    let typ = l.k.typ;
    let raw = |v: &dyn Fn(usize) -> f64| {
        [
            typ * (v(3) - v(SP)),
            typ * (v(G) - v(SP)),
            typ * (v(DP) - v(SP)),
        ]
    };
    let now = raw(&|k| x[l.u[k] as usize]);
    let rec = raw(&|k| f64::from_bits(r.last_in[k]));
    let (dvbs, dvgs, dvds) = (now[0] - rec[0], now[1] - rec[1], now[2] - rec[2]);
    if l.has_jq {
        let (_, capbd) = super::jct_charge(p, s0[S_VBD], true);
        let (_, capbs) = super::jct_charge(p, s0[S_VBS], false);
        let dqbd = capbd * (dvbs - dvds);
        let dqbs = capbs * dvbs;
        for (q, iq, dq) in [(S_QBD, S_IQBD, dqbd), (S_QBS, S_IQBS, dqbs)] {
            if dq != 0.0 {
                s0[q] += dq;
                s0[iq] += ag0 * dq;
            }
        }
    }
    if l.tox {
        let (_, c0) =
            super::intrinsic_charges(p, s0[S_MODE], s0[S_VGS], s0[S_VDS], s0[S_VBS], s0[S_VBD]);
        // rows and columns (d', g, s', b), voltages relative to s'
        let dv = [dvds, dvgs, 0.0, dvbs];
        for (row, (q, iq)) in [(S_QD, S_IQD), (S_QG, S_IQG), (S_QS, S_IQS), (S_QB, S_IQB)]
            .into_iter()
            .enumerate()
        {
            let mut dq = 0.0;
            for col in 0..4 {
                dq += c0[row][col] * dv[col];
            }
            if dq != 0.0 {
                s0[q] += dq;
                s0[iq] += ag0 * dq;
            }
        }
    }
}

/// Bypass test (within an attempt, FLOAT loads from iteration 2): the lane's
/// last evaluation (`r`, this step generation, neither limited nor CONVFAIL) is reused whole
/// (states, cells, decisions: a frozen linearization) when each raw kernel input moved from
/// that evaluation's voltages by at most `kappa * (reltol * max(|v|, |v_rec|) + vntol)` and
/// the bound on the DC current change `2 * max|dv| * sum|g|` is within
/// `reltol * sum|i| + abstol` (SPICE3's bypass criteria, `kappa` = `RunCx::bypass`).
#[inline]
fn bypass_ok(g: (f64, f64, f64, u64), l: &M1Lane, r: &Rec, x: &[f64], kappa: f64) -> bool {
    let (reltol, abstol, vntol, step_gen) = g;
    if r.step_gen != step_gen || r.noncon || r.convfail {
        return false;
    }
    let typ = l.k.typ;
    let xv = |k: usize| x[l.u[k] as usize];
    let raw = [
        typ * (xv(3) - xv(SP)),
        typ * (xv(G) - xv(SP)),
        typ * (xv(DP) - xv(SP)),
    ];
    let o = &r.st_out;
    let rec = [o[S_VBS], o[S_VGS], o[S_VDS]];
    let mut dv = 0.0f64;
    for (v, p) in raw.into_iter().zip(rec) {
        let d = (v - p).abs();
        if !(d <= kappa * (reltol * fs_spec::fmax(v.abs(), p.abs()) + vntol)) {
            return false;
        }
        dv = fs_spec::fmax(dv, d);
    }
    let gsum = o[S_GM].abs() + o[S_GDS].abs() + o[S_GMBS].abs() + o[S_GBD].abs() + o[S_GBS].abs();
    let isum = o[S_CD].abs() + o[S_CBS].abs() + o[S_CBD].abs();
    if !(2.0 * dv * gsum <= reltol * isum + abstol) {
        return false;
    }
    // the device's own CONVFAIL test of the record's linearization at these voltages (a lane
    // it fails must be evaluated: its next test then sees the new linearization)
    let ld = [
        o[S_VBS], o[S_VBD], o[S_VGS], o[S_VDS], o[S_MODE], o[S_CD], o[S_CBS], o[S_CBD], o[S_GM],
        o[S_GDS], o[S_GMBS], o[S_GBD], o[S_GBS],
    ];
    !conv_fail(
        (reltol, abstol),
        &ld,
        raw[0],
        raw[0] - raw[2],
        raw[1],
        raw[2],
        o[S_CD],
        o[S_CBS] + o[S_CBD],
    )
}

/// CONVFAIL (FLOAT only): SPICE3's `cdhat`/`cbhat` prediction from the previous load `o`
/// (`[vbs, vbd, vgs, vds, mode, cd, cbs, cbd, gm, gds, gmbs, gbd, gbs]`) at this load's
/// (limited) voltages, against this load's drain current `cd` and bulk current `cb`.
#[allow(clippy::too_many_arguments)]
#[inline]
fn conv_fail(
    tol: (f64, f64),
    o: &[f64; 13],
    vbs: f64,
    vbd: f64,
    vgs: f64,
    vds: f64,
    cd: f64,
    cb: f64,
) -> bool {
    let [
        vbs0,
        vbd0,
        vgs0,
        vds0,
        mode0,
        cd0,
        cbs0,
        cbd0,
        gm0,
        gds0,
        gmbs0,
        gbd0,
        gbs0,
    ] = *o;
    let (reltol, abstol) = tol;
    let delvbs = vbs - vbs0;
    let delvbd = vbd - vbd0;
    let delvgs = vgs - vgs0;
    let delvds = vds - vds0;
    let delvgd = (vgs - vds) - (vgs0 - vds0);
    let cdhat = if mode0 >= 0.0 {
        cd0 - gbd0 * delvbd + gmbs0 * delvbs + gm0 * delvgs + gds0 * delvds
    } else {
        cd0 - (gbd0 - gmbs0) * delvbd - gm0 * delvgd + gds0 * delvds
    };
    let tol = reltol * fs_spec::fmax(cdhat.abs(), cd.abs()) + abstol;
    if !((cdhat - cd).abs() < tol) {
        return true;
    }
    let cbhat = cbs0 + cbd0 + gbd0 * delvbd + gbs0 * delvbs;
    let tol = reltol * fs_spec::fmax(cbhat.abs(), cb.abs()) + abstol;
    !((cbhat - cb).abs() <= tol)
}

/// Limited (vbs, vgs, vds) of this iteration and NONCON (mode rules of mos1load.c).
#[inline]
fn limited(l: &M1Lane, cx: &IterCx, st: &States, raw: [f64; 3]) -> ([f64; 3], bool) {
    let s = l.st as usize;
    let typ = l.k.typ;
    let init = cx.mode.init;
    let [raw_vbs, raw_vgs, raw_vds] = raw;
    let mut check = false;
    let mut limited = false;
    let v = match init {
        Init::Jct if !l.off => {
            let (mut vds, mut vgs, mut vbs) = (typ * l.ic[0], typ * l.ic[1], typ * l.ic[2]);
            if vds == 0.0 && vgs == 0.0 && vbs == 0.0 {
                vbs = -1.0;
                vgs = typ * l.tvto;
                vds = 0.0;
            }
            [vbs, vgs, vds]
        }
        Init::Jct => [0.0, 0.0, 0.0],
        Init::Fix if l.off => [0.0, 0.0, 0.0],
        _ => {
            // previous load: state0 within an attempt; the accepted point's (hist[0]) at the
            // first iteration of a step (INITTRAN/INITPRED)
            let h = if matches!(init, Init::Pred | Init::Tran) {
                &st.hist[0][s..s + N_STATES]
            } else {
                &st.s0[s..s + N_STATES]
            };
            let [pvbs, pvbd, pvgs, pvds, von] = [h[S_VBS], h[S_VBD], h[S_VGS], h[S_VDS], h[S_VON]];
            let (mut vbs, mut vgs, mut vds) = if init == Init::Pred {
                let xf = cx.step.h / cx.step.delta_old[1];
                let (h1, h2) = (&st.hist[0][s..s + N_STATES], &st.hist[1][s..s + N_STATES]);
                (
                    (1.0 + xf) * h1[S_VBS] - xf * h2[S_VBS],
                    (1.0 + xf) * h1[S_VGS] - xf * h2[S_VGS],
                    (1.0 + xf) * h1[S_VDS] - xf * h2[S_VDS],
                )
            } else {
                (raw_vbs, raw_vgs, raw_vds)
            };
            let mut vbd = vbs - vds;
            let mut vgd = vgs - vds;
            let vgdo = pvgs - pvds;
            if pvds >= 0.0 {
                let (v, l1) = fetlim(vgs, pvgs, von);
                vgs = v;
                vds = vgs - vgd;
                let (v, l2) = limvds(vds, pvds);
                vds = v;
                limited |= l1 | l2;
            } else {
                let (v, l1) = fetlim(vgd, vgdo, von);
                vgd = v;
                vds = vgs - vgd;
                let (v, l2) = limvds(-vds, -pvds);
                vds = -v;
                vgs = vgd + vds;
                limited |= l1 | l2;
            }
            if vds >= 0.0 {
                let (v, c) = pnjlim(vbs, pvbs, l.k.vt, l.source_vcrit);
                vbs = v;
                check = c;
            } else {
                let (v, c) = pnjlim(vbd, pvbd, l.k.vt, l.drain_vcrit);
                vbd = v;
                check = c;
                vbs = vbd + vds;
            }
            [vbs, vgs, vds]
        }
    };
    (v, (check || limited) && !(l.off && init == Init::Fix))
}

impl Mos1Group {
    fn step_key(cx: &IterCx, gmin: f64) -> [u64; 10] {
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
            s.delta_old[1].to_bits(),
            // only a FLOAT evaluation describes its recorded inputs (INITPRED/INITTRAN read the
            // history, INITJCT/INITFIX constants): never reuse another mode's record
            (cx.mode.init == Init::Float) as u64,
        ]
    }

    /// The evaluation with chunk width `L` (T0: [`S1`] without skipping; T1: `W2` with).
    #[allow(clippy::too_many_arguments)]
    fn eval<L: Lanes>(
        &mut self,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
        skip_ok: bool,
        kappa: f64,
    ) -> Result<IterStatus, EvalError> {
        // (1) skip test: every input the evaluation reads (x at the four nodes and the state
        // slots it reads before writing them) bitwise unchanged; a hit restores every state of
        // the last evaluation (cells and decisions still hold its values, which passed the
        // finiteness test: api.rs contract). FSSPEC-2 S1 (`lin_check`): a record evaluated
        // without the check is reused only if it was a fixed point (its states out equal its
        // states in, so this load's voltages and charges equal the previous load's: residual
        // exactly 0); otherwise the lane is evaluated.
        let lin_check = cx.lin_check;
        let btol = (self.reltol, self.abstol, self.vntol, self.step_gen);
        let mut na = 0;
        for (i, l) in self.lanes.iter().enumerate() {
            let s = l.st as usize;
            let mut inp = [0u64; N_IN];
            for (k, &u) in l.u.iter().enumerate() {
                inp[k] = x[u as usize].to_bits();
            }
            for (k, v) in st.s0[s..s + N_STATES].iter().enumerate() {
                inp[4 + k] = v.to_bits();
            }
            let r = &mut self.rec[i];
            if skip_ok & r.have & crate::lanes::same_bits(&r.last_in, &inp) {
                let fixed = || {
                    r.st_out
                        .iter()
                        .zip(&inp[4..])
                        .all(|(v, &b)| v.to_bits() == b)
                };
                if !lin_check || r.lin_chk {
                    st.s0[s..s + N_STATES].copy_from_slice(&r.st_out);
                    continue;
                }
                if fixed() {
                    r.lin_fail = false;
                    r.lin_chk = true;
                    st.s0[s..s + N_STATES].copy_from_slice(&r.st_out);
                    continue;
                }
            }
            if kappa > 0.0 && bypass_ok(btol, l, r, x, kappa) {
                // bypass: the last evaluation of this attempt stands (its cells and decisions
                // are still in the core's arrays); the exact-skip record stays that evaluation's
                st.s0[s..s + N_STATES].copy_from_slice(&r.st_out);
                byp_charges(
                    &self.p[i],
                    l,
                    r,
                    &mut st.s0[s..s + N_STATES],
                    x,
                    cx.step.ag[0],
                );
                for (c, v) in l.cells.iter().zip(&r.stamp) {
                    out[*c as usize] = *v;
                }
                for (d, (b, x)) in l.dec.iter().zip(r.dec) {
                    dec.bits[*d as usize] = b;
                    dec.cross[*d as usize] = x;
                }
                self.n_byp += 1;
                continue;
            }
            r.last_in = inp;
            // only a FLOAT evaluation is a record a FLOAT iteration may reuse: the PRED/TRAN
            // path limits against the predictor/history, so the same inputs give other outputs
            // (T0/T1 mismatch on devprobe/m1_ring at iteration 2 after a PRED
            // evaluation with bitwise identical x and state)
            r.have = cx.mode.init == Init::Float;
            self.act[na] = i as u32;
            na += 1;
        }
        self.evald = (na as u32, self.lanes.len() as u32);
        if self.keep {
            self.n_eval += na as u64;
        }
        // (2) limiting per active lane (the convergence test needs this load's currents: in the
        // commit)
        for j in 0..na {
            let l = &self.lanes[self.act[j] as usize];
            let typ = l.k.typ;
            let xv = |k: usize| x[l.u[k] as usize];
            let raw = [
                typ * (xv(3) - xv(SP)),
                typ * (xv(G) - xv(SP)),
                typ * (xv(DP) - xv(SP)),
            ];
            let (v, nc) = limited(l, cx, st, raw);
            let sc = &mut self.sc;
            sc.vbs[j] = v[0];
            sc.vgs[j] = v[1];
            sc.vds[j] = v[2];
            sc.noncon[j] = nc;
        }
        // (3) vector math per chunk, commit in lane order
        let mut err = None;
        if na > 0 {
            lanes::pad(&mut self.sc.vbs, na);
            lanes::pad(&mut self.sc.vgs, na);
            lanes::pad(&mut self.sc.vds, na);
            let act = std::mem::take(&mut self.act);
            for ch in lanes::chunks::<L>(&act[..na]) {
                let e = self.chunk::<L>(&ch, cx, st, out, dec);
                if err.is_none() {
                    err = e;
                }
            }
            self.act = act;
        }
        let mut status = IterStatus::default();
        for r in &self.rec {
            status.noncon += r.noncon as u32;
            status.convfail += r.convfail as u32;
            status.lin_fail += (lin_check && r.lin_fail) as u32;
        }
        match err {
            Some(e) => {
                // never reuse a record whose evaluation failed
                self.key_valid = false;
                Err(e)
            }
            None => Ok(status),
        }
    }

    /// One chunk after limiting: junctions, channel, charges and the stamp as vectors, then
    /// its lanes committed in lane order (CONVFAIL and the FSSPEC-2 S1 check against state0
    /// before the commit, states, the skip record, cells, decisions; every lane is written, the
    /// first non-finite one is returned, as the scalar spec does).
    #[allow(clippy::needless_range_loop)]
    #[inline(always)]
    fn chunk<L: Lanes>(
        &mut self,
        ch: &Chunk,
        cx: &IterCx,
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
    ) -> Option<EvalError> {
        let zero = L::splat(0.0);
        let one = L::splat(1.0);
        let ls = ch.refs::<L, _, _>(&self.lanes, |l| l);
        let r = Mos1KL::<L>::of(ch.refs::<L, _, _>(&self.lanes, |l| &l.k));
        let charged = self.phase != Phase::DcOp;
        let tran = self.phase == Phase::Tran;
        let vbs = ch.at::<L>(&self.sc.vbs);
        let vgs = ch.at::<L>(&self.sc.vgs);
        let vds = ch.at::<L>(&self.sc.vds);
        let vbd = vbs - vds;
        let typ = r.typ();
        let vt = r.vt();
        let gmin = L::splat(self.gmin) * r.m();

        // bulk junctions and channel
        let (mut cbs, mut gbs) = junction_l::<L>(r.source_sat(), vt, gmin, vbs);
        let (mut cbd, mut gbd) = junction_l::<L>(r.drain_sat(), vt, gmin, vbd);
        let fwd = L::ge(vds, zero);
        let mode = L::sel(fwd, one, L::splat(-1.0));
        let chn = channel_l(&r, vgs, vds, vbs);
        let mut cd = mode * chn.cdrain - cbd;
        let hist_at = |h: &[f64], q: usize| L::from_fn(|k| h[ls[k].st as usize + q]);
        let integ = |q0: L::F, sq: usize, si: usize, cap: L::F| {
            let hq = [
                hist_at(st.hist[0], sq),
                hist_at(st.hist[1], sq),
                hist_at(st.hist[2], sq),
            ];
            lanes::integrate::<L>(cx.step, q0, hq, hist_at(st.hist[0], si), cap)
        };

        // charge states of the evaluation: QBD QBS IQBD IQBS, then QG QB QD QS IQG IQD IQS IQB
        let mut jqs = [zero; 4];
        let mut tqs = [zero; 8];

        // bulk junction depletion charges (TRANOP: charge only; TRAN: integrated)
        let jq = L::mfrom_fn(|k| ls[k].has_jq);
        // rounding of the junction charge currents, for CONVFAIL
        let mut qn = zero;
        if charged && L::any(jq) {
            let (qbd, capbd) = jct_charge_l(&r, vbd, true);
            let (qbs, capbs) = jct_charge_l(&r, vbs, false);
            jqs[0] = qbd;
            jqs[1] = qbs;
            if tran {
                let (gqbd, iqbd) = integ(qbd, S_QBD, S_IQBD, capbd);
                gbd = L::sel(jq, gbd + gqbd, gbd);
                cbd = L::sel(jq, cbd + iqbd, cbd);
                cd = L::sel(jq, cd - iqbd, cd);
                let (geq, iqbs) = integ(qbs, S_QBS, S_IQBS, capbs);
                gbs = L::sel(jq, gbs + geq, gbs);
                cbs = L::sel(jq, cbs + iqbs, cbs);
                let noise = |q, geq| lanes::charge_noise::<L>(cx.step, q, geq);
                qn = L::sel(jq, noise(qbd, gqbd) + noise(qbs, geq), zero);
                jqs[2] = iqbd;
                jqs[3] = iqbs;
            }
        }

        // intrinsic gate charges (TOX): `qa` = dQ/dv over (d', g, s', b) times ag0, `qrhs` the
        // equivalent currents (type frame); zero outside the transient (as the scalar spec)
        let tox = L::mfrom_fn(|k| ls[k].tox);
        let mut qa = [[zero; 4]; 4];
        let mut qrhs = [zero; 4];
        if charged && L::any(tox) {
            let ic = intrinsic_l::<L>(
                r.tphi(),
                L::sel(fwd, vgs, vgs - vds),
                L::sel(fwd, vds, -vds),
                L::sel(fwd, vbs, vbd),
            );
            let co = r.oxide_cap();
            // dQ/dv of the gate, bulk and mode-drain node charges for both orientations, the
            // mode-source row and column by charge conservation, then selected per lane
            let place = |xd: usize, xs: usize| {
                let mut c = [[zero; 4]; 4];
                for (row, k) in [(G, 0), (B, 1), (xd, 2)] {
                    let dk = ic.d[k];
                    c[row][G] = co * dk[0];
                    c[row][xd] = co * dk[1];
                    c[row][B] = co * dk[2];
                    c[row][xs] = -(c[row][G] + c[row][xd] + c[row][B]);
                }
                for col in 0..4 {
                    c[xs][col] = -(c[G][col] + c[B][col] + c[xd][col]);
                }
                c
            };
            let (cp, cn) = (place(DP, SP), place(SP, DP));
            let mut c = [[zero; 4]; 4];
            for rr in 0..4 {
                for cc in 0..4 {
                    c[rr][cc] = L::sel(fwd, cp[rr][cc], cn[rr][cc]);
                }
            }
            let qg = co * ic.q[0];
            let qb = co * ic.q[1];
            let qmd = co * ic.q[2];
            let qms = -(qg + qb + qmd);
            let qdp = L::sel(fwd, qmd, qms);
            let qsp = L::sel(fwd, qms, qmd);
            tqs[..4].copy_from_slice(&[qg, qb, qdp, qsp]);
            // level 17 (never with TOX): the gate-drain charge instead
            let gdm = L::mfrom_fn(|k| ls[k].gd.is_some());
            if L::any(gdm) {
                let vgd = vgs - vds;
                let mut qc = [(0.0, 0.0); lanes::MAX_N];
                for (k, v) in qc.iter_mut().enumerate().take(L::N) {
                    if let Some(gd) = &ls[k].gd {
                        *v = gd.charge(L::get(vgd, k));
                    }
                }
                let q = L::from_fn(|k| qc[k].0);
                for (t, v) in tqs.iter_mut().zip([q, zero, -q, zero]) {
                    *t = L::sel(gdm, v, *t);
                }
                for rr in 0..4 {
                    for cc in 0..4 {
                        let v = L::from_fn(|k| super::gd_caps(qc[k].1)[rr][cc]);
                        c[rr][cc] = L::sel(gdm, v, c[rr][cc]);
                    }
                }
            }
            let [qg, _, qdp, qsp, ..] = tqs;
            if tran {
                // flat-charge rule (deviation 7): a charge bitwise unchanged over the
                // previous step gets the history current ag0*(q0 - q1)
                let ag0 = L::splat(cx.step.ag[0]);
                let gear = cx.step.method == Method::Gear;
                let cur = |q0: L::F, sq: usize, si: usize| {
                    let (_, i0) = integ(q0, sq, si, zero);
                    if gear {
                        return i0;
                    }
                    let q1 = hist_at(st.hist[0], sq);
                    let flat = L::eq(q1, hist_at(st.hist[1], sq));
                    L::sel(flat, ag0 * (q0 - q1), i0)
                };
                let ig = cur(qg, S_QG, S_IQG);
                let idp = cur(qdp, S_QD, S_IQD);
                let isp = cur(qsp, S_QS, S_IQS);
                let ib = -(ig + idp + isp);
                tqs[4..].copy_from_slice(&[ig, idp, isp, ib]);
                let i = [idp, ig, isp, ib];
                let vn = [vds, vgs, zero, vbs];
                for rr in 0..4 {
                    let mut lin = zero;
                    for cc in 0..4 {
                        qa[rr][cc] = ag0 * c[rr][cc];
                        lin = lin + qa[rr][cc] * vn[cc];
                    }
                    qrhs[rr] = -typ * (i[rr] - lin);
                }
            }
        }

        // the load
        let ld = [
            vbs, vbd, vgs, vds, chn.von, mode, cd, cbs, cbd, chn.gm, chn.gds, chn.gmbs, gbd, gbs,
        ];

        // equivalent currents (mos1load.c)
        let (gm, gds, gmbs) = (chn.gm, chn.gds, chn.gmbs);
        let ceqbs = typ * (cbs - gbs * vbs);
        let ceqbd = typ * (cbd - gbd * vbd);
        let vgd = vgs - vds;
        let cdreq = L::sel(
            fwd,
            typ * (chn.cdrain - gds * vds - gm * vgs - gmbs * vbs),
            -typ * (chn.cdrain - gds * (-vds) - gm * vgd - gmbs * vbd),
        );
        let xnrm = L::sel(fwd, one, zero);
        let xrev = L::sel(fwd, zero, one);
        let gx = gmin;
        let mut a = [[zero; 4]; 4];
        a[DP][DP] = gds + gbd + xrev * (gm + gmbs) + gx;
        a[SP][SP] = gds + gbs + xnrm * (gm + gmbs) + gx;
        a[B][B] = gbd + gbs;
        a[B][DP] = -gbd;
        a[B][SP] = -gbs;
        a[DP][G] = (xnrm - xrev) * gm;
        a[DP][B] = -gbd + (xnrm - xrev) * gmbs;
        a[DP][SP] = -gds - xnrm * (gm + gmbs) - gx;
        a[SP][G] = -(xnrm - xrev) * gm;
        a[SP][B] = -gbs - (xnrm - xrev) * gmbs;
        a[SP][DP] = -gds - xrev * (gm + gmbs) - gx;
        let mut rhs = [ceqbd - cdreq, zero, cdreq + ceqbs, -(ceqbs + ceqbd)];
        if L::any(tox) {
            for rr in 0..4 {
                for cc in 0..4 {
                    a[rr][cc] = L::sel(tox, a[rr][cc] + qa[rr][cc], a[rr][cc]);
                }
                rhs[rr] = L::sel(tox, rhs[rr] + qrhs[rr], rhs[rr]);
            }
        }
        let vdsm = vds * mode;
        let bits = [L::gt(chn.vgst, zero), L::le(chn.vgst, vdsm), fwd];
        let cross = [chn.vgst, vdsm - chn.vgst, vds];
        // commit in lane order
        let float = cx.mode.init == Init::Float;
        let lin_chk = cx.lin_check && tran;
        let tol = (self.reltol, self.abstol);
        let ag0 = cx.step.ag[0];
        let mut err = None;
        for k in 0..L::N {
            if k >= ch.n {
                break;
            }
            let (i, j) = (ch.idx[k], ch.j0 + k);
            let l = ls[k];
            let s = l.st as usize;
            let s0 = &mut st.s0[s..s + N_STATES];
            // CONVFAIL (FLOAT only) and the FSSPEC-2 S1 intrinsic-charge check: the previous
            // load (state0 before this commit) linearized at this load's voltages
            let (mut cf, mut lf) = (false, false);
            if float {
                let o = [
                    s0[S_VBS], s0[S_VBD], s0[S_VGS], s0[S_VDS], s0[S_MODE], s0[S_CD], s0[S_CBS],
                    s0[S_CBD], s0[S_GM], s0[S_GDS], s0[S_GMBS], s0[S_GBD], s0[S_GBS],
                ];
                let g = |v: L::F| L::get(v, k);
                let (vbsk, vgsk, vdsk) = (g(vbs), g(vgs), g(vds));
                let tq = (tol.0, tol.1 + g(qn));
                cf = conv_fail(tq, &o, vbsk, g(vbd), vgsk, vdsk, g(cd), g(cbs) + g(cbd));
                if lin_chk && l.tox {
                    // each node charge's previous linearization (its dQ/dv at its voltages) at
                    // this load's voltages: `ag0*(q - q0 - dQ/dv0*dv)` against its current
                    let (_, c0) =
                        super::intrinsic_charges(&self.p[i], o[4], o[2], o[3], o[0], o[1]);
                    // tqs: [qg, qb, qdp, qsp, ig, idp, isp, ib]; rows (d', g, s', b)
                    let q = [g(tqs[2]), g(tqs[0]), g(tqs[3]), g(tqs[1])];
                    let inow = [g(tqs[5]), g(tqs[4]), g(tqs[6]), g(tqs[7])];
                    let qp = [s0[S_QD], s0[S_QG], s0[S_QS], s0[S_QB]];
                    let ip = [s0[S_IQD], s0[S_IQG], s0[S_IQS], s0[S_IQB]];
                    let dv = [vdsk - o[3], vgsk - o[2], 0.0, vbsk - o[0]];
                    for row in 0..4 {
                        let mut lin = qp[row];
                        for col in 0..4 {
                            lin += c0[row][col] * dv[col];
                        }
                        let res = ag0 * (q[row] - lin);
                        let t = tol.0 * fs_spec::fmax(ip[row].abs(), inow[row].abs()) + tol.1;
                        lf |= !(res.abs() <= t);
                    }
                }
            }
            if l.has_jq && charged {
                s0[S_QBD] = L::get(jqs[0], k);
                s0[S_QBS] = L::get(jqs[1], k);
                if tran {
                    s0[S_IQBD] = L::get(jqs[2], k);
                    s0[S_IQBS] = L::get(jqs[3], k);
                }
            }
            if l.tox && charged {
                for (q, v) in [S_QG, S_QB, S_QD, S_QS].into_iter().zip(&tqs[..4]) {
                    s0[q] = L::get(*v, k);
                }
                if tran {
                    for (q, v) in [S_IQG, S_IQD, S_IQS, S_IQB].into_iter().zip(&tqs[4..]) {
                        s0[q] = L::get(*v, k);
                    }
                }
            }
            for (q, v) in ld.iter().enumerate() {
                s0[S_VBS + q] = L::get(*v, k);
            }
            let r = &mut self.rec[i];
            r.st_out.copy_from_slice(s0);
            r.noncon = self.sc.noncon[j];
            r.convfail = cf;
            r.lin_fail = lf;
            r.lin_chk = cx.lin_check;
            r.step_gen = self.step_gen;
            let mut bad = !lanes::all_finite(&r.st_out);
            for rr in 0..4 {
                for cc in 0..4 {
                    let v = L::get(a[rr][cc], k);
                    bad |= !v.is_finite();
                    out[l.cells[rr * 4 + cc] as usize] = v;
                }
                let v = L::get(rhs[rr], k);
                bad |= !v.is_finite();
                out[l.cells[16 + rr] as usize] = v;
            }
            for q in 0..3 {
                dec.bits[l.dec[q] as usize] = L::mget(bits[q], k);
                dec.cross[l.dec[q] as usize] = L::get(cross[q], k);
            }
            if self.keep {
                let r = &mut self.rec[i];
                for (v, c) in r.stamp.iter_mut().zip(&l.cells) {
                    *v = out[*c as usize];
                }
                for (v, d) in r.dec.iter_mut().zip(&l.dec) {
                    *v = (dec.bits[*d as usize], dec.cross[*d as usize]);
                }
            }
            if bad && err.is_none() {
                err = Some(EvalError {
                    inst: self.inst[i],
                    what: "MOSFET level 1 stamp not finite",
                });
            }
        }
        err
    }
}

impl Group for Mos1Group {
    /// The evaluation records are no memory: they only spare work.
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::States
    }
    fn eval_lanes(&self) -> Option<(u32, u32)> {
        Some(self.evald)
    }
    /// Small signal: `G` = the DC load at the OP
    /// without the drain-source `M*gmin` (LTspice's AC matrix omits it, probe m1_ac); `C` =
    /// the junction depletion capacitances at the OP and the intrinsic (TOX) charge Jacobian
    /// with LTspice's bulk-column convention for vbs > 0 (`Intrinsic::d_vbs_ac`, probes
    /// m1_cv4/m1_cv5); the overlap capacitances are core-owned linear capacitors.
    fn ac_support(&self) -> crate::api::AcSupport {
        crate::api::AcSupport::Static
    }
    /// Noise (LTspice probes tests/decks/noise/nz_m1*): columns `rd`, `rs`,
    /// `rg`, `rb` (the last two always 0 in level 1), `sid` = channel thermal `8/3*kT*gm` in
    /// every region (nz_m1lin), `fid` = flicker `KF*gm^2/(Cox*W*Leff*m*f^AF)` (TOX default
    /// 1e-7 here even without TOX; nz_m1n, nz_m1t, nz_m1w, nz_m1l, nz_m1m), both across (d',
    /// s'); `rd`/`rs` thermal `4kT*g` of the series resistances.
    fn noise_support(&self) -> bool {
        true
    }
    fn noise_names(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for &i in &self.inst {
            for c in ["rd", "rs", "rg", "rb", "sid", "fid"] {
                sink(i, c);
            }
        }
    }
    fn ac_noise(
        &mut self,
        _cx: &crate::api::AcCx,
        _x: &[f64],
        st: &States,
        sink: &mut dyn FnMut(u32, u32, u32, crate::api::noise::Psd),
    ) {
        use crate::api::noise::{BOLTZ, CTOK, Psd, thermal};
        for (j, ((l, p), ext)) in self.lanes.iter().zip(&self.p).zip(&self.ext).enumerate() {
            let k = 6 * j as u32;
            let [cwl, kf, af, tc] = p.noise;
            let (dp, sp) = (l.u[DP], l.u[SP]);
            if p.gdrain > 0.0 && ext[0] != dp {
                sink(k, ext[0], dp, Psd::White(thermal(tc, p.gdrain)));
            }
            if p.gsource > 0.0 && ext[1] != sp {
                sink(k + 1, ext[1], sp, Psd::White(thermal(tc, p.gsource)));
            }
            let gm = st.s0[l.st as usize + S_GM].abs();
            let t = tc + CTOK;
            if t > 0.0 {
                sink(k + 4, dp, sp, Psd::White(8.0 / 3.0 * BOLTZ * t * gm));
            }
            if kf != 0.0 && cwl > 0.0 {
                sink(
                    k + 5,
                    dp,
                    sp,
                    Psd::OverPowF {
                        num: kf * gm * gm,
                        den: cwl,
                        ef: af,
                    },
                );
            }
        }
    }
    /// Flicker noise follows the channel current (its direction: the mode); in the linear region
    /// the channel has the thermal noise of its conductance ([`crate::api::noise::channel`]).
    fn noise_moving(
        &mut self,
        cx: &crate::api::AcCx,
        x: &[f64],
        st: &States,
        sink: &mut dyn FnMut(crate::api::noise::Moving),
    ) {
        use crate::api::noise::{Moving, Psd, channel, thermal};
        let now: Vec<(f64, Option<Psd>)> = (self.lanes.iter().zip(&self.p))
            .map(|(l, p)| {
                let s0 = &st.s0[l.st as usize..l.st as usize + N_STATES];
                let vds = s0[S_VDS];
                let fwd = vds >= 0.0;
                let vgs = if fwd { s0[S_VGS] } else { s0[S_VGS] - vds };
                let vbs = if fwd { s0[S_VBS] } else { s0[S_VBS] - vds };
                let at = |vds: f64| super::channel(p, vgs, vds, vbs);
                let c = at(vds.abs());
                let linear = (c.vgst > vds.abs()).then(|| {
                    let g = channel(1.0 - vds.abs() / c.vgst, at(0.0).gds, at(c.vgst).gm);
                    Psd::White(thermal(p.noise[3], g))
                });
                (1f64.copysign(vds), linear)
            })
            .collect();
        self.ac_noise(cx, x, st, &mut |k, a, b, psd| {
            let mut m = Moving::new(k, a, b, psd);
            let (sign, linear) = now[k as usize / 6];
            m.sign = Some(sign);
            if let (4, Some(psd)) = (k % 6, linear) {
                (m.plain, m.psd) = (Some(m.psd), psd);
            }
            sink(m);
        });
    }
    fn ac_load(
        &mut self,
        _cx: &crate::api::AcCx,
        _x: &[f64],
        st: &mut States,
        ac: &mut crate::api::AcStamp,
    ) -> Result<(), EvalError> {
        for (i, (l, p)) in self.lanes.iter().zip(&self.p).enumerate() {
            let s = l.st as usize;
            let s0 = &st.s0[s..s + N_STATES];
            let (vbs, vgs, vds, mode) = (s0[S_VBS], s0[S_VGS], s0[S_VDS], s0[S_MODE]);
            let vbd = vbs - vds;
            let (gm, gds, gmbs) = (s0[S_GM], s0[S_GDS], s0[S_GMBS]);
            let (gbd, gbs) = (s0[S_GBD], s0[S_GBS]);
            let (xnrm, xrev) = if mode >= 0.0 { (1.0, 0.0) } else { (0.0, 1.0) };
            // the small-signal G over (d', g, s', b): the DC load's stamp without the
            // drain-source gmin (kept for the terminal probes, `Group::ac_probe_row`)
            let mut gm4 = [[0.0f64; 4]; 4];
            gm4[DP][DP] = gds + gbd + xrev * (gm + gmbs);
            gm4[SP][SP] = gds + gbs + xnrm * (gm + gmbs);
            gm4[B][B] = gbd + gbs;
            gm4[B][DP] = -gbd;
            gm4[B][SP] = -gbs;
            gm4[DP][G] = (xnrm - xrev) * gm;
            gm4[DP][B] = -gbd + (xnrm - xrev) * gmbs;
            gm4[DP][SP] = -gds - xnrm * (gm + gmbs);
            gm4[SP][G] = -(xnrm - xrev) * gm;
            gm4[SP][B] = -gbs - (xnrm - xrev) * gmbs;
            gm4[SP][DP] = -gds - xrev * (gm + gmbs);
            {
                let g = ac.g(Class::Iter);
                g[l.cells[DP * 4 + DP] as usize] = gds + gbd + xrev * (gm + gmbs);
                g[l.cells[SP * 4 + SP] as usize] = gds + gbs + xnrm * (gm + gmbs);
                g[l.cells[DP * 4 + SP] as usize] = -gds - xnrm * (gm + gmbs);
                g[l.cells[SP * 4 + DP] as usize] = -gds - xrev * (gm + gmbs);
            }
            let mut c = [[0.0f64; 4]; 4];
            if l.has_jq {
                let (_, capbd) = super::jct_charge(p, vbd, true);
                let (_, capbs) = super::jct_charge(p, vbs, false);
                c[DP][DP] += capbd;
                c[B][B] += capbd + capbs;
                c[B][DP] -= capbd;
                c[DP][B] -= capbd;
                c[SP][SP] += capbs;
                c[B][SP] -= capbs;
                c[SP][B] -= capbs;
            }
            if p.oxide_cap != 0.0 {
                let md = if mode > 0.0 { 1.0 } else { -1.0 };
                let (xd, xs) = if md > 0.0 { (DP, SP) } else { (SP, DP) };
                let ic = if md > 0.0 {
                    super::intrinsic(p.tphi, vgs, vds, vbs)
                } else {
                    super::intrinsic(p.tphi, vgs - vds, -vds, vbd)
                };
                let co = p.oxide_cap;
                let mut q = [[0.0f64; 4]; 4];
                for (row, k) in [(G, 0), (B, 1), (xd, 2)] {
                    let dk = ic.d[k];
                    q[row][G] = co * dk[0];
                    q[row][xd] = co * dk[1];
                    q[row][B] = co * ic.d_vbs_ac[k];
                    q[row][xs] = -(q[row][G] + q[row][xd] + q[row][B]);
                }
                let qx: [f64; 4] = std::array::from_fn(|col| -(q[G][col] + q[B][col] + q[xd][col]));
                q[xs] = qx;
                for (cr, qr) in c.iter_mut().zip(&q) {
                    for (cv, qv) in cr.iter_mut().zip(qr) {
                        *cv += qv;
                    }
                }
            }
            if let Some(gd) = &p.gd {
                let q = super::gd_caps(gd.charge(vgs - vds).1);
                for (cv, qv) in c.iter_mut().flatten().zip(q.iter().flatten()) {
                    *cv += qv;
                }
            }
            let cc = ac.c(Class::Iter);
            for (k, v) in c.iter().flatten().enumerate() {
                cc[l.cells[k] as usize] = *v;
            }
            if self.acm.len() <= i {
                self.acm.resize(i + 1, [[[0.0; 4]; 4]; 2]);
            }
            self.acm[i] = [gm4, c];
            if c.iter().flatten().any(|v| !v.is_finite()) {
                return Err(EvalError {
                    inst: self.inst[i],
                    what: "MOS1 AC capacitance not finite",
                });
            }
        }
        Ok(())
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.phase = cx.phase;
        self.gmin = cx.run.gmin;
        self.reltol = cx.run.reltol;
        self.abstol = cx.run.abstol;
        self.vntol = cx.run.vntol;
        self.key_valid = false;
        for r in &mut self.rec {
            r.have = false;
            r.step_gen = 0;
        }
    }
    /// No heightened-gmin shunt estimate yet: G6 keeps the hard level cap.
    fn defcon_gmin_vmax(&self, _x: &[f64]) -> Option<f64> {
        None
    }
    /// G6 Def Con heightened gmin (LTspice probe
    /// tests/decks/g6/defcon_gmin_dev.net: both drain shunts, junction and drain-source, scale):
    /// every gmin stamp; bypass records are dropped on a change.
    fn defcon_gmin(&mut self, gmin: f64) {
        if gmin.to_bits() != self.gmin.to_bits() {
            self.gmin = gmin;
            self.key_valid = false;
            for r in &mut self.rec {
                r.have = false;
                r.step_gen = 0;
            }
        }
    }

    fn diagnostics(&self, sink: &mut dyn FnMut(&crate::api::Diagnostic)) {
        // bypass counts: only when bypass was on
        if let Some(&inst) = self.inst.first().filter(|_| self.n_byp + self.n_eval > 0) {
            for (key, count, message) in [
                (
                    "fs:bypass:MOS1:bypassed",
                    self.n_byp,
                    "MOS1 lane loads bypassed",
                ),
                (
                    "fs:bypass:MOS1:evaluated",
                    self.n_eval,
                    "MOS1 lane evaluations",
                ),
            ] {
                sink(&crate::api::Diagnostic {
                    inst,
                    key,
                    count,
                    message,
                });
            }
        }
    }

    fn eval_const(&self, out: &mut [f64]) {
        for (p, rc) in self.p.iter().zip(&self.rcells) {
            let (gd, gs, gr) = (p.gdrain, p.gsource, p.grds);
            let v = [gd, -gd, -gd, gd, gs, -gs, -gs, gs, gr, -gr, -gr, gr];
            for (c, x) in rc.iter().zip(v) {
                out[*c as usize] = x;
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
        let key = Self::step_key(cx, self.gmin);
        let same = self.key_valid && self.key == key;
        let skip_ok = tier == Tier::Fast && cx.mode.init == Init::Float && same;
        if !same {
            self.step_gen += 1;
        }
        self.key = key;
        self.key_valid = true;
        let byp_kappa = if self.byp_big {
            cx.step.run.bypass_mos1
        } else {
            0.0
        };
        self.keep = self.phase == Phase::Tran && byp_kappa > 0.0;
        // bypass: transient FLOAT loads from iteration 2 (records
        // of this attempt; never iteration 1, whose inputs are the predictor's), never with the
        // FSSPEC-2 S1 check (it needs this load's residual); groups >= BYPASS_MIN_LANES
        let kappa = if self.phase == Phase::Tran
            && cx.mode.init == Init::Float
            && cx.iter >= 2
            && !cx.lin_check
        {
            byp_kappa
        } else {
            0.0
        };
        if tier == Tier::Ref {
            return self.eval::<S1>(cx, x, st, out, dec, false, kappa);
        }
        // chunk math at width 2 (the shared W2 lanes): once measured slower in dev_bench (343 vs
        // 320 cycles per evaluation), but whole runs on M4 now favour it
        // (adders_l1 -2.2 % cycles, -6.5 % instructions; identical bits)
        self.eval::<lanes::W2>(cx, x, st, out, dec, skip_ok, kappa)
    }

    /// FSSPEC-2 S1 inside the load: CONVFAIL already is the residual of the channel and bulk
    /// currents (junction charge currents included); with `IterCx::lin_check` the load also
    /// tests the four intrinsic (TOX) charge currents (`Rec::lin_fail`).
    fn lin_check(&self) -> bool {
        true
    }

    /// FSSPEC-2 S1: the linearization residual of the last load at `x`, per
    /// nonlinear current: the channel current, each bulk junction's current (with, in TRAN,
    /// its depletion charge current `ag0*(q(v1) - q0 - C0*dv)`) and, with TOX in TRAN, each of
    /// the four intrinsic node charge currents `ag0*(q(v1) - q0 - dQ/dv0 * dv)`. Each within
    /// `reltol*max(|f1|, |f0|) + abstol` (the charges: their currents at the last load and,
    /// affinely, at x).
    #[allow(clippy::needless_range_loop)]
    fn consistency(&mut self, cx: &IterCx, x: &[f64], st: &mut States) -> Option<bool> {
        let (reltol, abstol) = (cx.step.run.reltol, cx.step.run.abstol);
        let tran = self.phase == Phase::Tran;
        let ag0 = cx.step.ag[0];
        let ok = |r: f64, f0: f64, f1: f64| {
            r.abs() <= reltol * fs_spec::fmax(f1.abs(), f0.abs()) + abstol
        };
        for (l, p) in self.lanes.iter().zip(&self.p) {
            let s = l.st as usize;
            let s0 = &st.s0[s..s + N_STATES];
            let [udp, ug, usp, ub] = l.u;
            let vbs = p.typ * (x[ub as usize] - x[usp as usize]);
            let vgs = p.typ * (x[ug as usize] - x[usp as usize]);
            let vds = p.typ * (x[udp as usize] - x[usp as usize]);
            let vbd = vbs - vds;
            let (vbs0, vbd0, vgs0, vds0) = (s0[S_VBS], s0[S_VBD], s0[S_VGS], s0[S_VDS]);
            // channel
            let ch = super::channel(p, vgs, vds, vbs);
            let mode = if vds >= 0.0 { 1.0 } else { -1.0 };
            let ch0 = super::channel(p, vgs0, vds0, vbs0);
            let f1 = mode * ch.cdrain;
            let f0 = s0[S_MODE] * ch0.cdrain;
            let (dvgs, dvds, dvbs) = (vgs - vgs0, vds - vds0, vbs - vbs0);
            let lin = if s0[S_MODE] >= 0.0 {
                f0 + s0[S_GM] * dvgs + s0[S_GDS] * dvds + s0[S_GMBS] * dvbs
            } else {
                let dvgd = dvgs - dvds;
                let dvbd = dvbs - dvds;
                f0 - s0[S_GM] * dvgd + s0[S_GDS] * dvds + s0[S_GMBS] * dvbd
            };
            if !ok(f1 - lin, f0, f1) {
                return Some(false);
            }
            // bulk junctions (+ depletion charges)
            let gmin = self.gmin * p.m;
            for (sat, v0, v1, drain) in [
                (p.source_sat, vbs0, vbs, false),
                (p.drain_sat, vbd0, vbd, true),
            ] {
                let (c0, g0) = super::junction(sat, p.vt, gmin, v0);
                let (c1, _) = super::junction(sat, p.vt, gmin, v1);
                let mut r = c1 - (c0 + g0 * (v1 - v0));
                if tran && l.has_jq {
                    let (q0, cap0) = super::jct_charge(p, v0, drain);
                    let (q1, _) = super::jct_charge(p, v1, drain);
                    r += ag0 * (q1 - q0 - cap0 * (v1 - v0));
                }
                if !ok(r, c0, c1) {
                    return Some(false);
                }
            }
            // intrinsic charges (TOX)
            if tran && l.tox {
                let (q0, c0) = super::intrinsic_charges(p, s0[S_MODE], vgs0, vds0, vbs0, vbd0);
                let (q1, _) = super::intrinsic_charges(p, mode, vgs, vds, vbs, vbd);
                let dv = [dvds, dvgs, 0.0, dvbs];
                for (row, si) in [(DP, S_IQD), (G, S_IQG), (SP, S_IQS), (B, S_IQB)] {
                    let mut lin = q0[row];
                    for col in 0..4 {
                        lin += c0[row][col] * dv[col];
                    }
                    let i0 = s0[si];
                    let i1 = i0 + ag0 * (q1[row] - q0[row]);
                    if !ok(ag0 * (q1[row] - lin), i0, i1) {
                        return Some(false);
                    }
                }
            }
        }
        Some(true)
    }

    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for &i in &self.inst {
            for n in crate::mosprobe::NAMES {
                sink(i, n);
            }
        }
    }

    /// `Id`, `Ig`, `Ib`, `Is` of the last load: `Id` = channel minus bulk-drain junction
    /// current (incl. its charge current) plus the d'-s' `M*gmin` current and the intrinsic
    /// (TOX) d' charge current; `Ig` =
    /// the intrinsic gate charge current; `Ib` = both junction currents (incl. charge
    /// currents) plus the intrinsic bulk charge current; `Is` = minus their sum (KCL; the
    /// intrinsic charges sum to zero). The core adds the overlap capacitors
    /// ([`Group::probe_caps`]). A `.op`/`.dc` point (phase DCOP, no charge currents) reports
    /// them at the returned solution `x` instead (LTspice 17.2.4's `.op`
    /// device currents are exact at the final point, probe sf 2e-16 relative; its transient
    /// rows, also the t = 0 row, keep the last load's): a lane whose last evaluation was not at
    /// `x` (its record's node voltages bitwise) is evaluated once more at `x` without limiting
    /// (junctions and channel); no state is written.
    fn currents(&self, x: &[f64], st: &States, out: &mut [f64]) {
        let dcop = self.phase == Phase::DcOp;
        for (((o, l), p), r) in out
            .chunks_exact_mut(4)
            .zip(&self.lanes)
            .zip(&self.p)
            .zip(&self.rec)
        {
            let s = &st.s0[l.st as usize..l.st as usize + N_STATES];
            let t = l.k.typ;
            let at = !dcop
                || l.u
                    .iter()
                    .zip(&r.last_in[..4])
                    .all(|(&u, &b)| x[u as usize].to_bits() == b);
            let (id, ig, ib) = if at {
                let (qd, qg, qb) = if l.tox {
                    (s[S_IQD], s[S_IQG], s[S_IQB])
                } else {
                    (0.0, 0.0, 0.0)
                };
                // LTspice's `Id` includes the d'-s' `M*gmin` (deviation 2)
                let id = t * (s[S_CD] + qd + (self.gmin * l.k.m + p.grds) * s[S_VDS]);
                (id, t * qg, t * (s[S_CBS] + s[S_CBD] + qb))
            } else {
                let xv = |k: usize| x[l.u[k] as usize];
                let vbs = t * (xv(3) - xv(SP));
                let vgs = t * (xv(G) - xv(SP));
                let vds = t * (xv(DP) - xv(SP));
                let vbd = vbs - vds;
                let gmin = self.gmin * p.m;
                let (cbs, _) = super::junction(p.source_sat, p.vt, gmin, vbs);
                let (cbd, _) = super::junction(p.drain_sat, p.vt, gmin, vbd);
                let mode = if vds >= 0.0 { 1.0 } else { -1.0 };
                let cd = mode * super::channel(p, vgs, vds, vbs).cdrain - cbd;
                (
                    t * (cd + (self.gmin * l.k.m + p.grds) * vds),
                    0.0,
                    t * (cbs + cbd),
                )
            };
            o[0] = id;
            o[1] = ig;
            o[2] = ib;
            o[3] = -(id + ig + ib);
        }
    }

    fn probe_caps(&self, k: usize, sink: &mut dyn FnMut(u32, f64)) {
        crate::mosprobe::overlap_caps(self.ovl[k / 4], k % 4, sink);
    }

    fn ac_probe(&self, k: usize) -> crate::api::AcProbe {
        self.acp[k / 4][k % 4]
    }

    fn ac_probe_row(&self, k: usize, sink: &mut dyn FnMut(u32, f64, f64)) {
        let [g, c] = &self.acm[k / 4];
        crate::mosprobe::ac_row(self.lanes[k / 4].u, g, c, k % 4, sink);
    }
}

/// S1: plan a MOS1 group (`super::Mos1` delegates here).
pub(super) fn plan(
    insts: &[InstId],
    cx: &mut dyn PlanCx,
) -> Result<Option<Box<dyn Group>>, Decline> {
    let run = *cx.run();
    let n = insts.len();
    let m = n + lanes::MAX_N;
    let mut g = Mos1Group {
        evald: (0, 0),
        lanes: Vec::with_capacity(n),
        inst: Vec::with_capacity(n),
        p: Vec::with_capacity(n),
        rcells: Vec::with_capacity(n),
        ext: Vec::with_capacity(n),
        ovl: Vec::with_capacity(n),
        acp: Vec::with_capacity(n),
        acm: Vec::new(),
        rec: Vec::with_capacity(n),
        act: vec![0; n],
        sc: Scratch {
            vbs: vec![0.0; m],
            vgs: vec![0.0; m],
            vds: vec![0.0; m],
            noncon: vec![false; m],
        },
        phase: Phase::Tran,
        key: [0; 10],
        key_valid: false,
        gmin: run.gmin,
        reltol: run.reltol,
        abstol: run.abstol,
        vntol: run.vntol,
        step_gen: 1,
        n_byp: 0,
        n_eval: 0,
        keep: false,
        byp_big: cx.group_insts().unwrap_or(n) >= fs_spec::guards::BYPASS_MIN_LANES,
    };
    for &i in insts {
        let p = super::resolve(cx.circuit(), i, run.temp, run.tnom)?;
        let inst = cx.circuit().instances[i as usize].clone();
        let [d, gn, s, b] = [
            inst.terminals[0],
            inst.terminals[1],
            inst.terminals[2],
            inst.terminals[3],
        ];
        let dp = if p.gdrain != 0.0 {
            cx.internal(i, "d'", UnknownKind::Internal)
        } else {
            d
        };
        let sp = if p.gsource != 0.0 {
            cx.internal(i, "s'", UnknownKind::Internal)
        } else {
            s
        };
        let mut rcells = [DISCARD; 12];
        if p.gdrain != 0.0 {
            rcells[0] = cx.matrix(i, d, d, Class::Const);
            rcells[1] = cx.matrix(i, d, dp, Class::Const);
            rcells[2] = cx.matrix(i, dp, d, Class::Const);
            rcells[3] = cx.matrix(i, dp, dp, Class::Const);
        }
        if p.gsource != 0.0 {
            rcells[4] = cx.matrix(i, s, s, Class::Const);
            rcells[5] = cx.matrix(i, s, sp, Class::Const);
            rcells[6] = cx.matrix(i, sp, s, Class::Const);
            rcells[7] = cx.matrix(i, sp, sp, Class::Const);
        }
        if p.grds != 0.0 {
            rcells[8] = cx.matrix(i, dp, dp, Class::Const);
            rcells[9] = cx.matrix(i, dp, sp, Class::Const);
            rcells[10] = cx.matrix(i, sp, dp, Class::Const);
            rcells[11] = cx.matrix(i, sp, sp, Class::Const);
        }
        let u = [dp, gn, sp, b];
        let mut cells = [DISCARD; 20];
        let tox = p.oxide_cap != 0.0 || p.gd.is_some();
        for r in 0..4 {
            for c in 0..4 {
                // without TOX the gate row and column carry no stamp except gm: declare only
                // the entries that can be non-zero (the intrinsic charges fill all 16)
                let zero = !tox && (r == G || (c == G && !(r == DP || r == SP)));
                if !zero {
                    cells[r * 4 + c] = cx.matrix(i, u[r], u[c], Class::Iter);
                }
            }
        }
        for r in 0..4 {
            if tox || r != G {
                cells[16 + r] = cx.rhs(i, u[r], Class::Iter);
            }
        }
        // overlap capacitances: linear, aggregated by the core
        for (a, bb, c) in [(gn, sp, p.cgso), (gn, dp, p.cgdo), (gn, b, p.cgbo)] {
            if c != 0.0 {
                cx.capacitance(i, a, bb, c, true);
            }
        }
        let st = cx.states(i, N_STATES as u32);
        let has_jq = p.cbd != 0.0 || p.cbdsw != 0.0 || p.cbs != 0.0 || p.cbssw != 0.0;
        if has_jq {
            cx.charge(i, st + S_QBD as u32, st + S_IQBD as u32);
            cx.charge(i, st + S_QBS as u32, st + S_IQBS as u32);
        }
        if tox {
            // LTE and G3 on the gate, bulk and d' intrinsic charges (the s' charge is their
            // negative sum)
            cx.charge(i, st + S_QG as u32, st + S_IQG as u32);
            cx.charge(i, st + S_QB as u32, st + S_IQB as u32);
            cx.charge(i, st + S_QD as u32, st + S_IQD as u32);
            cx.own_charge(i, st + S_QS as u32);
        }
        // region changes are C1-smooth: crossing-only decisions (no order-1 restart)
        let dec = [cx.crossing(i), cx.crossing(i), cx.crossing(i)];
        g.lanes.push(M1Lane {
            k: Mos1K::of(&p),
            u,
            st,
            dec,
            cells,
            has_jq,
            tox,
            gd: p.gd,
            off: p.off,
            source_vcrit: p.source_vcrit,
            drain_vcrit: p.drain_vcrit,
            tvto: p.tvto,
            ic: p.ic,
        });
        g.inst.push(i);
        g.rcells.push(rcells);
        g.ext.push([d, s]);
        g.ovl.push([p.cgso != 0.0, p.cgdo != 0.0, p.cgbo != 0.0]);
        g.acp.push(crate::mosprobe::ac_forms([d, gn, s, b]));
        g.rec.push(Rec {
            last_in: [0; N_IN],
            have: false,
            st_out: [0.0; N_STATES],
            noncon: false,
            convfail: false,
            lin_fail: false,
            lin_chk: false,
            step_gen: 0,
            stamp: [0.0; 20],
            dec: [(false, 0.0); 3],
        });
        g.p.push(p);
    }
    Ok(Some(Box::new(g)))
}

#[cfg(test)]
mod kernel_tests {
    use super::*;
    use crate::lanes::W2;

    fn params(tox: bool, mj: f64) -> Mos1Params {
        Mos1Params {
            typ: 1.0,
            vt: 0.025852,
            tvbi: 0.71,
            tphi: 0.62,
            tvto: 0.9,
            gamma: 0.41,
            lambda: 0.03,
            beta: 2.4e-4,
            oxide_cap: if tox { 3.5e-14 } else { 0.0 },
            noise: [0.0, 0.0, 1.0, 27.0],
            cgso: 0.0,
            cgdo: 0.0,
            cgbo: 0.0,
            drain_sat: 1e-14,
            source_sat: 1.2e-14,
            drain_vcrit: 0.72,
            source_vcrit: 0.71,
            gdrain: 0.0,
            gsource: 0.0,
            grds: 0.0,
            cbd: 2e-13,
            cbdsw: 3e-14,
            cbs: 1.5e-13,
            cbssw: 0.0,
            mj,
            mjsw: 0.33,
            tbulkpot: 0.79,
            tdepcap: 0.395,
            f2d: 1.1e-13,
            f3d: 2.2e-13,
            f4d: 0.7e-13,
            f2s: 0.9e-13,
            f3s: 1.8e-13,
            f4s: 0.6e-13,
            off: false,
            m: 1.0,
            ic: [0.0; 3],
            gd: None,
        }
    }

    /// Lane functions at two lanes equal the scalar spec functions bitwise per lane, across
    /// regions (both lanes in the same and in different regions).
    #[test]
    fn lane_functions_equal_scalar_functions() {
        let ps = [params(false, 0.5), params(true, 0.41)];
        let vs = [-3.0, -0.7, -0.1, 0.0, 0.2, 0.39, 0.5, 1.3, 2.5];
        let g = |a: f64, b: f64| W2::from_fn(|k| [a, b][k]);
        for pa in &ps {
            for pb in &ps {
                let t = [Mos1K::of(pa), Mos1K::of(pb)];
                let ch = lanes::chunks::<W2>(&[0, 1]).next().unwrap();
                let r = Mos1KL::<W2>::new(&t, &ch);
                for &a in &vs {
                    for &b in &vs {
                        for &c in &[-1.2, -0.3, 0.0, 0.4, 1.7] {
                            let (vgs, vds, vbs) = (g(a, b), g(c, a), g(b - 0.5, c));
                            let chn = channel_l(&r, vgs, vds, vbs);
                            let (qd, cdq) = jct_charge_l(&r, vbs - vds, true);
                            let (qs, csq) = jct_charge_l(&r, vbs, false);
                            let (jc, jg) =
                                junction_l::<W2>(r.drain_sat(), r.vt(), W2::splat(1e-12), vbs);
                            let ic = intrinsic_l::<W2>(r.tphi(), vgs, vds, vbs);
                            for (k, p) in [pa, pb].into_iter().enumerate() {
                                let lane = |v: <W2 as Lanes>::F| W2::get(v, k);
                                let (x, y, z) = (lane(vgs), lane(vds), lane(vbs));
                                let s = super::super::channel(p, x, y, z);
                                let got =
                                    [chn.cdrain, chn.gm, chn.gds, chn.gmbs, chn.von, chn.vgst]
                                        .map(|v| lane(v).to_bits());
                                let want = [s.cdrain, s.gm, s.gds, s.gmbs, s.von, s.vgst]
                                    .map(f64::to_bits);
                                assert_eq!(got, want, "channel lane {k} {x} {y} {z}");
                                let sd = super::super::jct_charge(p, z - y, true);
                                let ss = super::super::jct_charge(p, z, false);
                                assert_eq!(
                                    [qd, cdq, qs, csq].map(|v| lane(v).to_bits()),
                                    [sd.0, sd.1, ss.0, ss.1].map(f64::to_bits),
                                    "jct_charge lane {k} {y} {z}"
                                );
                                let sj = super::super::junction(p.drain_sat, p.vt, 1e-12, z);
                                assert_eq!(
                                    [lane(jc).to_bits(), lane(jg).to_bits()],
                                    [sj.0.to_bits(), sj.1.to_bits()]
                                );
                                let si = super::super::intrinsic(p.tphi, x, y.abs(), z);
                                let li = intrinsic_l::<W2>(r.tphi(), vgs, W2::abs(vds), vbs);
                                for q in 0..3 {
                                    assert_eq!(
                                        lane(li.q[q]).to_bits(),
                                        si.q[q].to_bits(),
                                        "q{q} lane {k} {x} {} {z}",
                                        y.abs()
                                    );
                                    for j in 0..3 {
                                        assert_eq!(
                                            lane(li.d[q][j]).to_bits(),
                                            si.d[q][j].to_bits(),
                                            "d{q}{j} lane {k}"
                                        );
                                    }
                                }
                                let _ = &ic;
                            }
                        }
                    }
                }
            }
        }
    }
}
