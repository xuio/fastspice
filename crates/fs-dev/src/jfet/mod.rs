//! Junction FET (SPICE3 level 1 with the Sydney University `B` doping-tail extension) with
//! LTspice's behaviour (spec, probes and deviations next to this file).
//!
//! The DC equations, charges, temperature preprocessing, limiting and convergence test are
//! transcribed from Berkeley SPICE3 / ngspice (`jfetload.c`, `jfettemp.c`, `jfetset.c`; author
//! T. L. Quarles 1985, Sydney University modification, the ngspice team), changed where
//! LTspice probes differ:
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
//!
//! The gate recombination current (ISR, NR) and the junction grading M follow the published
//! PSpice JFET model (PSpice reference manual), confirmed by LTspice probes.
//!
//! Structure: terminals D G S; internal D', S' when RD, RS are non-zero (CONST). The kernel
//! ([`Jfet::eval`]) is generic over the lane type; type frame (×+1 njf, −1 pjf).

use fs_ir::{InstId, InstKind, UnknownKind, Value};

use crate::api::{CellId, Class, DISCARD, Decline, DeviceKind, Group, Init, Phase, PlanCx};
use crate::devlanes::group::{KCx, KOut, KState, Kernel, LaneGroup, LaneInfo};
use crate::devlanes::{F2, Mask, Real, charge_noise, integrate, pnjlim};
use crate::diode::{BOLTZ, CHARGE, CTOK, REFTEMP};
use crate::lane_struct;
use crate::params;

#[cfg(test)]
mod tests;

const KOQ: f64 = BOLTZ / CHARGE;
const MAX_EXP_ARG: f64 = 709.0;

/// Model parameters LTspice accepts that FSSPEC-1 implements, plus noise/metadata keys.
const KNOWN: &[&str] = &[
    "level", "vto", "vt0", "beta", "lambda", "rd", "rs", "cgs", "cgd", "pb", "fc", "is", "n",
    "isr", "nr", "m", "kf", "af", "b", "tnom", "vtotc", "betatce", "xti", "mfg", "alpha", "vk",
];
/// Keys LTspice 17.2.4 rejects with "Unrecognized parameter ... -- ignored" (probe acc_j).
const IGNORED: &[&str] = &[
    "ad", "ais", "as", "betatc", "bex", "bv", "bvd", "cds", "delta", "eg", "eta", "gamma", "hfe1",
    "hfe2", "hfeta", "hfg1", "hfg2", "ibd", "ibv", "ibvd", "jtl", "jtlb", "ld", "ls", "mg", "mg2",
    "nbd", "nbv", "nd", "ng", "noise", "pd", "ps", "rd0", "rd1", "rg", "rs0", "rsh", "tcv",
    "theta", "trd", "trd1", "trg1", "trs", "trs1", "type", "vbi", "vst", "vtc", "vtoc", "xtb",
    "xtv",
];
const META: &[&str] = &["mfg"];
const INST_KNOWN: &[&str] = &["area", "off", "ic", "m"];

lane_struct! {
    /// Resolved per-instance constants of the kernel (type frame). Flags are 1.0 / 0.0.
    JfetP {
        typ, vt, vtn, vcrit, csat, beta, vto, lambda, b, bfac,
        isr, nrvt, hisr, kpb, km,
        gdpr, gspr,
        czgs, czgd, pb, mj, fcpb, f1, f2, f3, sqm,
        m, off, hic, icvds, icvgs,
        kf, af,
        alpha, vk, hii,
    }
}

pub(crate) const S_VGS: usize = 0;
pub(crate) const S_VGD: usize = 1;
pub(crate) const S_CG: usize = 2;
pub(crate) const S_CD: usize = 3;
pub(crate) const S_CGD: usize = 4;
pub(crate) const S_GM: usize = 5;
pub(crate) const S_GDS: usize = 6;
pub(crate) const S_GGS: usize = 7;
pub(crate) const S_GGD: usize = 8;
pub(crate) const S_QGS: usize = 9;
pub(crate) const S_CQGS: usize = 10;
pub(crate) const S_QGD: usize = 11;
pub(crate) const S_CQGD: usize = 12;
pub(crate) const S_ID: usize = 13;
pub(crate) const S_IG: usize = 14;
pub(crate) const S_IS: usize = 15;
pub(crate) const N_STATES: usize = 16;

const X_D: usize = 0;
const X_G: usize = 1;
const X_S: usize = 2;
const X_DP: usize = 3;
const X_SP: usize = 4;

pub(crate) const ITER_CELLS: [(usize, usize); 9] = [
    (X_G, X_DP),
    (X_G, X_SP),
    (X_DP, X_G),
    (X_DP, X_SP),
    (X_SP, X_G),
    (X_SP, X_DP),
    (X_G, X_G),
    (X_DP, X_DP),
    (X_SP, X_SP),
];
pub(crate) const RHS_ROWS: [usize; 3] = [X_G, X_DP, X_SP];
pub(crate) const CONST_CELLS: [(usize, usize); 8] = [
    (X_D, X_D),
    (X_D, X_DP),
    (X_DP, X_D),
    (X_DP, X_DP),
    (X_S, X_S),
    (X_S, X_SP),
    (X_SP, X_S),
    (X_SP, X_SP),
];

fn decline_value(i: InstId, what: &str) -> Decline {
    Decline::new(
        format!("lt:model:JFET:value:{what}"),
        Some(i),
        format!("JFET: invalid {what}"),
    )
}

