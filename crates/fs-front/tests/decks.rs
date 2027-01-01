//! Elaboration tests on public decks in `tests/decks/front/`. Decks whose behaviour was probed in
//! LTspice 17.2.4 (logs quoted in the comments) check the front end against those results.

use fs_front::{Deck, FrontOptions, Severity, load};
use fs_ir::{
    Analysis, Circuit, ExprNode, InstKind, Instance, Leaf, Method, Op, SaveItem, UnknownKind,
    Value, WaveKind,
};

/// LTspice output for a front probe deck: the log's `.step` lines (values per point), and the
/// stepped `.op` raw (`tests/fixtures/ltspice/front/<name>.json`: step axis and `v(s)`) if any.
type LtSteps = (Vec<Vec<f64>>, Option<serde_json::Value>);

fn lt_steps(name: &str) -> Option<LtSteps> {
    let fix = fs_spec::manifest_dir!().join("../../tests/fixtures/ltspice/front");
    let b = fs_spec::read_test_bytes(fix.join(format!("{name}.log")))?;
    let text = if b.get(1) == Some(&0) {
        let u: Vec<u16> = b
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u)
    } else {
        String::from_utf8_lossy(&b).into_owned()
    };
    let lines = text
        .lines()
        .filter(|l| l.starts_with(".step "))
        .map(|l| {
            l.split_whitespace()
                .skip(1)
                .map(|kv| kv.split_once('=').unwrap().1.parse().unwrap())
                .collect()
        })
        .collect();
    let raw = std::fs::read_to_string(fix.join(format!("{name}.json")))
        .ok()
        .map(|s| serde_json::from_str(&s).unwrap());
    Some((lines, raw))
}

#[test]
fn step_oct_dec_bits_match_ltspice() {
    // LTspice's oct/dec points are a running product x(k+1) = x(k) * exp(ln(base)/points),
    // bit-exact on the stepped .op raws' step axis (step_oct_a..i, l); the circuit sees the
    // value as 15-digit text read back (`v(s)` column); lists and the first card run sorted
    let mut raws = 0;
    for n in "abcdefghijklmnopqr".chars() {
        let name = format!("step_oct_{n}");
        let Some((lines, raw)) = lt_steps(&name) else {
            continue;
        };
        let d = deck(&format!("{name}.net"));
        assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
        // values per point, first card first (StepPoint lists them outermost first)
        let ours: Vec<Vec<f64>> = d
            .circuits
            .iter()
            .map(|c| c.step.values.iter().rev().map(|(_, v)| *v).collect())
            .collect();
        if let Some(raw) = raw {
            raws += 1;
            let rows = raw["rows"].as_array().unwrap();
            assert_eq!(rows.len(), ours.len(), "{name}");
            for (k, (r, c)) in rows.iter().zip(&d.circuits).enumerate() {
                let axis = r[0].as_f64().unwrap();
                let seen = r[1].as_f64().unwrap();
                let o = ours[k][0];
                assert_eq!(
                    o.to_bits(),
                    axis.to_bits(),
                    "{name} point {k}: {o} vs {axis}"
                );
                let v1 = inst(c, "v1").source.as_ref().unwrap().dc.unwrap();
                assert_eq!(
                    v1.to_bits(),
                    seen.to_bits(),
                    "{name} {k}: V1 {v1} vs {seen}"
                );
            }
        }
        // run order and 15-digit values as in LTspice's log (decks with a .meas)
        if !lines.is_empty() {
            assert_eq!(lines.len(), ours.len(), "{name}");
            for (k, (l, o)) in lines.iter().zip(&ours).enumerate() {
                assert_eq!(l.len(), o.len(), "{name}");
                for (a, b) in l.iter().zip(o) {
                    let ok = (a - b).abs() <= 1e-14 * b.abs();
                    assert!(ok, "{name} point {k}: {l:?} vs {o:?}");
                }
            }
        }
    }
    assert!(raws == 0 || raws == 10, "{raws} raw fixtures");
}

fn deck(name: &str) -> Deck {
    let p = fs_spec::manifest_dir!()
        .join("../../tests/decks/front")
        .join(name);
    load(&p, &FrontOptions::default()).unwrap()
}

/// `.title` is ignored like LTspice 17.2.4 (probes `title_1..3`): no diagnostic,
/// and the title stays the deck's first line (LTspice's log `Circuit:` line and raw `Title:`
/// header); two cards and an empty `.TITLE` too.
#[test]
fn title_card_is_ignored_like_ltspice() {
    let fix = fs_spec::manifest_dir!().join("../../tests/fixtures/ltspice/front");
    for name in ["title_1", "title_2", "title_3"] {
        let d = deck(&format!("{name}.net"));
        assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
        assert!(d.features.contains_key("lt:dot:title"), "{name}");
        let b = std::fs::read(fix.join(format!("{name}.log"))).unwrap();
        let u: Vec<u16> = b
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let log = String::from_utf16_lossy(&u);
        let lt = log
            .lines()
            .find_map(|l| l.strip_prefix("Circuit: "))
            .expect("Circuit line");
        assert_eq!(d.circuits[0].title, lt.trim(), "{name}");
    }
}

