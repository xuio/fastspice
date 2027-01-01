//! BSIM3 parameter handling: model defaults (`b3set.c`), size dependence with binning and the
//! temperature update (`b3temp.c`), the fatal checks and `paramChk` clamps (`b3check.c`),
//! instance parameters. Produces the kernel constants [`CoreP`] and the per-instance scalars.
//! Transcribed from the BSIM3v3.2.4 model code (notice in `mod.rs`).

use fs_ir::{Circuit, InstId, Value};

use super::core::{CHARGE_Q, CoreP, EPSOX, EPSSI, EXP_THRESHOLD, Flags, MIN_EXP};
use crate::api::Decline;
use crate::diode::{BOLTZ, CHARGE, CTOK};
use crate::params;

/// BSIM3's own k/q (`b3temp.c` `KboQ`).
pub const KBOQ: f64 = 8.617087e-5;
/// BSIM3's PI (`b3set.c`), not `std::f64::consts::PI`: it enters the default CF.
#[allow(clippy::approx_constant)]
const PI: f64 = 3.141592654;

/// Model parameters implemented (or accepted without effect: noise keys (fastspice has no BSIM3
/// noise; LTspice accepts `lintnoi`, `nlev`, `gdsnoi` silently and they change neither DC nor AC,
/// probes bsim3_keys/bsim3_keys_ac), bin-selection keys and `version`).
const KNOWN: &[&str] = &[
    "level", "version", "capmod", "mobmod", "nqsmod", "acnqsmod", "paramchk", "binunit", "tox",
    "rd", "rs", "tt", "dtoxcv", "lintnoi", "nlev", "gdsnoi", "toxm", "cdsc", "cdscb", "cdscd",
    "cit", "nfactor", "xj", "vsat", "at", "a0", "ags", "a1", "a2", "keta", "nsub", "nch", "ngate",
    "gamma1", "gamma2", "vbx", "vbm", "xt", "k1", "kt1", "kt1l", "kt2", "k2", "k3", "k3b", "w0",
    "nlx", "dvt0", "dvt1", "dvt2", "dvt0w", "dvt1w", "dvt2w", "drout", "dsub", "vth0", "ua", "ua1",
    "ub", "ub1", "uc", "uc1", "u0", "ute", "voff", "tnom", "cgso", "cgdo", "cgbo", "xpart", "elm",
    "delta", "rsh", "rdsw", "prwg", "prwb", "prt", "eta0", "etab", "pclm", "pdiblc1", "pdiblc2",
    "pdiblcb", "pscbe1", "pscbe2", "pvag", "js", "jsw", "pb", "nj", "xti", "mj", "pbsw", "mjsw",
    "pbswg", "mjswg", "cj", "vfbcv", "vfb", "cjsw", "cjswg", "tpb", "tcj", "tpbsw", "tcjsw",
    "tpbswg", "tcjswg", "acde", "moin", "noff", "voffcv", "lint", "ll", "llc", "lln", "lw", "lwc",
    "lwn", "lwl", "lwlc", "lmin", "lmax", "wr", "wint", "dwg", "dwb", "wl", "wlc", "wln", "ww",
    "wwc", "wwn", "wwl", "wwlc", "wmin", "wmax", "b0", "b1", "cgsl", "cgdl", "ckappa", "cf", "clc",
    "cle", "dwc", "dlc", "alpha0", "alpha1", "beta0", "ijth", "noimod", "noia", "noib", "noic",
    "em", "ef", "af", "kf",
];

/// Parameters with `l`/`w`/`p` binning variants (`b3temp.c`).
const BINNABLE: &[&str] = &[
    "cdsc", "cdscb", "cdscd", "cit", "nfactor", "xj", "vsat", "at", "a0", "ags", "a1", "a2",
    "keta", "nsub", "nch", "ngate", "gamma1", "gamma2", "vbx", "vbm", "xt", "k1", "kt1", "kt1l",
    "kt2", "k2", "k3", "k3b", "w0", "nlx", "dvt0", "dvt1", "dvt2", "dvt0w", "dvt1w", "dvt2w",
    "drout", "dsub", "vth0", "ua", "ua1", "ub", "ub1", "uc", "uc1", "u0", "ute", "voff", "elm",
    "delta", "rdsw", "prwg", "prwb", "prt", "eta0", "etab", "pclm", "pdiblc1", "pdiblc2",
    "pdiblcb", "pscbe1", "pscbe2", "pvag", "wr", "dwg", "dwb", "b0", "b1", "cgsl", "cgdl",
    "ckappa", "cf", "clc", "cle", "alpha0", "alpha1", "beta0", "vfbcv", "vfb", "acde", "moin",
    "noff", "voffcv",
];

/// Alternative names LTspice 17.2.4 resolves to the same model field (probe bsim3_alias: each
/// alias run is bit-equal to its target, and with both given the later one on the card wins, as
/// with a repeated key). `vtho` keeps its `l`/`w`/`p` binning forms (`lvtho` = `lvth0`).
const ALIAS: &[(&str, &str)] = &[
    ("tref", "tnom"),
    ("vtho", "vth0"),
    ("ld", "lint"),
    ("wd", "wint"),
    ("n", "nj"),
    ("php", "pbsw"),
    // probe bsim3_jssw: `jssw` alone equals `jsw`, and with both on the card the later
    // one wins
    ("jssw", "jsw"),
];

