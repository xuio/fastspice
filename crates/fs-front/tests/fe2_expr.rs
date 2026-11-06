//! Expression-level front-end items on the probes
//! `tests/decks/front/fe2/expr/` (generator `make_expr.py` there), checked against LTspice
//! 17.2.4's logs and double-precision raw files (`tests/fixtures/ltspice/front/fe2/expr/`):
//! `NoJacob`, device terminal currents, `uplim`/`dnlim` (bitwise), unsorted tables (bitwise),
//! `tbl`, `.model` stray `)`, `R=` with spaces, E/G `Gain=`, glued POLY groups, L/C schematic
//! attributes, quoted sub-expressions, arities. Skips when the decks are not present.

use std::path::PathBuf;

use fs_expr::{Canon, EvalOut, T0};
use fs_front::{Deck, FrontOptions, Severity, load};
use fs_ir::{Circuit, ExprId, ExprNode, InstKind, Instance, Leaf, Op, Value};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn deck(name: &str) -> Option<Deck> {
    let p = root().join(format!("tests/decks/front/fe2/expr/{name}.net"));
    fs_spec::test_input(&p).then(|| load(&p, &FrontOptions::default()).expect("load"))
}

fn decode(b: &[u8]) -> String {
    if b.get(1) == Some(&0) {
        let u: Vec<u16> = b
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u)
    } else {
        String::from_utf8_lossy(b).into_owned()
    }
}

fn fixture(name: &str, ext: &str) -> Option<Vec<u8>> {
    std::fs::read(root().join(format!(
        "tests/fixtures/ltspice/front/fe2/expr/{name}.{ext}"
    )))
    .ok()
}

/// LTspice's double-precision raw: (lower-case names, rows; time as |t|).
fn lt_raw(name: &str) -> (Vec<String>, Vec<Vec<f64>>) {
    let b = fixture(name, "raw").unwrap_or_else(|| panic!("{name}.raw"));
    let marker: Vec<u8> = "Binary:\n"
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let end = b
        .windows(marker.len())
        .position(|w| w == marker.as_slice())
        .expect("binary raw");
    let head = decode(&b[..end]);
    let body = &b[end + marker.len()..];
    assert!(head.contains("double"), "{name}: not a double raw");
    let field = |k: &str| -> usize {
        head.lines()
            .find_map(|l| l.strip_prefix(k))
            .expect(k)
            .trim()
            .parse()
            .unwrap()
    };
    let (nv, np) = (field("No. Variables:"), field("No. Points:"));
    let lines: Vec<&str> = head.lines().collect();
    let vi = lines
        .iter()
        .position(|l| l.starts_with("Variables:"))
        .unwrap();
    let names = (0..nv)
        .map(|k| {
            lines[vi + 1 + k]
                .split_whitespace()
                .nth(1)
                .unwrap()
                .to_lowercase()
        })
        .collect();
    let mut rows = Vec::with_capacity(np);
    for p in 0..np {
        let row: Vec<f64> = (0..nv)
            .map(|k| {
                let o = 8 * (p * nv + k);
                f64::from_le_bytes(body[o..o + 8].try_into().unwrap())
            })
            .collect();
        rows.push(row);
    }
    for r in &mut rows {
        r[0] = r[0].abs();
    }
    (names, rows)
}

fn errors(d: &Deck) -> Vec<String> {
    d.diagnostics
        .iter()
        .filter(|x| x.severity >= Severity::Unsupported)
        .map(|x| format!("{:?} {} {}", x.severity, x.key, x.message))
        .collect()
}

fn has_key(d: &Deck, key: &str) -> bool {
    d.diagnostics
        .iter()
        .any(|x| x.severity >= Severity::Unsupported && x.key == key)
}

fn inst<'a>(c: &'a Circuit, name: &str) -> &'a Instance {
    c.instances
        .iter()
        .find(|i| i.name == name)
        .unwrap_or_else(|| panic!("no instance {name}"))
}

fn num(i: &Instance, key: &str) -> Option<f64> {
    i.params
        .iter()
        .rev()
        .find(|p| p.key == key)
        .and_then(|p| match p.value {
            Value::Num(v) => Some(v),
            _ => None,
        })
}

/// LTspice runs these, we decline on purpose (key).
const DECLINED: &[(&str, &str)] = &[
    // `{2*(1+1}`: LTspice prints "unbalanced parentheses" and runs with a value of 2
    ("up_inst", "syntax:expr"),
];

