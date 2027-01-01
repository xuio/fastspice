//! Bipolar junction transistor, Gummel-Poon, with LTspice's behaviour (spec,
//! probes and deviations next to this file).
//!
//! The DC equations, temperature preprocessing, charges, excess phase, limiting and convergence
//! test are transcribed from Berkeley SPICE3 / ngspice (`bjtload.c`, `bjttemp.c`, `bjtsetup.c`,
//! `bjtconv.c`; author T. L. Quarles 1985 and the ngspice team), changed where LTspice probes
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
//! Structure: terminals C B E [S]; internal C', B', E' when RC, RB, RE are non-zero (RC/RE
//! conductances CONST, the modulated base resistance ITER). The kernel ([`Bjt::eval`]) is
//! generic over the lane type (`devlanes::Real`): T0 runs it per instance on `f64`, T1 on pairs.
//! Everything is computed in the type frame (voltages × +1 npn, −1 pnp).

use fs_ir::{InstId, InstKind, UnknownKind, Value};

use crate::api::{CellId, Class, DISCARD, Decline, DeviceKind, Group, Init, Phase, PlanCx};
use crate::devlanes::group::{KCx, KOut, KState, Kernel, LaneGroup, LaneInfo};
use crate::devlanes::{F2, Mask, Real, charge_noise, integrate_st, pnjlim};
use crate::diode::{BOLTZ, CHARGE, CTOK, JCap, REFTEMP};
use crate::lane_struct;
use crate::params;

#[cfg(test)]
mod tests;

const KOQ: f64 = BOLTZ / CHARGE;
/// Exponent arguments are clamped here (finite currents).
const MAX_EXP_ARG: f64 = 709.0;
/// BVcbo: the normalized voltage `vcb/BVcbo` is clamped below 1 by this margin (probe q_bv).
const BV_CLAMP: f64 = 1e-7;

/// Model parameters LTspice accepts that FSSPEC-1 implements (aliases included) and metadata or
/// noise keys that do not change an analysis (probe q_acc_dc, acc lists).
const KNOWN: &[&str] = &[
    "level", "is", "bf", "nf", "vaf", "va", "ikf", "ik", "ise", "ne", "br", "nr", "var", "vb",
    "ikr", "isc", "nc", "nk", "rb", "irb", "rbm", "re", "rc", "cje", "vje", "pe", "mje", "me",
    "tf", "xtf", "vtf", "itf", "ptf", "cjc", "vjc", "pc", "mjc", "mc", "xcjc", "tr", "cjs", "ccs",
    "vjs", "ps", "mjs", "ms", "xtb", "eg", "xti", "fc", "kf", "af", "iss", "ns", "tnom", "tref",
    "tikf1", "tikf2", "trb1", "trb2", "trc1", "trc2", "tre1", "tre2", "trm1", "trm2", "tvaf1",
    "tvaf2", "tvar1", "tvar2", "bvcbo", "nbvcbo", "bvbe", "ibvbe", "nbvbe", "vceo", "icrating",
    "mfg", "subs", "rco", "qco", "gamma", "vo", "quasimod",
    // C2/C4: aliases of ISE/ISC (see `leak`); CN, D, VG: no effect without QUASIMOD=1 (probes
    // devprobe/rs2_bjt_cn, ltcards/bjt_qmod)
    "c2", "c4", "cn", "d", "vg",
];
/// Bare model flags (stored as 1): `noiseless` removes the noise sources (Kernel::noisy).
const FLAGS: &[&str] = &["noiseless"];
/// Keys LTspice 17.2.4 rejects with "Unrecognized parameter ... -- ignored" and simulates
/// without (probe acc_q): ignored here too, so results equal LTspice's.
const IGNORED: &[&str] = &[
    "bvceo", "csub", "ctc", "cte", "cth0", "cts", "ib_max", "ibcin", "ibcn", "ibvc", "ibvcbo",
    "ic_max", "iks", "ise2", "isr", "lambda", "nbcn", "nep", "nepi", "nkf", "noise", "ns2", "nsr",
    "pd_max", "rth", "rth0", "tbf1", "tbf2", "tbr1", "tbr2", "te_max", "tikr1", "tikr2", "tirb1",
    "tirb2", "tis1", "tis2", "tisc1", "tisc2", "tise1", "tise2", "tiss1", "tiss2", "titf1",
    "titf2", "tlev", "tlevc", "tmjc1", "tmjc2", "tmje1", "tmje2", "tmjs1", "tmjs2", "tnc1", "tnc2",
    "tne1", "tne2", "tnf1", "tnf2", "tnom2", "tnr1", "tnr2", "tns1", "tns2", "trb", "trc", "tre",
    "ttf1", "ttf2", "ttr1", "ttr2", "tvjc", "tvje", "tvjs", "vaf2", "var2", "vbc_max", "vbe_max",
    "vce_max", "xis", "xtip",
];
/// Metadata keys whose value may be a string.
const META: &[&str] = &["mfg"];
const INST_KNOWN: &[&str] = &["area", "off", "ic", "m"];

lane_struct! {
    /// Resolved per-instance constants of the kernel (type frame). Flags are 1.0 / 0.0.
    BjtP {
        typ, ttype, vert, vt, vcrit, sub_vcrit,
        is_be, is_bc, ise, isc, nfvt, nrvt, nevt, ncvt,
        bf, br, ivaf, ivar, iikf, iikr, nkg, nk,
        rbpi, rbm, irb, gc, ge,
        tf, tr, xtf, ovtf, xjtf, xpf,
        czbe, pe, xme, fcpe, f1, f2, f3,
        czbc, czbx, pc, xmc, fcpc, f5, f6, f7,
        czsub, ps, xms,
        iss, nsvt, hsub,
        hbvbe, bvbe, ibvbe, nbvbevt,
        jgmax, kbe, ckbe, kbc, ckbc, ksub, cksub, kbv, ckbv,
        hbvcbo, ibvcbo, nbvcbo,
        hqs, rci, vo, gepi, qco,
        m, off, hic, icvbe, icvce,
        kf, af,
        // `noiseless` model flag: no noise sources (Kernel::noisy)
        nl,
        // parameter-only factors of the depletion charges, from `BjtP::derive`
        // (the kernel's own operations, done once per instance): per junction
        // pb*cz, cz/f2, cz*f1; per side 1 - mj, mj/(pb + pb), fcp*fcp; substrate ps*czsub,
        // 1 - xms, 2*ps
        de_pbcz, de_czf2, de_czf1, de_omj, de_mj2pb, de_fcp2,
        dc_pbcz, dc_czf2, dc_czf1, dc_omj, dc_mj2pb, dc_fcp2,
        dx_pbcz, dx_czf2, dx_czf1,
        ds_pscz, ds_omj, ds_2ps,
        // rare charge terms of this device: quasi-saturation (`hqs`) or a grading coefficient
        // with |1 - M| < NEAR_ONE; decided here so that the kernel has one test for all of them
        qrare,
    }
}

impl BjtP<f64> {
    /// The derived depletion factors (the `de_*`, `dc_*`, `dx_*`, `ds_*` fields) from the
    /// resolved constants, with exactly the operations the kernel used to do per evaluation.
    fn derive(mut self) -> Self {
        self.de_pbcz = self.pe * self.czbe;
        self.de_czf2 = self.czbe / self.f2;
        self.de_czf1 = self.czbe * self.f1;
        self.de_omj = 1.0 - self.xme;
        self.de_mj2pb = self.xme / (self.pe + self.pe);
        self.de_fcp2 = self.fcpe * self.fcpe;
        self.dc_pbcz = self.pc * self.czbc;
        self.dc_czf2 = self.czbc / self.f6;
        self.dc_czf1 = self.czbc * self.f5;
        self.dc_omj = 1.0 - self.xmc;
        self.dc_mj2pb = self.xmc / (self.pc + self.pc);
        self.dc_fcp2 = self.fcpc * self.fcpc;
        self.dx_pbcz = self.pc * self.czbx;
        self.dx_czf2 = self.czbx / self.f6;
        self.dx_czf1 = self.czbx * self.f5;
        self.ds_pscz = self.ps * self.czsub;
        self.ds_omj = 1.0 - self.xms;
        self.ds_2ps = 2.0 * self.ps;
        let near = near_one(self.de_omj) || near_one(self.dc_omj) || near_one(self.ds_omj);
        self.qrare = f64::from(u8::from(self.hqs != 0.0 || near));
        self
    }
}

// ------------------------------------------------------------------ states
pub(crate) const S_VBE: usize = 0;
pub(crate) const S_VBC: usize = 1;
pub(crate) const S_VSUB: usize = 2;
pub(crate) const S_CC: usize = 3;
pub(crate) const S_CB: usize = 4;
pub(crate) const S_GPI: usize = 5;
pub(crate) const S_GMU: usize = 6;
pub(crate) const S_GM: usize = 7;
pub(crate) const S_GO: usize = 8;
pub(crate) const S_QBE: usize = 9;
pub(crate) const S_CQBE: usize = 10;
pub(crate) const S_QBC: usize = 11;
pub(crate) const S_CQBC: usize = 12;
pub(crate) const S_QBX: usize = 13;
pub(crate) const S_CQBX: usize = 14;
pub(crate) const S_QSUB: usize = 15;
pub(crate) const S_CQSUB: usize = 16;
/// Excess phase: the delayed collector current and its previous value.
pub(crate) const S_CEX: usize = 17;
pub(crate) const S_CEXP: usize = 18;
/// Terminal currents (into C, B, E, S) of the last evaluation, at the unlimited iterate.
pub(crate) const S_IC: usize = 19;
pub(crate) const S_IB: usize = 20;
pub(crate) const S_IE: usize = 21;
pub(crate) const S_IS: usize = 22;
/// Quasi-saturation (RCO): b'-cx voltage, cx-c' voltage, epi charge and its current.
pub(crate) const S_VBCX: usize = 23;
pub(crate) const S_VRCI: usize = 24;
pub(crate) const S_QBCX: usize = 25;
pub(crate) const S_CQBCX: usize = 26;
// FSSPEC-2 S1 linearization of the last load: geqcb, vbx, geqbx, the substrate
// current (diode + charge) and its conductance, the base-resistor conductance
pub(crate) const S_GEQCB: usize = 27;
pub(crate) const S_VBX: usize = 28;
pub(crate) const S_GEQBX: usize = 29;
pub(crate) const S_ISUBT: usize = 30;
pub(crate) const S_GEQSUB: usize = 31;
pub(crate) const S_GX: usize = 32;
pub(crate) const N_STATES: usize = 33;

// gathered node voltages
const X_C: usize = 0;
const X_B: usize = 1;
const X_E: usize = 2;
const X_S: usize = 3;
const X_CP: usize = 4;
const X_BP: usize = 5;
const X_EP: usize = 6;
/// The collector node between RC and the quasi-saturation resistance (C' without RCO).
const X_CX: usize = 7;
/// Pseudo node: the substrate connection (C' vertical, B' lateral).
const X_SC: usize = 8;

