//! The VDMOS group on the lane framework (`crate::lanes`, README "Lane framework"): one generic
//! kernel; T0 runs it at width 1 without skipping, T1 at width 1 with exact skipping (every
//! width gives the same bits). Per evaluation: (1) the exact-skip test; (2) the convergence
//! test and limiting per active lane (scalar, into per-position scratch); (3) per chunk the
//! channel, body diode, Cgd and body-diode charges and the stamps as vectors, then the chunk's
//! lanes committed in lane order. The lane functions are the scalar spec functions of `mod.rs`
//! with the same operations; `kernel_tests` checks them against the scalar functions.

use fs_ir::{InstId, UnknownKind};
use fs_spec::limit::{fetlim, limvds};

use super::{
    DP, GP, N_STATES, S_CD, S_CDD, S_GDD, S_GDS, S_GM, S_IQD, S_IQGD, S_MODE, S_QD, S_QGD, S_VD,
    S_VDS, S_VGS, SP, VdmosParams,
};
use crate::api::{
    CellId, Class, DISCARD, DecisionId, Decisions, Decline, EvalError, Group, Init, IterCx,
    IterStatus, Phase, PhaseCx, PlanCx, States, Tier,
};
use crate::diode::{self, ChargeConsts, DiodeK, DiodeKL};
use crate::lanes::{self, Chunk, Lanes, S1};

crate::lane_table! {
    /// Per-instance VDMOS constants (channel, Cgd; the body diode's are a [`DiodeK`]).
    pub struct VdmosK / VdmosKL {
        typ, vto, beta, lambda, mtr, ksub, theta, cgd_s, cgd_y, a,
    }
}

impl VdmosK {
    pub fn of(p: &VdmosParams) -> VdmosK {
        VdmosK {
            typ: p.typ,
            vto: p.vto,
            beta: p.beta,
            lambda: p.lambda,
            mtr: p.mtr,
            ksub: p.ksub,
            theta: p.theta,
            cgd_s: p.cgd_s,
            cgd_y: p.cgd_y,
            a: p.a,
        }
    }
}

/// [`super::Chan`] per lane.
pub struct ChanL<L: Lanes> {
    pub cdrain: L::F,
    pub gm: L::F,
    pub gds: L::F,
    pub vgst: L::F,
    pub vdss: L::F,
}

/// [`super::channel`] per lane (`vds >= 0` in the mode frame); `off`: the lanes whose channel
/// does not conduct (`oneway` in inverse mode), all zeros there.
#[inline(always)]
pub fn channel_l<L: Lanes>(r: &VdmosKL<L>, off: L::M, vgs: L::F, vds: L::F) -> ChanL<L> {
    let zero = L::splat(0.0);
    let one = L::splat(1.0);
    let half = L::splat(0.5);
    let x = vgs - r.vto();
    let ksub = r.ksub();
    let soft = L::gt(ksub, zero);
    let (vgst_s, dvgst_s) = lanes::region::<L, _>(
        soft,
        || {
            let u = x / L::sel(soft, ksub, one);
            let e = L::exp(-L::abs(u));
            let sp = L::fmax(u, zero) + L::log1p(e);
            let sig = L::sel(L::ge(u, zero), one / (one + e), e / (one + e));
            (ksub * sp, sig)
        },
        || (zero, zero),
    );
    let pos = L::gt(x, zero);
    let vgst = L::sel(soft, vgst_s, L::sel(pos, x, zero));
    let dvgst = L::sel(soft, dvgst_s, L::sel(pos, one, zero));
    let (beta, lambda, mtr) = (r.beta(), r.lambda(), r.mtr());
    let vdss = vds * mtr;
    let t0 = one + lambda * vds;
    let betap = beta * t0;
    let sat = L::le(vgst, vdss);
    let w = vgst - half * vdss;
    let cdrain = L::sel(sat, betap * vgst * vgst * half, betap * vdss * w);
    let gm = L::sel(sat, betap * vgst * dvgst, betap * vdss * dvgst);
    let gds = L::sel(
        sat,
        half * beta * lambda * vgst * vgst,
        beta * lambda * vdss * w + betap * mtr * (vgst - vdss),
    );
    // theta (super::theta_scale) on the lanes with theta != 0, the others unchanged
    let theta = r.theta();
    let deg = L::gt(theta, zero); // theta >= 0 (resolve)
    let (cdrain, gm, gds) = lanes::region::<L, _>(
        deg,
        || {
            let f = one / (one + theta * vgst);
            (
                L::sel(deg, cdrain * f, cdrain),
                L::sel(deg, gm * f - cdrain * theta * dvgst * f * f, gm),
                L::sel(deg, gds * f, gds),
            )
        },
        || (cdrain, gm, gds),
    );
    let o = |v: L::F| L::sel(off, zero, v);
    ChanL {
        cdrain: o(cdrain),
        gm: o(gm),
        gds: o(gds),
        vgst: o(vgst),
        vdss: o(vdss),
    }
}

/// [`super::body_junction`] per lane; `bvm`: lanes with BV, `pch`: pchan lanes.
#[inline(always)]
pub fn body_junction_l<L: Lanes>(d: &DiodeKL<L>, bvm: L::M, pch: L::M, vd: L::F) -> (L::F, L::F) {
    let e = L::exp(vd / d.vte());
    let cd = d.csat() * (e - L::splat(1.0));
    let gd = d.csat() * e / d.vte();
    let fk = L::gt(vd, d.vkf());
    let (cd, gd) = lanes::region::<L, _>(
        fk,
        || {
            let cl = d.ckf() + d.gmax() * (vd - d.vkf());
            (L::sel(fk, cl, cd), L::sel(fk, d.gmax(), gd))
        },
        || (cd, gd),
    );
    lanes::region::<L, _>(
        bvm,
        || {
            let x = -(d.bv() + vd);
            let bk = L::mand(bvm, L::gt(x, d.xkb()));
            let eb = d.ibv() * L::exp(L::sel0(bvm, x / d.vtb()));
            let (eb, gb) = lanes::region::<L, _>(
                bk,
                || {
                    let cl = d.ckb() + d.gmax() * (x - d.xkb());
                    (L::sel(bk, cl, eb), L::sel(bk, d.gmax(), eb / d.vtb()))
                },
                || (eb, eb / d.vtb()),
            );
            let cdb = L::sel(pch, cd + eb, cd - eb);
            let gdb = L::sel(pch, gd - gb, gd + gb);
            (L::sel(bvm, cdb, cd), L::sel(bvm, gdb, gd))
        },
        || (cd, gd),
    )
}

