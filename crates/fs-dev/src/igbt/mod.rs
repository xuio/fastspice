//! Insulated gate bipolar transistor (LTspice `Z` + `.model NIGBT` / `PIGBT`), after the
//! published physics-based model of A. R. Hefner: *INSTANT - IGBT Network Simulation and
//! Transient Analysis Tool*, NIST Special Publication 400-88 (1992); A. R. Hefner, D. M.
//! Diebolt, *An experimentally verified IGBT model implemented in the Saber circuit simulator*,
//! IEEE Trans. Power Electronics 9 (1994) 532.
//!
//! ```text
//!  C --[ IT = (Vce - Vbc - Veb(Q,Vbc)) / Rb(Q,Vbc) ]-- b'  (base = drain of the MOSFET)
//!  b' -- channel (gate G) , M (Imos + Igen + Ip), Cds -- E
//!  b' -- Cgd -- G -- Cgs -- E
//!  q' : dQ/dt = IT - Ip - Ibss   (excess charge of the base; V(q') = 0.6 V * Q/Q0)
//! ```
//!
//! Two internal unknowns per device: the drain `b'` and the base charge `q'`. The equations are
//! written once on values that carry their slopes ([`dual::D`]); evaluation is scalar per lane,
//! so every tier runs the same operations.

use fs_ir::{InstId, InstKind, UnknownKind, Value};
use fs_spec::limit::{fetlim, limvds};

use crate::api::{CellId, Class, Decline, DeviceKind, Group, Init, Phase, PlanCx};
use crate::devlanes::group::{KCx, KOut, KState, Kernel, LaneGroup, LaneInfo, own_stamp_rows};
use crate::devlanes::{F2, Real, integrate};
use crate::diode::{BOLTZ, CHARGE, CTOK, REFTEMP};
use crate::lane_struct;
use crate::params;

mod dual;
#[cfg(test)]
mod tests;

use dual::D;

/// Permittivity of silicon (F/cm), intrinsic density (1/cm3) and built-in potential (V) of the
/// published model; LTspice uses the same three.
const EPS: f64 = 1.05e-12;
const NI: f64 = 1.45e10;
const VBI: f64 = 0.6;

/// Default threshold voltage.
const VT: f64 = 4.7;

/// Model parameters of LTspice's list with their defaults (its help page of the Z element).
const DEFAULTS: &[(&str, f64)] = &[
    ("agd", 5e-6),
    ("area", 1e-5),
    ("bvf", 1.0),
    ("bvn", 4.0),
    ("cgs", 1.24e-8),
    ("coxd", 3.5e-8),
    ("jsne", 6.5e-13),
    ("kf", 1.0),
    ("kp", 0.38),
    ("mun", 1500.0),
    ("mup", 450.0),
    ("nb", 2e14),
    ("tau", 7.1e-6),
    ("theta", 0.02),
    ("vt", VT),
    ("vtd", 1e-3),
    ("wb", 9e-5),
    ("subthres", 0.02),
    ("kfn", 0.0),
    ("afn", 1.0),
];
/// Accepted without an effect: the reference temperature is read apart, the rest is metadata.
const META: &[&str] = &["tnom", "mfg"];
const INST_KNOWN: &[&str] = &["area", "off", "m"];

/// The words of a model card that LTspice's IGBT does not have.
fn unknown_words(params: &[fs_ir::Param]) -> Vec<&str> {
    params
        .iter()
        .map(|p| p.key.as_str())
        .filter(|k| !META.contains(k) && !DEFAULTS.iter().any(|d| d.0 == *k))
        .collect()
}

/// One NOTICE per model for words that have no effect, and for a PIGBT that is never off.
pub fn notices(c: &fs_ir::Circuit) -> Vec<String> {
    let mut seen: Vec<u32> = Vec::new();
    let mut out = Vec::new();
    for inst in c.instances.iter().filter(|i| i.kind == InstKind::Igbt) {
        let Some(m) = inst.model.filter(|m| !seen.contains(m)) else {
            continue;
        };
        seen.push(m);
        let model = &c.models[m as usize];
        let name = crate::resistor::lt_warn_model(&model.name);
        let words = unknown_words(&model.params);
        if !words.is_empty() {
            out.push(format!(
                "NOTICE: IGBT model {name}: not a parameter of this model, ignored (as LTspice): {}",
                words.join(", ")
            ));
        }
        let vt = params::num(&model.params, "vt").unwrap_or(VT);
        if model.type_name == "pigbt" && vt >= 0.0 {
            out.push(format!(
                "NOTICE: IGBT model {name}: a PIGBT with VT={vt} conducts at Vge = 0 (as LTspice \
                 26); one that blocks there has a negative VT"
            ));
        }
    }
    out
}