/// LTspice stops for numerical reasons (Iteration limit with NoJacob, timestep too small) or
/// on a parameter of the engine's domain; the front end has nothing to say.
const LT_FAILS_LATER: &[&str] = &[
    "nj_op",
    "nj_op_lower",
    "nj_op_mixed",
    "nj_rpar_after",
    "nj_rpar_before",
    "nj_rpar_gain2",
    "nj_vself",
    "nj_isense",
    "nj_isense_ref",
    // `R=<expr> tc=...`: "Unknown parameter tc" (the engine declines tc on a behavioral R)
    "rs_tail",
    // `R=V(c)` that stays 0 with a voltage across: the OP fails ("Iteration limit reached")
    "rz_zero",
];

/// Every probe: LTspice fatal => we decline; LTspice runs => we elaborate without errors.
#[test]
fn probes_follow_ltspice() {
    let dir = root().join("tests/decks/front/fe2/expr");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        eprintln!("skip: decks not present");
        return;
    };
    let mut names: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.strip_suffix(".net").map(str::to_string)
        })
        .collect();
    names.sort();
    let mut checked = 0;
    for name in &names {
        let log = decode(&fixture(name, "log").unwrap_or_else(|| panic!("{name}: no fixture")));
        let d = deck(name).unwrap();
        // (after LTspice's `+++` progress line in some logs)
        let fatal = log.contains("Fatal Error");
        checked += 1;
        if let Some((_, key)) = DECLINED.iter().find(|(n, _)| n == name) {
            assert!(!fatal, "{name}: LTspice fails, not a deliberate decline");
            assert!(has_key(&d, key), "{name}: expected {key}: {:?}", errors(&d));
            continue;
        }
        if LT_FAILS_LATER.contains(&name.as_str()) {
            assert!(fatal, "{name}");
            assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
            continue;
        }
        if fatal {
            assert!(d.has_errors(), "{name}: LTspice stops, we accept it");
        } else {
            assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
        }
    }
    assert!(checked >= 80, "{checked}");
}

/// Evaluate expression `e` of `c` with T0 at time `t` and node values from `node` (by
/// unknown name).
fn eval_expr(c: &Circuit, e: ExprId, t: f64, node: &dyn Fn(&str) -> f64) -> f64 {
    let canon = Canon::new(&c.exprs, &[e]).expect("supported");
    let vars: Vec<f64> = canon
        .vars
        .iter()
        .map(|l| match l {
            Leaf::V(u) => node(&c.unknowns[*u as usize].name),
            other => panic!("{other:?}"),
        })
        .collect();
    let pars: Vec<f64> = canon
        .pars
        .iter()
        .map(|l| match l {
            Leaf::Time => t,
            Leaf::Temp => 27.0,
            _ => 0.0,
        })
        .collect();
    let mut o = EvalOut::default();
    T0::new(&canon).eval(&canon, &vars, &pars, &mut o);
    o.values[0]
}

fn expr_param(c: &Circuit, name: &str, key: &str) -> ExprId {
    match inst(c, name)
        .params
        .iter()
        .find(|p| p.key == key)
        .map(|p| &p.value)
    {
        Some(Value::Expr(e)) => *e,
        _ => panic!("{name}: no {key} expression"),
    }
}

fn eval_at(c: &Circuit, name: &str, key: &str, t: f64, node: &dyn Fn(&str) -> f64) -> f64 {
    eval_expr(c, expr_param(c, name, key), t, node)
}

/// A `uplim`/`dnlim` root whose value differs from LTspice's only through the rounding of the
/// exponential: LTspice's `exp` (the macOS libm) is not correctly rounded, fs-libm's is; the
/// LTspice value is the formula with `exp` one ulp up or down.
fn exp_rounding(c: &Circuit, e: ExprId, t: f64, node: &dyn Fn(&str) -> f64, lt: f64) -> bool {
    let ExprNode::Op(op @ (Op::Uplim | Op::Dnlim), args) = &c.exprs.nodes[e as usize] else {
        return false;
    };
    let v: Vec<f64> = args.iter().map(|&a| eval_expr(c, a, t, node)).collect();
    let (x, p, z) = (v[0], v[1], v[2]);
    let (a, s) = if *op == Op::Uplim {
        ((p - z - x) / z, -z)
    } else {
        ((x - (p + z)) / z, z)
    };
    // exp > 0: the neighbours are one bit pattern up and down
    let ex = fs_libm::exp(a).to_bits();
    [ex + 1, ex - 1]
        .iter()
        .any(|&e1| fs_libm::fma(s, f64::from_bits(e1), p).to_bits() == lt.to_bits())
}

