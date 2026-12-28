use fs_ir::InstKind;

use super::{IdealParams, resolve};
use crate::devtest::{circuit, col, fixture, inst, model};

fn params(m: &[(&str, f64)], mult: f64, gmin: f64) -> IdealParams {
    let mut c = circuit(1, 0);
    c.models.push(model("di", "d", m));
    let mut d = inst("d1", InstKind::IdealDiode, &[1, 0]);
    d.model = Some(0);
    d.m = mult;
    c.instances.push(d);
    resolve(&c, 0, gmin).unwrap()
}

type Case<'a> = (&'a str, &'a [(&'a str, f64)], f64);

/// Our I-V against an LTspice DC sweep (column `v(a)` = diode voltage).
fn check(name: &str, gmin: f64, cases: &[Case]) {
    let Some((names, rows)) = fixture(name) else {
        return;
    };
    let va = col(&names, "v(a)");
    for &(c, m, mult) in cases {
        let p = params(m, mult, gmin);
        let j = col(&names, c);
        let mut acc = fs_testkit::Worst::new();
        for r in &rows {
            let v = r[va];
            let ours = p.eval(v).0 + gmin / 1000.0 * v;
            let lt = r[j];
            // 1e-14 A floor: at the exact knee LTspice's region choice of a sweep value within
            // one ulp of the knee is not resolved (largest seen: 5.5e-15 A)
            let err =
                fs_testkit::over_floor((ours - lt).abs(), 1e-14) / fs_spec::fmax(lt.abs(), 1e-300);
            acc.add(err, (v, ours, lt));
        }
        let (e, (v, ours, lt)) = acc.result(&format!("{name} {c}"), 5);
        let worst = (e, v, ours, lt);
        assert!(
            worst.0 <= 1e-12,
            "{name} {c}: rel err {:e} at v={} ours {:e} LTspice {:e}",
            worst.0,
            worst.1,
            worst.2,
            worst.3
        );
    }
}

#[test]
fn dc_vs_ltspice() {
    let di1: &[(&str, f64)] = &[("ron", 0.1), ("roff", 1e6), ("vfwd", 0.7)];
    let di8: &[(&str, f64)] = &[
        ("ron", 0.2),
        ("roff", 1e4),
        ("vfwd", 0.6),
        ("epsilon", 0.3),
        ("ilimit", 3.0),
        ("vrev", 4.0),
        ("rrev", 0.5),
        ("revepsilon", 0.4),
        ("revilimit", 2.0),
    ];
    let di2: &[(&str, f64)] = &[("ron", 0.1), ("roff", 1e6), ("vfwd", 0.7), ("epsilon", 0.2)];
    let di13: &[(&str, f64)] = &[
        ("ron", 0.05),
        ("roff", 1e12),
        ("epsilon", 1e-3),
        ("vfwd", 0.00714674),
    ];
    let di9: &[(&str, f64)] = &[("ron", 0.5), ("roff", 1e3), ("vfwd", 0.0), ("epsilon", 0.1)];
    check(
        "id_dc",
        1e-12,
        &[
            ("i(d1)", di1, 1.0),
            ("i(d2)", di2, 1.0),
            (
                "i(d3)",
                &[
                    ("ron", 0.1),
                    ("roff", 1e5),
                    ("vfwd", 0.5),
                    ("vrev", 5.0),
                    ("rrev", 1.0),
                ],
                1.0,
            ),
            (
                "i(d4)",
                &[
                    ("ron", 0.1),
                    ("roff", 1e5),
                    ("vfwd", 0.5),
                    ("vrev", 5.0),
                    ("rrev", 2.0),
                    ("revepsilon", 0.5),
                ],
                1.0,
            ),
            (
                "i(d5)",
                &[("ron", 0.1), ("roff", 1e6), ("vfwd", 0.5), ("ilimit", 1.0)],
                1.0,
            ),
            (
                "i(d6)",
                &[
                    ("ron", 0.1),
                    ("roff", 1e6),
                    ("vfwd", 0.5),
                    ("vrev", 5.0),
                    ("revilimit", 0.5),
                ],
                1.0,
            ),
            ("i(d7)", &[("ron", 1.0)], 1.0),
            ("i(d8)", di8, 1.0),
            ("i(d9)", di9, 1.0),
            ("i(d10)", &[("ron", 1.0), ("vrev", 3.0)], 1.0),
            // area 2: no effect; m = 3 scales all but the gmin/1000 conductance
            ("i(d11)", di1, 1.0),
            ("i(d12)", di1, 3.0),
            ("i(d13)", di13, 1.0),
            ("i(d14)", &[("roff", 1e3), ("vfwd", 1.0)], 1.0),
        ],
    );
    check(
        "id_fine",
        1e-12,
        &[
            ("i(d1)", di13, 1.0),
            ("i(d2)", di9, 1.0),
            ("i(d3)", &[("ron", 1e-3), ("roff", 1e9)], 1.0),
        ],
    );
    // temperature independence (.temp 100)
    check(
        "id_temp",
        1e-12,
        &[("i(d2)", di2, 1.0), ("i(d8)", di8, 1.0)],
    );
    // gmin = 1e-10: Roff default 1/gmin, parallel gmin/1000
    check(
        "k1_gmin",
        1e-10,
        &[("i(d1)", &[("ron", 1.0)], 1.0), ("i(d2)", di2, 1.0)],
    );
}