fn errors(d: &Deck) -> Vec<String> {
    d.diagnostics
        .iter()
        .filter(|x| x.severity >= Severity::Unsupported)
        .map(|x| format!("{:?} {} {}", x.severity, x.key, x.message))
        .collect()
}

fn inst<'a>(c: &'a Circuit, name: &str) -> &'a Instance {
    c.instances
        .iter()
        .find(|i| i.name == name)
        .unwrap_or_else(|| panic!("no instance {name}"))
}

fn num(i: &Instance, key: &str) -> f64 {
    match i
        .params
        .iter()
        .rev()
        .find(|p| p.key == key)
        .map(|p| &p.value)
    {
        Some(Value::Num(v)) => *v,
        other => panic!("{}: {key} = {other:?}", i.name),
    }
}

fn node(c: &Circuit, name: &str) -> u32 {
    c.unknowns
        .iter()
        .position(|u| u.name == name && u.kind != UnknownKind::Branch)
        .unwrap_or_else(|| panic!("no node {name}")) as u32
}

#[test]
fn subcircuit_scoping_matches_ltspice() {
    // LTspice: lex: i(v1)=-0.001 (lexical: s1 sees global g=1, not s2's g=5)
    //          s3def: -0.001 (subckt-line default p=1 beats body .param p=2)
    //          s3ovr/s4ovr: -0.000333333 (X-line p=3); gndg: -0.002 (gnd is ground)
    let d = deck("subparam.net");
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    let c = &d.circuits[0];
    assert_eq!(num(inst(c, "x1.x1.r1"), "value"), 1e3);
    assert_eq!(num(inst(c, "x2.r1"), "value"), 1e3);
    assert_eq!(num(inst(c, "x3.r1"), "value"), 3e3);
    assert_eq!(num(inst(c, "x4.r1"), "value"), 3e3);
    let v5 = inst(c, "v5");
    assert_eq!(v5.terminals[1], 0, "gnd is ground");
    assert_eq!(inst(c, "r6").terminals[1], 0);
    // subcircuit-internal ports map to the caller's nodes
    assert_eq!(inst(c, "x1.x1.r1").terminals[0], node(c, "n1"));
}

#[test]
fn duplicate_definitions_follow_ltspice() {
    // LTspice: ifoo -0.001 (first .subckt foo, 1k), ibar -0.0001 (first bar, 10k),
    //          idm -0.0248556 (last .model dm, Is=1e-10) + "Multiple definitions of model"
    let d = deck("f4_dup.net");
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    let c = &d.circuits[0];
    assert_eq!(num(inst(c, "x1.r1"), "value"), 1e3);
    assert_eq!(num(inst(c, "x3.r1"), "value"), 10e3);
    let m = inst(c, "d1").model.unwrap();
    let is = c.models[m as usize]
        .params
        .iter()
        .find(|p| p.key == "is")
        .unwrap();
    assert_eq!(is.value, Value::Num(1e-10));
    assert!(d.diagnostics.iter().any(|x| x.key == "lt:model:duplicate"));
    assert!(d.diagnostics.iter().any(|x| x.key == "lt:subckt:duplicate"));
}

#[test]
fn duplicate_params_are_fatal_like_ltspice() {
    // LTspice: "Fatal Error: Duplicate definitions for pv" / "... for w"
    for f in ["f4_param.net", "f4_param2.net"] {
        let d = deck(f);
        assert!(
            d.diagnostics
                .iter()
                .any(|x| x.key == "lt:param:duplicate" && x.severity == Severity::Error),
            "{f}"
        );
    }
}

#[test]
fn standard_libraries_are_not_autoloaded() {
    // LTspice -b: Fatal Error: Unable to find definition of model "1n4148"
    let d = deck("f4_std.net");
    assert!(
        d.diagnostics
            .iter()
            .any(|x| x.key == "lt:model:unresolved:D")
    );
}

#[test]
fn step_order_first_card_fastest() {
    // LTspice: .step a=1 b=10 / a=2 b=10 / a=3 b=10 / a=1 b=20 / ...; x = 110 210 310 120 220 320
    let d = deck("step_order.net");
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    let v: Vec<f64> = d
        .circuits
        .iter()
        .map(|c| inst(c, "v1").source.as_ref().unwrap().dc.unwrap())
        .collect();
    assert_eq!(v, vec![110.0, 210.0, 310.0, 120.0, 220.0, 320.0]);
    assert_eq!(
        d.circuits[1].step.values,
        vec![("b".to_string(), 10.0), ("a".to_string(), 2.0)]
    );
}

