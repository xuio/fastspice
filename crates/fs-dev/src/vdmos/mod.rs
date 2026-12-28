//! LTspice VDMOS (`M` + `VDMOS` model), established by the probe decks
//! `tests/decks/devprobe/vd_*.net`.
//!
//! Topology (n-channel; pchan mirrors every voltage and current with `typ = -1`):
//! - `D -Rd- d'`, `S -Rs- s'`, `G -Rg- g'` (internal nodes only when the resistance is > 0);
//! - channel `d' -> s'` (square law with mtriode, lambda on |Vds|, ksubthres softplus), in
//!   parallel `Rds` and a `gmin` conductance (`d'`-`s'`);
//! - Cgs linear `g'`-`s'`; Cgd nonlinear charge `g'`-`d'`;
//! - body diode anode `S -Rb- b'`, cathode the EXTERNAL drain `D` (LTspice junction diode with
//!   breakdown, depletion and transit-time charge).
//!
//! The channel equations, the Cgd(vgd) capacitance function and the softplus subthreshold form
//! follow ngspice's VDMOS (src/spicelib/devices/vdmos, itself written after LTspice's
//! documentation), checked against LTspice probes (notice for that part below).

// ngspice notice:
//   Copyright 1985 - 2018, Regents of the University of California and others (ngspice; VDMOS:
//   2018 Holger Vogt, 2020 Dietmar Warning). Redistribution and use in source and binary forms,
//   with or without modification, are permitted provided that the following conditions are met:
//   1. Redistributions of source code must retain the above copyright notice, this list of
//   conditions and the following disclaimer. 2. Redistributions in binary form must reproduce
//   the above copyright notice, this list of conditions and the following disclaimer in the
//   documentation and/or other materials provided with the distribution. 3. Neither the name of
//   the copyright holder nor the names of its contributors may be used to endorse or promote
//   products derived from this software without specific prior written permission. THIS
//   SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR
//   IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY
//   AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER
//   OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
//   CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
//   SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
//   THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR
//   OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
//   POSSIBILITY OF SUCH DAMAGE.

use fs_ir::{InstId, InstKind, Value};
use fs_spec::limit::vcrit;

use crate::api::{Decline, DeviceKind, Group, PlanCx};
use crate::diode::{BOLTZ, CHARGE, CTOK, DiodeParams, REFTEMP};
use crate::params;

mod kernel;
mod subthres;
#[cfg(test)]
mod tests;