/// A probe deck's `.model`: name and numeric parameters.
type DeckModel = (String, Vec<(String, f64)>);

/// The `.model` parameters of the probe deck `tests/decks/devprobe/<deck>.net` (numbers with the
/// suffixes the probe decks use), so the expected diodes cannot drift from the deck.
fn deck_models(deck: &str) -> Option<Vec<DeckModel>> {
    let p = fs_spec::manifest_dir!().join(format!("../../tests/decks/devprobe/{deck}.net"));
    let text = fs_spec::read_test_input(p)?;
    let num = |s: &str| -> f64 {
        let l = s.to_ascii_lowercase();
        for (suf, f) in [("meg", 1e6), ("k", 1e3), ("m", 1e-3), ("u", 1e-6)] {
            if let Some(n) = l.strip_suffix(suf) {
                return n.parse::<f64>().unwrap() * f;
            }
        }
        l.parse().unwrap()
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix(".model ") else {
            continue;
        };
        let (name, body) = rest.split_once(" D(").unwrap();
        let ps = body
            .trim_end_matches(')')
            .split_whitespace()
            .map(|kv| {
                let (k, v) = kv.split_once('=').unwrap();
                (k.to_ascii_lowercase(), num(v))
            })
            .collect();
        out.push((name.to_ascii_lowercase(), ps));
    }
    Some(out)
}

/// Value ranges outside the original probes (SPEC 1/2): Ron = Roff, Ron > Roff,
/// Rrev >= Roff, zero resistances (defaults), limits <= 0 (none), negative epsilon (0), and the
/// limited knees without a C1 join (`Branch::jump`). Every diode `Dn` of the deck uses model
/// `<prefix>n`; `skip` lists the diodes that stay declined (negative resistances), which
/// must decline. `DX5` of id_val3 has overlapping knees (`-Vrev > Vfwd`).
#[test]
fn value_ranges_vs_ltspice() {
    for (deck, skip) in [
        ("id_val", &[][..]),
        ("id_val2", &[][..]),
        ("id_val3", &[1, 2, 4, 7][..]),
    ] {
        let Some(models) = deck_models(deck) else {
            return;
        };
        let owned: Vec<(String, Vec<(&str, f64)>)> = models
            .iter()
            .enumerate()
            .filter(|(k, _)| !skip.contains(&(k + 1)))
            .map(|(k, (_, ps))| {
                (
                    format!("i(d{})", k + 1),
                    ps.iter().map(|(k, v)| (k.as_str(), *v)).collect(),
                )
            })
            .collect();
        let cases: Vec<Case> = owned
            .iter()
            .map(|(c, ps)| (c.as_str(), ps.as_slice(), 1.0))
            .collect();
        check(deck, 1e-12, &cases);
        for &k in skip {
            let mut c = circuit(1, 0);
            let ps: Vec<(&str, f64)> = models[k - 1]
                .1
                .iter()
                .map(|(k, v)| (k.as_str(), *v))
                .collect();
            c.models.push(model("di", "d", &ps));
            let mut d = inst("d1", InstKind::IdealDiode, &[1, 0]);
            d.model = Some(0);
            c.instances.push(d);
            assert_eq!(
                resolve(&c, 0, 1e-12).unwrap_err().key,
                "lt:model:D:ideal:value",
                "{deck} D{k}"
            );
        }
    }
}

