//! Value overrides: a run is the deck with the values typed in, and wrong names are
//! errors before anything runs.

use std::collections::BTreeMap;
use std::path::PathBuf;

use fs_front::vary::{Nominal, Op, Override, Slot};
use fs_front::{FrontOptions, Place, Source, Swap, Swaps, load, typed};
use fs_ir::Circuit;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-vary-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).expect("temp dir");
        Dir(d)
    }

    fn source(&self, text: &str) -> Source {
        let p = self.0.join("a.cir");
        std::fs::write(&p, text).expect("write");
        Source::open(&p, &FrontOptions::default()).expect("open")
    }

    fn circuits(&self, text: &str) -> Vec<Circuit> {
        let p = self.0.join("a.cir");
        std::fs::write(&p, text).expect("write");
        let d = load(&p, &FrontOptions::default()).expect("load");
        assert!(!d.has_errors(), "{}", d.render_diagnostics());
        d.circuits.iter().map(|c| (**c).clone()).collect()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

const DECK: &str = "* t
.param Vref=2.5 Rx={Vref*1k/3} other={Vref*2}
V1 in 0 {Vref}
V2 p 0 PULSE(0 1 0 1n 1n 1u 2u)
I1 0 in 1m
R1 in out {Rx}
R2 out 0 4.7k tc=1m,2m
R3 out p R={Rx*2}
C1 out 0 10n Rser=0.1
L1 out l 3.3u
L2 l 0 {other*1u} Rser=1m
K1 L1 L2 0.9
X1 out blk PARAMS: rr=2k
X2 out blk
Q1 out in 0 qm 2
Q2 out in 0 qm
Q3 out in 0 qa
M1 out in 0 0 nm W=10u L=1u
.model qm NPN(BF=100 IS=1e-14)
.model qa AKO:qm (VAF=50)
.model nm NMOS(VTO=1 KP=100u)
.subckt blk a params: rr=1k
R3 a b {rr}
C1 b 0 1n
D1 b 0 dm
.model dm D(IS=1e-15 N=1.1)
.ends
.temp 30
.op
.meas op m1 param Rx*2
.end
";

fn ov(target: &str, op: Op) -> Override {
    Override {
        target: target.into(),
        op,
    }
}

/// The circuits without the source text positions, the text of cards and the names of model
/// copies: what the solver sees.
fn physics(c: &Circuit) -> String {
    let mut c = c.clone();
    for i in &mut c.instances {
        i.loc = None;
    }
    for m in &mut c.models {
        m.loc = None;
        m.name = m.name.split(['#', '_']).next().unwrap_or("").to_string();
    }
    format!(
        "{:?} {:?} {:?} {:?} {:?} {}",
        c.instances, c.models, c.unknowns, c.exprs, c.params, c.temp
    )
}

#[test]
fn a_run_is_the_deck_with_the_values_typed_in() {
    let d = Dir::new("typed");
    // (overrides, replacements of the text), the new numbers with 15 digits
    type Case = (Vec<Override>, Vec<(&'static str, String)>);
    let s15 = |v: f64| format!("{v:.14e}");
    let cases: Vec<Case> = vec![
        (
            vec![ov("R1", Op::Scale(1.0123))],
            vec![(
                "R1 in out {Rx}",
                format!("R1 in out {}", s15(2500.0 / 3.0 * 1.0123)),
            )],
        ),
        (
            vec![
                ov("r2", Op::Scale(0.99)),
                ov("C1", Op::Set(1.2e-8)),
                ov("L1", Op::Add(1e-7)),
            ],
            vec![
                ("4.7k", s15(4.7e3 * 0.99)),
                ("10n", "12n".into()),
                ("3.3u", s15(3.3e-6 + 1e-7)),
            ],
        ),
        (
            vec![
                ov("C1(Rser)", Op::Scale(3.0)),
                ov("K1", Op::Set(0.95)),
                ov("I1", Op::Scale(-2.0)),
            ],
            vec![
                ("Rser=0.1", format!("Rser={}", s15(0.1 * 3.0))),
                ("0.9\n", "0.95\n".into()),
                ("1m\nR1", "-2m\nR1".into()),
            ],
        ),
        // everything computed from the parameter follows
        (
            vec![ov("Vref", Op::Set(3.1))],
            vec![("Vref=2.5", "Vref=3.1".into())],
        ),
        // both the parameter and the part that uses it
        (
            vec![ov("Rx", Op::Set(900.0)), ov("R1", Op::Scale(1.1))],
            vec![
                ("Rx={Vref*1k/3}", "Rx=900".into()),
                ("R1 in out {Rx}", "R1 in out 990".into()),
            ],
        ),
        (
            vec![ov("temp", Op::Add(55.0))],
            vec![(".temp 30", ".temp 85".into())],
        ),
        // the parameter of a model, also through AKO
        (
            vec![ov("qm(bf)", Op::Scale(0.5))],
            vec![("BF=100", "BF=50".into())],
        ),
        // one transistor
        (
            vec![ov("Q2(BF)", Op::Scale(1.0 / 3.0))],
            vec![
                ("Q2 out in 0 qm", "Q2 out in 0 qm_q2".into()),
                (
                    ".model qa",
                    format!(
                        ".model qm_q2 NPN(BF={} IS=1e-14)\n.model qa",
                        s15(100.0 / 3.0)
                    ),
                ),
            ],
        ),
        (
            vec![
                ov("M1(W)", Op::Scale(1.5)),
                ov("Q1(area)", Op::Set(3.0)),
                ov("Q3(area)", Op::Set(4.0)),
            ],
            vec![
                ("W=10u", "W=15u".into()),
                ("qm 2", "qm 3".into()),
                ("0 qa", "0 qa area=4".into()),
            ],
        ),
        // a parameter of a subcircuit call, given or not
        (
            vec![ov("X1(rr)", Op::Scale(1.01)), ov("x2(RR)", Op::Set(5.0))],
            vec![
                ("rr=2k", format!("rr={}", s15(2e3 * 1.01))),
                ("X2 out blk", "X2 out blk rr=5".into()),
            ],
        ),
    ];
    for (ovs, edits) in cases {
        let mut s = d.source(DECK);
        let set = s.catalog().resolve(&ovs).unwrap_or_else(|e| panic!("{e}"));
        let (got, applied) = s.run(&set, None);
        assert!(!got.has_errors(), "{ovs:?}: {}", got.render_diagnostics());
        assert_eq!(applied.len(), set.slots().len(), "{ovs:?}");
        let mut text = DECK.to_string();
        for (a, b) in &edits {
            assert_eq!(text.matches(a).count(), 1, "{a}");
            text = text.replace(a, b);
        }
        let want = d.circuits(&text);
        let (mut g, mut w) = (physics(&got.circuits[0]), physics(&want[0]));
        if ovs[0].target == "Q2(BF)" {
            // the typed deck has the copy at another place in the list of models
            g = format!("{:?}", bf(&got.circuits[0]));
            w = format!("{:?}", bf(&want[0]));
        }
        assert_eq!(g, w, "{ovs:?}");
        // the deck written from the run
        let values: Vec<Override> = (applied.iter())
            .map(|a| ov(&a.slot.to_string(), Op::Set(a.value)))
            .collect();
        let cat = s.catalog();
        let set = cat.resolve(&values).unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(d.0.join("a.cir"), DECK).unwrap();
        let text = typed::deck(&d.0.join("a.cir"), &Default::default(), &set, &cat, "note")
            .unwrap_or_else(|e| panic!("{e}"));
        let text = String::from_utf8(text).unwrap();
        let c = &d.circuits(&text)[0];
        g = physics(c);
        if ovs[0].target == "Q2(BF)" {
            g = format!("{:?}", bf(c));
        }
        assert_eq!(g, w, "{ovs:?}\n{text}");
        // a run leaves no trace in the next one
        let none = s.run(&Default::default(), None).0;
        assert_eq!(physics(&none.circuits[0]), physics(&d.circuits(DECK)[0]));
    }
}

/// Every transistor with its model's parameters (of a key given twice, as through AKO, the last).
fn bf(c: &Circuit) -> Vec<(String, BTreeMap<String, String>)> {
    (c.instances.iter())
        .filter_map(|i| {
            let m = &c.models[i.model? as usize];
            let params = m.params.iter();
            let params = params.map(|p| (p.key.to_string(), format!("{:?}", p.value)));
            Some((i.name.to_string(), params.collect()))
        })
        .collect()
}

#[test]
fn a_part_inside_one_subcircuit() {
    let d = Dir::new("sub");
    let mut s = d.source(DECK);
    let cat = s.catalog();
    let set = cat
        .resolve(&[ov("x1.r3", Op::Scale(2.0)), ov("x2.dm(IS)", Op::Set(3e-15))])
        .expect("resolve");
    let (got, _) = s.run(&set, None);
    let text = DECK
        .replace("X1 out blk", "X1 out blk1")
        .replace("X2 out blk", "X2 out blk2")
        .replace(
            ".temp",
            ".subckt blk1 a params: rr=1k\nR3 a b 4k\nC1 b 0 1n\nD1 b 0 dm\n\
             .model dm D(IS=1e-15 N=1.1)\n.ends\n\
             .subckt blk2 a params: rr=1k\nR3 a b {rr}\nC1 b 0 1n\nD1 b 0 dm\n\
             .model dm D(IS=3e-15 N=1.1)\n.ends\n.temp",
        );
    assert_eq!(physics(&got.circuits[0]), physics(&d.circuits(&text)[0]));
}

#[test]
fn wildcards_and_the_closest_name() {
    let d = Dir::new("wild");
    let cat = d.source(DECK).catalog();
    let got = cat
        .assign(&["R*", "R1", "x1.*3", "Q*(BF)"])
        .expect("assign");
    let got: Vec<(String, usize)> = got
        .iter()
        .map(|a| (a.slot.to_string(), a.pattern))
        .collect();
    let want = [
        ("r1", 1),
        ("r2", 0),
        ("r3", 0),
        ("q1(bf)", 3),
        ("q2(bf)", 3),
        ("q3(bf)", 3),
        ("x1.r3", 2),
    ];
    assert_eq!(got, want.map(|(n, p)| (n.to_string(), p)));
    assert_eq!(cat.inside("R*"), 2);
}

#[test]
fn errors_name_the_problem() {
    let d = Dir::new("err");
    let deck = DECK.replace(".temp 30", ".param R2=5\n.step param Vref 1 2 1\nB1 b 0 V=1\nR9 b 0 {V(b)}\nV0 z 0 0\nQ9 a b 0 nq\n.model nq NPN(BF=1)\n.model n9 NPN");
    let cat = d.source(&deck).catalog();
    let e = |t: &str, op: Op| match cat.resolve(&[ov(t, op)]) {
        Ok(r) => format!("ok {:?}", r.slots()),
        Err(e) => e.to_string(),
    };
    let x = Op::Scale(1.1);
    for (t, op, want) in [
        ("R7", x, "did you mean"),
        ("r33", x, "did you mean r3"),
        ("rq3", x, "did you mean q3, r3"),
        ("C3", x, "did you mean c1"),
        ("R2", x, "two meanings: the part r2 and the .param r2"),
        ("Vref", x, "already swept"),
        ("V2", x, "waveform"),
        ("V0", x, "is 0 in the deck"),
        ("R9", x, "is not a number"),
        ("R2(tc)", x, "list"),
        ("B1", x, "no single main value"),
        ("Q1", x, "no single main value"),
        ("Q1(BFF)", x, "did you mean bf"),
        ("nq(BR)", x, "does not give br"),
        ("C1(Lser)", x, "can be set, but not changed"),
        ("R1(foo)", Op::Set(1.0), "no parameter foo"),
        ("Z*", x, "no part with a value fits"),
        ("D*", x, "no part with a value fits"),
        ("R1(", x, "parenthesis"),
        ("R1 R2", x, "not a name"),
        ("R1", Op::Set(f64::NAN), "not finite"),
    ] {
        let m = e(t, op);
        assert!(m.contains(want), "{t}: {m}");
    }
    let tie = cat.assign(&["R1*", "R*1"]).expect_err("tie").to_string();
    assert!(tie.contains("equally well"), "{tie}");
    // all problems at once
    let all = cat.resolve(&[ov("R7", x), ov("C7", x)]).expect_err("two");
    assert_eq!(all.0.len(), 2);
    // set works where a factor does not
    assert!(e("V0", Op::Set(1.0)).starts_with("ok"));
    assert!(e("V0", Op::Add(1.0)).starts_with("ok"));
    assert!(e("C1(Lser)", Op::Set(1e-9)).starts_with("ok"));
}

#[test]
fn points_on_demand_are_the_points_of_load() {
    let d = Dir::new("demand");
    for deck in [
        DECK.replace(".temp 30", ".step param Vref 1 5 1\n.step temp list 0 50"),
        // the draws of a point follow those of the points before it
        DECK.replace(".temp 30", ".step param k 1 9 1\n.param k=1 rr={mc(1k,0.1)}\nR8 out 0 {rr}\nR9 out 0 {gauss(5)+k*100}"),
    ] {
        let p = d.0.join("a.cir");
        std::fs::write(&p, &deck).expect("write");
        let all = load(&p, &FrontOptions::default()).expect("load");
        let mut s = d.source(&deck);
        let n = s.points().len();
        assert_eq!(n, all.circuits.len());
        let mut diags = s.diagnostics().clone();
        for i in 0..n {
            diags.absorb(s.circuit(i).1);
        }
        for i in [n - 1, 0, 3, 3, 1] {
            assert_eq!(s.circuit(i).0, *all.circuits[i], "point {i}");
        }
        let one = s.deck(Vec::new(), diags);
        assert_eq!(one.features, all.features);
        assert_eq!(one.render_diagnostics(), all.render_diagnostics());
    }
}

#[test]
fn the_catalogue_has_the_values_of_the_deck() {
    let d = Dir::new("cat");
    let cat = d.source(DECK).catalog();
    let a = cat
        .assign(&["L2", "M1(W)", "Q3(BF)", "x2.dm(n)", "temp", "Rx"])
        .expect("assign");
    let v: Vec<(Slot, Nominal)> = a.into_iter().map(|a| (a.slot, a.nominal)).collect();
    let n = Nominal::Num;
    assert_eq!(
        v,
        vec![
            (Slot::Param("rx".into()), n(2.5 * 1000.0 / 3.0)),
            (Slot::Temp, n(30.0)),
            (Slot::Main("l2".into()), n(5.0 * 1e-6)),
            (Slot::Copy("q3".into(), "bf".into()), n(100.0)),
            (Slot::Inst("m1".into(), "w".into()), n(9.999999999999999e-6)),
            (Slot::Model("x2.dm".into(), "n".into()), n(1.1)),
        ]
    );
}

/// Another part on the board is the deck with the other name on the card and a `.lib` card.
#[test]
fn a_swap_is_the_deck_with_the_name_typed_in() {
    let d = Dir::new("swap");
    let deck = "* t\nV1 a 0 1\nR1 a b 1k\nD1 b 0 d1 2\nQ1 a b 0 0 q1 area=3\nQ2 a b 0 q1 2\n\
        J1 a b 0 j1\nM1 a b 0 0 m1 W=2u L=1u\nM2 a b 0 v1\nS1 a b a 0 s1\nX1 a b box PARAMS: r=2\n\
        X2 a b box\n.model d1 D(IS=1e-15)\n.model q1 NPN(BF=50)\n.model j1 NJF(BETA=1m)\n\
        .model m1 NMOS(VTO=1)\n.model v1 VDMOS(VTO=2)\n.model s1 SW(VT=1)\n\
        .subckt box p q params: r=1\nR1 p q {r}\n.ends\n.op\n.end\n";
    std::fs::write(
        d.0.join("new.lib"),
        ".model d2 D(IS=1e-9)\n.model q2 PNP(BF=70)\n.model j2 PJF(BETA=2m)\n\
         .model m2 PMOS(VTO=-1)\n.model v2 VDMOS(VTO=3)\n.model s2 SW(VT=2)\n\
         .subckt big p q params: r=5\nR1 p q {r*3}\n.ends\n.subckt three p q s\n.ends\n\
         .model d1 D(IS=1e-15)\n",
    )
    .unwrap();
    let open = |text: &str, parts: &[(&str, &str)], file: &str| {
        std::fs::write(d.0.join("a.cir"), text).unwrap();
        let o = FrontOptions {
            swaps: Swaps {
                parts: (parts.iter())
                    .map(|(e, m)| Swap {
                        elem: e.to_string(),
                        model: m.to_string(),
                    })
                    .collect(),
                files: [file]
                    .iter()
                    .filter(|f| !f.is_empty())
                    .map(PathBuf::from)
                    .collect(),
                ..Swaps::default()
            },
            ..FrontOptions::default()
        };
        let mut s = Source::open(&d.0.join("a.cir"), &o).unwrap();
        let mut diags = s.diagnostics().clone();
        let c = s.circuit_with(0, &mut diags);
        let k = s.catalog();
        (c, diags, k)
    };
    for (part, from, to) in [
        ("d1", " d1 2", " D2 2"),
        ("Q1", "0 q1 area", "0 q2 area"),
        ("Q2", "b 0 q1 2", "b 0 q2 2"),
        ("J1", " j1\n", " j2\n"),
        ("M1", " m1 W", " m2 W"),
        ("M2", " v1\n", " v2\n"),
        ("S1", " s1\n", " s2\n"),
        ("X1", " box P", " big P"),
        ("X2", " box\n.m", " big\n.m"),
    ] {
        let new = to
            .split_whitespace()
            .find(|t| t.len() > 1 && *t != "0")
            .unwrap();
        assert_eq!(deck.matches(from).count(), 1, "{from}");
        let typed = deck.replace(from, to).replace(".op", ".lib new.lib\n.op");
        let (c, diags, cat) = open(deck, &[(part, new)], "new.lib");
        assert!(
            diags.worst() < Some(fs_front::Severity::Unsupported),
            "{part}: {:?}",
            diags.list
        );
        assert_eq!(physics(&c), physics(&d.circuits(&typed)[0]), "{part}");
        assert_ne!(physics(&c), physics(&d.circuits(deck)[0]), "{part}");
        if part == "d1" {
            let a = cat.assign(&["D1(IS)"]).unwrap();
            assert_eq!(a[0].nominal, Nominal::Num(1e-9));
        }
    }
    for (parts, file, want) in [
        (("d1", "d3"), "", "there is no model d3"),
        (("d1", "d2"), "no.lib", "not found: no.lib"),
        (("d1", "box"), "", "box is a subcircuit"),
        (("x1", "d1"), "", "no subcircuit d1"),
        (("x1", "three"), "new.lib", "nodes"),
        (("x1.r1", "d1"), "", "no such part"),
        (("r1", "d1"), "", "no model to exchange"),
        (("d1", "a b"), "", "not the name"),
    ] {
        let (_, diags, _) = open(deck, &[parts], file);
        let list = format!("{:?}", diags.list);
        assert!(
            diags.worst() >= Some(fs_front::Severity::Unsupported),
            "{parts:?}"
        );
        assert!(list.contains(want), "{parts:?}: {list}");
    }
    // a file that would change another part of the deck
    let other = deck.replace("d1 D(IS=1e-15)", "d1 D(IS=1e-14)");
    let (_, diags, _) = open(&other, &[("d1", "d2")], "new.lib");
    assert!(format!("{:?}", diags.list).contains("in the deck already"));
}

/// `.scale` on a place follows the part of the run; an open one has nothing to scale, neither in
/// the run nor in the deck that is written.
#[test]
fn a_scaled_place_may_be_open() {
    let d = Dir::new("scaled_place");
    let path = d.0.join("a.cir");
    let sub = "V1 a 0 1\nR1 a b 1k\n.subckt small p q\nC1 p q 1u\n.ends\n.subckt big p q\n\
        C1 p q 10u\n.ends\n.op\n.end\n";
    let list = ["big", "open", "small"];
    let place = |elem: &str| Place {
        elem: elem.into(),
        choices: list.iter().map(|c| c.to_string()).collect(),
    };
    let opts = FrontOptions {
        swaps: Swaps {
            places: vec![place("X7"), place("X8")],
            ..Swaps::default()
        },
        ..FrontOptions::default()
    };
    for (card, one, none) in [
        (".scale X7 C=0.5", "", ""),
        (".scale X7 X8 C=0.5", ".scale X8 C=0.5\n", ""),
        (".scale X* C=0.5", ".scale X* C=0.5\n", ""),
    ] {
        let line = |x: &str, k: usize| match list[k] {
            "open" => String::new(),
            p => format!("{x} b 0 {p}\n"),
        };
        let deck = |k: usize, l: usize, card: &str| {
            let (x7, x8) = (line("X7", k), line("X8", l));
            format!("* t\n{x7}{x8}{card}{sub}")
        };
        let own = deck(2, 2, &format!("{card}\n"));
        std::fs::write(&path, &own).unwrap();
        let mut s = Source::open(&path, &opts).unwrap();
        let cat = s.catalog();
        for (k, l, card) in [
            (0, 2, format!("{card}\n")),
            (1, 0, one.into()),
            (1, 1, none.into()),
        ] {
            let o = |x: &str, k: usize| Override {
                target: x.into(),
                op: Op::Set(k as f64),
            };
            let set = cat.resolve(&[o("X7", k), o("X8", l)]).unwrap();
            let want = physics(&d.circuits(&deck(k, l, &card))[0]);
            std::fs::write(&path, &own).unwrap();
            let (c, _) = s.run(&set, None);
            assert!(
                !c.has_errors(),
                "{card} {k} {l}: {}",
                c.render_diagnostics()
            );
            assert_eq!(physics(&c.circuits[0]), want, "{card} {k} {l}");
            let typed = typed::deck(&path, &opts, &set, &cat, "n").unwrap();
            let typed = String::from_utf8(typed).unwrap();
            assert_eq!(physics(&d.circuits(&typed)[0]), want, "{typed}");
        }
    }
}

/// A place takes the part a run names by its number: the same circuit as the deck with that part
/// typed on the X line, and none when it is open. Also as a deck written by [`typed::deck`].
#[test]
fn a_place_is_the_deck_with_the_part_typed_in() {
    let d = Dir::new("place");
    let deck = "* t\nV1 a 0 1\nR1 a b 1k\nX7 b 0 small\nX8 b 0 small\nC9 b 0 1u\nX3 b 0 box\n\
        .subckt small p q\nC1 p q 1u\n.ends\n.subckt box p q\nX7 p q small\n.ends\n.op\n.end\n";
    std::fs::write(
        d.0.join("parts.lib"),
        ".subckt big p q\nC1 p 1 10u\nR1 1 q 5m\n.ends\n.subckt any p q params: c=1u r=1m\n\
         C1 p 1 {c}\nR1 1 q {r}\n.ends\n.subckt three p q s\nR1 p q 1\nR2 q s 1\n.ends\n",
    )
    .unwrap();
    // 1 uF in series with 10 mOhm, as a one-port
    let mut s1p = String::from("# HZ S RI R 50\n");
    for f in [1e5, 3e5, 1e6, 3e6, 1e7] {
        let (re, im) = (0.01, -1.0 / (2.0 * std::f64::consts::PI * f * 1e-6));
        // (z - 50) / (z + 50)
        let (a, b, c) = (re - 50.0, im, re + 50.0);
        let n = c * c + im * im;
        s1p += &format!("{f:e} {} {}\n", (a * c + b * im) / n, (b * c - a * im) / n);
    }
    std::fs::write(d.0.join("p.s1p"), s1p).unwrap();
    let list = [
        "big",
        "open",
        "SMALL",
        "any c=3u r=2m",
        "p.s1p dc=open",
        "three",
    ];
    let options = |elem: &str, list: &[&str]| FrontOptions {
        swaps: Swaps {
            places: vec![Place {
                elem: elem.into(),
                choices: list.iter().map(|c| c.to_string()).collect(),
            }],
            files: vec![PathBuf::from("parts.lib")],
            ..Swaps::default()
        },
        ..FrontOptions::default()
    };
    let path = d.0.join("a.cir");
    let open = |text: &str, elem: &str, list: &[&str]| {
        std::fs::write(&path, text).unwrap();
        Source::open(&path, &options(elem, list)).unwrap()
    };
    let mut s = open(deck, "X7", &list);
    let cat = s.catalog();
    let a = cat.assign(&["x7"]).unwrap();
    assert_eq!(a[0].slot, Slot::Part("x7".into()));
    // the deck's own part is number 2 of the list
    assert_eq!(a[0].nominal, Nominal::Num(2.0));
    let set = |k: f64| {
        let o = Override {
            target: "X7".into(),
            op: Op::Set(k),
        };
        cat.resolve(&[o]).unwrap()
    };
    for (k, part) in list.iter().enumerate().take(5) {
        let line = match *part {
            "open" => String::new(),
            p => format!("X7 b 0 {p}\n"),
        };
        let text =
            (deck.replacen("X7 b 0 small\n", &line, 1)).replace(".op", ".lib parts.lib\n.op");
        let want = physics(&d.circuits(&text)[0]);
        std::fs::write(&path, deck).unwrap();
        let (c, applied) = s.run(&set(k as f64), None);
        assert!(!c.has_errors(), "{part}: {}", c.render_diagnostics());
        assert_eq!(applied[0].value, k as f64);
        assert_eq!(physics(&c.circuits[0]), want, "{part}");
        let typed = typed::deck(&path, &options("X7", &list), &set(k as f64), &cat, "n").unwrap();
        let typed = String::from_utf8(typed).unwrap();
        assert_eq!(physics(&d.circuits(&typed)[0]), want, "{typed}");
    }
    // another number of pins, a number that is not in the list
    for (k, want) in [(5.0, "nodes"), (6.0, "parts 0 to 5"), (0.5, "parts 0 to 5")] {
        let (c, _) = s.run(&set(k), None);
        assert!(c.has_errors(), "{k}");
        assert!(
            c.render_diagnostics().contains(want),
            "{}",
            c.render_diagnostics()
        );
    }
    let more = |x: &str| deck.replacen("X7 b 0 small", x, 1);
    for (text, elem, list, want) in [
        (deck.into(), "C9", &["big", "open"][..], "XC9 b 0 PART"),
        (deck.into(), "X3.X7", &["big", "open"], "top level"),
        (deck.into(), "V1", &["big", "open"], "an X line only"),
        (deck.into(), "X7", &["huge", "open"], "no subcircuit huge"),
        (deck.into(), "X7", &["big 0", "open"], "is not the name"),
        (deck.into(), "X7", &["any c={gauss(1)}", "open"], "random"),
        (
            more("X7 b 0 small m=3"),
            "X7",
            &["big", "open"],
            "`m=3` on its line",
        ),
        (more("X7 b 0 nothing"), "X7", &["big", "open"], "NODES PART"),
    ] {
        let s = open(&text, elem, list);
        let m = format!("{:?}", s.diagnostics().list);
        assert!(m.contains(want), "{want}: {m}");
    }
    // the words of the deck's own part are in the list
    let mut s = open(&more("X7 b 0 any c=3u  R=2m"), "X7", &list);
    assert_eq!(s.catalog().places, [("x7".to_string(), Some(3))]);
}