lane_struct! {
    /// Resolved constants of one device (lengths in cm, areas in cm2, as the published model).
    IgbtP {
        typ, m, off,
        // channel
        vt, kp, kf, theta, ksub,
        // base
        a, w0, nb, mun, mup, tau, ut, dp, da, l, b, q0, ku, qs, a2,
        // avalanche and generation
        bv, bvn, xk, mk, ig0,
        // capacitances
        cgs, cgd, cox, coxd, qox, vtd, ads,
        kfn, afn,
    }
}

const X_C: usize = 0;
const X_G: usize = 1;
const X_E: usize = 2;
const X_B: usize = 3;
const X_Q: usize = 4;

const ITER_CELLS: [(usize, usize); 21] = [
    (X_C, X_C),
    (X_C, X_E),
    (X_C, X_B),
    (X_C, X_Q),
    (X_G, X_G),
    (X_G, X_E),
    (X_G, X_B),
    (X_B, X_C),
    (X_B, X_G),
    (X_B, X_E),
    (X_B, X_B),
    (X_B, X_Q),
    (X_E, X_C),
    (X_E, X_G),
    (X_E, X_E),
    (X_E, X_B),
    (X_E, X_Q),
    (X_Q, X_C),
    (X_Q, X_E),
    (X_Q, X_B),
    (X_Q, X_Q),
];
const RHS_ROWS: [usize; 5] = [X_C, X_G, X_B, X_E, X_Q];

const S_VGE: usize = 0;
const S_V: usize = 1;
const S_U: usize = 2;
const S_VCE: usize = 3;
/// The currents of the convergence test and their four slopes each: IT, the static part of the
/// drain current M (Imos + Igen + Ip), the static loss of base charge Ibss + Ip.
const S_TEST: usize = 4;
const S_QQ: usize = 19;
const S_CQQ: usize = 20;
const S_QDS: usize = 21;
const S_CQDS: usize = 22;
const S_QDG: usize = 23;
const S_CQDG: usize = 24;
const S_QGS: usize = 25;
const S_CQGS: usize = 26;
const S_CV: usize = 27;
const S_IC: usize = 28;
const S_IG: usize = 29;
const S_IE: usize = 30;
const N_STATES: usize = 31;

/// The device at one bias: every current leaves its node into the device.
pub(crate) struct Point {
    /// Through the base resistance, collector to base.
    it: D,
    /// Static part of the current from the drain to the emitter.
    drain: D,
    /// Static loss of base charge, Ibss + Ip.
    loss: D,
    /// Redistribution capacitance (times the multiplication at the drain).
    ccer: D,
    mult: D,
}

/// Quasi-neutral base width and depletion width at the base-collector voltage `v`; the
/// depletion width stays at its value for `v = -VBI / 2` below that voltage.
fn widths(p: &IgbtP<f64>, v: D) -> (D, D) {
    let x = v + VBI;
    let x = if x.x > 0.5 * VBI { x } else { D::c(0.5 * VBI) };
    let wd = (x * (2.0 * EPS / (CHARGE * p.nb))).sqrt();
    let w = -wd + p.w0;
    let min = 1e-2 * p.w0;
    (if w.x > min { w } else { D::c(min) }, wd)
}

/// MOSFET channel at `vge` and `v` (drain to emitter), without gmin: the triode region factor
/// KF scales the drain voltage, THETA divides, SUBTHRES is the width of a soft turn-on
/// (`k ln(1 + e^(v/k))`). Reversed for `v < 0`.
fn channel(p: &IgbtP<f64>, vge: D, v: D) -> D {
    let (vg, vd, sign) = if v.x >= 0.0 {
        (vge, v, 1.0)
    } else {
        (vge - v, -v, -1.0)
    };
    let o = vg + -p.vt;
    let o = if p.ksub > 0.0 {
        let u = o.x / p.ksub;
        let e = fs_libm::exp(-u.abs());
        let s = if u >= 0.0 {
            1.0 / (1.0 + e)
        } else {
            e / (1.0 + e)
        };
        o.map(p.ksub * (fs_spec::fmax(u, 0.0) + fs_libm::log1p(e)), s)
    } else if o.x > 0.0 {
        o
    } else {
        return D::c(0.0);
    };
    let k = vd * p.kf;
    let i = if k.x < o.x {
        k * (o + k * -0.5)
    } else {
        o * o * 0.5
    };
    i * (sign * p.kp) / (o * p.theta + 1.0)
}

/// Avalanche multiplication, continued with its slope from M = 100 on.
fn multiplication(p: &IgbtP<f64>, v: D) -> D {
    if v.x <= 0.0 {
        return D::c(1.0);
    }
    let x = v.x / p.bv;
    if x < p.xk {
        let y = fs_libm::pow(x, p.bvn);
        let m = 1.0 / (1.0 - y);
        v.map(m, m * m * p.bvn * y / v.x)
    } else {
        v.map(100.0 + p.mk * (x - p.xk), p.mk / p.bv)
    }
}