/// Compare every `B<k> <k> 0 V=...` output of `name` bitwise with LTspice's raw at its own
/// time points; returns (points compared, points explained by LTspice's `exp` rounding, see
/// [`exp_rounding`]; checked by hand on two points of `ul_tg`: exact exp errors of 0.50017 and
/// 0.50119 ulp, where macOS rounds the other way).
fn bitwise_b(name: &str) -> (usize, usize) {
    let Some(d) = deck(name) else { return (0, 0) };
    assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
    let c = &d.circuits[0];
    let (names, rows) = lt_raw(name);
    let (mut n, mut exp_ulp) = (0, 0);
    for b in c
        .instances
        .iter()
        .filter(|i| i.kind == InstKind::BehavioralV)
    {
        let node = &c.unknowns[b.terminals[0] as usize].name;
        let col = names
            .iter()
            .position(|x| *x == format!("v({node})"))
            .unwrap();
        let e = expr_param(c, &b.name, "v");
        let mut bad = Vec::new();
        for r in &rows {
            let node_val = |u: &str| r[names.iter().position(|x| *x == format!("v({u})")).unwrap()];
            let v = eval_expr(c, e, r[0], &node_val);
            if v.to_bits() != r[col].to_bits() {
                if exp_rounding(c, e, r[0], &node_val, r[col]) {
                    exp_ulp += 1;
                } else {
                    bad.push((r[0], v, r[col]));
                }
            }
            n += 1;
        }
        assert!(
            bad.is_empty(),
            "{name} {}: {} of {} points differ, first {:?}",
            b.name,
            bad.len(),
            rows.len(),
            &bad[..bad.len().min(3)]
        );
    }
    (n, exp_ulp)
}

/// `uplim`/`dnlim` bitwise against LTspice's Gear runs (Gear: the raw holds f(x) itself; the
/// modified-trap raw is smoothed): several z incl. 0 and < 0, the knee region at
/// 1 us resolution, node-free time-driven x.
#[test]
fn uplim_dnlim_bitwise() {
    let (mut n, mut ulp1) = (0, 0);
    for name in [
        "ul_tg",
        "ul_kneeg_k1",
        "ul_kneeg_k2",
        "ul_kneeg_k3",
        "ul_kneeg_k4",
        "ul_kneeg_k5",
        "ul_kneeg_k6",
    ] {
        let (a, b) = bitwise_b(name);
        n += a;
        ulp1 += b;
    }
    if n > 0 {
        assert!(n > 50_000, "{n}");
        // LTspice's exp rounds the other way on a few points (measured 0.03 %)
        assert!(
            ulp1 * 1000 < n,
            "{ulp1} of {n} points off by LTspice's exp rounding"
        );
    }
}

/// Unsorted tables bitwise against LTspice (Gear transient over x = time-1, and exact points
/// in an .op).
#[test]
fn unsorted_tables_bitwise() {
    let (a, a1) = bitwise_b("ts_tg");
    let (b, b1) = bitwise_b("ts_edge");
    // time-dependent x points (no unknowns: fs-expr's table), irregular points (the fused
    // interpolation)
    let (c, c1) = bitwise_b("ts_varg");
    let (f, f1) = bitwise_b("ts_fma");
    if a + b > 0 {
        assert!(a + b + c + f > 12000, "{}", a + b + c + f);
        assert_eq!(a1 + b1 + c1 + f1, 0, "tables involve no exp");
    }
}