/// ITER matrix cells (row, column) in declaration order; then 7 RHS cells.
pub(crate) const ITER_CELLS: [(usize, usize); 23] = [
    (X_B, X_B),
    (X_B, X_BP),
    (X_BP, X_B),
    (X_CP, X_CP),
    (X_BP, X_BP),
    (X_EP, X_EP),
    (X_CP, X_BP),
    (X_CP, X_EP),
    (X_BP, X_CP),
    (X_BP, X_EP),
    (X_EP, X_CP),
    (X_EP, X_BP),
    (X_S, X_S),
    (X_SC, X_SC),
    (X_SC, X_S),
    (X_S, X_SC),
    (X_B, X_CP),
    (X_CP, X_B),
    // quasi-saturation: the epi resistance cx-c' and the epi charge b'-cx
    (X_CX, X_CX),
    (X_CX, X_CP),
    (X_CX, X_BP),
    (X_CP, X_CX),
    (X_BP, X_CX),
];
pub(crate) const RHS_ROWS: [usize; 7] = [X_B, X_CP, X_SC, X_BP, X_EP, X_S, X_CX];
/// First RHS cell index.
const RHS0: usize = 23;
/// CONST cells: (C,C) (C,CX) (CX,C) (CX,CX) (E,E) (E,E') (E',E) (E',E').
pub(crate) const CONST_CELLS: [(usize, usize); 8] = [
    (X_C, X_C),
    (X_C, X_CX),
    (X_CX, X_C),
    (X_CX, X_CX),
    (X_E, X_E),
    (X_E, X_EP),
    (X_EP, X_E),
    (X_EP, X_EP),
];

fn decline_value(i: InstId, what: &str) -> Decline {
    Decline::new(
        format!("lt:model:BJT:value:{what}"),
        Some(i),
        format!("BJT: invalid {what}"),
    )
}

/// Resolve model + instance parameters at the circuit temperature `temp_c` (°C); `gmin` (the
/// option) sets the junction conductance cap (rule 7).
pub fn resolve(
    ir: &fs_ir::Circuit,
    i: InstId,
    temp_c: f64,
    tnom_c: f64,
    gmin: f64,
) -> Result<BjtP<f64>, Decline> {
    let inst = &ir.instances[i as usize];
    let model = inst
        .model
        .map(|m| &ir.models[m as usize])
        .ok_or_else(|| Decline::new("lt:model:BJT:nomodel", Some(i), "BJT without model"))?;
    let mp = &model.params;
    for p in mp {
        let k = p.key.as_str();
        if IGNORED.contains(&k) {
            continue;
        }
        if !KNOWN.contains(&k) && !FLAGS.contains(&k) {
            return Err(Decline::new(
                format!("lt:model:BJT:param:{k}"),
                Some(i),
                format!("BJT model parameter `{k}`"),
            ));
        }
        if !META.contains(&k) && !matches!(p.value, Value::Num(_)) {
            return Err(Decline::new(
                format!("lt:model:BJT:param:{k}:nonnumeric"),
                Some(i),
                format!("BJT model parameter `{k}` is not a number"),
            ));
        }
    }
    params::check_known(inst, i, INST_KNOWN, "lt:inst:BJT")?;
    if !(3..=4).contains(&inst.terminals.len()) {
        return Err(Decline::new(
            "lt:inst:BJT:nodes",
            Some(i),
            "BJT needs 3 or 4 nodes",
        ));
    }
    let given = |k: &str| params::num(mp, k);
    // `noiseless` is a bare flag (stored as 1); other values are not probed
    if given("noiseless").is_some_and(|v| v != 1.0) {
        return Err(Decline::new(
            "lt:model:BJT:param:noiseless:value",
            Some(i),
            "BJT `noiseless` with a value",
        ));
    }
    let g = |keys: &[&str], d: f64| keys.iter().find_map(|k| params::num(mp, k)).unwrap_or(d);
    if let Some(l) = given("level") {
        if l != 1.0 {
            return Err(Decline::new(
                format!("lt:model:BJT:level:{l}"),
                Some(i),
                "BJT level other than 1",
            ));
        }
    }
    let typ = match model.type_name.as_str() {
        "npn" => 1.0,
        "pnp" | "lpnp" => -1.0,
        t => {
            return Err(Decline::new(
                format!("lt:model:BJT:type:{t}"),
                Some(i),
                "BJT model type",
            ));
        }
    };
    // substrate connection: vertical (to C') unless lateral (lpnp, or SUBS < 0)
    let vert = match given("subs") {
        Some(s) => s >= 0.0,
        None => model.type_name != "lpnp",
    };
    let subs = if vert { 1.0 } else { -1.0 };
    let area = match params::get(&inst.params, "area") {
        None => 1.0,
        Some(Value::Num(a)) => *a,
        Some(_) => return Err(decline_value(i, "area")),
    };
    let m = inst.m;
    if !(m > 0.0 && m.is_finite() && area > 0.0 && area.is_finite()) {
        return Err(decline_value(i, "area"));
    }

    // ---- model defaults (SPICE3 / LTspice)
    let tnom = g(&["tnom", "tref"], tnom_c) + CTOK;
    let t = inst.temp.unwrap_or(temp_c) + CTOK;
    let dt = t - tnom;
    let tc = |a: &str, b: &str| 1.0 + g(&[a], 0.0) * dt + g(&[b], 0.0) * dt * dt;
    let is = g(&["is"], 1e-16);
    let bf = g(&["bf"], 100.0);
    let nf = g(&["nf"], 1.0);
    // ISE/C2 and ISC/C4 are one parameter each (LTspice 17.2.4 probes devprobe/rs2_bjt_c2,
    // c2b, c2c, c2t): the one written last on the card wins, and a value >= 1 is a multiple of
    // the nominal IS (SPICE2 convention; 0.9999999 is still absolute, 1 is 1*IS; at 100 C,
    // C2=100 equals ISE=100*IS with ISE's own temperature law).
    let leak = |a: &str, b: &str| {
        let k = mp.iter().rev().find(|p| p.key == a || p.key == b);
        let v = k.map_or(0.0, |p| g(&[p.key.as_str()], 0.0));
        if v >= 1.0 { v * is } else { v }
    };
    let ise = leak("ise", "c2");
    let ne = g(&["ne"], 1.5);
    let br = g(&["br"], 1.0);
    let nr = g(&["nr"], 1.0);
    let isc = leak("isc", "c4");
    let nc = g(&["nc"], 2.0);
    let rb = g(&["rb"], 0.0);
    let rbm = g(&["rbm"], rb);
    let irb = g(&["irb"], 0.0);
    let re = g(&["re"], 0.0);
    let rc = g(&["rc"], 0.0);
    let cje = g(&["cje"], 0.0);
    let vje = g(&["vje", "pe"], 0.75);
    let mje = g(&["mje", "me"], 0.33);
    let tf = g(&["tf"], 0.0);
    let xtf = g(&["xtf"], 0.0);
    let vtf = given("vtf");
    let itf = g(&["itf"], 0.0);
    let ptf = g(&["ptf"], 0.0);
    let cjc = g(&["cjc"], 0.0);
    let vjc = g(&["vjc", "pc"], 0.75);
    let mjc = g(&["mjc", "mc"], 0.33);
    let xcjc = g(&["xcjc"], 1.0);
    let tr = g(&["tr"], 0.0);
    let cjs = g(&["cjs", "ccs"], 0.0);
    let vjs = g(&["vjs", "ps"], 0.75);
    let mjs = g(&["mjs", "ms"], 0.0);
    let xtb = g(&["xtb"], 0.0);
    let eg = g(&["eg"], 1.11);
    let xti = g(&["xti"], 3.0);
    let mut fc = g(&["fc"], 0.5);
    let iss = g(&["iss"], 0.0);
    let ns = g(&["ns"], 1.0);
    if fc > 0.9999 {
        fc = 0.9999;
    }

    // ---- temperature (bjttemp.c, tlev = tlevc = 0; LTspice: ISS with exp(factlog/NS))
    let vt = t * KOQ;
    let vtnom = tnom * KOQ;
    let fact1 = tnom / REFTEMP;
    let fact2 = t / REFTEMP;
    let egfet = 1.16 - (7.02e-4 * t * t) / (t + 1108.0);
    let arg = -egfet / (2.0 * BOLTZ * t) + 1.1150877 / (BOLTZ * (REFTEMP + REFTEMP));
    let pbfact = -2.0 * vt * (1.5 * fs_libm::log(fact2) + CHARGE * arg);
    let egfet1 = 1.16 - (7.02e-4 * tnom * tnom) / (tnom + 1108.0);
    let arg1 = -egfet1 / (2.0 * BOLTZ * tnom) + 1.1150877 / (BOLTZ * (REFTEMP + REFTEMP));
    let pbfact1 = -2.0 * vtnom * (1.5 * fs_libm::log(fact1) + CHARGE * arg1);
    let ratlog = fs_libm::log(t / tnom);
    let ratio1 = t / tnom - 1.0;
    let factlog = ratio1 * eg / vt + xti * ratlog;
    let factor = fs_libm::exp(factlog);
    let tsat = area * is * factor;
    let bfactor = fs_libm::exp(ratlog * xtb);
    let tbf = bf * bfactor;
    let tbr = br * bfactor;
    let tise = area * ise * fs_libm::exp(factlog / ne) / bfactor;
    let tisc = area * isc * fs_libm::exp(factlog / nc) / bfactor;
    let tiss = area * iss * fs_libm::exp(factlog / ns);
    let inv = |v: Option<f64>, tcf: f64| match v {
        Some(v) if v != 0.0 => 1.0 / (v * tcf),
        _ => 0.0,
    };
    // a negative Early voltage is ignored (no Early effect), as LTspice 17.2.4 does silently;
    // used as given it puts the collector above the supply (probe q_vaf_n10: 11.09 V from 5 V).
    // with a WARNING from `modelwarn`.
    let early = |v: Option<f64>| v.filter(|v| !(*v < 0.0));
    let ivaf = inv(early(given("vaf").or(given("va"))), tc("tvaf1", "tvaf2"));
    let ivar = inv(early(given("var").or(given("vb"))), tc("tvar1", "tvar2"));
    let iikf = inv(given("ikf").or(given("ik")), tc("tikf1", "tikf2")) / area;
    let iikr = inv(given("ikr"), 1.0) / area;
    let gc = if rc != 0.0 {
        area / (rc * tc("trc1", "trc2"))
    } else {
        0.0
    };
    let ge = if re != 0.0 {
        area / (re * tc("tre1", "tre2"))
    } else {
        0.0
    };
    let trb = rb * tc("trb1", "trb2") / area;
    let trbm = rbm * tc("trm1", "trm2") / area;
    let tirb = irb * area;
    // grading coefficients: used as given for every M, as LTspice 17.2.4 does (well-posed: the
    // power law below FC*VJ has the base 1 - V/VJ >= 1 - FC > 0, the FC linearization is
    // continuous at FC*VJ for any M). The charge law's division by 1 - M is evaluated in the
    // well-conditioned form `grading_q` for |1 - M| < 1e-3 (exact M = 1 limit included).
    // (was 0.999 for every M > 0.999, the
    // ngspice rule: MJC=1.5 gave 1.900 V vs LTspice 0.915 V, probe q_mjc_15), M > 1 with a
    // WARNING from `modelwarn`.
    let (xme, xmc, xms) = (mje, mjc, mjs);
    let depcap = |c: f64, pb: f64, mj: f64| -> (f64, f64) {
        let pbo = (pb - pbfact1) / fact1;
        let gmaold = (pb - pbo) / pbo;
        let mut cap = c / (1.0 + mj * (4e-4 * (tnom - REFTEMP) - gmaold));
        let tpot = fact2 * pbo + pbfact;
        let gmanew = (tpot - pbo) / pbo;
        cap *= 1.0 + mj * (4e-4 * (t - REFTEMP) - gmanew);
        (cap, tpot)
    };
    let (tcje, tvje) = depcap(cje, vje, xme);
    let (tcjc, tvjc) = depcap(cjc, vjc, xmc);
    let (tcjs, tvjs) = depcap(cjs, vjs, xms);
    let tcje = tcje * area;
    let tcjc = tcjc * area;
    let tcjs = tcjs * area;
    let xfc = fs_libm::log(1.0 - fc);
    // tvj * (1 - (1 - FC)^(1 - M)) / (1 - M), the charge at FC*VJ per unit cz
    let f1q = |tvj: f64, m: f64| {
        let omj = 1.0 - m;
        if near_one(omj) {
            tvj * grading_q(omj, fs_libm::log1p(-fc))
        } else {
            tvj * (1.0 - fs_libm::exp(omj * xfc)) / omj
        }
    };
    let f1 = f1q(tvje, xme);
    let f5 = f1q(tvjc, xmc);
    let vcrit = vt * fs_libm::log(vt / (std::f64::consts::SQRT_2 * tsat));
    let sub_vcrit = if iss != 0.0 {
        vt * fs_libm::log(vt / (std::f64::consts::SQRT_2 * tiss))
    } else {
        50.0
    };
    let ovtf = match vtf {
        Some(v) if v != 0.0 => 1.0 / (v * 1.44),
        _ => 0.0,
    };
    let bvbe = given("bvbe");
    let bvcbo = given("bvcbo");
    // quasi-saturation (Kull); QUASIMOD = 0 (default): no temperature dependence, QUASIMOD = 1:
    // the PSpice laws, r = T/Tnom: RCO r^CN, VO r^(CN-D), GAMMA r^3 e^(VG (r-1)/vt)
    let rco = given("rco");
    let (qrco, qvo, qgamma) = match given("quasimod") {
        None | Some(0.0) => (1.0, 1.0, 1.0),
        Some(1.0) => {
            let (cn, d) = if typ > 0.0 { (2.42, 0.87) } else { (2.2, 0.52) };
            let (cn, d) = (g(&["cn"], cn), g(&["d"], d));
            let vg = g(&["vg"], 1.206);
            (
                fs_libm::exp(cn * ratlog),
                fs_libm::exp((cn - d) * ratlog),
                fs_libm::exp(3.0 * ratlog + vg * ratio1 / vt),
            )
        }
        Some(_) => {
            return Err(Decline::new(
                "lt:model:BJT:param:quasimod",
                Some(i),
                "BJT QUASIMOD other than 0 and 1",
            ));
        }
    };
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
    let b = |x: bool| if x { 1.0 } else { 0.0 };
    // IBVBE is not scaled by area (probe bjt_bvbe_area: area 1 and 10 give the same current)
    let ibvbe = g(&["ibvbe"], 1e-10);
    let nbvbevt = g(&["nbvbe"], 1.0) * vt;
    // LTspice's junction conductance cap (rule 7): the
    // transport exponentials, the substrate junction and the BVbe breakdown continue linearly
    // with slope 1/gmin beyond their knee, per unit device (neither area nor m scale it); the
    // ISE/ISC leakage terms are not capped
    let gmax = 1.0 / gmin;
    let jc = |s: f64, nvt: f64| {
        if s > 0.0 {
            JCap::new(gmax, s, nvt, 0.0, 1.0)
        } else {
            JCap::NONE
        }
    };
    let (cbe_cap, cbc_cap, sub_cap) = (jc(tsat, nf * vt), jc(tsat, nr * vt), jc(tiss, ns * vt));
    let bv_cap = if bvbe.is_some() {
        JCap::new(gmax, 1.0, 1.0, ibvbe, nbvbevt)
    } else {
        JCap::NONE
    };
    let p = BjtP {
        typ,
        ttype: typ * subs,
        vert: b(vert),
        vt,
        vcrit,
        sub_vcrit,
        is_be: tsat,
        is_bc: tsat,
        ise: tise,
        isc: tisc,
        nfvt: nf * vt,
        nrvt: nr * vt,
        nevt: ne * vt,
        ncvt: nc * vt,
        bf: tbf,
        br: tbr,
        ivaf,
        ivar,
        iikf,
        iikr,
        nkg: b(given("nk").is_some()),
        nk: g(&["nk"], 0.5),
        rbpi: trb - trbm,
        rbm: trbm,
        irb: tirb,
        gc,
        ge,
        tf,
        tr,
        xtf,
        ovtf,
        xjtf: itf * area,
        xpf: (ptf / (180.0 / std::f64::consts::PI)) * tf,
        czbe: tcje,
        pe: tvje,
        xme,
        fcpe: fc * tvje,
        f1,
        f2: fs_libm::exp((1.0 + xme) * xfc),
        f3: 1.0 - fc * (1.0 + xme),
        czbc: tcjc * xcjc,
        czbx: tcjc - tcjc * xcjc,
        pc: tvjc,
        xmc,
        fcpc: fc * tvjc,
        f5,
        f6: fs_libm::exp((1.0 + xmc) * xfc),
        f7: 1.0 - fc * (1.0 + xmc),
        czsub: tcjs,
        ps: tvjs,
        xms,
        iss: tiss,
        nsvt: ns * vt,
        hsub: b(tiss != 0.0 || tcjs != 0.0),
        hbvbe: b(bvbe.is_some()),
        bvbe: bvbe.unwrap_or(0.0),
        ibvbe,
        nbvbevt,
        jgmax: if gmax.is_finite() && gmax > 0.0 {
            gmax
        } else {
            f64::INFINITY
        },
        kbe: cbe_cap.vkf,
        ckbe: cbe_cap.ckf,
        kbc: cbc_cap.vkf,
        ckbc: cbc_cap.ckf,
        ksub: sub_cap.vkf,
        cksub: sub_cap.ckf,
        kbv: bv_cap.xkb,
        ckbv: bv_cap.ckb,
        hbvcbo: b(bvcbo.is_some()),
        ibvcbo: match bvcbo {
            Some(v) if v != 0.0 => 1.0 / v,
            _ => 0.0,
        },
        nbvcbo: g(&["nbvcbo"], 5.0),
        hqs: b(rco.is_some()),
        // area scales the epi resistance and charge as RC and the junction charges (probe
        // ltcards/bjt_rco_area)
        rci: fs_spec::fmax(rco.unwrap_or(0.01) * qrco, 0.01) / area,
        vo: g(&["vo"], 10.0) * qvo,
        gepi: g(&["gamma"], 1e-11) * qgamma,
        qco: g(&["qco"], 0.0) * area,
        m,
        off: b(params::num(&inst.params, "off").is_some()),
        hic: b(ic.is_some()),
        icvbe: ic.map_or(0.0, |v| v[0]),
        icvce: ic.map_or(0.0, |v| v[1]),
        kf: g(&["kf"], 0.0),
        af: g(&["af"], 1.0),
        nl: b(given("noiseless").is_some()),
        ..BjtP::default()
    }
    .derive();
    let all = [
        p.vt,
        p.vcrit,
        p.sub_vcrit,
        p.is_be,
        p.ise,
        p.isc,
        p.bf,
        p.br,
        p.ivaf,
        p.ivar,
        p.iikf,
        p.iikr,
        p.rbpi,
        p.rbm,
        p.gc,
        p.ge,
        p.czbe,
        p.pe,
        p.f1,
        p.f2,
        p.czbc,
        p.czbx,
        p.pc,
        p.f5,
        p.f6,
        p.czsub,
        p.ps,
        p.iss,
        p.ibvbe,
        p.ibvcbo,
        p.xpf,
        p.ovtf,
    ];
    // one `!(cond)` per guard: each also rejects NaN; kept as a readable list
    #[allow(clippy::nonminimal_bool)]
    if !all.iter().all(|v| v.is_finite())
        || !(p.is_be > 0.0)
        || !(p.bf != 0.0 && p.br != 0.0)
        || !(p.pe > 0.0 && p.pc > 0.0 && p.ps > 0.0)
        || !(nf > 0.0 && nr > 0.0 && ne > 0.0 && nc > 0.0 && ns > 0.0)
        || (bvbe.is_some() && !(p.nbvbevt > 0.0))
        || (bvcbo.is_some() && !(p.ibvcbo > 0.0 && p.nbvcbo > 0.0))
        || (p.nkg != 0.0 && !(p.nk > 0.0))
        || (p.hqs != 0.0 && !(p.vo > 0.0 && p.rci > 0.0 && p.gepi >= 0.0))
    {
        return Err(decline_value(i, "constants"));
    }
    Ok(p)
}