/// Numeric model parameters (must be numbers when given).
const NUMERIC: &[&str] = &[
    "vto",
    // alias of vto; the last of vto/vt0 given wins (probe vd_px2_dc MH)
    "vt0",
    // Kp *= W/L, both default 100u (probe vd_px2_dc)
    "l",
    "w",
    // temperature: Kp(T) = Kp*(T/Tnom)^bex (default -1.5); vtotc given: Vto(T) = Vto +
    // vtotc*(T - Tnom) instead of the phi law; R(T) = R*(1 + tr1*dT + tr2*dT^2) for Rd/Rs/Rb
    // (probes vd_px2_temp, vd_px2_body85)
    "bex",
    "vtotc",
    "trd1",
    "trd2",
    "trs1",
    "trs2",
    "trb1",
    "trb2",
    "kp",
    "phi",
    "lambda",
    "mtriode",
    "ksubthres",
    "theta",
    "rd",
    "rs",
    "rg",
    "rds",
    "rb",
    "cjo",
    "cgs",
    "cgso",
    "cgdmin",
    "cgdmax",
    "a",
    "is",
    "n",
    "vj",
    "m",
    "fc",
    "tt",
    "bv",
    "ibv",
    "nbv",
    "eg",
    "xti",
    "tnom",
    "kf",
    "af",
    // noise-equation selectors: no effect outside `.noise` (raw files bitwise identical in
    // `.op`/`.tran`, probes tests/decks/front/fe2/misc/vd_nlev)
    "nlev",
    "gdsnoi",
];
/// Data-sheet metadata: no effect on the simulation (any value type). `noiseless` (bare flag)
/// only removes the noise sources and columns (bitwise identical `.op`/`.tran`, probe
/// fe2/misc/vd_noiseless; `.noise` probe nz_vdnl).
const META: &[&str] = &["vds", "ron", "qg", "mfg", "noiseless"];
/// Thermal-network parameters (`RthetaJA`, `Imult`, the Foster/Cauer ladder `R1`..`R6`,
/// `C1`..`C6`): no effect on a 3- or 4-node instance, which has no thermal nodes (LTspice
/// 17.2.4 probes devprobe/vdmos_rth_dc/_tran: every terminal current within 1e-14 (DC) and
/// 6e-12 (transient) of its span of the same device without them, at up to 36 W with
/// RthetaJA=50). `Iexponent` likewise: with that network and Imult, values .5, 2 and 4
/// give results bitwise equal to the same device without it (DC sweep and transient, 3 and 4
/// nodes; probe devprobe/vdmos_iexp_tran). LTspice 17.2.4 rejects a 5-node VDMOS
/// ("only a level 9 B3SOI can have 5 nodes"), so these parameters never act there. Numeric
/// only; instances with more nodes decline (`lt:model:VDMOS:terminals`).
const THERMAL: &[&str] = &[
    "rthetaja",
    "imult",
    "iexponent",
    "r1",
    "r2",
    "r3",
    "r4",
    "r5",
    "r6",
    "c1",
    "c2",
    "c3",
    "c4",
    "c5",
    "c6",
];
/// Thermal attributes on the element card: LTspice 17.2.4 ignores them (probe
/// ltcards/vd_thermal: the operating point is the one without them).
const THERMAL_KEYS: &[&str] = &[
    "tambient",
    "rthetaja",
    "cheatsink",
    "imult",
    "iexponent",
    "c1",
    "c2",
    "c3",
    "c4",
    "c5",
    "c6",
    "r1",
    "r2",
    "r3",
    "r4",
    "r5",
    "r6",
];

/// Channel-type flags.
const FLAGS: &[&str] = &["nchan", "pchan", "oneway"];

/// Resolved per-instance VDMOS constants (the scalar spec function's parameters).
#[derive(Clone, Debug, PartialEq)]
pub struct VdmosParams {
    /// +1 nchan, -1 pchan.
    pub typ: f64,
    /// Internal threshold `typ * Vto`.
    pub vto: f64,
    /// `Kp * m`.
    pub beta: f64,
    pub lambda: f64,
    pub mtr: f64,
    /// Subthreshold slope voltage (0 = sharp square law).
    pub ksub: f64,
    /// Mobility degradation: `Kp/(1 + theta*vgst)` (0 = none).
    pub theta: f64,
    /// `oneway`: no channel conduction in inverse mode (vds < 0); probe vd_dc_pchan.
    pub oneway: bool,
    /// Series conductances `m / R` (0 = no internal node).
    pub gd: f64,
    pub gs: f64,
    pub gg: f64,
    pub gb: f64,
    /// `m / Rds` (0 = none).
    pub grds: f64,
    /// `Cgs * W * m` (linear; W only when given).
    pub cgs: f64,
    /// Cgd(v) = s*tanh(a v) + y (v > 0), s*atan(a v) + y (v <= 0); s, y scaled by m.
    pub cgd_s: f64,
    pub cgd_y: f64,
    pub a: f64,
    /// Body diode (LTspice junction diode; `gspr` unused: Rb is `gb`).
    pub dio: DiodeParams,
}

impl VdmosParams {
    pub fn has_cgd(&self) -> bool {
        self.cgd_s != 0.0 || self.cgd_y != 0.0
    }
    pub fn has_qd(&self) -> bool {
        self.dio.czero != 0.0 || self.dio.tt != 0.0
    }
}

/// Channel evaluation result (mode-normalized: `cdrain >= 0` flows from the effective drain to
/// the effective source).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Chan {
    pub cdrain: f64,
    pub gm: f64,
    pub gds: f64,
    /// Effective overdrive (after the subthreshold softplus).
    pub vgst: f64,
    /// `mtriode * Vds`.
    pub vdss: f64,
}