/// The spec function is continuous with a continuous derivative wherever epsilon > 0, and the
/// conductance is the exact derivative.
#[test]
fn smoothness_and_derivative() {
    let p = params(
        &[
            ("ron", 0.2),
            ("roff", 1e4),
            ("vfwd", 0.6),
            ("epsilon", 0.3),
            ("ilimit", 3.0),
            ("vrev", 4.0),
            ("rrev", 0.5),
            ("revepsilon", 0.4),
            ("revilimit", 2.0),
        ],
        1.0,
        1e-12,
    );
    for knee in [0.6, 0.9, -4.0, -4.4] {
        let (a, ga) = p.eval(knee - 1e-9);
        let (b, gb) = p.eval(knee + 1e-9);
        assert!((a - b).abs() < 1e-7, "value jump at {knee}: {a} {b}");
        assert!(
            (ga - gb).abs() < 1e-6 * fs_spec::fmax(ga.abs(), 1.0),
            "slope jump at {knee}: {ga} {gb}"
        );
    }
    let mut v = -6.0;
    while v < 3.0 {
        let h = 1e-6;
        let (_, g) = p.eval(v);
        let fd = (p.eval(v + h).0 - p.eval(v - h).0) / (2.0 * h);
        assert!(
            (g - fd).abs() <= 1e-5 * fs_spec::fmax(g.abs(), 1e-3),
            "v={v}: g {g} fd {fd}"
        );
        v += 0.0173;
    }
}

#[test]
fn declines() {
    let mut c = circuit(1, 0);
    let mut d = inst("d1", InstKind::IdealDiode, &[1, 0]);
    d.model = Some(0);
    c.instances.push(d);
    for (m, key) in [
        (
            &[("ron", 1.0), ("foo", 1e-12)][..],
            "lt:model:D:ideal-mixed:foo",
        ),
        (&[("ron", -1.0)][..], "lt:model:D:ideal:value"),
        (
            &[("ron", 1.0), ("rrev", -1.0)][..],
            "lt:model:D:ideal:value",
        ),
        (
            &[("ron", 1.0), ("ilimit", f64::INFINITY)][..],
            "lt:model:D:ideal:value",
        ),
        (
            &[("ron", 1.0), ("vrev", f64::INFINITY)][..],
            "lt:model:D:ideal:value",
        ),
    ] {
        c.models = vec![model("di", "d", m)];
        assert_eq!(resolve(&c, 0, 1e-12).unwrap_err().key, key);
    }
}

/// saturation limiter (SPEC 3): a step out of deep saturation past the knee stops at
/// tanh argument 1; steps that stay on the tanh part, into saturation,
/// inside the linear part, or on an unlimited branch are not limited.
#[test]
fn saturation_limiter() {
    let near = |a: Option<f64>, b: f64| {
        a.is_some_and(|a| (a - b).abs() <= 1e-12 * fs_spec::fmax(b.abs(), 1e-9))
    };
    let p = params(
        &[("ron", 1e-3), ("roff", 1e9), ("ilimit", 4e-6)],
        1.0,
        1e-12,
    );
    let x1 = 4e-6 / 1e3; // u = 1
    assert!(near(p.limit_step(-1.0, 8.0 * x1), x1));
    assert!(near(p.limit_step(-1.0, 2.5 * x1), x1));
    // from near the floor the cut would not move the iterate (k1_e2e_id)
    assert_eq!(p.limit_step(-1.0, 1.5 * x1), None);
    assert_eq!(p.limit_step(5.0 * x1, 8.0 * x1), None);
    // far down but still on the tanh part: LTspice's step
    assert_eq!(p.limit_step(2.0 * x1, 8.0 * x1), None);
    assert_eq!(p.limit_step(8.0 * x1, 0.5 * x1), None);
    assert_eq!(p.limit_step(-1.0, 0.9 * x1), None);
    let r = params(
        &[
            ("ron", 1e-3),
            ("roff", 1e9),
            ("vrev", 2.0),
            ("revilimit", 4e-6),
        ],
        1.0,
        1e-12,
    );
    assert!(near(r.limit_step(1.0, -2.0 - 8.0 * x1), -2.0 - x1));
    assert_eq!(r.limit_step(1.0, -2.0 - 0.5 * x1), None);
    let u = params(&[("ron", 1e-3), ("roff", 1e9)], 1.0, 1e-12);
    assert_eq!(u.limit_step(-1.0, 1.0), None);
}