/// Emitter-base voltage and resistance of the conductivity-modulated base.
fn base(p: &IgbtP<f64>, w: D, qb: D, q: D) -> (D, D) {
    let q0 = |x: D| {
        let d = q + -p.q0;
        -(d * d) * (VBI / (p.q0 * p.q0)) + x.x
    };
    let wq = CHARGE * p.a;
    if q.x <= 0.0 {
        return (q0(D::c(VBI)), w * (1.0 / (wq * p.mun * p.nb)));
    }
    let wl = w * (1.0 / p.l);
    let e = (-wl).exp();
    // tanh(wl/2), 1/sinh(wl) and 1 - tanh(wl/2) without cancellation at both ends
    let t = {
        let x = fs_libm::tanh(0.5 * wl.x);
        wl.map(x, 0.5 * (1.0 - x * x))
    };
    let em = -fs_libm::expm1(-2.0 * wl.x);
    let csch = {
        let c = 2.0 * e.x / em;
        wl.map(c, -c * (1.0 + e.x * e.x) / em)
    };
    let one_t = e * 2.0 / (e + 1.0);
    let p0 = q / (t * (wq * p.l));
    let pw = p0 * csch;
    let s = (pw * pw + p.nb * p.nb).sqrt();
    let den = pw * t + p.nb;
    // artanh(x) with x = s t / den and 1 - x = [nb (1-t) + t nb pw (1 + pw/(s+nb)) / (s+pw)]/den
    let x = s * t / den;
    let sp = s + pw;
    let rest = pw * (pw / (s + p.nb) + 1.0) / sp;
    let omx = (one_t + t * rest) * p.nb / den;
    let at = (x * 2.0 / omx).ln_1p() * 0.5;
    let neff = wl * s * 0.5 / at;
    let mu = q / (q + qb) * p.mup + p.mun;
    let rb = w / (neff * mu * wq);
    let diffusion = |p0: D| {
        let ln = (p0 * (1.0 / p.nb)).ln_1p();
        (p0 * (p.nb / (NI * NI))).ln_1p() * p.ut + ln * (p.ut - p.da / p.mun)
    };
    let vd = diffusion(p0);
    let ve = if q.x < p.q0 {
        // the junction voltage ends at 0.6 V, or, in a hot device, at the higher diffusion
        // voltage at Q0: else the voltage would jump there
        let top = diffusion(D::c(p.q0) / (t * (wq * p.l)));
        let vj = q0(D::c(VBI));
        let vj = if top.x > VBI {
            vj * top * (1.0 / VBI)
        } else {
            vj
        };
        if vj.x < vd.x { vj } else { vd }
    } else {
        vd
    };
    (ve, rb)
}

/// Every static current at `(vce, vge, v, u)` in the type frame.
pub(crate) fn point(p: &IgbtP<f64>, vals: [f64; 4], gmin: f64) -> Point {
    let [vce, vge, v, u]: [D; 4] = std::array::from_fn(|k| D::var(vals[k], k));
    let q = u * p.ku;
    let (w, wd) = widths(p, v);
    let qb = w * (CHARGE * p.nb * p.a);
    let (ve, rb) = base(p, w, qb, q);
    let it = (vce - v - ve) / rb;
    let imos = channel(p, vge, v);
    let gen_ = if v.x > 0.0 {
        // sqrt(v) with a finite slope at 0: v / sqrt(v + 1 uV)
        let y = v.x + 1e-6;
        let r = fs_libm::sqrt(y);
        v.map(p.ig0 * v.x / r, p.ig0 * (0.5 * v.x + 1e-6) / (y * r))
    } else {
        D::c(0.0)
    };
    let mult = multiplication(p, v);
    let (mut ip, mut ib, mut ccer) = (D::c(0.0), D::c(0.0), D::c(0.0));
    if q.x > 0.0 {
        let on = -((q * (-1.0 / p.qs)).exp()) + 1.0;
        let r = q / qb;
        ip = on * it * (1.0 / (1.0 + p.b)) + q / (w * w) * (4.0 * p.dp * p.b / (1.0 + p.b));
        ib = q * (1.0 / p.tau) + r * r * p.a2;
        ccer = r / wd * (EPS * p.a / 3.0);
    }
    Point {
        it,
        drain: mult * (imos + gen_ + ip) + v * gmin,
        loss: ib + ip,
        ccer,
        mult,
    }
}