/// Resolve model + instance parameters at the circuit temperature `temp_c` (°C).
pub fn resolve(
    ir: &fs_ir::Circuit,
    i: InstId,
    temp_c: f64,
    tnom_c: f64,
) -> Result<JfetP<f64>, Decline> {
    let inst = &ir.instances[i as usize];
    let model = inst
        .model
        .map(|m| &ir.models[m as usize])
        .ok_or_else(|| Decline::new("lt:model:JFET:nomodel", Some(i), "JFET without model"))?;
    let mp = &model.params;
    for p in mp {
        let k = p.key.as_str();
        if IGNORED.contains(&k) {
            continue;
        }
        if !KNOWN.contains(&k) {
            return Err(Decline::new(
                format!("lt:model:JFET:param:{k}"),
                Some(i),
                format!("JFET model parameter `{k}`"),
            ));
        }
        if !META.contains(&k) && !matches!(p.value, Value::Num(_)) {
            return Err(Decline::new(
                format!("lt:model:JFET:param:{k}:nonnumeric"),
                Some(i),
                format!("JFET model parameter `{k}` is not a number"),
            ));
        }
    }
    params::check_known(inst, i, INST_KNOWN, "lt:inst:JFET")?;
    if inst.terminals.len() != 3 {
        return Err(Decline::new(
            "lt:inst:JFET:nodes",
            Some(i),
            "JFET needs 3 nodes",
        ));
    }
    let given = |k: &str| params::num(mp, k);
    let g = |keys: &[&str], d: f64| keys.iter().find_map(|k| params::num(mp, k)).unwrap_or(d);
    if let Some(l) = given("level") {
        if l != 1.0 {
            return Err(Decline::new(
                format!("lt:model:JFET:level:{l}"),
                Some(i),
                "JFET level other than 1",
            ));
        }
    }
    let typ = match model.type_name.as_str() {
        "njf" => 1.0,
        "pjf" => -1.0,
        t => {
            return Err(Decline::new(
                format!("lt:model:JFET:type:{t}"),
                Some(i),
                "JFET model type",
            ));
        }
    };
    let area = match params::get(&inst.params, "area") {
        None => 1.0,
        Some(Value::Num(a)) => *a,
        Some(_) => return Err(decline_value(i, "area")),
    };
    let m = inst.m;
    if !(m > 0.0 && m.is_finite() && area > 0.0 && area.is_finite()) {
        return Err(decline_value(i, "area"));
    }
    let vto = g(&["vto", "vt0"], -2.0);
    let beta = g(&["beta"], 1e-4);
    let lambda = g(&["lambda"], 0.0);
    let rd = g(&["rd"], 0.0);
    let rs = g(&["rs"], 0.0);
    let cgs = g(&["cgs"], 0.0);
    let cgd = g(&["cgd"], 0.0);
    let pb = g(&["pb"], 1.0);
    let mut fc = g(&["fc"], 0.5);
    let is = g(&["is"], 1e-14);
    let n = g(&["n"], 1.0);
    let isr = g(&["isr"], 0.0);
    let nr = g(&["nr"], 2.0);
    let mj = g(&["m"], 0.5);
    let b = g(&["b"], 1.0);
    let xti = g(&["xti"], 3.0);
    let eg = 1.11;
    if fc > 0.95 {
        fc = 0.95;
    }

    // ---- temperature (jfettemp.c; PSpice laws for IS/ISR with XTI, VTOTC, BETATCE)
    let tnom = g(&["tnom"], tnom_c) + CTOK;
    let t = inst.temp.unwrap_or(temp_c) + CTOK;
    let vtnom = KOQ * tnom;
    let fact1 = tnom / REFTEMP;
    let kt1 = BOLTZ * tnom;
    let egfet1 = 1.16 - (7.02e-4 * tnom * tnom) / (tnom + 1108.0);
    let arg1 = -egfet1 / (kt1 + kt1) + 1.1150877 / (BOLTZ * (REFTEMP + REFTEMP));
    let pbfact1 = -2.0 * vtnom * (1.5 * fs_libm::log(fact1) + CHARGE * arg1);
    let pbo = (pb - pbfact1) / fact1;
    let gmaold = (pb - pbo) / pbo;
    let cjfact = 1.0 / (1.0 + mj * (4e-4 * (tnom - REFTEMP) - gmaold));
    let xfc = fs_libm::log(1.0 - fc);
    let vt = t * KOQ;
    let vtn = vt * n;
    let fact2 = t / REFTEMP;
    let ratio1 = t / tnom - 1.0;
    let tsat = is * fs_libm::exp(ratio1 * eg / vtn) * fs_libm::pow(ratio1 + 1.0, xti / n);
    let tisr = isr * fs_libm::exp(ratio1 * eg / (vt * nr)) * fs_libm::pow(ratio1 + 1.0, xti / nr);
    let kt = BOLTZ * t;
    let egfet = 1.16 - (7.02e-4 * t * t) / (t + 1108.0);
    let arg = -egfet / (kt + kt) + 1.1150877 / (BOLTZ * (REFTEMP + REFTEMP));
    let pbfact = -2.0 * vt * (1.5 * fs_libm::log(fact2) + CHARGE * arg);
    let tpb = fact2 * pbo + pbfact;
    let gmanew = (tpb - pbo) / pbo;
    let cjfact1 = 1.0 + mj * (4e-4 * (t - REFTEMP) - gmanew);
    let tvto = vto + g(&["vtotc"], 0.0) * (t - tnom);
    let tbeta = match given("betatce") {
        Some(bt) => beta * fs_libm::pow(1.01, bt * (t - tnom)),
        None => beta,
    };
    if isr != 0.0 && t != tnom {
        // the recombination current away from TNOM matches LTspice for some parameter sets
        // (probe j_temp J7) but not for others (J3: 14 %); not identified
        return Err(Decline::new(
            "lt:model:JFET:isr:temp",
            Some(i),
            "JFET ISR at a temperature other than TNOM",
        ));
    }
    let csat = tsat * area;
    let fl = |x: bool| if x { 1.0 } else { 0.0 };
    let ic = match params::get(&inst.params, "ic") {
        Some(Value::List(l)) => {
            let mut v = [0.0; 2];
            for (k, x) in l.iter().take(2).enumerate() {
                if let Value::Num(x) = x {
                    v[k] = *x;
                }
            }
            Some(v)
        }
        Some(Value::Num(x)) => Some([*x, 0.0]),
        _ => None,
    };
    let p = JfetP {
        typ,
        vt,
        vtn,
        vcrit: vt * fs_libm::log(vt / (std::f64::consts::SQRT_2 * csat)),
        csat,
        beta: tbeta * area,
        vto: tvto,
        lambda,
        b,
        bfac: (1.0 - b) / (pb - vto),
        isr: tisr * area,
        nrvt: nr * vt,
        hisr: fl(isr != 0.0),
        kpb: tpb,
        km: mj,
        gdpr: if rd != 0.0 { area / rd } else { 0.0 },
        gspr: if rs != 0.0 { area / rs } else { 0.0 },
        czgs: cgs * cjfact * cjfact1 * area,
        czgd: cgd * cjfact * cjfact1 * area,
        pb: tpb,
        mj,
        fcpb: fc * tpb,
        f1: tpb * (1.0 - fs_libm::exp((1.0 - mj) * xfc)) / (1.0 - mj),
        f2: fs_libm::exp((1.0 + mj) * xfc),
        f3: 1.0 - fc * (1.0 + mj),
        sqm: fl(mj == 0.5),
        m,
        off: fl(params::num(&inst.params, "off").is_some()),
        hic: fl(ic.is_some()),
        icvds: ic.map_or(0.0, |v| v[0]),
        icvgs: ic.map_or(0.0, |v| v[1]),
        kf: g(&["kf"], 0.0),
        af: g(&["af"], 1.0),
        alpha: g(&["alpha"], 0.0),
        vk: g(&["vk"], 0.0),
        hii: fl(g(&["alpha"], 0.0) != 0.0),
    };
    if !(p.alpha >= 0.0 && p.vk >= 0.0 && p.alpha.is_finite() && p.vk.is_finite()) {
        return Err(decline_value(i, "alpha"));
    }
    let all = [
        p.vt, p.vcrit, p.csat, p.beta, p.vto, p.bfac, p.isr, p.gdpr, p.gspr, p.czgs, p.czgd, p.pb,
        p.f1, p.f2,
    ];
    // one `!(cond)` per guard: each also rejects NaN; kept as a readable list
    #[allow(clippy::nonminimal_bool)]
    if !all.iter().all(|v| v.is_finite())
        || !(p.csat > 0.0 && n > 0.0 && nr > 0.0 && p.pb > 0.0)
        || !(mj < 1.0)
    {
        return Err(decline_value(i, "constants"));
    }
    Ok(p)
}