/// [`super::cgd_charge`] per lane.
#[inline(always)]
pub fn cgd_charge_l<L: Lanes>(r: &VdmosKL<L>, vgd: L::F) -> (L::F, L::F) {
    let zero = L::splat(0.0);
    let one = L::splat(1.0);
    let (s, y, a) = (r.cgd_s(), r.cgd_y(), r.a());
    let lin = L::eq(a, zero);
    let pos = L::mand(L::mnot(lin), L::gt(vgd, zero));
    let neg = L::mand(L::mnot(lin), L::mnot(L::gt(vgd, zero)));
    let x = a * vgd;
    let (ql, cl) = (y * vgd, y);
    let (qp, cp) = lanes::region::<L, _>(
        pos,
        || {
            let xp = L::sel(pos, x, zero);
            let lncosh =
                x - L::splat(std::f64::consts::LN_2) + L::log1p(L::exp(L::splat(-2.0) * xp));
            (s / a * lncosh + y * vgd, s * L::tanh(xp) + y)
        },
        || (zero, zero),
    );
    let (qn, cn) = lanes::region::<L, _>(
        neg,
        || {
            let xn = L::sel(neg, x, zero);
            let at = L::atan(xn);
            let q = s * (vgd * at - L::log1p(xn * xn) / (L::splat(2.0) * L::sel(neg, a, one)))
                + y * vgd;
            (q, s * at + y)
        },
        || (zero, zero),
    );
    (
        L::sel(pos, qp, L::sel(neg, qn, ql)),
        L::sel(pos, cp, L::sel(neg, cn, cl)),
    )
}

/// One VDMOS as the kernel reads it.
struct VLane {
    k: VdmosK,
    /// The body diode's constants.
    dk: DiodeK,
    /// d', g', s', b' (body diode anode), D (external drain).
    u: [u32; 5],
    st: u32,
    dec: [DecisionId; 4],
    /// 3x3 channel block over (d', g', s'), rhs d' g' s', diode 2x2 over (b', D), rhs b' D.
    cells: [CellId; 18],
    oneway: bool,
    pch: bool,
    has_bv: bool,
    has_cgd: bool,
    has_qd: bool,
    grds: f64,
}

/// Inputs of the exact-skip test: x at the five nodes and the whole state0 slice (every state
/// the evaluation reads: the limited voltages, the previous load's currents and conductances
/// of the CONVFAIL residual and, for FSSPEC-2 S1, the charges and charge currents;
/// skip-record rule, merge-nwb).
const N_IN: usize = 5 + N_STATES;

/// Exact-skip record of one lane.
struct Rec {
    last_in: [u64; N_IN],
    have: bool,
    st_out: [f64; N_STATES],
    noncon: bool,
    convfail: bool,
    /// FSSPEC-2 S1: a charge residual failed (meaningful only if `lin_chk`: the evaluation ran
    /// with `IterCx::lin_check`).
    lin_fail: bool,
    lin_chk: bool,
}

struct Scratch {
    vgs: Vec<f64>,
    vds: Vec<f64>,
    vd: Vec<f64>,
    noncon: Vec<bool>,
}

pub(super) struct VdmosGroup {
    /// `(evaluated, total)` lanes of the last load (diagnostic, `Group::eval_lanes`).
    evald: (u32, u32),
    lanes: Vec<VLane>,
    inst: Vec<InstId>,
    /// Terminal probes Id, Ig, Is: whether Cgs is a declared core
    /// capacitor (g', s'), and the AC form of each probe.
    cgs_decl: Vec<bool>,
    acp: Vec<[crate::api::AcProbe; 3]>,
    /// Cgd at the OP of the last `ac_load` (the gate's small-signal row, `AcProbe::Row`).
    acgd: Vec<f64>,
    p: Vec<VdmosParams>,
    kq: Vec<ChargeConsts>,
    /// Rd, Rs, Rg, Rb, Rds: 4 cells each (aa, ab, ba, bb).
    cconst: Vec<[CellId; 20]>,
    /// Noise: external gate and source, and `[KF, AF, T (Celsius), m]`.
    nz_ext: Vec<[u32; 2]>,
    nz: Vec<[f64; 4]>,
    /// Whether the instance has noise sources (false: `noiseless` model flag, probe nz_vdnl).
    nz_on: Vec<bool>,
    rec: Vec<Rec>,
    act: Vec<u32>,
    sc: Scratch,
    phase: Phase,
    key: [u64; 8],
    key_valid: bool,
    gmin: f64,
    reltol: f64,
    abstol: f64,
}

/// CONVFAIL (FLOAT only): the previous load `o` (`[vgs, vds, mode, cd, gm, gds, vd, cdd, gdd]`)
/// predicts the channel current `cdhat` and the body-diode current `cddhat` at this load's
/// (limited) voltages; compared with this load's `cd` and `cdd` (resistive parts).
#[inline]
fn conv_fail(tol: (f64, f64), o: &[f64], vgs: f64, vds: f64, vd: f64, cd: f64, cdd: f64) -> bool {
    let (reltol, abstol) = tol;
    let (vgs0, vds0, mode0, cd0, gm0, gds0) =
        (o[S_VGS], o[S_VDS], o[S_MODE], o[S_CD], o[S_GM], o[S_GDS]);
    let (vd0, cdd0, gdd0) = (o[S_VD], o[S_CDD], o[S_GDD]);
    let delvgs = vgs - vgs0;
    let delvds = vds - vds0;
    let delvgd = (vgs - vds) - (vgs0 - vds0);
    let cdhat = if mode0 >= 0.0 {
        cd0 + gm0 * delvgs + gds0 * delvds
    } else {
        cd0 - gm0 * delvgd + gds0 * delvds
    };
    let tol = reltol * fs_spec::fmax(cdhat.abs(), cd.abs()) + abstol;
    let cddhat = cdd0 + gdd0 * (vd - vd0);
    let told = reltol * fs_spec::fmax(cddhat.abs(), cdd.abs()) + abstol;
    !((cdhat - cd).abs() <= tol) || (cddhat - cdd).abs() > told
}

/// Limited (vgs, vds, vd) of this iteration and whether limiting fired (mode rules).
#[inline]
fn limited(
    l: &VLane,
    p: &VdmosParams,
    cx: &IterCx,
    st: &States,
    raw: [f64; 3],
) -> ([f64; 3], bool) {
    let s = l.st as usize;
    let init = cx.mode.init;
    let mut lim = false;
    let v = match init {
        // channel at threshold (off, both types); body diode at vcrit in the nchan terminal
        // frame, i.e. reverse biased for pchan (LTspice 17.2.4; sec. 3)
        Init::Jct => [l.k.vto, 0.0, l.k.typ * l.dk.vcrit],
        _ => {
            // previous load: state0 within an attempt; the accepted point's (hist[0]) at the
            // first iteration of a step (INITTRAN/INITPRED)
            let h = if matches!(init, Init::Pred | Init::Tran) {
                &st.hist[0][s..s + N_STATES]
            } else {
                &st.s0[s..s + N_STATES]
            };
            let (pvgs, pvds, pvd) = (h[S_VGS], h[S_VDS], h[S_VD]);
            let (mut vgs, mut vds, vd_new) = if init == Init::Pred {
                let xf = cx.step.h / cx.step.delta_old[1];
                let (h1, h2) = (&st.hist[0][s..s + N_STATES], &st.hist[1][s..s + N_STATES]);
                (
                    (1.0 + xf) * h1[S_VGS] - xf * h2[S_VGS],
                    (1.0 + xf) * h1[S_VDS] - xf * h2[S_VDS],
                    (1.0 + xf) * h1[S_VD] - xf * h2[S_VD],
                )
            } else {
                (raw[0], raw[1], raw[2])
            };
            let vgd = vgs - vds;
            let vgdo = pvgs - pvds;
            let vto = l.k.vto;
            if pvds >= 0.0 {
                let (v, l1) = fetlim(vgs, pvgs, vto);
                vgs = v;
                vds = vgs - vgd;
                let (v, l2) = limvds(vds, pvds);
                vds = v;
                lim |= l1 | l2;
            } else {
                let (v, l1) = fetlim(vgd, vgdo, vto);
                vds = vgs - v;
                let (w, l2) = limvds(-vds, -pvds);
                vds = -w;
                vgs = v + vds;
                lim |= l1 | l2;
            }
            let (vd, l3) = diode::limit(&p.dio, vd_new, pvd);
            lim |= l3;
            [vgs, vds, vd]
        }
    };
    (v, lim)
}