/// Charges of the drain-emitter (the constant left out) and drain-gate capacitances.
fn charges(p: &IgbtP<f64>, vals: [f64; 4]) -> (D, D) {
    let (vge, v) = (D::var(vals[1], 1), D::var(vals[2], 2));
    let (_, wd) = widths(p, v);
    // below -VBI / 2 along its tangent (a freewheeling diode pulls the collector below the
    // emitter: the capacitance neither runs away nor vanishes there)
    let below = v + 0.5 * VBI;
    let wd = if below.x < 0.0 {
        wd + below * (wd.x / VBI)
    } else {
        wd
    };
    let qds = wd * (CHARGE * p.nb * p.ads);
    let vdg = v - vge;
    let x = vdg + p.vtd;
    let qox = if x.x <= 0.0 {
        vdg * p.cox
    } else {
        // depletion layer under the gate in series with the oxide: k = coxd wd / eps,
        // Q = qox (k - ln(1 + k)), C = cox / (1 + k)
        let k = fs_libm::sqrt(x.x * (2.0 / (CHARGE * p.nb * EPS))) * p.coxd;
        x.map(
            p.qox * (k - fs_libm::log1p(k)) - p.cox * p.vtd,
            p.cox / (1.0 + k),
        )
    };
    (qds, qox + vdg * p.cgd)
}

fn bad(i: InstId, what: &str) -> Decline {
    Decline::new("lt:model:IGBT:value", Some(i), format!("IGBT: {what}"))
}

/// Kp factor and threshold shift at `t`: the law LTspice gives the channel of its power
/// MOSFETs and of this device.
fn channel_temp(t: f64, tnom: f64) -> (f64, f64) {
    if t == tnom {
        return (1.0, 0.0);
    }
    let eg = |t: f64| 1.16 - 7.02e-4 * t * t / (t + 1108.0);
    let koq = BOLTZ / CHARGE;
    let fact = |t: f64| {
        let arg = -eg(t) / (2.0 * koq * t) + 1.1150877 / (2.0 * koq * REFTEMP);
        -2.0 * koq * t * (1.5 * fs_libm::log(t / REFTEMP) + arg)
    };
    let phio = (0.6 - fact(tnom)) * REFTEMP / tnom;
    let phi = phio * t / REFTEMP + fact(t);
    (
        fs_libm::pow(t / tnom, -1.5),
        0.5 * (eg(tnom) - eg(t)) + 0.5 * (phi - 0.6),
    )
}