pub struct Jfet;

impl Jfet {
    #[inline(always)]
    fn ex<R: Real>(a: R) -> R {
        a.fmin(R::splat(MAX_EXP_ARG)).exp()
    }

    /// Gate junction current and conductance at `v` (diode + recombination, with gmin).
    #[inline(always)]
    fn gate<R: Real>(p: &JfetP<R>, v: R, gmin: R) -> (R, R) {
        let one = R::splat(1.0);
        let e = Self::ex(v / p.vtn);
        let mut c = p.csat * (e - one) + gmin * v;
        let mut g = p.csat * e / p.vtn + gmin;
        let h = p.hisr.gt(R::splat(0.0));
        if h.any() {
            // PSpice recombination current with Kg = ((1 - v/PB)^2 + 0.005)^(M/2)
            let er = Self::ex(v / p.nrvt);
            let w = one - v / p.kpb;
            let u = w * w + R::splat(0.005);
            let kg = u.pow(p.km / R::splat(2.0));
            let dkg = -(p.km / p.kpb) * w * kg / u;
            let ir = p.isr * kg * (er - one);
            let gr = p.isr * (dkg * (er - one) + kg * er / p.nrvt);
            c = R::sel(h, c + ir, c);
            g = R::sel(h, g + gr, g);
        }
        (c, g)
    }

    /// Depletion charge and capacitance of a gate junction.
    #[inline(always)]
    fn qdep<R: Real>(p: &JfetP<R>, v: R, cz: R) -> (R, R) {
        let one = R::splat(1.0);
        let below = v.lt(p.fcpb);
        let arg = one - v / p.pb;
        // M = 0.5: SPICE3's square-root form; otherwise the general power law
        let sq = p.sqm.gt(R::splat(0.0));
        // transcendentals only where a lane needs them (argument 1 elsewhere: fast path)
        let lo = below.and(cz.eq(R::splat(0.0)).not());
        let a = R::sel(lo, arg, one);
        let s_sqrt = if lo.and(sq).any() { a.sqrt() } else { one };
        let s_gen = if lo.and(sq.not()).any() {
            (-p.mj * a.log()).exp()
        } else {
            one
        };
        let q_lo = R::sel(
            sq,
            (p.pb + p.pb) * cz * (one - s_sqrt),
            p.pb * cz * (one - arg * s_gen) / (one - p.mj),
        );
        let c_lo = R::sel(sq, cz / s_sqrt, cz * s_gen);
        let czf2 = cz / p.f2;
        let q_hi = cz * p.f1
            + czf2 * (p.f3 * (v - p.fcpb) + (p.mj / (p.pb + p.pb)) * (v * v - p.fcpb * p.fcpb));
        let c_hi = czf2 * (p.f3 + p.mj * v / p.pb);
        (R::sel(below, q_lo, q_hi), R::sel(below, c_lo, c_hi))
    }
}

