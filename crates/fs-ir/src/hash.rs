//! IR hashes. Added for `fastspice.plan()`.
//!
//! Both hashes are FNV-1a 64 over the canonical compact JSON of a normalized copy of the circuit,
//! so they are stable across platforms, thread counts and runs (serde_json prints floats with the
//! shortest round-trip representation; the IR has no maps).
//!
//! - [`hash_structure`]: the circuit with every number replaced by 0 and every name, title,
//!   source location, `.meas`/`.step`/`.param`/`.func`/`.options` section removed. What remains:
//!   unknown kinds; instance kinds, terminals, branches, controls, flags, model references,
//!   parameter keys and value *shapes* (number / string / expression id / list length), source
//!   presence (DC, AC) and wave kinds, Laplace input expression and polynomial lengths; model
//!   types and parameter keys; the expression DAG (ops, leaves, operand ids; constants zeroed);
//!   analysis kinds with their flags (`uic`, `startup`, sweep types); `.ic`/`.nodeset` unknowns;
//!   `.save` items. Numeric model selectors (`level=`, `version=`) are values, so they are in
//!   [`hash_values`] only.
//! - [`hash_values`]: the whole circuit except the title, file names and source locations. Two
//!   circuits with equal `hash_values` (and spec version and build) give the same results.

use crate::{Analysis, Circuit, ExprNode, IStr, Options, Param, SnpData, SnpDc, StepPoint, Value};

/// FNV-1a 64.
pub(crate) fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn hash_json(c: &Circuit) -> u64 {
    // the IR is plain data without maps or non-string keys: serialization cannot fail
    let s = serde_json::to_string(c).expect("IR serializes");
    fnv1a(s.as_bytes())
}

fn zero_value(v: &mut Value) {
    match v {
        Value::Num(x) => *x = 0.0,
        Value::List(l) => l.iter_mut().for_each(zero_value),
        // a table is structure: what a device plans depends on its contents
        Value::Str(_) | Value::Expr(_) | Value::Table(_) => {}
    }
}

fn zero_params(ps: &mut [Param]) {
    for p in ps {
        zero_value(&mut p.value);
    }
}

fn zero_analysis(a: &mut Analysis) {
    match a {
        Analysis::Tran {
            tstep,
            tstop,
            tstart,
            tmax,
            ..
        } => {
            *tstep = 0.0;
            *tstop = 0.0;
            *tstart = 0.0;
            *tmax = tmax.map(|_| 0.0);
        }
        Analysis::Op => {}
        Analysis::Ac {
            points,
            fstart,
            fstop,
            list,
            ..
        } => {
            *points = 0.0;
            *fstart = 0.0;
            *fstop = 0.0;
            list.clear();
        }
        Analysis::Noise {
            points,
            fstart,
            fstop,
            list,
            ..
        } => {
            *points = 0.0;
            *fstart = 0.0;
            *fstop = 0.0;
            list.clear();
        }
        Analysis::Dc { sweeps } => {
            for s in sweeps {
                s.start = 0.0;
                s.stop = 0.0;
                s.step = 0.0;
            }
        }
        Analysis::Tf { .. } => {}
        Analysis::Hb { tones, .. } => tones.iter_mut().for_each(|f| *f = 0.0),
    }
    if let Analysis::Noise { output, input, .. } | Analysis::Tf { output, input } = a {
        output.clear();
        input.clear();
    }
}

/// `hash_structure` (see the module docs for what it covers).
pub fn hash_structure(c: &Circuit) -> u64 {
    let mut s = c.clone();
    s.title.clear();
    s.files.clear();
    for u in &mut s.unknowns {
        u.name = IStr::default();
    }
    for i in &mut s.instances {
        i.name = IStr::default();
        i.loc = None;
        zero_params(&mut i.params);
        i.m = 0.0;
        i.temp = i.temp.map(|_| 0.0);
        if let Some(src) = &mut i.source {
            src.dc = src.dc.map(|_| 0.0);
            src.ac = src.ac.map(|_| (0.0, 0.0));
            if let Some(w) = &mut src.wave {
                w.args.clear();
                w.ncycles = None;
                w.pwl.clear();
                w.pwl_repeat = None;
                w.samples = None;
            }
        }
        if let Some(l) = &mut i.laplace {
            l.num.iter_mut().for_each(|x| *x = 0.0);
            l.den.iter_mut().for_each(|x| *x = 0.0);
            if let Some(h) = &mut l.h {
                h.consts_mut(&mut |x| *x = 0.0);
            }
        }
    }
    for m in &mut s.models {
        m.name.clear();
        m.loc = None;
        zero_params(&mut m.params);
    }
    for n in &mut s.exprs.nodes {
        if let ExprNode::Const(x) = n {
            *x = 0.0;
        }
    }
    s.analyses.iter_mut().for_each(zero_analysis);
    s.options = Options::default();
    s.ic.iter_mut().for_each(|(_, v)| *v = 0.0);
    s.ic_implied.iter_mut().for_each(|(_, v)| *v = 0.0);
    s.nodeset.iter_mut().for_each(|(_, v)| *v = 0.0);
    for n in &mut s.nets {
        n.source.clear();
        n.loc = None;
        for p in &mut n.ports {
            p.name.clear();
            p.z0 = 0.0;
        }
    }
    for n in &mut s.net_saves {
        n.truncate(n.find('(').unwrap_or(n.len())); // the source's name
    }
    for b in &mut s.snps {
        b.name.clear();
        b.file.clear();
        b.data = std::sync::Arc::new(SnpData {
            z0: vec![0.0; b.data.z0.len()],
            ..SnpData::default()
        });
        if let SnpDc::Values(v) = &mut b.dc {
            v.iter_mut().for_each(|x| *x = 0.0);
        }
    }
    s.temp = 0.0;
    s.meas.clear();
    s.hb_start = None;
    s.tran_start = None;
    s.savebias.clear();
    s.waves.clear();
    s.step = StepPoint::default();
    s.params.clear();
    s.funcs.clear();
    hash_json(&s)
}

