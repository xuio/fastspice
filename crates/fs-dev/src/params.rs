//! Parameter lookup by canonical keyword.

use fs_ir::{Circuit, InstId, Instance, Param, Value};

use crate::api::Decline;

/// Last given numeric value of `key` (later definitions win, as on a SPICE card).
pub fn num(params: &[Param], key: &str) -> Option<f64> {
    params
        .iter()
        .rev()
        .find(|p| p.key == key)
        .and_then(|p| match &p.value {
            Value::Num(v) => Some(*v),
            _ => None,
        })
}

pub fn get<'a>(params: &'a [Param], key: &str) -> Option<&'a Value> {
    params.iter().rev().find(|p| p.key == key).map(|p| &p.value)
}

/// Keys in `params` not in `known` (for declines).
pub fn unknown_keys<'a>(params: &'a [Param], known: &[&str]) -> Vec<&'a str> {
    params
        .iter()
        .map(|p| p.key.as_str())
        .filter(|k| !known.contains(k))
        .collect()
}

/// Decline the first parameter of `inst` not in `known` as `<prefix>:<key>`.
pub fn check_known(
    inst: &Instance,
    i: InstId,
    known: &[&str],
    prefix: &str,
) -> Result<(), Decline> {
    if let Some(k) = unknown_keys(&inst.params, known).first() {
        return Err(Decline::new(
            format!("{prefix}:{k}"),
            Some(i),
            format!("unsupported parameter `{k}` on {}", inst.name),
        ));
    }
    Ok(())
}

/// A numeric parameter that, when given, must be a number (expressions → decline).
pub fn opt_num(
    inst: &Instance,
    i: InstId,
    key: &str,
    prefix: &str,
) -> Result<Option<f64>, Decline> {
    match get(&inst.params, key) {
        None => Ok(None),
        Some(Value::Num(v)) => Ok(Some(*v)),
        Some(_) => Err(Decline::new(
            format!("{prefix}:{key}:nonnumeric"),
            Some(i),
            format!("parameter `{key}` of {} is not a number", inst.name),
        )),
    }
}

/// `tc=a,b` or `tc1`/`tc2`.
pub fn tc(inst: &Instance) -> (f64, f64) {
    let (mut tc1, mut tc2) = (
        num(&inst.params, "tc1").unwrap_or(0.0),
        num(&inst.params, "tc2").unwrap_or(0.0),
    );
    match get(&inst.params, "tc") {
        Some(Value::List(l)) => {
            if let Some(Value::Num(v)) = l.first() {
                tc1 = *v;
            }
            if let Some(Value::Num(v)) = l.get(1) {
                tc2 = *v;
            }
        }
        Some(Value::Num(v)) => tc1 = *v,
        _ => {}
    }
    (tc1, tc2)
}

/// Temperature factor `1 + tc1*dT + tc2*dT^2` (dT = T - tnom), the resistor's rule.
pub fn tc_factor(inst: &Instance, temp: f64, tnom: f64) -> f64 {
    let (tc1, tc2) = tc(inst);
    let dt = inst.temp.unwrap_or(temp) - tnom;
    1.0 + tc1 * dt + tc2 * dt * dt
}

/// Model parameters of `inst` (empty if it has no model).
pub fn model_params<'a>(ir: &'a Circuit, inst: &Instance) -> &'a [Param] {
    match inst.model {
        Some(m) => &ir.models[m as usize].params,
        None => &[],
    }
}

/// The branch unknown of the instance controlling `inst` (F, H, W).
pub fn control_branch(
    ir: &Circuit,
    inst: &Instance,
    i: InstId,
    prefix: &str,
) -> Result<u32, Decline> {
    inst.controls
        .first()
        .and_then(|&c| ir.instances.get(c as usize))
        .and_then(|c| c.branch)
        .ok_or_else(|| {
            Decline::new(
                format!("{prefix}:control"),
                Some(i),
                format!(
                    "{}: controlling element without a branch current",
                    inst.name
                ),
            )
        })
}
