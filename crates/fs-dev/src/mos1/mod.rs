//! MOSFET level 1 (Shichman-Hodges) with LTspice's behaviour (spec and deviations
//! next to this file).
//!
//! The DC equations, temperature preprocessing, bulk junctions, limiting and convergence test are
//! transcribed from Berkeley SPICE3 / ngspice (`mos1load.c`, `mos1temp.c`, `mos1set.c`,
//! `mos1conv.c`; authors T. L. Quarles 1985 and the ngspice team), changed where LTspice probes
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
//! Structure: terminals d g s b; internal d', s' when Rd/Rs (or RSH·NRD/NRS) are non-zero
//! (CONST stamps); the channel, the bulk junctions (with their depletion charges) and LTspice's
//! drain-source `gmin` are one dense 4x4 ITER stamp over (d', g, s', b) plus 4 RHS cells; the
//! overlap capacitances CGSO·W, CGDO·W, CGBO·L are linear capacitances owned by the core. With
//! TOX, LTspice's intrinsic gate charges ([`intrinsic`], a BSIM1-type charge-sheet model found
//! by probing) are integrated charges in the same dense stamp.
//! Everything is computed in the "type frame" (voltages multiplied by +1 for nmos, -1 for pmos).

use fs_ir::{InstId, InstKind, Value};

use crate::api::{Decline, DeviceKind, Group, PlanCx};
use crate::diode::{BOLTZ, CHARGE, CTOK, REFTEMP};
use crate::params;

mod kernel;
#[cfg(test)]
mod tests;

/// k/q (SPICE3 CONSTKoverQ from the CODATA 1998 constants used by the diode, probe d_dc).
const KOQ: f64 = BOLTZ / CHARGE;
/// SPICE3 MAX_EXP_ARG.
const MAX_EXP_ARG: f64 = 709.0;
/// Permittivities (SPICE3 values).
const EPS_OX: f64 = 3.9 * 8.854214871e-12;
const EPS_SI: f64 = 11.70 * 8.854214871e-12;

/// Model parameters LTspice's level 1 accepts and FSSPEC-1 implements (plus noise and
/// metadata keys that do not change a transient: kf, af).
const KNOWN: &[&str] = &[
    "level", "vto", "vt0", "kp", "gamma", "phi", "lambda", "rd", "rs", "cbd", "cbs", "is", "pb",
    "cgso", "cgdo", "cgbo", "rsh", "cj", "mj", "cjsw", "mjsw", "js", "tox", "ld", "uo", "u0", "kf",
    "af", "fc", "nsub", "tpg", "nss", "tnom", "rds", "l", "w", "n", "rg", "rb",
];
const INST_KNOWN: &[&str] = &[
    "l", "w", "ad", "as", "pd", "ps", "nrd", "nrs", "off", "ic", "area",
];
/// Level 17 (vertical power MOSFET of SIMetrix model files): level 1 without
/// geometry, every value absolute.
const KNOWN17: &[&str] = &[
    "level", "vto", "vt0", "kp", "gamma", "phi", "lambda", "rd", "rs", "cbd", "cbs", "is", "pb",
    "cgso", "cgbo", "cj", "mj", "cjsw", "mjsw", "fc", "tnom", "kf", "af", "cgdmax", "cgdmin",
    "xg1cgd", "xg2cgd", "vtcgd", "tc1rd", "tc2rd", "rg",
];
const INST_KNOWN17: &[&str] = &["off", "ic"];

/// SPICE3 default channel length and width (`defl`/`defw` = 100 um).
pub const DEF_L: f64 = 100e-6;
pub const DEF_W: f64 = 100e-6;