impl Kernel for Jfet {
    type P<R: Real> = JfetP<R>;
    const NN: usize = 5;
    const NS: usize = N_STATES;
    const NI: usize = 12;
    const NC: usize = 8;
    const ND: usize = 2;
    const WHAT: &'static str = "JFET stamp not finite";
    // FSSPEC-2 S1: `eval` checks every stamped current on a `lin_check` load
    const LIN_CHECK: bool = true;
    const NAC: usize = ITER_CELLS.len();
    const PROBE_TERMS: &'static [(&'static str, usize)] = &[("Id", 0), ("Ig", 1), ("Is", 2)];

    /// Noise (LTspice probes `tests/decks/noise/nz_j*`): thermal `rd`, `rs`;
    /// channel `sid` = `8/3*kT*|gm|` (D'-S'), flicker `fid` = `KF*|Id|^AF/f` (D'-S'), gate
    /// shot `sig` = `2q|Igs|` (G-S') plus `2q|Igd|` (G-D'); per device, times `m`.
    const NOISE: &'static [&'static str] = &["rd", "rs", "sid", "fid", "sig"];

    fn noise(
        p: &JfetP<f64>,
        _g: &[f64],
        s0: &[f64],
        temp: f64,
        sink: &mut dyn FnMut(usize, usize, usize, crate::api::noise::Psd),
    ) {
        use crate::api::noise::{Psd, shot, thermal};
        let (cd, gm, cg) = (s0[S_CD], s0[S_GM], s0[S_CG]);
        sink(0, X_D, X_DP, Psd::White(thermal(temp, p.gdpr * p.m)));
        sink(1, X_S, X_SP, Psd::White(thermal(temp, p.gspr * p.m)));
        sink(
            2,
            X_DP,
            X_SP,
            Psd::White(p.m * thermal(temp, gm.abs() * (2.0 / 3.0))),
        );
        if p.kf != 0.0 {
            sink(
                3,
                X_DP,
                X_SP,
                Psd::OverF(p.m * p.kf * fs_libm::pow(cd.abs(), p.af)),
            );
        }
        // the two gate junctions separately (S_CG = both, S_CGD = gate-drain)
        let cgd = s0[S_CGD];
        sink(4, X_G, X_S, Psd::White(p.m * shot(cg - cgd)));
        sink(4, X_G, X_D, Psd::White(p.m * shot(cgd)));
    }

    /// Flicker noise follows the drain current; in the linear region the channel has the thermal
    /// noise of its conductance ([`crate::api::noise::channel`]).
    fn noise_moving(
        p: &JfetP<f64>,
        s0: &[f64],
        temp: f64,
    ) -> (Option<f64>, Option<(usize, crate::api::noise::Psd)>) {
        use crate::api::noise::{Psd, channel, thermal};
        let (vgs, vgd) = (s0[S_VGS], s0[S_VGD]);
        let vds = (vgs - vgd).abs();
        let on = fs_spec::fmax(vgs, vgd) - p.vto;
        let sign = Some(1f64.copysign(s0[S_CD]));
        if on <= vds {
            return (sign, None);
        }
        let g = p.beta * on * (2.0 * p.b + 3.0 * p.bfac * on);
        let g = channel(1.0 - vds / on, g, g * (1.0 + p.lambda * on));
        (sign, Some((2, Psd::White(p.m * thermal(temp, g)))))
    }

    fn pack(a: &JfetP<f64>, b: &JfetP<f64>) -> JfetP<F2> {
        JfetP::pack2(a, b)
    }

    fn eval_const(p: &JfetP<f64>, out: &mut [f64]) {
        let (gd, gs) = (p.gdpr * p.m, p.gspr * p.m);
        out.copy_from_slice(&[gd, -gd, -gd, gd, gs, -gs, -gs, gs]);
    }

    fn eval<R: Real>(
        p: &JfetP<R>,
        _ps: [&JfetP<f64>; 2],
        cx: &KCx,
        x: &[R],
        st: &mut KState,
        out: &mut KOut<R>,
    ) -> (R::M, R::M) {
        let zero = R::splat(0.0);
        let one = R::splat(1.0);
        let f = |v: f64| R::splat(v);
        let t = p.typ;
        let gmin = f(cx.gmin);
        let raw_vgs = t * (x[X_G] - x[X_SP]);
        let raw_vgd = t * (x[X_G] - x[X_DP]);

        // ---- initialization and limiting
        let off = p.off.gt(zero);
        let (vgs, vgd, limited) = match cx.init {
            // small signal (jfetload.c MODEINITSMSIG): the OP load's junction voltages
            _ if cx.smsig => (st.s0::<R>(S_VGS), st.s0::<R>(S_VGD), R::M::splat(false)),
            Init::Jct => {
                let jv = R::sel(off, zero, f(-1.0));
                if cx.uic && cx.phase == Phase::TranOp {
                    let hic = p.hic.gt(zero);
                    let vgs0 = t * p.icvgs;
                    let vgd0 = vgs0 - t * p.icvds;
                    (
                        R::sel(hic, vgs0, jv),
                        R::sel(hic, vgd0, jv),
                        R::M::splat(false),
                    )
                } else {
                    (jv, jv, R::M::splat(false))
                }
            }
            _ => {
                let from_hist = matches!(cx.init, Init::Pred | Init::Tran);
                let (ngs, ngd) = if cx.init == Init::Pred {
                    let xf = f(cx.step.h / cx.step.delta_old[1]);
                    (
                        (one + xf) * st.h::<R>(0, S_VGS) - xf * st.h::<R>(1, S_VGS),
                        (one + xf) * st.h::<R>(0, S_VGD) - xf * st.h::<R>(1, S_VGD),
                    )
                } else {
                    (raw_vgs, raw_vgd)
                };
                let (a, l1) = pnjlim(ngs, st.prev::<R>(from_hist, S_VGS), p.vt, p.vcrit);
                let (b, l2) = pnjlim(ngd, st.prev::<R>(from_hist, S_VGD), p.vt, p.vcrit);
                let (a2, l3) = fetlim(a, st.prev::<R>(from_hist, S_VGS), p.vto);
                let (b2, l4) = fetlim(b, st.prev::<R>(from_hist, S_VGD), p.vto);
                let lim = l1.or(l2).or(l3).or(l4);
                if cx.init == Init::Fix {
                    (
                        R::sel(off, zero, a2),
                        R::sel(off, zero, b2),
                        lim.and(off.not()),
                    )
                } else {
                    (a2, b2, lim)
                }
            }
        };

        // ---- gate junctions (exponential at every bias, LTspice) and channel
        let vds = vgs - vgd;
        let (cgs_j, ggs0) = Self::gate(p, vgs, gmin);
        let (cgd_j, ggd0) = Self::gate(p, vgd, gmin);
        let mut ggs = ggs0;
        let mut ggd = ggd0;
        let mut cg = cgs_j + cgd_j;
        let mut cgd = cgd_j;
        let vto = p.vto;
        let b = p.b;
        // regions: each branch is computed only if some lane is in it (at width 1 exactly the
        // scalar spec's branch; selects pick per lane)
        let vgst = vgs - vto;
        let vgdt = vgd - vto;
        let normal = vds.ge(zero);
        let n_on = vgst.gt(zero);
        let i_on = vgdt.gt(zero);
        let nm = normal.and(n_on);
        let im = normal.not().and(i_on);
        let (mut cdrain, mut gm, mut gds) = (zero, zero, zero);
        if nm.any() {
            // normal mode (vds >= 0)
            let betap_n = p.beta * (one + p.lambda * vds);
            let lin_n = vgst.ge(vds);
            let (mut n_cd, mut n_gm, mut n_gds) = (zero, zero, zero);
            if lin_n.and(nm).any() {
                let apart_n = f(2.0) * b + f(3.0) * p.bfac * (vgst - vds);
                let cpart_l = vds * (vds * (p.bfac * vds - b) + vgst * apart_n);
                n_cd = betap_n * cpart_l;
                n_gm = betap_n * vds * (apart_n + f(3.0) * p.bfac * vgst);
                n_gds = betap_n * (vgst - vds) * apart_n + p.beta * p.lambda * cpart_l;
            }
            let sat = lin_n.not().and(nm);
            if sat.any() {
                let bf_s = vgst * p.bfac;
                let cpart_s = vgst * vgst * (b + bf_s);
                n_cd = R::sel(sat, betap_n * cpart_s, n_cd);
                n_gm = R::sel(sat, betap_n * vgst * (f(2.0) * b + f(3.0) * bf_s), n_gm);
                n_gds = R::sel(sat, p.lambda * p.beta * cpart_s, n_gds);
            }
            cdrain = R::sel(nm, n_cd, cdrain);
            gm = R::sel(nm, n_gm, gm);
            gds = R::sel(nm, n_gds, gds);
        }
        if im.any() {
            // inverse mode (vds < 0)
            let betap_i = p.beta * (one - p.lambda * vds);
            let lin_i = (vgdt + vds).ge(zero);
            let (mut i_cd, mut i_gm, mut i_gds) = (zero, zero, zero);
            if lin_i.and(im).any() {
                let apart_i = f(2.0) * b + f(3.0) * p.bfac * (vgdt + vds);
                let cpart_li = vds * (-vds * (-p.bfac * vds - b) + vgdt * apart_i);
                let i_gm_l = betap_i * vds * (apart_i + f(3.0) * p.bfac * vgdt);
                i_cd = betap_i * cpart_li;
                i_gm = i_gm_l;
                i_gds = betap_i * (vgdt + vds) * apart_i - p.beta * p.lambda * cpart_li - i_gm_l;
            }
            let sat = lin_i.not().and(im);
            if sat.any() {
                let bf_si = vgdt * p.bfac;
                let i_gm_s = -betap_i * vgdt * (f(2.0) * b + f(3.0) * bf_si);
                let cpart_si = vgdt * vgdt * (b + bf_si);
                i_cd = R::sel(sat, -betap_i * cpart_si, i_cd);
                i_gm = R::sel(sat, i_gm_s, i_gm);
                i_gds = R::sel(sat, p.lambda * p.beta * cpart_si - i_gm_s, i_gds);
            }
            cdrain = R::sel(im, i_cd, cdrain);
            gm = R::sel(im, i_gm, gm);
            gds = R::sel(im, i_gds, gds);
        }
        // ---- impact ionization (PSpice ALPHA, VK): in saturation, forward or inverse,
        // Ii = |Id| alpha vdif e^(-vk/vdif) flows from the conducting drain into the gate, with
        // vdif = |vds| - vdsat; no current elsewhere. `gd1`, `gd2` (`gs1`, `gs2`): its slopes in
        // vgs and vds where it leaves the drain (inverse: the source).
        let hii = p.hii.gt(zero);
        let (mut gd1, mut gd2, mut gs1, mut gs2) = (zero, zero, zero, zero);
        if hii.any() {
            let vdif = R::sel(normal, vds - vgst, -vds - vgdt);
            let on = hii.and(nm.or(im)).and(vdif.gt(zero));
            if on.any() {
                let vd = R::sel(on, vdif, one);
                let u = (p.vk / vd).fmin(f(MAX_EXP_ARG));
                let k = p.alpha * (-u).exp();
                let ii = R::sel(on, k * vd * cdrain.abs(), zero);
                // slope of alpha vdif e^(-vk/vdif) in vdif, times |Id|
                let dk = k * (one + u) * cdrain.abs();
                let kv = k * vd;
                let iid = R::sel(normal, ii, zero);
                gd1 = R::sel(on.and(normal), kv * gm - dk, zero);
                gd2 = R::sel(on.and(normal), kv * gds + dk, zero);
                // inverse: |Id| = -cdrain, vdif = -vgs + vto
                let inv = on.and(normal.not());
                gs1 = R::sel(inv, -(kv * gm) - dk, zero);
                gs2 = R::sel(inv, -(kv * gds), zero);
                cgd = R::sel(on, cgd - iid, cgd);
                cg = R::sel(on, cg - ii, cg);
            }
        }
        let mut cd = cdrain - cgd;

        // ---- gate charges (TRANOP: charges only; TRAN: integrated)
        let (mut qgs, mut qgd, mut cqgs, mut cqgd) = (zero, zero, zero, zero);
        let mut qn = zero;
        if cx.phase != Phase::DcOp || cx.smsig {
            let (q1, capgs) = Self::qdep(p, vgs, p.czgs);
            let (q2, capgd) = Self::qdep(p, vgd, p.czgd);
            qgs = q1;
            qgd = q2;
            if cx.smsig {
                // capacitances dQ/dx at the ITER matrix cells (jfetacld.c)
                let a = [
                    -capgd,
                    -capgs,
                    -capgd,
                    zero,
                    -capgs,
                    zero,
                    capgs + capgd,
                    capgd,
                    capgs,
                ];
                for (o, v) in out.ac.iter_mut().zip(a) {
                    *o = p.m * v;
                }
            }
            if cx.phase == Phase::Tran {
                let ag0 = f(cx.step.ag[0]);
                cqgs = integrate(
                    cx.step,
                    qgs,
                    [
                        st.h::<R>(0, S_QGS),
                        st.h::<R>(1, S_QGS),
                        st.h::<R>(2, S_QGS),
                    ],
                    st.h::<R>(0, S_CQGS),
                );
                ggs = ggs + ag0 * capgs;
                cg = cg + cqgs;
                cqgd = integrate(
                    cx.step,
                    qgd,
                    [
                        st.h::<R>(0, S_QGD),
                        st.h::<R>(1, S_QGD),
                        st.h::<R>(2, S_QGD),
                    ],
                    st.h::<R>(0, S_CQGD),
                );
                ggd = ggd + ag0 * capgd;
                cg = cg + cqgd;
                cd = cd - cqgd;
                cgd = cgd + cqgd;
                qn = charge_noise(cx.step, qgs, capgs) + charge_noise(cx.step, qgd, capgd);
            }
        }

        // ---- FSSPEC-2 S1: on the load at x1, every stamped current against the
        // previous load's linearization (state0 still holds it): the gate-source and gate-drain
        // currents (junction + integrated charge; ggs / ggd include ag0 * C) and the channel
        // current cdrain = cd + cgd (stamped as gm vgs + gds vds). A limited lane reports
        // NONCON (fails anyway); a lin_check load outside the transient FLOAT phase fails.
        if cx.lin_check {
            out.lin_fail = if cx.phase == Phase::Tran && cx.init == Init::Float {
                let rt = f(cx.reltol);
                let at = f(cx.abstol);
                let bad = |now: R, prev: R, pred: R| {
                    (now - pred).abs().gt(rt * now.abs().fmax(prev.abs()) + at)
                };
                let s0 = |k: usize| st.s0::<R>(k);
                let dvgs = vgs - s0(S_VGS);
                let dvgd = vgd - s0(S_VGD);
                let dvds = dvgs - dvgd;
                let cgs0 = s0(S_CG) - s0(S_CGD);
                let cdr0 = s0(S_CD) + s0(S_CGD);
                bad(cg - cgd, cgs0, cgs0 + s0(S_GGS) * dvgs)
                    .or(bad(cgd, s0(S_CGD), s0(S_CGD) + s0(S_GGD) * dvgd))
                    .or(bad(
                        cd + cgd,
                        cdr0,
                        cdr0 + s0(S_GM) * dvgs + s0(S_GDS) * dvds,
                    ))
                    // the slopes of the ionization current are not in the state
                    .or(limited)
                    .or(hii)
            } else {
                R::M::splat(true)
            };
        }

        // ---- convergence test (CONVFAIL, FLOAT only; FSSPEC-1 fix as
        // the diode/MOS1/VDMOS): the linearization residual of the gate and drain
        // currents (incl. the charge currents): jfetconv.c's cghat/cdhat from the previous load
        // (state0 on entry) at this load's limited voltages against this load's own currents,
        // `|hat - c| <= reltol*max(|hat|, |c|) + abstol`. It was `|hat - c_prev|`, i.e. `|g*dv|`
        // over the previous Newton update (SPICE3's bypass criterion, one update late).
        let convfail = if cx.init == Init::Float {
            let delvgs = vgs - st.s0::<R>(S_VGS);
            let delvgd = vgd - st.s0::<R>(S_VGD);
            let delvds = delvgs - delvgd;
            let cghat = st.s0::<R>(S_CG) + st.s0::<R>(S_GGD) * delvgd + st.s0::<R>(S_GGS) * delvgs;
            let cdhat = st.s0::<R>(S_CD) + st.s0::<R>(S_GM) * delvgs + st.s0::<R>(S_GDS) * delvds
                - st.s0::<R>(S_GGD) * delvgd;
            let rt = f(cx.reltol);
            let at = f(cx.abstol);
            // qn: rounding of the gate charge currents
            let tg = rt * cghat.abs().fmax(cg.abs()) + at + qn;
            let td = rt * cdhat.abs().fmax(cd.abs()) + at + qn;
            (cghat - cg).abs().ge(tg).or((cdhat - cd).abs().gt(td))
        } else {
            R::M::splat(false)
        };
        st.set(S_VGS, vgs);
        st.set(S_VGD, vgd);
        st.set(S_CG, cg);
        st.set(S_CD, cd);
        st.set(S_CGD, cgd);
        st.set(S_GM, gm);
        st.set(S_GDS, gds);
        st.set(S_GGS, ggs);
        st.set(S_GGD, ggd);
        st.set(S_QGS, qgs);
        st.set(S_CQGS, cqgs);
        st.set(S_QGD, qgd);
        st.set(S_CQGD, cqgd);

        // ---- stamp (jfetload.c), times M
        let ceqgd = t * (cgd - ggd * vgd);
        let ceqgs = t * ((cg - cgd) - ggs * vgs);
        let cdreq = t * ((cd + cgd) - gds * vds - gm * vgs);
        let m = p.m;
        let mut v = [
            -ggd,
            -ggs,
            gm - ggd,
            -gds - gm,
            -ggs - gm,
            -gds,
            ggd + ggs,
            gds + ggd,
            gds + gm + ggs,
            -ceqgs - ceqgd,
            -cdreq + ceqgd,
            cdreq + ceqgs,
        ];
        // LTspice's AC matrix has no slopes of the ionization current (devprobe/j_ac JC)
        if hii.any() && !cx.smsig {
            let (a1, a2) = (gd1 + gs1, gd2 + gs2);
            let (ed, es) = (t * (gd1 * vgs + gd2 * vds), t * (gs1 * vgs + gs2 * vds));
            let add = [
                -a2,
                a1 + a2,
                gd1,
                -gd1 - gd2,
                gs1,
                gs2,
                -a1,
                gd2,
                -gs1 - gs2,
                -ed - es,
                ed,
                es,
            ];
            for (o, a) in v.iter_mut().zip(add) {
                *o = R::sel(hii, *o + a, *o);
            }
        }
        for (o, val) in out.cells.iter_mut().zip(v) {
            *o = m * val;
        }
        // terminal currents at the iterate (into D, G, S)
        let mut row = [zero; 5];
        for (k, &(r, c)) in ITER_CELLS.iter().enumerate() {
            row[r] = row[r] + out.cells[k] * x[c];
        }
        for (k, &r) in RHS_ROWS.iter().enumerate() {
            row[r] = row[r] - out.cells[9 + k];
        }
        let hrd = p.gdpr.eq(zero).not();
        let hrs = p.gspr.eq(zero).not();
        st.set(
            S_ID,
            R::sel(hrd, m * p.gdpr * (x[X_D] - x[X_DP]), row[X_DP]),
        );
        st.set(S_IG, row[X_G]);
        st.set(
            S_IS,
            R::sel(hrs, m * p.gspr * (x[X_S] - x[X_SP]), row[X_SP]),
        );
        out.cross[0] = vgst;
        out.cross[1] = vds;
        (limited, convfail)
    }
}