/// Resolve model + instance parameters (`temp_c`, `tnom_c`: run temperatures in °C).
pub fn resolve(
    ir: &fs_ir::Circuit,
    i: InstId,
    temp_c: f64,
    tnom_c: f64,
) -> Result<IgbtP<f64>, Decline> {
    let inst = &ir.instances[i as usize];
    let model = inst
        .model
        .map(|m| &ir.models[m as usize])
        .ok_or_else(|| Decline::new("lt:model:IGBT:nomodel", Some(i), "IGBT without model"))?;
    let mp = &model.params;
    let typ = match model.type_name.as_str() {
        "nigbt" => 1.0,
        "pigbt" => -1.0,
        t => {
            return Err(Decline::new(
                format!("lt:model:IGBT:type:{t}"),
                Some(i),
                "IGBT model type",
            ));
        }
    };
    params::check_known(inst, i, INST_KNOWN, "lt:inst:IGBT")?;
    if inst.terminals.len() != 3 {
        return Err(Decline::new(
            "lt:inst:IGBT:nodes",
            Some(i),
            "an IGBT needs 3 nodes: collector, gate, emitter",
        ));
    }
    for p in mp {
        let k = p.key.as_str();
        if (k == "tnom" || DEFAULTS.iter().any(|d| d.0 == k)) && !matches!(p.value, Value::Num(_)) {
            return Err(Decline::new(
                format!("lt:model:IGBT:param:{k}:nonnumeric"),
                Some(i),
                format!("IGBT model parameter `{k}` is not a number"),
            ));
        }
    }
    let g = |k: &str| {
        let d = DEFAULTS.iter().find(|d| d.0 == k).expect("listed key").1;
        params::num(mp, k).unwrap_or(d)
    };
    // the instance's area replaces the model's (LTspice probe g/inst_area)
    let area = params::num(&inst.params, "area").unwrap_or_else(|| g("area"));
    for (k, v) in [
        ("area", area),
        ("agd", g("agd")),
        ("bvf", g("bvf")),
        ("bvn", g("bvn")),
        ("coxd", g("coxd")),
        ("kf", g("kf")),
        ("mun", g("mun")),
        ("mup", g("mup")),
        ("nb", g("nb")),
        ("tau", g("tau")),
        ("wb", g("wb")),
        ("m", inst.m),
    ] {
        if !(v > 0.0 && v.is_finite()) {
            return Err(bad(i, &format!("{k} must be > 0")));
        }
    }
    for k in ["cgs", "jsne", "kp", "theta", "subthres", "kfn", "afn"] {
        if !(g(k) >= 0.0 && g(k).is_finite()) {
            return Err(bad(i, &format!("{k} must not be negative")));
        }
    }
    // (a hair over: 5e-6 written in two ways)
    if g("agd") > area * (1.0 + 1e-9) {
        return Err(bad(i, "agd must not be larger than area"));
    }
    let t = inst.temp.unwrap_or(temp_c) + CTOK;
    let tnom = params::num(mp, "tnom").unwrap_or(tnom_c) + CTOK;
    if !(t > 0.0 && tnom > 0.0) {
        return Err(bad(i, "temperature below absolute zero"));
    }
    let (fk, dv) = channel_temp(t, tnom);
    let ut = t * (BOLTZ / CHARGE);
    let (a, w0, nb) = (area * 1e4, g("wb") * 100.0, g("nb"));
    let (mun, mup, tau) = (g("mun"), g("mup"), g("tau"));
    let da = 2.0 * ut * mun * mup / (mun + mup);
    let l = fs_libm::sqrt(da * tau);
    let q0 = a * fs_libm::sqrt(2.0 * EPS * CHARGE * nb * VBI);
    // lightly doped: at 27 C the junction reaches 0.6 V before the diffusion voltage does. (A
    // property of the card: at the device's own temperature an ordinary one passes 0.6 V above
    // 150 C, see `base`.)
    let hot = t / REFTEMP;
    let l27 = l / fs_libm::sqrt(hot);
    if p0_voltage(
        ut / hot,
        da / hot / mun,
        nb,
        q0 / (CHARGE * a * l27 * fs_libm::tanh(0.5 * w0 / l27)),
    ) >= VBI
    {
        return Err(bad(
            i,
            "nb (or wb with tau) outside the range of the model: the base is not lightly doped",
        ));
    }
    if w0 <= fs_libm::sqrt(2.0 * EPS * VBI / (CHARGE * nb)) {
        return Err(bad(i, "wb is thinner than the depletion layer at 0 V"));
    }
    let (bvn, agd, coxd) = (g("bvn"), fs_spec::fmin(g("agd"), area) * 1e4, g("coxd"));
    let xk = fs_libm::pow(0.99, 1.0 / bvn);
    let p = IgbtP {
        typ,
        m: inst.m,
        off: f64::from(u8::from(params::num(&inst.params, "off").is_some())),
        // the card's sign counts (as a P-MOSFET's): a PIGBT that blocks at 0 V has VT < 0
        vt: typ * g("vt") + dv,
        kp: g("kp") * fk,
        kf: g("kf"),
        theta: g("theta"),
        ksub: g("subthres"),
        a,
        w0,
        nb,
        mun,
        mup,
        tau,
        ut,
        dp: ut * mup,
        da,
        l,
        b: mun / mup,
        q0,
        ku: q0 / VBI,
        // the hole current sets in over a charge far below that of the thermal generation, so
        // that the leakage current keeps the full gain of the transistor (igbtcheck.py random)
        qs: 1e-4 * CHARGE * w0 * NI * a,
        a2: 4.0 * nb * nb / (NI * NI) * g("jsne") * a,
        bv: g("bvf") * 5.34e13 * fs_libm::pow(nb, -0.75),
        bvn,
        xk,
        mk: 1e4 * bvn * 0.99 / xk,
        ig0: CHARGE * NI * a / tau * fs_libm::sqrt(2.0 * EPS / (CHARGE * nb)),
        // the gate covers the emitter side where it does not cover the drain; LTspice adds 1 % of
        // that capacitance between gate and drain
        cgs: g("cgs") * (a - agd),
        cgd: 0.01 * g("cgs") * (a - agd),
        cox: coxd * agd,
        coxd,
        qox: CHARGE * nb * EPS * agd / coxd,
        vtd: g("vtd"),
        ads: a - agd,
        kfn: g("kfn"),
        afn: g("afn"),
    };
    let all = [p.vt, p.kp, p.l, p.q0, p.a2, p.bv, p.mk, p.ig0, p.qox];
    if !all.iter().all(|v| v.is_finite()) {
        return Err(bad(i, "constants not finite"));
    }
    Ok(p)
}

/// Diffusion voltage of the emitter-base junction at the hole density `p0`.
fn p0_voltage(ut: f64, dn: f64, nb: f64, p0: f64) -> f64 {
    ut * fs_libm::log1p(p0 * nb / (NI * NI)) + (ut - dn) * fs_libm::log1p(p0 / nb)
}

/// Limits the step of the drain voltage: SPICE's `limvds` for a MOSFET, which holds it at -0.5 V;
/// from there down (a freewheeling diode conducts) by at most a factor of 3 and 2 V.
fn drain_limit(new: f64, old: f64) -> (f64, bool) {
    if old < 0.0 && new < old {
        let v = fs_spec::fmax(new, 3.0 * old - 2.0);
        (v, v.to_bits() != new.to_bits())
    } else {
        limvds(new, old)
    }
}

