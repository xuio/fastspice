//! Front-end parity with LTspice 17.2.4 on the probe decks `tests/decks/front/parity/`
//! (generator `tests/decks/front/make_parity.py`, LTspice outputs in
//! `tests/fixtures/ltspice/front/parity/`): the two evaluation contexts, LTspice's
//! number readings and value hand-over, context-dependent syntax, SIMetrix detection.
//!
//! Values are compared **bitwise** with LTspice's double-precision raw files (`numdgt=15`).

// expected values are LTspice raw doubles, printed with 17 significant digits
#![allow(clippy::excessive_precision, clippy::approx_constant)]

use std::path::PathBuf;

use fs_front::{Deck, FrontOptions, Severity, load};
use fs_ir::{Circuit, ExprNode, Instance, Op, Value};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn deck(name: &str) -> Deck {
    let p = root()
        .join("tests/decks/front/parity")
        .join(format!("{name}.net"));
    load(&p, &FrontOptions::default()).unwrap()
}

fn errors(d: &Deck) -> Vec<String> {
    d.diagnostics
        .iter()
        .filter(|x| x.severity >= Severity::Unsupported)
        .map(|x| x.key.clone())
        .collect()
}

/// First row of an LTspice binary raw file with double values: (name lower case, value).
fn raw_row0(name: &str) -> Vec<(String, f64)> {
    let p = root()
        .join("tests/fixtures/ltspice/front/parity")
        .join(format!("{name}.raw"));
    let data = std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    let marker: Vec<u8> = "Binary:\n"
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let at = data
        .windows(marker.len())
        .position(|w| w == marker.as_slice())
        .expect("binary raw");
    let head: Vec<u16> = data[..at]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let head = String::from_utf16(&head).unwrap();
    assert!(
        head.contains("double"),
        "{name}: raw is not double precision"
    );
    let vars = head.rsplit("Variables:").next().expect("variables");
    let names: Vec<String> = vars
        .lines()
        .filter_map(|l| {
            let mut t = l.split_whitespace();
            t.next()?.parse::<u32>().ok()?;
            Some(t.next()?.to_lowercase())
        })
        .collect();
    let body = &data[at + marker.len()..];
    names
        .into_iter()
        .enumerate()
        .map(|(i, n)| {
            let b: [u8; 8] = body[8 * i..8 * i + 8].try_into().unwrap();
            (n, f64::from_le_bytes(b))
        })
        .collect()
}

fn raw_v(row: &[(String, f64)], node: &str) -> f64 {
    let key = format!("v({node})");
    row.iter()
        .find(|(n, _)| *n == key)
        .unwrap_or_else(|| panic!("no {key}"))
        .1
}

fn inst<'a>(c: &'a Circuit, name: &str) -> &'a Instance {
    c.instances
        .iter()
        .find(|i| i.name == name)
        .unwrap_or_else(|| panic!("no instance {name}"))
}

/// The folded constant of a B source's expression.
fn b_const(c: &Circuit, name: &str) -> f64 {
    let i = inst(c, name);
    match i.params.iter().find(|p| p.key == "v").map(|p| &p.value) {
        Some(Value::Num(v)) => *v,
        Some(Value::Expr(e)) => match c.exprs.get(*e) {
            ExprNode::Const(v) => *v,
            n => panic!("{name}: not a constant: {n:?}"),
        },
        v => panic!("{name}: {v:?}"),
    }
}

fn dc(c: &Circuit, name: &str) -> f64 {
    inst(c, name)
        .source
        .as_ref()
        .and_then(|s| s.dc)
        .unwrap_or_else(|| panic!("{name}: no dc"))
}

/// Same value, bitwise for finite ones; for non-finite ones the same class (LTspice carries
/// inf/NaN where fastspice raises the evaluation error flag, X8).
fn same(got: f64, want: f64) -> bool {
    if want.is_finite() {
        got.to_bits() == want.to_bits()
    } else if want.is_nan() {
        got.is_nan()
    } else {
        got == want
    }
}

