//! MOSFET levels 2 (Grove-Frohman) and 3 (semi-empirical) with LTspice's behaviour
//! (spec, probes and deviations next to this file).
//!
//! The channel equations, temperature preprocessing and defaults are transcribed from Berkeley
//! SPICE3 / ngspice (`mos2load.c`, `mos2temp.c`, `mos2set.c`, `mos3load.c`, `mos3temp.c`,
//! `mos3set.c`; authors T. L. Quarles 1985 and the ngspice team), changed where LTspice probes
//! differ:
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
//! Structure and LTspice conventions as level 1: terminals d g s b, internal
//! d' s' for RD/RS; the channel, bulk junctions, LTspice's drain-source gmin and the intrinsic
//! gate charges are one dense 4x4 ITER stamp over (d', g, s', b). The intrinsic charges are
//! LTspice's level-1 charge model ([`crate::mos1::intrinsic`]): levels 2 and 3 always have an
//! oxide (TOX defaults to 0.1 µm), so they always carry it (probes m2_cv, m3_cv).
//!
//! Vector-first: limiting, junctions, junction charges, integration and stamps are lane-generic
//! (`devlanes::Real`); the region-heavy channel equations and the intrinsic charge model are scalar
//! spec functions evaluated per lane inside the generic kernel (the same function at every
//! width, so T0 ≡ T1).

use fs_ir::{InstId, InstKind, UnknownKind, Value};

use crate::api::{Class, DISCARD, Decline, DeviceKind, Group, Init, Phase, PlanCx};
use crate::devlanes::group::{KCx, KOut, KState, Kernel, LaneGroup, LaneInfo};
use crate::devlanes::{F2, Mask, Real, charge_noise, integrate, pnjlim};
use crate::diode::{BOLTZ, CHARGE, CTOK, REFTEMP};
use crate::jfet::fetlim;
use crate::lane_struct;
use crate::mos1::intrinsic;
use crate::params;

#[cfg(test)]
mod tests;

const KOQ: f64 = BOLTZ / CHARGE;
const MAX_EXP_ARG: f64 = 709.0;
const EPSSIL: f64 = 11.7 * 8.854214871e-12;
const EPSOX: f64 = 3.9 * 8.854214871e-12;

/// Model parameters LTspice accepts for level 2 (probe acc_m2) that FSSPEC-1 implements.
const KNOWN2: &[&str] = &[
    "level", "vto", "vt0", "kp", "gamma", "phi", "lambda", "rd", "rs", "cbd", "cbs", "is", "pb",
    "cgso", "cgdo", "cgbo", "rsh", "cj", "mj", "cjsw", "mjsw", "js", "tox", "ld", "uo", "u0", "kf",
    "af", "fc", "nsub", "tpg", "nss", "tnom", "nfs", "xj", "ucrit", "uexp", "utra", "vmax",
    "delta", "neff", "nlev", "gdsnoi",
];
/// Level 3 (probe acc_m3).
const KNOWN3: &[&str] = &[
    "level", "vto", "vt0", "kp", "gamma", "phi", "rd", "rs", "cbd", "cbs", "is", "pb", "cgso",
    "cgdo", "cgbo", "rsh", "cj", "mj", "cjsw", "mjsw", "js", "tox", "ld", "uo", "u0", "kf", "af",
    "fc", "nsub", "tpg", "nss", "tnom", "nfs", "xj", "vmax", "delta", "theta", "eta", "kappa",
    "wd", "nlev", "gdsnoi", "l", "w", "n", "rds", "rg", "rb", PBSW,
];
/// `PBSW` of a level 3 card in a PSpice file, as the front end hands it over (LTspice ignores
/// PBSW: a card of any other file keeps the plain key, [`IGNORED3`]).
const PBSW: &str = "#pbsw";
/// Keys LTspice rejects with "Unrecognized parameter ... -- ignored" (probes acc_m2/acc_m3).
const IGNORED2: &[&str] = &[
    "ac", "acm", "af2", "alpha", "bex", "cgdl", "cgsl", "cjswg", "ckappa", "clc", "cle", "cqd",
    "dell", "eta", "fcsw", "hdif", "js0", "jsw", "kappa", "keta", "kf2", "kp0", "ldd", "ldif",
    "lmlt", "lref", "meto", "mjswg", "nds", "pbswg", "pk", "tcv", "tfac", "theta", "tlev", "tlevc",
    "vbo", "vfb", "vnds", "wmlt", "wref", "xd", "xl", "xw",
];
const IGNORED3: &[&str] = &[
    "ac", "acm", "af2", "bex", "cgdl", "cgsl", "cjswg", "ckappa", "clc", "cle", "cqd", "dell",
    "fcsw", "hdif", "js0", "jsw", "keta", "kf2", "kp0", "lambda", "ldd", "ldif", "lmlt", "lref",
    "meto", "mjswg", "nds", "neff", "pbsw", "pbswg", "pk", "tcv", "tfac", "tlev", "tlevc", "ucrit",
    "uexp", "utra", "vbo", "vfb", "vnds", "wmlt", "wref", "xl", "xw",
];
const INST_KNOWN: &[&str] = &[
    "l", "w", "ad", "as", "pd", "ps", "nrd", "nrs", "off", "ic", "area",
];

lane_struct! {
    /// Resolved per-instance constants (type frame). Flags are 1.0 / 0.0. `level` is 2 or 3.
    MosP {
        level, typ, vt, tphi, tvbi, tvto, gamma, beta, leff, weff, m,
        // level 2
        lambda, xd, xj, ucrit, uexp, vmax, neff, nfs, hnsub, narrow, uox, unscaled_cox,
        cox_factor, tbulkpot, w,
        // level 3
        eta3, theta, kappa, alpha3, cdlw, ld, tsurfmob, narrow3, oxide_cap,
        // junctions (`vtj` = N*vt), overlap, resistors (`grds` = M/RDS: d'-s' shunt, level 3)
        vtj, drain_sat, source_sat, drain_vcrit, source_vcrit, gdrain, gsource, grds,
        cbd, cbdsw, cbs, cbssw, mj, mjsw, tdepcap, f2d, f3d, f4d, f2s, f3s, f4s,
        // sidewall with a potential of its own (0: with the bottom), its knee, f2 to f4 per farad
        swpot, swknee, sw2, sw3, sw4,
        // intrinsic charges
        qcox, qphi,
        off, ic0, ic1, ic2,
    }
}

const S_VBS: usize = 0;
const S_VBD: usize = 1;
const S_VGS: usize = 2;
const S_VDS: usize = 3;
const S_VON: usize = 4;
const S_MODE: usize = 5;
pub(crate) const S_CD: usize = 6;
const S_CBS: usize = 7;
const S_CBD: usize = 8;
const S_GM: usize = 9;
const S_GDS: usize = 10;
const S_GMBS: usize = 11;
const S_GBD: usize = 12;
const S_GBS: usize = 13;
const S_QBD: usize = 14;
const S_IQBD: usize = 15;
const S_QBS: usize = 16;
const S_IQBS: usize = 17;
const S_QG: usize = 18;
const S_IQG: usize = 19;
const S_QB: usize = 20;
const S_IQB: usize = 21;
const S_QD: usize = 22;
const S_IQD: usize = 23;
const S_QS: usize = 24;
const S_IQS: usize = 25;
/// `Id` as LTspice reports it (channel − bulk-drain junction + d' intrinsic charge current).
pub(crate) const S_ID: usize = 26;
/// `Ig`, `Ib`, `Is` (`crate::mosprobe`): the intrinsic gate charge current;
/// both junction currents plus the intrinsic bulk charge current; minus the sum of the three
/// (KCL).
const S_IG: usize = 27;
const S_IB: usize = 28;
const S_IS: usize = 29;
/// Diagnostic flag of the last load, 1.0 = [`Channel::pt`] (level 2 punch-through clamp in
/// strong inversion), else 0.0; read only by `Group::observe` at final points (no numerics).
pub(crate) const S_PT: usize = 30;
pub(crate) const N_STATES: usize = 31;

const DP: usize = 0;
const G: usize = 1;
const SP: usize = 2;
const B: usize = 3;
// gathered voltages: d', g, s', b
const X_DP: usize = 0;
const X_G: usize = 1;
const X_SP: usize = 2;
const X_B: usize = 3;

fn decline_value(level: u32, i: InstId, what: &str) -> Decline {
    Decline::new(
        format!("lt:model:MOS{level}:value:{what}"),
        Some(i),
        format!("MOSFET level {level}: invalid {what}"),
    )
}