/// Limits the step of the base charge (in units of Q0/0.6 V): free upwards, at most a factor of
/// 20 downwards, one step to a small negative value, then at most doubled.
///
/// `filling`: in a DC solution the last iterate's currents still charge the base (IT above the
/// loss). Its resistance falls with the charge, which can turn Newton's step downwards, away
/// from the operating point of a conducting device; such a step goes up instead. Only from a
/// charge on that matters to the resistance: near 0 the sign of IT less loss is round-off.
fn charge_limit(new: f64, old: f64, filling: bool) -> (f64, bool) {
    if filling && old >= 0.1 && new < 0.5 * old {
        return (8.0 * old, true);
    }
    let floor = if old > 2.0 {
        0.05 * old
    } else if old > 0.0 {
        -0.5
    } else {
        2.0 * old - 2.0
    };
    if new < floor {
        (floor, true)
    } else {
        (new, false)
    }
}

pub struct Igbt;

/// One lane of [`Igbt::eval`]: cells, capacitances, states (index, value), decisions, flags.
struct Lane {
    cells: [f64; 26],
    ac: [f64; 21],
    st: [f64; N_STATES],
    cross: [f64; 2],
    limited: bool,
    convfail: bool,
}

fn residual_bad(now: &D, vals: [f64; 4], old: &[f64], s: &[f64], cx: &KCx) -> bool {
    // the previous load's current `s[0]` with its slopes `s[1..5]` at `old`, taken to `vals`
    let hat = s[0] + (0..4).map(|k| s[1 + k] * (vals[k] - old[k])).sum::<f64>();
    let tol = cx.reltol * fs_spec::fmax(hat.abs(), now.x.abs()) + cx.abstol;
    !((hat - now.x).abs() <= tol)
}