/// `table()` with constant arguments in `.param` / `{}` (parameter context, folded by the front
/// end; param-level rules): every V source value of
/// the probes equals LTspice's node voltage bitwise. `tq_param`: sorted vs as-written points;
/// `tq_ulp`, `tq_edge`: the value as an integer number of ulps from an 8-digit offset (the
/// interpolation's rounding; x on a point of monotone and unsorted tables). Before
/// the front end sorted the points and rounded as `slope * dx + y`.
#[test]
fn param_tables_bitwise() {
    let mut n = 0;
    for name in ["tq_param", "tq_ulp", "tq_edge"] {
        let Some(d) = deck(name) else { return };
        assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
        let (names, rows) = lt_raw(name);
        let c = &d.circuits[0];
        let mut bad = Vec::new();
        for i in c.instances.iter().filter(|i| i.name.starts_with("v")) {
            let Some(k) = i.name.strip_prefix('v').and_then(|k| k.parse::<u32>().ok()) else {
                continue;
            };
            let col = names.iter().position(|v| *v == format!("v(n{k})")).unwrap();
            let lt = rows[0][col];
            let got = i.source.as_ref().and_then(|s| s.dc).unwrap();
            if got.to_bits() != lt.to_bits() {
                bad.push(format!("{}: {got:e} vs LTspice {lt:e}", i.name));
            }
            n += 1;
        }
        assert!(bad.is_empty(), "{name}: {} differ: {bad:?}", bad.len());
    }
    assert_eq!(n, 144, "values compared");
}

/// `tbl()` is `table()`; `TABLE(x, (x1,y1), ...)` pairs are the flat list.
#[test]
fn tbl_and_pairs() {
    let Some(d) = deck("tb_tbl") else { return };
    let c = &d.circuits[0];
    assert_eq!(inst(c, "b1").params, inst(c, "b2").params);
    let d = deck("tp_b").unwrap();
    let c = &d.circuits[0];
    assert_eq!(inst(c, "b1").params, inst(c, "b2").params);
}

/// `NoJacob` in any case and position sets the instance flag and leaves the expression and
/// the other options alone.
#[test]
fn nojacob_flag() {
    let Some(d) = deck("nj_op") else { return };
    let r = inst(&d.circuits[0], "b1").params.clone();
    for (name, flag) in [
        ("nj_op", true),
        ("nj_op_lower", true),
        ("nj_op_mixed", true),
        ("nj_op_ref", false),
    ] {
        let d = deck(name).unwrap();
        let b = inst(&d.circuits[0], "b1");
        assert_eq!(num(b, "nojacob").is_some(), flag, "{name}");
        assert_eq!(b.params[0], r[0], "{name}");
    }
    for name in ["nj_rpar_after", "nj_rpar_before"] {
        let d = deck(name).unwrap();
        let c = &d.circuits[0];
        assert_eq!(num(inst(c, "b1"), "nojacob"), Some(1.0), "{name}");
        // `Rpar` of an `I=` source is folded into its expression
        assert_eq!(num(inst(c, "b1"), "rpar"), None, "{name}");
    }
}

/// `Id(M1)`, `Ic(Q1)`, ...: a sense source in series with that terminal, `+` at the outer
/// node; `I(M1)` is LTspice's fatal "Unknown device current".
#[test]
fn terminal_current_senses() {
    let Some(d) = deck("dc_mos_op") else { return };
    let c = &d.circuits[0];
    let m = inst(c, "m1");
    for (k, t) in ["d", "g", "s", "b"].iter().enumerate() {
        let s = inst(c, &format!("m1#i{t}"));
        assert_eq!(s.kind, InstKind::Vsource);
        assert!(s.flags.synthetic && s.flags.sensed_i);
        assert_eq!(s.terminals[1], m.terminals[k], "{t}: device side");
        assert_eq!(c.unknowns[s.terminals[1] as usize].name, format!("m1#i{t}"));
    }
    let d = deck("dc_bjt_op").unwrap();
    let c = &d.circuits[0];
    let q = inst(c, "q1");
    for (k, t) in ["c", "b", "e"].iter().enumerate() {
        assert_eq!(inst(c, &format!("q1#i{t}")).terminals[1], q.terminals[k]);
    }
    let d = deck("dc_mos_sub").unwrap();
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    inst(&d.circuits[0], "x1.m1#id");
    for name in ["dc_mos_i", "dc_bjt_i"] {
        let d = deck(name).unwrap();
        assert!(
            has_key(&d, "lt:expr:device-current"),
            "{name}: {:?}",
            errors(&d)
        );
    }
}