/// Resolve model + instance parameters at the circuit temperature `temp_c` (°C).
pub fn resolve(
    ir: &fs_ir::Circuit,
    i: InstId,
    level: u32,
    temp_c: f64,
    tnom_c: f64,
) -> Result<MosP<f64>, Decline> {
    let inst = &ir.instances[i as usize];
    let pre = format!("lt:model:MOS{level}");
    let model = inst
        .model
        .map(|m| &ir.models[m as usize])
        .ok_or_else(|| Decline::new(format!("{pre}:nomodel"), Some(i), "MOSFET without model"))?;
    let (known, ignored) = if level == 2 {
        (KNOWN2, IGNORED2)
    } else {
        (KNOWN3, IGNORED3)
    };
    let mp = &model.params;
    for p in mp {
        let k = p.key.as_str();
        if ignored.contains(&k) {
            continue;
        }
        if !known.contains(&k) {
            return Err(Decline::new(
                format!("{pre}:param:{k}"),
                Some(i),
                format!("MOSFET level {level} model parameter `{k}`"),
            ));
        }
        if !matches!(p.value, Value::Num(_)) {
            return Err(Decline::new(
                format!("{pre}:param:{k}:nonnumeric"),
                Some(i),
                format!("MOSFET level {level} model parameter `{k}` is not a number"),
            ));
        }
    }
    params::check_known(inst, i, INST_KNOWN, &format!("lt:inst:MOS{level}"))?;
    if inst.terminals.len() != 4 {
        return Err(Decline::new(
            format!("lt:inst:MOS{level}:nodes"),
            Some(i),
            "MOSFET needs 4 nodes",
        ));
    }
    let typ = match model.type_name.as_str() {
        "nmos" => 1.0,
        "pmos" => -1.0,
        t => {
            return Err(Decline::new(
                format!("{pre}:type:{t}"),
                Some(i),
                "MOSFET model type",
            ));
        }
    };
    let given = |k: &str| {
        if ignored.contains(&k) {
            None
        } else {
            params::num(mp, k)
        }
    };
    let g = |keys: &[&str], d: f64| keys.iter().find_map(|k| given(k)).unwrap_or(d);
    let inum = |k: &str| params::num(&inst.params, k);
    let m = inst.m;
    if !(m > 0.0 && m.is_finite()) {
        return Err(decline_value(level, i, "m"));
    }

    // ---- model defaults and preprocessing (mos2/3set.c, mos2/3temp.c)
    let tnom = g(&["tnom"], tnom_c) + CTOK;
    let ld = g(&["ld"], 0.0);
    let wd = if level == 3 { g(&["wd"], 0.0) } else { 0.0 };
    let is = g(&["is"], 1e-14);
    let js = g(&["js"], 0.0);
    let mut kp = given("kp");
    let mut vto = given("vto").or_else(|| given("vt0"));
    let pb = g(&["pb"], 0.8);
    let pbsw = g(&[PBSW], pb);
    let mj = g(&["mj"], 0.5);
    let mjsw = g(&["mjsw"], 0.33);
    let fc = g(&["fc"], 0.5);
    let mut phi = g(&["phi"], 0.6);
    let mut gamma = given("gamma");
    let tox = g(&["tox"], 1e-7);
    let uo = g(&["uo", "u0"], 600.0);
    let nsub = given("nsub");
    let fact1 = tnom / REFTEMP;
    let vtnom = tnom * KOQ;
    let kt1 = BOLTZ * tnom;
    let egfet1 = 1.16 - (7.02e-4 * tnom * tnom) / (tnom + 1108.0);
    let arg1 = -egfet1 / (kt1 + kt1) + 1.1150877 / (BOLTZ * (REFTEMP + REFTEMP));
    let pbfact1 = -2.0 * vtnom * (1.5 * fs_libm::log(fact1) + CHARGE * arg1);
    if !(tox > 0.0) {
        return Err(decline_value(level, i, "tox"));
    }
    let cf = EPSOX / tox;
    if kp.is_none() {
        kp = Some(uo * cf * 1e-4);
    }
    let mut xd = 0.0;
    let mut alpha3 = 0.0;
    let mut nsub_eff = 0.0;
    if let Some(ns) = nsub {
        let ni = 1.45e16;
        if ns * 1e6 > ni {
            nsub_eff = ns;
            if given("phi").is_none() {
                phi = fs_spec::fmax(0.1, 2.0 * vtnom * fs_libm::log(ns * 1e6 / ni));
            }
            let fermis = typ * 0.5 * phi;
            let mut wkfng = 3.2;
            let tpg = g(&["tpg"], 1.0);
            if tpg != 0.0 {
                let fermig = typ * tpg * 0.5 * egfet1;
                wkfng = 3.25 + 0.5 * egfet1 - fermig;
            }
            let wkfngs = wkfng - (3.25 + 0.5 * egfet1 + fermis);
            if gamma.is_none() {
                gamma = Some(fs_libm::sqrt(2.0 * EPSSIL * CHARGE * ns * 1e6) / cf);
            }
            if vto.is_none() {
                let nss = g(&["nss"], 0.0);
                let vfb = wkfngs - nss * 1e4 * CHARGE / cf;
                let gm = gamma.unwrap_or(0.0);
                vto = Some(vfb + typ * (gm * fs_libm::sqrt(phi) + phi));
            }
            if level == 2 {
                xd = fs_libm::sqrt((EPSSIL + EPSSIL) / (CHARGE * ns * 1e6));
            } else {
                alpha3 = (EPSSIL + EPSSIL) / (CHARGE * ns * 1e6);
                xd = fs_libm::sqrt(alpha3);
            }
        } else {
            return Err(decline_value(level, i, "nsub"));
        }
    }
    let kp = kp.unwrap_or(2e-5);
    let vto = vto.unwrap_or(0.0);
    let gamma = gamma.unwrap_or(0.0);
    if !(phi > 0.0) {
        return Err(decline_value(level, i, "phi"));
    }
    // MOS2: CJ defaults from NSUB (mos2temp.c)
    let cj = if level == 2 && given("cj").is_none() {
        fs_libm::sqrt(EPSSIL * CHARGE * nsub_eff * 1e6 / (2.0 * pb))
    } else {
        g(&["cj"], 0.0)
    };
    let cj_given = given("cj").is_some() || (level == 2 && cj != 0.0);

    // ---- instance temperature (as level 1)
    let t = inst.temp.unwrap_or(temp_c) + CTOK;
    // model-card L/W are the instance defaults, instance values override (LTspice 17.2.4 probe
    // devprobe/rs2_mos_l)
    let l = inum("l").or(given("l")).unwrap_or(crate::mos1::DEF_L);
    let w = inum("w").or(given("w")).unwrap_or(crate::mos1::DEF_W);
    let ad = inum("ad").unwrap_or(0.0);
    let as_ = inum("as").unwrap_or(0.0);
    let pd = inum("pd").unwrap_or(0.0);
    let ps = inum("ps").unwrap_or(0.0);
    // LTspice: NRD/NRS default 0, so RSH alone adds no series resistance (SPICE3: 1;
    // deviation 7)
    let nrd = inum("nrd").unwrap_or(0.0);
    let nrs = inum("nrs").unwrap_or(0.0);
    let leff = l - 2.0 * ld;
    let weff = w - 2.0 * wd;
    if !(leff > 0.0 && weff > 0.0) {
        return Err(decline_value(level, i, "length"));
    }
    let vt = t * KOQ;
    let ratio = t / tnom;
    let fact2 = t / REFTEMP;
    let kt = t * BOLTZ;
    let egfet = 1.16 - (7.02e-4 * t * t) / (t + 1108.0);
    let arg = -egfet / (kt + kt) + 1.1150877 / (BOLTZ * (REFTEMP + REFTEMP));
    let pbfact = -2.0 * vt * (1.5 * fs_libm::log(fact2) + CHARGE * arg);
    let ratio4 = ratio * fs_libm::sqrt(ratio);
    let tkp = kp / ratio4;
    let phio = (phi - pbfact1) / fact1;
    let tphi = fact2 * phio + pbfact;
    let tvbi = vto - typ * (gamma * fs_libm::sqrt(phi))
        + 0.5 * (egfet1 - egfet)
        + typ * 0.5 * (tphi - phi);
    let tvto = tvbi + typ * gamma * fs_libm::sqrt(tphi);
    let isfact = fs_libm::exp(-egfet / vt + egfet1 / vtnom);
    let tsat = is * isfact;
    let tsatdens = js * isfact;
    let pbo = (pb - pbfact1) / fact1;
    let gmaold = (pb - pbo) / pbo;
    let mut capfact = 1.0 / (1.0 + mj * (4e-4 * (tnom - REFTEMP) - gmaold));
    let mut tcbd = given("cbd").unwrap_or(0.0) * capfact;
    let mut tcbs = given("cbs").unwrap_or(0.0) * capfact;
    let mut tcj = cj * capfact;
    // (the same numbers as PB without PBSW)
    let pbosw = (pbsw - pbfact1) / fact1;
    let gmaoldsw = (pbsw - pbosw) / pbosw;
    capfact = 1.0 / (1.0 + mjsw * (4e-4 * (tnom - REFTEMP) - gmaoldsw));
    let mut tcjsw = given("cjsw").unwrap_or(0.0) * capfact;
    let tbulkpot = fact2 * pbo + pbfact;
    let gmanew = (tbulkpot - pbo) / pbo;
    capfact = 1.0 + mj * (4e-4 * (t - REFTEMP) - gmanew);
    tcbd *= capfact;
    tcbs *= capfact;
    tcj *= capfact;
    let tswpot = fact2 * pbosw + pbfact;
    capfact = 1.0 + mjsw * (4e-4 * (t - REFTEMP) - (tswpot - pbosw) / pbosw);
    tcjsw *= capfact;
    let tdepcap = fc * tbulkpot;
    let root2 = std::f64::consts::SQRT_2;
    let vtj = g(&["n"], 1.0) * vt;
    if !(vtj > 0.0) {
        return Err(decline_value(level, i, "n"));
    }
    let (drain_sat, source_sat, drain_vcrit, source_vcrit) =
        if tsatdens == 0.0 || ad == 0.0 || as_ == 0.0 {
            // IS = 0: a junction without current (gmin only) has no exponential to limit
            let vc = if tsat == 0.0 {
                f64::MAX
            } else {
                vtj * fs_libm::log(vtj / (root2 * m * tsat))
            };
            (m * tsat, m * tsat, vc, vc)
        } else {
            (
                tsatdens * m * ad,
                tsatdens * m * as_,
                vtj * fs_libm::log(vtj / (root2 * m * tsatdens * ad)),
                vtj * fs_libm::log(vtj / (root2 * m * tsatdens * as_)),
            )
        };
    let czb = |cgiven: Option<f64>, tc: f64, area: f64| -> f64 {
        if cgiven.is_some() {
            tc * m
        } else if cj_given {
            tcj * m * area
        } else {
            0.0
        }
    };
    let czbd = czb(given("cbd"), tcbd, ad);
    let czbs = czb(given("cbs"), tcbs, as_);
    let (czbdsw, czbssw) = if given("cjsw").is_some() {
        (tcjsw * pd * m, tcjsw * ps * m)
    } else {
        (0.0, 0.0)
    };
    let argc = 1.0 - fc;
    let sarg = fs_libm::exp(-mj * fs_libm::log(argc));
    let sargsw = fs_libm::exp(-mjsw * fs_libm::log(argc));
    let f2 = |cz: f64, czsw: f64| {
        cz * (1.0 - fc * (1.0 + mj)) * sarg / argc
            + czsw * (1.0 - fc * (1.0 + mjsw)) * sargsw / argc
    };
    let f3 = |cz: f64, czsw: f64| {
        cz * mj * sarg / argc / tbulkpot + czsw * mjsw * sargsw / argc / tbulkpot
    };
    let f4 = |cz: f64, czsw: f64, f2v: f64, f3v: f64| {
        cz * tbulkpot * (1.0 - argc * sarg) / (1.0 - mj)
            + czsw * tbulkpot * (1.0 - argc * sargsw) / (1.0 - mjsw)
            - f3v / 2.0 * (tdepcap * tdepcap)
            - tdepcap * f2v
    };
    let own = given(PBSW).is_some();
    let with = |czsw: f64| if own { 0.0 } else { czsw };
    let (f2d, f3d) = (f2(czbd, with(czbdsw)), f3(czbd, with(czbdsw)));
    let f4d = f4(czbd, with(czbdsw), f2d, f3d);
    let (f2s, f3s) = (f2(czbs, with(czbssw)), f3(czbs, with(czbssw)));
    let f4s = f4(czbs, with(czbssw), f2s, f3s);
    let [swpot, swknee, sw2, sw3, sw4] = if own {
        let (k, c) = (fc * tswpot, sargsw / argc);
        let (f2, f3) = ((1.0 - fc * (1.0 + mjsw)) * c, mjsw * c / tswpot);
        let q = tswpot * (1.0 - argc * sargsw) / (1.0 - mjsw);
        [tswpot, k, f2, f3, q - f3 / 2.0 * (k * k) - k * f2]
    } else {
        [0.0; 5]
    };
    let rsh = given("rsh");
    let cond = |r: Option<f64>, sq: f64| -> f64 {
        match (r, rsh) {
            (Some(r), _) => {
                if r != 0.0 {
                    m / r
                } else {
                    0.0
                }
            }
            (None, Some(rs)) if rs != 0.0 && sq != 0.0 => m / (rs * sq),
            _ => 0.0,
        }
    };
    let ic = match params::get(&inst.params, "ic") {
        Some(Value::List(lst)) => {
            let mut v = [0.0; 3];
            for (k, x) in lst.iter().take(3).enumerate() {
                if let Value::Num(x) = x {
                    v[k] = *x;
                }
            }
            v
        }
        Some(Value::Num(x)) => [*x, 0.0, 0.0],
        _ => [0.0; 3],
    };
    let fl = |b: bool| if b { 1.0 } else { 0.0 };
    let delta = g(&["delta"], 0.0);
    let p = MosP {
        level: level as f64,
        typ,
        vt,
        tphi,
        tvbi,
        tvto,
        gamma,
        beta: tkp * m * weff / leff,
        leff,
        weff,
        m,
        lambda: g(&["lambda"], 0.0),
        xd,
        xj: g(&["xj"], 0.0),
        ucrit: g(&["ucrit"], 1e4),
        uexp: g(&["uexp"], 0.0),
        vmax: g(&["vmax"], 0.0),
        neff: g(&["neff"], 1.0),
        nfs: g(&["nfs"], 0.0),
        hnsub: fl(nsub_eff > 0.0),
        narrow: delta,
        uox: uo,
        unscaled_cox: cf * leff * w,
        cox_factor: cf,
        tbulkpot,
        w,
        eta3: g(&["eta"], 0.0),
        theta: g(&["theta"], 0.0),
        kappa: g(&["kappa"], 0.2),
        alpha3,
        cdlw: xd,
        ld,
        tsurfmob: uo / ratio4,
        narrow3: delta * 0.5 * std::f64::consts::PI * EPSSIL / cf,
        oxide_cap: cf * leff * m * weff,
        vtj,
        drain_sat,
        source_sat,
        drain_vcrit,
        source_vcrit,
        gdrain: cond(given("rd"), nrd),
        gsource: cond(given("rs"), nrs),
        // as level 1 (probe m1_rds); RDS = 0: no shunt
        grds: given("rds").filter(|r| *r != 0.0).map_or(0.0, |r| m / r),
        cbd: czbd,
        cbdsw: czbdsw,
        cbs: czbs,
        cbssw: czbssw,
        mj,
        mjsw,
        tdepcap,
        swpot,
        swknee,
        sw2,
        sw3,
        sw4,
        f2d,
        f3d,
        f4d,
        f2s,
        f3s,
        f4s,
        qcox: cf * leff * m * weff,
        qphi: tphi,
        off: fl(inum("off").is_some()),
        ic0: ic[0],
        ic1: ic[1],
        ic2: ic[2],
    };
    let all = [
        p.vt,
        p.tvbi,
        p.tphi,
        p.tvto,
        p.beta,
        p.drain_sat,
        p.drain_vcrit,
        p.source_vcrit,
        p.gdrain,
        p.gsource,
        p.vtj,
        p.grds,
        p.f2d,
        p.f3d,
        p.f4d,
        p.f2s,
        p.f3s,
        p.f4s,
        p.sw4,
        p.tbulkpot,
        p.qcox,
        p.narrow3,
        p.xd,
    ];
    if !all.iter().all(|v| v.is_finite())
        || !(p.tphi > 0.0)
        || !(p.tbulkpot > 0.0)
        || !(p.swpot >= 0.0)
    {
        return Err(decline_value(level, i, "constants"));
    }
    if (p.cbd != 0.0 || p.cbs != 0.0) && mj == 1.0
        || (p.cbdsw != 0.0 || p.cbssw != 0.0) && mjsw == 1.0
    {
        return Err(decline_value(level, i, "grading"));
    }
    if level == 2 && nsub_eff > 0.0 && !(p.lambda > 0.0) {
        // channel-length modulation from NSUB (no LAMBDA): LTspice differs from SPICE3 by up
        // to 26x (probe m23_var M2/M3), also with VMAX; with LAMBDA the model
        // matches (M5)
        return Err(Decline::new(
            "lt:model:MOS2:clm-nsub",
            Some(i),
            "MOSFET level 2 NSUB without LAMBDA",
        ));
    }
    Ok(p)
}