#[test]
fn step_point_rules_match_ltspice() {
    // LTspice ran 165 steps for step_lin.net (t: 11 points, u: 0 .3 .6 .9 1, w: 1 .5 0)
    let d = deck("step_lin.net");
    assert_eq!(d.circuits.len(), 165);
    let last = inst(d.circuits.last().unwrap(), "v1")
        .source
        .as_ref()
        .unwrap()
        .dc
        .unwrap();
    assert_eq!(last, 110.0); // t=1 u=1 w=0
    // dec 1..100 3/decade: 7 points; oct 1..10 2/octave: 8 points ending at 10 (LTspice log)
    let d = deck("step_rules.net");
    assert_eq!(d.circuits.len(), 7 * 8 * 11);
}

#[test]
fn mos_level7_is_bsim3() {
    // LTspice: i7 = i8 = 6.30354e-05 (LEVEL=7 reads like LEVEL=8)
    let d = deck("level7.net");
    let c = &d.circuits[0];
    assert_eq!(inst(c, "m7").kind, InstKind::Bsim3);
    assert_eq!(inst(c, "m8").kind, InstKind::Bsim3);
    assert_eq!(inst(c, "m1").kind, InstKind::Mos1);
    assert_eq!(inst(c, "m1").terminals.len(), 4);
}

#[test]
fn domain_rules_in_params() {
    // LTspice: .param ps=sqrt(-4) -> 0, ps1=sqrt(-4)+1 -> 1, pl=log(-1) -> nan, pd=1/0 -> inf
    let d = deck("domain.net");
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    let c = &d.circuits[0];
    // B3 V=ps1 folds to the constant 1
    let b3 = inst(c, "b3");
    let Some(Value::Expr(e)) = b3.params.iter().find(|p| p.key == "v").map(|p| &p.value) else {
        panic!()
    };
    assert_eq!(c.exprs.get(*e), &ExprNode::Const(1.0));
    // B4 V=1/(V(m)+4) stays a run-time expression
    let b4 = inst(c, "b4");
    let Some(Value::Expr(e)) = b4.params.iter().find(|p| p.key == "v").map(|p| &p.value) else {
        panic!()
    };
    assert!(matches!(c.exprs.get(*e), ExprNode::Op(Op::Div, _)));
}