/// Keys LTspice 17.2.4 reads on a level 8/49 card and simulates without: logged either as
/// `Ignoring BSIM parameter <KEY>` (`xl` .. `calcacm`) or as `Unrecognized parameter "<key>" --
/// ignored` (the rest; an error line, the run continues). Probes bsim3_params, bsim3_keys,
/// bsim3_keys2, bsim3_keys_ac (no DC or AC effect). Ignored here too, with one
/// `lt:model:BSIM3:warn:ignored` diagnostic per model (count = ignored keys). Keys outside
/// KNOWN, ALIAS and this list still decline: LTspice also *uses* some keys BSIM3 does not
/// define (`tt` adds a junction diffusion capacitance, `dtoxcv` changes the C-V), so an
/// unprobed key is not assumed to be ignored.
pub(super) const IGNORED: &[&str] = &[
    // "Ignoring BSIM parameter"
    "xl",
    "xw",
    "cta",
    "ctp",
    "pta",
    "ptp",
    "acm",
    "hdif",
    "ldif",
    "tlev",
    "tlevc",
    "sfvtflag",
    "vfbflag",
    "calcacm",
    // "Unrecognized parameter ... ignored"
    "binflag",
    "rsc",
    "rdc",
    "lmlt",
    "wmlt",
    "lxpart",
    "lkf",
    "wef",
    "eg",
    "gap1",
    "gap2",
    "dtemp",
    "lref",
    "xlref",
    "wref",
    "xwref",
    "alev",
    "rlev",
    "cjgate",
    "nds",
    "vnds",
    "trs",
    "trd",
    "is",
    "lambda",
    "mulu0",
    "delvto",
    "toxe",
    "ngcon",
    "stimod",
    "lmult",
    "tnoimod",
    "xjbv",
    "bvj",
    "iirat",
    "scalm",
    "tcv",
    "bex",
    "fex",
    "dlcig",
    "mismatchflag",
    "hspver",
    "fc",
    "cjsw0",
    "jsdw",
    "nqs",
    "lnlev",
    "ltref",
    "rgate",
    "rbody",
    "lphp",
    "ltnom",
    "lgdsnoi",
    "llintnoi",
    "dwbc",
    "tlevi",
    "lrd",
];

const INST_KNOWN: &[&str] = &[
    "l", "w", "ad", "as", "pd", "ps", "nrd", "nrs", "off", "ic", "nqsmod", "dtemp",
];

/// Resolved instance: kernel constants plus the scalars of limiting, stamping and states.
#[derive(Clone, Debug, PartialEq)]
pub struct B3Inst {
    pub typ: f64,
    pub flags: Flags,
    pub core: CoreP<f64>,
    /// `here->vth0` (signed model value, INITJCT start `type*vth0 + 0.1`).
    pub vth0: f64,
    /// pnjlim critical voltage (`model->vcrit`) and thermal voltage of limiting (`CONSTvt0`).
    pub vcrit: f64,
    pub vt0: f64,
    pub gdrain: f64,
    pub gsource: f64,
    pub cgbo: f64,
    pub m: f64,
    pub off: bool,
    /// `ic=vds,vgs,vbs` (real frame).
    pub ic: [f64; 3],
    /// Warnings LTspice prints (`Pd = 0 is less than W.`), for the log.
    pub warn_pd: bool,
    pub warn_ps: bool,
    /// The model (index into `Circuit::models`) and its count of [`IGNORED`] keys, for the
    /// once-per-model `lt:model:BSIM3:warn:ignored` diagnostic.
    pub model: u32,
    pub ignored: u32,
    /// capMod 3 with a non-zero `dtoxcv`: the once-per-model
    /// `lt:model:BSIM3:warn:dtoxcv` notice of the measured residual.
    pub dtoxcv3: bool,
}

fn bad(i: InstId, what: &str) -> Decline {
    Decline::new(
        format!("lt:model:BSIM3:value:{what}"),
        Some(i),
        format!("BSIM3: invalid {what}"),
    )
}

/// Map a model key to (base name, binning slot 0..=3: base, l, w, p), resolving [`ALIAS`]es.
fn classify(k: &str) -> Option<(&str, usize)> {
    if KNOWN.contains(&k) {
        return Some((k, 0));
    }
    if let Some(&(_, t)) = ALIAS.iter().find(|a| a.0 == k) {
        return Some((t, 0));
    }
    for (pre, slot) in [("l", 1), ("w", 2), ("p", 3)] {
        if let Some(rest) = k.strip_prefix(pre) {
            if BINNABLE.contains(&rest) {
                return Some((rest, slot));
            }
            if let Some(&(_, t)) = ALIAS.iter().find(|a| a.0 == rest) {
                if BINNABLE.contains(&t) {
                    return Some((t, slot));
                }
            }
        }
    }
    None
}

/// Model-group switches (part of the group key) for an instance, before full resolution.
pub fn flags_of(ir: &Circuit, i: InstId) -> Option<Flags> {
    let inst = &ir.instances[i as usize];
    let mp = &ir.models[inst.model? as usize].params;
    let capmod = params::num(mp, "capmod").unwrap_or(3.0);
    let mobmod = params::num(mp, "mobmod").unwrap_or(1.0);
    let xpart = params::num(mp, "xpart").unwrap_or(0.0);
    Some(Flags {
        capmod: capmod as u8,
        mobmod: mobmod as u8,
        xpart: if xpart < 0.5 {
            0
        } else if xpart > 0.5 {
            2
        } else {
            1
        },
        vgdp: super::VGDP,
        fastexp: false,
    })
}