/// Below this |1 - M| the depletion charge uses [`grading_q`] instead of the direct form
/// `(1 - (1 - V/VJ)^(1 - M)) / (1 - M)`, whose cancellation grows as 1/|1 - M|
/// M = 0.999 (1 - M rounds above 1e-3) keeps the direct form.
const NEAR_ONE: f64 = 1e-3;

/// True if the depletion charge of grading coefficient M = 1 - `omj` takes [`grading_q`].
#[inline(always)]
fn near_one(omj: f64) -> bool {
    omj.abs() < NEAR_ONE
}

/// `(1 - exp(omj * l)) / omj` without cancellation: `-expm1(omj * l) / omj`, and its limit
/// `-l` at `omj == 0` (M = 1: the charge law is -VJ * cz * ln(1 - V/VJ)). `l` = ln(1 - V/VJ)
/// (log1p). The depletion charge per unit VJ*cz for grading coefficient M = 1 - `omj`.
#[inline(never)]
pub(crate) fn grading_q(omj: f64, l: f64) -> f64 {
    if omj == 0.0 {
        -l
    } else {
        -fs_libm::expm1(omj * l) / omj
    }
}

/// `q` with the lanes on the power-law side (`below`) of a junction with |1 - M| < `NEAR_ONE`
/// replaced by the well-conditioned charge `pbcz * grading_q(omj, ln(1 - v/pb))` (also the lanes
/// without junction capacitance, whose direct form is 0/0 at M = 1). Out of line: only devices
/// with `BjtP::qrare` get here.
#[cold]
#[inline(never)]
fn near_charge<R: Real>(q: R, v: R, below: R::M, pb: R, pbcz: R, omj: R) -> R {
    let near = below.and(omj.abs().lt(R::splat(NEAR_ONE)));
    if !near.any() {
        return q;
    }
    let qn = R::from_fn(|i| {
        pbcz.get(i) * grading_q(omj.get(i), fs_libm::log1p(-(v.get(i) / pb.get(i))))
    });
    R::sel(near, qn, q)
}

/// The BJT kernel (spec function, generic over the lane width).
pub struct Bjt;

impl Bjt {
    /// Exponential of a junction argument, clamped at [`MAX_EXP_ARG`].
    #[inline(always)]
    fn ex<R: Real>(a: R) -> R {
        a.fmin(R::splat(MAX_EXP_ARG)).exp()
    }
}

impl Kernel for Bjt {
    type P<R: Real> = BjtP<R>;
    const NN: usize = 8;
    const NS: usize = N_STATES;
    const NI: usize = 30;
    const NC: usize = 8;
    const ND: usize = 2;
    const WHAT: &'static str = "BJT stamp not finite";
    // FSSPEC-2 S1: `eval` checks every stamped current on a `lin_check` load
    const LIN_CHECK: bool = true;
    const NAC: usize = ITER_CELLS.len();
    const NFD: usize = 1;