/// Channel current in the mode frame: (cdrain, gm, gds, gmbs, von, vdsat).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Channel {
    pub cdrain: f64,
    pub gm: f64,
    pub gds: f64,
    pub gmbs: f64,
    pub von: f64,
    pub vdsat: f64,
    /// Level 2 only, diagnostic (no effect on the numbers): the punch-through clamp
    /// (`xleff < xwb`) is active with the channel in strong inversion, the regime where
    /// LTspice's clamp differs from SPICE3's (SPEC open item 1; `lt:model:MOS2:warn:punch-through`).
    pub pt: bool,
}

/// Level 3 channel (mos3load.c, `badmos3` off) at mode-frame voltages (`vds >= 0`).
#[allow(clippy::too_many_lines, unused_assignments)]
pub fn channel3(p: &MosP<f64>, vgs: f64, vds: f64, vbs: f64) -> Channel {
    let vt = p.vt;
    let leff = p.leff;
    let weff = p.weff;
    let coeff0 = 0.0631353e0;
    let coeff1 = 0.8013292e0;
    let coeff2 = -0.01110777e0;
    let mut c = Channel::default();
    let mut beta = p.beta;
    let mut vdsat = 0.0;
    let oneoverxl = 1.0 / leff;
    let eta = p.eta3 * 8.15e-22 / (p.cox_factor * leff * leff * leff);
    let (phibs, sqphbs, dsqdvb) = if vbs <= 0.0 {
        let phibs = p.tphi - vbs;
        let s = fs_libm::sqrt(phibs);
        (phibs, s, -0.5 / s)
    } else {
        let sqphis = fs_libm::sqrt(p.tphi);
        let sqphs3 = p.tphi * sqphis;
        let s = sqphis / (1.0 + vbs / (p.tphi + p.tphi));
        let phibs = s * s;
        (phibs, s, -phibs / (sqphs3 + sqphs3))
    };
    let (fshort, dfsdvb) = if p.xj != 0.0 && p.cdlw != 0.0 {
        let wps = p.cdlw * sqphbs;
        let oneoverxj = 1.0 / p.xj;
        let xjonxl = p.xj * oneoverxl;
        let djonxj = p.ld * oneoverxj;
        let wponxj = wps * oneoverxj;
        let wconxj = coeff0 + coeff1 * wponxj + coeff2 * wponxj * wponxj;
        let arga = wconxj + djonxj;
        let argc = wponxj / (1.0 + wponxj);
        let argb = fs_libm::sqrt(1.0 - argc * argc);
        let fshort = 1.0 - xjonxl * (arga * argb - djonxj);
        let dwpdvb = p.cdlw * dsqdvb;
        let dadvb = (coeff1 + coeff2 * (wponxj + wponxj)) * dwpdvb * oneoverxj;
        let dbdvb = -argc * argc * (1.0 - argc) * dwpdvb / (argb * wps);
        (fshort, -xjonxl * (dadvb * argb + arga * dbdvb))
    } else {
        (1.0, 0.0)
    };
    let gammas = p.gamma * fshort;
    let fbodys = 0.5 * gammas / (sqphbs + sqphbs);
    // LTspice: the narrow-width (DELTA) terms use the drawn W, not W - 2*WD (probe m3_dc M3)
    let wn = p.w;
    let fbody = fbodys + p.narrow3 / wn;
    let onfbdy = 1.0 / (1.0 + fbody);
    let dfbdvb = -fbodys * dsqdvb / sqphbs + fbodys * dfsdvb / fshort;
    let qbonco = gammas * sqphbs + p.narrow3 * phibs / wn;
    let dqbdvb = gammas * dsqdvb + p.gamma * dfsdvb * sqphbs - p.narrow3 / wn;
    let vbix = p.tvbi * p.typ - eta * vds;
    let vth = vbix + qbonco;
    let dvtdvd = -eta;
    let dvtdvb = dqbdvb;
    let mut von = vth;
    let mut xn = 0.0;
    let mut dxndvb = 0.0;
    let mut dvodvd = 0.0;
    let mut dvodvb = 0.0;
    if p.nfs != 0.0 {
        let csonco = CHARGE * p.nfs * 1e4 * leff * weff * p.m / p.oxide_cap;
        let cdonco = qbonco / (phibs + phibs);
        xn = 1.0 + csonco + cdonco;
        von = vth + vt * xn;
        dxndvb = dqbdvb / (phibs + phibs) - qbonco * dsqdvb / (phibs * sqphbs);
        dvodvd = dvtdvd;
        dvodvb = dvtdvb + vt * dxndvb;
    } else if vgs <= von {
        c.von = von;
        return c;
    }
    let vgsx = fs_spec::fmax(vgs, von);
    let onfg = 1.0 + p.theta * (vgsx - vth);
    let fgate = 1.0 / onfg;
    let us = p.tsurfmob * 1e-4 * fgate;
    let dfgdvg = -p.theta * fgate * fgate;
    let dfgdvd = -dfgdvg * dvtdvd;
    let dfgdvb = -dfgdvg * dvtdvb;
    vdsat = (vgsx - vth) * onfbdy;
    let (dvsdvg, dvsdvd, dvsdvb);
    let mut onvdsc = 0.0;
    if p.vmax <= 0.0 {
        dvsdvg = onfbdy;
        dvsdvd = -dvsdvg * dvtdvd;
        dvsdvb = -dvsdvg * dvtdvb - vdsat * dfbdvb * onfbdy;
    } else {
        let vdsc = leff * p.vmax / us;
        onvdsc = 1.0 / vdsc;
        let arga = (vgsx - vth) * onfbdy;
        let argb = fs_libm::sqrt(arga * arga + vdsc * vdsc);
        vdsat = arga + vdsc - argb;
        let dvsdga = (1.0 - arga / argb) * onfbdy;
        dvsdvg = dvsdga - (1.0 - vdsc / argb) * vdsc * dfgdvg * onfg;
        dvsdvd = -dvsdvg * dvtdvd;
        dvsdvb = -dvsdvg * dvtdvb - arga * dvsdga * dfbdvb;
    }
    let vdsx = fs_spec::fmin(vds, vdsat);
    if vdsx == 0.0 {
        // line900: special case vds = 0
        beta *= fgate;
        c.gds = beta * (vgsx - vth);
        if p.nfs != 0.0 && vgs < von {
            c.gds *= fs_libm::exp((vgs - von) / (vt * xn));
        }
        c.von = von;
        c.vdsat = vdsat;
        return c;
    }
    let cdo = vgsx - vth - 0.5 * (1.0 + fbody) * vdsx;
    let dcodvb = -dvtdvb - 0.5 * dfbdvb * vdsx;
    let cdnorm = cdo * vdsx;
    let mut gm = vdsx;
    let mut gds = if vds > vdsat {
        -dvtdvd * vdsx
    } else {
        vgsx - vth - (1.0 + fbody + dvtdvd) * vdsx
    };
    let mut gmbs = dcodvb * vdsx;
    let cd1 = beta * cdnorm;
    beta *= fgate;
    let mut cdrain = beta * cdnorm;
    gm = beta * gm + dfgdvg * cd1;
    gds = beta * gds + dfgdvd * cd1;
    gmbs = beta * gmbs + dfgdvb * cd1;
    let mut fdrain = 0.0;
    let mut dfddvg = 0.0;
    let mut dfddvd = 0.0;
    let mut dfddvb = 0.0;
    if p.vmax > 0.0 {
        fdrain = 1.0 / (1.0 + vdsx * onvdsc);
        let fd2 = fdrain * fdrain;
        let arga = fd2 * vdsx * onvdsc * onfg;
        dfddvg = -dfgdvg * arga;
        dfddvd = if vds > vdsat {
            -dfgdvd * arga
        } else {
            -dfgdvd * arga - fd2 * onvdsc
        };
        dfddvb = -dfgdvb * arga;
        gm = fdrain * gm + dfddvg * cdrain;
        gds = fdrain * gds + dfddvd * cdrain;
        gmbs = fdrain * gmbs + dfddvb * cdrain;
        cdrain *= fdrain;
    }
    // channel length modulation
    let mut gds0 = 0.0;
    let clm: Option<(f64, f64, f64, f64, f64)> = if vds <= vdsat {
        if p.vmax > 0.0 || p.alpha3 == 0.0 {
            None
        } else {
            let mut arga = vds / vdsat;
            let mut delxl = fs_libm::sqrt(p.kappa * p.alpha3 * vdsat / 8.0);
            let dldvd = 4.0 * delxl * arga * arga * arga / vdsat;
            arga *= arga;
            arga *= arga;
            delxl *= arga;
            Some((delxl, dldvd, 0.0, -dldvd, 0.0))
        }
    } else if p.vmax <= 0.0 {
        // line510
        let delxl = fs_libm::sqrt(p.kappa * p.alpha3 * (vds - vdsat + vdsat / 8.0));
        let dldvd = 0.5 * delxl / (vds - vdsat + vdsat / 8.0);
        Some((delxl, dldvd, 0.0, -dldvd, 0.0))
    } else if p.alpha3 == 0.0 {
        None
    } else {
        let cdsat = cdrain;
        let gdsat = fs_spec::fmax(1.0e-12, cdsat * (1.0 - fdrain) * onvdsc);
        let gdoncd = gdsat / cdsat;
        let gdonfd = gdsat / (1.0 - fdrain);
        let gdonfg = gdsat * onfg;
        let dgdvg = gdoncd * gm - gdonfd * dfddvg + gdonfg * dfgdvg;
        let dgdvd = gdoncd * gds - gdonfd * dfddvd + gdonfg * dfgdvd;
        let dgdvb = gdoncd * gmbs - gdonfd * dfddvb + gdonfg * dfgdvb;
        let emax = p.kappa * cdsat * oneoverxl / gdsat;
        let emoncd = emax / cdsat;
        let emongd = emax / gdsat;
        let demdvg = emoncd * gm - emongd * dgdvg;
        let demdvd = emoncd * gds - emongd * dgdvd;
        let demdvb = emoncd * gmbs - emongd * dgdvb;
        let arga = 0.5 * emax * p.alpha3;
        let argc = p.kappa * p.alpha3;
        let argb = fs_libm::sqrt(arga * arga + argc * (vds - vdsat));
        let delxl = argb - arga;
        let (dldvd, dldem) = if argb != 0.0 {
            (argc / (argb + argb), 0.5 * (arga / argb - 1.0) * p.alpha3)
        } else {
            (0.0, 0.0)
        };
        Some((
            delxl,
            dldvd,
            dldem * demdvg,
            dldem * demdvd - dldvd,
            dldem * demdvb,
        ))
    };
    if let Some((mut delxl, mut dldvd, mut ddldvg, mut ddldvd, mut ddldvb)) = clm {
        // line520: punch-through approximation
        if delxl > 0.5 * leff {
            delxl = leff - (leff * leff / (4.0 * delxl));
            let arga = 4.0 * (leff - delxl) * (leff - delxl) / (leff * leff);
            ddldvg *= arga;
            ddldvd *= arga;
            ddldvb *= arga;
            dldvd *= arga;
        }
        let dlonxl = delxl * oneoverxl;
        let xlfact = 1.0 / (1.0 - dlonxl);
        cdrain *= xlfact;
        let diddl = cdrain / (leff - delxl);
        gm = gm * xlfact + diddl * ddldvg;
        gmbs = gmbs * xlfact + diddl * ddldvb;
        gds0 = diddl * ddldvd;
        gm += gds0 * dvsdvg;
        gmbs += gds0 * dvsdvb;
        gds = gds * xlfact + diddl * dldvd + gds0 * dvsdvd;
    }
    // line700: weak inversion
    if vgs < von {
        let onxn = 1.0 / xn;
        let ondvt = onxn / vt;
        let wfact = fs_libm::exp((vgs - von) * ondvt);
        cdrain *= wfact;
        let gms = gm * wfact;
        let gmw = cdrain * ondvt;
        gm = gmw;
        if vds > vdsat {
            gm += gds0 * dvsdvg * wfact;
        }
        gds = gds * wfact + (gms - gmw) * dvodvd;
        gmbs = gmbs * wfact + (gms - gmw) * dvodvb - gmw * (vgs - von) * onxn * dxndvb;
    }
    Channel {
        cdrain,
        gm,
        gds,
        gmbs,
        von,
        vdsat,
        pt: false,
    }
}