/// `hash_values`: everything but the title, file names and source locations.
pub fn hash_values(c: &Circuit) -> u64 {
    let mut s = c.clone();
    s.title.clear();
    s.files.clear();
    for i in &mut s.instances {
        i.loc = None;
    }
    for m in &mut s.models {
        m.loc = None;
    }
    for m in &mut s.meas {
        m.loc = None;
    }
    for n in &mut s.nets {
        n.loc = None;
    }
    for b in &mut s.snps {
        b.file.clear();
    }
    hash_json(&s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InstFlags, InstKind, Instance, Unknown, UnknownKind};

    fn rc(r: f64, node: &str) -> Circuit {
        let mut c = Circuit {
            title: "* t".into(),
            temp: 27.0,
            ..Circuit::default()
        };
        for (n, k) in [("0", UnknownKind::Ground), (node, UnknownKind::Node)] {
            c.unknowns.push(Unknown {
                name: n.into(),
                kind: k,
            });
        }
        c.instances.push(Instance {
            name: "r1".into(),
            kind: InstKind::Resistor,
            terminals: vec![1, 0],
            branch: None,
            model: None,
            params: vec![Param {
                key: "value".into(),
                value: Value::Num(r),
            }],
            controls: vec![],
            source: None,
            laplace: None,
            m: 1.0,
            temp: None,
            flags: InstFlags::default(),
            loc: None,
        });
        c.analyses.push(Analysis::Op);
        c
    }

    #[test]
    fn fnv_reference_values() {
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn structure_ignores_values_and_names() {
        let a = rc(1e3, "out");
        let b = rc(2.2e3, "x");
        assert_eq!(hash_structure(&a), hash_structure(&b));
        assert_ne!(hash_values(&a), hash_values(&b));
        let mut c = rc(1e3, "out");
        c.instances[0].kind = InstKind::Capacitor;
        assert_ne!(hash_structure(&a), hash_structure(&c));
        let mut d = rc(1e3, "out");
        d.title = "* other".into();
        assert_eq!(hash_values(&a), hash_values(&d));
        assert_eq!(hash_structure(&a), hash_structure(&a.clone()));
    }

    /// An empty `ic_implied` is not serialized, so circuits without it keep their hashes;
    /// its values count for `hash_values` only, like `.ic`.
    #[test]
    fn ic_implied_hashes() {
        let a = rc(1e3, "out");
        assert!(!serde_json::to_string(&a).unwrap().contains("ic_implied"));
        let mut b = rc(1e3, "out");
        b.ic_implied.push((1, 1.0));
        let mut c = rc(1e3, "out");
        c.ic_implied.push((1, 2.0));
        assert_ne!(hash_values(&a), hash_values(&b));
        assert_ne!(hash_values(&b), hash_values(&c));
        assert_ne!(hash_structure(&a), hash_structure(&b));
        assert_eq!(hash_structure(&b), hash_structure(&c));
    }

    /// No `nets` in the JSON of other circuits; the reference impedance is a value.
    #[test]
    fn nets_hashes() {
        let a = rc(1e3, "out");
        assert!(!serde_json::to_string(&a).unwrap().contains("nets"));
        let with = |z0: f64| {
            let mut c = rc(1e3, "out");
            c.nets.push(crate::NetSpec {
                source: "v1".into(),
                ports: vec![crate::NetPort {
                    name: "v1".into(),
                    kind: crate::NetPortKind::Nodes,
                    plus: 1,
                    minus: 0,
                    elem: None,
                    rser: None,
                    z0,
                }],
                noise: false,
                stab: false,
                hb: false,
                loc: None,
            });
            c
        };
        let (b, c) = (with(50.0), with(75.0));
        assert_ne!(hash_structure(&a), hash_structure(&b));
        assert_eq!(hash_structure(&b), hash_structure(&c));
        assert_ne!(hash_values(&b), hash_values(&c));
    }
}
