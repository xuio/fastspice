//! OTA instance configuration: parameter resolution, defaults and refusals with feature keys
//! `lt:adev:OTA:*`.

use fs_ir::{ExprId, InstId, Instance, UnknownId, Value};

use super::law::{Law, Mult, Par};
use crate::api::{Decline, RunCx};

pub const PREFIX: &str = "lt:adev:OTA";

/// Keys the OTA understands. `vt`, `tau`, `ierr`, `eaclk`, `ibuck` and the noise keys are
/// accepted without effect (measured no-ops in `.op`/`.tran`: probes s_noop, t_noop, t_tau).
const NUMERIC: &[&str] = &[
    "g",
    "iout",
    "isrc",
    "isource",
    "isink",
    "ref",
    "rout",
    "cout",
    "vhigh",
    "vlow",
    "rclamp",
    "epsilon",
    "ioffset",
    "rmux",
    "reciprocal",
    "ic",
    "vt",
    "tau",
    "ierr",
];
const FLAGS: &[&str] = &["linear", "asym"];
/// Accepted in any value form and ignored.
/// (`offset`: the same current with 0, 0.1 and without it, probe ltcards/ota_lim)
const IGNORED: &[&str] = &[
    "offset", "eaclk", "ibuck", "en", "enk", "in", "ink", "incm", "incmk",
];

/// Default Iout when no limit is given (probe s_law: 10u tanh).
pub const IOUT_DEFAULT: f64 = 10e-6;
/// Default clamp levels relative to com (probe s_clamp).
pub const VHIGH_DEFAULT: f64 = 2.0;
pub const VLOW_DEFAULT: f64 = 0.0;

/// Powerup gate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Powerup {
    None,
    /// A constant: on when > 0.5.
    Const(bool),
    /// A run-time expression of the circuit.
    Expr(ExprId),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cfg {
    pub inst: InstId,
    /// Pins n1, n2, n3, n4, n7 (out), n8 (com).
    pub pins: [UnknownId; 6],
    pub par: Par,
    /// `Cout` (0 = none).
    pub cout: f64,
    /// `ic=0` given: the transconductance current is zero at operating points.
    pub ic0: bool,
    pub powerup: Powerup,
}

fn dec(key: String, i: InstId, msg: String) -> Decline {
    Decline::new(key, Some(i), msg)
}