/// Resolved per-instance constants (the scalar spec function's parameters), type frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Mos1Params {
    /// +1 nmos, -1 pmos.
    pub typ: f64,
    /// `N*kT/q` of the two bulk junctions.
    pub vt: f64,
    pub tvbi: f64,
    pub tphi: f64,
    pub tvto: f64,
    pub gamma: f64,
    pub lambda: f64,
    /// KP(T)·m·W/Leff.
    pub beta: f64,
    /// Cox·W·Leff·m (intrinsic gate capacitance scale; 0 without TOX).
    pub oxide_cap: f64,
    /// Noise: `[Cox·W·Leff·m with TOX default 1e-7, KF, AF, T (Celsius)]`.
    pub noise: [f64; 4],
    pub cgso: f64,
    pub cgdo: f64,
    pub cgbo: f64,
    pub drain_sat: f64,
    pub source_sat: f64,
    pub drain_vcrit: f64,
    pub source_vcrit: f64,
    pub gdrain: f64,
    pub gsource: f64,
    /// `M/RDS`: the drain-source shunt conductance between the internal d' and s' (0: none).
    pub grds: f64,
    pub cbd: f64,
    pub cbdsw: f64,
    pub cbs: f64,
    pub cbssw: f64,
    pub mj: f64,
    pub mjsw: f64,
    pub tbulkpot: f64,
    pub tdepcap: f64,
    pub f2d: f64,
    pub f3d: f64,
    pub f4d: f64,
    pub f2s: f64,
    pub f3s: f64,
    pub f4s: f64,
    pub off: bool,
    /// Instance multiplier: LTspice scales the junction and drain-source gmin by it (m1_jct).
    pub m: f64,
    /// Instance `ic=vds,vgs,vbs` (real frame).
    pub ic: [f64; 3],
    /// Level 17: the gate-drain charge law.
    pub gd: Option<GateDrain>,
}

/// Gate-drain capacitance of level 17 over `v` = Vgd (type frame), `u = v - vt`:
/// `C = cmin*(1/2 - atan(x1*u)/pi) + cmax*(1/2 + atan(x2*u)/pi)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GateDrain {
    pub cmax: f64,
    pub cmin: f64,
    pub x1: f64,
    pub x2: f64,
    pub vt: f64,
}

impl GateDrain {
    /// (charge, capacitance); the charge is the integral of C from `vt`.
    pub fn charge(&self, v: f64) -> (f64, f64) {
        let u = v - self.vt;
        // atan(x*u)/pi and its integral from 0 to u
        let at = |x: f64| {
            let y = x * u;
            let a = fs_libm::atan(y);
            let i = if x == 0.0 {
                0.0
            } else {
                u * a - 0.5 * fs_libm::log1p(y * y) / x
            };
            (
                a * std::f64::consts::FRAC_1_PI,
                i * std::f64::consts::FRAC_1_PI,
            )
        };
        let ((a1, i1), (a2, i2)) = (at(self.x1), at(self.x2));
        (
            self.cmin * (0.5 * u - i1) + self.cmax * (0.5 * u + i2),
            self.cmin * (0.5 - a1) + self.cmax * (0.5 + a2),
        )
    }
}

fn decline_value(i: InstId, what: &str) -> Decline {
    Decline::new(
        format!("lt:model:MOS1:value:{what}"),
        Some(i),
        format!("MOSFET level 1: invalid {what}"),
    )
}