    /// Noise (LTspice probes `tests/decks/noise/nz_q*`): thermal `rc`, `rb`
    /// (the bias-dependent base resistance of the small-signal load; `m^2` as LTspice), `re`;
    /// shot `sic` =
    /// `2q|Ic|` (C'-E') plus a B'-C' floor `4q*IS + 4kT*gmin`, `sib` = `2q|Ib| + 2q*IS +
    /// 4kT*gmin` (B'-E'; the floors are what LTspice reports at zero bias); flicker `fib` = `KF*|Ib|^AF/f` (B'-E'); per
    /// device, times `m`.
    const NOISE: &'static [&'static str] = &["rc", "rb", "re", "sic", "sib", "fib"];

    /// Quasi-saturation (RCO): the epi resistance's noise is not identified.
    fn noise_lane(p: &BjtP<f64>) -> bool {
        p.hqs == 0.0
    }

    /// `noiseless` (LTspice probe `tests/decks/noise/nz_qnl`): the instance has no noise
    /// columns and contributes nothing; `.op`/`.tran`/`.ac` are bit-identical
    fn noisy(p: &BjtP<f64>) -> bool {
        p.nl == 0.0
    }

    fn noise(
        p: &BjtP<f64>,
        g: &[f64],
        s0: &[f64],
        temp: f64,
        sink: &mut dyn FnMut(usize, usize, usize, crate::api::noise::Psd),
    ) {
        use crate::api::noise::{CHARGE, Psd, shot, thermal};
        let (cc, cb) = (s0[S_CC], s0[S_CB]);
        sink(0, X_C, X_CX, Psd::White(thermal(temp, p.gc * p.m)));
        // cell 1 = (B, B') = -m*gx; LTspice's rb noise is m times that (`4kT*m^2*gx`;
        // probes nz_q2 m=3, nz_q7 m=2, nz_q6 area alone exact)
        sink(1, X_B, X_BP, Psd::White(thermal(temp, -g[1] * p.m)));
        sink(2, X_E, X_EP, Psd::White(thermal(temp, p.ge * p.m)));
        // (LTspice 17.2.4 probes nz_qz1-4; nz_order*): besides `2q|I|`
        // each shot column carries a bias-independent floor, `2q*IS` (sib, B'-E') and `4q*IS`
        // (sic, as its own B'-C' source: it vanishes when B and C coincide, nz_order), IS
        // area- and temperature-scaled and times `m`, plus the thermal noise `4kT*gmin` of that
        // junction's gmin conductance (once per instance, not m-scaled: rule 10)
        let gmin = if p.jgmax.is_finite() {
            1.0 / p.jgmax
        } else {
            0.0
        };
        let floor = |k: f64| p.m * (k * CHARGE * p.is_be) + thermal(temp, gmin);
        // the shot currents leave out the junction gmin currents (per unit gmin/m; probes
        // nz_qz3/4 at +-1-2 Vt: with them sib is 1.5-3.6 % high), whose noise is the floor's
        let (vbe, vbc, gu) = (s0[S_VBE], s0[S_VBC], gmin / p.m);
        sink(3, X_CP, X_EP, Psd::White(p.m * shot(cc + gu * vbc)));
        sink(3, X_BP, X_CP, Psd::White(floor(4.0)));
        sink(
            4,
            X_BP,
            X_EP,
            Psd::White(p.m * shot(cb - gu * vbe - gu * vbc) + floor(2.0)),
        );
        if p.kf != 0.0 {
            sink(
                5,
                X_BP,
                X_EP,
                Psd::OverF(p.m * p.kf * fs_libm::pow(cb.abs(), p.af)),
            );
        }
    }

    /// Flicker noise follows the base current.
    fn noise_moving(
        _p: &BjtP<f64>,
        s0: &[f64],
        _temp: f64,
    ) -> (Option<f64>, Option<(usize, crate::api::noise::Psd)>) {
        (Some(1f64.copysign(s0[S_CB])), None)
    }

    fn pack(a: &BjtP<f64>, b: &BjtP<f64>) -> BjtP<F2> {
        BjtP::pack2(a, b)
    }

    /// BVcbo avalanche multiplication: LTspice's AC matrix is not the derivative of its DC
    /// current (probe ac/ac_bjt_bv: the vcb column differs by 1-17x dM/dvcb*cc depending on
    /// vcb/BVcbo, NBVcbo; the vbe column is mm1*gm), form not identified: declined.
    fn ac_lane(p: &BjtP<f64>) -> bool {
        p.hbvcbo == 0.0
    }

    fn ac_freq_lane(p: &BjtP<f64>) -> bool {
        p.xpf != 0.0
    }

    /// Excess phase in AC (bjtacld.c; probe ac/ac_bjt_ptf, exact): `(gm + go)·e^{-jw·td}` on
    /// the vbe columns of the collector and emitter rows, `td = PTF·(pi/180)·TF`.
    fn ac_freq(p: &BjtP<f64>, fd: &[f64], omega: f64, re: &mut [f64], im: &mut [f64]) {
        let arg = p.xpf * omega;
        let gmo = fd[0];
        let (c, s) = (gmo * fs_libm::cos(arg), -(gmo * fs_libm::sin(arg)));
        for (k, sg) in [(5, 1.0), (6, 1.0), (7, -1.0), (11, -1.0)] {
            re[k] += sg * c;
            im[k] += sg * s;
        }
    }

    fn eval_const(p: &BjtP<f64>, out: &mut [f64]) {
        let (gc, ge) = (p.gc * p.m, p.ge * p.m);
        out.copy_from_slice(&[gc, -gc, -gc, gc, ge, -ge, -ge, ge]);
    }

    // ---- device bypass
    const NBYP: usize = 5;
    const BYPASS_KEYS: (&'static str, &'static str) =
        ("fs:bypass:BJT:bypassed", "fs:bypass:BJT:evaluated");

    fn bypass_kappa(run: &crate::api::RunCx) -> f64 {
        run.bypass_bjt
    }

    /// SPICE3's BJT bypass criteria (bjtload.c), the voltage test scaled by `kappa`: no
    /// quasi-saturation or excess phase; each junction voltage (b'-e', b'-c', b-c', substrate)
    /// within `kappa*(reltol*max(|v|, |v_rec|) + vntol)` of the record's and within `vt` (so no
    /// limiting could fire); the linear changes of the collector and base currents within
    /// `reltol*max(|c + dc|, |c|) + abstol` of the record's currents.
    fn bypass_ok(p: &BjtP<f64>, cx: &KCx, x: &[f64], rec: &[f64], kappa: f64) -> bool {
        if p.hqs != 0.0 || p.xpf != 0.0 {
            return false;
        }
        // fixed-size views: constant indices, no bounds check per access
        let x: &[f64; 8] = x.try_into().expect("BJT bypass voltages");
        let rec: &[f64; N_STATES] = rec.try_into().expect("BJT bypass record");
        let (rt, at, vnt) = (cx.reltol, cx.abstol, cx.step.run.vntol);
        let t = p.typ;
        let vsc = if p.vert > 0.0 { x[X_CP] } else { x[X_BP] };
        let v = [
            t * (x[X_BP] - x[X_EP]),
            t * (x[X_BP] - x[X_CP]),
            t * (x[X_B] - x[X_CP]),
            p.ttype * (x[X_S] - vsc),
        ];
        let r = [rec[S_VBE], rec[S_VBC], rec[S_VBX], rec[S_VSUB]];
        // every test evaluated, the verdicts ANDed without a branch per test (pure arithmetic:
        // the same verdict as stopping at the first failing test)
        let mut vok = true;
        for (&a, &b) in v.iter().zip(&r) {
            let d = (a - b).abs();
            let tol = kappa * (rt * fs_spec::fmax(a.abs(), b.abs()) + vnt);
            vok &= (d <= tol) & (d <= p.vt);
        }
        let (dvbe, dvbc) = (v[0] - r[0], v[1] - r[1]);
        let dcc = (rec[S_GM] + rec[S_GO]) * dvbe - (rec[S_GO] + rec[S_GMU]) * dvbc;
        let dcb = rec[S_GPI] * dvbe + (rec[S_GMU] + rec[S_GEQCB]) * dvbc;
        let ok = |c: f64, d: f64| d.abs() <= rt * fs_spec::fmax((c + d).abs(), c.abs()) + at;
        vok & ok(rec[S_CC], dcc) & ok(rec[S_CB], dcb)
    }

    /// A bypassed lane's states: the record's, with the charges and their integrated currents
    /// first-order exact at the actual junction voltages (`q + C dv`, `cq + ag0 C dv`, as
    /// BSIM3's; voltages, DC currents and conductances stay the record's, so the next
    /// convergence test runs against the record, SPICE3's) and the terminal currents the
    /// stamp's linearization at `x` (row sums of the record's cells, as `eval`).
    fn bypass_apply(
        p: &BjtP<f64>,
        cx: &KCx,
        x: &[f64],
        rec: &[f64],
        cells: &[f64],
        byp: &[f64],
        s0: &mut [f64],
    ) {
        s0.copy_from_slice(rec);
        // fixed-size views: constant indices, no bounds check per access
        let s0: &mut [f64; N_STATES] = s0.try_into().expect("BJT bypass states");
        let rec: &[f64; N_STATES] = rec.try_into().expect("BJT bypass record");
        let x: &[f64; 8] = x.try_into().expect("BJT bypass voltages");
        let t = p.typ;
        let vert = p.vert > 0.0;
        let vsc = if vert { x[X_CP] } else { x[X_BP] };
        let dvbe = t * (x[X_BP] - x[X_EP]) - rec[S_VBE];
        let dvbc = t * (x[X_BP] - x[X_CP]) - rec[S_VBC];
        let dvbx = t * (x[X_B] - x[X_CP]) - rec[S_VBX];
        let dvsub = p.ttype * (x[X_S] - vsc) - rec[S_VSUB];
        let ag0 = cx.step.ag[0];
        let [capbe, gcb, capbc, capbx, capsub] = [byp[0], byp[1], byp[2], byp[3], byp[4]];
        for (q, cq, dq) in [
            (S_QBE, S_CQBE, capbe * dvbe + gcb * dvbc),
            (S_QBC, S_CQBC, capbc * dvbc),
            (S_QBX, S_CQBX, capbx * dvbx),
            (S_QSUB, S_CQSUB, capsub * dvsub),
        ] {
            // a zero change keeps the record's bits (-0.0 + 0.0 would flip a sign)
            if dq != 0.0 {
                s0[q] = rec[q] + dq;
                s0[cq] = rec[cq] + ag0 * dq;
            }
        }
        // fixed-size views: constant indices after unrolling, no bounds check per cell
        let cells: &[f64; RHS0 + RHS_ROWS.len()] = cells.try_into().expect("BJT ITER cells");
        let xv = [x[0], x[1], x[2], x[3], x[4], x[5], x[6], x[7], vsc];
        let mut row = [0.0f64; 9];
        // unrolled with literal cell indices as in `eval` (the loops were not
        // unrolled, ~8 instructions per cell; the same operations in cell order)
        macro_rules! acc {
            ($($k:literal)*) => {$({
                let (r, c) = ITER_CELLS[$k];
                row[r] += cells[$k] * xv[c];
            })*};
        }
        acc!(0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22);
        macro_rules! rhs {
            ($($k:literal)*) => {$({
                row[RHS_ROWS[$k]] -= cells[RHS0 + $k];
            })*};
        }
        rhs!(0 1 2 3 4 5 6);
        let ic_dev = row[X_CX]
            + if vert {
                row[X_CP] + row[X_SC]
            } else {
                row[X_CP]
            };
        s0[S_IC] = if p.gc != 0.0 {
            p.m * p.gc * (x[X_C] - x[X_CX])
        } else {
            ic_dev
        };
        let hrb = p.rbpi != 0.0 || p.rbm != 0.0;
        let ib_dev = row[X_B] + row[X_BP] + if vert { 0.0 } else { row[X_SC] };
        s0[S_IB] = if hrb { row[X_B] } else { ib_dev };
        s0[S_IE] = if p.ge != 0.0 {
            p.m * p.ge * (x[X_E] - x[X_EP])
        } else {
            row[X_EP]
        };
        s0[S_IS] = row[X_S];
    }

    #[allow(clippy::too_many_lines)]
    fn eval<R: Real>(
        p: &BjtP<R>,
        _ps: [&BjtP<f64>; 2],
        cx: &KCx,
        x: &[R],
        st: &mut KState,
        out: &mut KOut<R>,
    ) -> (R::M, R::M) {
        let zero = R::splat(0.0);
        let one = R::splat(1.0);
        let f = |v: f64| R::splat(v);
        let t = p.typ;
        let vt = p.vt;
        // the junction gmin is not scaled by m (rule 10; probe p9 bm: LTspice's m = 2
        // equals area = 2 at DC, gmin-only reverse currents identical for m = 1, 2, 3): per unit
        // device gmin/m, so that the m-scaled stamps carry gmin once (m = 1: unchanged bits)
        let gmin = f(cx.gmin) / p.m;
        let vert = p.vert.gt(zero);
        let vsc = R::sel(vert, x[X_CP], x[X_BP]);
        let raw_vbe = t * (x[X_BP] - x[X_EP]);
        let raw_vbc = t * (x[X_BP] - x[X_CP]);
        let raw_vbx = t * (x[X_B] - x[X_CP]);
        let raw_vsub = p.ttype * (x[X_S] - vsc);

        // ---- initialization and limiting
        let off = p.off.gt(zero);
        let (vbe, vbc, vbx, vsub, limited) = match cx.init {
            // small signal (bjtload.c MODEINITSMSIG): the OP load's junction voltages, vbx from x
            _ if cx.smsig => (
                st.s0::<R>(S_VBE),
                st.s0::<R>(S_VBC),
                raw_vbx,
                st.s0::<R>(S_VSUB),
                R::M::splat(false),
            ),
            Init::Jct => {
                if cx.uic && cx.phase == Phase::TranOp {
                    // `ic=vbe,vce` with uic (bjtload.c MODEINITJCT & TRANOP & UIC)
                    let hic = p.hic.gt(zero);
                    let vbe0 = t * p.icvbe;
                    let vbc0 = vbe0 - t * p.icvce;
                    let jv = R::sel(off, zero, p.vcrit);
                    (
                        R::sel(hic, vbe0, jv),
                        R::sel(hic, vbc0, zero),
                        R::sel(hic, vbc0, zero),
                        zero,
                        R::M::splat(false),
                    )
                } else {
                    (
                        R::sel(off, zero, p.vcrit),
                        zero,
                        zero,
                        zero,
                        R::M::splat(false),
                    )
                }
            }
            _ => {
                let pred = cx.init == Init::Pred;
                // previous load: state0 within an attempt; the accepted point's at the
                // first iteration of a step (INITTRAN/INITPRED)
                let from_hist = matches!(cx.init, Init::Pred | Init::Tran);
                let (nbe, nbc) = if pred {
                    let xf = f(cx.step.h / cx.step.delta_old[1]);
                    (
                        (one + xf) * st.h::<R>(0, S_VBE) - xf * st.h::<R>(1, S_VBE),
                        (one + xf) * st.h::<R>(0, S_VBC) - xf * st.h::<R>(1, S_VBC),
                    )
                } else {
                    (raw_vbe, raw_vbc)
                };
                let (lbe, l1) = pnjlim(nbe, st.prev::<R>(from_hist, S_VBE), vt, p.vcrit);
                let (lbc, l2) = pnjlim(nbc, st.prev::<R>(from_hist, S_VBC), vt, p.vcrit);
                // Vsub is limited only where the substrate junction has
                // an exponential (ISS != 0). Without it the junction is at most a depletion
                // capacitance (or absent), and the 50 V fallback vcrit limited it anyway: a
                // substrate pinned beyond 50 V (125 V rails) crawled ~0.2 V per iteration and
                // reported noncon at a converged x, so every step ran into the iteration limit
                let hiss = p.iss.eq(zero).not();
                let (lsub, l3) = pnjlim(raw_vsub, st.prev::<R>(from_hist, S_VSUB), vt, p.sub_vcrit);
                let (lsub, l3) = (R::sel(hiss, lsub, raw_vsub), l3.and(hiss));
                let lim = l1.or(l2).or(l3);
                if cx.init == Init::Fix {
                    // `off` devices are held at zero in INITFIX
                    (
                        R::sel(off, zero, lbe),
                        R::sel(off, zero, lbc),
                        R::sel(off, zero, raw_vbx),
                        R::sel(off, zero, lsub),
                        lim.and(off.not()),
                    )
                } else {
                    (lbe, lbc, raw_vbx, lsub, lim)
                }
            }
        };

        // ---- quasi-saturation voltages (bjtload.c: vrci = vbc - vbcx)
        let hqs = p.hqs.gt(zero);
        let (vbcx, lim_cx) = match cx.init {
            _ if cx.smsig => (st.s0::<R>(S_VBCX), R::M::splat(false)),
            Init::Jct => (vbc, R::M::splat(false)),
            _ => {
                let raw = if cx.init == Init::Pred {
                    let xf = f(cx.step.h / cx.step.delta_old[1]);
                    (one + xf) * st.h::<R>(0, S_VBCX) - xf * st.h::<R>(1, S_VBCX)
                } else {
                    t * (x[X_BP] - x[X_CX])
                };
                // FSSPEC-1 also limits the b'-cx junction voltage (its exponential drives the
                // epi current; without it Newton cycles at large reverse collector currents,
                // probe q_quasi); only lanes with RCO
                let from_hist = matches!(cx.init, Init::Pred | Init::Tran);
                let (l, lm) = if hqs.any() {
                    pnjlim(raw, st.prev::<R>(from_hist, S_VBCX), vt, p.vcrit)
                } else {
                    (raw, R::M::splat(false))
                };
                let v = R::sel(hqs, l, raw);
                if cx.init == Init::Fix {
                    (R::sel(off, zero, v), lm.and(hqs).and(off.not()))
                } else {
                    (v, lm.and(hqs))
                }
            }
        };
        let limited = limited.or(lim_cx);
        let vrci = vbc - vbcx;
        // Kull's epi model (ngspice); zero for lanes without RCO (their cx is c')
        let (mut irci, mut irci_r, mut irci_ci, mut irci_cx) = (zero, zero, zero, zero);
        let (mut qbci, mut qbci_ci, mut qbcx, mut qbcx_cx) = (zero, zero, zero, zero);
        if hqs.any() {
            // LTspice evaluates Kull's formula at both signs of vrci (probe q_quasi: ngspice's
            // linear resistor for vrci <= 0 is off by 20x at negative collector voltages)
            let kull = hqs;
            let rci = p.rci;
            if kull.any() {
                let eci = Self::ex(vbc / vt);
                let ecx = Self::ex(vbcx / vt);
                let kbci = (one + p.gepi * eci).sqrt();
                let kbci_v = p.gepi * eci / (f(2.0) * vt * kbci);
                let kbcx = (one + p.gepi * ecx).sqrt();
                let kbcx_v = p.gepi * ecx / (f(2.0) * vt * kbcx);
                let rkp1 = (one + kbci) / (one + kbcx);
                let xvar1 = R::sel(kull, rkp1, one).log();
                // exact derivatives of log((1 + Kbci)/(1 + Kbcx)) (ngspice's Vbci term carries
                // an extra 1/rKp1 factor; Newton Jacobian only)
                let xv_ci = kbci_v / (one + kbci);
                let xv_cx = -kbcx_v / (one + kbcx);
                let vcorr = vt * (kbci - kbcx - xvar1);
                let vcorr_ci = vt * (kbci_v - xv_ci);
                let vcorr_cx = vt * (-kbcx_v - xv_cx);
                let iohm = (vrci + vcorr) / rci;
                let iohm_r = one / rci;
                let quot = one + vrci.abs() / p.vo;
                // d|vrci|/dvrci: the sign (1 at 0, where ngspice never evaluates this form)
                let quot_r = R::sel(vrci.eq(zero), one / p.vo, vrci / (p.vo * vrci.abs()));
                irci = R::sel(kull, iohm / quot + gmin * vrci, irci);
                // LTspice's AC matrix takes the derivative of |vrci| outside the type frame:
                // for pnp devices the 1/(1 + |vrci|/VO) term has the opposite sign (probes
                // devprobe q_qac QC1, ac/ac_bjt_q Q2; npn as the exact Jacobian)
                let qterm = iohm * quot_r / (quot * quot);
                let qterm = if cx.smsig { t * qterm } else { qterm };
                irci_r = R::sel(kull, iohm_r / quot - qterm + gmin, irci_r);
                irci_ci = R::sel(kull, vcorr_ci / rci / quot, irci_ci);
                irci_cx = R::sel(kull, vcorr_cx / rci / quot, irci_cx);
                qbci = R::sel(kull, p.qco * kbci, qbci);
                qbci_ci = R::sel(kull, p.qco * kbci_v, qbci_ci);
                qbcx = R::sel(kull, p.qco * kbcx, qbcx);
                qbcx_cx = R::sel(kull, p.qco * kbcx_v, qbcx_cx);
            }
        }

        // ---- junction currents (exponential at every bias: LTspice)
        // beyond a knee the exponential continues linearly with slope jgmax = 1/gmin
        // (rule 7); knees at +inf without a cap, so those lanes keep their bits
        let ebe = Self::ex(vbe / p.nfvt);
        let kf = vbe.gt(p.kbe);
        let cbe = R::sel(kf, p.ckbe + p.jgmax * (vbe - p.kbe), p.is_be * (ebe - one));
        let gbe = R::sel(kf, p.jgmax, p.is_be * ebe / p.nfvt);
        let hise = p.ise.eq(zero).not();
        let eben = if hise.any() {
            Self::ex(vbe / p.nevt)
        } else {
            one
        };
        let mut cben = R::sel(hise, p.ise * (eben - one), zero);
        let mut gben = R::sel(hise, p.ise * eben / p.nevt, zero);
        gben = gben + gmin;
        cben = cben + gmin * vbe;
        let ebc = Self::ex(vbc / p.nrvt);
        let kr = vbc.gt(p.kbc);
        let cbc = R::sel(kr, p.ckbc + p.jgmax * (vbc - p.kbc), p.is_bc * (ebc - one));
        let gbc = R::sel(kr, p.jgmax, p.is_bc * ebc / p.nrvt);
        let hisc = p.isc.eq(zero).not();
        let ebcn = if hisc.any() {
            Self::ex(vbc / p.ncvt)
        } else {
            one
        };
        let mut cbcn = R::sel(hisc, p.isc * (ebcn - one), zero);
        let mut gbcn = R::sel(hisc, p.isc * ebcn / p.ncvt, zero);
        gbcn = gbcn + gmin;
        cbcn = cbcn + gmin * vbc;
        let hsub = p.hsub.gt(zero);
        let esub = if hsub.any() {
            Self::ex(vsub / p.nsvt)
        } else {
            one
        };
        // LTspice: no substrate junction (and no gmin across it) unless ISS or CJS is non-zero
        // (probes q_dc1, q_sub)
        let ks = vsub.gt(p.ksub);
        let isub = R::sel(
            ks,
            p.cksub + p.jgmax * (vsub - p.ksub),
            p.iss * (esub - one),
        );
        let gsub = R::sel(ks, p.jgmax, p.iss * esub / p.nsvt);
        // substrate gmin (rule 12): the current is gmin/m per unit as at the other
        // junctions (lateral and vertical; probes-3), and so is the Newton conductance
        // (LTspice's DC solution is exact with the substrate held by gmin alone, m up to
        // 100); only the small-signal conductance is gmin per unit, i.e. m-scaled
        let gsmin = if cx.smsig { f(cx.gmin) } else { gmin };
        let cdsub = R::sel(hsub, isub + gmin * vsub, zero);
        let gdsub = R::sel(hsub, gsub + gsmin, zero);

        // ---- base charge
        let q1 = one / (one - p.ivaf * vbc - p.ivar * vbe);
        let roll = p.iikf.eq(zero).not().or(p.iikr.eq(zero).not());
        let (qb, dqbdve, dqbdvc) = if roll.any() {
            let q2 = p.iikf * cbe + p.iikr * cbc;
            let arg = zero.fmax(one + f(4.0) * q2);
            let nkg = p.nkg.gt(zero);
            let anz = arg.eq(zero).not();
            let sq_s = arg.sqrt();
            let sq_p = if nkg.any() { arg.pow(p.nk) } else { sq_s };
            let sqarg = R::sel(anz, R::sel(nkg, sq_p, sq_s), one);
            let qb_r = q1 * (one + sqarg) / f(2.0);
            let dve_s = q1 * (qb_r * p.ivar + p.iikf * gbe / sqarg);
            let dvc_s = q1 * (qb_r * p.ivaf + p.iikr * gbc / sqarg);
            let dve_p = q1 * (qb_r * p.ivar + p.iikf * gbe * f(2.0) * sqarg * p.nk / arg);
            let dvc_p = q1 * (qb_r * p.ivaf + p.iikr * gbc * f(2.0) * sqarg * p.nk / arg);
            let qb_n = q1;
            let dve_n = q1 * qb_n * p.ivar;
            let dvc_n = q1 * qb_n * p.ivaf;
            (
                R::sel(roll, qb_r, qb_n),
                R::sel(roll, R::sel(nkg, dve_p, dve_s), dve_n),
                R::sel(roll, R::sel(nkg, dvc_p, dvc_s), dvc_n),
            )
        } else {
            (q1, q1 * q1 * p.ivar, q1 * q1 * p.ivaf)
        };

        // ---- excess phase (Weil's approximation, backward Euler; transient only)
        let mut cc = zero;
        let mut cex = cbe;
        let mut gex = gbe;
        let cex_now = cbe / qb;
        let (s_cex, s_cexp) = if cx.phase == Phase::Tran {
            let hx = p.xpf.eq(zero).not();
            if hx.any() {
                let hs = f(cx.step.h);
                let a1 = hs / p.xpf;
                let a2 = f(3.0) * a1;
                let a1 = a2 * a1;
                let denom = one + a1 + a2;
                let a3 = a1 / denom;
                let r = f(cx.step.h / cx.step.delta_old[1]);
                let (c1, c2) = (st.h::<R>(0, S_CEX), st.h::<R>(0, S_CEXP));
                let ccx = (c1 * (one + r + a2) - c2 * hs / f(cx.step.delta_old[1])) / denom;
                cc = R::sel(hx, ccx, zero);
                cex = R::sel(hx, cbe * a3, cbe);
                gex = R::sel(hx, gbe * a3, gbe);
                (R::sel(hx, ccx + cex / qb, cex_now), c1)
            } else {
                (cex_now, st.h::<R>(0, S_CEX))
            }
        } else {
            (cex_now, cex_now)
        };

        // ---- dc currents and conductances
        cc = cc + (cex - cbc) / qb - cbc / p.br - cbcn;
        let mut cb = cbe / p.bf + cben + cbc / p.br + cbcn;
        let mut gx = p.rbm + p.rbpi / qb;
        let hirb = p.irb.eq(zero).not();
        if hirb.any() {
            let a1 = (cb / p.irb).fmax(f(1e-9));
            let a2 = (f(-1.0) + (one + f(14.59025) * a1).sqrt()) / f(2.4317) / a1.sqrt();
            let ta = a2.tan();
            let gxi = p.rbm + f(3.0) * p.rbpi * (ta - a2) / a2 / ta / ta;
            gx = R::sel(hirb, gxi, gx);
        }
        gx = R::sel(gx.eq(zero), zero, one / gx);
        let mut gpi = gbe / p.bf + gben;
        let mut gmu = gbc / p.br + gbcn;
        let go = (gbc + (cex - cbc) * dqbdvc / qb) / qb;
        let mut gm = (gex - (cex - cbc) * dqbdve / qb) / qb - go;

        // ---- LTspice breakdown extensions: emitter-base breakdown current and
        // collector-base avalanche multiplication of the collector current
        let hbe = p.hbvbe.gt(zero);
        if hbe.any() {
            let x = -(vbe + p.bvbe);
            let e = Self::ex(x / p.nbvbevt);
            let kb = x.gt(p.kbv);
            let ibv = R::sel(kb, p.ckbv + p.jgmax * (x - p.kbv), p.ibvbe * e);
            let gbv = R::sel(kb, p.jgmax, p.ibvbe * e / p.nbvbevt);
            cb = R::sel(hbe, cb - ibv, cb);
            gpi = R::sel(hbe, gpi + gbv, gpi);
        }
        let hcb = p.hbvcbo.gt(zero);
        if hcb.any() {
            let xv = -vbc * p.ibvcbo;
            let pos = xv.gt(zero).and(hcb);
            let lim = f(1.0 - BV_CLAMP);
            let below = xv.lt(lim);
            let xc = xv.fmin(lim);
            let xn = xc.pow(p.nbvcbo);
            let den = one - xn;
            let mm1 = R::sel(pos, xn / den, zero);
            let dmm = R::sel(
                pos.and(below),
                -(p.ibvcbo * p.nbvcbo * xn / xc / (den * den)),
                zero,
            );
            let ccng = cc + gmin * vbc;
            let iav = mm1 * ccng;
            let a1 = mm1 * (gm + go);
            let a2 = mm1 * (gmin - go - gmu) + dmm * ccng;
            // selects, not `x + 0`: lanes without BVcbo keep their exact bits (-0.0 + 0.0)
            cc = R::sel(hcb, cc + iav, cc);
            cb = R::sel(hcb, cb - iav, cb);
            gm = R::sel(hcb, gm + a1, gm);
            gpi = R::sel(hcb, gpi - a1, gpi);
            gmu = R::sel(hcb, gmu - a2, gmu);
        }

        // ---- charges (TRANOP: charges only; TRAN: integrated)
        let (mut cbcx, mut gbcx) = (zero, zero);
        let mut geqcb = zero;
        let mut gcsub = zero;
        let mut geqbx = zero;
        let mut cqsub = zero;
        let mut cqbx = zero;
        // rounding of the charge currents, for the convergence test
        let mut qn = zero;
        let charged = cx.phase != Phase::DcOp || cx.smsig;
        let (mut qbe, mut qbc, mut qbx, mut qsub) = (zero, zero, zero, zero);
        let (mut cqbe, mut cqbc) = (zero, zero);
        if charged {
            let tf = p.tf;
            let mtf = tf.eq(zero).not().and(vbe.gt(zero));
            let (mut cbe_q, mut gbe_q) = (cbe, gbe);
            if mtf.any() {
                let hxtf = p.xtf.eq(zero).not();
                let hov = p.ovtf.eq(zero).not();
                let hxj = p.xjtf.eq(zero).not();
                let a0 = if hov.any() {
                    R::sel(hov, p.xtf * (vbc * p.ovtf).exp(), p.xtf)
                } else {
                    p.xtf
                };
                let tmp = cbe / (cbe + p.xjtf);
                let aj = a0 * tmp * tmp;
                let argtf = R::sel(hxtf, R::sel(hxj, aj, a0), zero);
                let arg2 = R::sel(hxtf, R::sel(hxj, aj * (f(3.0) - tmp - tmp), a0), zero);
                let arg3 = R::sel(hxtf, cbe * argtf * p.ovtf, zero);
                let cq = cbe * (one + argtf) / qb;
                let gq = (gbe * (one + arg2) - cq * dqbdve) / qb;
                let gcb = tf * (arg3 - cq * dqbdvc) / qb;
                cbe_q = R::sel(mtf, cq, cbe);
                gbe_q = R::sel(mtf, gq, gbe);
                geqcb = R::sel(mtf, gcb, zero);
            }
            // depletion charge with the FC linearization. `k` = the parameter-only factors
            // [pb*cz, 1 - mj, cz/f2, cz*f1, mj/(pb + pb), fcp*fcp] (BjtP::derive); a side no
            // lane selects is not computed (the same operations and selects
            // per lane, hence the same bits)
            let dep = |v: R, cz: R, pb: R, mj: R, fcp: R, f3: R, k: [R; 6]| -> (R, R) {
                let below = v.lt(fcp);
                let lo_side = || {
                    let arg = one - v / pb;
                    // power law only for lanes below FC (safe argument 1 elsewhere: fast path)
                    let lo = below.and(cz.eq(zero).not());
                    let sarg = if lo.any() {
                        R::sel(lo, (-mj * R::sel(lo, arg, one).log()).exp(), one)
                    } else {
                        one
                    };
                    // |1 - M| < 1e-3 (0/0 at M = 1): replaced by `near_charge` below
                    (k[0] * (one - arg * sarg) / k[1], cz * sarg)
                };
                let hi_side = || {
                    let czf2 = k[2];
                    (
                        k[3] + czf2 * (f3 * (v - fcp) + k[4] * (v * v - k[5])),
                        czf2 * (f3 + mj * v / pb),
                    )
                };
                if below.all() {
                    lo_side()
                } else if !below.any() {
                    hi_side()
                } else {
                    let ((q_lo, c_lo), (q_hi, c_hi)) = (lo_side(), hi_side());
                    (R::sel(below, q_lo, q_hi), R::sel(below, c_lo, c_hi))
                }
            };
            let kbe = [
                p.de_pbcz, p.de_omj, p.de_czf2, p.de_czf1, p.de_mj2pb, p.de_fcp2,
            ];
            let (mut qde, capd) = dep(vbe, p.czbe, p.pe, p.xme, p.fcpe, p.f3, kbe);
            let capbe = tf * gbe_q + capd;
            let kbc = [
                p.dc_pbcz, p.dc_omj, p.dc_czf2, p.dc_czf1, p.dc_mj2pb, p.dc_fcp2,
            ];
            let (mut qdc, capd) = dep(vbc, p.czbc, p.pc, p.xmc, p.fcpc, p.f7, kbc);
            let mut capbc = p.tr * gbc + capd;
            let kbx = [
                p.dx_pbcz, p.dc_omj, p.dx_czf2, p.dx_czf1, p.dc_mj2pb, p.dc_fcp2,
            ];
            let capbx;
            (qbx, capbx) = dep(vbx, p.czbx, p.pc, p.xmc, p.fcpc, p.f7, kbx);
            let neg = vsub.lt(zero);
            let sub_lo = || {
                let arg = one - vsub / p.ps;
                let lo = neg.and(p.czsub.eq(zero).not());
                let sarg = if lo.any() {
                    R::sel(lo, (-p.xms * R::sel(lo, arg, one).log()).exp(), one)
                } else {
                    one
                };
                (p.ds_pscz * (one - arg * sarg) / p.ds_omj, p.czsub * sarg)
            };
            let sub_hi = || {
                (
                    vsub * p.czsub * (one + p.xms * vsub / p.ds_2ps),
                    p.czsub * (one + p.xms * vsub / p.ps),
                )
            };
            let capsub;
            (qsub, capsub) = if neg.all() {
                sub_lo()
            } else if !neg.any() {
                sub_hi()
            } else {
                let ((q_lo, c_lo), (q_hi, c_hi)) = (sub_lo(), sub_hi());
                (R::sel(neg, q_lo, q_hi), R::sel(neg, c_lo, c_hi))
            };
            // rare charge terms, behind one test of the flag from `resolve`
            let qrare = p.qrare.gt(zero);
            if qrare.any() {
                // |1 - M| < 1e-3: the well-conditioned depletion charge below FC*VJ
                qde = near_charge(qde, vbe, vbe.lt(p.fcpe), p.pe, p.de_pbcz, p.de_omj);
                qdc = near_charge(qdc, vbc, vbc.lt(p.fcpc), p.pc, p.dc_pbcz, p.dc_omj);
                qbx = near_charge(qbx, vbx, vbx.lt(p.fcpc), p.pc, p.dx_pbcz, p.dc_omj);
                qsub = near_charge(qsub, vsub, neg, p.ps, p.ds_pscz, p.ds_omj);
            }
            qbe = tf * cbe_q + qde;
            qbc = p.tr * cbc + qdc;
            if qrare.any() {
                // quasi-saturation: the epi charge of the b'-c' side adds to the b'-c' charge
                qbc = R::sel(hqs, qbc + qbci, qbc);
                capbc = R::sel(hqs, capbc + qbci_ci, capbc);
            }
            if cx.phase == Phase::Tran {
                // device bypass extras: the charge Jacobian (`geqcb` before its
                // ag0 factor is dqbe/dvbc)
                out.byp[..5].copy_from_slice(&[capbe, geqcb, capbc, capbx, capsub]);
                let ag0 = f(cx.step.ag[0]);
                cqbe = integrate_st(cx.step, qbe, st, S_QBE, S_CQBE);
                gpi = gpi + ag0 * capbe;
                cb = cb + cqbe;
                cqbc = integrate_st(cx.step, qbc, st, S_QBC, S_CQBC);
                gmu = gmu + ag0 * capbc;
                cb = cb + cqbc;
                cc = cc - cqbc;
                geqcb = geqcb * ag0;
                cqsub = integrate_st(cx.step, qsub, st, S_QSUB, S_CQSUB);
                gcsub = ag0 * capsub;
                cqbx = integrate_st(cx.step, qbx, st, S_QBX, S_CQBX);
                geqbx = ag0 * capbx;
                qn = charge_noise(cx.step, qbe, capbe)
                    + charge_noise(cx.step, qbc, capbc)
                    + charge_noise(cx.step, qbx, capbx)
                    + charge_noise(cx.step, qsub, capsub);
                if hqs.any() {
                    let c = integrate_st(cx.step, qbcx, st, S_QBCX, S_CQBCX);
                    cbcx = R::sel(hqs, c, zero);
                    gbcx = R::sel(hqs, ag0 * qbcx_cx, zero);
                }
            } else {
                if cx.smsig {
                    // capacitances dQ/dx at the ITER matrix cells (bjtacld.c: xcpi, xcmu, xcbx,
                    // xcsub, xcmcb, xcbcx)
                    let gcb = geqcb;
                    let gq = R::sel(hqs, qbcx_cx, zero);
                    let a = [
                        capbx,
                        zero,
                        zero,
                        capbc + capbx,
                        capbe + capbc + gcb + gq,
                        capbe,
                        -capbc,
                        zero,
                        -capbc - gcb,
                        -capbe,
                        gcb,
                        -capbe - gcb,
                        capsub,
                        capsub,
                        -capsub,
                        -capsub,
                        -capbx,
                        -capbx,
                        gq,
                        zero,
                        -gq,
                        zero,
                        -gq,
                    ];
                    for (o, v) in out.ac.iter_mut().zip(a) {
                        *o = p.m * v;
                    }
                }
                geqcb = zero;
            }
        }

        // ---- FSSPEC-2 S1: on the load at x1, every stamped current against the
        // previous load's linearization (state0 still holds it): the collector and base currents
        // (DC, breakdown, excess phase, the integrated b-e and b-c charges, geqcb), the external
        // b-c charge current, the substrate current (diode + charge) and the base resistor
        // current (gx is not linearized: its change times the voltage). Quasi-saturation lanes
        // are not checked (they fail).
        let geqsub = gcsub + gdsub;
        let isubt = cdsub + cqsub;
        let vbb = t * (x[X_B] - x[X_BP]);
        // ---- convergence test (CONVFAIL, FLOAT only; FSSPEC-1 fix as
        // the diode/MOS1/VDMOS): the linearization residual of the collector and
        // base currents (incl. charges, excess phase and geqcb): the previous load's
        // linearization (state0 on entry) at this load's limited junction voltages against this
        // load's own currents, `|chat - c| <= reltol*max(|chat|, |c|) + abstol` (bjtconv.c's
        // cchat/cbhat). It was `|chat - c_prev|`, i.e. `|g*dv|` over the previous Newton update
        // (SPICE3's bypass criterion, one update late), which held every conducting transistor
        // one iteration longer than its own residual needs.
        let rt = f(cx.reltol);
        let at = f(cx.abstol);
        let s0 = |k: usize| st.s0::<R>(k);
        let dvbe = vbe - s0(S_VBE);
        let dvbc = vbc - s0(S_VBC);
        let cchat = s0(S_CC) + (s0(S_GM) + s0(S_GO)) * dvbe - (s0(S_GO) + s0(S_GMU)) * dvbc;
        let cbhat = s0(S_CB) + s0(S_GPI) * dvbe + (s0(S_GMU) + s0(S_GEQCB)) * dvbc;
        // Every other stamped nonlinear current is in the residual too: the
        // b-c' charge current outside the base resistance (cqbx), the substrate junction
        // (isubt, incl. its gmin) and the bias-modulated base resistance (gx*vbb, RBM/IRB).
        // Without them a forward substrate junction (lateral substrate at b') or a modulated
        // rb was accepted on the node test alone, 2 % off LTspice in dc_bjt_gsub2.
        // Each extra term is masked to the lanes where that current is nonlinear (a substrate
        // junction: ISS or CJS; RB modulated: RBM != RB or IRB; b-c' charge outside rb: XCJC < 1,
        // transient only); elsewhere it is linear and its residual is roundoff, far below the
        // tolerance. The masks keep lanes independent; `any()` only skips work.
        let bxhat = s0(S_CQBX) + s0(S_GEQBX) * (vbx - s0(S_VBX));
        let subhat = s0(S_ISUBT) + s0(S_GEQSUB) * (vsub - s0(S_VSUB));
        let rb_now = gx * vbb;
        let rb_hat = s0(S_GX) * vbb;
        let convfail = if cx.init == Init::Float {
            let resid = |now: R, pred: R| {
                (now - pred)
                    .abs()
                    .gt(rt * now.abs().fmax(pred.abs()) + at + qn)
            };
            let mut fail = resid(cc, cchat).or(resid(cb, cbhat));
            let hsub = p.hsub.gt(zero);
            if hsub.any() {
                fail = fail.or(resid(isubt, subhat).and(hsub));
            }
            let rbmod = p.rbpi.eq(zero).not().or(p.irb.eq(zero).not());
            if rbmod.any() {
                fail = fail.or(resid(rb_now, rb_hat).and(rbmod));
            }
            let hbx = p.czbx.eq(zero).not();
            if cx.phase == Phase::Tran && hbx.any() {
                fail = fail.or(resid(cqbx, bxhat).and(hbx));
            }
            fail
        } else {
            R::M::splat(false)
        };
        if cx.lin_check && cx.phase == Phase::Tran && cx.init == Init::Float {
            let bad = |now: R, prev: R, pred: R| {
                (now - pred).abs().gt(rt * now.abs().fmax(prev.abs()) + at)
            };
            out.lin_fail = bad(cc, s0(S_CC), cchat)
                .or(bad(cb, s0(S_CB), cbhat))
                .or(bad(cqbx, s0(S_CQBX), bxhat))
                .or(bad(isubt, s0(S_ISUBT), subhat))
                .or(bad(rb_now, rb_hat, rb_hat))
                .or(hqs);
        }

        // ---- save the load
        st.set(S_GEQCB, geqcb);
        st.set(S_VBX, vbx);
        st.set(S_GEQBX, geqbx);
        st.set(S_ISUBT, isubt);
        st.set(S_GEQSUB, geqsub);
        st.set(S_GX, gx);
        st.set(S_VBE, vbe);
        st.set(S_VBC, vbc);
        st.set(S_VSUB, vsub);
        st.set(S_CC, cc);
        st.set(S_CB, cb);
        st.set(S_GPI, gpi);
        st.set(S_GMU, gmu);
        st.set(S_GM, gm);
        st.set(S_GO, go);
        st.set(S_QBE, qbe);
        st.set(S_CQBE, cqbe);
        st.set(S_QBC, qbc);
        st.set(S_CQBC, cqbc);
        st.set(S_QBX, qbx);
        st.set(S_CQBX, cqbx);
        st.set(S_QSUB, qsub);
        st.set(S_CQSUB, cqsub);
        st.set(S_CEX, s_cex);
        st.set(S_CEXP, s_cexp);
        st.set(S_VBCX, vbcx);
        st.set(S_VRCI, vrci);
        st.set(S_QBCX, qbcx);
        st.set(S_CQBCX, cbcx);

        // ---- stamp (bjtload.c), times M
        let ceqsub = p.ttype * (cqsub + cdsub - vsub * geqsub);
        let ceqbx = t * (cqbx - vbx * geqbx);
        let ceqbe = t * (cc + cb - vbe * (gm + go + gpi) + vbc * (go - geqcb));
        let ceqbc = t * (-cc + vbe * (gm + go) - vbc * (gmu + go));
        // quasi-saturation current cx -> c' and the epi charge current b' -> cx (companion
        // form i - g*v; ngspice stamps the bare charge current)
        let rhs_ci = t * (irci - irci_r * vrci - irci_ci * vbc - irci_cx * vbcx);
        let ceqbcx = t * (cbcx - gbcx * vbcx);
        let m = p.m;
        let mut v = [
            gx + geqbx,
            -gx,
            -gx,
            R::sel(hqs, gmu + go + geqbx + irci_r + irci_ci, gmu + go + geqbx),
            R::sel(hqs, gx + gpi + gmu + geqcb + gbcx, gx + gpi + gmu + geqcb),
            gpi + gm + go,
            R::sel(hqs, -gmu + gm - irci_ci - irci_cx, -gmu + gm),
            -gm - go,
            -gmu - geqcb,
            -gpi,
            -go + geqcb,
            -gpi - gm - geqcb,
            geqsub,
            geqsub,
            -geqsub,
            -geqsub,
            -geqbx,
            -geqbx,
            irci_r - irci_cx + gbcx,
            -irci_r - irci_ci,
            irci_ci + irci_cx - gbcx,
            -irci_r + irci_cx,
            -gbcx,
            -ceqbx,
            R::sel(hqs, ceqbx + ceqbc + rhs_ci, ceqbx + ceqbc),
            ceqsub,
            R::sel(hqs, -ceqbe - ceqbc - ceqbcx, -ceqbe - ceqbc),
            ceqbe,
            -ceqsub,
            -rhs_ci + ceqbcx,
        ];
        if cx.smsig {
            // excess phase (PTF): the vbe transconductance gm + go is delayed by e^{-jw td}
            // (bjtacld.c; probe ac/ac_bjt_ptf): it leaves G here and comes back per frequency
            // in `ac_freq`
            let gmo = gm + go;
            let hx = p.xpf.eq(zero).not();
            v[5] = R::sel(hx, v[5] - gmo, v[5]);
            v[6] = R::sel(hx, v[6] - gmo, v[6]);
            v[7] = R::sel(hx, v[7] + gmo, v[7]);
            v[11] = R::sel(hx, v[11] + gmo, v[11]);
            out.fd[0] = m * gmo;
        }
        // the m-scaled cells written straight into the output (no stack
        // temporary + copy, which cost a 480-byte memcpy per pair on M4); the row sums below
        // read them back from there (same values)
        let cells = &mut out.cells[..v.len()];
        for (o, &val) in cells.iter_mut().zip(&v) {
            *o = m * val;
        }
        let cells: &[R] = cells;

        // ---- terminal currents at the iterate (into C, B, E, S): row sums of the stamp (local
        // arrays: constant indices, no bounds check per cell)
        let xv: [R; 9] = [x[0], x[1], x[2], x[3], x[4], x[5], x[6], x[7], vsc];
        let mut row = [zero; 9];
        // unrolled with literal cell indices: the rows and columns are
        // constants, so the sums stay in registers; the same operations in cell order as the
        // loops over ITER_CELLS and RHS_ROWS
        macro_rules! acc {
            ($($k:literal)*) => {$({
                let (r, c) = ITER_CELLS[$k];
                row[r] = row[r] + cells[$k] * xv[c];
            })*};
        }
        acc!(0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22);
        macro_rules! rhs {
            ($($k:literal)*) => {$({
                let r = RHS_ROWS[$k];
                row[r] = row[r] - cells[RHS0 + $k];
            })*};
        }
        rhs!(0 1 2 3 4 5 6);
        const _: () = assert!(ITER_CELLS.len() == 23 && RHS_ROWS.len() == 7);
        let hrc = p.gc.eq(zero).not();
        let hre = p.ge.eq(zero).not();
        let hrb = p.rbpi.eq(zero).not().or(p.rbm.eq(zero).not());
        let ic_rc = m * p.gc * (x[X_C] - x[X_CX]);
        // without RC the collector terminal is cx (and c' as well without RCO)
        let ic_dev = row[X_CX] + R::sel(hqs, zero, row[X_CP] + R::sel(vert, row[X_SC], zero));
        st.set(S_IC, R::sel(hrc, ic_rc, ic_dev));
        let ib_dev = row[X_B] + row[X_BP] + R::sel(vert, zero, row[X_SC]);
        st.set(S_IB, R::sel(hrb, row[X_B], ib_dev));
        st.set(S_IE, R::sel(hre, m * p.ge * (x[X_E] - x[X_EP]), row[X_EP]));
        st.set(S_IS, row[X_S]);

        out.cross[0] = vbe - p.vcrit;
        out.cross[1] = vbc - p.vcrit;
        (limited, convfail)
    }
}