/// The spec function: device `p` at the node voltages `x`; `s0` = its states of the previous
/// load, `h(j, k)` = state `k` of the accepted point `j + 1` steps back.
fn eval_lane(
    p: &IgbtP<f64>,
    cx: &KCx,
    x: [f64; 5],
    s0: &[f64],
    h: &dyn Fn(usize, usize) -> f64,
) -> Lane {
    let t = p.typ;
    let vce = t * (x[X_C] - x[X_E]);
    let raw = [t * (x[X_G] - x[X_E]), t * (x[X_B] - x[X_E]), t * x[X_Q]];
    let mut limited = false;
    let [vge, v, u] = match cx.init {
        _ if cx.smsig => [s0[S_VGE], s0[S_V], s0[S_U]],
        Init::Jct => {
            if p.off != 0.0 {
                [0.0, 0.0, 0.0]
            } else {
                [p.vt, 0.0, 1.0]
            }
        }
        Init::Fix if p.off != 0.0 => [0.0, 0.0, 0.0],
        _ => {
            let hist = matches!(cx.init, Init::Pred | Init::Tran);
            let new = if cx.init == Init::Pred {
                let xf = cx.step.h / cx.step.delta_old[1];
                std::array::from_fn(|k| (1.0 + xf) * h(0, k) - xf * h(1, k))
            } else {
                raw
            };
            let old = |k: usize| if hist { h(0, k) } else { s0[k] };
            let (a, l1) = fetlim(new[0], old(S_VGE), p.vt);
            let dc = !hist && cx.phase != Phase::Tran;
            let (b, l2) = if dc {
                // between the emitter and the collector, half a volt of room
                let v = new[1].clamp(fs_spec::fmin(vce, 0.0) - 0.5, fs_spec::fmax(vce, 0.0) + 0.5);
                (v, v.to_bits() != new[1].to_bits())
            } else {
                drain_limit(new[1], old(S_V))
            };
            let (c, l3) = {
                let filling = dc && s0[S_TEST] > s0[S_TEST + 10];
                charge_limit(new[2], old(S_U), filling)
            };
            limited = l1 || l2 || l3;
            [a, b, c]
        }
    };
    let vals = [vce, vge, v, u];
    let pt = point(p, vals, cx.gmin);
    // gmin across the emitter-base junction: a blocking device keeps a path to its drain
    let it = pt.it + (D::var(vce, 0) - D::var(v, 2)) * cx.gmin;

    let mut out = Lane {
        cells: [0.0; 26],
        ac: [0.0; 21],
        st: [0.0; N_STATES],
        cross: [vge - p.vt, u],
        limited,
        convfail: false,
    };
    let test = [it, pt.drain, pt.loss];
    let old_vals = [s0[S_VCE], s0[S_VGE], s0[S_V], s0[S_U]];
    if cx.init == Init::Float && !cx.smsig {
        out.convfail = test
            .iter()
            .enumerate()
            .any(|(k, c)| residual_bad(c, vals, &old_vals, &s0[S_TEST + 5 * k..], cx));
    }
    let (mut ig, mut ib, mut iq) = (D::c(0.0), pt.drain, pt.loss);
    let mut set = |k: usize, v: f64| out.st[k] = v;
    if cx.phase != Phase::DcOp || cx.smsig {
        let (qds, qdg) = charges(p, vals);
        let qq = D::var(u, 3) * p.ku;
        let vv = D::var(v, 2);
        let qgs = D::var(vge, 1) * p.cgs;
        if cx.smsig {
            // capacitances dQ/dx: rows C, G, B, Q against (vce, vge, v, u)
            let red = |c: D, x: D| x * c.x;
            let (qg, qb) = (qgs - qdg, qds + qdg + red(pt.mult * pt.ccer, vv));
            let q = qq + red(pt.ccer, vv);
            let rows = [D::c(0.0), qg, qb - q, q, -(qg + qb)];
            out.ac = matrix(p.m, &rows);
        }
        set(S_QQ, qq.x);
        set(S_QDS, qds.x);
        set(S_QDG, qdg.x);
        set(S_QGS, qgs.x);
        if cx.phase == Phase::Tran {
            // charge q (state k, its current k + 1) as a current with its slopes
            let int = |q: D, k: usize, ik: usize| -> D {
                let c = integrate::<f64>(cx.step, q.x, [h(0, k), h(1, k), h(2, k)], h(0, ik));
                q.map(c, cx.step.ag[0])
            };
            let cq = int(qq, S_QQ, S_CQQ);
            let cds = int(qds, S_QDS, S_CQDS);
            let cdg = int(qdg, S_QDG, S_CQDG);
            let cgs = int(qgs, S_QGS, S_CQGS);
            let dv = int(vv, S_V, S_CV);
            let red = pt.ccer * dv;
            set(S_CQQ, cq.x);
            set(S_CQDS, cds.x);
            set(S_CQDG, cdg.x);
            set(S_CQGS, cgs.x);
            set(S_CV, dv.x);
            ig = cgs - cdg;
            ib = ib + pt.mult * red + cds + cdg;
            iq = iq + red + cq;
        }
    }
    for (k, c) in test.iter().enumerate() {
        let at = S_TEST + 5 * k;
        out.st[at] = c.x;
        out.st[at + 1..at + 5].copy_from_slice(&c.d);
    }
    out.st[S_VGE] = vge;
    out.st[S_V] = v;
    out.st[S_U] = u;
    out.st[S_VCE] = vce;

    // stamp. The row of the drain is its current balance minus that of the base charge: IT, which
    // is in both, leaves it, and a blocking device's drain voltage hangs on currents of 1e-12 A
    let rows = [it, ig, ib - iq, iq - it, -(ig + ib)];
    out.cells[..21].copy_from_slice(&matrix(p.m, &rows));
    let rhs = rows.map(|r| t * p.m * ((0..4).map(|k| r.d[k] * vals[k]).sum::<f64>() - r.x));
    for (o, row) in out.cells[21..].iter_mut().zip(RHS_ROWS) {
        *o = rhs[ROWS.iter().position(|&r| r == row).expect("row")];
    }
    // terminal currents at the iterate
    let mut row = [0.0; 5];
    for (k, &(r, c)) in ITER_CELLS.iter().enumerate() {
        row[r] += out.cells[k] * x[c];
    }
    out.st[S_IC] = row[X_C] - out.cells[21];
    out.st[S_IG] = row[X_G] - out.cells[22];
    out.st[S_IE] = -(out.st[S_IC] + out.st[S_IG]);
    out
}

/// The rows of [`matrix`] by node.
const ROWS: [usize; 5] = [X_C, X_G, X_B, X_Q, X_E];

/// Matrix cells of the five rows ([`ROWS`]) given with their slopes, times `m`, in the order of
/// [`ITER_CELLS`].
fn matrix(m: f64, rows: &[D; 5]) -> [f64; 21] {
    std::array::from_fn(|k| {
        let (r, c) = ITER_CELLS[k];
        let d = &rows[ROWS.iter().position(|&x| x == r).expect("row")].d;
        m * match c {
            X_C => d[0],
            X_G => d[1],
            X_B => d[2],
            X_Q => d[3],
            _ => -(d[0] + d[1] + d[2]),
        }
    })
}