/// Body diode DC current and conductance at `vd` (internal sign, without gmin): the LTspice
/// junction diode of `crate::diode::junction` (same operation order), except that for pchan
/// LTspice adds the breakdown term with the opposite sign (probe vd_dc_pchan: `I_p(-v) -
/// (-I_n(v)) = 2*IBV*exp((|v| - BV)/vt)` beyond BV).
///
/// Both terms continue linearly beyond the diode's conductance cap (`crate::diode::JCap`; the
/// pchan breakdown term with its sign: probe vd_dcap).
pub fn body_junction(p: &VdmosParams, vd: f64) -> (f64, f64) {
    let d = &p.dio;
    let c = &d.cap;
    let e = fs_libm::exp(vd / d.vte);
    let (mut cd, mut gd) = if vd > c.vkf {
        (c.ckf + c.gmax * (vd - c.vkf), c.gmax)
    } else {
        (d.csat * (e - 1.0), d.csat * e / d.vte)
    };
    if let Some(bv) = d.tbv {
        let x = -(bv + vd);
        let (eb, gb) = if x > c.xkb {
            (c.ckb + c.gmax * (x - c.xkb), c.gmax)
        } else {
            let eb = d.ibv * fs_libm::exp(x / d.vtb);
            (eb, eb / d.vtb)
        };
        if p.typ < 0.0 {
            cd += eb;
            gd -= gb;
        } else {
            cd -= eb;
            gd += gb;
        }
    }
    (cd, gd)
}

/// A non-conducting channel (`oneway` in inverse mode).
const OFF: Chan = Chan {
    cdrain: 0.0,
    gm: 0.0,
    gds: 0.0,
    vgst: 0.0,
    vdss: 0.0,
};

/// Channel current at mode-normalized `vgs` (gate to effective source) and `vds >= 0`.
///
/// `vgst = Vgs - Vto`, with ksubthres `k > 0` replaced by `k*ln(1 + exp(vgst/k))` (computed as
/// `k*(max(u,0) + log1p(exp(-|u|)))`, `u = vgst/k`), else `max(vgst, 0)`;
/// saturation (`vgst <= mtr*Vds`): `Id = Kp/2 * vgst^2 * (1 + lambda*Vds)`;
/// linear: `Id = Kp * (1 + lambda*Vds) * mtr*Vds * (vgst - mtr*Vds/2)`.
pub fn channel(p: &VdmosParams, vgs: f64, vds: f64) -> Chan {
    let x = vgs - p.vto;
    let (vgst, dvgst) = if p.ksub > 0.0 {
        let u = x / p.ksub;
        let e = fs_libm::exp(-u.abs());
        let sp = fs_spec::fmax(u, 0.0) + fs_libm::log1p(e);
        let sig = if u >= 0.0 {
            1.0 / (1.0 + e)
        } else {
            e / (1.0 + e)
        };
        (p.ksub * sp, sig)
    } else if x > 0.0 {
        (x, 1.0)
    } else {
        (0.0, 0.0)
    };
    let vdss = vds * p.mtr;
    let t0 = 1.0 + p.lambda * vds;
    let betap = p.beta * t0;
    let c = if vgst <= vdss {
        Chan {
            cdrain: betap * vgst * vgst * 0.5,
            gm: betap * vgst * dvgst,
            gds: 0.5 * p.beta * p.lambda * vgst * vgst,
            vgst,
            vdss,
        }
    } else {
        let w = vgst - 0.5 * vdss;
        Chan {
            cdrain: betap * vdss * w,
            gm: betap * vdss * dvgst,
            gds: p.beta * p.lambda * vdss * w + betap * p.mtr * (vgst - vdss),
            vgst,
            vdss,
        }
    };
    if p.theta > 0.0 {
        theta_scale(p.theta, c, dvgst)
    } else {
        c
    }
}