/// FET gate-voltage limiting (fs_spec::limit::fetlim) per lane: returns `(v, limited)`.
#[inline(always)]
pub fn fetlim<R: Real>(vnew: R, vold: R, vto: R) -> (R, R::M) {
    let f = |v: f64| R::splat(v);
    let vtsthi = (f(2.0) * (vold - vto)).abs() + f(2.0);
    let vtstlo = vtsthi / f(2.0) + f(2.0);
    let vtox = vto + f(3.5);
    let delv = vnew - vold;
    let neg_delv = -delv;
    // vold >= vto
    let on_far = {
        // vold >= vtox
        let going_off = {
            let a = R::sel(neg_delv.gt(vtstlo), vold - vtstlo, vnew);
            R::sel(vnew.ge(vtox), a, vnew.fmax(vto + f(2.0)))
        };
        let staying = R::sel(delv.ge(vtsthi), vold + vtsthi, vnew);
        R::sel(delv.le(f(0.0)), going_off, staying)
    };
    let middle = R::sel(
        delv.le(f(0.0)),
        vnew.fmax(vto - f(0.5)),
        vnew.fmin(vto + f(4.0)),
    );
    let on = R::sel(vold.ge(vtox), on_far, middle);
    // vold < vto
    let off_more = R::sel(neg_delv.gt(vtsthi), vold - vtsthi, vnew);
    let vtemp = vto + f(0.5);
    let off_up = R::sel(
        vnew.le(vtemp),
        R::sel(delv.gt(vtstlo), vold + vtstlo, vnew),
        vtemp,
    );
    let off = R::sel(delv.le(f(0.0)), off_more, off_up);
    let v = R::sel(vold.ge(vto), on, off);
    // limited = bits differ (as the scalar spec: v.to_bits() != vnew.to_bits())
    let lim = R::M::splat(false);
    let mut lm = lim;
    for i in 0..R::W {
        if v.get(i).to_bits() != vnew.get(i).to_bits() {
            lm = lm.or(lane_mask::<R>(i));
        }
    }
    (v, lm)
}