/// Level 2 saturation voltage with VMAX (mos2load.c: Baum's theory of scattering-velocity
/// saturation): the smallest positive root `x` of the quartic
/// `x^4 + a1 x^3 + b1 x^2 + c1 x + d1` (Ferrari, resolvent cubic by Cardano) whose residual is
/// at most 1e-6 gives `vdsat = x^2 - (phi - vbs)`; without such a root the Grove-Frohman value
/// `vdsat_gf` stays. The comparisons are written as in the C source, so a NaN root passes them
/// (as there).
#[allow(clippy::too_many_arguments)]
fn vdsat_baum(
    p: &MosP<f64>,
    gammad: f64,
    vgsx: f64,
    vbin: f64,
    eta: f64,
    phi_min_vbs: f64,
    sarg3: f64,
    ueff: f64,
    vdsat_gf: f64,
) -> f64 {
    const SIG1: [f64; 4] = [1.0, -1.0, 1.0, -1.0];
    const SIG2: [f64; 4] = [1.0, 1.0, -1.0, -1.0];
    let v1 = (vgsx - vbin) / eta + phi_min_vbs;
    let v2 = phi_min_vbs;
    let xv = p.vmax * p.leff / ueff;
    let a1 = gammad / 0.75;
    let b1 = -2.0 * (v1 + xv);
    let c1 = -2.0 * gammad * xv;
    let d1 = 2.0 * v1 * (v2 + xv) - v2 * v2 - 4.0 / 3.0 * gammad * sarg3;
    let a = -b1;
    let b = a1 * c1 - 4.0 * d1;
    let c = -d1 * (a1 * a1 - 4.0 * b1) - c1 * c1;
    let r = -a * a / 3.0 + b;
    let s = 2.0 * a * a * a / 27.0 - a * b / 3.0 + c;
    let r3 = r * r * r;
    let s2 = s * s;
    let pp = s2 / 4.0 + r3 / 27.0;
    let p0 = pp.abs();
    let p2 = fs_libm::sqrt(p0);
    let y3 = if pp < 0.0 {
        let ro = fs_libm::sqrt(s2 / 4.0 + p0);
        let ro = fs_libm::exp(fs_libm::log(ro) / 3.0);
        let fi = fs_libm::atan(-2.0 * p2 / s);
        2.0 * ro * fs_libm::cos(fi / 3.0) - a / 3.0
    } else {
        let p3 = fs_libm::exp(fs_libm::log((-s / 2.0 + p2).abs()) / 3.0);
        let p4 = fs_libm::exp(fs_libm::log((-s / 2.0 - p2).abs()) / 3.0);
        p3 + p4 - a / 3.0
    };
    let a3 = fs_libm::sqrt(a1 * a1 / 4.0 - b1 + y3);
    let b3 = fs_libm::sqrt(y3 * y3 / 4.0 - d1);
    let mut x4 = [0.0; 8];
    let mut iknt = 0;
    for i in 0..4 {
        let a4 = a1 / 2.0 + SIG1[i] * a3;
        let b4 = y3 / 2.0 + SIG2[i] * b3;
        let delta4 = a4 * a4 / 4.0 - b4;
        if delta4 < 0.0 {
            continue;
        }
        let tmp = fs_libm::sqrt(delta4);
        x4[iknt] = -a4 / 2.0 + tmp;
        x4[iknt + 1] = -a4 / 2.0 - tmp;
        iknt += 2;
    }
    let mut xvalid = 0.0;
    let mut jknt = 0;
    for &x in &x4[..iknt] {
        if x <= 0.0 {
            continue;
        }
        let poly = x * x * x * x + a1 * x * x * x + b1 * x * x + c1 * x + d1;
        if poly.abs() > 1.0e-6 {
            continue;
        }
        jknt += 1;
        if jknt <= 1 {
            xvalid = x;
        }
        if x > xvalid {
            continue;
        }
        xvalid = x;
    }
    if jknt > 0 {
        xvalid * xvalid - phi_min_vbs
    } else {
        vdsat_gf
    }
}