/// Resolve model + instance parameters at the circuit temperature `temp_c` (°C).
pub fn resolve(
    ir: &fs_ir::Circuit,
    i: InstId,
    temp_c: f64,
    tnom_c: f64,
) -> Result<Mos1Params, Decline> {
    let inst = &ir.instances[i as usize];
    let model = inst
        .model
        .map(|m| &ir.models[m as usize])
        .ok_or_else(|| Decline::new("lt:model:MOS1:nomodel", Some(i), "MOSFET without model"))?;
    let mp = &model.params;
    // the front end sends LEVEL=7 here only for an old card of level 17
    let l17 = matches!(params::num(mp, "level"), Some(7.0 | 17.0));
    let (level, known, inst_known) = if l17 {
        (17, KNOWN17, INST_KNOWN17)
    } else {
        (1, KNOWN, INST_KNOWN)
    };
    for p in mp {
        let k = p.key.as_str();
        if !known.contains(&k) {
            return Err(Decline::new(
                format!("lt:model:MOS{level}:param:{k}"),
                Some(i),
                format!("MOSFET level {level} model parameter `{k}`"),
            ));
        }
        if !matches!(p.value, Value::Num(_)) {
            return Err(Decline::new(
                format!("lt:model:MOS{level}:param:{k}:nonnumeric"),
                Some(i),
                format!("MOSFET level {level} model parameter `{k}` is not a number"),
            ));
        }
    }
    params::check_known(inst, i, inst_known, &format!("lt:inst:MOS{level}"))?;
    if inst.terminals.len() != 4 {
        return Err(Decline::new(
            "lt:inst:MOS1:nodes",
            Some(i),
            "MOSFET level 1 needs 4 nodes",
        ));
    }
    let typ = match model.type_name.as_str() {
        "nmos" => 1.0,
        "pmos" => -1.0,
        t => {
            return Err(Decline::new(
                format!("lt:model:MOS1:type:{t}"),
                Some(i),
                "MOSFET level 1 model type",
            ));
        }
    };
    let given = |k: &str| params::num(mp, k);
    let g = |keys: &[&str], d: f64| keys.iter().find_map(|k| params::num(mp, k)).unwrap_or(d);
    let inum = |k: &str| params::num(&inst.params, k);
    let m = inst.m;
    if !(m > 0.0 && m.is_finite()) {
        return Err(decline_value(i, "m"));
    }

    // ---- model defaults and preprocessing (mos1set.c, mos1temp.c)
    let tnom = g(&["tnom"], tnom_c) + CTOK;
    let ld = g(&["ld"], 0.0);
    let is = g(&["is"], 1e-14);
    let js = g(&["js"], 0.0);
    let mut kp = given("kp");
    let mut vto = given("vto").or_else(|| given("vt0"));
    let pb = g(&["pb"], 0.8);
    let mj = g(&["mj"], 0.5);
    let mjsw = g(&["mjsw"], 0.5);
    let fc = g(&["fc"], 0.5);
    let mut phi = g(&["phi"], 0.6);
    let lambda = g(&["lambda"], 0.0);
    let mut gamma = given("gamma");
    let tox = given("tox");
    let uo = g(&["uo", "u0"], 600.0);

    let fact1 = tnom / REFTEMP;
    let vtnom = tnom * KOQ;
    let kt1 = BOLTZ * tnom;
    let egfet1 = 1.16 - (7.02e-4 * tnom * tnom) / (tnom + 1108.0);
    let arg1 = -egfet1 / (kt1 + kt1) + 1.1150877 / (BOLTZ * (REFTEMP + REFTEMP));
    let pbfact1 = -2.0 * vtnom * (1.5 * fs_libm::log(fact1) + CHARGE * arg1);

    let oxide_cap_factor = match tox {
        Some(t) if t != 0.0 => {
            let cf = EPS_OX / t;
            if kp.is_none() {
                kp = Some(uo * cf * 1e-4);
            }
            if let Some(nsub) = given("nsub") {
                if nsub * 1e6 > 1.45e16 {
                    if given("phi").is_none() {
                        phi = 2.0 * vtnom * fs_libm::log(nsub * 1e6 / 1.45e16);
                        phi = fs_spec::fmax(0.1, phi);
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
                        gamma = Some(fs_libm::sqrt(2.0 * EPS_SI * CHARGE * nsub * 1e6) / cf);
                    }
                    if vto.is_none() {
                        let nss = g(&["nss"], 0.0);
                        let vfb = wkfngs - nss * 1e4 * CHARGE / cf;
                        let gm = gamma.unwrap_or(0.0);
                        vto = Some(vfb + typ * (gm * fs_libm::sqrt(phi) + phi));
                    }
                } else {
                    return Err(decline_value(i, "nsub"));
                }
            }
            cf
        }
        _ => 0.0,
    };
    let kp = kp.unwrap_or(2e-5);
    let vto = vto.unwrap_or(0.0);
    let gamma = gamma.unwrap_or(0.0);
    if !(phi > 0.0) {
        return Err(decline_value(i, "phi"));
    }

    // ---- instance (mos1temp.c)
    let t = inst.temp.unwrap_or(temp_c) + CTOK;
    // model-card L/W are the instance defaults, instance values override (LTspice 17.2.4 probe
    // devprobe/rs2_mos_l)
    // (level 17: absolute values, all sizes 1)
    let (def_l, def_w, size) = if l17 {
        (1.0, 1.0, 1.0)
    } else {
        (DEF_L, DEF_W, 0.0)
    };
    let l = inum("l").or(given("l")).unwrap_or(def_l);
    let w = inum("w").or(given("w")).unwrap_or(def_w);
    let ad = inum("ad").unwrap_or(size);
    let as_ = inum("as").unwrap_or(size);
    let pd = inum("pd").unwrap_or(size);
    let ps = inum("ps").unwrap_or(size);
    // LTspice: NRD/NRS default 0, so RSH alone adds no series resistance (SPICE3: 1;
    // deviation 8, probe)
    let nrd = inum("nrd").unwrap_or(0.0);
    let nrs = inum("nrs").unwrap_or(0.0);
    let leff = l - 2.0 * ld;
    if !(leff > 0.0 && w > 0.0) {
        return Err(decline_value(i, "length"));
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
    // the slope of the bulk junctions; the channel has no thermal voltage at level 1
    let vtj = g(&["n"], 1.0) * vt;
    if !(vtj > 0.0) {
        return Err(decline_value(i, "n"));
    }
    let pbo = (pb - pbfact1) / fact1;
    let gmaold = (pb - pbo) / pbo;
    let mut capfact = 1.0 / (1.0 + mj * (4e-4 * (tnom - REFTEMP) - gmaold));
    let mut tcbd = given("cbd").unwrap_or(0.0) * capfact;
    let mut tcbs = given("cbs").unwrap_or(0.0) * capfact;
    let mut tcj = given("cj").unwrap_or(0.0) * capfact;
    capfact = 1.0 / (1.0 + mjsw * (4e-4 * (tnom - REFTEMP) - gmaold));
    let mut tcjsw = given("cjsw").unwrap_or(0.0) * capfact;
    let tbulkpot = fact2 * pbo + pbfact;
    let gmanew = (tbulkpot - pbo) / pbo;
    capfact = 1.0 + mj * (4e-4 * (t - REFTEMP) - gmanew);
    tcbd *= capfact;
    tcbs *= capfact;
    tcj *= capfact;
    capfact = 1.0 + mjsw * (4e-4 * (t - REFTEMP) - gmanew);
    tcjsw *= capfact;
    let tdepcap = fc * tbulkpot;
    let root2 = std::f64::consts::SQRT_2;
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
        } else if given("cj").is_some() {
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
    let (f2d, f3d) = (f2(czbd, czbdsw), f3(czbd, czbdsw));
    let f4d = f4(czbd, czbdsw, f2d, f3d);
    let (f2s, f3s) = (f2(czbs, czbssw), f3(czbs, czbssw));
    let f4s = f4(czbs, czbssw, f2s, f3s);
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
    // TC1RD, TC2RD: level 17 only (elsewhere refused above)
    let dt = t - tnom;
    let rd =
        given("rd").map(|r| r * (1.0 + g(&["tc1rd"], 0.0) * dt + g(&["tc2rd"], 0.0) * dt * dt));
    let gdrain = cond(rd, nrd);
    let gsource = cond(given("rs"), nrs);
    // RDS: a linear d'-s' shunt scaled by M like RD/RS (probe m1_rds: in series with RD and
    // RS, M = 2 doubles it, part of Id; negative values honoured, no tempco; NOISELESS like the
    // VDMOS rds (LTspice probes m1_rds_zero); RDS = 0: no shunt)
    let grds = match given("rds") {
        Some(r) if r != 0.0 => m / r,
        _ => 0.0,
    };
    let ic = match params::get(&inst.params, "ic") {
        Some(Value::List(l)) => {
            let mut v = [0.0; 3];
            for (k, x) in l.iter().take(3).enumerate() {
                if let Value::Num(x) = x {
                    v[k] = *x;
                }
            }
            v
        }
        Some(Value::Num(x)) => [*x, 0.0, 0.0],
        _ => [0.0; 3],
    };
    let p = Mos1Params {
        typ,
        vt: vtj,
        tvbi,
        tphi,
        tvto,
        gamma,
        lambda,
        beta: tkp * m * w / leff,
        oxide_cap: oxide_cap_factor * leff * m * w,
        noise: [
            EPS_OX / tox.filter(|t| *t != 0.0).unwrap_or(1e-7) * leff * m * w,
            g(&["kf"], 0.0),
            g(&["af"], 1.0),
            t - CTOK,
        ],
        cgso: g(&["cgso"], 0.0) * m * w,
        cgdo: g(&["cgdo"], 0.0) * m * w,
        cgbo: g(&["cgbo"], 0.0) * m * leff,
        drain_sat,
        source_sat,
        drain_vcrit,
        source_vcrit,
        gdrain,
        gsource,
        grds,
        cbd: czbd,
        cbdsw: czbdsw,
        cbs: czbs,
        cbssw: czbssw,
        mj,
        mjsw,
        tbulkpot,
        tdepcap,
        f2d,
        f3d,
        f4d,
        f2s,
        f3s,
        f4s,
        off: inum("off").is_some(),
        m,
        ic,
        gd: Some(GateDrain {
            cmax: g(&["cgdmax"], 0.0) * m,
            cmin: g(&["cgdmin"], 0.0) * m,
            x1: g(&["xg1cgd"], 1.0),
            x2: g(&["xg2cgd"], 1.0),
            vt: g(&["vtcgd"], 0.0),
        })
        .filter(|c| c.cmax != 0.0 || c.cmin != 0.0),
    };
    if let Some(c) = &p.gd {
        // a negative value makes a negative capacitance somewhere
        for (k, v) in [
            ("cgdmax", c.cmax),
            ("cgdmin", c.cmin),
            ("xg1cgd", c.x1),
            ("xg2cgd", c.x2),
        ] {
            if !(v >= 0.0 && v.is_finite()) {
                return Err(Decline::new(
                    format!("lt:model:MOS17:value:{k}"),
                    Some(i),
                    format!("MOSFET level 17: {} must not be negative", k.to_uppercase()),
                ));
            }
        }
    }
    let all = [
        p.vt,
        p.tvbi,
        p.tphi,
        p.tvto,
        p.beta,
        p.oxide_cap,
        p.drain_sat,
        p.source_sat,
        p.drain_vcrit,
        p.source_vcrit,
        p.gdrain,
        p.gsource,
        p.grds,
        p.f2d,
        p.f3d,
        p.f4d,
        p.f2s,
        p.f3s,
        p.f4s,
        p.tbulkpot,
    ];
    if !all.iter().all(|v| v.is_finite()) || !(p.tphi > 0.0) || !(p.tbulkpot > 0.0) {
        return Err(decline_value(i, "constants"));
    }
    if (p.cbd != 0.0 || p.cbs != 0.0) && mj == 1.0
        || (p.cbdsw != 0.0 || p.cbssw != 0.0) && mjsw == 1.0
    {
        return Err(decline_value(i, "grading"));
    }
    Ok(p)
}

/// Channel current in the type frame (mos1load.c "shichman-hodges"): returns
/// (cdrain, gm, gds, gmbs, von, vdsat) for the oriented voltages (mode = sign of vds).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Channel {
    pub cdrain: f64,
    pub gm: f64,
    pub gds: f64,
    pub gmbs: f64,
    pub von: f64,
    pub vdsat: f64,
    pub vgst: f64,
}