/// Mask with only lane `i` set.
#[inline(always)]
fn lane_mask<R: Real>(i: usize) -> R::M {
    R::from_fn(|k| if k == i { 1.0 } else { 0.0 }).gt(R::splat(0.0))
}

pub struct JfetKind;

impl DeviceKind for JfetKind {
    fn key(&self) -> &'static str {
        "lt:model:JFET"
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Jfet
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let run = *cx.run();
        let mut lanes = Vec::with_capacity(insts.len());
        let mut ps = Vec::with_capacity(insts.len());
        for &i in insts {
            let p = resolve(cx.circuit(), i, run.temp, run.tnom)?;
            let terms = cx.circuit().instances[i as usize].terminals.clone();
            let (d, gn, s) = (terms[0], terms[1], terms[2]);
            let dp = if p.gdpr != 0.0 {
                cx.internal(i, "d'", UnknownKind::Internal)
            } else {
                d
            };
            let sp = if p.gspr != 0.0 {
                cx.internal(i, "s'", UnknownKind::Internal)
            } else {
                s
            };
            let nodes = vec![d, gn, s, dp, sp];
            let mut const_cells = vec![DISCARD; 8];
            for (k, &(r, c)) in CONST_CELLS.iter().enumerate() {
                let need = if k < 4 { p.gdpr != 0.0 } else { p.gspr != 0.0 };
                if need {
                    const_cells[k] = cx.matrix(i, nodes[r], nodes[c], Class::Const);
                }
            }
            let mut iter_cells = Vec::with_capacity(12);
            for &(r, c) in &ITER_CELLS {
                iter_cells.push(cx.matrix(i, nodes[r], nodes[c], Class::Iter));
            }
            for &r in &RHS_ROWS {
                iter_cells.push(cx.rhs(i, nodes[r], Class::Iter));
            }
            let st = cx.states(i, N_STATES as u32);
            if p.czgs != 0.0 {
                cx.charge(i, st + S_QGS as u32, st + S_CQGS as u32);
            }
            if p.czgd != 0.0 {
                cx.charge(i, st + S_QGD as u32, st + S_CQGD as u32);
            }
            let dec = vec![cx.crossing(i), cx.crossing(i)];
            // AC currents: the cells of the DC terminal-current formula (gate tied to source)
            let rows = |r0: usize| -> Vec<(Class, CellId, f64)> {
                let it = ITER_CELLS.iter().map(|&(r, _)| r).chain(RHS_ROWS);
                it.zip(&iter_cells)
                    .filter(|(r, c)| *r == r0 && **c != DISCARD)
                    .map(|(_, c)| (Class::Iter, *c, 1.0))
                    .collect()
            };
            let konst = |a: usize| -> Vec<(Class, CellId, f64)> {
                [a, a + 1]
                    .iter()
                    .map(|&k| (Class::Const, const_cells[k], 1.0))
                    .filter(|c| c.1 != DISCARD)
                    .collect()
            };
            let ac_cells = vec![
                if p.gdpr != 0.0 { konst(0) } else { rows(X_DP) },
                rows(X_G),
                if p.gspr != 0.0 { konst(4) } else { rows(X_SP) },
            ];
            // a terminal on node 0 with another one: its row of the intrinsic stamp
            // (behind RD/RS the current through them: KCL at the internal node)
            let t3 = [d, gn, s];
            let ac_stamp = [X_DP, X_G, X_SP]
                .iter()
                .enumerate()
                .map(|(t, &r)| {
                    if crate::devlanes::group::ground_shared(&t3, t, |_| true) {
                        crate::devlanes::group::own_stamp_rows(&ITER_CELLS, |c| nodes[c], &[r], 1.0)
                    } else {
                        Vec::new()
                    }
                })
                .collect();
            lanes.push(LaneInfo {
                ac_cells,
                probe_caps: Vec::new(),
                ac_rows: Vec::new(),
                ac_stamp,
                inst: i,
                nodes,
                st,
                iter_cells,
                const_cells,
                dec,
                probes: vec![("Id", S_ID), ("Ig", S_IG), ("Is", S_IS)],
            });
            ps.push(p);
        }
        if lanes.is_empty() {
            return Ok(None);
        }
        debug_assert_eq!(lanes.len(), insts.len(), "one lane per instance");
        Ok(Some(Box::new(
            LaneGroup::<Jfet>::new(lanes, ps, run).group_insts(cx.group_insts()),
        )))
    }
}