/// Level 2 channel (mos2load.c) at mode-frame voltages (`vds >= 0`).
#[allow(clippy::too_many_lines, unused_assignments)]
pub fn channel2(p: &MosP<f64>, lvgs: f64, lvds: f64, lvbs: f64) -> Channel {
    let vt = p.vt;
    let leff = p.leff;
    let phi_min_vbs = p.tphi - lvbs;
    let mut c = Channel::default();
    let mut xlamda = p.lambda;
    let (sarg1, dsrgdb, d2sdb2) = if lvbs <= 0.0 {
        let s = fs_libm::sqrt(phi_min_vbs);
        let d = -0.5 / s;
        (s, d, 0.5 * d / phi_min_vbs)
    } else {
        let sphi = fs_libm::sqrt(p.tphi);
        let sphi3 = p.tphi * sphi;
        let s = sphi / (1.0 + 0.5 * lvbs / p.tphi);
        let tmp = s / sphi3;
        let d = -0.5 * s * tmp;
        (s, d, -d * tmp)
    };
    let (mut barg, mut dbrgdb, d2bdb2) = if (lvbs - lvds) <= 0.0 {
        let b = fs_libm::sqrt(phi_min_vbs + lvds);
        let d = -0.5 / b;
        (b, d, 0.5 * d / (phi_min_vbs + lvds))
    } else {
        let sphi = fs_libm::sqrt(p.tphi);
        let sphi3 = p.tphi * sphi;
        let b = sphi / (1.0 + 0.5 * (lvbs - lvds) / p.tphi);
        let tmp = b / sphi3;
        let d = -0.5 * b * tmp;
        (b, d, -d * tmp)
    };
    let factor = 0.125 * p.narrow * 2.0 * std::f64::consts::PI * EPSSIL / p.unscaled_cox * leff;
    let eta = 1.0 + factor;
    let vbin = p.tvbi * p.typ + factor * phi_min_vbs;
    let (gamasd, dgddvb, dgdvds, dgddb2);
    if p.gamma > 0.0 || p.hnsub > 0.0 {
        let xwd = p.xd * barg;
        let xws = p.xd * sarg1;
        let mut argss = 0.0;
        let mut argsd = 0.0;
        let mut dbargs = 0.0;
        let mut dbargd = 0.0;
        let mut dgv = 0.0;
        let mut dg2 = 0.0;
        let (mut args, mut argd, mut argxs, mut argxd) = (0.0, 0.0, 0.0, 0.0);
        if p.xj > 0.0 {
            let tmp = 2.0 / p.xj;
            argxs = 1.0 + xws * tmp;
            argxd = 1.0 + xwd * tmp;
            args = fs_libm::sqrt(argxs);
            argd = fs_libm::sqrt(argxd);
            let tmp = 0.5 * p.xj / leff;
            argss = tmp * (args - 1.0);
            argsd = tmp * (argd - 1.0);
        }
        gamasd = p.gamma * (1.0 - argss - argsd);
        let dbxwd = p.xd * dbrgdb;
        let dbxws = p.xd * dsrgdb;
        if p.xj > 0.0 {
            let tmp = 0.5 / leff;
            dbargs = tmp * dbxws / args;
            dbargd = tmp * dbxwd / argd;
            let dasdb2 = -p.xd * (d2sdb2 + dsrgdb * dsrgdb * p.xd / (p.xj * argxs)) / (leff * args);
            let daddb2 = -p.xd * (d2bdb2 + dbrgdb * dbrgdb * p.xd / (p.xj * argxd)) / (leff * argd);
            dg2 = -0.5 * p.gamma * (dasdb2 + daddb2);
        }
        dgddvb = -p.gamma * (dbargs + dbargd);
        if p.xj > 0.0 {
            let ddxwd = -dbxwd;
            dgv = -p.gamma * 0.5 * ddxwd / (leff * argd);
        }
        dgdvds = dgv;
        dgddb2 = dg2;
    } else {
        gamasd = p.gamma;
        dgddvb = 0.0;
        dgdvds = 0.0;
        dgddb2 = 0.0;
    }
    let mut von = vbin + gamasd * sarg1;
    let mut vdsat = 0.0;
    let oxide_cap = p.unscaled_cox * p.m;
    let fss = p.nfs != 0.0 && oxide_cap != 0.0;
    let mut xn = 0.0;
    let mut argg = 0.0;
    let vgst;
    if fss {
        let cfs = CHARGE * p.nfs * 1e4;
        let cdonco = -(gamasd * dsrgdb + dgddvb * sarg1) + factor;
        xn = 1.0 + cfs / p.unscaled_cox * p.w * leff + cdonco;
        let tmp = vt * xn;
        von += tmp;
        argg = 1.0 / tmp;
        vgst = lvgs - von;
    } else {
        vgst = lvgs - von;
        // LTspice: off below Von (SPICE3: below Vbin; deviation 6)
        if lvgs <= von {
            c.von = von;
            return c;
        }
    }
    let sarg3 = sarg1 * sarg1 * sarg1;
    let sbiarg = fs_libm::sqrt(p.tbulkpot);
    let mut gammad = gamasd;
    let mut dgdvbs = dgddvb;
    let mut body = barg * barg * barg - sarg3;
    let mut gdbdv = 2.0 * gammad * (barg * barg * dbrgdb - sarg1 * sarg1 * dsrgdb);
    let mut dodvbs = -factor + dgdvbs * sarg1 + gammad * dsrgdb;
    let mut dodvds = 0.0;
    let mut dxndvd = 0.0;
    let mut dxndvb = 0.0;
    let (ufact, ueff, dudvgs, dudvds, dudvbs);
    {
        let mut mob = true;
        if p.nfs != 0.0 {
            if oxide_cap == 0.0 {
                mob = false;
            } else {
                dxndvb = 2.0 * dgdvbs * dsrgdb + gammad * d2sdb2 + dgddb2 * sarg1;
                dodvbs += vt * dxndvb;
                dxndvd = dgdvds * dsrgdb;
                dodvds = dgdvds * sarg1 + vt * dxndvd;
            }
        }
        // line400
        let udenom = vgst;
        let tmp = p.ucrit * 100.0 * EPSSIL / p.cox_factor;
        if mob && oxide_cap > 0.0 && udenom > tmp {
            let uf = fs_libm::exp(p.uexp * fs_libm::log(tmp / udenom));
            ufact = uf;
            ueff = p.uox * 1e-4 * uf;
            dudvgs = -uf * p.uexp / udenom;
            dudvds = 0.0;
            dudvbs = p.uexp * uf * dodvbs / vgst;
        } else {
            ufact = 1.0;
            ueff = p.uox * 1e-4;
            dudvgs = 0.0;
            dudvds = 0.0;
            dudvbs = 0.0;
        }
    }
    // line500: saturation voltage (Grove-Frohman)
    let mut vgsx = lvgs;
    gammad = gamasd / eta;
    dgdvbs = dgddvb;
    if fss {
        vgsx = fs_spec::fmax(lvgs, von);
    }
    let (mut dsdvgs, mut dsdvbs);
    if gammad > 0.0 {
        let gammd2 = gammad * gammad;
        let argv = (vgsx - vbin) / eta + phi_min_vbs;
        if argv <= 0.0 {
            vdsat = 0.0;
            dsdvgs = 0.0;
            dsdvbs = 0.0;
        } else {
            let arg1 = fs_libm::sqrt(1.0 + 4.0 * argv / gammd2);
            vdsat = (vgsx - vbin) / eta + gammd2 * (1.0 - arg1) / 2.0;
            vdsat = fs_spec::fmax(vdsat, 0.0);
            dsdvgs = (1.0 - 1.0 / arg1) / eta;
            dsdvbs = (gammad * (1.0 - arg1) + 2.0 * argv / (gammad * arg1)) / eta * dgdvbs
                + 1.0 / arg1
                + factor * dsdvgs;
        }
    } else {
        vdsat = (vgsx - vbin) / eta;
        vdsat = fs_spec::fmax(vdsat, 0.0);
        dsdvgs = 1.0;
        dsdvbs = 0.0;
    }
    if p.vmax > 0.0 {
        vdsat = vdsat_baum(p, gammad, vgsx, vbin, eta, phi_min_vbs, sarg3, ueff, vdsat);
    }
    // effective channel length
    let (mut bsarg, mut dbsrdb, mut bodys, mut gdbdvs) = (0.0, 0.0, 0.0, 0.0);
    let (mut dldvgs, mut dldvds, mut dldvbs);
    if lvds != 0.0 {
        gammad = gamasd;
        if (lvbs - vdsat) <= 0.0 {
            bsarg = fs_libm::sqrt(vdsat + phi_min_vbs);
            dbsrdb = -0.5 / bsarg;
        } else {
            let sphi = fs_libm::sqrt(p.tphi);
            let sphi3 = p.tphi * sphi;
            bsarg = sphi / (1.0 + 0.5 * (lvbs - vdsat) / p.tphi);
            dbsrdb = -0.5 * bsarg * bsarg / sphi3;
        }
        bodys = bsarg * bsarg * bsarg - sarg3;
        gdbdvs = 2.0 * gammad * (bsarg * bsarg * dbsrdb - sarg1 * sarg1 * dsrgdb);
        // VMAX: the saturation-voltage derivatives of Baum's model (also with LAMBDA)
        let mut xlv = 0.0;
        let mut xdv = 0.0;
        if p.vmax > 0.0 {
            let argv = (vgsx - vbin) / eta - vdsat;
            xdv = p.xd / fs_libm::sqrt(p.neff);
            xlv = p.vmax * xdv / (2.0 * ueff);
            let vqchan = argv - gammad * bsarg;
            let dqdsat = -1.0 + gammad * dbsrdb;
            let vl = p.vmax * leff;
            let dfunds = vl * dqdsat - ueff * vqchan;
            let dfundg = (vl - ueff * vdsat) / eta;
            let dfundb =
                -vl * (1.0 + dqdsat - factor / eta) + ueff * (gdbdvs - dgdvbs * bodys / 1.5) / eta;
            dsdvgs = -dfundg / dfunds;
            dsdvbs = -dfundb / dfunds;
        }
        if p.hnsub == 0.0 || xlamda > 0.0 {
            dldvgs = 0.0;
            dldvds = 0.0;
            dldvbs = 0.0;
        } else {
            let dldsat;
            if p.vmax <= 0.0 {
                let argv = (lvds - vdsat) / 4.0;
                let sargv = fs_libm::sqrt(1.0 + argv * argv);
                let arg1 = fs_libm::sqrt(argv + sargv);
                let xlfact = p.xd / (leff * lvds);
                xlamda = xlfact * arg1;
                dldsat = lvds * xlamda / (8.0 * sargv);
            } else {
                let argv = fs_spec::fmax(lvds - vdsat, 0.0);
                let xls = fs_libm::sqrt(xlv * xlv + argv);
                let xlfact = xdv / (leff * lvds);
                xlamda = xlfact * (xls - xlv);
                dldsat = xdv / (2.0 * xls) / leff;
            }
            dldvgs = dldsat * dsdvgs;
            dldvds = -xlamda + dldsat;
            dldvbs = dldsat * dsdvbs;
        }
    } else {
        dldvgs = 0.0;
        dldvds = 0.0;
        dldvbs = 0.0;
    }
    // limit channel shortening at punch-through
    let mut xwb = p.xd * sbiarg;
    let xld = leff - xwb;
    let mut clfact = 1.0 - xlamda * lvds;
    dldvds = -xlamda - dldvds;
    let mut xleff = leff * clfact;
    let deltal = xlamda * lvds * leff;
    if p.hnsub == 0.0 {
        xwb = 0.25e-6;
    }
    let clamped = xleff < xwb;
    if clamped {
        xleff = xwb / (1.0 + (deltal - xld) / xwb);
        clfact = xleff / leff;
        let dfact = xleff * xleff / (xwb * xwb);
        dldvgs *= dfact;
        dldvds *= dfact;
        dldvbs *= dfact;
    }
    let beta1 = p.beta * ufact / clfact;
    gammad = gamasd;
    dgdvbs = dgddvb;
    // diagnostic: clamp active in strong inversion (the branches below: vds ~ 0 tests
    // vgs > von, otherwise vgs > von with NFS, vgs > vbin without); weak inversion is excluded
    // (LTspice matches SPICE3 there)
    let pt = clamped
        && if lvds <= 1.0e-10 || fss {
            lvgs > von
        } else {
            lvgs > vbin
        };
    let done = |c: Channel| Channel {
        von,
        vdsat,
        pt,
        ..c
    };
    if lvds <= 1.0e-10 {
        if lvgs <= von {
            if !fss {
                return done(Channel::default());
            }
            c.gds = beta1 * (von - vbin - gammad * sarg1) * fs_libm::exp(argg * (lvgs - von));
            return done(c);
        }
        c.gds = beta1 * (lvgs - vbin - gammad * sarg1);
        return done(c);
    }
    let strong = if fss { lvgs > von } else { lvgs > vbin };
    if !fss && !strong {
        return done(Channel::default());
    }
    if !strong {
        // subthreshold region
        if vdsat <= 0.0 {
            return done(Channel::default());
        }
        let vdson = fs_spec::fmin(vdsat, lvds);
        if lvds > vdsat {
            barg = bsarg;
            dbrgdb = dbsrdb;
            body = bodys;
            gdbdv = gdbdvs;
        }
        let _ = dbrgdb;
        let cdson = beta1 * ((von - vbin - eta * vdson * 0.5) * vdson - gammad * body / 1.5);
        let didvds = beta1 * (von - vbin - eta * vdson - gammad * barg);
        let mut gdson = -cdson * dldvds / clfact - beta1 * dgdvds * body / 1.5;
        if lvds < vdsat {
            gdson += didvds;
        }
        let mut gbson = -cdson * dldvbs / clfact
            + beta1 * (dodvbs * vdson + factor * vdson - dgdvbs * body / 1.5 - gdbdv);
        if lvds > vdsat {
            gbson += didvds * dsdvbs;
        }
        let expg = fs_libm::exp(argg * (lvgs - von));
        let cdrain = cdson * expg;
        let gmw = cdrain * argg;
        let mut gm = gmw;
        if lvds > vdsat {
            gm = gmw + didvds * dsdvgs * expg;
        }
        let tmp = gmw * (lvgs - von) / xn;
        return done(Channel {
            cdrain,
            gm,
            gds: gdson * expg - gm * dodvds - tmp * dxndvd,
            gmbs: gbson * expg - gm * dodvbs - tmp * dxndvb,
            ..Channel::default()
        });
    }
    // line900
    if lvds <= vdsat {
        let cdrain = beta1 * ((lvgs - vbin - eta * lvds / 2.0) * lvds - gammad * body / 1.5);
        let a1 = cdrain * (dudvgs / ufact - dldvgs / clfact);
        let gm = a1 + beta1 * lvds;
        let a1 = cdrain * (dudvds / ufact - dldvds / clfact);
        let gds = a1 + beta1 * (lvgs - vbin - eta * lvds - gammad * barg - dgdvds * body / 1.5);
        let a1 = cdrain * (dudvbs / ufact - dldvbs / clfact);
        let gmbs = a1 - beta1 * (gdbdv + dgdvbs * body / 1.5 - factor * lvds);
        done(Channel {
            cdrain,
            gm,
            gds,
            gmbs,
            ..Channel::default()
        })
    } else {
        let cdrain = beta1 * ((lvgs - vbin - eta * vdsat / 2.0) * vdsat - gammad * bodys / 1.5);
        let a1 = cdrain * (dudvgs / ufact - dldvgs / clfact);
        let gm = a1 + beta1 * vdsat + beta1 * (lvgs - vbin - eta * vdsat - gammad * bsarg) * dsdvgs;
        let gds = -cdrain * dldvds / clfact - beta1 * dgdvds * bodys / 1.5;
        let a1 = cdrain * (dudvbs / ufact - dldvbs / clfact);
        let gmbs = a1 - beta1 * (gdbdvs + dgdvbs * bodys / 1.5 - factor * vdsat)
            + beta1 * (lvgs - vbin - eta * vdsat - gammad * bsarg) * dsdvbs;
        done(Channel {
            cdrain,
            gm,
            gds,
            gmbs,
            ..Channel::default()
        })
    }
}