pub fn channel(p: &Mos1Params, vgs: f64, vds: f64, vbs: f64) -> Channel {
    let mode = if vds >= 0.0 { 1.0 } else { -1.0 };
    let vbd = vbs - vds;
    let vgd = vgs - vds;
    let vbx = if mode > 0.0 { vbs } else { vbd };
    let sarg = if vbx <= 0.0 {
        fs_libm::sqrt(p.tphi - vbx)
    } else {
        let s = fs_libm::sqrt(p.tphi);
        fs_spec::fmax(0.0, s - vbx / (s + s))
    };
    let von = p.tvbi * p.typ + p.gamma * sarg;
    let vgst = (if mode > 0.0 { vgs } else { vgd }) - von;
    let vdsat = fs_spec::fmax(vgst, 0.0);
    let arg = if sarg <= 0.0 {
        0.0
    } else {
        p.gamma / (sarg + sarg)
    };
    let mut c = Channel {
        von,
        vdsat,
        vgst,
        ..Channel::default()
    };
    if vgst > 0.0 {
        let vdsm = vds * mode;
        let betap = p.beta * (1.0 + p.lambda * vdsm);
        if vgst <= vdsm {
            // saturation
            c.cdrain = betap * vgst * vgst * 0.5;
            c.gm = betap * vgst;
            c.gds = p.lambda * p.beta * vgst * vgst * 0.5;
        } else {
            // linear
            c.cdrain = betap * vdsm * (vgst - 0.5 * vdsm);
            c.gm = betap * vdsm;
            c.gds = betap * (vgst - vdsm) + p.lambda * p.beta * vdsm * (vgst - 0.5 * vdsm);
        }
        c.gmbs = c.gm * arg;
    }
    c
}