impl Kernel for Igbt {
    type P<R: Real> = IgbtP<R>;
    const NN: usize = 5;
    const NS: usize = N_STATES;
    const NI: usize = 26;
    const NC: usize = 0;
    const ND: usize = 2;
    const WHAT: &'static str = "IGBT stamp not finite";
    const NAC: usize = ITER_CELLS.len();
    const PROBE_TERMS: &'static [(&'static str, usize)] = &[("Ic", 0), ("Ig", 1), ("Ie", 2)];

    /// LTspice's two noise sources, both between collector and emitter: shot noise `2 q |Ic|`
    /// and flicker noise `KFN |Ic|^AFN / f`.
    const NOISE: &'static [&'static str] = &["sid", "fid"];

    fn noise(
        p: &IgbtP<f64>,
        _g: &[f64],
        s0: &[f64],
        _temp: f64,
        sink: &mut dyn FnMut(usize, usize, usize, crate::api::noise::Psd),
    ) {
        use crate::api::noise::{Psd, shot};
        // per device: S_TEST holds IT at the operating point
        let i = s0[S_TEST].abs();
        sink(0, X_C, X_E, Psd::White(p.m * shot(i)));
        if p.kfn != 0.0 {
            sink(
                1,
                X_C,
                X_E,
                Psd::OverF(p.m * p.kfn * fs_libm::pow(i, p.afn)),
            );
        }
    }

    fn pack(a: &IgbtP<f64>, b: &IgbtP<f64>) -> IgbtP<F2> {
        IgbtP::pack2(a, b)
    }

    fn eval_const(_p: &IgbtP<f64>, _out: &mut [f64]) {}

    fn eval<R: Real>(
        _p: &IgbtP<R>,
        ps: [&IgbtP<f64>; 2],
        cx: &KCx,
        x: &[R],
        st: &mut KState,
        out: &mut KOut<R>,
    ) -> (R::M, R::M) {
        let lane = |i: usize| -> Lane {
            let s0: [f64; N_STATES] = std::array::from_fn(|k| st.s0::<R>(k).get(i));
            let h = |j: usize, k: usize| st.h::<R>(j, k).get(i);
            eval_lane(ps[i], cx, std::array::from_fn(|k| x[k].get(i)), &s0, &h)
        };
        let first = lane(0);
        let l: [Lane; 2] = if R::W > 1 {
            let second = lane(1);
            [first, second]
        } else {
            [first, lane(0)]
        };
        let pick = |f: &dyn Fn(&Lane) -> f64| R::from_fn(|i| f(&l[i]));
        let flag = |f: &dyn Fn(&Lane) -> bool| {
            R::from_fn(|i| f64::from(u8::from(f(&l[i])))).gt(R::splat(0.0))
        };
        for k in 0..N_STATES {
            st.set(k, pick(&|a| a.st[k]));
        }
        for (k, o) in out.cells.iter_mut().enumerate().take(26) {
            *o = pick(&|a| a.cells[k]);
        }
        if cx.smsig {
            for (k, o) in out.ac.iter_mut().enumerate().take(21) {
                *o = pick(&|a| a.ac[k]);
            }
        }
        out.cross[0] = pick(&|a| a.cross[0]);
        out.cross[1] = pick(&|a| a.cross[1]);
        (flag(&|a| a.limited), flag(&|a| a.convfail))
    }
}

pub struct IgbtKind;

impl DeviceKind for IgbtKind {
    fn key(&self) -> &'static str {
        "lt:model:IGBT"
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Igbt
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
            let t = cx.circuit().instances[i as usize].terminals.clone();
            let b = cx.internal(i, "d'", UnknownKind::Internal);
            let q = cx.internal(i, "q'", UnknownKind::Internal);
            let nodes = vec![t[0], t[1], t[2], b, q];
            let mut iter_cells: Vec<CellId> = Vec::with_capacity(26);
            for &(r, c) in &ITER_CELLS {
                iter_cells.push(cx.matrix(i, nodes[r], nodes[c], Class::Iter));
            }
            for &r in &RHS_ROWS {
                iter_cells.push(cx.rhs(i, nodes[r], Class::Iter));
            }
            let st = cx.states(i, N_STATES as u32);
            for (q, c) in [
                (S_QQ, S_CQQ),
                (S_QDS, S_CQDS),
                (S_QDG, S_CQDG),
                (S_QGS, S_CQGS),
            ] {
                cx.charge(i, st + q as u32, st + c as u32);
            }
            let dec = vec![cx.crossing(i), cx.crossing(i)];
            // every terminal current in `.ac` from its own row of the device: two terminals on one
            // node (also node 0) stay apart
            let ac_stamp = [X_C, X_G, X_E]
                .map(|r| own_stamp_rows(&ITER_CELLS, |c| nodes[c], &[r], 1.0))
                .to_vec();
            lanes.push(LaneInfo {
                inst: i,
                nodes,
                st,
                iter_cells,
                const_cells: Vec::new(),
                dec,
                probes: vec![("Ic", S_IC), ("Ig", S_IG), ("Ie", S_IE)],
                ac_cells: Vec::new(),
                probe_caps: Vec::new(),
                ac_rows: Vec::new(),
                ac_stamp,
            });
            ps.push(p);
        }
        if lanes.is_empty() {
            return Ok(None);
        }
        Ok(Some(Box::new(
            LaneGroup::<Igbt>::new(lanes, ps, run).group_insts(cx.group_insts()),
        )))
    }
}
