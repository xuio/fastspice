//! Model-parameter WARNING lines for the parameter limits of LTspice 17.2.4
//! LTspice limits some model parameters with a message in its log (survey:
//! probes on an Apple M4 Mac).
//! Each line says what fastspice did with the value
//! (accuracy over LTspice parity): diode N and EG below 0.1 are kept as given (LTspice limits
//! them to 0.1); diode FC above 0.95 is limited to 0.95, BJT FC to 0.9999, JFET FC to 0.95 (as
//! LTspice); a negative BJT VAF/VAR is ignored (as LTspice, silently there); BJT MJE/MJC/MJS
//! above 1 are used as given (as LTspice; near 1 the charge law takes its well-conditioned form).
//! One line per (model, rule), models in the order of their first instance in LTspice's
//! netlist order (`Circuit::out_order`); the lines follow the floating-node and tempco
//! warnings in the log, as LTspice prints its model messages after its node warnings.

use fs_ir::{Circuit, InstId, InstKind};

use crate::diode::SMALL_N;
use crate::params;

/// A diode of the model `m` is not at the model's TNOM (one with `.heat` never stays there).
fn off_tnom(c: &Circuit, m: u32, tnom: f64, temp: f64) -> bool {
    let tnom = params::num(&c.models[m as usize].params, "tnom").unwrap_or(tnom);
    (c.instances.iter().enumerate()).any(|(i, d)| {
        d.model == Some(m)
            && (d.temp.unwrap_or(temp) != tnom
                || c.heats.iter().any(|h| h.insts.contains(&(i as InstId))))
    })
}