/// Bulk junction current and conductance including gmin. LTspice uses the exponential at every
/// bias (probes m1_jct, m1_dc_vgs, m1_op: `IS*(exp(v/vt) - 1)` also below -3 vt, where SPICE3
/// and ngspice switch to `gmin*v - IS`).
pub fn junction(sat: f64, vt: f64, gmin: f64, v: f64) -> (f64, f64) {
    let e = fs_libm::exp(fs_spec::fmin(MAX_EXP_ARG, v / vt));
    (sat * (e - 1.0) + gmin * v, sat * e / vt + gmin)
}

/// Bulk junction depletion charge and capacitance (`drain` selects the drain-side constants).
pub fn jct_charge(p: &Mos1Params, v: f64, drain: bool) -> (f64, f64) {
    let (cz, czsw, f2, f3, f4) = if drain {
        (p.cbd, p.cbdsw, p.f2d, p.f3d, p.f4d)
    } else {
        (p.cbs, p.cbssw, p.f2s, p.f3s, p.f4s)
    };
    if cz == 0.0 && czsw == 0.0 {
        return (0.0, 0.0);
    }
    if v < p.tdepcap {
        let arg = 1.0 - v / p.tbulkpot;
        let pw = |m: f64| {
            if m == 0.5 {
                1.0 / fs_libm::sqrt(arg)
            } else {
                fs_libm::exp(-m * fs_libm::log(arg))
            }
        };
        let (sarg, sargsw) = (pw(p.mj), pw(p.mjsw));
        let q = p.tbulkpot
            * (cz * (1.0 - arg * sarg) / (1.0 - p.mj)
                + czsw * (1.0 - arg * sargsw) / (1.0 - p.mjsw));
        (q, cz * sarg + czsw * sargsw)
    } else {
        (f4 + v * (f2 + v * (f3 / 2.0)), f2 + f3 * v)
    }
}