/// The level-dependent channel at mode-frame voltages.
#[inline]
pub fn channel(p: &MosP<f64>, vgs_m: f64, vds_m: f64, vbs_m: f64) -> Channel {
    if p.level == 2.0 {
        channel2(p, vgs_m, vds_m, vbs_m)
    } else {
        channel3(p, vgs_m, vds_m, vbs_m)
    }
}

/// Drain-source voltage limiting (fs_spec::limit::limvds) per lane.
#[inline(always)]
fn limvds<R: Real>(vnew: R, vold: R) -> (R, R::M) {
    let f = |v: f64| R::splat(v);
    let hi = R::sel(
        vnew.gt(vold),
        vnew.fmin(f(3.0) * vold + f(2.0)),
        R::sel(vnew.lt(f(3.5)), vnew.fmax(f(2.0)), vnew),
    );
    let lo = R::sel(vnew.gt(vold), vnew.fmin(f(4.0)), vnew.fmax(f(-0.5)));
    let v = R::sel(vold.ge(f(3.5)), hi, lo);
    let mut lm = R::M::splat(false);
    for i in 0..R::W {
        if v.get(i).to_bits() != vnew.get(i).to_bits() {
            lm = lm.or(R::from_fn(|k| if k == i { 1.0 } else { 0.0 }).gt(R::splat(0.0)));
        }
    }
    (v, lm)
}

pub struct Mos23;

impl Mos23 {
    #[inline(always)]
    fn junction<R: Real>(sat: R, vt: R, gmin: R, v: R) -> (R, R) {
        let e = (v / vt).fmin(R::splat(MAX_EXP_ARG)).exp();
        (sat * (e - R::splat(1.0)) + gmin * v, sat * e / vt + gmin)
    }

    /// The charge and capacitance of one bulk junction; `f` are its f2, f3, f4.
    #[inline(always)]
    fn bulk_charge<R: Real>(p: &MosP<R>, v: R, cz: R, czsw: R, f: [R; 3]) -> (R, R) {
        let zero = R::splat(0.0);
        let own = p.swpot.gt(zero);
        if !own.any() {
            return Self::jct_charge(p, v, cz, czsw, f[0], f[1], f[2]);
        }
        let (q, c) = Self::jct_charge(p, v, cz, R::sel(own, zero, czsw), f[0], f[1], f[2]);
        // the sidewall as a bottom of its own, with PBSW and MJSW
        let side = MosP {
            tbulkpot: R::sel(own, p.swpot, p.tbulkpot),
            tdepcap: p.swknee,
            mj: p.mjsw,
            ..*p
        };
        let cj = R::sel(own, czsw, zero);
        let (sw2, sw3, sw4) = (cj * p.sw2, cj * p.sw3, cj * p.sw4);
        let (qsw, csw) = Self::jct_charge(&side, v, cj, zero, sw2, sw3, sw4);
        (R::sel(own, q + qsw, q), R::sel(own, c + csw, c))
    }

    /// Bulk junction depletion charge and capacitance (as `mos1::jct_charge`).
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn jct_charge<R: Real>(p: &MosP<R>, v: R, cz: R, czsw: R, f2: R, f3: R, f4: R) -> (R, R) {
        let one = R::splat(1.0);
        let below = v.lt(p.tdepcap);
        let arg = one - v / p.tbulkpot;
        let half = R::splat(0.5);
        let none = cz.eq(R::splat(0.0)).and(czsw.eq(R::splat(0.0)));
        // power laws only for lanes below FC with a junction (argument 1 elsewhere)
        let lo = below.and(none.not());
        let a = R::sel(lo, arg, one);
        let pw = |m: R| {
            if !lo.any() {
                return one;
            }
            let sq = m.eq(half);
            let s = if sq.any() { one / a.sqrt() } else { one };
            let g = if sq.not().and(lo).any() {
                (-m * a.log()).exp()
            } else {
                one
            };
            R::sel(lo, R::sel(sq, s, g), one)
        };
        let (sarg, sargsw) = (pw(p.mj), pw(p.mjsw));
        let q_lo = p.tbulkpot
            * (cz * (one - arg * sarg) / (one - p.mj)
                + czsw * (one - arg * sargsw) / (one - p.mjsw));
        let c_lo = cz * sarg + czsw * sargsw;
        let q_hi = f4 + v * (f2 + v * (f3 / R::splat(2.0)));
        let c_hi = f2 + f3 * v;
        let z = R::splat(0.0);
        (
            R::sel(none, z, R::sel(below, q_lo, q_hi)),
            R::sel(none, z, R::sel(below, c_lo, c_hi)),
        )
    }
}