/// Everything [`resolve`] reads from an instance besides its id (which only names the instance
/// in a [`Decline`]), as an exact key: the model, `m`, the terminal count,
/// whether an instance temperature is set and every instance parameter (key and value bits).
/// Instances with equal keys resolve to equal [`B3Inst`] values (`resolve` is a pure function
/// of these inputs and the run's temperatures), so the planner resolves each distinct key once
/// (sram_bsim3: ~6k instances, a handful of geometries; resolve was ~11 % of the run). `None`
/// for parameter values without an exact encoding (strings, expressions): resolved directly.
pub fn resolve_key(ir: &Circuit, i: InstId) -> Option<Vec<u64>> {
    let inst = &ir.instances[i as usize];
    let mut k = vec![
        inst.model.map_or(u64::MAX, |m| m as u64),
        inst.m.to_bits(),
        inst.terminals.len() as u64,
        inst.temp.is_some() as u64,
        inst.temp.map_or(0, f64::to_bits),
    ];
    for p in &inst.params {
        k.push(p.key.len() as u64);
        k.extend(p.key.as_bytes().chunks(8).map(|c| {
            let mut b = [0u8; 8];
            b[..c.len()].copy_from_slice(c);
            u64::from_le_bytes(b)
        }));
        match &p.value {
            Value::Num(v) => k.extend([0, v.to_bits()]),
            Value::List(l) => {
                k.extend([1, l.len() as u64]);
                for x in l {
                    match x {
                        Value::Num(v) => k.push(v.to_bits()),
                        _ => return None,
                    }
                }
            }
            _ => return None,
        }
    }
    Some(k)
}