/// Element-card readings: E/G `Gain=`, glued POLY groups, `R=` with spaces, L/C schematic
/// attributes, a stray `)` in `.model`, quoted sub-expressions.
#[test]
fn element_cards() {
    let Some(d) = deck("eg_e") else { return };
    assert_eq!(num(inst(&d.circuits[0], "e1"), "value"), Some(3.0));
    let d = deck("eg_e_sp").unwrap();
    assert_eq!(num(inst(&d.circuits[0], "e1"), "value"), Some(3.0));
    let d = deck("eg_g").unwrap();
    assert_eq!(num(inst(&d.circuits[0], "g1"), "value"), Some(2e-3));
    for name in ["pg_e", "pg_g"] {
        let d = deck(name).unwrap();
        assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
    }
    for (name, r) in [("rs_const", 2000.0), ("rs_space_eq", 2000.0)] {
        let d = deck(name).unwrap();
        // the netlist reading of the digits before the second '.' (`1.2` = 12 * 0.1)
        let got = num(inst(&d.circuits[0], "r1"), "value").unwrap();
        assert!((got - r).abs() <= 2e-16 * r, "{name}: {got}");
    }
    for name in ["rs_behav", "rs_behav2"] {
        let d = deck(name).unwrap();
        let c = &d.circuits[0];
        assert_eq!(inst(c, "r1").kind, InstKind::BehavioralR, "{name}");
        let v = eval_at(c, "r1", "r", 0.0, &|_| 2.0);
        assert_eq!(v, 3000.0, "{name}");
    }
    let d = deck("mf_lc").unwrap();
    let r = deck("mf_lc_ref").unwrap();
    for n in ["l1", "c1"] {
        assert_eq!(
            inst(&d.circuits[0], n).params,
            inst(&r.circuits[0], n).params,
            "{n}"
        );
    }
    let d = deck("mp_npn").unwrap();
    let r = deck("mp_npn_ref").unwrap();
    assert_eq!(d.circuits[0].models, r.circuits[0].models);
    let d = deck("qt_temp").unwrap();
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
}