// ------------------------------------------------------------------ intrinsic charges (TOX)

/// Flat-band voltage of LTspice's level-1 intrinsic charge model: a constant, independent of
/// VTO, GAMMA, NSUB, NSS, TPG (probes m1_cv*).
pub const QM_VFB: f64 = -1.0;
/// Body-effect coefficient (√V) of the charge model: a constant, independent of GAMMA/NSUB.
pub const QM_K1: f64 = 0.25;

/// LTspice's level-1 intrinsic gate charges for `TOX` (a BSIM1-type charge-sheet model with
/// bulk-charge linearization and 0/100 drain/source partition), normalized by
/// `Cox·W·Leff·M`, in the mode frame (vds >= 0; reverse mode passes vgd, vsd, vbd).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Intrinsic {
    /// (qg, qb, qd): gate, bulk and (mode-frame) drain charge; the source charge is
    /// `-(qg + qb + qd)`.
    pub q: [f64; 3],
    /// `d[k][j]`: exact derivative of `q[k]` by (vgs, vds, vbs) (the transient Jacobian).
    pub d: [[f64; 3]; 3],
    /// LTspice's small-signal (AC) vbs derivative of `q[k]`: equals `d[k][2]` for vbs <= 0; for
    /// vbs > 0, where the charges use `Vpb = PHI` (vbs clamped to 0), LTspice's AC matrix still
    /// carries the derivative of the unclamped `PHI - vbs` terms (m1_cv4 m8, m1_cv5 m7/m8).
    /// Kept for a future AC analysis; the transient uses `d`.
    pub d_vbs_ac: [f64; 3],
}