pub struct BjtKind;

impl DeviceKind for BjtKind {
    fn key(&self) -> &'static str {
        "lt:model:BJT"
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Bjt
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
            let p = resolve(cx.circuit(), i, run.temp, run.tnom, run.gmin)?;
            let terms = cx.circuit().instances[i as usize].terminals.clone();
            let (c, b, e) = (terms[0], terms[1], terms[2]);
            let s = terms.get(3).copied().unwrap_or(fs_ir::GROUND);
            // c' after RC (ngspice collCX) and, with RCO, the inner collector after the epi
            // resistance; without RCO both are the same node
            let cxn = if p.gc != 0.0 {
                cx.internal(i, "c'", UnknownKind::Internal)
            } else {
                c
            };
            let cp = if p.hqs != 0.0 {
                cx.internal(i, "ci", UnknownKind::Internal)
            } else {
                cxn
            };
            let bp = if p.rbpi != 0.0 || p.rbm != 0.0 {
                cx.internal(i, "b'", UnknownKind::Internal)
            } else {
                b
            };
            let ep = if p.ge != 0.0 {
                cx.internal(i, "e'", UnknownKind::Internal)
            } else {
                e
            };
            let nodes = vec![c, b, e, s, cp, bp, ep, cxn];
            let sc = if p.vert != 0.0 { cp } else { bp };
            let u = |n: usize| if n == X_SC { sc } else { nodes[n] };
            let mut const_cells = vec![DISCARD; 8];
            for (k, &(r, cc)) in CONST_CELLS.iter().enumerate() {
                let need = if k < 4 { p.gc != 0.0 } else { p.ge != 0.0 };
                if need {
                    const_cells[k] = cx.matrix(i, u(r), u(cc), Class::Const);
                }
            }
            let mut iter_cells = Vec::with_capacity(24);
            for &(r, cc) in &ITER_CELLS {
                iter_cells.push(cx.matrix(i, u(r), u(cc), Class::Iter));
            }
            for &r in &RHS_ROWS {
                iter_cells.push(cx.rhs(i, u(r), Class::Iter));
            }
            let st = cx.states(i, N_STATES as u32);
            let has_q = p.czbe != 0.0 || p.tf != 0.0 || p.czbc != 0.0 || p.tr != 0.0;
            if has_q {
                cx.charge(i, st + S_QBE as u32, st + S_CQBE as u32);
                cx.charge(i, st + S_QBC as u32, st + S_CQBC as u32);
            }
            if p.czbx != 0.0 {
                cx.charge(i, st + S_QBX as u32, st + S_CQBX as u32);
            }
            if p.czsub != 0.0 {
                cx.charge(i, st + S_QSUB as u32, st + S_CQSUB as u32);
            }
            if p.hqs != 0.0 && p.qco != 0.0 {
                cx.charge(i, st + S_QBCX as u32, st + S_CQBCX as u32);
            }
            let dec = vec![cx.crossing(i), cx.crossing(i)];
            // AC currents: the cells of the DC terminal-current formula (eval), so that
            // terminals sharing a node (substrate tied to the emitter, ...) stay apart
            let rows = |rs: &[usize], sg: f64| -> Vec<(Class, CellId, f64)> {
                let it = ITER_CELLS.iter().map(|&(r, _)| r).chain(RHS_ROWS);
                it.zip(&iter_cells)
                    .filter(|(r, c)| rs.contains(r) && **c != DISCARD)
                    .map(|(_, c)| (Class::Iter, *c, sg))
                    .collect()
            };
            let konst = |ks: [usize; 2]| -> Vec<(Class, CellId, f64)> {
                ks.iter()
                    .map(|&k| (Class::Const, const_cells[k], 1.0))
                    .filter(|c| c.1 != DISCARD)
                    .collect()
            };
            let (vert, hqs) = (p.vert != 0.0, p.hqs != 0.0);
            let ac_ic = if p.gc != 0.0 {
                konst([0, 1])
            } else {
                let mut r = vec![X_CX];
                if !hqs {
                    r.push(X_CP);
                    if vert {
                        r.push(X_SC);
                    }
                }
                rows(&r, 1.0)
            };
            let ac_ib = if p.rbpi != 0.0 || p.rbm != 0.0 {
                rows(&[X_B], 1.0)
            } else if vert {
                rows(&[X_B, X_BP], 1.0)
            } else {
                rows(&[X_B, X_BP, X_SC], 1.0)
            };
            let ac_ie = if p.ge != 0.0 {
                konst([4, 5])
            } else {
                rows(&[X_EP], 1.0)
            };
            // LTspice reports Is exactly when the substrate junction exists (ISS or CJS, also
            // for 3-terminal devices: probes devprobe q_sub, ac/ac_bjt Q1); in AC it is minus
            // the substrate junction's own row (the substrate node may be ground or shared)
            let hsub = p.hsub != 0.0;
            let mut probes = vec![("Ic", S_IC), ("Ib", S_IB)];
            let mut ac_cells = vec![ac_ic, ac_ib];
            let mut terms = vec![c, b];
            if hsub {
                probes.push(("Is", S_IS));
                // the junction's side on ground (vertical, collector grounded, no RC): its
                // substrate row, the same current (the junction stamp is symmetric)
                let is_cells = rows(&[X_SC], -1.0);
                ac_cells.push(if is_cells.is_empty() && s != fs_ir::GROUND {
                    rows(&[X_S], 1.0)
                } else {
                    is_cells
                });
                terms.push(s);
            }
            probes.push(("Ie", S_IE));
            ac_cells.push(ac_ie);
            terms.push(e);
            // a terminal on ground has its cells discarded: its current is minus the other
            // terminals' rows of the (conservative) intrinsic stamp (C: cx, c' and a vertical
            // substrate junction's side; B: b, b' and a lateral one's; E: e'; S: s; the RC/RB/
            // RE stamps sum to zero on their own, internal rows to zero at the solution); valid
            // only if every other current-carrying terminal is off ground, else no value (NaN).
            // Accuracy: the roundoff of the remaining rows' largest term (a b'c' junction at the
            // 1/gmin cap would leave ~eps*1e12 A; small signal)
            let (sc_c, sc_b) = if vert {
                (&[X_SC][..], &[][..])
            } else {
                (&[][..], &[X_SC][..])
            };
            let group = |pr: &str| -> Vec<usize> {
                match pr {
                    "Ic" => [&[X_CX, X_CP][..], sc_c].concat(),
                    "Ib" => [&[X_B, X_BP][..], sc_b].concat(),
                    "Is" => vec![X_S],
                    _ => vec![X_EP],
                }
            };
            let g = fs_ir::GROUND;
            let fills: Vec<_> = (0..probes.len())
                .filter(|&k| {
                    ac_cells[k].is_empty()
                        && terms[k] == g
                        && terms.iter().enumerate().all(|(j, &t)| j == k || t != g)
                })
                .map(|k| {
                    let mut rest: Vec<usize> = probes
                        .iter()
                        .enumerate()
                        .filter(|&(j, _)| j != k)
                        .flat_map(|(_, (pr, _))| group(pr))
                        .collect();
                    // the substrate junction's two rows sum to zero exactly: unless one of them
                    // is the probed terminal's, leave both out (a forward substrate junction at
                    // the 1/gmin cap carries 1e12 A that would cancel to roundoff: q_ac Qg1b)
                    let own = group(probes[k].0);
                    if !own.contains(&X_SC) && !own.contains(&X_S) {
                        rest.retain(|r| *r != X_SC && *r != X_S);
                    }
                    (k, rows(&rest, -1.0))
                })
                .collect();
            for (k, v) in fills {
                ac_cells[k] = v;
            }
            // a terminal on node 0 with another current-carrying one (the fill above
            // needs all others off ground): its own rows of the intrinsic stamp, the same
            // groups (behind RC/RB/RE the current through them: KCL at the internal nodes)
            let ac_stamp = (0..probes.len())
                .map(|k| {
                    if crate::devlanes::group::ground_shared(&terms, k, |_| true) {
                        let own = group(probes[k].0);
                        crate::devlanes::group::own_stamp_rows(&ITER_CELLS, u, &own, 1.0)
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
                probes,
            });
            ps.push(p);
        }
        if lanes.is_empty() {
            return Ok(None);
        }
        debug_assert_eq!(lanes.len(), insts.len(), "one lane per instance");
        Ok(Some(Box::new(
            LaneGroup::<Bjt>::new(lanes, ps, run).group_insts(cx.group_insts()),
        )))
    }
}

/// For tests: lane-generic DC evaluation helper count (keeps `Mask` in use for kernels).
#[allow(dead_code)]
fn _mask_use<M: Mask>(m: M) -> bool {
    m.any()
}