/// Mobility degradation `Kp/(1 + theta*vgst)` applied to a channel result: `f = 1/(1 +
/// theta*vgst)` depends on vgst only, so `Id*f`, `gds*f`, `gm*f - Id*theta*dvgst*f^2`.
#[inline(always)]
pub fn theta_scale(theta: f64, c: Chan, dvgst: f64) -> Chan {
    let f = 1.0 / (1.0 + theta * c.vgst);
    Chan {
        cdrain: c.cdrain * f,
        gm: c.gm * f - c.cdrain * theta * dvgst * f * f,
        gds: c.gds * f,
        ..c
    }
}

/// Gate-drain charge and capacitance at `vgd` (internal sign): the integral from 0 of
/// `Cgd(v) = s*tanh(a v) + y` (v > 0) / `s*atan(a v) + y` (v <= 0).
pub fn cgd_charge(p: &VdmosParams, vgd: f64) -> (f64, f64) {
    let (s, y, a) = (p.cgd_s, p.cgd_y, p.a);
    if a == 0.0 {
        return (y * vgd, y);
    }
    let x = a * vgd;
    if vgd > 0.0 {
        // ln(cosh x) = x - ln 2 + log1p(exp(-2x)) (x > 0, no overflow)
        let lncosh = x - std::f64::consts::LN_2 + fs_libm::log1p(fs_libm::exp(-2.0 * x));
        (s / a * lncosh + y * vgd, s * fs_libm::tanh(x) + y)
    } else {
        let at = fs_libm::atan(x);
        let q = s * (vgd * at - fs_libm::log1p(x * x) / (2.0 * a)) + y * vgd;
        (q, s * at + y)
    }
}

fn decline(key: impl Into<String>, i: InstId, msg: impl Into<String>) -> Decline {
    Decline::new(key, Some(i), msg)
}