#[test]
fn feature_deck() {
    let d = deck("elab_features.net");
    assert!(errors(&d).is_empty(), "{}", d.render_diagnostics());
    let c = &d.circuits[0];
    c.validate().unwrap();
    assert_eq!(c.temp, 50.0);
    // unknown order: ground, netlist nodes by first appearance, internals, branches
    assert_eq!(c.unknowns[0].kind, UnknownKind::Ground);
    let kinds: Vec<UnknownKind> = c.unknowns.iter().map(|u| u.kind).collect();
    let first_internal = kinds
        .iter()
        .position(|k| *k == UnknownKind::Internal)
        .unwrap();
    let first_branch = kinds
        .iter()
        .position(|k| *k == UnknownKind::Branch)
        .unwrap();
    assert!(
        kinds[1..first_internal]
            .iter()
            .all(|k| *k == UnknownKind::Node)
    );
    assert!(
        kinds[first_internal..first_branch]
            .iter()
            .all(|k| *k == UnknownKind::Internal)
    );
    assert!(
        kinds[first_branch..]
            .iter()
            .all(|k| *k == UnknownKind::Branch)
    );
    assert_eq!(c.unknowns[1].name, "in");
    // V1 Rser: V between in and v1#n1, resistor v1#rser to ground
    let v1 = inst(c, "v1");
    assert_eq!(v1.terminals[0], node(c, "in"));
    assert_eq!(c.unknowns[v1.terminals[1] as usize].name, "v1#n1");
    let rs = inst(c, "v1#rser");
    assert!(rs.flags.synthetic);
    assert_eq!(num(rs, "value"), 0.1);
    let w = v1.source.as_ref().unwrap().wave.as_ref().unwrap();
    assert_eq!(w.kind, WaveKind::Pulse);
    // LTspice reads `5u` as 5*1e-6 (probe numbers.net: (5u-5e-6)*1e22 = -8.47033)
    assert_eq!(
        w.args,
        vec![0.0, 1.0, 0.0, 1e-9, 1e-9, 5.0 * 1e-6, 10.0 * 1e-6]
    );
    assert_eq!(w.ncycles, Some(3.0));
    assert!(v1.flags.sensed_i);
    // subcircuit parameters and expressions
    assert_eq!(num(inst(c, "x1.r1"), "value"), 3e3);
    assert_eq!(num(inst(c, "x2.r1"), "value"), 2e3);
    let tc = &inst(c, "x1.r1")
        .params
        .iter()
        .find(|p| p.key == "tc")
        .unwrap()
        .value;
    assert_eq!(tc, &Value::List(vec![Value::Num(1e-3), Value::Num(2e-6)]));
    // capacitor parasitics: a -[rser]- n1 -[lser]- n2 -[C]- b, rpar/cpar across
    let c1 = inst(c, "x1.c1");
    assert_eq!(num(c1, "value"), 2e-9);
    assert_eq!(c.unknowns[c1.terminals[0] as usize].name, "x1.c1#n2");
    let rser = inst(c, "x1.c1#rser");
    assert_eq!(c.unknowns[rser.terminals[0] as usize].name, "x1.mid");
    let lser = inst(c, "x1.c1#lser");
    assert_eq!(lser.kind, InstKind::Inductor);
    assert_eq!(num(lser, "rser"), 0.0);
    assert_eq!(inst(c, "x1.c1#rpar").kind, InstKind::Resistor);
    assert_eq!(inst(c, "x1.c1#cpar").kind, InstKind::Capacitor);
    // .global node is shared, inductors have branches, Rser default left to the device
    let l1 = inst(c, "x1.l1");
    assert_eq!(l1.terminals[1], node(c, "vg"));
    assert!(l1.branch.is_some());
    assert!(l1.params.iter().all(|p| p.key != "rser"));
    assert_eq!(num(inst(c, "l3"), "rser"), 0.0);
    // K couples L2 and L3
    let k = inst(c, "k1");
    assert_eq!(k.controls.len(), 2);
    assert_eq!(num(k, "k"), 0.9);
    // B source with .func, V() and I(V1) leaves
    let b1 = inst(c, "b1");
    assert_eq!(b1.kind, InstKind::BehavioralV);
    assert!(b1.branch.is_some());
    assert_eq!(num(b1, "ic"), 0.0);
    let Some(Value::Expr(e)) = b1.params.iter().find(|p| p.key == "v").map(|p| &p.value) else {
        panic!()
    };
    let mut leaves = Vec::new();
    let mut st = vec![*e];
    while let Some(x) = st.pop() {
        match c.exprs.get(x) {
            ExprNode::Leaf(l) => leaves.push(*l),
            ExprNode::Op(_, a) => st.extend(a),
            _ => {}
        }
    }
    assert!(leaves.contains(&Leaf::V(node(c, "in"))));
    assert!(leaves.contains(&Leaf::Branch(v1.branch.unwrap())));
    // controlled sources
    assert_eq!(inst(c, "e1").kind, InstKind::Vcvs);
    assert_eq!(inst(c, "g1").kind, InstKind::BehavioralI);
    assert_eq!(inst(c, "f1").kind, InstKind::Cccs);
    assert_eq!(
        inst(c, "f1").controls,
        vec![c.instances.iter().position(|i| i.name == "v1").unwrap() as u32]
    );
    assert_eq!(inst(c, "h1").kind, InstKind::Ccvs);
    // diode with positional area, AKO model
    let d1 = inst(c, "d1");
    assert_eq!(d1.kind, InstKind::Diode);
    assert_eq!(num(d1, "area"), 2.0);
    let m2 = &c.models[inst(c, "d2").model.unwrap() as usize];
    assert_eq!(m2.type_name, "d");
    let n: Vec<(&str, &Value)> = m2
        .params
        .iter()
        .map(|p| (p.key.as_str(), &p.value))
        .collect();
    assert_eq!(n, vec![("is", &Value::Num(1e-14)), ("n", &Value::Num(1.2))]);
    assert_eq!(inst(c, "s1").kind, InstKind::LtSwitch);
    // SIN with Ncycles; PWL with a relative time
    let i1 = inst(c, "i1")
        .source
        .as_ref()
        .unwrap()
        .wave
        .as_ref()
        .unwrap();
    assert_eq!((i1.args.len(), i1.ncycles), (6, Some(5.0)));
    let pw = inst(c, "v2")
        .source
        .as_ref()
        .unwrap()
        .wave
        .as_ref()
        .unwrap();
    assert_eq!(pw.pwl, vec![(0.0, 0.0), (1e-6, 1.0), (2e-6, 2.0)]);
    // Laplace: 1/(1+s*1u)
    let lp = inst(c, "e2").laplace.as_ref().unwrap();
    assert_eq!(
        (lp.num.clone(), lp.den.clone()),
        (vec![1.0], vec![1.0, 1e-6])
    );
    assert!(inst(c, "e2").branch.is_some());
    // POLY(2): 1 + 2*x1 + 3*x2 + 4*x1*x1 + 5*x1*x2 + 6*x2*x2
    assert_eq!(inst(c, "e3").kind, InstKind::BehavioralV);
    // behavioural resistor, charge capacitor
    assert_eq!(inst(c, "rbeh").kind, InstKind::BehavioralR);
    assert_eq!(inst(c, "c9").kind, InstKind::ChargeCap);
    // .ic, analyses, options, save, meas
    assert_eq!(c.ic.len(), 2);
    assert!(c.ic.contains(&(node(c, "out"), 0.5)));
    assert!(c.ic.contains(&(inst(c, "l2").branch.unwrap(), 1e-3)));
    assert_eq!(
        c.analyses,
        vec![Analysis::Tran {
            tstep: 0.0,
            tstop: 10.0 * 1e-6,
            tstart: 0.0,
            tmax: Some(1.0 * 1e-9),
            uic: true,
            startup: false,
            steady: fs_ir::SteadyStop::Off,
        }]
    );
    assert_eq!(c.options.reltol, Some(1e-4));
    assert_eq!(c.options.method, Some(Method::Gear));
    assert_eq!(c.options.plotwinsize, Some(0));
    assert_eq!(c.options.other[0].key, "numdgt");
    assert_eq!(c.saves.len(), 2);
    assert!(matches!(c.saves[1], SaveItem::I(_)));
    assert_eq!(c.meas.len(), 1);
}