/// `uplim` in a parameter: LTspice "Can't resolve .param" (probe ul_param, where only a
/// `.meas` reads it); here in an element value, where the front end evaluates it.
#[test]
fn uplim_in_param_declines() {
    let dir = std::env::temp_dir().join(format!("fs-fe2x-ulp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("d.net");
    std::fs::write(
        &p,
        "* t\n.param p1=uplim(0.9,1,0.5)\nV1 a 0 {p1}\nR1 a 0 1k\n.op\n.end\n",
    )
    .unwrap();
    let d = load(&p, &FrontOptions::default()).expect("load");
    std::fs::remove_dir_all(&dir).ok();
    assert!(has_key(&d, "lt:expr:uplim-in-param"), "{:?}", errors(&d));
}

/// Values: a number followed by a second `.` is the number before it (`3..01k` = 3); a
/// `.param` with `(` left open is closed at its end; `softstart(a, b)` in parameters.
#[test]
fn values_and_params() {
    for (name, r) in [
        ("nm_dd", 3.0),
        ("nm_ddd", 1.2),
        ("nm_ver", 4.6),
        ("nm_dot2", 2.5),
    ] {
        let Some(d) = deck(name) else { return };
        assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
        // LTspice: I(R1) = 1/R at V = 1
        let lt = lt_raw(name);
        let i = lt.1[0][lt.0.iter().position(|n| n == "i(r1)").unwrap()];
        assert!((i - 1.0 / r).abs() < 1e-12, "{name}: LTspice {i}");
        // the netlist reading of the digits before the second '.' (`1.2` = 12 * 0.1)
        let got = num(inst(&d.circuits[0], "r1"), "value").unwrap();
        assert!((got - r).abs() <= 2e-16 * r, "{name}: {got}");
    }
    let d = deck("nm_model_dd").unwrap();
    let z = deck("nm_model_zero").unwrap();
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    assert_eq!(d.circuits[0].models, z.circuits[0].models);
    for (name, v) in [("up_param", 2.0), ("up_param2", 1e-4)] {
        let d = deck(name).unwrap();
        assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
        let got = inst(&d.circuits[0], "v1")
            .source
            .as_ref()
            .unwrap()
            .dc
            .unwrap();
        assert_eq!(got, v, "{name}");
    }
    let d = deck("ss_params").unwrap();
    let c = &d.circuits[0];
    for (n, v) in [("v1", 1.0), ("v2", 1.0), ("v3", 3.0), ("v4", 0.0)] {
        assert_eq!(inst(c, n).source.as_ref().unwrap().dc, Some(v), "{n}");
    }
    // the grids: a > 1 ? a : min(b, 1), against LTspice's .meas values
    for name in ["ss_grid", "ss_grid2"] {
        let d = deck(name).unwrap();
        assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
        let log = decode(&fixture(name, "log").unwrap());
        let text =
            std::fs::read_to_string(root().join(format!("tests/decks/front/fe2/expr/{name}.net")))
                .unwrap();
        let mut n = 0;
        for l in text.lines().filter(|l| l.starts_with(".param s")) {
            let (k, call) = l[7..].split_once('=').unwrap();
            let args = call.trim_start_matches("softstart(").trim_end_matches(')');
            let (a, b) = args.split_once(',').unwrap();
            let (a, b): (f64, f64) = (a.parse().unwrap(), b.parse().unwrap());
            let want = if a > 1.0 {
                a
            } else if b < 1.0 {
                b
            } else {
                1.0
            };
            let lt: f64 = log
                .lines()
                .find_map(|x| x.strip_prefix(&format!("m{}: {k}=", &k[1..])))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            assert_eq!(lt, want, "{name} {l}");
            n += 1;
        }
        assert!(n >= 45, "{n}");
    }
}

/// `^` is power in the text of an E/G `VALUE=` expression and in a Laplace H(s), XOR everywhere
/// else (`.param`, `.func` bodies, B sources, TABLE and LAPLACE inputs), against LTspice's node
/// voltages.
#[test]
fn caret_power_in_value_and_laplace() {
    let Some(d) = deck("cp_value") else { return };
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    let c = &d.circuits[0];
    let lt = lt_raw("cp_value");
    let col = |names: &[String], node: &str| {
        names
            .iter()
            .position(|n| *n == format!("v({node})"))
            .unwrap_or_else(|| panic!("v({node})"))
    };
    let vin = |n: &str| if n == "in" { 1.0 } else { panic!("{n}") };
    let mut n = 0;
    for (name, key, node, scale) in [
        ("e1", "v", "a", 1.0),
        ("e2", "v", "b", 1.0),
        ("g3", "i", "c", 1e3),
        ("e4", "v", "d", 1.0),
        ("e5", "v", "e", 1.0),
        ("e6", "v", "f", 1.0),
        ("e7", "v", "g", 1.0),
        ("e8", "v", "h", 1.0),
        ("e9", "v", "i", 1.0),
        ("e10", "v", "j", 1.0),
        ("e11", "v", "k", 1.0),
        ("b12", "v", "l", 1.0),
        ("e13", "v", "m", 1.0),
        ("x14.e1", "v", "n", 1.0),
        ("e15", "v", "o", 1.0),
        ("x16.e1", "v", "p", 1.0),
        ("b17", "v", "q", 1.0),
    ] {
        let got = match num(inst(c, name), key) {
            Some(v) => v,
            None => eval_at(c, name, key, 0.0, &vin),
        } * scale;
        let want = lt.1[0][col(&lt.0, node)];
        assert!(
            (got - want).abs() <= 1e-12 * fs_spec::fmax(want.abs(), 1.0),
            "{name}: {got} vs LTspice {want}"
        );
        n += 1;
    }
    assert_eq!(n, 17);
    // Laplace: the DC gain num[0]/den[0] times the input, against LTspice's last .tran point
    // (its FFT-based Laplace leaves ~1e-6 relative)
    let Some(d) = deck("cp_laplace") else { return };
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    let c = &d.circuits[0];
    let lt = lt_raw("cp_laplace");
    let last = lt.1.last().unwrap();
    for (name, node, scale) in [
        ("e1", "a", 1.0),
        ("e2", "b", 1.0),
        ("e3", "c", 1.0),
        ("g4", "d", 1e3),
        ("e5", "e", 1.0),
        ("e6", "f", 1.0),
        ("e7", "g", 1.0),
        ("e8", "h", 1.0),
    ] {
        let l = inst(c, name).laplace.as_ref().unwrap();
        let x = eval_expr(c, l.input, 0.0, &vin);
        let got = x * l.num[0] / l.den[0] * scale;
        let want = last[col(&lt.0, node)];
        assert!(
            (got - want).abs() <= 1e-4 * fs_spec::fmax(want.abs(), 1.0),
            "{name}: {got} vs LTspice {want}"
        );
    }
}