impl Kernel for Mos23 {
    type P<R: Real> = MosP<R>;
    const NN: usize = 4;
    const NS: usize = N_STATES;
    const NI: usize = 20;
    const NC: usize = 12;
    const ND: usize = 3;
    const WHAT: &'static str = "MOSFET level 2/3 stamp not finite";
    // FSSPEC-2 S1: `eval` checks every stamped current on a `lin_check` load
    const LIN_CHECK: bool = true;
    // opt-in (`fs_s1lanes=2`): on the regression decks the rule moved 3 decks (one MOS3 each) to
    // worse gate deviation bands (trajectory changes at tolerance level)
    const S1_LEVEL: u8 = 2;
    const NAC: usize = 16;
    const PROBE_TERMS: &'static [(&'static str, usize)] =
        &[("Id", 0), ("Ig", 1), ("Is", 2), ("Ib", 3)];
    /// SPEC open item 1: warn, results unchanged.
    const FLAG: Option<(usize, &'static str, &'static str)> = Some((
        S_PT,
        "lt:model:MOS2:warn:punch-through",
        "level-2 MOSFET reached the punch-through clamp (xleff < xwb) in strong inversion; \
         LTspice's clamp differs there, results may differ from LTspice",
    ));

    /// Level 3: LTspice's AC conductances are not the derivatives of its (matched) DC current
    /// (probe ac/ac_mos23 M3/M5/M7: 0.2-3 %; ours equal the numeric derivative to 4e-5),
    /// form not identified: declined. Level 2 matches (M2/M6/M9).
    fn ac_lane(p: &MosP<f64>) -> bool {
        p.level == 2.0
    }

    fn pack(a: &MosP<f64>, b: &MosP<f64>) -> MosP<F2> {
        MosP::pack2(a, b)
    }

    fn eval_const(p: &MosP<f64>, out: &mut [f64]) {
        let (gd, gs, gr) = (p.gdrain, p.gsource, p.grds);
        out.copy_from_slice(&[gd, -gd, -gd, gd, gs, -gs, -gs, gs, gr, -gr, -gr, gr]);
    }

    #[allow(clippy::too_many_lines, clippy::needless_range_loop)]
    fn eval<R: Real>(
        p: &MosP<R>,
        ps: [&MosP<f64>; 2],
        cx: &KCx,
        x: &[R],
        st: &mut KState,
        out: &mut KOut<R>,
    ) -> (R::M, R::M) {
        let zero = R::splat(0.0);
        let one = R::splat(1.0);
        let f = |v: f64| R::splat(v);
        let typ = p.typ;
        let gmin = f(cx.gmin) * p.m;
        let raw_vbs = typ * (x[X_B] - x[X_SP]);
        let raw_vgs = typ * (x[X_G] - x[X_SP]);
        let raw_vds = typ * (x[X_DP] - x[X_SP]);
        // FSSPEC-2 S1: the previous load's linearization (state0 on entry), read before the load
        // overwrites it
        let s1old = cx.lin_check.then(|| S1_OLD.map(|k| st.s0::<R>(k)));

        // ---- initialization and limiting (as level 1)
        let off = p.off.gt(zero);
        let (vbs, vgs, vds, limited, check) = match cx.init {
            // small signal (mos2load.c/mos3load.c MODEINITSMSIG): the OP load's voltages
            _ if cx.smsig => (
                st.s0::<R>(S_VBS),
                st.s0::<R>(S_VGS),
                st.s0::<R>(S_VDS),
                R::M::splat(false),
                R::M::splat(false),
            ),
            Init::Jct => {
                let (icd, icg, icb) = (typ * p.ic0, typ * p.ic1, typ * p.ic2);
                let noic = icd.eq(zero).and(icg.eq(zero)).and(icb.eq(zero));
                let vbs = R::sel(off, zero, R::sel(noic, f(-1.0), icb));
                let vgs = R::sel(off, zero, R::sel(noic, typ * p.tvto, icg));
                let vds = R::sel(off, zero, R::sel(noic, zero, icd));
                (vbs, vgs, vds, R::M::splat(false), R::M::splat(false))
            }
            _ => {
                let from_hist = matches!(cx.init, Init::Pred | Init::Tran);
                let (pvbs, pvbd, pvgs, pvds, von) = (
                    st.prev::<R>(from_hist, S_VBS),
                    st.prev::<R>(from_hist, S_VBD),
                    st.prev::<R>(from_hist, S_VGS),
                    st.prev::<R>(from_hist, S_VDS),
                    st.prev::<R>(from_hist, S_VON),
                );
                let (vbs0, vgs0, vds0) = if cx.init == Init::Pred {
                    let xf = f(cx.step.h / cx.step.delta_old[1]);
                    (
                        (one + xf) * st.h::<R>(0, S_VBS) - xf * st.h::<R>(1, S_VBS),
                        (one + xf) * st.h::<R>(0, S_VGS) - xf * st.h::<R>(1, S_VGS),
                        (one + xf) * st.h::<R>(0, S_VDS) - xf * st.h::<R>(1, S_VDS),
                    )
                } else {
                    (raw_vbs, raw_vgs, raw_vds)
                };
                let vbd0 = vbs0 - vds0;
                let vgd0 = vgs0 - vds0;
                let vgdo = pvgs - pvds;
                // forward (pvds >= 0)
                let (vgs_f, l1f) = fetlim(vgs0, pvgs, von);
                let vds_f1 = vgs_f - vgd0;
                let (vds_f, l2f) = limvds(vds_f1, pvds);
                // reverse
                let (vgd_r, l1r) = fetlim(vgd0, vgdo, von);
                let vds_r1 = vgs0 - vgd_r;
                let (nvds, l2r) = limvds(-vds_r1, -pvds);
                let vds_r = -nvds;
                let vgs_r = vgd_r + vds_r;
                let fwd = pvds.ge(zero);
                let vgs1 = R::sel(fwd, vgs_f, vgs_r);
                let vds1 = R::sel(fwd, vds_f, vds_r);
                let lim = R::sel(fwd, mask_f(l1f.or(l2f)), mask_f(l1r.or(l2r))).gt(zero);
                let (vbs_l, c1) = pnjlim(vbs0, pvbs, p.vtj, p.source_vcrit);
                let (vbd_l, c2) = pnjlim(vbd0, pvbd, p.vtj, p.drain_vcrit);
                let pos = vds1.ge(zero);
                let vbs1 = R::sel(pos, vbs_l, vbd_l + vds1);
                let chk = R::sel(pos, mask_f(c1), mask_f(c2)).gt(zero);
                if cx.init == Init::Fix {
                    (
                        R::sel(off, zero, vbs1),
                        R::sel(off, zero, vgs1),
                        R::sel(off, zero, vds1),
                        lim,
                        chk,
                    )
                } else {
                    (vbs1, vgs1, vds1, lim, chk)
                }
            }
        };
        let vbd = vbs - vds;

        // ---- bulk junctions and channel
        let (mut cbs, mut gbs) = Self::junction(p.source_sat, p.vtj, gmin, vbs);
        let (mut cbd, mut gbd) = Self::junction(p.drain_sat, p.vtj, gmin, vbd);
        let fwd = vds.ge(zero);
        let mode = R::sel(fwd, one, f(-1.0));
        let vgd = vgs - vds;
        // per-lane scalar channel (no allocation: at most two lanes)
        let mut ch = [Channel::default(); 2];
        for (i, c) in ch.iter_mut().enumerate().take(R::W) {
            let pl = ps[i];
            let (vg, vd, vb) = if vds.get(i) >= 0.0 {
                (vgs.get(i), vds.get(i), vbs.get(i))
            } else {
                (vgd.get(i), -vds.get(i), vbd.get(i))
            };
            *c = channel(pl, vg, vd, vb);
        }
        let chr = |sel: fn(&Channel) -> f64| R::from_fn(|i| sel(&ch[i]));
        let cdrain = chr(|c| c.cdrain);
        let gm = chr(|c| c.gm);
        let gds = chr(|c| c.gds);
        let gmbs = chr(|c| c.gmbs);
        let von = chr(|c| c.von);
        let vdsat = chr(|c| c.vdsat);
        st.set(S_PT, chr(|c| if c.pt { 1.0 } else { 0.0 }));
        let mut cd = mode * cdrain - cbd;

        // ---- bulk junction depletion charges
        let mut qa = [[zero; 4]; 4];
        let mut qrhs = [zero; 4];
        let mut qn = zero;
        if cx.phase != Phase::DcOp || cx.smsig {
            let (qbd, capbd) = Self::bulk_charge(p, vbd, p.cbd, p.cbdsw, [p.f2d, p.f3d, p.f4d]);
            let (qbs, capbs) = Self::bulk_charge(p, vbs, p.cbs, p.cbssw, [p.f2s, p.f3s, p.f4s]);
            st.set(S_QBD, qbd);
            st.set(S_QBS, qbs);
            if cx.phase == Phase::Tran {
                let ag0 = f(cx.step.ag[0]);
                let iqbd = integrate(
                    cx.step,
                    qbd,
                    [
                        st.h::<R>(0, S_QBD),
                        st.h::<R>(1, S_QBD),
                        st.h::<R>(2, S_QBD),
                    ],
                    st.h::<R>(0, S_IQBD),
                );
                st.set(S_IQBD, iqbd);
                gbd = gbd + ag0 * capbd;
                cbd = cbd + iqbd;
                cd = cd - iqbd;
                let iqbs = integrate(
                    cx.step,
                    qbs,
                    [
                        st.h::<R>(0, S_QBS),
                        st.h::<R>(1, S_QBS),
                        st.h::<R>(2, S_QBS),
                    ],
                    st.h::<R>(0, S_IQBS),
                );
                st.set(S_IQBS, iqbs);
                gbs = gbs + ag0 * capbs;
                cbs = cbs + iqbs;
                qn = charge_noise(cx.step, qbd, capbd) + charge_noise(cx.step, qbs, capbs);
            } else {
                st.set(S_IQBD, zero);
                st.set(S_IQBS, zero);
            }

            // ---- intrinsic gate charges (LTspice's charge model, as level 1 with TOX)
            // per-lane scalar intrinsic model, packed once
            let mut cl2 = [[[0.0f64; 4]; 4]; 2];
            let mut ql2 = [[0.0f64; 4]; 2];
            for i in 0..R::W {
                let fw = vds.get(i) >= 0.0;
                let ic = if fw {
                    intrinsic(ps[i].qphi, vgs.get(i), vds.get(i), vbs.get(i))
                } else {
                    intrinsic(ps[i].qphi, vgd.get(i), -vds.get(i), vbd.get(i))
                };
                let (xd, xs) = if fw { (DP, SP) } else { (SP, DP) };
                let co = ps[i].qcox;
                let cl = &mut cl2[i];
                for (row, k) in [(G, 0), (B, 1), (xd, 2)] {
                    let dk = ic.d[k];
                    cl[row][G] = co * dk[0];
                    cl[row][xd] = co * dk[1];
                    // AC: LTspice's bulk-column convention for vbs > 0 (mos1)
                    cl[row][B] = co * if cx.smsig { ic.d_vbs_ac[k] } else { dk[2] };
                    cl[row][xs] = -(cl[row][G] + cl[row][xd] + cl[row][B]);
                }
                for col in 0..4 {
                    cl[xs][col] = -(cl[G][col] + cl[B][col] + cl[xd][col]);
                }
                let qg = co * ic.q[0];
                let qb = co * ic.q[1];
                let qmd = co * ic.q[2];
                let qms = -(qg + qb + qmd);
                let (qdp, qsp) = if fw { (qmd, qms) } else { (qms, qmd) };
                ql2[i] = [qdp, qg, qsp, qb];
            }
            let mut c = [[zero; 4]; 4];
            let mut qn = [zero; 4]; // charges at d', g, s', b
            for r in 0..4 {
                qn[r] = R::from_fn(|i| ql2[i][r]);
                for col in 0..4 {
                    c[r][col] = R::from_fn(|i| cl2[i][r][col]);
                }
            }
            if cx.smsig {
                // capacitances dQ/dx at the ITER matrix cells: intrinsic + bulk junctions
                let mut cm = c;
                cm[DP][DP] = cm[DP][DP] + capbd;
                cm[B][B] = cm[B][B] + capbd + capbs;
                cm[B][DP] = cm[B][DP] - capbd;
                cm[DP][B] = cm[DP][B] - capbd;
                cm[SP][SP] = cm[SP][SP] + capbs;
                cm[B][SP] = cm[B][SP] - capbs;
                cm[SP][B] = cm[SP][B] - capbs;
                for r in 0..4 {
                    for col in 0..4 {
                        out.ac[r * 4 + col] = cm[r][col];
                    }
                }
            }
            st.set(S_QD, qn[DP]);
            st.set(S_QG, qn[G]);
            st.set(S_QS, qn[SP]);
            st.set(S_QB, qn[B]);
            if cx.phase == Phase::Tran {
                let ag0 = f(cx.step.ag[0]);
                let gear = cx.step.method == fs_ir::Method::Gear;
                for (sq, si) in [(S_QG, S_IQG), (S_QD, S_IQD), (S_QS, S_IQS)] {
                    let q1 = st.h::<R>(0, sq);
                    let full = integrate(
                        cx.step,
                        st.s0::<R>(sq),
                        [st.h::<R>(0, sq), st.h::<R>(1, sq), st.h::<R>(2, sq)],
                        st.h::<R>(0, si),
                    );
                    // flat-charge rule (mos1 SPEC deviation 7)
                    let flat = ag0 * (st.s0::<R>(sq) - q1);
                    let v = if gear {
                        full
                    } else {
                        R::sel(q1.eq(st.h::<R>(1, sq)), flat, full)
                    };
                    st.set(si, v);
                }
                st.set(
                    S_IQB,
                    -(st.s0::<R>(S_IQG) + st.s0::<R>(S_IQD) + st.s0::<R>(S_IQS)),
                );
                let i = [
                    st.s0::<R>(S_IQD),
                    st.s0::<R>(S_IQG),
                    st.s0::<R>(S_IQS),
                    st.s0::<R>(S_IQB),
                ];
                let vn = [vds, vgs, zero, vbs];
                for r in 0..4 {
                    let mut lin = zero;
                    for col in 0..4 {
                        qa[r][col] = ag0 * c[r][col];
                        lin = lin + qa[r][col] * vn[col];
                    }
                    qrhs[r] = -typ * (i[r] - lin);
                }
            } else {
                st.set(S_IQG, zero);
                st.set(S_IQB, zero);
                st.set(S_IQD, zero);
                st.set(S_IQS, zero);
            }
        }

        // ---- convergence test (CONVFAIL, FLOAT only; FSSPEC-1 fix as
        // MOS1): the linearization residual of the drain and bulk currents,
        // mos1conv.c's cdhat/cbhat from the previous load (state0 on entry, its mode) at this
        // load's limited voltages against this load's own currents. It was `|hat - c_prev|`,
        // i.e. `|g*dv|` over the previous Newton update (one update late).
        let convfail = if cx.init == Init::Float {
            let s0 = |k: usize| st.s0::<R>(k);
            let delvbs = vbs - s0(S_VBS);
            let delvbd = vbd - s0(S_VBD);
            let delvgs = vgs - s0(S_VGS);
            let delvds = vds - s0(S_VDS);
            let delvgd = vgd - (s0(S_VGS) - s0(S_VDS));
            let cdhat_f = s0(S_CD) - s0(S_GBD) * delvbd
                + s0(S_GMBS) * delvbs
                + s0(S_GM) * delvgs
                + s0(S_GDS) * delvds;
            let cdhat_r = s0(S_CD) - (s0(S_GBD) - s0(S_GMBS)) * delvbd - s0(S_GM) * delvgd
                + s0(S_GDS) * delvds;
            let cdhat = R::sel(s0(S_MODE).ge(zero), cdhat_f, cdhat_r);
            let cbhat = s0(S_CBS) + s0(S_CBD) + s0(S_GBD) * delvbd + s0(S_GBS) * delvbs;
            let rt = f(cx.reltol);
            let at = f(cx.abstol);
            // qn: rounding of the junction charge currents
            let tol = rt * cdhat.abs().fmax(cd.abs()) + at + qn;
            let fail1 = (cdhat - cd).abs().lt(tol).not();
            let cb = cbs + cbd;
            let tol2 = rt * cbhat.abs().fmax(cb.abs()) + at + qn;
            fail1.or((cbhat - cb).abs().gt(tol2))
        } else {
            R::M::splat(false)
        };

        // ---- save the load
        // ---- FSSPEC-2 S1: on the load at x1, every stamped current against the
        // previous load's linearization: the channel current (in the previous load's mode frame;
        // a mode change fails), each bulk junction current (+ its integrated depletion charge:
        // gbs / gbd include ag0 * C), and the four intrinsic node charge currents
        // ag0 * (q(x1) - q0 - dQ/dv(x0) dv) (dQ/dv recomputed at the stored voltages; the charge
        // currents are affine in q within the step). Each within reltol * max(|f1|, |f0|) +
        // abstol. Limited lanes report NONCON (fail anyway); outside transient FLOAT: fail.
        if let Some(o) = s1old {
            out.lin_fail = if cx.phase == Phase::Tran && cx.init == Init::Float {
                let rt = f(cx.reltol);
                let at = f(cx.abstol);
                let bad = |now: R, prev: R, pred: R| {
                    (now - pred).abs().gt(rt * now.abs().fmax(prev.abs()) + at)
                };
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
                ] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12].map(|k| o[k]);
                let (dvbs, dvbd, dvgs, dvds) = (vbs - vbs0, vbd - vbd0, vgs - vgs0, vds - vds0);
                let dvgd = dvgs - dvds;
                let ch0 = cd0 + cbd0;
                let lin_f = ch0 + gm0 * dvgs + gds0 * dvds + gmbs0 * dvbs;
                let lin_r = ch0 - gm0 * dvgd + gds0 * dvds - gmbs0 * dvbd;
                let lin = R::sel(mode0.ge(zero), lin_f, lin_r);
                let mut fail = mode
                    .eq(mode0)
                    .not()
                    .or(bad(mode * cdrain, ch0, lin))
                    .or(bad(cbs, cbs0, cbs0 + gbs0 * dvbs))
                    .or(bad(cbd, cbd0, cbd0 + gbd0 * dvbd))
                    .or(limited)
                    .or(check);
                // intrinsic charges, per lane (scalar charge model)
                let ag0 = cx.step.ag[0];
                let (rt1, at1) = (cx.reltol, cx.abstol);
                let qbad = R::from_fn(|i| {
                    let g = |k: usize| o[k].get(i);
                    let (q0, c0) = charges_at(ps[i], g(2), g(3), g(0), g(1));
                    let dv = [vds.get(i) - g(3), vgs.get(i) - g(2), 0.0, vbs.get(i) - g(0)];
                    let mut any = false;
                    for (r, (sq, si)) in
                        [(S_QD, S_IQD), (S_QG, S_IQG), (S_QS, S_IQS), (S_QB, S_IQB)]
                            .into_iter()
                            .enumerate()
                    {
                        let mut lin = 0.0;
                        for col in 0..4 {
                            lin += c0[r][col] * dv[col];
                        }
                        let q1 = st.s0::<R>(sq).get(i);
                        let i1 = st.s0::<R>(si).get(i);
                        let i0 = o[13 + r].get(i);
                        let res = ag0 * (q1 - q0[r] - lin);
                        any |= !(res.abs() <= rt1 * fs_spec::fmax(i1.abs(), i0.abs()) + at1);
                    }
                    if any { 1.0 } else { 0.0 }
                });
                fail = fail.or(qbad.gt(zero));
                fail
            } else {
                R::M::splat(true)
            };
        }

        st.set(S_VBS, vbs);
        st.set(S_VBD, vbd);
        st.set(S_VGS, vgs);
        st.set(S_VDS, vds);
        st.set(S_VON, von);
        st.set(S_MODE, mode);
        st.set(S_CD, cd);
        st.set(S_CBS, cbs);
        st.set(S_CBD, cbd);
        st.set(S_GM, gm);
        st.set(S_GDS, gds);
        st.set(S_GMBS, gmbs);
        st.set(S_GBD, gbd);
        st.set(S_GBS, gbs);
        // LTspice reports Id with its M*gmin drain-source conductance (probe m3_dc cutoff rows)
        let id = typ * (cd + (gmin + p.grds) * vds + st.s0::<R>(S_IQD));
        let ig = typ * st.s0::<R>(S_IQG);
        let ib = typ * (cbs + cbd + st.s0::<R>(S_IQB));
        st.set(S_ID, id);
        st.set(S_IG, ig);
        st.set(S_IB, ib);
        st.set(S_IS, zero - (id + ig + ib));

        // ---- stamp (as level 1, incl. LTspice's M*gmin across d'-s')
        let ceqbs = typ * (cbs - gbs * vbs);
        let ceqbd = typ * (cbd - gbd * vbd);
        let xnrm = R::sel(fwd, one, zero);
        let xrev = R::sel(fwd, zero, one);
        let cdreq_f = typ * (cdrain - gds * vds - gm * vgs - gmbs * vbs);
        let cdreq_r = -typ * (cdrain - gds * (-vds) - gm * vgd - gmbs * vbd);
        let cdreq = R::sel(fwd, cdreq_f, cdreq_r);
        // LTspice's AC matrix has no drain-source gmin (as level 1: mos1, probe
        // ac/ac_mos23 M4/M9 in cutoff)
        let gx = if cx.smsig { zero } else { gmin };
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
        for r in 0..4 {
            for col in 0..4 {
                a[r][col] = a[r][col] + qa[r][col];
            }
            rhs[r] = rhs[r] + qrhs[r];
        }
        for r in 0..4 {
            for col in 0..4 {
                out.cells[r * 4 + col] = a[r][col];
            }
            out.cells[16 + r] = rhs[r];
        }
        let vgst = R::sel(fwd, vgs, vgd) - von;
        let vdsm = vds * mode;
        out.cross[0] = vgst;
        out.cross[1] = vdsm - vdsat;
        out.cross[2] = vds;
        let nc = limited.or(check);
        let nc = if cx.init == Init::Fix {
            nc.and(off.not())
        } else {
            nc
        };
        (nc, convfail)
    }
}