#[test]
fn poly_terms_in_spice_order() {
    let d = deck("elab_features.net");
    let c = &d.circuits[0];
    let e3 = inst(c, "e3");
    let Some(Value::Expr(e)) = e3.params.iter().find(|p| p.key == "v").map(|p| &p.value) else {
        panic!()
    };
    // evaluate the polynomial at x1 = V(in) = 2, x2 = V(ib) = 3 with a tiny interpreter
    let vin = node(c, "in");
    let vib = node(c, "ib");
    fn ev(c: &Circuit, id: u32, vin: u32, vib: u32) -> f64 {
        match c.exprs.get(id) {
            ExprNode::Const(v) => *v,
            ExprNode::Leaf(Leaf::V(u)) if *u == vin => 2.0,
            ExprNode::Leaf(Leaf::V(u)) if *u == vib => 3.0,
            ExprNode::Op(Op::Add, a) => ev(c, a[0], vin, vib) + ev(c, a[1], vin, vib),
            ExprNode::Op(Op::Sub, a) => ev(c, a[0], vin, vib) - ev(c, a[1], vin, vib),
            ExprNode::Op(Op::Mul, a) => ev(c, a[0], vin, vib) * ev(c, a[1], vin, vib),
            n => panic!("{n:?}"),
        }
    }
    let want = 1.0 + 2.0 * 2.0 + 3.0 * 3.0 + 4.0 * 4.0 + 5.0 * 6.0 + 6.0 * 9.0;
    assert_eq!(ev(c, *e, vin, vib), want);
}

#[test]
fn pspice_dialect_rules() {
    let d = deck("pspice_dialect.net");
    let c = &d.circuits[0];
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    // LEAK's RCALLER is a parameter of the calling subcircuit (P7)
    assert_eq!(num(inst(c, "x2.x1.r1"), "value"), 1e3);
    // VALUE without '=' and a global .PARAM without '='
    assert_eq!(inst(c, "x1.e_abm1").kind, InstKind::BehavioralV);
    let g = inst(c, "x1.g_tab");
    assert_eq!(g.kind, InstKind::BehavioralI);
    let Some(Value::Expr(t)) = g.params.iter().find(|p| p.key == "i").map(|p| &p.value) else {
        panic!()
    };
    let ExprNode::Op(Op::Table, args) = c.exprs.get(*t) else {
        panic!("not a table")
    };
    assert_eq!(args.len(), 7);
    // $G_ node in the PSpice file is global
    assert_eq!(inst(c, "x1.r_g").terminals[0], inst(c, "vs").terminals[0]);
    // .IC V(HOLD ) {VREF} without '=' inside the subcircuit
    assert_eq!(c.ic, vec![(node(c, "x1.hold"), 1.25)]);
    assert_eq!(num(inst(c, "x1.c_h"), "ic"), 0.0);
    // AKO with a type, and a tolerance (DEV=5%) dropped
    let m = &c.models[inst(c, "d1").model.unwrap() as usize];
    let ps: Vec<(&str, &Value)> = m
        .params
        .iter()
        .map(|p| (p.key.as_str(), &p.value))
        .collect();
    assert_eq!(
        ps,
        vec![("is", &Value::Num(1e-14)), ("rs", &Value::Num(0.2))]
    );
}

fn m_of(c: &Circuit, name: &str) -> f64 {
    inst(c, name).m
}