/// The intrinsic charge model: `phi` = PHI(T).
///
/// `Vpb = PHI - min(vbs, 0)`, `A = 1 + K1·G/(2√Vpb)` with `G = 1 - 1/(1.744 + 0.8364·Vpb)`,
/// `Vth0 = VFB + PHI + K1·√Vpb`; accumulation (`vgb < VFB`), depletion (`vgs < Vth0`), triode
/// (`vds < (vgs - Vth0)/A`) and saturation regions.
#[allow(clippy::needless_range_loop)]
pub fn intrinsic(phi: f64, vgs: f64, vds: f64, vbs: f64) -> Intrinsic {
    let clamped = vbs > 0.0;
    let vpb = if clamped { phi } else { phi - vbs };
    let s = fs_libm::sqrt(vpb);
    let den = 1.744 + 0.8364 * vpb;
    let gfac = 1.0 - 1.0 / den;
    let a = 1.0 + 0.5 * QM_K1 * gfac / s;
    let vth0 = QM_VFB + phi + QM_K1 * s;
    // derivatives by Vpb
    let ds = 0.5 / s;
    let dg = 0.8364 / (den * den);
    let da = 0.5 * QM_K1 * (dg * s - gfac * ds) / vpb;
    let dvth = QM_K1 * ds;
    let vgbvfb = vgs - vbs - QM_VFB;
    // partial derivatives by vgs (at fixed vgb), vds, vgb and Vpb
    let mut dgs = [0.0; 3];
    let mut dds = [0.0; 3];
    let mut dgb = [0.0; 3];
    let mut dpb = [0.0; 3];
    let q;
    if vgbvfb < 0.0 {
        // accumulation
        q = [vgbvfb, -vgbvfb, 0.0];
        dgb = [1.0, -1.0, 0.0];
    } else if vgs < vth0 {
        // depletion
        let k2 = QM_K1 * QM_K1;
        let r = fs_libm::sqrt(1.0 + 4.0 * vgbvfb / k2);
        let qg = 0.5 * k2 * (r - 1.0);
        q = [qg, -qg, 0.0];
        let c = 1.0 / r;
        dgb = [c, -c, 0.0];
    } else {
        let vgst = vgs - vth0;
        if vds < vgst / a {
            // triode (vgst > 0 and 0 <= vds < vgst/A, so arg2 > vgst/2 > 0)
            let arg1 = a * vds;
            let arg2 = vgst - 0.5 * arg1;
            let argl5 = arg1 / arg2;
            let argl7 = argl5 / 12.0;
            let arg3 = vds - arg1;
            let d_arg1 = [0.0, a, vds * da];
            let d_arg2 = [1.0, -0.5 * a, -dvth - 0.5 * vds * da];
            let d_arg3 = [0.0, 1.0 - a, -vds * da];
            let d_vgst = [1.0, 0.0, -dvth];
            let d_vth = [0.0, 0.0, dvth];
            let mut dl5 = [0.0; 3];
            for k in 0..3 {
                dl5[k] = (d_arg1[k] - argl5 * d_arg2[k]) / arg2;
            }
            let qg = vgs - QM_VFB - phi - 0.5 * vds + vds * argl7;
            let qb = -vth0 + QM_VFB + phi + 0.5 * arg3 - arg3 * argl7;
            let qd = -(0.5 * vgst - 0.75 * arg1 + 0.125 * arg1 * argl5);
            q = [qg, qb, qd];
            let mut dq = [[0.0; 3]; 3];
            for k in 0..3 {
                let dl7 = dl5[k] / 12.0;
                dq[0][k] = vds * dl7;
                dq[1][k] = -d_vth[k] + (0.5 - argl7) * d_arg3[k] - arg3 * dl7;
                dq[2][k] = -(0.5 * d_vgst[k] - 0.75 * d_arg1[k]
                    + 0.125 * (d_arg1[k] * argl5 + arg1 * dl5[k]));
            }
            dq[0][0] += 1.0;
            dq[0][1] += -0.5 + argl7;
            for k in 0..3 {
                dgs[k] = dq[k][0];
                dds[k] = dq[k][1];
                dpb[k] = dq[k][2];
            }
        } else {
            // saturation
            let a1 = 1.0 / (3.0 * a);
            let da1 = -a1 * da / a;
            let qg = vgs - QM_VFB - phi - vgst * a1;
            let qb = QM_VFB + phi - vth0 + (1.0 - a) * vgst * a1;
            q = [qg, qb, 0.0];
            dgs = [1.0 - a1, (1.0 - a) * a1, 0.0];
            dpb = [
                dvth * a1 - vgst * da1,
                -dvth - da * vgst * a1 - (1.0 - a) * dvth * a1 + (1.0 - a) * vgst * da1,
                0.0,
            ];
        }
    }
    let mut d = [[0.0; 3]; 3];
    let mut d_vbs_ac = [0.0; 3];
    for k in 0..3 {
        d[k][0] = dgs[k] + dgb[k];
        d[k][1] = dds[k];
        d[k][2] = if clamped { -dgb[k] } else { -dgb[k] - dpb[k] };
        d_vbs_ac[k] = -dgb[k] - dpb[k];
    }
    Intrinsic { q, d, d_vbs_ac }
}