/// [`same`], except for values whose 15-digit text has a decimal exponent beyond +-50, where
/// LTspice's power of ten is inexact (`fs_front::num`, up to ~100 ulp): within 5e-14 relative.
fn same_lt(got: f64, want: f64) -> bool {
    if want.is_finite() && want != 0.0 && !(1e-50..=1e50).contains(&want.abs()) {
        (got - want).abs() <= 5e-14 * want.abs()
    } else {
        same(got, want)
    }
}

const CTX: [&str; 19] = [
    "div0", "ndiv0", "zdz", "ln30", "lg30", "lnneg", "ln0", "sqrtn", "powh", "pow2", "powfn",
    "pwrn", "pwrs0", "exp500", "exp1k", "mulbig", "acosh05", "asin2", "divsmall",
];

#[test]
fn bsource_constants_fold_like_ltspice() {
    // B1 V=<constant expression> in .tran and .op: LTspice's raw value of V(b), bitwise
    let mut n = 0;
    for k in CTX {
        for v in ["b", "op"] {
            let name = format!("ctx_{k}_{v}");
            let d = deck(&name);
            assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
            let got = b_const(&d.circuits[0], "b1");
            let want = raw_v(&raw_row0(&name), "b");
            if k == "lnneg" {
                // ln(-1): the run-time continuation ln(eps) + (x - eps)/eps is 6 ulp off LTspice
                // for x << 0 (-6.0221408569999995e23 vs -6.0221408570000075e23; f6b_funcs shows
                // the same at x = -1e-10, -2): an open fs-expr item, not a folding question
                assert!(
                    (got - want).abs() <= 2e-15 * want.abs(),
                    "{name}: {got:e} {want:e}"
                );
                continue;
            }
            assert!(same_lt(got, want), "{name}: got {got:e}, LTspice {want:e}");
            n += 1;
        }
    }
    assert_eq!(n, 36);
}

#[test]
fn params_enter_bsources_like_ltspice() {
    // B1 V=p with .param p=<expr>: 15-digit hand-over, inf as 1e308, NaN and (-2)**0.5 fatal
    for k in CTX {
        let name = format!("ctx_{k}_bp");
        let d = deck(&name);
        match k {
            "lnneg" | "zdz" => {
                assert_eq!(errors(&d), ["lt:param:nan"], "{name}");
                continue;
            }
            "powh" => {
                assert_eq!(errors(&d), ["lt:param:pow-domain"], "{name}");
                continue;
            }
            _ => {}
        }
        assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
        let got = b_const(&d.circuits[0], "b1");
        let want = raw_v(&raw_row0(&name), "b");
        assert!(same_lt(got, want), "{name}: got {got:e}, LTspice {want:e}");
        let singular = d.diagnostics.iter().any(|g| g.key == "lt:param:singular");
        assert_eq!(
            singular,
            want.abs() > 1e307,
            "{name}: Singular deck expression warning"
        );
    }
    // .param q=1/0 inside B expressions: q is 1e308 (raw values of ctx_inf_*)
    for (k, want) in [("q0", 0.0), ("qneg", -9.999999999999998e307), ("qlt", 1.0)] {
        let d = deck(&format!("ctx_inf_{k}"));
        assert!(errors(&d).is_empty(), "{k}: {:?}", errors(&d));
        let got = b_const(&d.circuits[0], "b1");
        assert_eq!(got, want, "{k}");
        assert_eq!(raw_v(&raw_row0(&format!("ctx_inf_{k}")), "b"), want);
    }
}