/// Capacitor `xN` is `m=N` at its place, and a capacitor's `m` scales its parasitics
/// (probes `front/coverage/cx_tran`, `cx_prec`). The chain's parasitic
/// instances exist under the opt-out `fs_crser=0`; by default a lone numeric Rser is the
/// series-RC branch, which carries the same `m` and the unscaled `rser`.
#[test]
fn cap_parallel_count_and_parasitic_m() {
    let chain = |name: &str| {
        let p = fs_spec::manifest_dir!()
            .join("../../tests/decks/front")
            .join(name);
        let o = FrontOptions {
            crser: Some(false),
            ..FrontOptions::default()
        };
        load(&p, &o).unwrap()
    };
    let d = deck("coverage/cx_tran.net");
    assert!(errors(&d).is_empty(), "{}", d.render_diagnostics());
    let c = &d.circuits[0];
    for (n, m) in [("c4", 2.0), ("c5", 2.0), ("c7", 4.0), ("c10", 2.0)] {
        let i = inst(c, n);
        assert_eq!(
            (i.kind, i.m, num(i, "rser")),
            (InstKind::CapRser, m, 100.0),
            "{n}"
        );
        assert!(
            !c.instances.iter().any(|j| j.name == format!("{n}#rser")),
            "{n}"
        );
    }
    // Lser keeps the chain
    assert_eq!(m_of(c, "c6#rser"), 3.0);
    assert!(d.features.contains_key("lt:elem:C:rser-branch"));
    let d = deck("coverage/cx_prec.net");
    assert!(errors(&d).is_empty(), "{}", d.render_diagnostics());
    let c3 = inst(&d.circuits[0], "c3");
    assert_eq!((c3.kind, c3.m), (InstKind::CapRser, 3.0));
    let d = chain("coverage/cx_tran.net");
    assert!(errors(&d).is_empty(), "{}", d.render_diagnostics());
    let c = &d.circuits[0];
    let m = |n: &str| m_of(c, n);
    assert_eq!((m("c1"), m("c2"), m("c3"), m("c8")), (1.0, 2.0, 1.0, 1.0));
    // the first `xN` (any case) or the later `m=` wins
    assert_eq!((m("c4"), m("c6"), m("c7"), m("c11")), (2.0, 3.0, 4.0, 3.0));
    for n in [
        "c4#rser", "c5#rser", "c9#rpar", "c10#rser", "c10#cpar", "c6#rser", "c6#lser", "c6#cpar",
    ] {
        let want = if n.starts_with("c6") { 3.0 } else { 2.0 };
        assert_eq!(m(n), want, "{n}");
    }
    assert!(d.features.contains_key("lt:elem:C:xN"));
    assert!(d.features.contains_key("lt:elem:C:m-parasitics"));
    let d = chain("coverage/cx_prec.net");
    assert!(errors(&d).is_empty(), "{}", d.render_diagnostics());
    let c = &d.circuits[0];
    // `m=3 x2` is 2, `x2 Rser=100 m=3` is 3 (the parasitic too)
    assert_eq!(
        (m_of(c, "c1"), m_of(c, "c3"), m_of(c, "c3#rser")),
        (2.0, 3.0, 3.0)
    );
}

/// SW `Lser > 0` (level 1) becomes a series inductor; with Ilimit or Vser the switch also
/// senses the inductor's far end.
#[test]
fn sw_lser_series_inductor() {
    let p = fs_spec::manifest_dir!().join("../../tests/decks/front/fe2/sw/tr_lser.net");
    let d = load(&p, &FrontOptions::default()).unwrap();
    assert!(errors(&d).is_empty(), "{}", d.render_diagnostics());
    let c = &d.circuits[0];
    let s1 = inst(c, "s1");
    assert_eq!(c.unknowns[s1.terminals[1] as usize].name, "s1#n1");
    // `Lser=100u` (the suffix scales by 1e-6: 9.999999999999999e-5, not the literal 1e-4)
    let lser = num(s1, "#lser");
    assert!((lser - 100e-6).abs() <= 1e-19, "{lser:e}");
    let l = inst(c, "s1#lser");
    assert_eq!(l.kind, InstKind::Inductor);
    assert_eq!(
        (num(l, "value").to_bits(), num(l, "rser")),
        (lser.to_bits(), 0.0)
    );
    assert_eq!(l.terminals[0], s1.terminals[1]);
    assert_eq!(
        c.unknowns[l.terminals[1] as usize].kind,
        UnknownKind::Ground
    );
    // with Ilimit/Vser the far end n2 becomes the switch's fifth terminal
    for name in ["sw_lser_law.net", "sw_lser_vser.net"] {
        let d = deck(&format!("coverage/{name}"));
        assert!(errors(&d).is_empty(), "{name}: {}", d.render_diagnostics());
    }
    let d = deck("coverage/sw_lser_vser.net");
    let c = &d.circuits[0];
    let sg = inst(c, "sg");
    assert!(d.features.contains_key("lt:model:SW:lser:far"));
    let l = inst(c, "sg#lser");
    assert_eq!(sg.terminals.len(), 5);
    assert_eq!(
        (sg.terminals[1], sg.terminals[4]),
        (l.terminals[0], l.terminals[1])
    );
}

/// `.step ... list` run order as LTspice 17.2.4 logs it (decks
/// `step_list_a..j`, fixtures captured on an Apple M4 Mac): sorted and deduplicated, the first
/// card ascending, a later card descending when its list falls more often than it rises.
#[test]
fn step_list_order_matches_ltspice() {
    let mut seen = 0;
    for n in "abcdefghij".chars() {
        let name = format!("step_list_{n}");
        let Some((lines, _)) = lt_steps(&name) else {
            continue;
        };
        seen += 1;
        let d = deck(&format!("{name}.net"));
        assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
        let ours: Vec<Vec<f64>> = (d.circuits.iter())
            .map(|c| c.step.values.iter().rev().map(|(_, v)| *v).collect())
            .collect();
        assert_eq!(lines, ours, "{name}");
    }
    assert!(seen == 0 || seen == 10, "{seen} fixtures");
}