/// Resolve model + instance parameters (`temp_c`, `tnom_c`: run temperatures in °C).
pub fn resolve(
    ir: &fs_ir::Circuit,
    i: InstId,
    temp_c: f64,
    tnom_c: f64,
    gmin: f64,
) -> Result<VdmosParams, Decline> {
    let inst = &ir.instances[i as usize];
    let mp = params::model_params(ir, inst);
    let mut typ = 1.0;
    let mut oneway = false;
    for p in mp {
        let k = p.key.as_str();
        if NUMERIC.contains(&k) || THERMAL.contains(&k) {
            if !matches!(p.value, Value::Num(_)) {
                return Err(decline(
                    format!("lt:model:VDMOS:param:{k}:nonnumeric"),
                    i,
                    format!("VDMOS model parameter `{k}` is not a number"),
                ));
            }
        } else if FLAGS.contains(&k) {
            match k {
                "pchan" => typ = -1.0,
                "nchan" => typ = 1.0,
                _ => oneway = true,
            }
        } else if k == "subthres" {
            if !matches!(p.value, Value::Num(_)) {
                return Err(decline(
                    "lt:model:VDMOS:param:subthres:nonnumeric",
                    i,
                    "VDMOS model parameter `subthres` is not a number",
                ));
            }
            // ksubthres given: subthres has no effect, either order (probe vd_sub_dc MJ/MK).
            // Alone: a softplus width measured from LTspice (`subthres::width`)
            // applied below.
        } else if !META.contains(&k) {
            // includes the temperature coefficients not in NUMERIC (tcv, ...) and rq, vq
            return Err(decline(
                format!("lt:model:VDMOS:param:{k}"),
                i,
                format!("VDMOS model parameter `{k}`"),
            ));
        }
    }
    // `noiseless` is a bare flag (stored as 1); other values are not probed
    if params::num(mp, "noiseless").is_some_and(|v| v != 1.0) {
        return Err(decline(
            "lt:model:VDMOS:param:noiseless:value",
            i,
            "VDMOS `noiseless` with a value",
        ));
    }
    params::check_known(inst, i, THERMAL_KEYS, "lt:inst:M")?;
    let g = |k: &str, d: f64| params::num(mp, k).unwrap_or(d);
    let t = inst.temp.unwrap_or(temp_c);
    let tnom = g("tnom", tnom_c);
    let m = inst.m;
    let bad = |what: &str| decline("lt:model:VDMOS:value", i, format!("VDMOS: {what}"));
    if !(m > 0.0 && m.is_finite()) {
        return Err(bad("multiplicity m must be > 0"));
    }
    // series resistances at T: R*(1 + tc1*dT + tc2*dT^2) when a coefficient is given and
    // T != Tnom (probes vd_px2_temp ME-MH, vd_px2_body85 MC/MD)
    let dt = t - tnom;
    let res = |k: &str, tc: Option<(&str, &str)>| -> Result<f64, Decline> {
        let mut r = g(k, 0.0);
        if let Some((k1, k2)) = tc {
            let (t1, t2) = (params::num(mp, k1), params::num(mp, k2));
            if dt != 0.0 && (t1.is_some() || t2.is_some()) {
                let (t1, t2) = (t1.unwrap_or(0.0), t2.unwrap_or(0.0));
                r *= 1.0 + t1 * dt + t2 * dt * dt;
            }
        }
        if !(r >= 0.0 && r.is_finite()) {
            return Err(bad(&format!("{k} must be >= 0 (at the run temperature)")));
        }
        Ok(if r > 0.0 { m / r } else { 0.0 })
    };
    let (gd, gs, gg, gb) = (
        res("rd", Some(("trd1", "trd2")))?,
        res("rs", Some(("trs1", "trs2")))?,
        res("rg", None)?,
        res("rb", Some(("trb1", "trb2")))?,
    );
    let grds = match params::num(mp, "rds") {
        None => 0.0,
        Some(r) if r > 0.0 && r.is_finite() => m / r,
        Some(_) => return Err(bad("rds must be > 0")),
    };
    // Kp*W/L, W and L default 100u (vd_px2_dc MB: W=3 alone multiplies Kp by 30000); only Kp
    // scales (Rd/Rs/lambda: MD vs ME; body diode: vd_px2_body MB/ME)
    let (wd, ld) = (g("w", 1e-4), g("l", 1e-4));
    if !(wd > 0.0 && ld > 0.0 && wd.is_finite() && ld.is_finite()) {
        return Err(bad("W and L must be > 0"));
    }
    let kp = g("kp", 1.0) * (wd / ld); // W = L: exactly Kp
    let mtr = g("mtriode", 1.0);
    let ksub = g("ksubthres", 0.0);
    let a = g("a", 1.0);
    // theta < 0 (1 + theta*vgst can reach 0) is not probed
    let theta = g("theta", 0.0);
    if !(kp >= 0.0) || !(mtr > 0.0) || !(ksub >= 0.0) || !(a >= 0.0) || !(theta >= 0.0) {
        return Err(bad("kp, ksubthres, a, theta must be >= 0 and mtriode > 0"));
    }
    let (cgdmax, cgdmin) = (g("cgdmax", 0.0) * m, g("cgdmin", 0.0) * m);
    let cgd_s = (cgdmax - cgdmin) / (1.0 + std::f64::consts::FRAC_PI_2);
    // temperature (probe vd_dc_temp, 85 °C, Tnom 27 and 50): Kp*(T/Tnom)^-1.5, the SPICE MOS1
    // threshold law with phi (gamma = 0), the D element's Is law; Rd/Rs/Rb/BV/ksubthres constant.
    // At T = Tnom every law is skipped (the constants stay bitwise as written).
    let (tk, tnk) = (t + CTOK, tnom + CTOK);
    let at_tnom = t == tnom;
    let ratio = tk / tnk;
    let vt = BOLTZ * tk / CHARGE;
    let egfet = |x: f64| 1.16 - (7.02e-4 * x * x) / (x + 1108.0);
    let pbfact = |x: f64| {
        let vtk = BOLTZ * x / CHARGE;
        let arg = -egfet(x) / (2.0 * BOLTZ * x) + 1.1150877 / (BOLTZ * (REFTEMP + REFTEMP));
        -2.0 * vtk * (1.5 * fs_libm::log(x / REFTEMP) + CHARGE * arg)
    };
    let (fact1, fact2) = (tnk / REFTEMP, tk / REFTEMP);
    // vto / vt0: the last one given
    let vto = mp
        .iter()
        .rev()
        .find(|p| p.key == "vto" || p.key == "vt0")
        .and_then(|p| match p.value {
            Value::Num(v) => Some(v),
            _ => None,
        })
        .unwrap_or(0.0);
    let vtotc = params::num(mp, "vtotc");
    let tvto = if at_tnom {
        vto
    } else if let Some(tc) = vtotc {
        vto + tc * dt
    } else {
        let phi = g("phi", 0.6);
        let tphi = fact2 * ((phi - pbfact(tnk)) / fact1) + pbfact(tk);
        vto + 0.5 * (egfet(tnk) - egfet(tk)) + typ * 0.5 * (tphi - phi)
    };
    let tkp = if at_tnom {
        kp
    } else if let Some(bex) = params::num(mp, "bex") {
        kp * fs_libm::pow(ratio, bex)
    } else {
        kp / (ratio * fs_libm::sqrt(ratio))
    };
    // subthres alone (measured): the ksubthres width from subthres,
    // Kp*W/L at T (not m), lambda and mtriode
    let ksub = match (params::num(mp, "ksubthres"), params::num(mp, "subthres")) {
        (None, Some(sub)) => {
            let lam = g("lambda", 0.0);
            if !(sub >= 0.0 && sub.is_finite() && tkp > 0.0 && lam >= 0.0 && lam.is_finite()) {
                return Err(bad(
                    "subthres without ksubthres needs subthres >= 0, Kp > 0, lambda >= 0",
                ));
            }
            subthres::width(sub, tkp, lam, mtr).map_err(|why| {
                decline(
                    "lt:model:VDMOS:param:subthres",
                    i,
                    format!("VDMOS subthres: {why}"),
                )
            })?
        }
        _ => ksub,
    };
    let n = g("n", 1.0);
    let is = g("is", 1e-14);
    // Is <= 0 or N <= 0: LTspice's body diode carries no junction current at all (no
    // breakdown either, whatever BV/IBV), only gmin; its depletion charge stays and its transit
    // charge Tt*Id is 0 (probes vd_is0_dc, vd_is0_temp, vd_is0_tran, vd_n0_dc, vd_isneg_dc)
    // Encoded as `DiodeParams::junction_off` (csat 0, vte +inf).
    let jct_off = !(is > 0.0) || !(n > 0.0);
    if !jct_off && params::num(mp, "bv").is_some() && !(g("nbv", 1.0) > 0.0) {
        // NBV = 0 with BV: LTspice shows breakdown with a law not identified (vd_nbv0_dc)
        return Err(bad("nbv must be > 0"));
    }
    let csat = if jct_off {
        0.0
    } else if at_tnom {
        is * m
    } else {
        let (eg, xti) = (g("eg", 1.11), g("xti", 3.0));
        is * fs_libm::exp((ratio - 1.0) * eg / (n * vt) + xti / n * fs_libm::log(ratio)) * m
    };
    // junction off: vte = +inf makes `exp(vd/vte) = 1` for every finite vd, so the junction
    // current `csat*(e - 1)` and conductance `csat*e/vte` are exactly 0 in the scalar and lane
    // functions without a branch; pnjlim never fires (`|dv| > 2*vte` is false) and the
    // initial junction voltage (Init::Jct: vcrit) is 0
    let vte = if jct_off { f64::INFINITY } else { n * vt };
    let fc = g("fc", 0.5);
    // depletion capacitance laws of the D element (hypothesis: no transient probe at T != Tnom)
    let (vj0, mj) = (g("vj", 1.0), g("m", 0.5));
    let (cjo, tvj) = if at_tnom {
        (g("cjo", 0.0) * m, vj0)
    } else {
        let pbo = (vj0 - pbfact(tnk)) / fact1;
        let tvj = pbfact(tk) + fact2 * pbo;
        let gmaold = (vj0 - pbo) / pbo;
        let cjunc = g("cjo", 0.0) / (1.0 + mj * (4e-4 * (tnk - REFTEMP) - gmaold));
        let gmanew = (tvj - pbo) / pbo;
        (
            cjunc * (1.0 + mj * (4e-4 * (tk - REFTEMP) - gmanew)) * m,
            tvj,
        )
    };
    if cjo != 0.0 && !(fc < 1.0) {
        return Err(bad("fc must be < 1"));
    }
    let dio = DiodeParams {
        csat,
        vte,
        vtb: g("nbv", 1.0) * vt,
        vcrit: if jct_off { 0.0 } else { vcrit(vte, csat) },
        tbv: if jct_off { None } else { params::num(mp, "bv") },
        ibv: g("ibv", 1e-10) * m,
        gspr: 0.0,
        czero: cjo,
        vj: tvj,
        mj,
        fc,
        tt: g("tt", 0.0),
        ikf: 0.0,
        // the diode's conductance cap, gmax = m/gmin (probe vd_dcap)
        cap: if jct_off {
            crate::diode::JCap::NONE
        } else {
            crate::diode::JCap::new(m / gmin, csat, vte, g("ibv", 1e-10) * m, g("nbv", 1.0) * vt)
        },
        gs: 1.0,
        rec: crate::diode::Rec::NONE,
        bvl: crate::diode::Bvl::NONE,
    };
    let p = VdmosParams {
        typ,
        vto: typ * tvto,
        beta: tkp * m,
        lambda: g("lambda", 0.0),
        mtr,
        ksub,
        theta,
        oneway,
        gd,
        gs,
        gg,
        gb,
        grds,
        // a given W (in metres) multiplies Cgs; without W, Cgs is as written (W's 100u default
        // is a Kp default only); L, Cgdmax/Cgdmin and Cjo do not scale (probe vd_wcap)
        // CGSO is another name of CGS: the last one written wins, W scales both
        // (probe ltcards/vd_cgso)
        cgs: mp
            .iter()
            .rev()
            .filter(|p| p.key == "cgs" || p.key == "cgso")
            .find_map(|p| match &p.value {
                Value::Num(v) => Some(*v),
                _ => None,
            })
            .unwrap_or(0.0)
            * params::num(mp, "w").unwrap_or(1.0)
            * m,
        cgd_s,
        cgd_y: cgdmax - cgd_s,
        a,
        dio,
    };
    let fin = [
        p.vto,
        p.beta,
        p.lambda,
        p.mtr,
        p.ksub,
        p.theta,
        p.cgs,
        p.cgd_s,
        p.cgd_y,
        p.a,
        p.dio.csat,
        if jct_off { 0.0 } else { p.dio.vte },
        p.dio.vtb,
        p.dio.vcrit,
        p.dio.ibv,
        p.dio.czero,
        p.dio.vj,
        p.dio.mj,
        p.dio.tt,
        p.dio.tbv.unwrap_or(0.0),
    ];
    if !fin.iter().all(|v| v.is_finite()) || (p.dio.czero != 0.0 && !(p.dio.vj > 0.0)) {
        return Err(bad("non-finite or invalid constants"));
    }
    Ok(p)
}

// state layout per instance
const S_VGS: usize = 0;
const S_VDS: usize = 1;
const S_MODE: usize = 2;
const S_CD: usize = 3;
const S_GM: usize = 4;
const S_GDS: usize = 5;
const S_VD: usize = 6;
const S_CDD: usize = 7;
const S_GDD: usize = 8;
const S_QD: usize = 9;
const S_IQD: usize = 10;
const S_QGD: usize = 11;
const S_IQGD: usize = 12;
const N_STATES: usize = 13;

/// Local node order of the ITER channel block.
const DP: usize = 0;
const GP: usize = 1;
const SP: usize = 2;

pub struct Vdmos;

impl DeviceKind for Vdmos {
    fn key(&self) -> &'static str {
        "lt:model:VDMOS"
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Vdmos
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        kernel::plan(insts, cx)
    }
}