/// Resolve one OTA instance.
pub fn resolve(i: InstId, inst: &Instance, run: &RunCx) -> Result<Cfg, Decline> {
    let t = &inst.terminals;
    let name = &inst.name;
    if t.len() != 8 {
        return Err(dec(
            format!("{PREFIX}:nodes"),
            i,
            format!("{name}: an A-device has 8 nodes"),
        ));
    }
    let com = t[7];
    // n5 and n6 are never used off com in the corpus; n6 measured as a second current pin
    // (probe s_pin6), n5 not characterized: refused.
    for (k, key) in [(4usize, "pin5"), (5, "pin6")] {
        if t[k] != com {
            return Err(dec(
                format!("{PREFIX}:{key}"),
                i,
                format!(
                    "{name}: OTA pin n{} not tied to com is not supported",
                    k + 1
                ),
            ));
        }
    }
    let mut num: Vec<(&str, f64)> = Vec::new();
    let mut flags = [false; 2];
    let mut powerup = Powerup::None;
    let mut tbl: Option<Vec<f64>> = None;
    for p in &inst.params {
        let k = p.key.as_str();
        if k == "type" || IGNORED.contains(&k) {
            continue;
        }
        // the current table (`tbl=(x y ...)`, `G=table(x y ...)` and a bare `table(...)`; the
        // three give the same currents, probes pb, s_tbl): F = s T(u)
        if matches!(k, "tbl" | "table") || (k == "g" && matches!(p.value, Value::List(_))) {
            let nums: Option<Vec<f64>> = match &p.value {
                Value::List(l) => l
                    .iter()
                    .map(|v| match v {
                        Value::Num(x) if x.is_finite() => Some(*x),
                        _ => None,
                    })
                    .collect(),
                _ => None,
            };
            let Some(nums) = nums else {
                return Err(dec(
                    format!("{PREFIX}:value:tbl"),
                    i,
                    format!("{name}: OTA current table (`{k}`) must be a list of finite numbers"),
                ));
            };
            if nums.len() % 2 != 0 || nums.len() < 4 {
                // LTspice fatal: "a table needs to be followed by pairs of numbers" / "by at
                // least two pairs of numbers" (probes p3d, p3e)
                return Err(dec(
                    format!("{PREFIX}:tbl-pairs"),
                    i,
                    format!("{name}: OTA current table needs at least two (x, y) pairs"),
                ));
            }
            if tbl.is_some() {
                return Err(dec(
                    format!("{PREFIX}:tbl-twice"),
                    i,
                    format!("{name}: more than one OTA current table is not characterized"),
                ));
            }
            tbl = Some(nums);
            continue;
        }
        if let Some(f) = FLAGS.iter().position(|x| *x == k) {
            flags[f] = true;
            continue;
        }
        if k == "powerup" {
            powerup = match &p.value {
                Value::Num(v) if v.is_finite() => Powerup::Const(*v > super::law::POWERUP_ON),
                Value::Expr(e) => Powerup::Expr(*e),
                _ => {
                    return Err(dec(
                        format!("{PREFIX}:value:powerup"),
                        i,
                        format!("{name}: Powerup must be a number or an expression"),
                    ));
                }
            };
            continue;
        }
        if !NUMERIC.contains(&k) {
            return Err(dec(
                format!("{PREFIX}:param:{k}"),
                i,
                format!("{name}: OTA parameter `{k}` is not supported"),
            ));
        }
        match &p.value {
            Value::Num(v) if v.is_finite() => num.push((k, *v)),
            // `vlow=-1e309 vhigh=1e309` (an overflow to infinity) works as 1e308: no clamp
            // (probe ltcards/ota_lim)
            Value::Num(v) if v.is_infinite() && matches!(k, "vlow" | "vhigh") => {
                num.push((k, v.signum() * 1e308));
            }
            _ => {
                return Err(dec(
                    format!("{PREFIX}:value:{k}"),
                    i,
                    format!("{name}: OTA parameter `{k}` must be a finite number"),
                ));
            }
        }
    }
    // last given wins; `isource` is an alias of `isrc` (probe s_limits)
    let get = |key: &str| {
        num.iter()
            .rev()
            .find(|(k, _)| *k == key || (key == "isrc" && *k == "isource"))
            .map(|(_, v)| *v)
    };
    let bad =
        |key: &str, why: &str| dec(format!("{PREFIX}:value:{key}"), i, format!("{name}: {why}"));
    let (linear, asym) = (flags[0], flags[1]);
    let g = get("g").unwrap_or(1.0);
    // limits (probe s_limits): Iout sets both sides; Isrc alone mirrors to Isink; Isink alone
    // leaves Isrc at 0; nothing given: Iout = 10u
    let (iout, isrc, isink) = (get("iout"), get("isrc"), get("isink"));
    let (src, snk) = if iout.is_none() && isrc.is_none() && isink.is_none() {
        (IOUT_DEFAULT, -IOUT_DEFAULT)
    } else {
        let src = isrc.or(iout).unwrap_or(0.0);
        let snk = isink
            .or(iout.map(|v| -v))
            .or(isrc.map(|v| -v))
            .unwrap_or(0.0);
        (src, snk)
    };
    if asym && !(src > 0.0) && !(snk < 0.0) {
        // LTspice: "Invalid asymmetrical OTA transfer function." (probe f_asym)
        return Err(dec(
            format!("{PREFIX}:asym"),
            i,
            format!("{name}: asym OTA with neither a source nor a sink current range"),
        ));
    }
    if asym && !linear && g < 0.0 {
        return Err(bad("g", "negative g with asym is not characterized"));
    }
    let law = if let Some(t) = tbl {
        if linear {
            // LTspice fatal: "Both Linear and TBL given for OTA" (probe p3b)
            return Err(dec(
                format!("{PREFIX}:tbl-linear"),
                i,
                format!("{name}: OTA with both `linear` and a current table"),
            ));
        }
        // g, Iout, Isrc, Isink and asym have no effect with a table (probes p2 rows 4-6, 14, p3a)
        Law::Table(t.into_boxed_slice())
    } else if linear {
        Law::Linear
    } else if asym {
        Law::Asym {
            src: if src > 0.0 { src } else { 0.0 },
            snk: if snk < 0.0 { -snk } else { 0.0 },
        }
    } else {
        Law::Sym {
            c: 0.5 * (src + snk),
            w: (0.5 * (src - snk)).abs(),
        }
    };
    let pos0 = |key: &str| -> Result<Option<f64>, Decline> {
        match get(key) {
            Some(v) if v < 0.0 => Err(bad(key, "negative value is not supported")),
            Some(v) if v > 0.0 => Ok(Some(v)),
            _ => Ok(None),
        }
    };
    let gout = match pos0("rout")? {
        Some(r) => 1.0 / r,
        None => run.gmin, // probe s_gmin
    };
    let gcl = pos0("rclamp")?.map_or(1.0, |r| 1.0 / r);
    let eps = pos0("epsilon")?.unwrap_or(0.0);
    let cout = pos0("cout")?.unwrap_or(0.0);
    let vhigh = get("vhigh").unwrap_or(VHIGH_DEFAULT);
    let vlow = get("vlow").unwrap_or(VLOW_DEFAULT);
    if vhigh < vlow {
        return Err(bad("vhigh", "Vhigh below Vlow is not supported"));
    }
    let same34 = t[2] == t[3];
    let recip = get("reciprocal").unwrap_or(0.0);
    let mult = if same34 {
        Mult::None
    } else if recip != 0.0 {
        Mult::Recip(recip)
    } else {
        Mult::Lin
    };
    let gmux = match get("rmux") {
        None => 0.0,
        Some(r) if r > 0.0 => {
            if same34 {
                0.0 // no mux without the select pins (probe s_mux)
            } else {
                1.0 / r
            }
        }
        Some(_) => return Err(bad("rmux", "Rmux must be positive")),
    };
    let ic0 = match get("ic") {
        None => false,
        Some(0.0) => {
            if run.uic {
                return Err(dec(
                    format!("{PREFIX}:ic-uic"),
                    i,
                    format!("{name}: OTA ic= with uic is not characterized"),
                ));
            }
            true
        }
        Some(_) => return Err(bad("ic", "only ic=0 is supported")),
    };
    let par = Par {
        law,
        g,
        refv: get("ref").unwrap_or(0.0),
        mult,
        gmux,
        ioffset: get("ioffset").unwrap_or(0.0),
        gout,
        vhigh,
        vlow,
        gcl,
        eps,
    };
    Ok(Cfg {
        inst: i,
        pins: [t[0], t[1], t[2], t[3], t[6], com],
        par,
        cout,
        ic0,
        powerup,
    })
}