/// Intrinsic (TOX, or the gate-drain law of level 17) node charges `q[DP, G, SP, B]` and their `dQ/dv` over (d', g, s', b) (type
/// frame, voltages against s') at a load's voltages, as the load computes them (scalar form of
/// the kernel's charges; FSSPEC-2 S1 and [`crate::api::Group::consistency`]).
#[allow(clippy::needless_range_loop)] // the loop body reads rows of `c` while writing one
pub fn intrinsic_charges(
    p: &Mos1Params,
    mode: f64,
    vgs: f64,
    vds: f64,
    vbs: f64,
    vbd: f64,
) -> ([f64; 4], [[f64; 4]; 4]) {
    if let Some(gd) = &p.gd {
        let (q, c) = gd.charge(vgs - vds);
        return ([-q, q, 0.0, 0.0], gd_caps(c));
    }
    let (xd, xs) = if mode > 0.0 { (DP, SP) } else { (SP, DP) };
    let ic = if mode > 0.0 {
        intrinsic(p.tphi, vgs, vds, vbs)
    } else {
        intrinsic(p.tphi, vgs - vds, -vds, vbd)
    };
    let co = p.oxide_cap;
    // dQ/dv of the gate, bulk and mode-drain node charges; the mode-source row and every row's
    // mode-source column follow from charge conservation
    let mut c = [[0.0f64; 4]; 4];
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
    let qg = co * ic.q[0];
    let qb = co * ic.q[1];
    let qmd = co * ic.q[2];
    let qms = -(qg + qb + qmd);
    let mut q = [0.0f64; 4];
    q[G] = qg;
    q[B] = qb;
    q[xd] = qmd;
    q[xs] = qms;
    (q, c)
}

/// A capacitance between g and d' as `dQ/dv` over (d', g, s', b).
pub fn gd_caps(c: f64) -> [[f64; 4]; 4] {
    let mut a = [[0.0; 4]; 4];
    a[DP][DP] = c;
    a[G][G] = c;
    a[DP][G] = -c;
    a[G][DP] = -c;
    a
}

// ------------------------------------------------------------------ states

const S_VBS: usize = 0;
const S_VBD: usize = 1;
const S_VGS: usize = 2;
const S_VDS: usize = 3;
const S_VON: usize = 4;
const S_MODE: usize = 5;
const S_CD: usize = 6;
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
/// Intrinsic (TOX) charges of the gate, bulk, d' and s' nodes and their currents (type frame,
/// coulombs; the s' charge is minus the sum of the others).
const S_QG: usize = 18;
const S_IQG: usize = 19;
const S_QB: usize = 20;
const S_IQB: usize = 21;
const S_QD: usize = 22;
const S_IQD: usize = 23;
const S_QS: usize = 24;
const S_IQS: usize = 25;
const N_STATES: usize = 26;

/// Terminal order of the dense stamp.
const DP: usize = 0;
const G: usize = 1;
const SP: usize = 2;
const B: usize = 3;

pub struct Mos1;

impl DeviceKind for Mos1 {
    fn key(&self) -> &'static str {
        "lt:model:MOS1"
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Mos1
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        kernel::plan(insts, cx)
    }
}

/// For tests and tools: evaluate the scalar model at type-frame voltages (no limiting).
pub fn dc_currents(p: &Mos1Params, gmin: f64, vgs: f64, vds: f64, vbs: f64) -> (f64, f64) {
    let gmin = gmin * p.m;
    let ch = channel(p, vgs, vds, vbs);
    let mode = if vds >= 0.0 { 1.0 } else { -1.0 };
    let (cbd, _) = junction(p.drain_sat, p.vt, gmin, vbs - vds);
    (mode * ch.cdrain - cbd + gmin * vds, cbd)
}