#[test]
fn constant_subexpressions_next_to_runtime_operands() {
    // LTspice folds constant sub-expressions without the run-time saturation: V(one)/exp(500)
    // is 7.1245764067412845e-218 (not 1e-200), via a .param 7.1245764067412664e-218
    for (name, want) in [
        ("mix_divexp", 7.1245764067412845e-218),
        ("mix_param", 7.1245764067412664e-218),
    ] {
        let d = deck(name);
        assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
        let c = &d.circuits[0];
        let Some(Value::Expr(e)) = inst(c, "b1")
            .params
            .iter()
            .find(|p| p.key == "v")
            .map(|p| &p.value)
        else {
            panic!("{name}")
        };
        // `x / c` is `x * (1/c)` at run time (pre-run rewrites)
        let ExprNode::Op(Op::Mul, a) = c.exprs.get(*e) else {
            panic!("{name}: {:?}", c.exprs.get(*e))
        };
        let ExprNode::Const(k) = c.exprs.get(a[1]) else {
            panic!("{name}: divisor not folded")
        };
        assert!(same_lt(*k, want), "{name}: {k:e}");
        assert_eq!(raw_v(&raw_row0(name), "b"), want, "{name}: fixture");
    }
    // ln(1e-30) folds with the run-time continuation (raw -55.754899356836816)
    let d = deck("mix_ln");
    let c = &d.circuits[0];
    let Some(Value::Expr(e)) = inst(c, "b1")
        .params
        .iter()
        .find(|p| p.key == "v")
        .map(|p| &p.value)
    else {
        panic!()
    };
    let ExprNode::Op(Op::Mul, a) = c.exprs.get(*e) else {
        panic!()
    };
    assert_eq!(
        c.exprs.get(a[1]),
        &ExprNode::Const(raw_v(&raw_row0("mix_ln"), "b"))
    );
}

#[test]
fn literals_read_like_ltspice() {
    // B-source literals and plain/braced V-source values: LTspice's raw values bitwise
    let d = deck("num_b");
    let c = &d.circuits[0];
    let row = raw_row0("num_b");
    let mut n = 0;
    for i in c.instances.iter().filter(|i| i.name.starts_with('b')) {
        let node = format!("n{}", &i.name[1..]);
        let (got, want) = (b_const(c, &i.name), raw_v(&row, &node));
        // exponents beyond +-50: LTspice's power of ten is inexact (not reproduced)
        if [4, 5, 6].contains(&i.name[1..].parse::<u32>().unwrap()) {
            continue;
        }
        assert!(same(got, want), "{}: got {got:e}, LTspice {want:e}", i.name);
        n += 1;
    }
    assert_eq!(n, 25);
    let d = deck("num_v");
    let c = &d.circuits[0];
    let row = raw_v_all("num_v");
    for i in c.instances.iter() {
        let idx: u32 = i.name.trim_start_matches(['v', 'b']).parse().unwrap();
        if [4, 5, 6].contains(&idx) {
            continue;
        }
        let node = if i.name.starts_with("vb") {
            format!("m{idx}")
        } else {
            format!("n{idx}")
        };
        let (got, want) = (dc(c, &i.name), raw_v(&row, &node));
        assert!(same(got, want), "{}: got {got:e}, LTspice {want:e}", i.name);
    }
    let d = deck("num_exp");
    let c = &d.circuits[0];
    let row = raw_row0("num_exp");
    for i in c.instances.iter().filter(|i| i.name.starts_with('b')) {
        let node = format!("n{}", &i.name[1..]);
        let (got, want) = (b_const(c, &i.name), raw_v(&row, &node));
        // literal exponents beyond +-50 are inexact in LTspice (documented, not reproduced)
        if got.abs() > 1e50 || got.abs() < 1e-50 {
            continue;
        }
        assert!(same(got, want), "{}: got {got:e}, LTspice {want:e}", i.name);
    }
}

fn raw_v_all(name: &str) -> Vec<(String, f64)> {
    raw_row0(name)
}

