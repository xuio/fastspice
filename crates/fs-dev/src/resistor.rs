//! Linear resistor: the template device kind for the contract in [`crate::api`].
//!
//! Spec: `R(T) = R * P(tc; dT) * E(tce; dT) * P(mtc; dT) * E(mtce; dT)` (left to right),
//! `dT = T - tnom` (`tnom` the instance's model TNOM, else the run's), conductance
//! `g = m / R(T)`, stamped CONST: (a,a) +g, (a,b) -g, (b,a) -g, (b,b) +g in that order.
//! - `P(c; dT) = 1 + c1*dT + c2*dT*dT + c3*dT*dT*dT + ...` (summed left to right; the instance
//!   `tc` list has any length, `tc1`/`tc2` are its first two, `mtc1`/`mtc2` the model's TC1/TC2);
//! - `E(e; dT) = pow(1.01, e*dT)` (PSpice TCE; 1 without it);
//! - LTspice 17.2.4 probes tests/decks/front/fe2/elem/rm_* (model TNOM applies to the instance
//!   coefficients too, model and instance factors multiply, every `tc` list entry is a power
//!   term: rm_tc_list4, rm_tc3, rm_tc4, rm_tc5) and front/fe/mn_r_*.

use fs_ir::{Circuit, InstId, InstKind, Instance, Value};

use crate::api::{Class, Decline, DeviceKind, Group, PlanCx};
use crate::params;

pub struct Resistor;

/// `1 + c1*dT + c2*dT*dT + ...`, summed left to right, each term a left-to-right product
/// (`c2*dT*dT = (c2*dT)*dT`, the two-term form of before).
fn poly(c: &[f64], dt: f64) -> f64 {
    let mut s = 1.0;
    for (k, &ck) in c.iter().enumerate() {
        let mut t = ck;
        for _ in 0..=k {
            t *= dt;
        }
        s += t;
    }
    s
}

/// PSpice's exponential coefficient: `1.01^(tce*dT)`, 1 without it.
fn texp(tce: Option<f64>, dt: f64) -> f64 {
    match tce {
        Some(e) => fs_libm::pow(1.01, e * dt),
        None => 1.0,
    }
}

/// `(R, R(T))` of resistor `inst` (module spec; `tnom` the run's, overridden by the model's).
fn resistance(
    inst: &Instance,
    i: InstId,
    tnom: f64,
    circuit_temp: f64,
) -> Result<(f64, f64), Decline> {
    let r = params::num(&inst.params, "r")
        .or_else(|| params::num(&inst.params, "value"))
        .ok_or_else(|| {
            Decline::new(
                "lt:elem:R:novalue",
                Some(i),
                "resistor without a numeric value",
            )
        })?;
    let mut tc = vec![
        params::num(&inst.params, "tc1").unwrap_or(0.0),
        params::num(&inst.params, "tc2").unwrap_or(0.0),
    ];
    match params::get(&inst.params, "tc") {
        Some(Value::List(l)) => {
            for (k, v) in l.iter().enumerate() {
                let Value::Num(v) = v else {
                    return Err(Decline::new(
                        "lt:elem:R:tc",
                        Some(i),
                        "non-numeric tc entry",
                    ));
                };
                if k < tc.len() {
                    tc[k] = *v;
                } else {
                    tc.push(*v);
                }
            }
        }
        Some(Value::Num(v)) => tc[0] = *v,
        _ => {}
    }
    let mtc = [
        params::num(&inst.params, "mtc1").unwrap_or(0.0),
        params::num(&inst.params, "mtc2").unwrap_or(0.0),
    ];
    let tnom = params::num(&inst.params, "tnom").unwrap_or(tnom);
    let dt = inst.temp.unwrap_or(circuit_temp) - tnom;
    let rt = r
        * poly(&tc, dt)
        * texp(params::num(&inst.params, "tce"), dt)
        * poly(&mtc, dt)
        * texp(params::num(&inst.params, "mtce"), dt);
    Ok((r, rt))
}