/// A bare name as an R/C/L value is an error, as LTspice 17.2.4 stops
/// ("Unable to find definition of model", fixtures `bare_*.log`); `{CW}` and `R=CW` load.
#[test]
fn bare_name_values_are_errors_like_ltspice() {
    for (n, key) in [
        ("bare_c", "lt:elem:C:bare-name"),
        ("bare_r", "lt:elem:R:bare-name"),
        ("bare_l", "lt:elem:L:bare-name"),
        ("bare_cexpr", "lt:elem:C:bare-name"),
    ] {
        let d = deck(&format!("{n}.net"));
        let e = errors(&d);
        assert!(e.iter().any(|x| x.contains(key)), "{n}: {e:?}");
    }
    for n in ["bare_brace", "bare_rkv"] {
        let d = deck(&format!("{n}.net"));
        assert!(errors(&d).is_empty(), "{n}: {:?}", errors(&d));
    }
    let d = deck("bare_rkv.net");
    assert_eq!(num(inst(&d.circuits[0], "r1"), "value"), 1e-6);
}

/// A name that only the calling subcircuit defines, on a capacitor's IC= in a PSpice library
/// (P7; LTspice 17.2.4 drops the IC).
#[test]
fn caller_scope_ic_in_a_pspice_library() {
    let d = deck("caller_ic.net");
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    assert_eq!(num(inst(&d.circuits[0], "x1.x1.c1"), "ic"), 3.0);
}

fn has_diag(d: &Deck, key: &str, sev: Severity) -> bool {
    d.diagnostics
        .iter()
        .any(|x| x.key == key && x.severity == sev)
}

/// `.tran` modifiers `steady` and `nodiscard`.
#[test]
fn tran_steady_modifiers() {
    use fs_ir::SteadyStop::{All, Jump, Off, Window};
    for (card, want) in [
        (".tran 1m", Off),
        (".tran 0 1m 0 steady", Jump),
        (".tran 0 1m 0 1u uic steady nodiscard", All),
        (".tran 1m nodiscard steady", All),
        // The settled state is computed on request only
        (".tran 1m steady jump", Jump),
        (".tran 1m steady wait", Window),
        (".tran 1m steady jump nodiscard", All),
        (".tran 1m nodiscard", Off),
    ] {
        let text = format!("* t\nV1 a 0 SIN(0 1 1k)\nR1 a 0 1k\n{card}\n.end\n");
        let file = std::env::temp_dir().join(format!("fs_steady_{}.net", std::process::id()));
        std::fs::write(&file, text).unwrap();
        let d = load(&file, &FrontOptions::default()).unwrap();
        std::fs::remove_file(&file).ok();
        assert_eq!(errors(&d), Vec::<String>::new(), "{card}");
        let Analysis::Tran { steady, .. } = d.circuits[0].analyses[0] else {
            panic!("{card}");
        };
        assert_eq!(steady, want, "{card}");
        let alone = card.contains("nodiscard") && want == Off;
        assert_eq!(
            has_diag(&d, "lt:tran:nodiscard", Severity::Notice),
            alone,
            "{card}"
        );
    }
}

/// PSpice reading rule P1: in a PSpice-dialect file a `(` line right after a bare
/// `.MODEL <name> <type>` card continues it; with a comment line in between, or in an
/// LTspice-dialect file, the `(` line stays a card of its own and is declined.
#[test]
fn ps_paren_model_continuation() {
    let d = deck("psnat/paren.net");
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    // one note per file naming the lenient rule, though paren.lib uses it twice
    let notes: Vec<_> = d
        .diagnostics
        .iter()
        .filter(|x| x.key == "ps:model:paren-continuation")
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].severity, Severity::Notice);
    assert!(
        notes[0].message.contains("continues that card")
            && notes[0].message.contains("2 such line(s)"),
        "{}",
        notes[0].message
    );
    for n in ["psnat/paren_gap.net", "psnat/paren_lt.net"] {
        let d = deck(n);
        assert!(!errors(&d).is_empty(), "{n}: expected a decline");
        assert!(
            !has_diag(&d, "ps:model:paren-continuation", Severity::Notice),
            "{n}"
        );
    }
    // P1b: `name=value` parameters on the next line without `+` are the model's,
    // with a warning
    let d = deck("psnat/plain.net");
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    assert!(has_diag(
        &d,
        "ps:model:params-without-plus",
        Severity::Warning
    ));
}

/// PSpice reading rule P2: crossing inner braces are read as parentheses when that reading and
/// the reading without them agree; otherwise the expression is declined.
#[test]
fn ps_brace_crossing() {
    let d = deck("psnat/brace.net");
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    assert!(has_diag(&d, "ps:expr:brace-crossing", Severity::Note));
    let d = deck("psnat/brace_bad.net");
    let e = errors(&d);
    assert!(e.iter().any(|x| x.contains("syntax:expr")), "{e:?}");
}