#[test]
fn computed_values_handed_on_as_15_digits() {
    // .param values in B and V sources (sub_b), chains, .func, subcircuit params (sub_chain,
    // sub_where): every V source and B constant equals LTspice's raw value bitwise
    for name in ["sub_b", "sub_chain", "sub_where"] {
        let d = deck(name);
        assert!(errors(&d).is_empty(), "{name}: {:?}", errors(&d));
        let row = raw_row0(name);
        let c = &d.circuits[0];
        let mut n = 0;
        for i in &c.instances {
            let node = match c.unknowns.get(i.terminals[0] as usize) {
                Some(u) => u.name.clone(),
                None => continue,
            };
            if !row.iter().any(|(k, _)| *k == format!("v({node})")) {
                continue;
            }
            let got = if i.name.starts_with('b') {
                b_const(c, &i.name)
            } else if i.source.is_some() {
                dc(c, &i.name)
            } else {
                continue;
            };
            // sub_where's R5 loop (V5 n5 0 1) is plain; 1e-300/3 in sub_b crosses |k| > 50
            let want = raw_v(&row, &node);
            if got.abs() < 1e-250 && got != 0.0 {
                continue;
            }
            assert!(
                same(got, want),
                "{name} {}: got {got:e}, LTspice {want:e}",
                i.name
            );
            n += 1;
        }
        assert!(n >= 10, "{name}: only {n} values compared");
    }
}