/// LTspice 17.2.4's log lines for resistors whose tempco(s) changed the sign of the resistance
/// (LTspice keeps the signed value, fs too): `WARNING: Resistance changed sign due to its
/// tempco(s).  Resistor:<name>[ Model:<model>]`, also for R(T) = 0 and for negative -> positive.
/// Order (probes tests/decks/core/r_tcsign*.net): grouped by model (the resistors without a
/// model form one group), groups in the order of their first resistor, resistors in netlist
/// order (LTspice's netlist order, `Circuit::out_order`). `<name>`: the leaf in lower case, after its subcircuit path without the `X`s, the
/// first segment capitalized and the others in lower case (`U1:rq`, `Outer:inner:rq`).
/// Resistors the planner declines (no value, non-finite) give no line.
pub fn tempco_sign_warnings(c: &Circuit, tnom: f64, temp: f64) -> Vec<String> {
    let mut groups: Vec<(Option<&str>, Vec<String>)> = Vec::new();
    let order: Vec<InstId> = if c.out_order.is_empty() {
        (0..c.instances.len() as InstId).collect()
    } else {
        c.out_order.clone()
    };
    for i in order {
        let inst = &c.instances[i as usize];
        if inst.kind != InstKind::Resistor {
            continue;
        }
        let Ok((r, rt)) = resistance(inst, i, tnom, temp) else {
            continue;
        };
        if !(rt.is_finite() && r.is_finite()) || (rt != 0.0 && (rt < 0.0) == (r < 0.0)) {
            continue;
        }
        let model = match params::get(&inst.params, "#model") {
            Some(Value::Str(m)) => Some(m.as_str()),
            _ => None,
        };
        let line = match model {
            Some(m) => format!(
                "WARNING: Resistance changed sign due to its tempco(s).  Resistor:{} Model:{}",
                lt_warn_name(&inst.name),
                lt_warn_model(m)
            ),
            None => format!(
                "WARNING: Resistance changed sign due to its tempco(s).  Resistor:{}",
                lt_warn_name(&inst.name)
            ),
        };
        match groups.iter_mut().find(|g| g.0 == model) {
            Some(g) => g.1.push(line),
            None => groups.push((model, vec![line])),
        }
    }
    groups.into_iter().flat_map(|g| g.1).collect()
}

/// LTspice's model name in the tempco warning: a subcircuit-local model's path without the
/// `X`s, all in lower case, joined by `:` (`xu1.res1` -> `u1:res1`; LTspice 17.2.4 log of a
/// testdata deck); a global model keeps its (lower-case) name.
pub(crate) fn lt_warn_model(model: &str) -> String {
    let parts: Vec<&str> = model.split('.').collect();
    let last = parts.len() - 1;
    parts
        .iter()
        .enumerate()
        .map(|(k, p)| {
            let p = p.to_lowercase();
            match p.strip_prefix('x') {
                Some(s) if k < last => s.to_string(),
                _ => p,
            }
        })
        .collect::<Vec<_>>()
        .join(":")
}

/// LTspice's instance name in the tempco warning (see [`tempco_sign_warnings`]).
fn lt_warn_name(name: &str) -> String {
    let parts: Vec<&str> = name.split('.').collect();
    let last = parts.len() - 1;
    let mut out = Vec::with_capacity(parts.len());
    for (k, p) in parts.iter().enumerate() {
        let mut p = if k < last {
            p.strip_prefix(['x', 'X']).unwrap_or(p).to_lowercase()
        } else {
            p.to_lowercase()
        };
        if k == 0 && k < last {
            let mut ch = p.chars();
            p = ch
                .next()
                .map(|f| f.to_uppercase().chain(ch).collect())
                .unwrap_or_default();
        }
        out.push(p);
    }
    out.join(":")
}

struct ResistorGroup {
    /// Per instance: g and its four cells (SoA).
    g: Vec<f64>,
    cells: [Vec<u32>; 4],
    /// Per instance: id and terminals (output currents).
    inst: Vec<InstId>,
    ab: Vec<[u32; 2]>,
    /// Noise: per noisy instance (instance, a, b, 4kT*g at its temperature).
    noise: Vec<(InstId, u32, u32, f64)>,
}