/// FSSPEC-2 S1: the states the rule reads from the previous load (order used by `eval`).
const S1_OLD: [usize; 17] = [
    S_VBS, S_VBD, S_VGS, S_VDS, S_MODE, S_CD, S_CBS, S_CBD, S_GM, S_GDS, S_GMBS, S_GBD, S_GBS,
    S_IQD, S_IQG, S_IQS, S_IQB,
];

/// FSSPEC-2 S1: the intrinsic node charges `q[DP, G, SP, B]` and `dQ/dv` over (d', g, s', b) at
/// a load's voltages, as `eval` computes them (not small-signal).
#[allow(clippy::needless_range_loop)]
fn charges_at(p: &MosP<f64>, vgs: f64, vds: f64, vbs: f64, vbd: f64) -> ([f64; 4], [[f64; 4]; 4]) {
    let fw = vds >= 0.0;
    let ic = if fw {
        intrinsic(p.qphi, vgs, vds, vbs)
    } else {
        intrinsic(p.qphi, vgs - vds, -vds, vbd)
    };
    let (xd, xs) = if fw { (DP, SP) } else { (SP, DP) };
    let co = p.qcox;
    let mut cl = [[0.0f64; 4]; 4];
    for (row, k) in [(G, 0), (B, 1), (xd, 2)] {
        let dk = ic.d[k];
        cl[row][G] = co * dk[0];
        cl[row][xd] = co * dk[1];
        cl[row][B] = co * dk[2];
        cl[row][xs] = -(cl[row][G] + cl[row][xd] + cl[row][B]);
    }
    for col in 0..4 {
        cl[xs][col] = -(cl[G][col] + cl[B][col] + cl[xd][col]);
    }
    let qg = co * ic.q[0];
    let qb = co * ic.q[1];
    let qmd = co * ic.q[2];
    let qms = -(qg + qb + qmd);
    let (qdp, qsp) = if fw { (qmd, qms) } else { (qms, qmd) };
    ([qdp, qg, qsp, qb], cl)
}

#[inline(always)]
fn mask_f<R: Real>(m: R::M) -> R {
    R::sel(m, R::splat(1.0), R::splat(0.0))
}

/// The kind for both levels (the level is a per-instance parameter of the kernel).
pub struct Mos23Kind(pub InstKind);

/// Level 2 kind (registry entry).
pub static MOS2: Mos23Kind = Mos23Kind(InstKind::Mos2);
/// Level 3 kind (registry entry).
pub static MOS3: Mos23Kind = Mos23Kind(InstKind::Mos3);

impl DeviceKind for Mos23Kind {
    fn key(&self) -> &'static str {
        if self.0 == InstKind::Mos2 {
            "lt:model:MOS2"
        } else {
            "lt:model:MOS3"
        }
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == self.0
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let run = *cx.run();
        let level = if self.0 == InstKind::Mos2 { 2 } else { 3 };
        let mut lanes = Vec::with_capacity(insts.len());
        let mut ps = Vec::with_capacity(insts.len());
        for &i in insts {
            let p = resolve(cx.circuit(), i, level, run.temp, run.tnom)?;
            let terms = cx.circuit().instances[i as usize].terminals.clone();
            let [d, gn, s, b] = [terms[0], terms[1], terms[2], terms[3]];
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
            let mut const_cells = vec![DISCARD; 12];
            if p.gdrain != 0.0 {
                const_cells[0] = cx.matrix(i, d, d, Class::Const);
                const_cells[1] = cx.matrix(i, d, dp, Class::Const);
                const_cells[2] = cx.matrix(i, dp, d, Class::Const);
                const_cells[3] = cx.matrix(i, dp, dp, Class::Const);
            }
            if p.gsource != 0.0 {
                const_cells[4] = cx.matrix(i, s, s, Class::Const);
                const_cells[5] = cx.matrix(i, s, sp, Class::Const);
                const_cells[6] = cx.matrix(i, sp, s, Class::Const);
                const_cells[7] = cx.matrix(i, sp, sp, Class::Const);
            }
            if p.grds != 0.0 {
                const_cells[8] = cx.matrix(i, dp, dp, Class::Const);
                const_cells[9] = cx.matrix(i, dp, sp, Class::Const);
                const_cells[10] = cx.matrix(i, sp, dp, Class::Const);
                const_cells[11] = cx.matrix(i, sp, sp, Class::Const);
            }
            let u = [dp, gn, sp, b];
            let mut iter_cells = Vec::with_capacity(20);
            for r in 0..4 {
                for c in 0..4 {
                    iter_cells.push(cx.matrix(i, u[r], u[c], Class::Iter));
                }
            }
            for &ur in &u {
                iter_cells.push(cx.rhs(i, ur, Class::Iter));
            }
            // overlap capacitances: linear, aggregated by the core
            let cgso = p_overlap(cx.circuit(), i, "cgso") * p.m * p.weff;
            let cgdo = p_overlap(cx.circuit(), i, "cgdo") * p.m * p.weff;
            let cgbo = p_overlap(cx.circuit(), i, "cgbo") * p.m * p.leff;
            for (a, bb, c) in [(gn, sp, cgso), (gn, dp, cgdo), (gn, b, cgbo)] {
                if c != 0.0 {
                    cx.capacitance(i, a, bb, c, true);
                }
            }
            let st = cx.states(i, N_STATES as u32);
            if p.cbd != 0.0 || p.cbdsw != 0.0 || p.cbs != 0.0 || p.cbssw != 0.0 {
                cx.charge(i, st + S_QBD as u32, st + S_IQBD as u32);
                cx.charge(i, st + S_QBS as u32, st + S_IQBS as u32);
            }
            cx.charge(i, st + S_QG as u32, st + S_IQG as u32);
            cx.charge(i, st + S_QB as u32, st + S_IQB as u32);
            cx.charge(i, st + S_QD as u32, st + S_IQD as u32);
            cx.own_charge(i, st + S_QS as u32);
            let dec = vec![cx.crossing(i), cx.crossing(i), cx.crossing(i)];
            lanes.push(LaneInfo {
                inst: i,
                nodes: u.to_vec(),
                st,
                iter_cells,
                const_cells,
                dec,
                probes: crate::mosprobe::NAMES
                    .into_iter()
                    .zip([S_ID, S_IG, S_IB, S_IS])
                    .collect(),
                ac_cells: Vec::new(),
                ac_stamp: Vec::new(),
                probe_caps: (0..4)
                    .map(|k| {
                        let mut v = Vec::new();
                        let ovl = [cgso != 0.0, cgdo != 0.0, cgbo != 0.0];
                        crate::mosprobe::overlap_caps(ovl, k, &mut |j, sg| v.push((j, sg)));
                        v
                    })
                    .collect(),
                ac_rows: crate::mosprobe::ac_forms([d, gn, s, b])
                    .iter()
                    .enumerate()
                    .map(|(k, f)| {
                        (*f == crate::api::AcProbe::Row).then_some(crate::mosprobe::ROW[k])
                    })
                    .collect(),
            });
            ps.push(p);
        }
        if lanes.is_empty() {
            return Ok(None);
        }
        debug_assert_eq!(lanes.len(), insts.len(), "one lane per instance");
        Ok(Some(Box::new(
            LaneGroup::<Mos23>::new(lanes, ps, run).group_insts(cx.group_insts()),
        )))
    }
}

fn p_overlap(ir: &fs_ir::Circuit, i: InstId, k: &str) -> f64 {
    let inst = &ir.instances[i as usize];
    params::num(params::model_params(ir, inst), k).unwrap_or(0.0)
}