/// Resolve model + instance at circuit temperature `temp_c` (°C).
pub fn resolve(ir: &Circuit, i: InstId, temp_c: f64, tnom_c: f64) -> Result<B3Inst, Decline> {
    let inst = &ir.instances[i as usize];
    let model = inst
        .model
        .map(|m| &ir.models[m as usize])
        .ok_or_else(|| Decline::new("lt:model:BSIM3:nomodel", Some(i), "BSIM3 without model"))?;
    let mp = &model.params;
    // base[k] / bin[k] lookups (later definitions win)
    let mut vals: std::collections::HashMap<&str, [Option<f64>; 4]> = Default::default();
    let mut ignored = 0u32;
    for p in mp {
        let k = p.key.as_str();
        if IGNORED.contains(&k) {
            ignored += 1;
            continue;
        }
        let Some((base, slot)) = classify(k) else {
            return Err(Decline::new(
                format!("lt:model:BSIM3:param:{k}"),
                Some(i),
                format!("BSIM3 model parameter `{k}`"),
            ));
        };
        let v = match &p.value {
            Value::Num(v) => *v,
            _ if k == "version" => 0.0,
            _ => {
                return Err(Decline::new(
                    format!("lt:model:BSIM3:param:{k}:nonnumeric"),
                    Some(i),
                    format!("BSIM3 model parameter `{k}` is not a number"),
                ));
            }
        };
        vals.entry(base).or_insert([None; 4])[slot] = Some(v);
    }
    let given = |k: &str| vals.get(k).and_then(|v| v[0]);
    let g = |k: &str, d: f64| given(k).unwrap_or(d);
    params::check_known(inst, i, INST_KNOWN, "lt:inst:BSIM3")?;
    if inst.terminals.len() != 4 {
        return Err(Decline::new(
            "lt:inst:BSIM3:nodes",
            Some(i),
            "BSIM3 needs 4 nodes",
        ));
    }
    if inst.temp.is_some() || params::num(&inst.params, "dtemp").is_some_and(|d| d != 0.0) {
        return Err(Decline::new(
            "lt:inst:BSIM3:temp",
            Some(i),
            "BSIM3 instance temperature",
        ));
    }
    let typ = match model.type_name.as_str() {
        "nmos" => 1.0,
        "pmos" => -1.0,
        t => {
            return Err(Decline::new(
                format!("lt:model:BSIM3:type:{t}"),
                Some(i),
                "BSIM3 model type",
            ));
        }
    };
    let m = inst.m;
    if !(m > 0.0 && m.is_finite()) {
        return Err(bad(i, "m"));
    }

    // ---- switches
    let mobmod = g("mobmod", 1.0);
    let capmod = g("capmod", 3.0);
    if ![1.0, 2.0, 3.0].contains(&mobmod) {
        return Err(Decline::new(
            "lt:model:BSIM3:mobmod",
            Some(i),
            "BSIM3 mobMod not 1, 2 or 3",
        ));
    }
    if ![0.0, 1.0, 2.0, 3.0].contains(&capmod) {
        return Err(Decline::new(
            "lt:model:BSIM3:capmod",
            Some(i),
            "BSIM3 capMod not 0..3",
        ));
    }
    // LTspice's dtoxcv has no effect on capMod 0 and is the charge-centroid oxide of
    // capMod 3 (`toxp`); on capMod 1 and 2 it moves the gate and bulk charge rows by a small
    // non-reciprocal amount (<= 3 %, probes bsim3_cap1/2) fastspice does not reproduce
    if g("dtoxcv", 0.0) != 0.0 && (capmod == 1.0 || capmod == 2.0) {
        return Err(Decline::new(
            "lt:model:BSIM3:param:dtoxcv",
            Some(i),
            "BSIM3 dtoxcv on capMod 1 or 2 (LTspice's small non-reciprocal charge change is not modelled)",
        ));
    }
    let nqs_inst = params::num(&inst.params, "nqsmod").unwrap_or(0.0);
    if g("nqsmod", 0.0) != 0.0 || nqs_inst != 0.0 {
        return Err(Decline::new(
            "lt:model:BSIM3:nqsmod",
            Some(i),
            "BSIM3 NQS model",
        ));
    }
    if g("acnqsmod", 0.0) != 0.0 {
        return Err(Decline::new(
            "lt:model:BSIM3:acnqsmod",
            Some(i),
            "BSIM3 AC NQS model",
        ));
    }
    let xpart = g("xpart", 0.0);
    if xpart < 0.0 {
        return Err(Decline::new(
            "lt:model:BSIM3:xpart",
            Some(i),
            "BSIM3 xpart < 0 (no charges)",
        ));
    }
    let binunit = g("binunit", 1.0);
    let paramchk = g("paramchk", 0.0);

    // ---- model defaults (b3set.c)
    let tox = g("tox", 150.0e-10);
    let cox = 3.453133e-11 / tox;
    let toxm = g("toxm", tox);
    let toxp = tox - g("dtoxcv", 0.0);
    let coxp = 3.453133e-11 / toxp;
    let tt = g("tt", 0.0);
    let drout = g("drout", 0.56);
    let uc_def = if mobmod == 3.0 { -0.0465 } else { -0.0465e-9 };
    let uc1_def = if mobmod == 3.0 { -0.056 } else { -0.056e-9 };
    let u0_def = if typ > 0.0 { 0.067 } else { 0.025 };
    let defaults: &[(&str, f64)] = &[
        ("cdsc", 2.4e-4),
        ("cdscb", 0.0),
        ("cdscd", 0.0),
        ("cit", 0.0),
        ("nfactor", 1.0),
        ("xj", 0.15e-6),
        ("vsat", 8.0e4),
        ("at", 3.3e4),
        ("a0", 1.0),
        ("ags", 0.0),
        ("a1", 0.0),
        ("a2", 1.0),
        ("keta", -0.047),
        ("nsub", 6.0e16),
        ("nch", 1.7e17),
        ("ngate", 0.0),
        ("vbm", -3.0),
        ("xt", 1.55e-7),
        ("kt1", -0.11),
        ("kt1l", 0.0),
        ("kt2", 0.022),
        ("k3", 80.0),
        ("k3b", 0.0),
        ("w0", 2.5e-6),
        ("nlx", 1.74e-7),
        ("dvt0", 2.2),
        ("dvt1", 0.53),
        ("dvt2", -0.032),
        ("dvt0w", 0.0),
        ("dvt1w", 5.3e6),
        ("dvt2w", -0.032),
        ("drout", drout),
        ("dsub", drout),
        ("vth0", if typ > 0.0 { 0.7 } else { -0.7 }),
        ("ua", 2.25e-9),
        ("ua1", 4.31e-9),
        ("ub", 5.87e-19),
        ("ub1", -7.61e-18),
        ("uc", uc_def),
        ("uc1", uc1_def),
        ("u0", u0_def),
        ("ute", -1.5),
        ("voff", -0.08),
        ("delta", 0.01),
        ("rdsw", 0.0),
        ("prwg", 0.0),
        ("prwb", 0.0),
        ("prt", 0.0),
        ("eta0", 0.08),
        ("etab", -0.07),
        ("pclm", 1.3),
        ("pdiblc1", 0.39),
        ("pdiblc2", 0.0086),
        ("pdiblcb", 0.0),
        ("pscbe1", 4.24e8),
        ("pscbe2", 1.0e-5),
        ("pvag", 0.0),
        ("wr", 1.0),
        ("dwg", 0.0),
        ("dwb", 0.0),
        ("b0", 0.0),
        ("b1", 0.0),
        ("alpha0", 0.0),
        ("alpha1", 0.0),
        ("beta0", 30.0),
        ("elm", 5.0),
        ("cgsl", 0.0),
        ("cgdl", 0.0),
        ("ckappa", 0.6),
        ("clc", 0.1e-6),
        ("cle", 0.6),
        ("vfbcv", -1.0),
        ("acde", 1.0),
        ("moin", 15.0),
        ("noff", 1.0),
        ("voffcv", 0.0),
        ("k1", 0.0),
        ("k2", 0.0),
        ("gamma1", 0.0),
        ("gamma2", 0.0),
        ("vbx", 0.0),
        ("vfb", 0.0),
        ("cf", 2.0 * EPSOX / PI * fs_libm::log(1.0 + 0.4e-6 / tox)),
    ];
    let lint = g("lint", 0.0);
    let ll = g("ll", 0.0);
    let lw = g("lw", 0.0);
    let lwl = g("lwl", 0.0);
    let (llc, lwc, lwlc) = (g("llc", ll), g("lwc", lw), g("lwlc", lwl));
    let (lln, lwn) = (g("lln", 1.0), g("lwn", 1.0));
    let wint = g("wint", 0.0);
    let wl = g("wl", 0.0);
    let ww = g("ww", 0.0);
    let wwl = g("wwl", 0.0);
    let (wlc, wwc, wwlc) = (g("wlc", wl), g("wwc", ww), g("wwlc", wwl));
    let (wln, wwn) = (g("wln", 1.0), g("wwn", 1.0));
    let dwc_m = g("dwc", wint);
    let dlc_m = g("dlc", lint);
    let xj_m = g("xj", 0.15e-6);
    let cgdl_m = g("cgdl", 0.0);
    let cgsl_m = g("cgsl", 0.0);
    let ov = |k: &str, cl: f64| -> f64 {
        given(k).unwrap_or(if given("dlc").is_some_and(|d| d > 0.0) {
            dlc_m * cox - cl
        } else {
            0.6 * xj_m * cox
        })
    };
    let mut cgdo_m = ov("cgdo", cgdl_m);
    let mut cgso_m = ov("cgso", cgsl_m);
    let mut cgbo_m = g("cgbo", 2.0 * dwc_m * cox);
    let rsh = g("rsh", 0.0);
    let cj = g("cj", 5.0e-4);
    let cjsw = g("cjsw", 5.0e-10);
    let cjswg = g("cjswg", cjsw);
    let js = g("js", 1.0e-4);
    let jsw = g("jsw", 0.0);
    let mut pb = g("pb", 1.0);
    let mut pbsw = g("pbsw", 1.0);
    let mut pbswg = g("pbswg", pbsw);
    let mj = g("mj", 0.5);
    let mjsw = g("mjsw", 0.33);
    let mjswg = g("mjswg", mjsw);
    let nj = g("nj", 1.0);
    let xti = g("xti", 3.0);
    let ijth = g("ijth", 0.1);

    // ---- model temperature (b3temp.c)
    let temp = temp_c + CTOK;
    let tnom = given("tnom").map(|t| t + CTOK).unwrap_or(tnom_c + CTOK);
    pb = if pb < 0.1 { 0.1 } else { pb };
    pbsw = if pbsw < 0.1 { 0.1 } else { pbsw };
    pbswg = if pbswg < 0.1 { 0.1 } else { pbswg };
    let tratio = temp / tnom;
    let vt0 = BOLTZ * (27.0 + CTOK) / CHARGE;
    let vcrit = vt0 * fs_libm::log(vt0 / (std::f64::consts::SQRT_2 * 1.0e-14));
    let factor1 = fs_libm::sqrt(EPSSI / EPSOX * tox);
    let vtm0 = KBOQ * tnom;
    let eg0 = 1.16 - 7.02e-4 * tnom * tnom / (tnom + 1108.0);
    let ni = 1.45e10
        * (tnom / 300.15)
        * fs_libm::sqrt(tnom / 300.15)
        * fs_libm::exp(21.5565981 - eg0 / (2.0 * vtm0));
    let vtm = KBOQ * temp;
    let eg = 1.16 - 7.02e-4 * temp * temp / (temp + 1108.0);
    let (mut js_t, mut jsw_t) = if temp != tnom {
        let t0 = eg0 / vtm0 - eg / vtm + xti * fs_libm::log(temp / tnom);
        let t1 = fs_libm::exp(t0 / nj);
        (js * t1, jsw * t1)
    } else {
        (js, jsw)
    };
    if js_t < 0.0 {
        js_t = 0.0;
    }
    if jsw_t < 0.0 {
        jsw_t = 0.0;
    }
    let del_temp = temp - tnom;
    let tcap = |c: f64, tc: f64| -> f64 {
        let t0 = tc * del_temp;
        if t0 >= -1.0 { c * (1.0 + t0) } else { 0.0 }
    };
    let cj_t = tcap(cj, g("tcj", 0.0));
    let cjsw_t = tcap(cjsw, g("tcjsw", 0.0));
    let cjswg_t = tcap(cjswg, g("tcjswg", 0.0));
    let mut phib = pb - g("tpb", 0.0) * del_temp;
    if phib < 0.01 {
        phib = 0.01;
    }
    let mut phibsw = pbsw - g("tpbsw", 0.0) * del_temp;
    if phibsw <= 0.01 {
        phibsw = 0.01;
    }
    let mut phibswg = pbswg - g("tpbswg", 0.0) * del_temp;
    if phibswg <= 0.01 {
        phibswg = 0.01;
    }

    // ---- instance geometry
    let inum = |k: &str| params::num(&inst.params, k);
    let l = inum("l").unwrap_or(super::DEF_L);
    let w = inum("w").unwrap_or(super::DEF_W);
    let ad = inum("ad").unwrap_or(0.0);
    let as_ = inum("as").unwrap_or(0.0);
    let pd = inum("pd").unwrap_or(0.0);
    let ps = inum("ps").unwrap_or(0.0);
    // LTspice: no series resistance unless NRD/NRS are given (probe bsim3_inst: m4 with RSH
    // alone equals an instance without resistance; b3set.c would default the squares to 1)
    let nrd = inum("nrd").unwrap_or(0.0);
    let nrs = inum("nrs").unwrap_or(0.0);
    let (xl, xw) = (0.0, 0.0); // LTspice ignores XL/XW
    let t0 = fs_libm::pow(l, lln);
    let t1 = fs_libm::pow(w, lwn);
    let dl = lint + (ll / t0 + lw / t1 + lwl / (t0 * t1));
    let dlc = dlc_m + (llc / t0 + lwc / t1 + lwlc / (t0 * t1));
    let t2 = fs_libm::pow(l, wln);
    let t3 = fs_libm::pow(w, wwn);
    let dw = wint + (wl / t2 + ww / t3 + wwl / (t2 * t3));
    let dwc = dwc_m + (wlc / t2 + wwc / t3 + wwlc / (t2 * t3));
    let leff = l + xl - 2.0 * dl;
    let weff = w + xw - 2.0 * dw;
    let leff_cv = l + xl - 2.0 * dlc;
    let weff_cv = w + xw - 2.0 * dwc;
    if !(leff > 0.0) {
        return Err(bad(i, "leff"));
    }
    if !(weff > 0.0) {
        return Err(bad(i, "weff"));
    }
    if !(leff_cv > 0.0) {
        return Err(bad(i, "leffcv"));
    }
    if !(weff_cv > 0.0) {
        return Err(bad(i, "weffcv"));
    }
    let (inv_l, inv_w, inv_lw) = if binunit == 1.0 {
        (1.0e-6 / leff, 1.0e-6 / weff, 1.0e-12 / (leff * weff))
    } else {
        (1.0 / leff, 1.0 / weff, 1.0 / (leff * weff))
    };
    let def = |k: &str| {
        defaults
            .iter()
            .find(|(n, _)| *n == k)
            .map(|x| x.1)
            .unwrap_or(0.0)
    };
    let bin = |k: &str| -> f64 {
        let v = vals.get(k).copied().unwrap_or([None; 4]);
        v[0].unwrap_or_else(|| def(k))
            + v[1].unwrap_or(0.0) * inv_l
            + v[2].unwrap_or(0.0) * inv_w
            + v[3].unwrap_or(0.0) * inv_lw
    };
    let k1_given = given("k1").is_some();
    let k2_given = given("k2").is_some();

    let cdsc = bin("cdsc");
    let cdscb = bin("cdscb");
    let cdscd = bin("cdscd");
    let cit = bin("cit");
    let nfactor = bin("nfactor");
    let xj = bin("xj");
    let vsat = bin("vsat");
    let at = bin("at");
    let a0 = bin("a0");
    let ags = bin("ags");
    let mut a1 = bin("a1");
    let mut a2 = bin("a2");
    let keta = bin("keta");
    let nsub = bin("nsub");
    let mut npeak = bin("nch");
    let ngate = bin("ngate");
    let mut gamma1 = bin("gamma1");
    let mut gamma2 = bin("gamma2");
    let mut vbx = bin("vbx");
    let mut vbm = bin("vbm");
    let xt = bin("xt");
    let mut k1 = bin("k1");
    let kt1 = bin("kt1");
    let kt1l = bin("kt1l");
    let kt2 = bin("kt2");
    let mut k2 = bin("k2");
    let k3 = bin("k3");
    let k3b = bin("k3b");
    let w0 = bin("w0");
    let nlx = bin("nlx");
    let dvt0 = bin("dvt0");
    let dvt1 = bin("dvt1");
    let dvt2 = bin("dvt2");
    let dvt0w = bin("dvt0w");
    let dvt1w = bin("dvt1w");
    let dvt2w = bin("dvt2w");
    let drout = bin("drout");
    let dsub = bin("dsub");
    let mut vth0 = bin("vth0");
    let ua = bin("ua");
    let ua1 = bin("ua1");
    let ub = bin("ub");
    let ub1 = bin("ub1");
    let uc = bin("uc");
    let uc1 = bin("uc1");
    let mut u0 = bin("u0");
    let ute = bin("ute");
    let voff = bin("voff");
    let delta = bin("delta");
    let rdsw = bin("rdsw");
    let prwg = bin("prwg");
    let prwb = bin("prwb");
    let prt = bin("prt");
    let eta0 = bin("eta0");
    let etab = bin("etab");
    let pclm = bin("pclm");
    let pdibl1 = bin("pdiblc1");
    let pdibl2 = bin("pdiblc2");
    let pdiblb = bin("pdiblcb");
    let pscbe1 = bin("pscbe1");
    let pscbe2 = bin("pscbe2");
    let pvag = bin("pvag");
    let wr = bin("wr");
    let dwg = bin("dwg");
    let dwb = bin("dwb");
    let b0 = bin("b0");
    let b1 = bin("b1");
    let cgsl = bin("cgsl");
    let cgdl = bin("cgdl");
    let ckappa = bin("ckappa");
    let cf = bin("cf");
    let clc = bin("clc");
    let cle = bin("cle");
    let alpha0 = bin("alpha0");
    let alpha1 = bin("alpha1");
    let beta0 = bin("beta0");
    let vfbcv = bin("vfbcv");
    let mut vfb = bin("vfb");
    let mut acde = bin("acde");
    let moin = bin("moin");
    let noff = bin("noff");
    let voffcv = bin("voffcv");

    let abulk_cv_factor = 1.0 + fs_libm::pow(clc / leff_cv, cle);
    let t0 = tratio - 1.0;
    let ua = ua + ua1 * t0;
    let ub = ub + ub1 * t0;
    let uc = uc + uc1 * t0;
    if u0 > 1.0 {
        u0 /= 1.0e4;
    }
    let u0temp = u0 * fs_libm::pow(tratio, ute);
    let vsattemp = vsat - at * t0;
    let mut rds0 = (rdsw + prt * t0) / fs_libm::pow(weff * 1e6, wr);

    // ---- checks (b3check.c): fatal → decline; paramChk clamps
    // not `!(0.0..=1e25).contains(&ngate)`: that is true for NaN, these comparisons are false
    #[allow(clippy::manual_range_contains)]
    let fatal = [
        (nlx < -leff, "nlx"),
        (tox <= 0.0, "tox"),
        (toxm <= 0.0, "toxm"),
        // unprobed in LTspice: a non-positive capMod 3 charge-centroid oxide, a negative tt
        (capmod == 3.0 && toxp <= 0.0, "dtoxcv"),
        (tt < 0.0, "tt"),
        (npeak <= 0.0, "nch"),
        (nsub <= 0.0, "nsub"),
        (ngate < 0.0 || ngate > 1.0e25, "ngate"),
        (xj <= 0.0, "xj"),
        (dvt1 < 0.0, "dvt1"),
        (dvt1w < 0.0, "dvt1w"),
        (w0 == -weff, "w0"),
        (dsub < 0.0, "dsub"),
        (b1 == -weff, "b1"),
        (u0temp <= 0.0, "u0"),
        (delta < 0.0, "delta"),
        (vsattemp <= 0.0, "vsat"),
        (pclm <= 0.0, "pclm"),
        (drout < 0.0, "drout"),
        (ijth < 0.0, "ijth"),
        (clc < 0.0, "clc"),
    ];
    for (f, what) in fatal {
        if f {
            return Err(bad(i, what));
        }
    }
    let warn_pd = cjsw > 0.0 || cjswg > 0.0;
    let (warn_pd, warn_ps) = (warn_pd && pd < weff, warn_pd && ps < weff);
    if paramchk == 1.0 {
        if a2 < 0.01 {
            a2 = 0.01;
        } else if a2 > 1.0 {
            a2 = 1.0;
            a1 = 0.0;
        }
        if rdsw < 0.0 || (rds0 > 0.0 && rds0 < 0.001) {
            rds0 = 0.0;
        }
        if cgdo_m < 0.0 {
            cgdo_m = 0.0;
        }
        if cgso_m < 0.0 {
            cgso_m = 0.0;
        }
        if cgbo_m < 0.0 {
            cgbo_m = 0.0;
        }
    }
    let cgdo = (cgdo_m + cf) * weff_cv;
    let cgso = (cgso_m + cf) * weff_cv;
    let cgbo = cgbo_m * leff_cv;

    if given("nch").is_none() && given("gamma1").is_some() {
        let t0 = gamma1 * cox;
        npeak = 3.021e22 * t0 * t0;
    }
    let phi = 2.0 * vtm0 * fs_libm::log(npeak / ni);
    let sqrt_phi = fs_libm::sqrt(phi);
    let phis3 = sqrt_phi * phi;
    let xdep0 = fs_libm::sqrt(2.0 * EPSSI / (CHARGE_Q * npeak * 1.0e6)) * sqrt_phi;
    let litl = fs_libm::sqrt(3.0 * xj * tox);
    let vbi = vtm0 * fs_libm::log(1.0e20 * npeak / (ni * ni));
    let cdep0 = fs_libm::sqrt(CHARGE_Q * EPSSI * npeak * 1.0e6 / 2.0 / phi);
    let ldeb = fs_libm::sqrt(EPSSI * vtm0 / (CHARGE_Q * npeak * 1.0e6)) / 3.0;
    acde *= fs_libm::pow(npeak / 2.0e16, -0.25);
    if k1_given || k2_given {
        if !k1_given {
            k1 = 0.53;
        }
        if !k2_given {
            k2 = -0.0186;
        }
    } else {
        if given("vbx").is_none() {
            vbx = phi - 7.7348e-4 * npeak * xt * xt;
        }
        if vbx > 0.0 {
            vbx = -vbx;
        }
        if vbm > 0.0 {
            vbm = -vbm;
        }
        if given("gamma1").is_none() {
            gamma1 = 5.753e-12 * fs_libm::sqrt(npeak) / cox;
        }
        if given("gamma2").is_none() {
            gamma2 = 5.753e-12 * fs_libm::sqrt(nsub) / cox;
        }
        let t0 = gamma1 - gamma2;
        let t1 = fs_libm::sqrt(phi - vbx) - sqrt_phi;
        let t2 = fs_libm::sqrt(phi * (phi - vbm)) - phi;
        k2 = t0 * t1 / (2.0 * t2 + vbm);
        k1 = gamma2 - 2.0 * k2 * fs_libm::sqrt(phi - vbm);
    }
    let mut vbsc = if k2 < 0.0 {
        let t0 = 0.5 * k1 / k2;
        let v = 0.9 * (phi - t0 * t0);
        v.clamp(-30.0, -3.0)
    } else {
        -30.0
    };
    if vbsc > vbm {
        vbsc = vbm;
    }
    let vth0_given = given("vth0").is_some();
    if given("vfb").is_none() {
        vfb = if vth0_given {
            typ * vth0 - phi - k1 * sqrt_phi
        } else {
            -1.0
        };
    }
    if !vth0_given {
        vth0 = typ * (vfb + phi + k1 * sqrt_phi);
    }
    let k1ox = k1 * tox / toxm;
    let k2ox = k2 * tox / toxm;
    let t1 = fs_libm::sqrt(EPSSI / EPSOX * tox * xdep0);
    let t0 = fs_libm::exp(-0.5 * dsub * leff / t1);
    let theta0vb0 = t0 + 2.0 * t0 * t0;
    let t0 = fs_libm::exp(-0.5 * drout * leff / t1);
    let t2 = t0 + 2.0 * t0 * t0;
    let theta_rout = pdibl1 * t2 + pdibl2;
    let tmp = fs_libm::sqrt(xdep0);
    let tmp1 = vbi - phi;
    let tmp2 = factor1 * tmp;
    let thr = |t0: f64| {
        let t1 = if t0 > -EXP_THRESHOLD {
            fs_libm::exp(t0)
        } else {
            MIN_EXP
        };
        t1 * (1.0 + 2.0 * t1)
    };
    let t2 = dvt0w * thr(-0.5 * dvt1w * weff * leff / tmp2) * tmp1;
    let t3 = dvt0 * thr(-0.5 * dvt1 * leff / tmp2) * tmp1;
    let t4 = tox * phi / (weff + w0);
    let t0 = fs_libm::sqrt(1.0 + nlx / leff);
    let t5 = k1ox * (t0 - 1.0) * sqrt_phi + (kt1 + kt1l / leff) * (tratio - 1.0);
    let tmp3 = typ * vth0 - t2 - t3 + k3 * t4 + t5;
    let vfbzb = tmp3 - phi - k1 * sqrt_phi;

    // ---- instance
    // series resistance: RSH*NRD (NRS) when positive, else the model's RD (RS) in ohms when
    // positive (LTspice's extension, probes bsim3_alias/bsim3_rdrs: bit-equal to an external
    // resistor of RD/M; RD is ignored when RSH*NRD > 0; zero or negative RD adds none)
    let gcond = |sq: f64, r_model: f64| {
        let r = rsh * sq;
        if r > 0.0 {
            1.0 / r
        } else if r_model > 0.0 {
            1.0 / r_model
        } else {
            0.0
        }
    };
    let nvtm = vtm * nj;
    let sat = |a: f64, p: f64| {
        if a <= 0.0 && p <= 0.0 {
            1.0e-14
        } else {
            a * js_t + p * jsw_t
        }
    };
    let src_sat = sat(as_, ps);
    let drn_sat = sat(ad, pd);
    let vjm = |s: f64| {
        if s > 0.0 && ijth > 0.0 {
            let v = nvtm * fs_libm::log(ijth / s + 1.0);
            (v, s * fs_libm::exp(v / nvtm))
        } else {
            (0.0, 0.0)
        }
    };
    let (vjsm, is_evjsm) = vjm(src_sat);
    let (vjdm, is_evjdm) = vjm(drn_sat);
    // junction capacitances (b3ld.c, v3.2.3+: temperature-updated unit capacitances)
    let czbd = cj_t * ad;
    let czbs = cj_t * as_;
    let side = |per: f64| {
        if per < weff {
            (0.0, cjswg_t * per)
        } else {
            (cjsw_t * (per - weff), cjswg_t * weff)
        }
    };
    let (czbdsw, czbdswg) = side(pd);
    let (czbssw, czbsswg) = side(ps);

    let core = CoreP {
        src_sat,
        drn_sat,
        nvtm,
        ijth,
        vjsm,
        is_evjsm,
        vjdm,
        is_evjdm,
        vbsc,
        phi,
        phis3,
        sqrt_phi,
        xdep0,
        xdep0_sqrtphi: xdep0 / sqrt_phi,
        v0: vbi - phi,
        factor1,
        dvt2,
        dvt2w,
        nd1: -0.5 * dvt1 * leff,
        nd1w: -0.5 * dvt1w * weff * leff,
        dvt0,
        dvt0w,
        nlx_term: k1ox * (fs_libm::sqrt(1.0 + nlx / leff) - 1.0) * sqrt_phi,
        kt1_l: kt1 + kt1l / leff,
        kt2,
        temp_ratio: temp / tnom - 1.0,
        k3_fac: tox * phi / (weff + w0),
        eta0,
        etab,
        theta0vb0,
        vth_a: typ * vth0 - k1 * sqrt_phi,
        k1ox,
        k2ox,
        k3,
        k3b,
        nfe: nfactor * EPSSI,
        cdsc,
        cdscb,
        cdscd,
        cit,
        cox,
        ngate,
        vfb_phi: vfb + phi,
        poly_t1: 1.0e6 * CHARGE_Q * EPSSI * ngate / (cox * cox),
        vtm,
        voff,
        vgsteff_sub: vtm * cdep0 / cox,
        dt2_fac: -cox / (vtm * cdep0),
        weff,
        leff,
        dwg,
        dwb,
        prwg,
        prwb,
        rds0,
        xj,
        a0,
        b0_term: b0 / (weff + b1),
        ags,
        keta,
        ua,
        ub,
        uc,
        tox,
        u0temp,
        vsattemp,
        a1,
        a2,
        delta,
        pclm,
        litl,
        theta_rout,
        pdiblb,
        pvag,
        pscbe1,
        pscbe2,
        scbe_thr: pscbe1 * litl / EXP_THRESHOLD,
        alpha: alpha0 + alpha1 * leff,
        beta0,
        vfbcv,
        abulk_cv_factor,
        cox_wl: cox * weff_cv * leff_cv,
        coxp,
        toxp,
        tt,
        noff,
        voffcv,
        vfbzb,
        acde,
        ldeb,
        moin,
        cgdo,
        cgso,
        cgbo,
        weff_cv,
        cgdl,
        cgsl,
        ckappa,
        czbd,
        czbdsw,
        czbdswg,
        czbs,
        czbssw,
        czbsswg,
        mj,
        mjsw,
        mjswg,
        phib,
        phibsw,
        phibswg,
        vb0: Default::default(),
        vbm: Default::default(),
    }
    .with_vb0();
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
    let flags = flags_of(ir, i).expect("model present");
    let r = B3Inst {
        typ,
        flags,
        core,
        vth0,
        vcrit,
        vt0,
        gdrain: m * gcond(nrd, g("rd", 0.0)),
        gsource: m * gcond(nrs, g("rs", 0.0)),
        cgbo,
        m,
        off: inum("off").is_some(),
        ic,
        warn_pd,
        warn_ps,
        model: inst.model.expect("model present"),
        ignored,
        dtoxcv3: capmod == 3.0 && g("dtoxcv", 0.0) != 0.0,
    };
    if !core_finite(&r.core) || ![r.vth0, r.gdrain, r.gsource].iter().all(|v| v.is_finite()) {
        return Err(bad(i, "constants"));
    }
    if (mj == 1.0 && czbd + czbs != 0.0)
        || (mjsw == 1.0 && czbdsw + czbssw != 0.0)
        || (mjswg == 1.0 && czbdswg + czbsswg != 0.0)
    {
        return Err(bad(i, "grading"));
    }
    Ok(r)
}