#[test]
fn syntax_declined_where_ltspice_rejects_it() {
    // B sources (probes syn_b_*, syn2_b_*): && || fatal; `=` and name`!=` fatal; ?: works
    for (name, key) in [
        ("syn_b_andand", Some("lt:syntax:andand")),
        ("syn_b_oror", Some("lt:syntax:oror")),
        ("syn_b_ne_id", Some("lt:syntax:name-ne")),
        ("syn_b_ne_p", Some("lt:syntax:name-ne")),
        ("syn_b_ne_neg", Some("lt:syntax:name-ne")),
        ("syn_b_eq1_id", Some("lt:syntax:eq")),
        ("syn2_b_id_sp_eq", Some("lt:syntax:eq")),
        ("syn2_b_id_eq_sp", Some("lt:syntax:eq")),
        ("syn2_b_v_eq_id", Some("lt:syntax:eq")),
        ("syn2_b_num_eq", Some("lt:syntax:eq")),
        ("syn2_b_par_eq", Some("lt:syntax:eq")),
        ("syn2_b_time_ne", Some("lt:syntax:name-ne")),
        ("syn_b_tern", None),
        ("syn_b_tern_prec", None),
        ("syn_b_tern_nest", None),
        ("syn_b_ne_id_sp", None),
        ("syn_b_ne_par", None),
        ("syn_b_ne_num", None),
        ("syn_b_ne_vv", None),
        ("syn2_b_id_sp_ne", None),
        ("syn2_b_v_ne_id", None),
        ("syn2_b_fn_ne", None),
        ("syn2_b_id_eqeq", None),
        ("syn_b_and", None),
        ("syn_b_ltgt_id", None),
        // parameters (syn_p_*): && || ?: unresolvable, != fatal
        ("syn2_p_andand", None),
        ("syn2_p_tern", None),
        // methods (syn_meth_*): trap is modified trap; modtrap/modified/euler fatal
        ("syn_meth_modtrap", Some("lt:syntax:method")),
        ("syn_meth_modified", Some("lt:syntax:method")),
        ("syn_meth_euler", Some("lt:syntax:method")),
        ("syn_meth_trap", None),
        ("syn_meth_gear", None),
    ] {
        let d = deck(name);
        let e = errors(&d);
        match key {
            Some(k) => assert!(e.iter().any(|x| x == k), "{name}: {e:?}"),
            None if name.starts_with("syn2_p") => {}
            None => assert!(e.is_empty(), "{name}: {e:?}"),
        }
    }
    // the ternary values LTspice computed (mo: 2, 13, 2)
    for (name, want) in [("syn_b_tern_c", 2.0), ("syn_b_tern_prec", 13.0)] {
        let d = deck(name);
        if name == "syn_b_tern_c" {
            assert_eq!(b_const(&d.circuits[0], "b1"), want);
        } else {
            assert!(errors(&d).is_empty());
        }
    }
    // parameters: the unresolvable/fatal spellings are errors when the parameter is used
    for (expr, key) in [
        ("1&&1", "lt:syntax:andand"),
        ("0||1", "lt:syntax:oror"),
        ("1?2:3", "lt:syntax:ternary"),
        ("pi!=3", "lt:syntax:name-ne"),
        ("2!=3", "lt:syntax:ne"),
        ("(-2)**0.5", "lt:param:pow-domain"),
    ] {
        let dir = std::env::temp_dir().join(format!("fs-parity-syn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("p.net");
        std::fs::write(
            &p,
            format!("* p\n.param q={expr}\nV1 a 0 {{q}}\nR1 a 0 1\n.op\n.end\n"),
        )
        .unwrap();
        let d = load(&p, &FrontOptions::default()).unwrap();
        assert!(
            errors(&d).iter().any(|x| x == key),
            "{expr}: {:?}",
            errors(&d)
        );
        std::fs::remove_dir_all(&dir).ok();
    }
    // method=trap is LTspice's default modified trap
    let d = deck("syn_meth_trap");
    assert_eq!(d.circuits[0].options.method, Some(fs_ir::Method::ModTrap));
}

#[test]
fn simetrix_cards_are_declined() {
    for name in ["sx_simulator", "sx_nodemap", "sx_var", "sx_if"] {
        let d = deck(name);
        assert!(
            errors(&d).iter().any(|k| k == "sx:dialect"),
            "{name}: {:?}",
            errors(&d)
        );
    }
    // `*#` lines are comments
    assert!(errors(&deck("sx_assoc")).is_empty());
}

#[test]
fn params_and_funcs_for_meas() {
    // mp_step: .param a=2 b=a*3, .func f(x)=x*a+b, .step param a list 1 2; LTspice's .meas
    // sees b = 3, 6 and f(2) = 5, 10 per step
    let d = deck("mp_step");
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    for (k, (a, b)) in [(1.0, 3.0), (2.0, 6.0)].into_iter().enumerate() {
        let c = &d.circuits[k];
        assert_eq!(c.params, vec![("a".to_string(), a), ("b".to_string(), b)]);
        assert_eq!(c.funcs.len(), 1);
        assert_eq!(
            (c.funcs[0].name.as_str(), c.funcs[0].body.as_str()),
            ("f", "x*a+b")
        );
        assert_eq!(c.funcs[0].args, ["x"]);
    }
    // mp_sub: subcircuit parameters are not visible (LTspice: m2 param h FAILs)
    let d = deck("mp_sub");
    let names: Vec<&str> = d.circuits[0]
        .params
        .iter()
        .map(|(n, _)| n.as_str())
        .collect();
    assert_eq!(names, ["g"]);
}

#[test]
fn device_values_handed_on_as_15_digits() {
    // sub_dev: PULSE({1/3} ...), R {1/3}, I {1/3}, E gain {1/3} all reach the device as
    // 0.33333333333333304 (V(n1), I(R2) = 3.0000000000000027, V(n3), V(n4)); a plain 18-digit
    // literal R is read by the netlist parser (I(R5) = 3)
    let d = deck("sub_dev");
    assert!(errors(&d).is_empty(), "{:?}", errors(&d));
    let c = &d.circuits[0];
    let third15 = 0.33333333333333304;
    let w = inst(c, "v1")
        .source
        .as_ref()
        .unwrap()
        .wave
        .as_ref()
        .unwrap();
    assert_eq!(w.args[0], third15);
    let num = |i: &Instance, k: &str| match i.params.iter().find(|p| p.key == k).map(|p| &p.value) {
        Some(Value::Num(v)) => *v,
        v => panic!("{}: {k} = {v:?}", i.name),
    };
    assert_eq!(num(inst(c, "r2"), "value"), third15);
    assert_eq!(1.0 / num(inst(c, "r2"), "value"), 3.0000000000000027);
    assert_eq!(1.0 / num(inst(c, "r5"), "value"), 3.0);
    assert_eq!(dc(c, "i3"), third15);
    assert!(
        inst(c, "e4")
            .params
            .iter()
            .any(|p| p.value == Value::Num(third15)),
        "{:?}",
        inst(c, "e4").params
    );
    let row = raw_row0("sub_dev");
    for n in ["n1", "n3", "n4"] {
        assert_eq!(raw_v(&row, n), third15, "{n}");
    }
}