/// PSpice reading rule P3: Dbreak and ZX resolve for PSpice-dialect cards when no file defines
/// them; an LTspice-dialect card naming Dbreak stays unresolved; a definition of the run wins.
#[test]
fn ps_stdlib_parts() {
    let d = deck("psnat/stdlib.net");
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    assert!(has_diag(&d, "ps:stdlib:dbreak", Severity::Note));
    assert!(has_diag(&d, "ps:stdlib:zx", Severity::Note));
    assert!(d.files.iter().all(|p| p.exists()), "{:?}", d.files);
    let d = deck("psnat/stdlib_lt.net");
    let e = errors(&d);
    assert!(
        e.iter().any(|x| x.contains("lt:model:unresolved:D")),
        "{e:?}"
    );
    let d = deck("psnat/stdlib_own.net");
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    assert!(!has_diag(&d, "ps:stdlib:dbreak", Severity::Note));
}

/// `K`, `Q`, `E`, `PI` are ordinary names in a PSpice file. Given nowhere, `PI`,
/// `GMIN`, `VT` and `TEMP` have a value there, the others none.
#[test]
fn ps_constant_names() {
    let d = deck("psnat/names.net");
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    let c = &d.circuits[0];
    // the caller's PI does not count, its K does
    for x in ["x1.x1.r1", "x3.r1"] {
        let pi = num(inst(c, x), "value");
        assert!((pi - std::f64::consts::PI).abs() < 1e-14, "{x} {pi}");
    }
    assert_eq!(num(inst(c, "x1.x1.r2"), "value"), 3.0);
    assert_eq!(num(inst(c, "x2.r1"), "value"), 11.0);
    assert_eq!(num(inst(c, "x3.r2"), "value"), 3e-10);
    // kT/q at 27 C
    let vt = num(inst(c, "x3.r3"), "value");
    assert!((vt - 0.025865).abs() < 1e-6, "{vt}");
    let e = errors(&deck("psnat/names_none.net"));
    for n in ["K", "Q", "E"] {
        let m = format!("unknown parameter {n}");
        assert!(e.iter().any(|x| x.contains(&m)), "{e:?}");
    }
}

/// `^` in a PSpice library is the power in every expression, the LTspice
/// deck that includes it keeps the exclusive or.
#[test]
fn ps_caret_is_the_power() {
    let d = deck("psnat/caret.net");
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    let c = &d.circuits[0];
    for (n, want) in [("r1", 9.0), ("r2", 9.0), ("r3", 9.0), ("r4", 10.0)] {
        assert_eq!(num(inst(c, &format!("x1.{n}")), "value"), want, "{n}");
        assert_eq!(num(inst(c, n), "value"), want - 8.0, "{n}");
    }
}

/// Parameters of the calling subcircuits in a PSpice file, also as `DM={DM}`.
#[test]
fn ps_caller_parameters() {
    let d = deck("psnat/callers.net");
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    let c = &d.circuits[0];
    for (n, key, want) in [
        ("r1", "value", 3.0),
        ("r2", "value", 14.0),
        ("r3", "value", 1e4),
        ("c1", "ic", 5.0),
    ] {
        assert_eq!(num(inst(c, &format!("x1.x1.x1.{n}")), key), want, "{n}");
    }
    assert!(has_diag(&d, "ps:param:caller-scope", Severity::Warning));
    // a .PARAM of the deck and the caller give different values: the deck's
    let d = deck("psnat/callers_two.net");
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    assert_eq!(num(inst(&d.circuits[0], "x1.x1.r1"), "value"), 7.0);
    assert_eq!(num(inst(&d.circuits[0], "x1.x2.r4"), "value"), 7.0);
    assert!(has_diag(&d, "ps:param:caller-or-global", Severity::Warning));
}

/// `OPTIONAL:` nodes with a default and `TEXT:` in a PSpice file.
#[test]
fn ps_optional_nodes() {
    let d = deck("psnat/optional.net");
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    let c = &d.circuits[0];
    let vdd = |x: &str| inst(c, &format!("{x}.r1")).terminals[0];
    let gnd = |x: &str| inst(c, &format!("{x}.r2")).terminals[1];
    assert_eq!((vdd("x1"), gnd("x1")), (node(c, "sup"), 0));
    assert_eq!((vdd("x2"), gnd("x2")), (node(c, "a"), 0));
    assert_eq!((vdd("x3"), gnd("x3")), (node(c, "a"), node(c, "b")));
    assert_eq!((vdd("x4.x1"), gnd("x4.x1")), (node(c, "sup"), 0));
    assert_eq!(num(inst(c, "x3.r1"), "value"), 2e3);
    assert_eq!(num(inst(c, "x1.r1"), "value"), 1e3);
    let e = errors(&deck("psnat/optional_bad.net"));
    for (n, key) in [
        ("x1:", "lt:elem:X:ports"),
        ("x2:", "lt:elem:X:ports"),
        ("x3:", "ps:subckt:optional-local"),
    ] {
        assert!(
            e.iter().any(|x| x.contains(n) && x.contains(key)),
            "{n} {e:?}"
        );
    }
}