fn core_finite(c: &CoreP<f64>) -> bool {
    // a debug-format scan would allocate; check the fields that every evaluation divides by or
    // multiplies with (the remaining ones derive from them)
    [
        c.phi,
        c.sqrt_phi,
        c.xdep0,
        c.v0,
        c.factor1,
        c.nd1,
        c.nd1w,
        c.vth_a,
        c.k1ox,
        c.k2ox,
        c.cox,
        c.vtm,
        c.vgsteff_sub,
        c.dt2_fac,
        c.weff,
        c.leff,
        c.rds0,
        c.u0temp,
        c.vsattemp,
        c.litl,
        c.theta_rout,
        c.theta0vb0,
        c.vbsc,
        c.vfbzb,
        c.ldeb,
        c.acde,
        c.cox_wl,
        c.coxp,
        c.cgdo,
        c.cgso,
        c.cgbo,
        c.czbd,
        c.czbs,
        c.czbdsw,
        c.czbssw,
        c.czbdswg,
        c.czbsswg,
        c.nvtm,
        c.vjsm,
        c.vjdm,
        c.is_evjsm,
        c.is_evjdm,
        c.src_sat,
        c.drn_sat,
        c.k3_fac,
        c.b0_term,
        c.abulk_cv_factor,
        c.ua,
        c.ub,
        c.uc,
        c.poly_t1,
        c.nlx_term,
        c.kt1_l,
    ]
    .iter()
    .all(|v| v.is_finite())
        && c.phi > 0.0
}