impl DeviceKind for Resistor {
    fn key(&self) -> &'static str {
        "lt:elem:R"
    }

    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Resistor
    }

    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut g = Vec::with_capacity(insts.len());
        let mut cells: [Vec<u32>; 4] = Default::default();
        let mut ab = Vec::with_capacity(insts.len());
        let mut noise = Vec::new();
        let tnom = cx.run().tnom;
        let circuit_temp = cx.run().temp;
        for &i in insts {
            let inst = &cx.circuit().instances[i as usize];
            let unknown = params::unknown_keys(
                &inst.params,
                &[
                    "value",
                    "r",
                    "tc",
                    "tc1",
                    "tc2",
                    "tce",
                    "mtc1",
                    "mtc2",
                    "mtce",
                    "tnom",
                    "temp",
                    "noiseless",
                    "#model",
                ],
            );
            if let Some(k) = unknown.first() {
                return Err(Decline::new(
                    format!("lt:elem:R:{k}"),
                    Some(i),
                    "unsupported resistor parameter",
                ));
            }
            let (_, rt) = resistance(inst, i, tnom, circuit_temp)?;
            if rt == 0.0 || !rt.is_finite() {
                return Err(Decline::new(
                    "lt:elem:R:zero",
                    Some(i),
                    "zero or non-finite resistance",
                ));
            }
            let (a, b, m) = (inst.terminals[0], inst.terminals[1], inst.m);
            g.push(m / rt);
            // thermal noise 4kT*g at the instance temperature (`temp=`, model T_ABS), unless
            // `noiseless` (LTspice probes tests/decks/noise/nz_r*, nz_tabs, nz_rm)
            if params::get(&inst.params, "noiseless").is_none() {
                let t = inst.temp.unwrap_or(circuit_temp);
                noise.push((i, a, b, crate::api::noise::thermal(t, m / rt)));
            }
            ab.push([a, b]);
            cells[0].push(cx.matrix(i, a, a, Class::Const));
            cells[1].push(cx.matrix(i, a, b, Class::Const));
            cells[2].push(cx.matrix(i, b, a, Class::Const));
            cells[3].push(cx.matrix(i, b, b, Class::Const));
        }
        Ok(Some(Box::new(ResistorGroup {
            g,
            cells,
            inst: insts.to_vec(),
            ab,
            noise,
        })))
    }
}

impl Group for ResistorGroup {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::Nothing
    }
    /// Small signal: the DC load at the OP is the small-signal model.
    fn ac_support(&self) -> crate::api::AcSupport {
        crate::api::AcSupport::Static
    }
    fn noise_support(&self) -> bool {
        true
    }
    fn noise_names(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for &(i, ..) in &self.noise {
            sink(i, "");
        }
    }
    fn ac_noise(
        &mut self,
        _cx: &crate::api::AcCx,
        _x: &[f64],
        _st: &crate::api::States,
        sink: &mut dyn FnMut(u32, u32, u32, crate::api::noise::Psd),
    ) {
        for (k, &(_, a, b, psd)) in self.noise.iter().enumerate() {
            sink(k as u32, a, b, crate::api::noise::Psd::White(psd));
        }
    }
    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for &i in &self.inst {
            sink(i, "I");
        }
    }

    /// `I(R) = (v(a) - v(b)) * g`, from the first terminal to the second.
    fn currents(&self, x: &[f64], _st: &crate::api::States, out: &mut [f64]) {
        for ((o, &[a, b]), &g) in out.iter_mut().zip(&self.ab).zip(&self.g) {
            *o = (x[a as usize] - x[b as usize]) * g;
        }
    }

    fn consistency(
        &mut self,
        _cx: &crate::api::IterCx,
        _x: &[f64],
        _st: &mut crate::api::States,
    ) -> Option<bool> {
        Some(true)
    }
    fn eval_const(&self, out: &mut [f64]) {
        for (k, &g) in self.g.iter().enumerate() {
            out[self.cells[0][k] as usize] = g;
            out[self.cells[1][k] as usize] = -g;
            out[self.cells[2][k] as usize] = -g;
            out[self.cells[3][k] as usize] = g;
        }
    }
}