/// The WARNING lines for `c` at `temp` (empty for the usual decks).
pub fn model_param_warnings(c: &Circuit, tnom: f64, temp: f64) -> Vec<String> {
    let order: Vec<InstId> = if c.out_order.is_empty() {
        (0..c.instances.len() as InstId).collect()
    } else {
        c.out_order.clone()
    };
    let mut seen: Vec<u32> = Vec::new();
    let mut out = Vec::new();
    for i in order {
        let inst = &c.instances[i as usize];
        let Some(m) = inst.model else { continue };
        if !matches!(inst.kind, InstKind::Diode | InstKind::Bjt | InstKind::Jfet)
            || seen.contains(&m)
        {
            continue;
        }
        seen.push(m);
        let model = &c.models[m as usize];
        let mp = &model.params;
        let g = |keys: &[&str]| {
            keys.iter()
                .find_map(|k| params::num(mp, k))
                .filter(|v| v.is_finite())
        };
        let name = crate::resistor::lt_warn_model(&model.name);
        match inst.kind {
            InstKind::Diode => {
                if let Some(n) = g(&["n"]).filter(|&n| n > 0.0) {
                    let line = format!(
                        "WARNING: Diode model {name}: emission coefficient N={}",
                        fmt(n)
                    );
                    let given =
                        "is below 0.1; LTspice limits it to 0.1, fastspice uses it as given.";
                    let is = "IS changes with the temperature as with N=1.";
                    match (n < 0.1, n <= SMALL_N && off_tnom(c, m, tnom, temp)) {
                        (true, false) => out.push(format!("{line} {given}")),
                        (true, true) => out.push(format!("{line} {given} {is}")),
                        (false, true) => out.push(format!("{line}: {is}")),
                        _ => {}
                    }
                }
                if let Some(eg) = g(&["eg"]).filter(|&e| e < 0.1) {
                    out.push(format!(
                        "WARNING: Diode model {name}: activation energy EG={} is below 0.1; \
                         LTspice limits it to 0.1, fastspice uses it as given.",
                        fmt(eg)
                    ));
                }
                if let Some(fc) = g(&["fc"]).filter(|&f| f > 0.95) {
                    out.push(format!(
                        "WARNING: Diode model {name}: coefficient FC={} limited to 0.95 \
                         (as LTspice).",
                        fmt(fc)
                    ));
                }
            }
            InstKind::Jfet => {
                if let Some(fc) = g(&["fc"]).filter(|&f| f >= 0.95) {
                    out.push(format!(
                        "WARNING: JFET model {name}: depletion cap. coefficient FC={} \
                         limited to 0.95 (as LTspice).",
                        fmt(fc)
                    ));
                }
            }
            InstKind::Bjt => {
                if let Some(fc) = g(&["fc"]).filter(|&f| f > 0.9999) {
                    out.push(format!(
                        "WARNING: BJT model {name}: coefficient FC={} limited to 0.9999 \
                         (as LTspice).",
                        fmt(fc)
                    ));
                }
                for (key, keys) in [
                    ("MJE", ["mje", "me"]),
                    ("MJC", ["mjc", "mc"]),
                    ("MJS", ["mjs", "ms"]),
                ] {
                    if let Some(v) = g(&keys).filter(|&v| v > 1.0) {
                        out.push(format!(
                            "WARNING: BJT model {name}: grading coefficient {key}={} is above 1; \
                             used as given (as LTspice).",
                            fmt(v)
                        ));
                    }
                }
                for (key, keys) in [("VAF", ["vaf", "va"]), ("VAR", ["var", "vb"])] {
                    if let Some(v) = g(&keys).filter(|&v| v < 0.0) {
                        out.push(format!(
                            "WARNING: BJT model {name}: Early voltage {key}={} is negative; \
                             ignored (no Early effect, as LTspice).",
                            fmt(v)
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// `m=` and `temp=` are read on every element, but some kinds have no such parameter. LTspice
/// 17.2.4 runs those with m = 1 and says `Unknown parameter "m"`; here the value is the same and
/// the line names the element. A value that changes nothing (m = 1, the temperature of the
/// circuit) has no line. The kinds that decline an m= are not in the first list.
pub fn ignored_param_warnings(c: &Circuit, temp: f64) -> Vec<String> {
    use InstKind as K;
    let mut out = Vec::new();
    for inst in c.instances.iter().filter(|i| !i.flags.synthetic) {
        if inst.m != 1.0 && matches!(inst.kind, K::LtSwitch | K::Mutual | K::LtADevice) {
            out.push(format!(
                "WARNING: {}: m={} is ignored (as LTspice): this element has no parameter m.",
                inst.name,
                fmt(inst.m)
            ));
        }
        let no_temp = match inst.kind {
            K::Vsource | K::Isource | K::Vcvs | K::Vccs | K::Cccs | K::Ccvs => true,
            K::BehavioralV | K::BehavioralI | K::BehavioralR | K::Laplace => true,
            K::LtSwitch | K::LtCSwitch | K::PSwitch | K::PCSwitch => true,
            K::Mutual | K::TLine | K::Ltra | K::LtADevice | K::LtMachine | K::Ibis => true,
            K::SxLogic | K::SxDigital => true,
            K::Resistor | K::Capacitor | K::CapRser | K::Inductor => false,
            K::ChargeCap | K::FluxInductor => false,
            K::Diode | K::IdealDiode | K::Vdmos | K::Bjt | K::Jfet | K::Igbt => false,
            K::Mos1 | K::Mos2 | K::Mos3 | K::Bsim3 | K::Bsim4 => false,
            K::Va | K::LossyLine | K::SParam => false,
        };
        if let Some(t) = inst.temp.filter(|t| no_temp && *t != temp) {
            out.push(format!(
                "WARNING: {}: temp={} is ignored: this element has no temperature of its own.",
                inst.name,
                fmt(t)
            ));
        }
    }
    out
}

/// A parameter value as LTspice prints it in its model messages (`%g`-like, shortest form).
fn fmt(v: f64) -> String {
    format!("{v}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs_ir::{Instance, Model, Param, Value};

    fn circuit(kind: InstKind, ty: &str, params: &[(&str, f64)]) -> Circuit {
        let model = Model {
            name: "dm".into(),
            type_name: ty.into(),
            params: params
                .iter()
                .map(|(k, v)| Param {
                    key: (*k).into(),
                    value: Value::Num(*v),
                })
                .collect(),
            loc: None,
        };
        let inst = Instance {
            name: "d1".into(),
            kind,
            terminals: vec![],
            branch: None,
            model: Some(0),
            params: vec![],
            controls: vec![],
            source: None,
            laplace: None,
            m: 1.0,
            temp: None,
            flags: Default::default(),
            loc: None,
        };
        Circuit {
            instances: vec![inst.clone(), inst],
            models: vec![model],
            ..Default::default()
        }
    }

    #[test]
    fn diode_limits_warn_once_per_model() {
        let c = circuit(
            InstKind::Diode,
            "d",
            &[("n", 0.01), ("eg", 0.0), ("fc", 1.0)],
        );
        let w = model_param_warnings(&c, 27.0, 27.0);
        assert_eq!(w.len(), 3, "{w:?}");
        assert!(w[0].contains("Diode model dm: emission coefficient N=0.01 is below 0.1"));
        assert!(w[1].contains("EG=0 is below 0.1"));
        assert!(w[2].contains("Diode model dm: coefficient FC=1 limited to 0.95 (as LTspice)."));
    }

    /// Off TNOM a small N says what IS does, in the one line of its model.
    #[test]
    fn a_small_n_off_tnom_has_one_line() {
        let at = |n: f64, temp: f64| {
            model_param_warnings(&circuit(InstKind::Diode, "d", &[("n", n)]), 27.0, temp)
        };
        let w = at(0.01, 40.0);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].ends_with("uses it as given. IS changes with the temperature as with N=1."));
        assert_eq!(
            at(0.1, 40.0),
            [
                "WARNING: Diode model dm: emission coefficient N=0.1: IS changes with the temperature as with N=1."
            ]
        );
        assert!(at(0.1, 27.0).is_empty() && at(0.11, 40.0).is_empty());
    }

    #[test]
    fn values_inside_the_limits_give_no_line() {
        let c = circuit(
            InstKind::Diode,
            "d",
            &[("n", 0.1), ("eg", 0.1), ("fc", 0.95)],
        );
        assert!(model_param_warnings(&c, 27.0, 27.0).is_empty());
        let c = circuit(
            InstKind::Bjt,
            "npn",
            &[
                ("fc", 0.9999),
                ("mjc", 0.999),
                ("mje", 0.5),
                ("vaf", 10.0),
                ("var", 0.0),
            ],
        );
        assert!(model_param_warnings(&c, 27.0, 27.0).is_empty());
        // N <= 0 is declined by the diode model itself (no WARNING on top of the error)
        let c = circuit(InstKind::Diode, "d", &[("n", 0.0)]);
        assert!(model_param_warnings(&c, 27.0, 27.0).is_empty());
    }

    #[test]
    fn bjt_and_jfet_lines() {
        let c = circuit(
            InstKind::Bjt,
            "npn",
            &[("fc", 1.0), ("mjc", 2.0), ("vaf", -10.0), ("vb", -5.0)],
        );
        let w = model_param_warnings(&c, 27.0, 27.0);
        assert_eq!(w.len(), 4, "{w:?}");
        assert!(w[0].contains("BJT model dm: coefficient FC=1 limited to 0.9999"));
        assert!(w[1].contains("MJC=2 is above 1; used as given (as LTspice)."));
        assert!(w[2].contains("VAF=-10 is negative; ignored (no Early effect, as LTspice)."));
        assert!(w[3].contains("VAR=-5 is negative"));
        let c = circuit(InstKind::Bjt, "npn", &[("mje", 1.0), ("mjs", 1.001)]);
        let w = model_param_warnings(&c, 27.0, 27.0);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("MJS=1.001 is above 1; used as given (as LTspice)."));
        let c = circuit(InstKind::Jfet, "njf", &[("fc", 0.95)]);
        let w = model_param_warnings(&c, 27.0, 27.0);
        assert_eq!(w, vec!["WARNING: JFET model dm: depletion cap. coefficient FC=0.95 limited to 0.95 (as LTspice).".to_string()]);
    }
}