impl VdmosGroup {
    fn step_key(cx: &IterCx, gmin: f64) -> [u64; 8] {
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
        ]
    }

    /// The evaluation with chunk width `L` (T0 without skipping, T1 with; both at [`S1`]).
    fn eval<L: Lanes>(
        &mut self,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
        skip_ok: bool,
    ) -> Result<IterStatus, EvalError> {
        let float = cx.mode.init == Init::Float;
        // (1) skip test: x at the five nodes and the whole state0 slice bitwise unchanged; a
        // hit restores every state of the last evaluation (cells and decisions still hold its
        // values, which passed the finiteness test: api.rs contract). Only a FLOAT evaluation
        // is recorded (INITPRED/INITTRAN read other inputs). FSSPEC-2 S1 (`lin_check`): a
        // record evaluated without the check is reused only if it was a fixed point (states
        // out equal states in: this load's voltages and charges equal the previous load's,
        // residual exactly 0); otherwise the lane is evaluated.
        let lin_check = cx.lin_check;
        let mut na = 0;
        for (i, l) in self.lanes.iter().enumerate() {
            let s = l.st as usize;
            let mut inp = [0u64; N_IN];
            for (k, &u) in l.u.iter().enumerate() {
                inp[k] = x[u as usize].to_bits();
            }
            for (k, v) in st.s0[s..s + N_STATES].iter().enumerate() {
                inp[5 + k] = v.to_bits();
            }
            let r = &mut self.rec[i];
            if skip_ok & r.have & lanes::same_bits(&r.last_in, &inp) {
                let fixed = || {
                    r.st_out
                        .iter()
                        .zip(&inp[5..])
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
            r.last_in = inp;
            r.have = false;
            self.act[na] = i as u32;
            na += 1;
        }
        self.evald = (na as u32, self.lanes.len() as u32);
        // (2) limiting per active lane (the convergence test needs this load's currents: in the
        // commit)
        for j in 0..na {
            let i = self.act[j] as usize;
            let l = &self.lanes[i];
            let typ = l.k.typ;
            let xv = |k: usize| x[l.u[k] as usize];
            let raw = [
                typ * (xv(GP) - xv(SP)),
                typ * (xv(DP) - xv(SP)),
                typ * (xv(3) - xv(4)),
            ];
            let (v, nc) = limited(l, &self.p[i], cx, st, raw);
            let sc = &mut self.sc;
            sc.vgs[j] = v[0];
            sc.vds[j] = v[1];
            sc.vd[j] = v[2];
            sc.noncon[j] = nc;
        }
        // (3) vector math per chunk, commit in lane order; the first non-finite stamp stops
        // the evaluation (later lanes not committed, records of all lanes invalid)
        if na > 0 {
            lanes::pad(&mut self.sc.vgs, na);
            lanes::pad(&mut self.sc.vds, na);
            lanes::pad(&mut self.sc.vd, na);
            let act = std::mem::take(&mut self.act);
            let mut res = Ok(());
            for ch in lanes::chunks::<L>(&act[..na]) {
                if let Err(i) = self.chunk::<L>(&ch, cx, st, out, dec, float) {
                    res = Err(i);
                    break;
                }
            }
            self.act = act;
            if let Err(i) = res {
                self.key_valid = false;
                return Err(EvalError {
                    inst: self.inst[i],
                    what: "VDMOS stamp not finite",
                });
            }
        }
        let mut status = IterStatus::default();
        for r in &self.rec {
            status.noncon += r.noncon as u32;
            status.convfail += r.convfail as u32;
            status.lin_fail += (lin_check && r.lin_fail) as u32;
        }
        Ok(status)
    }

    /// One chunk after limiting, then its lanes committed in lane order; `Err(lane)` for the
    /// first lane whose stamp is not finite (its states are written, its cells are not).
    #[allow(clippy::needless_range_loop)]
    #[inline(always)]
    fn chunk<L: Lanes>(
        &mut self,
        ch: &Chunk,
        cx: &IterCx,
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
        float: bool,
    ) -> Result<(), usize> {
        let zero = L::splat(0.0);
        let one = L::splat(1.0);
        let ls = ch.refs::<L, _, _>(&self.lanes, |l| l);
        let r = VdmosKL::<L>::of(ch.refs::<L, _, _>(&self.lanes, |l| &l.k));
        let d = DiodeKL::<L>::of(ch.refs::<L, _, _>(&self.lanes, |l| &l.dk));
        let charged = self.phase != Phase::DcOp;
        let tran = self.phase == Phase::Tran;
        let vgs = ch.at::<L>(&self.sc.vgs);
        let vds = ch.at::<L>(&self.sc.vds);
        let vd = ch.at::<L>(&self.sc.vd);
        let typ = r.typ();
        let gmin = L::splat(self.gmin);

        // channel (mode-normalized)
        let fwd = L::ge(vds, zero);
        let mode = L::sel(fwd, one, L::splat(-1.0));
        let vgsm = L::sel(fwd, vgs, vgs - vds);
        let vdsm = L::sel(fwd, vds, -vds);
        let oneway = L::mfrom_fn(|k| ls[k].oneway);
        let chn = channel_l(&r, L::mand(oneway, L::mnot(fwd)), vgsm, vdsm);
        let gx = gmin;

        // body diode: resistive part (states; convergence test) and with the charge (stamp)
        let bvm = L::mfrom_fn(|k| ls[k].has_bv);
        let pch = L::mfrom_fn(|k| ls[k].pch);
        let (cdj, gdj) = body_junction_l(&d, bvm, pch, vd);
        let (cdd_dc, gdd_dc) = (cdj + gmin * vd, gdj + gmin);
        let (mut cdd, mut gdd) = (cdd_dc, gdd_dc);

        // charges: TRANOP stores them (history of the first step), TRAN integrates
        let (mut gcgd, mut icgd) = (zero, zero);
        let (mut qgd, mut qd, mut iqd) = (zero, zero, zero);
        let vgd = vgs - vds;
        let hist_at = |h: &[f64], q: usize| L::from_fn(|k| h[ls[k].st as usize + q]);
        let integ = |q0: L::F, sq: usize, si: usize, cap: L::F| {
            let hq = [
                hist_at(st.hist[0], sq),
                hist_at(st.hist[1], sq),
                hist_at(st.hist[2], sq),
            ];
            lanes::integrate::<L>(cx.step, q0, hq, hist_at(st.hist[0], si), cap)
        };
        let cgdm = L::mfrom_fn(|k| ls[k].has_cgd);
        let qdm = L::mfrom_fn(|k| ls[k].has_qd);
        if charged {
            if L::any(cgdm) {
                let (q, c) = cgd_charge_l(&r, vgd);
                qgd = q;
                if tran {
                    let (geq, i0) = integ(q, S_QGD, S_IQGD, c);
                    gcgd = L::sel0(cgdm, geq);
                    icgd = L::sel0(cgdm, i0);
                }
            }
            if L::any(qdm) {
                let hasc = L::mnot(L::eq(d.czero(), zero));
                let below = L::mand(hasc, L::lt(vd, d.fcvj()));
                let sarg = diode::sarg_l(&d, below, vd);
                let (q, c) = diode::charge_l(&d, hasc, vd, cdj, gdj, sarg);
                qd = q;
                if tran {
                    let (geq, i0) = integ(q, S_QD, S_IQD, c);
                    iqd = i0;
                    gdd = L::sel(qdm, gdd + geq, gdd);
                    cdd = L::sel(qdm, cdd + i0, cdd);
                }
            }
        }

        // channel stamp (ngspice/SPICE3 MOS form) + Cgd
        let (gm, gds) = (chn.gm, chn.gds);
        let xnrm = L::sel(fwd, one, zero);
        let xrev = L::sel(fwd, zero, one);
        let cdreq = L::sel(
            fwd,
            typ * (chn.cdrain - gds * vds - gm * vgs),
            -typ * (chn.cdrain - gds * (-vds) - gm * vgd),
        );
        let ceqgd = typ * (icgd - gcgd * vgd);
        let a = [
            gds + xrev * gm + gx + gcgd,
            (xnrm - xrev) * gm - gcgd,
            -gds - xnrm * gm - gx,
            -gcgd,
            gcgd,
            zero,
            -gds - xrev * gm - gx,
            -(xnrm - xrev) * gm,
            gds + xnrm * gm + gx,
        ];
        let cdeq = typ * (cdd - gdd * vd);
        let rest = [
            ceqgd - cdreq,
            -ceqgd,
            cdreq,
            gdd,
            -gdd,
            -gdd,
            gdd,
            -cdeq,
            cdeq,
        ];
        let on = vgsm - r.vto();
        let bits = [
            L::gt(on, zero),
            L::le(chn.vgst, chn.vdss),
            fwd,
            L::gt(vd, d.vcrit()),
        ];
        let cross = [on, chn.vdss - chn.vgst, vds, vd - d.vcrit()];
        let ld = [
            vgs,
            vds,
            mode,
            mode * chn.cdrain,
            gm,
            gds,
            vd,
            cdd_dc,
            gdd_dc,
        ];
        // commit in lane order
        let tol = (self.reltol, self.abstol);
        let lin_chk = cx.lin_check && tran;
        let ag0 = cx.step.ag[0];
        let lin_ok = |q: f64, q0: f64, c0: f64, dv: f64, i0: f64, i1: f64| {
            (ag0 * (q - q0 - c0 * dv)).abs() <= tol.0 * fs_spec::fmax(i0.abs(), i1.abs()) + tol.1
        };
        // the stamp's finiteness for every lane at once: `v - v` is +0 for a finite value and
        // NaN otherwise, so the sum is NaN exactly in the lanes with a non-finite stamp value
        // (the verdict of `all_finite` over the lane's 18 values)
        #[allow(clippy::eq_op)]
        let nan = a.iter().chain(&rest).fold(zero, |acc, v| acc + (*v - *v));
        for k in 0..L::N {
            if k >= ch.n {
                break;
            }
            let (i, j) = (ch.idx[k], ch.j0 + k);
            let l = ls[k];
            let s = l.st as usize;
            let s0 = &mut st.s0[s..s + N_STATES];
            // CONVFAIL (FLOAT only) and the FSSPEC-2 S1 charge checks: the previous load
            // (state0 before this commit) linearized at this load's voltages
            let (mut cf, mut lf) = (false, false);
            if float {
                let g = |v: L::F| L::get(v, k);
                let (vgsk, vdsk, vdk) = (g(vgs), g(vds), g(vd));
                cf = conv_fail(tol, s0, vgsk, vdsk, vdk, g(mode * chn.cdrain), g(cdd_dc));
                if lin_chk {
                    let p = &self.p[i];
                    let (vgs0, vds0, vd0) = (s0[S_VGS], s0[S_VDS], s0[S_VD]);
                    if l.has_cgd {
                        let (_, c0) = super::cgd_charge(p, vgs0 - vds0);
                        let dv = (vgsk - vdsk) - (vgs0 - vds0);
                        lf |= !lin_ok(g(qgd), s0[S_QGD], c0, dv, s0[S_IQGD], g(icgd));
                    }
                    if l.has_qd {
                        let (cj0, gj0) = super::body_junction(p, vd0);
                        let (_, c0) = diode::charge(&p.dio, vd0, cj0, gj0);
                        lf |= !lin_ok(g(qd), s0[S_QD], c0, vdk - vd0, s0[S_IQD], g(iqd));
                    }
                }
            }
            if charged {
                if l.has_cgd {
                    s0[S_QGD] = L::get(qgd, k);
                    if tran {
                        s0[S_IQGD] = L::get(icgd, k);
                    }
                }
                if l.has_qd {
                    s0[S_QD] = L::get(qd, k);
                    if tran {
                        s0[S_IQD] = L::get(iqd, k);
                    }
                }
            }
            for (q, v) in ld.iter().enumerate() {
                s0[S_VGS + q] = L::get(*v, k);
            }
            if L::get(nan, k).is_nan() {
                return Err(i);
            }
            for (c, v) in l.cells.iter().zip(a.iter().chain(&rest)) {
                out[*c as usize] = L::get(*v, k);
            }
            for q in 0..4 {
                dec.bits[l.dec[q] as usize] = L::mget(bits[q], k);
                dec.cross[l.dec[q] as usize] = L::get(cross[q], k);
            }
            let rc = &mut self.rec[i];
            rc.st_out.copy_from_slice(s0);
            rc.have = float;
            rc.noncon = self.sc.noncon[j];
            rc.convfail = cf;
            rc.lin_fail = lf;
            rc.lin_chk = cx.lin_check;
        }
        Ok(())
    }

    /// Drain terminal current (into the device at D): channel + Rds + body diode + Cgd.
    /// The channel and body diode currents are the last load's; at a `.op`/`.dc` point (phase
    /// DCOP) they are evaluated at `x` instead where `x`'s (unlimited) junction voltages differ
    /// bitwise from that load's ([`VdmosGroup::dc_at`]).
    fn drain_current(&self, i: usize, x: &[f64], st: &States, tran: bool) -> f64 {
        let l = &self.lanes[i];
        let s = l.st as usize;
        let s0 = &st.s0[s..s + N_STATES];
        let [udp, _, usp, _, _] = l.u;
        let typ = l.k.typ;
        let (cd, cdd) = if self.phase == Phase::DcOp {
            self.dc_at(i, x, s0)
        } else {
            (s0[S_CD], s0[S_CDD])
        };
        let mut c = typ * (cd - cdd);
        if tran && l.has_qd {
            c -= typ * s0[S_IQD];
        }
        c += l.grds * (x[udp as usize] - x[usp as usize]);
        if tran && l.has_cgd {
            c -= typ * s0[S_IQGD];
        }
        c
    }

    /// (as for diodes for B sources): the channel current
    /// (`mode * cdrain`, state `S_CD`) and the body diode's DC current with gmin (`S_CDD`) at
    /// the returned solution `x`, by the scalar spec functions the lanes equal bitwise
    /// (`lane_functions_equal_scalar_functions`), without limiting; the last load's states where
    /// its junction voltages are `x`'s bitwise. LTspice 17.2.4 reports `Id` at the final point:
    /// probe tests/decks/core/opcur_vd_op.net, KCL 7e-6 A with the same V(x) bits, while the last
    /// load's value was one Newton iterate stale (0.054 A of 99 A). Reads only.
    fn dc_at(&self, i: usize, x: &[f64], s0: &[f64]) -> (f64, f64) {
        let l = &self.lanes[i];
        let typ = l.k.typ;
        let xv = |k: usize| x[l.u[k] as usize];
        let (vgs, vds, vd) = (
            typ * (xv(GP) - xv(SP)),
            typ * (xv(DP) - xv(SP)),
            typ * (xv(3) - xv(4)),
        );
        if vgs.to_bits() == s0[S_VGS].to_bits()
            && vds.to_bits() == s0[S_VDS].to_bits()
            && vd.to_bits() == s0[S_VD].to_bits()
        {
            return (s0[S_CD], s0[S_CDD]);
        }
        let p = &self.p[i];
        let fwd = vds >= 0.0;
        let (mode, vgsm, vdsm) = if fwd {
            (1.0, vgs, vds)
        } else {
            (-1.0, vgs - vds, -vds)
        };
        let cdrain = if l.oneway && !fwd {
            0.0
        } else {
            super::channel(p, vgsm, vdsm).cdrain
        };
        let cdj = super::body_junction(p, vd).0;
        (mode * cdrain, cdj + self.gmin * vd)
    }
}

impl Group for VdmosGroup {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::States
    }
    /// A limited VDMOS is turning on hard: the limiting cut (4.2 16) answers it with `h/8`.
    fn noncon_class(&self) -> crate::api::NonconClass {
        crate::api::NonconClass::CutLimit
    }
    fn eval_lanes(&self) -> Option<(u32, u32)> {
        Some(self.evald)
    }
    /// Small signal: `G` = the DC load at the OP; `C` = Cgd(vgd) and
    /// the body-diode charge capacitance at the OP (Cgs is a core-owned linear capacitor).
    /// Probe `tests/decks/ac/ac_vdmos`.
    fn ac_support(&self) -> crate::api::AcSupport {
        crate::api::AcSupport::Static
    }
    /// Noise (LTspice probes tests/decks/noise/nz_vd): columns
    /// `rd`, `rs`, `rg`, `rb` (thermal `4kT*g` of the series resistances), `sid` = channel
    /// thermal `8/3*kT*gm`, `fid` = flicker `KF*gm^2/(Cox*W*L*m*f^AF)` with MOS1's defaults
    /// (TOX 1e-7, W = L = 100u), both across (d', s').
    fn noise_support(&self) -> bool {
        true
    }
    /// A `noiseless` VDMOS has no columns and adds nothing (LTspice probe nz_vdnl).
    fn noise_names(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for (&i, _) in self.inst.iter().zip(&self.nz_on).filter(|&(_, &on)| on) {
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
        // MOS1's oxide capacitance at its default TOX and W = L = 100u
        const CWL: f64 = 3.9 * 8.854214871e-12 / 1e-7 * crate::mos1::DEF_W * crate::mos1::DEF_L;
        let it = self
            .lanes
            .iter()
            .zip(&self.p)
            .zip(self.nz_ext.iter().zip(&self.nz))
            .zip(&self.nz_on)
            .filter(|&(_, &on)| on)
            .map(|(x, _)| x);
        for (j, ((l, p), (&[gt, s], &[kf, af, tc, m]))) in it.enumerate() {
            let k = 6 * j as u32;
            let [dp, gp, sp, bp, d] = l.u;
            for (c, gv, a, b) in [
                (0, p.gd, d, dp),
                (1, p.gs, s, sp),
                (2, p.gg, gt, gp),
                (3, p.gb, s, bp),
            ] {
                if gv > 0.0 && a != b {
                    sink(k + c, a, b, Psd::White(thermal(tc, gv)));
                }
            }
            let gm = st.s0[l.st as usize + S_GM].abs();
            let t = tc + CTOK;
            if t > 0.0 {
                sink(k + 4, dp, sp, Psd::White(8.0 / 3.0 * BOLTZ * t * gm));
            }
            if kf != 0.0 {
                sink(
                    k + 5,
                    dp,
                    sp,
                    Psd::OverPowF {
                        num: kf * gm * gm,
                        den: CWL * m,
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
            .zip(self.nz.iter().zip(&self.nz_on))
            .filter(|(_, (_, on))| **on)
            .map(|((l, p), (nz, _))| (l, p, nz))
            .map(|(l, p, nz)| {
                let s0 = &st.s0[l.st as usize..l.st as usize + N_STATES];
                let vds = s0[S_VDS];
                let fwd = vds >= 0.0;
                let vgs = if fwd { s0[S_VGS] } else { s0[S_VGS] - vds };
                let c = super::channel(p, vgs, vds.abs());
                let on = c.vgst > c.vdss && (fwd || !p.oneway);
                let linear = on.then(|| {
                    let end = super::channel(p, vgs, c.vgst / p.mtr).gm;
                    let g = channel(1.0 - c.vdss / c.vgst, super::channel(p, vgs, 0.0).gds, end);
                    Psd::White(thermal(nz[2], g))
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
        let c = ac.c(Class::Iter);
        for (i, (l, p)) in self.lanes.iter().zip(&self.p).enumerate() {
            let s = l.st as usize;
            let s0 = &st.s0[s..s + N_STATES];
            let vgd = s0[S_VGS] - s0[S_VDS];
            let vd = s0[S_VD];
            let cgd = if p.has_cgd() {
                super::cgd_charge(p, vgd).1
            } else {
                0.0
            };
            let cqd = if p.has_qd() {
                let (cdj, gdj) = super::body_junction(p, vd);
                diode::charge(&p.dio, vd, cdj, gdj).1
            } else {
                0.0
            };
            if !(cgd.is_finite() && cqd.is_finite()) {
                return Err(EvalError {
                    inst: self.inst[i],
                    what: "VDMOS AC capacitance not finite",
                });
            }
            self.acgd[i] = cgd;
            let mut v = [0.0f64; 18];
            v[DP * 3 + DP] = cgd;
            v[DP * 3 + GP] = -cgd;
            v[GP * 3 + DP] = -cgd;
            v[GP * 3 + GP] = cgd;
            v[12] = cqd;
            v[13] = -cqd;
            v[14] = -cqd;
            v[15] = cqd;
            for k in 0..16 {
                if !(9..12).contains(&k) {
                    c[l.cells[k] as usize] = v[k];
                }
            }
        }
        Ok(())
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.phase = cx.phase;
        self.gmin = cx.run.gmin;
        self.reltol = cx.run.reltol;
        self.abstol = cx.run.abstol;
        self.key_valid = false;
    }

    fn eval_const(&self, out: &mut [f64]) {
        for (p, cc) in self.p.iter().zip(&self.cconst) {
            for (k, gv) in [p.gd, p.gs, p.gg, p.gb, p.grds].into_iter().enumerate() {
                let c = &cc[4 * k..4 * k + 4];
                out[c[0] as usize] = gv;
                out[c[1] as usize] = -gv;
                out[c[2] as usize] = -gv;
                out[c[3] as usize] = gv;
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
        let skip_ok =
            tier == Tier::Fast && cx.mode.init == Init::Float && self.key_valid && self.key == key;
        self.key = key;
        self.key_valid = true;
        if tier == Tier::Ref {
            return self.eval::<S1>(cx, x, st, out, dec, false);
        }
        self.eval::<S1>(cx, x, st, out, dec, skip_ok)
    }

    /// FSSPEC-2 S1 inside the load: CONVFAIL is the residual of the channel and body-diode
    /// (resistive) currents; with `IterCx::lin_check` the load also tests the body-diode and
    /// Cgd charge currents (`Rec::lin_fail`).
    fn lin_check(&self) -> bool {
        true
    }

    fn convfail_insts(&self, sink: &mut dyn FnMut(InstId)) {
        for (&inst, r) in self.inst.iter().zip(&self.rec) {
            if r.convfail {
                sink(inst);
            }
        }
    }

    fn consistency(&mut self, cx: &IterCx, x: &[f64], st: &mut States) -> Option<bool> {
        use super::{body_junction, cgd_charge, channel};
        let (reltol, abstol, gmin) = (cx.step.run.reltol, cx.step.run.abstol, self.gmin);
        let tran = self.phase == Phase::Tran;
        for (l, p) in self.lanes.iter().zip(&self.p) {
            let s = l.st as usize;
            let s0 = &st.s0[s..s + N_STATES];
            let [udp, ugp, usp, ub, ud] = l.u;
            let xv = |u: u32| x[u as usize];
            let (vgs0, vds0, vd0) = (s0[S_VGS], s0[S_VDS], s0[S_VD]);
            let vgs1 = p.typ * (xv(ugp) - xv(usp));
            let vds1 = p.typ * (xv(udp) - xv(usp));
            let vd1 = p.typ * (xv(ub) - xv(ud));
            // channel: drain current as a function of (vgs, vds)
            let ids = |vgs: f64, vds: f64| -> (f64, f64, f64) {
                if vds >= 0.0 {
                    let c = channel(p, vgs, vds);
                    (c.cdrain, c.gm, c.gds)
                } else {
                    // inverse: I = -f(vgs - vds, -vds); dI/dvgs = -gm; dI/dvds = gm + gds
                    let c = if p.oneway {
                        super::OFF
                    } else {
                        channel(p, vgs - vds, -vds)
                    };
                    (-c.cdrain, -c.gm, c.gm + c.gds)
                }
            };
            let (f0, gm0, gds0) = ids(vgs0, vds0);
            let (f1, _, _) = ids(vgs1, vds1);
            let (f0, f1) = (f0 + gmin * vds0, f1 + gmin * vds1);
            let r = f1 - (f0 + gm0 * (vgs1 - vgs0) + (gds0 + gmin) * (vds1 - vds0));
            let tol = reltol * fs_spec::fmax(f1.abs(), f0.abs()) + abstol;
            if !(r.abs() <= tol) {
                return Some(false);
            }
            // body diode (+ its charge)
            let (c0, g0) = body_junction(p, vd0);
            let (c1, _) = body_junction(p, vd1);
            let del = vd1 - vd0;
            let (f0, f1) = (c0 + gmin * vd0, c1 + gmin * vd1);
            let mut r = f1 - (f0 + (g0 + gmin) * del);
            if tran && p.has_qd() {
                let (q0, cap0) = diode::charge(&p.dio, vd0, c0, g0);
                let (q1, _) = diode::charge(&p.dio, vd1, c1, 0.0);
                r += cx.step.ag[0] * (q1 - q0 - cap0 * del);
            }
            let tol = reltol * fs_spec::fmax(f1.abs(), f0.abs()) + abstol;
            if !(r.abs() <= tol) {
                return Some(false);
            }
            // gate-drain charge
            if tran && p.has_cgd() {
                let (vgd0, vgd1) = (vgs0 - vds0, vgs1 - vds1);
                let (q0, c0) = cgd_charge(p, vgd0);
                let (q1, _) = cgd_charge(p, vgd1);
                let r = cx.step.ag[0] * (q1 - q0 - c0 * (vgd1 - vgd0));
                let i0 = s0[S_IQGD];
                let tol = reltol * i0.abs() + abstol;
                if !(r.abs() <= tol) {
                    return Some(false);
                }
            }
        }
        Some(true)
    }

    /// LTspice's order Id, Ig, Is (devprobe of3_def_*, vd_op).
    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for &i in &self.inst {
            sink(i, "Id");
            sink(i, "Ig");
            sink(i, "Is");
        }
    }

    /// `Id` ([`VdmosGroup::drain_current`]), `Ig` = the Cgd charge current (the core adds
    /// Cgs, [`Group::probe_caps`]), `Is` = minus their sum (KCL).
    fn currents(&self, x: &[f64], st: &States, out: &mut [f64]) {
        let tran = self.phase == Phase::Tran;
        for (i, o) in out.chunks_exact_mut(3).enumerate().take(self.lanes.len()) {
            let l = &self.lanes[i];
            let id = self.drain_current(i, x, st, tran);
            let ig = if tran && l.has_cgd {
                l.k.typ * st.s0[l.st as usize + S_IQGD]
            } else {
                0.0
            };
            o[0] = id;
            o[1] = ig;
            o[2] = -(id + ig);
        }
    }

    /// Cgs (g', s'): into the gate, out of the source.
    fn probe_caps(&self, k: usize, sink: &mut dyn FnMut(u32, f64)) {
        if self.cgs_decl[k / 3] {
            match k % 3 {
                1 => sink(0, 1.0),
                2 => sink(0, -1.0),
                _ => {}
            }
        }
    }

    fn ac_probe(&self, k: usize) -> crate::api::AcProbe {
        self.acp[k / 3][k % 3]
    }

    /// `Ig`: `jw*Cgd*(v(g') - v(d'))` (the DC load has no gate conductance; Cgs comes from
    /// [`Group::probe_caps`]).
    fn ac_probe_row(&self, k: usize, sink: &mut dyn FnMut(u32, f64, f64)) {
        if k % 3 == 1 {
            let (l, c) = (&self.lanes[k / 3], self.acgd[k / 3]);
            sink(l.u[GP], 0.0, c);
            sink(l.u[DP], 0.0, -c);
        }
    }
}

/// S1: plan a VDMOS group (`super::Vdmos` delegates here).
pub(super) fn plan(
    insts: &[InstId],
    cx: &mut dyn PlanCx,
) -> Result<Option<Box<dyn Group>>, Decline> {
    let run = *cx.run();
    let n = insts.len();
    let m = n + lanes::MAX_N;
    let mut g = VdmosGroup {
        evald: (0, 0),
        lanes: Vec::with_capacity(n),
        inst: Vec::with_capacity(n),
        cgs_decl: Vec::with_capacity(n),
        acp: Vec::with_capacity(n),
        acgd: vec![0.0; n],
        p: Vec::with_capacity(n),
        kq: Vec::with_capacity(n),
        cconst: Vec::with_capacity(n),
        nz_ext: Vec::with_capacity(n),
        nz: Vec::with_capacity(n),
        nz_on: Vec::with_capacity(n),
        rec: Vec::with_capacity(n),
        act: vec![0; n],
        sc: Scratch {
            vgs: vec![0.0; m],
            vds: vec![0.0; m],
            vd: vec![0.0; m],
            noncon: vec![false; m],
        },
        phase: Phase::Tran,
        key: [0; 8],
        key_valid: false,
        gmin: run.gmin,
        reltol: run.reltol,
        abstol: run.abstol,
    };
    for &i in insts {
        let p = super::resolve(cx.circuit(), i, run.temp, run.tnom, run.gmin)?;
        let terms = cx.circuit().instances[i as usize].terminals.clone();
        let (d, gt, s) = match terms.as_slice() {
            [d, g, s] => (*d, *g, *s),
            [d, g, s, b] if b == s => (*d, *g, *s),
            [_, _, _, _] => {
                return Err(super::decline(
                    "lt:model:VDMOS:bulk",
                    i,
                    "VDMOS with a 4th node different from the source (LTspice: fatal \
                     error, the source and bulk must be the same node)",
                ));
            }
            _ => {
                return Err(super::decline(
                    "lt:model:VDMOS:terminals",
                    i,
                    "VDMOS needs 3 or 4 nodes",
                ));
            }
        };
        let mut node = |gv: f64, ext: u32, role: &str| {
            if gv > 0.0 {
                cx.internal(i, role, UnknownKind::Internal)
            } else {
                ext
            }
        };
        let dp = node(p.gd, d, "d'");
        let gp = node(p.gg, gt, "g'");
        let sp = node(p.gs, s, "s'");
        let bp = node(p.gb, s, "b'");
        let mut cconst = [DISCARD; 20];
        for (k, (gv, a, b)) in [
            (p.gd, d, dp),
            (p.gs, s, sp),
            (p.gg, gt, gp),
            (p.gb, s, bp),
            (p.grds, dp, sp),
        ]
        .into_iter()
        .enumerate()
        {
            if gv > 0.0 {
                cconst[4 * k] = cx.matrix(i, a, a, Class::Const);
                cconst[4 * k + 1] = cx.matrix(i, a, b, Class::Const);
                cconst[4 * k + 2] = cx.matrix(i, b, a, Class::Const);
                cconst[4 * k + 3] = cx.matrix(i, b, b, Class::Const);
            }
        }
        let has_cgd = p.has_cgd();
        let local = [dp, gp, sp];
        let mut cells = [DISCARD; 18];
        for r in 0..3 {
            for c in 0..3 {
                let used = match (r, c) {
                    (GP, SP) => false,
                    (GP, _) => has_cgd,
                    _ => true,
                };
                if used {
                    cells[r * 3 + c] = cx.matrix(i, local[r], local[c], Class::Iter);
                }
            }
        }
        cells[9] = cx.rhs(i, dp, Class::Iter);
        if has_cgd {
            cells[10] = cx.rhs(i, gp, Class::Iter);
        }
        cells[11] = cx.rhs(i, sp, Class::Iter);
        cells[12] = cx.matrix(i, bp, bp, Class::Iter);
        cells[13] = cx.matrix(i, bp, d, Class::Iter);
        cells[14] = cx.matrix(i, d, bp, Class::Iter);
        cells[15] = cx.matrix(i, d, d, Class::Iter);
        cells[16] = cx.rhs(i, bp, Class::Iter);
        cells[17] = cx.rhs(i, d, Class::Iter);
        if p.cgs != 0.0 {
            cx.capacitance(i, gp, sp, p.cgs, true);
        }
        let st = cx.states(i, N_STATES as u32);
        if p.has_qd() {
            cx.charge(i, st + S_QD as u32, st + S_IQD as u32);
        }
        if has_cgd {
            cx.charge(i, st + S_QGD as u32, st + S_IQGD as u32);
        }
        // region changes are C1-continuous: crossing-only decisions
        let dec = [
            cx.crossing(i),
            cx.crossing(i),
            cx.crossing(i),
            cx.crossing(i),
        ];
        let kq = ChargeConsts::new(&p.dio);
        g.lanes.push(VLane {
            k: VdmosK::of(&p),
            dk: DiodeK::of(&p.dio, &kq),
            u: [dp, gp, sp, bp, d],
            st,
            dec,
            cells,
            oneway: p.oneway,
            pch: p.typ < 0.0,
            has_bv: p.dio.tbv.is_some(),
            has_cgd,
            has_qd: p.has_qd(),
            grds: p.grds,
        });
        g.inst.push(i);
        g.cgs_decl.push(p.cgs != 0.0);
        // Ig: the device's gate row (Cgd and the core's Cgs, the only elements at g'; behind
        // RG the current through it). Id, Is: the core's row sum at a terminal node no other
        // terminal uses (at ground KCL over the others); one of them on a shared node: minus
        // the other two (KCL); both (d = s): not separable, NaN.
        let uniq = |t: usize| {
            let ext = [d, gt, s];
            !(0..3).any(|o| o != t && ext[o] == ext[t])
        };
        use crate::api::AcProbe;
        g.acp.push(match (uniq(0), uniq(2)) {
            (true, true) => [AcProbe::Terminal(0), AcProbe::Row, AcProbe::Terminal(2)],
            (true, false) => [AcProbe::Terminal(0), AcProbe::Row, AcProbe::Kcl],
            (false, true) => [AcProbe::Kcl, AcProbe::Row, AcProbe::Terminal(2)],
            (false, false) => [AcProbe::None, AcProbe::Row, AcProbe::None],
        });
        g.cconst.push(cconst);
        g.nz_ext.push([gt, s]);
        g.nz_on.push({
            let inst = &cx.circuit().instances[i as usize];
            let mp = crate::params::model_params(cx.circuit(), inst);
            crate::params::get(mp, "noiseless").is_none()
        });
        g.nz.push({
            let inst = &cx.circuit().instances[i as usize];
            let mp = crate::params::model_params(cx.circuit(), inst);
            [
                crate::params::num(mp, "kf").unwrap_or(0.0),
                crate::params::num(mp, "af").unwrap_or(1.0),
                inst.temp.unwrap_or(run.temp),
                inst.m,
            ]
        });
        g.rec.push(Rec {
            last_in: [0; N_IN],
            have: false,
            st_out: [0.0; N_STATES],
            noncon: false,
            convfail: false,
            lin_fail: false,
            lin_chk: false,
        });
        g.kq.push(kq);
        g.p.push(p);
    }
    Ok(Some(Box::new(g)))
}

#[cfg(test)]
mod kernel_tests {
    use super::*;
    use crate::diode::DiodeParams;
    use crate::lanes::W2;

    fn params(ksub: f64, a: f64, typ: f64, bv: Option<f64>, oneway: bool) -> VdmosParams {
        let dio = DiodeParams {
            csat: 1e-12,
            vte: 0.0259,
            vtb: 0.0259,
            vcrit: 0.62,
            tbv: bv,
            ibv: 1e-10,
            gspr: 0.0,
            czero: 1e-9,
            vj: 0.75,
            mj: 0.42,
            fc: 0.5,
            tt: 2e-8,
            ikf: 0.0,
            cap: crate::diode::JCap::new(1e12, 1e-12, 0.0259, 1e-10, 0.0259),
            gs: 1.0,
            rec: crate::diode::Rec::NONE,
            bvl: crate::diode::Bvl::NONE,
        };
        VdmosParams {
            typ,
            vto: typ * 2.5,
            beta: 5.0,
            lambda: 0.01,
            mtr: 1.3,
            ksub,
            theta: 0.0,
            oneway,
            gd: 0.0,
            gs: 0.0,
            gg: 0.0,
            gb: 0.0,
            grds: 0.0,
            cgs: 1e-9,
            cgd_s: 3.5e-10,
            cgd_y: 6.5e-10,
            a,
            dio,
        }
    }

    /// theta: gm and gds are the derivatives of the channel current (central differences),
    /// in subthreshold, saturation and triode, with and without ksubthres.
    #[test]
    fn theta_derivatives_match_differences() {
        for (ksub, theta) in [(0.0, 0.2), (0.1, 0.2), (0.05, 1.5)] {
            let p = VdmosParams {
                theta,
                ..params(ksub, 1.0, 1.0, None, false)
            };
            for (vgs, vds) in [(2.3, 5.0), (4.0, 5.0), (6.0, 1.0), (9.0, 0.3), (3.0, 0.05)] {
                let c = super::super::channel(&p, vgs, vds);
                let h = 1e-6;
                let id = |g: f64, d: f64| super::super::channel(&p, g, d).cdrain;
                let gm = (id(vgs + h, vds) - id(vgs - h, vds)) / (2.0 * h);
                let gds = (id(vgs, vds + h) - id(vgs, vds - h)) / (2.0 * h);
                assert!(
                    (c.gm - gm).abs() <= 1e-6 * (gm.abs() + 1e-3),
                    "gm {vgs} {vds}"
                );
                assert!(
                    (c.gds - gds).abs() <= 1e-6 * (gds.abs() + 1e-3),
                    "gds {vgs} {vds}"
                );
            }
        }
    }

    /// Lane functions at two lanes equal the scalar spec functions bitwise per lane.
    #[test]
    fn lane_functions_equal_scalar_functions() {
        let ps = [
            params(0.0, 1.0, 1.0, None, false),
            params(0.1, 0.5, -1.0, Some(40.0), true),
            params(0.05, 0.0, 1.0, Some(30.0), false),
            VdmosParams {
                theta: 0.2,
                ..params(0.1, 1.0, 1.0, None, false)
            },
            VdmosParams {
                theta: 1.5,
                ..params(0.0, 1.0, -1.0, None, false)
            },
        ];
        let vs = [-45.0, -3.0, -0.4, 0.0, 0.3, 0.7, 2.4, 2.6, 5.0, 41.0];
        let g = |a: f64, b: f64| W2::from_fn(|k| [a, b][k]);
        for pa in &ps {
            for pb in &ps {
                let t = [VdmosK::of(pa), VdmosK::of(pb)];
                let dt = [
                    DiodeK::of(&pa.dio, &ChargeConsts::new(&pa.dio)),
                    DiodeK::of(&pb.dio, &ChargeConsts::new(&pb.dio)),
                ];
                let ch = lanes::chunks::<W2>(&[0, 1]).next().unwrap();
                let r = VdmosKL::<W2>::new(&t, &ch);
                let d = DiodeKL::<W2>::new(&dt, &ch);
                let off = W2::mfrom_fn(|_| false);
                let bvm = W2::mfrom_fn(|k| [pa, pb][k].dio.tbv.is_some());
                let pch = W2::mfrom_fn(|k| [pa, pb][k].typ < 0.0);
                for &a in &vs {
                    for &b in &vs {
                        let (vgs, vds) = (g(a, b), g(b.abs(), a.abs()));
                        let c = channel_l(&r, off, vgs, vds);
                        let (bj, bg) = body_junction_l(&d, bvm, pch, g(a, b));
                        let (q, cq) = cgd_charge_l(&r, g(a - b, b - a));
                        for (k, p) in [pa, pb].into_iter().enumerate() {
                            let lane = |v: <W2 as Lanes>::F| W2::get(v, k).to_bits();
                            let (x, y) = ([a, b][k], [b.abs(), a.abs()][k]);
                            let s = super::super::channel(p, x, y);
                            assert_eq!(
                                [
                                    lane(c.cdrain),
                                    lane(c.gm),
                                    lane(c.gds),
                                    lane(c.vgst),
                                    lane(c.vdss)
                                ],
                                [s.cdrain, s.gm, s.gds, s.vgst, s.vdss].map(f64::to_bits),
                                "channel lane {k} {x} {y}"
                            );
                            let (sj, sg) = super::super::body_junction(p, x);
                            assert_eq!(
                                [lane(bj), lane(bg)],
                                [sj.to_bits(), sg.to_bits()],
                                "body lane {k} {x}"
                            );
                            let vgd = [a - b, b - a][k];
                            let (sq, sc) = super::super::cgd_charge(p, vgd);
                            assert_eq!(
                                [lane(q), lane(cq)],
                                [sq.to_bits(), sc.to_bits()],
                                "cgd lane {k} {vgd}"
                            );
                        }
                    }
                }
            }
        }
    }
}
