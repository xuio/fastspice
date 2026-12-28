//! IBIS parts in a deck (`.ibis` card, X part) end to end on files
//! written by `fs_ibis::selfmade`: invented transistor drivers that are also simulated directly,
//! so every waveform has a reference that does not come from the IBIS code.

mod common;
use common::{Run, complex, interp, tmp_tag, try_run_text};
use fs_ibis::edges::Edge;
use fs_ibis::selfmade::{Contents, DT, Kind, Load, OdtForm, Toy, component, header, model};
use fs_out::plot::Plot;
use fs_spec::{OutputTimeout as _, fmax, fmin};
use std::path::PathBuf;

/// Column `name`, written as in a deck.
fn real<'a>(p: &'a Plot, name: &str) -> &'a [f64] {
    common::real(p, &name.to_lowercase())
}

/// A file in a directory of its own.
struct File(PathBuf);

impl File {
    fn new(text: &str) -> File {
        let d = std::env::temp_dir().join(format!("fs-e2e-ibisel-{}", tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("m.ibs"), text).unwrap();
        File(d)
    }

    /// One model `M` on pin 1.
    fn of(t: &Toy, o: &Contents) -> File {
        File::new(&fs_ibis::selfmade::file("M", t, o))
    }

    fn card(&self) -> String {
        format!(".ibis chip file=\"{}\"", self.0.join("m.ibs").display())
    }

    /// Runs `body` with the `.ibis` card in front of it.
    fn run(&self, body: &str) -> Run {
        self.try_run(body, &[]).unwrap_or_else(|e| panic!("{e}"))
    }

    fn try_run(&self, body: &str, args: &[&str]) -> Result<Run, String> {
        let deck = format!(
            "* ibis\n{}\n{body}\n.options plotwinsize=0\n.end\n",
            self.card()
        );
        try_run_text(
            "ibis",
            &deck,
            &[&["--raw-double", "--no-ltspice-lib"], args].concat(),
        )
    }

    /// The error text of a deck that must not run.
    fn refused(&self, body: &str) -> String {
        match self.try_run(body, &[]) {
            Ok(r) => panic!("runs: {body}\n{}", r.log),
            Err(e) => e,
        }
    }
}

impl Drop for File {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// Edges of a bit pattern with `ui` per bit, the first bit at 1 ns, as a PWL source whose
/// threshold crossings are exactly the starts (edges of 2 ps).
fn bits(ui: f64, pattern: &[u8]) -> (Vec<Edge>, String) {
    let mut e = vec![];
    let mut s = format!("PWL(0 {}", pattern[0]);
    for (k, w) in pattern.windows(2).enumerate() {
        if w[0] != w[1] {
            let start = 1e-9 + k as f64 * ui;
            e.push(Edge {
                start,
                rising: w[1] == 1,
            });
            s += &format!(" {:e} {} {:e} {}", start - 1e-12, w[0], start + 1e-12, w[1]);
        }
    }
    (e, s + ")")
}

/// Largest distance of `V(node)` from the reference as a part of the reference's swing.
fn distance(p: &Plot, node: &str, truth: &[f64]) -> f64 {
    let (x, y) = (p.x(), real(p, node));
    let mut worst = fs_testkit::Worst::new();
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for (i, v) in truth.iter().enumerate().step_by(5) {
        let t = i as f64 * DT;
        worst.add((interp(x, y, t) - v).abs(), t);
        (lo, hi) = (fmin(lo, *v), fmax(hi, *v));
    }
    worst.result(node, 100).0 / (hi - lo)
}

const SUPPLY: &str = "Vdd vdd 0 1.2\nVen en 0 1\n";

/// Single edges into the loads of the waveforms: four topologies.
#[test]
fn single_edges_are_those_of_the_driver() {
    for (t, limit) in [
        (Toy::cmos(), 0.01),
        (Toy::boost(), 0.02),
        (Toy::open_drain(), 0.01),
        (Toy::ecl(), 0.05),
    ] {
        let long = t.kind == Kind::OpenDrain;
        let o = Contents {
            length: if long { 5e-9 } else { 1.2e-9 },
            ..Contents::default()
        };
        let f = File::of(&t, &o);
        let (ui, end) = if long { (8e-9, 17e-9) } else { (2e-9, 5e-9) };
        let (edges, src) = bits(ui, &[0, 1, 0]);
        let ecl = t.kind == Kind::EclLike;
        let v = if ecl { t.vdd - 2.0 } else { t.vdd };
        let en = if ecl { "NC" } else { "en" };
        let r = f.run(&format!(
            "Vdd vdd 0 {}\nVen en 0 1\nVin in 0 {src}\nVt t 0 {v}\nR1 pad t 50\n\
             X1 pad in {en} NC vdd 0 chip model=M\n.tran 0 {end:e}",
            t.vdd
        ));
        let l = Load { r: 50.0, v, c: 0.0 };
        let truth = t.simulate(false, &edges, l, (end / DT) as usize);
        let d = distance(&r.plots[0], "V(pad)", &truth);
        println!("{:?}: {d:.5}, {} points", t.kind, r.plots[0].x().len());
        assert!(d < limit, "{:?}: {d}", t.kind);
    }
}

/// Bits shorter than the tables (silent error "the table starts again"): two topologies, a
/// resistive and a capacitive load.
#[test]
fn overlapping_edges_are_those_of_the_driver() {
    let pattern = [0, 1, 0, 1, 1, 0, 1, 0, 0, 1, 0];
    for (t, limit) in [(Toy::cmos(), 0.04), (Toy::boost(), 0.08)] {
        let f = File::of(&t, &Contents::default());
        for ui in [300e-12, 200e-12] {
            for c in [0.0, 1e-12] {
                let (edges, src) = bits(ui, &pattern);
                let end = 1e-9 + 10.0 * ui + 1.2e-9;
                let r = f.run(&format!(
                    "{SUPPLY}Vin in 0 {src}\nVt t 0 0.6\nR1 pad t 50\nC1 pad 0 {c:e}\n\
                     X1 pad in en NC vdd 0 chip model=M\n.tran 0 {end:e}"
                ));
                let l = Load { r: 50.0, v: 0.6, c };
                let truth = t.simulate(false, &edges, l, (end / DT) as usize);
                let d = distance(&r.plots[0], "V(pad)", &truth);
                println!("{:?} {ui:e} {c:e}: {d:.5}", t.kind);
                assert!(d < limit, "{:?} {ui:e} {c:e}: {d}", t.kind);
                assert!(!r.log.contains("ibis:overlap-limited") || t.kind == Kind::Boost);
            }
        }
    }
}

/// An edge is not lost when nothing in the circuit forces small steps: a slow ramp at the input
/// crosses its threshold inside a long step.
#[test]
fn slow_inputs_switch_at_the_crossing() {
    let f = File::of(&Toy::cmos(), &Contents::default());
    // crosses 0.5 V at 50.05 ns up and 150.05 ns down
    let r = f.run(&format!(
        "{SUPPLY}Vin in 0 PWL(0 0 100.1n 1 200.1n 0)\nR1 pad 0 50\n\
         X1 pad in en NC vdd 0 chip model=M\n.tran 0 200n"
    ));
    let up = 50.05e-9;
    let down = 150.1e-9;
    let l = Load {
        r: 50.0,
        v: 0.0,
        c: 0.0,
    };
    let p = &r.plots[0];
    for (at, rising) in [(up, true), (down, false)] {
        let e = [Edge { start: 0.0, rising }];
        let truth = Toy::cmos().simulate(!rising, &e, l, 1200);
        let mut worst = 0.0;
        for (i, v) in truth.iter().enumerate().step_by(5) {
            let got = interp(p.x(), real(p, "V(pad)"), at + i as f64 * DT);
            worst = fmax(worst, (got - v).abs());
        }
        println!("{rising}: {worst:.5} V, {} points", p.x().len());
        assert!(worst < 0.02, "{rising}: {worst}");
    }
    assert!(p.x().len() < 2000, "{} points", p.x().len());
}

/// Silent errors "submodel ignored" and "termination on while driving": the three ways to write a
/// termination act the same while receiving, and only the clamp form acts while driving.
#[test]
fn the_three_forms_of_a_termination() {
    let t = Toy::cmos();
    let with = |form| Contents {
        odt: Some((form, 50.0)),
        ..Contents::default()
    };
    let f = File::new(
        &[
            header("m.ibs"),
            component("CHIP", &["PLAIN"]),
            model("PLAIN", &t, &Contents::default()),
            model("TERM", &t, &with(OdtForm::InputModel)),
            model("SUB", &t, &with(OdtForm::Submodel)),
            model("CLAMP", &t, &with(OdtForm::Clamps)),
            "[End]\n".into(),
        ]
        .concat(),
    );
    let run = |part: &str, en: u8| {
        let r = f.run(&format!(
            "Vdd vdd 0 1.2\nVen en 0 {en}\nVin in 0 1\nVs s 0 PWL(0 1.2 1n 1.2 1.2n 0)\n\
             Rs s pad 50\nX1 pad in en rx vdd 0 chip {part}\n.tran 0 5n"
        ));
        let p = &r.plots[0];
        let end = real(p, "V(pad)").len() - 1;
        (
            real(p, "V(pad)")[0],
            real(p, "V(pad)")[end],
            real(p, "V(rx)")[0],
        )
    };
    for part in ["model=PLAIN odt=TERM", "model=SUB", "model=CLAMP"] {
        let (a, b, rx) = run(part, 0);
        // 50 ohm against 50 ohm to half the supply
        assert!(
            (a - 0.9).abs() < 1e-6 && (b - 0.3).abs() < 1e-6,
            "{part}: {a} {b}"
        );
        assert_eq!(rx, 1.0, "{part}");
    }
    let open = run("model=PLAIN", 0);
    assert!(
        (open.0 - 1.2).abs() < 1e-6 && open.1.abs() < 1e-6,
        "{open:?}"
    );
    // driving high against 0 V: with the termination of the clamp form the level is another one
    let on: Vec<f64> = [
        "model=PLAIN odt=TERM",
        "model=SUB",
        "model=CLAMP",
        "model=PLAIN",
    ]
    .map(|p| run(p, 1).1)
    .to_vec();
    assert!(
        (on[0] - on[3]).abs() < 1e-9 && (on[1] - on[3]).abs() < 1e-9,
        "{on:?}"
    );
    assert!((on[2] - on[3]).abs() > 0.01, "{on:?}");
}

/// Silent errors "min and max are sorted" and "corner values missing": each corner is the driver
/// of that corner, `.step` gives the same as single runs, and the card's corner is the default.
#[test]
fn corners() {
    let f = File::of(&Toy::cmos(), &Contents::default());
    let (edges, src) = bits(2e-9, &[0, 1, 0]);
    let mut single = vec![];
    for (k, c) in ["typ", "min", "max"].into_iter().enumerate() {
        let t = Toy::cmos().corner(k);
        let r = f.run(&format!(
            "Vdd vdd 0 {}\nVen en 0 1\nVin in 0 {src}\nR1 pad 0 50\n\
             X1 pad in en NC vdd 0 chip model=M corner={c}\n.tran 0 5n",
            t.vdd
        ));
        let l = Load {
            r: 50.0,
            v: 0.0,
            c: 0.0,
        };
        let d = distance(&r.plots[0], "V(pad)", &t.simulate(false, &edges, l, 5000));
        assert!(d < 0.01, "{c}: {d}");
        assert!(r.log.contains(&format!("corner {c}")), "{}", r.log);
        assert!(!r.log.contains("ibis:supply"), "{}", r.log);
        single.push(real(&r.plots[0], "V(pad)").to_vec());
    }
    let r = f.run(&format!(
        ".param k=0\n.step param k list 0 1 2\nVdd vdd 0 {{table(k,0,1.2,1,{},2,{})}}\n\
         Ven en 0 1\nVin in 0 {src}\nR1 pad 0 50\n\
         X1 pad in en NC vdd 0 chip model=M corner={{k}}\n.tran 0 5n",
        Toy::cmos().corner(1).vdd,
        Toy::cmos().corner(2).vdd
    ));
    assert_eq!(r.plots.len(), 3);
    for (p, s) in r.plots.iter().zip(&single) {
        assert_eq!(real(p, "V(pad)"), &s[..]);
    }
    let e = f.refused(&format!(
        "{SUPPLY}Vin in 0 1\nR1 pad 0 50\nX1 pad in en NC vdd 0 chip model=M corner=slow\n.op"
    ));
    assert!(e.contains("corner") || e.contains("slow"), "{e}");
}

/// `.op`, the first point of `.tran` and the bias of `.ac` are the same state, and the small-signal
/// conductance is the slope of the driver there.
#[test]
fn operating_point_and_small_signal() {
    let t = Toy::cmos();
    let f = File::of(&t, &Contents::default());
    for level in [0, 1] {
        let deck = format!(
            "{SUPPLY}Vin in 0 {level}\nVt t 0 0.6 AC 1\nR1 pad t 50\n\
             X1 pad in en rx vdd 0 chip model=M\n"
        );
        let op = f.run(&format!("{deck}.op"));
        let tr = f.run(&format!("{deck}.tran 0 1n"));
        let v = real(&op.plots[0], "V(pad)")[0];
        assert!((v - real(&tr.plots[0], "V(pad)")[0]).abs() < 1e-12);
        // nothing moves afterwards: the switches are exactly 0 and 1 at the start
        for w in real(&tr.plots[0], "V(pad)") {
            assert!((w - v).abs() < 1e-9, "{w} {v}");
        }
        // the reference: balance of the settled driver
        let l = Load {
            r: 50.0,
            v: 0.6,
            c: 0.0,
        };
        let want = t.simulate(level == 1, &[], l, 2)[0];
        assert!((v - want).abs() < 2e-3, "{level}: {v} {want}");
        let w = 2.0 * std::f64::consts::PI * 1e9;
        let ac = f.run(&format!("{deck}.ac list 1 1g"));
        let z = complex(&ac.plots[0], "v(pad)");
        let g = 1.0 / 50.0 / z[0].0 - 1.0 / 50.0;
        let slope = t.current(want, &t.settled(level == 1), t.vdd).1;
        assert!((g - slope).abs() < 0.05 * slope, "{level}: {g:e} {slope:e}");
        // y = g + 1/50 + jwC with C_comp
        let (re, im) = z[1];
        let y = -im / (re * re + im * im) / 50.0;
        assert!((y / w - t.c).abs() < 1e-3 * t.c, "{:e}", y / w);
        assert!(ac.log.contains("ibis:small-signal"), "{}", ac.log);
    }
}

/// The driver at a supply that is not that of the file: `[ISSO PU]`, `[ISSO PD]` give the strength,
/// and the deviation is reported.
#[test]
fn supply_droop() {
    let t = Toy::cmos();
    let f = File::of(
        &t,
        &Contents {
            isso: true,
            ..Contents::default()
        },
    );
    let plain = File::of(&t, &Contents::default());
    // the droop factor of the format is one number per supply voltage, taken with the full voltage
    // across the switch: right with the pad at the other supply, a better guess elsewhere
    for vdd in [1.2, 1.1, 1.0] {
        for (pad, limit) in [(0.0, 0.03), (0.5 * vdd, 0.15)] {
            let deck = format!(
                "Vdd vdd 0 {vdd}\nVen en 0 1\nVin in 0 1\nVt pad 0 {pad}\n\
                 X1 pad in en NC vdd 0 chip model=M\n.op"
            );
            let i = |f: &File| {
                let r = f.run(&deck);
                assert_eq!(r.log.contains("ibis:supply"), vdd != 1.2, "{}", r.log);
                real(&r.plots[0], "I(Vt)")[0]
            };
            let want = -t.current(pad, &t.settled(true), vdd).0;
            let (with, without) = (i(&f), i(&plain));
            println!("{vdd} {pad}: {want:e} {with:e} {without:e}");
            let e = (with - want).abs();
            assert!(e < limit * want.abs(), "{vdd}: {with} {want}");
            assert!(e <= 0.5 * (without - want).abs() || vdd == 1.2);
        }
    }
}

/// A start without operating point: the level of the source at t = 0 counts, and an edge inside
/// the very first step is an edge.
#[test]
fn start_with_uic() {
    let t = Toy::cmos();
    let f = File::of(&t, &Contents::default());
    let l = Load {
        r: 50.0,
        v: 0.0,
        c: 0.0,
    };
    for (src, start) in [
        ("PWL(0 0 1f 0 3f 1)", 2e-15),
        ("PWL(0 0 1n 0 1.002n 1)", 1.001e-9),
    ] {
        let r = f.run(&format!(
            "{SUPPLY}Vin in 0 {src}\nR1 pad 0 50\n\
             X1 pad in en NC vdd 0 chip model=M\n.tran 0 3n uic"
        ));
        let e = [Edge {
            start,
            rising: true,
        }];
        let d = distance(&r.plots[0], "V(pad)", &t.simulate(false, &e, l, 3000));
        assert!(d < 0.02, "{src}: {d}");
    }
}

/// The receiver: levels with hysteresis, `vref=`, and the time of a switching.
#[test]
fn receiver() {
    let f = File::of(&Toy::cmos(), &Contents::default());
    let run = |more: &str| {
        let r = f.run(&format!(
            "Vdd vdd 0 1.2\nVen en 0 0\nVin in 0 0\nVs pad 0 PWL(0 0 12n 1.2 24n 0)\n\
             X1 pad in en rx vdd 0 chip model=M {more}\n.tran 0 24n"
        ));
        let (t, v) = (r.plots[0].x().to_vec(), real(&r.plots[0], "V(rx)").to_vec());
        let half = fmax(v.iter().fold(0.0, |a, b| fmax(a, *b)) * 0.5, 0.1);
        let k: Vec<usize> = (1..t.len())
            .filter(|&k| (v[k] > half) != (v[k - 1] > half))
            .collect();
        assert_eq!(k.len(), 2, "{more}");
        (t[k[0]], t[k[1]], 2.0 * half)
    };
    // 0.7 and 0.3 of 1.2 V on a ramp of 0.1 V/ns
    let (a, b, h) = run("");
    assert!(
        (a - 8.4e-9).abs() < 2e-11 && (b - 20.4e-9).abs() < 2e-11,
        "{a:e} {b:e}"
    );
    assert_eq!(h, 1.0);
    let (a, b, h) = run("vref=0.5 vlogic=2");
    assert!(
        (a - 5e-9).abs() < 2e-11 && (b - 19e-9).abs() < 2e-11,
        "{a:e} {b:e}"
    );
    assert_eq!(h, 2.0);
}

/// The package values of the pin are the same circuit as written out by hand.
#[test]
fn package() {
    let f = File::of(&Toy::cmos(), &Contents::default());
    let (_, src) = bits(2e-9, &[0, 1, 0]);
    let base = format!("{SUPPLY}Vin in 0 {src}\nR1 pad 0 50\n");
    let own = f.run(&format!(
        "{base}X1 pad in en NC vdd 0 chip pin=1\n.tran 0 5n"
    ));
    assert!(
        own.log.contains("from [Pin], what is missing"),
        "{}",
        own.log
    );
    let hand = f.run(&format!(
        "{base}C2 pad 0 0.3p\nL2 pad die 1.1n Rser=0.15\n\
         X1 die in en NC vdd 0 chip pin=1 pkg=none\n.tran 0 5n"
    ));
    let (a, b) = (&own.plots[0], &hand.plots[0]);
    for (x, y) in [("V(pad)", "V(pad)"), ("V(x1.die)", "V(die)")] {
        let mut worst = 0.0;
        for (t, v) in a.x().iter().zip(real(a, x)) {
            worst = fmax(worst, (interp(b.x(), real(b, y), *t) - v).abs());
        }
        assert!(worst < 2e-3, "{x}: {worst}");
    }
    // min corner of [Package] with the typical buffer
    let r = f.run(&format!(
        "{base}X1 pad in en NC vdd 0 chip pin=1 pkg_corner=min\n.op"
    ));
    assert!(r.log.contains("C 2.0000e-13"), "{}", r.log);
}

/// `supply=file` is the ideal supply of the corner.
#[test]
fn supply_of_the_file() {
    let f = File::of(&Toy::cmos(), &Contents::default());
    let (_, src) = bits(2e-9, &[0, 1, 0]);
    let v = |part: &str, more: &str| {
        let r = f.run(&format!(
            "{more}Ven en 0 1\nVin in 0 {src}\nR1 pad 0 50\nX1 pad in en NC {part}\n.tran 0 5n"
        ));
        real(&r.plots[0], "V(pad)").to_vec()
    };
    let a = v("NC NC chip model=M supply=file corner=max", "");
    let b = v("vdd 0 chip model=M corner=max", "Vdd vdd 0 1.26\n");
    assert_eq!(a.len(), b.len());
    for (a, b) in a.iter().zip(&b) {
        assert!((a - b).abs() < 1e-9);
    }
}

/// Currents of the pins add up to zero with `C_comp` and package, and the supply delivers what the
/// load takes.
#[test]
fn currents_of_the_pins() {
    let f = File::of(&Toy::cmos(), &Contents::default());
    let r = f.run(&format!(
        "{SUPPLY}Vin in 0 1\nVs pad 0 0.6\nX1 pad in en NC vdd 0 chip model=M\n.op"
    ));
    let p = &r.plots[0];
    let i = |n: &str| real(p, n)[0];
    // the source at the pad takes the current that the supply gives
    assert!(
        (i("I(Vs)") + i("I(Vdd)")).abs() < 1e-9 && i("I(Vs)") > 1e-3,
        "{:?}",
        p.names
    );
}

/// What the deck has to say, or gets wrong, is an error that names the way out. Among them the
/// silent errors "first entry of a selector" and "package left out".
#[test]
fn nothing_is_assumed() {
    let (t, o) = (Toy::cmos(), Contents::default());
    let f = File::new(
        &[
            header("m.ibs"),
            component("CHIP", &["A", "sel", "OPEN"]),
            model("A", &t, &o),
            model("B", &t, &o),
            model(
                "TERM",
                &t,
                &Contents {
                    odt: Some((OdtForm::InputModel, 50.0)),
                    ..o
                },
            ),
            "[Model Selector] sel\nA 40 ohm\nB 34 ohm\n[End]\n".into(),
        ]
        .concat(),
    );
    let base = "Vdd vdd 0 1.2\nVen en 0 1\nVin in 0 0\nR1 pad 0 50\n";
    for (part, says) in [
        ("X1 pad in en NC vdd 0 chip pin=2", "choose one: A, B"),
        (
            "X1 pad in en NC vdd 0 chip pin=2 select=C",
            "no choice in selector sel",
        ),
        ("X1 pad in en NC vdd 0 chip pin=3", "no model OPEN"),
        ("X1 pad in en NC vdd 0 chip pin=V1", "no buffer"),
        ("X1 pad in en NC vdd 0 chip pin=77", "no pin 77"),
        ("X1 pad in en NC vdd 0 chip", "neither a pin nor a model"),
        ("X1 pad in en NC vdd 0 chip pin=1 model=A", "not both"),
        (
            "X1 pad in en NC vdd 0 chip model=A pkg=pin",
            "has no package",
        ),
        (
            "X1 pad in en NC vdd 0 chip pin=1 pkg=model",
            "[Package Model]",
        ),
        ("X1 pad in en NC vdd chip model=A", "six nodes"),
        ("X1 pad NC en NC vdd 0 chip model=A", "in is not connected"),
        ("X1 pad in NC NC vdd 0 chip model=A", "en is not connected"),
        (
            "X1 pad in en NC NC 0 chip model=A",
            "supply is not connected",
        ),
        (
            "X1 pad in en NC vdd 0 chip model=A supply=file",
            "supply pin must be NC",
        ),
        (
            "X1 pad in en NC vdd 0 chip model=A drive=2",
            "unknown parameter drive=",
        ),
        ("X1 pad in en NC vdd 0 chip model=A odt=XX", "XX"),
        ("X1 pad in en NC vdd 0 chip model=A c_comp=-1p", "c_comp="),
        (
            "X1 pad in en NC vdd 0 chip model=A m=2",
            "unknown parameter m=",
        ),
    ] {
        let e = f.refused(&format!("{base}{part}\n.op"));
        assert!(e.contains(says), "{part}: {e}");
        assert!(e.to_lowercase().contains("x1"), "{part}: {e}");
    }
    let e = f.refused(&format!(
        "{base}.ibis other file=\"nothing.ibs\"\nX1 pad in en NC vdd 0 chip model=A\n.op"
    ));
    assert!(e.contains("nothing.ibs") && e.contains("not found"), "{e}");
    let e = f.refused(&format!("{base}{}\n.op", f.card()));
    assert!(e.contains("used twice"), "{e}");
    // a pin that the model does not have
    let r = f.run("Vdd vdd 0 1.2\nR1 pad 0 50\nX1 pad NC NC rx vdd 0 chip model=TERM\n.op");
    assert!((real(&r.plots[0], "V(pad)")[0] - 0.3).abs() < 1e-6);
}

/// Contents that would change the waveforms and are not simulated stop the run; those that only
/// miss a supply current are said.
#[test]
fn unsupported_contents() {
    let t = Toy::cmos();
    let good = fs_ibis::selfmade::file("M", &t, &Contents::default());
    let deck = format!("{SUPPLY}Vin in 0 0\nR1 pad 0 50\nX1 pad in en NC vdd 0 chip pin=1\n.op");
    for (add, says) in [
        ("[Driver Schedule]\nX 0 NA 0 NA\n", "Driver Schedule"),
        (
            "[External Model]\nLanguage SPICE\n[End External Model]\n",
            "External Model",
        ),
        ("[Add Submodel]\nhold All\n", "fall-back"),
    ] {
        let mut s = good.replace("[Ramp]", &format!("{add}[Ramp]"));
        if add.contains("hold") {
            let sub = "[Submodel] hold\nSubmodel_type Fall_back\n[Pulldown]\n-1 -1m NA NA\n2 2m NA NA\n\
                       [Pullup]\n-1 1m NA NA\n2 -2m NA NA\n[Ramp]\ndV/dt_r 1/1n NA NA\ndV/dt_f 1/1n NA NA\n";
            s = s.replace("[End]\n", &format!("{sub}[End]\n"));
        }
        let e = File::new(&s).refused(&deck);
        assert!(e.contains(&says.to_lowercase()), "{says}: {e}");
    }
    let composite = File::of(
        &t,
        &Contents {
            composite: true,
            ..Contents::default()
        },
    );
    assert!(composite.run(&deck).log.contains("ibis:composite-current"));
}

/// A name that is a subcircuit and an `.ibis` or `.snp` card, or both cards, is an error that names
/// both places: neither is taken silently.
#[test]
fn a_name_with_two_meanings_is_refused() {
    let f = File::of(&Toy::cmos(), &Contents::default());
    std::fs::write(
        f.0.join("n.s1p"),
        "# HZ S RI R 50\n0 0 0\n1e9 0 0\n2e9 0 0\n3e9 0 0\n4e9 0 0\n5e9 0 0\n",
    )
    .unwrap();
    let snp = format!(".snp chip \"{}\"\n", f.0.join("n.s1p").display());
    let sub = |name: &str| format!(".subckt {name} a b\nR1 a b 50\n.ends\n");
    let part = "X1 pad in en NC vdd 0 chip model=M";
    let base = format!("{SUPPLY}Vin in 0 0\nR1 pad 0 50\n");
    let e = f.refused(&format!("{base}{}{part}\n.op", sub("CHIP")));
    let both = |e: &str, a: &str, b: &str| {
        assert!(
            e.contains(a) && e.contains(b) && e.contains("rename the card"),
            "{e}"
        );
        assert!(e.matches(".net:").count() >= 2, "both places: {e}");
    };
    both(&e, "a subcircuit", "an .ibis card");
    let e = f.refused(&format!("{base}{snp}{part}\n.op"));
    both(&e, "an S-parameter block", "an .ibis card");
    // a name of its own, or a name that no X line uses, is no conflict
    f.run(&format!("{base}{}{part}\n.op", sub("other")));
    f.run(&format!("{base}{}{snp}R2 pad 0 1k\n.op", sub("chip")));
    // without an .ibis card
    let run = |deck: &str| {
        try_run_text(
            "snpname",
            &format!("* t\n{deck}\n.op\n.end\n"),
            &["--no-ltspice-lib"],
        )
    };
    let one = format!("V1 a 0 1\n{snp}X1 a 0 chip\n");
    if let Err(e) = run(&one) {
        panic!("{e}");
    }
    let e = run(&format!("{one}{}", sub("chip")))
        .err()
        .expect("refused");
    both(&e, "a subcircuit", "an S-parameter block");
}

/// Contradictions inside the file reach the log of the run (silent errors "end levels against the
/// I/V tables", "V_fixture of the corners missing").
#[test]
fn findings_of_the_file_are_in_the_log() {
    let s = fs_ibis::selfmade::file("M", &Toy::cmos(), &Contents::default());
    let deck = |c: &str| {
        format!(
            "Vdd vdd 0 1.14\nVen en 0 1\nVin in 0 0\nR1 pad 0 50\n\
             X1 pad in en NC vdd 0 chip model=M corner={c}\n.op"
        )
    };
    let good = File::new(&s).run(&deck("min"));
    assert!(!good.log.contains("ibis:fixture-corner"), "{}", good.log);
    let cut: String = s
        .lines()
        .filter(|l| !l.starts_with("V_fixture_m"))
        .map(|l| format!("{l}\n"))
        .collect();
    let bad = File::new(&cut).run(&deck("min"));
    assert!(bad.log.contains("ibis:fixture-corner"), "{}", bad.log);
}

/// Both engines and all tiers in lockstep, bit for bit.
#[test]
fn reference_and_fast_engine_agree() {
    let f = File::of(
        &Toy::boost(),
        &Contents {
            isso: true,
            odt: Some((OdtForm::Submodel, 60.0)),
            ..Contents::default()
        },
    );
    let (_, src) = bits(250e-12, &[0, 1, 0, 1, 1, 0, 1]);
    let link = format!(
        "Vs s 0 1.2\nLs s vdd 0.2n Rser=5m\nCs vdd 0 100p Rser=10m\nVen en 0 1\nVoff off 0 0\n\
         Vin in 0 {src}\nX1 pad in en NC vdd 0 chip pin=1\nT1 pad 0 far 0 Td=0.4n Z0=50\n\
         X2 far off off rx vdd 0 chip pin=1\nRl rx 0 1meg\n"
    );
    for a in [".op", ".tran 0 4n", ".tran 0 4n uic", ".ac dec 5 1meg 10g"] {
        f.try_run(&format!("{link}{a}"), &["--mode", "check"])
            .unwrap_or_else(|e| panic!("{a}: {e}"));
    }
}

/// The example of the user guide. Its file is the text `fs_ibis::selfmade` writes (after a change
/// there: `FS_IBIS_BLESS=1`), and the eye at the receiver is open in all corners, smallest in the
/// slow one.
#[test]
fn example_link() {
    let o = Contents {
        odt: Some((OdtForm::Submodel, 50.0)),
        row: 20e-12,
        input: [0.45, 0.55],
        ..Contents::default()
    };
    let text = [
        header("link.ibs"),
        component("DEMO", &["DQ_40"]),
        model("DQ_40", &Toy::cmos(), &o),
        "[End]\n".into(),
    ]
    .concat();
    let dir = common::root().join("tests/decks/ibis");
    if std::env::var_os("FS_IBIS_BLESS").is_some() {
        std::fs::write(dir.join("link.ibs"), &text).unwrap();
    }
    if !dir.is_dir() {
        return; // no tests/ tree in this workspace
    }
    let is = std::fs::read_to_string(dir.join("link.ibs")).unwrap();
    assert!(
        is.replace("\r\n", "\n") == text,
        "link.ibs is not what selfmade writes"
    );
    let (code, out, err) = fastspice(&[
        "analyze",
        "eye",
        dir.join("link.net").to_str().unwrap(),
        "V(x2.die)",
        "--freq",
        "1.6g",
        "--from",
        "5n",
        "--json",
        "--no-ltspice-lib",
    ]);
    assert_eq!(code, 0, "{err}");
    let j: serde_json::Value = serde_json::from_str(&out).unwrap();
    let h: Vec<f64> = (j["runs"].as_array().unwrap().iter())
        .map(|r| r["signals"][0]["opening"]["height"].as_f64().unwrap())
        .collect();
    println!("eye heights {h:?}");
    assert_eq!(h.len(), 3);
    assert!(h[1] > 0.1 && h[1] < h[0] && h[0] < h[2], "{h:?}");
}

/// The receiver of the example takes every bit in every corner, and no bit is close to its levels.
#[test]
fn example_link_bits() {
    let deck = common::root().join("tests/decks/ibis/link.net");
    if !deck.is_file() {
        return; // no tests/ tree in this workspace
    }
    let file = deck.with_file_name("link.ibs");
    let text = (std::fs::read_to_string(&deck).unwrap())
        .replace("\"link.ibs\"", &format!("\"{}\"", file.display()));
    let r = try_run_text("bits", &text, &["--raw-double", "--no-ltspice-lib"]);
    let r = r.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(r.plots.len(), 3);
    for p in &r.plots {
        let (sent, got, v) = (real(p, "V(bit)"), real(p, "V(rx)"), real(p, "V(x2.die)"));
        let edges = |x: &[f64]| -> Vec<f64> {
            let up = |i: usize| x[i] > 0.5;
            let at = (1..x.len()).filter(|&i| up(i) != up(i - 1));
            at.map(|i| p.x()[i]).collect()
        };
        // each edge arrives once, after driver and line; the last ones after the end of the run
        let (sent, received) = (edges(sent), edges(got));
        let due = sent.iter().filter(|t| **t < 78.5e-9).count();
        assert!(received.len() >= due, "{} of {due}", received.len());
        for (s, r) in sent.iter().zip(&received) {
            assert!((0.5e-9..1.3e-9).contains(&(r - s)), "{s:e} {r:e}");
        }
        // the peak of the pad while the receiver says 1 (0)
        let (mut peak, mut least) = (0.6_f64, f64::INFINITY);
        for i in 1..v.len() {
            if (got[i] > 0.5) != (got[i - 1] > 0.5) {
                if peak != 0.6 && p.x()[i] > 5e-9 {
                    let level = if got[i - 1] > 0.5 { 0.66 } else { 0.54 };
                    least = fs_spec::fmin(least, (peak - level).abs());
                }
                peak = v[i];
            }
            peak = if got[i] > 0.5 {
                fs_spec::fmax(peak, v[i])
            } else {
                fs_spec::fmin(peak, v[i])
            };
        }
        println!("margin {least:.3} V");
        assert!(least > 0.05, "{least}");
    }
}

fn fastspice(args: &[&str]) -> (i32, String, String) {
    let out = std::process::Command::new(fs_spec::bin_exe!("fastspice"))
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// The include list for other machines contains the file.
#[test]
fn the_file_travels_with_the_deck() {
    let f = File::of(&Toy::cmos(), &Contents::default());
    let deck = f.0.join("d.net");
    std::fs::write(
        &deck,
        "* d\n.ibis chip file=\"m.ibs\"\nR1 a 0 1\n.op\n.end\n",
    )
    .unwrap();
    let i = fs_front::input_files(&deck, &fs_front::FrontOptions::default()).unwrap();
    assert!(
        i.opened.iter().any(|(p, _)| p.ends_with("m.ibs")),
        "{:?}",
        i.opened
    );
}

/// The current of the supply pin with `[Composite Current]`: the charge of the pre-driver arrives,
/// the pad sees nothing of it, and the start of the transient is the operating point.
#[test]
fn supply_current_of_the_predriver() {
    let t = Toy::cmos().with_predriver();
    let o = |composite| Contents {
        composite,
        ..Contents::default()
    };
    let ui = 0.3e-9;
    let pattern = [0, 1, 0, 1, 1, 0, 1, 0, 0, 1, 0];
    let (edges, src) = bits(ui, &pattern);
    let end = 5e-9;
    let body = format!(
        "{SUPPLY}Vin in 0 {src}\nVt t 0 0.6\nR1 pad t 50\nX1 pad in en NC vdd 0 chip model=M\n\
         .tran 0 {end:e} 0 10p"
    );
    let l = Load {
        r: 50.0,
        v: 0.6,
        c: 0.0,
    };
    let n = (end / DT) as usize;
    let pad = t.simulate(false, &edges, l, n);
    let truth = t.supply_current(&pad, &t.gates(false, &edges, n));
    let error = |r: &Run| {
        let p = &r.plots[0];
        let (x, i) = (p.x(), real(p, "I(Vdd)"));
        let (mut q, mut worst) = (0.0f64, 0.0);
        for (k, want) in truth.iter().enumerate() {
            q += -interp(x, i, k as f64 * DT) - want;
            worst = fmax(worst, q.abs());
        }
        worst / truth.iter().sum::<f64>()
    };
    let f = File::of(&t, &o(true));
    let (with, without) = (f.run(&body), File::of(&t, &o(false)).run(&body));
    let (a, b) = (error(&with), error(&without));
    println!(
        "charge error {a:.4}, without the table {b:.4}; {} and {} points",
        with.plots[0].x().len(),
        without.plots[0].x().len()
    );
    assert!(a < 0.03 && b > 0.3, "{a} {b}");
    let d = distance(&with.plots[0], "V(pad)", &pad);
    assert!(d < 0.04, "{d}");
    // what the supply gives beyond the pad current leaves at the ground pin
    let p = &with.plots[0];
    let last = |n: &str| *real(p, n).last().unwrap();
    let sum = last("I1(X1)") + last("I5(X1)") + last("I6(X1)");
    assert!(sum.abs() < 1e-9, "{sum}");
    let op = f.run(&body.replace(&format!(".tran 0 {end:e} 0 10p"), ".op"));
    let (a, b) = (real(&op.plots[0], "I(Vdd)")[0], real(p, "I(Vdd)")[0]);
    assert!(a == b && (a + 1e-3).abs() < 1e-5, "{a} {b}");
    // the driver is off: no current
    let off = f.run(
        &body
            .replace("Ven en 0 1", "Ven en 0 0")
            .replace(&format!(".tran 0 {end:e} 0 10p"), ".op"),
    );
    assert!(real(&off.plots[0], "I(Vdd)")[0].abs() < 1e-9);
    // switched off at 2 ns and on at 4 ns with a low input: the current goes and comes back
    let r = f.run(
        "Vdd vdd 0 1.2\nVen en 0 PWL(0 1 2n 1 2.001n 0 4n 0 4.001n 1)\nVin in 0 0\nVt t 0 0.6\n\
         R1 pad t 50\nX1 pad in en NC vdd 0 chip model=M\n.tran 0 6n 0 10p",
    );
    let p = &r.plots[0];
    let i = |t: f64| interp(p.x(), real(p, "I(Vdd)"), t);
    assert!(i(3.9e-9).abs() < 1e-7, "{}", i(3.9e-9));
    for t in [1.9e-9, 5.9e-9] {
        assert!((i(t) - i(0.0)).abs() < 1e-7, "{t:e}: {} {}", i(t), i(0.0));
    }
}

/// `[Define Package Model] P` for the pins 1, 2, 3 of a self-made component: full matrices.
fn package_model(r: [f64; 9], l: [f64; 9], c: [f64; 9]) -> String {
    let mut s = "[Define Package Model] P\n[Description] invented\n[Number Of Pins] 3\n\
                 [Pin Numbers]\n1\n2\n3\n[Model Data]\n"
        .to_string();
    for (name, m) in [("Resistance", r), ("Inductance", l), ("Capacitance", c)] {
        s += &format!("[{name} Matrix] Full_matrix\n");
        for i in 0..3 {
            let row: Vec<String> = (i..3).map(|j| format!("{:e}", m[3 * i + j])).collect();
            s += &format!("[Row] {}\n{}\n", i + 1, row.join(" "));
        }
    }
    s + "[End Model Data]\n[End Package Model]\n"
}

/// A file with three equal drivers and the package model `pkg` (empty: in another file).
fn packaged(t: &Toy, pkg: &str) -> String {
    let c = component("TOY", &["M"; 3]);
    format!(
        "{}{}{}{pkg}[End]\n",
        header("m.ibs"),
        c.replace("[Pin] ", "[Package Model] P\n[Pin] "),
        model("M", t, &Contents::default())
    )
}

const R3: [f64; 9] = [0.3, 0.05, 0.0, 0.05, 0.3, 0.0, 0.0, 0.0, 0.2];
const L3: [f64; 9] = [3e-9, 1.2e-9, 3e-10, 1.2e-9, 3e-9, 0.0, 3e-10, 0.0, 2e-9];
const C3: [f64; 9] = [
    1e-12, -3e-13, -1e-13, -3e-13, 1e-12, 0.0, -1e-13, 0.0, 8e-13,
];

/// Two coupled pins with both drivers off against the closed form: equal sources see `L + M`,
/// `C11 + C12`, `R + R12`, opposite ones the differences.
#[test]
fn coupled_package_in_even_and_odd_mode() {
    let t = Toy::cmos();
    let f = File::new(&packaged(&t, &package_model(R3, L3, C3)));
    for sign in [1.0, -1.0] {
        let r = f.run(&format!(
            "Vdd vdd 0 1.2\nVen en 0 0\nVin in 0 0\nVa a 0 0.6 AC 1\nVb b 0 0.6 AC {sign}\n\
             R1 a pa 50\nR2 b pb 50\n\
             X1 pa in en NC vdd 0 chip pin=1\nX2 pb in en NC vdd 0 chip pin=2\n\
             .ac dec 5 100meg 20g"
        ));
        assert!(
            r.log
                .contains("x1 (pin 1), x2 (pin 2) are pins of one chip"),
            "{}",
            r.log
        );
        let p = &r.plots[0];
        let (r0, l, c) = (
            R3[0] + sign * R3[1],
            L3[0] + sign * L3[1],
            C3[0] + sign * C3[1],
        );
        let freq: Vec<f64> = complex(p, "frequency").iter().map(|f| f.0).collect();
        assert!(freq.len() > 10);
        for (node, s) in [("v(pa)", 1.0), ("v(pb)", sign)] {
            for (f, got) in freq.iter().zip(complex(p, node)) {
                let w = 2.0 * std::f64::consts::PI * f;
                // series branch and the die capacitance, then the pin
                let x = w * l - 1.0 / (w * t.c);
                let d = r0 * r0 + x * x;
                let (g, b) = (r0 / d, w * c - x / d);
                let (re, im) = (1.0 + 50.0 * g, 50.0 * b);
                let m = re * re + im * im;
                let (a, z) = (s * re / m, -s * im / m);
                let e = fmax((got.0 - a).abs(), (got.1 - z).abs());
                // gmin of the switched-off driver is all that the closed form leaves out
                assert!(e < 1e-8, "{node} {sign} {f:e}: {got:?} {a} {z}");
            }
        }
    }
}

/// Without couplings the package model is the simple package, bit for bit.
#[test]
fn diagonal_package_is_the_simple_one() {
    let d = |a: f64| [a, 0.0, 0.0, 0.0, a, 0.0, 0.0, 0.0, a];
    let f = File::new(&packaged(
        &Toy::cmos(),
        &package_model(d(0.15), d(1.1e-9), d(3e-13)),
    ));
    let (_, src) = bits(0.4e-9, &[0, 1, 0, 1, 1]);
    let deck = |x: &str| {
        format!(
            "{SUPPLY}Vin in 0 {src}\nR1 pa 0 50\nR2 pb 0 50\n\
             X1 pa in en NC vdd 0 chip pin=1 {x}\nX2 pb in en NC vdd 0 chip pin=2 {x}\n.tran 0 4n"
        )
    };
    let (a, b) = (f.run(&deck("")), f.run(&deck("pkg=pin")));
    assert!(a.log.contains("Define Package Model"), "{}", a.log);
    let (a, b) = (&a.plots[0], &b.plots[0]);
    assert_eq!(a.x(), b.x());
    for v in ["V(pa)", "V(pb)", "V(x1.die)", "I(R1)"] {
        assert_eq!(real(a, v), real(b, v), "{v}");
    }
}

/// A quiet pin next to a switching one: only the coupled package disturbs it. The matrices may
/// stand in a `.pkg` file of the same directory, which travels with the deck.
#[test]
fn crosstalk_and_pkg_file() {
    let t = Toy::cmos();
    let pkg = package_model(R3, L3, C3);
    let (_, src) = bits(1e-9, &[0, 1, 0]);
    let body = |x: &str| {
        format!(
            "{SUPPLY}Vin in 0 {src}\nRa pa 0 50\nRb pb 0 50\n\
             X1 pa in en NC vdd 0 chip pin=1 {x}\nX2 pb 0 en NC vdd 0 chip pin=2 {x}\n.tran 0 4n"
        )
    };
    let noise = |r: &Run| {
        let v = real(&r.plots[0], "V(pb)");
        let start = v[0];
        v.iter().fold(0.0, |m, v| fmax(m, (v - start).abs()))
    };
    let one = File::new(&packaged(&t, &pkg));
    let a = one.run(&body(""));
    let quiet = one.run(&body("pkg=pin"));
    assert!(noise(&a) > 0.01, "{}", noise(&a));
    assert!(noise(&quiet) < 1e-6, "{}", noise(&quiet));
    // pin 3 couples to pin 1 and has no part
    assert!(a.log.contains("1 other pins couple to them"), "{}", a.log);

    let two = File::new(&packaged(&t, ""));
    let e = two.refused(&body(""));
    assert!(e.contains("nor in a .pkg file next to it"), "{e}");
    std::fs::write(
        two.0.join("other.pkg"),
        format!("{}[End]\n", header("other.pkg")),
    )
    .unwrap();
    std::fs::write(two.0.join("notes.pkg"), "no IBIS file").unwrap();
    std::fs::write(
        two.0.join("p.pkg"),
        format!("{}{pkg}[End]\n", header("p.pkg")),
    )
    .unwrap();
    let b = two.run(&body(""));
    assert!(b.log.contains("p.pkg"), "{}", b.log);
    assert_eq!(real(&a.plots[0], "V(pb)"), real(&b.plots[0], "V(pb)"));
    let deck = two.0.join("d.net");
    std::fs::write(
        &deck,
        "* d\n.ibis chip file=\"m.ibs\"\nR1 a 0 1\n.op\n.end\n",
    )
    .unwrap();
    let i = fs_front::input_files(&deck, &fs_front::FrontOptions::default()).unwrap();
    assert!(
        i.opened.iter().any(|(p, _)| p.ends_with("p.pkg")),
        "{:?}",
        i.opened
    );
}

/// What belongs to one chip, and what is refused.
#[test]
fn parts_of_a_coupled_package() {
    let t = Toy::cmos();
    let f = File::new(&packaged(&t, &package_model(R3, L3, C3)));
    let x = |a: &str, b: &str| {
        format!(
            "{SUPPLY}Vin in 0 0\nR1 pa 0 50\nR2 pb 0 50\n\
             X1 pa in en NC vdd 0 chip {a}\nX2 pb in en NC vdd 0 {b}\n.op"
        )
    };
    let e = f.refused(&x("pin=1", "chip pin=1"));
    assert!(e.contains("both pin 1") && e.contains(".ibis line"), "{e}");
    // two chips from one file: two cards
    let second = f.card().replace(".ibis chip", ".ibis other");
    let r = f.run(&format!("{second}\n{}", x("pin=1", "other pin=1")));
    let alone = "is the only pin of this chip with a part";
    assert_eq!(r.log.matches(alone).count(), 2, "{}", r.log);
    // an instance of a subcircuit is a chip of its own
    let r = f.run(&format!(
        "{SUPPLY}Vin in 0 0\nR1 pa 0 50\nR2 pb 0 50\n\
         .subckt u a b in en vdd\nX1 a in en NC vdd 0 chip pin=1\nX2 b in en NC vdd 0 chip pin=2\n\
         .ends\nXa pa pb in en vdd u\nXb pb pa in en vdd u\n.op"
    ));
    assert_eq!(
        r.log.matches("are pins of one chip").count(),
        2,
        "{}",
        r.log
    );

    let mut l = L3;
    (l[1], l[3]) = (3.1e-9, 3.1e-9);
    let f = File::new(&packaged(&t, &package_model(R3, l, C3)));
    let e = f.refused(&x("pin=1", "chip pin=2"));
    assert!(e.contains("not positive definite"), "{e}");
    let mut c = C3;
    (c[1], c[3]) = (-1.1e-12, -1.1e-12);
    let f = File::new(&packaged(&t, &package_model(R3, L3, c)));
    let e = f.refused(&x("pin=1", "chip pin=2"));
    assert!(e.contains("negative capacitance to ground"), "{e}");
}

/// The coupled package and the supply current in both engines and all tiers, bit for bit.
#[test]
fn package_and_supply_current_in_both_engines() {
    let t = Toy::cmos().with_predriver();
    let o = Contents {
        composite: true,
        isso: true,
        ..Contents::default()
    };
    let text = packaged(&t, &package_model(R3, L3, C3));
    let plain = model("M", &t, &Contents::default());
    let f = File::new(&text.replace(&plain, &model("M", &t, &o)));
    let (_, src) = bits(250e-12, &[0, 1, 0, 1, 1, 0, 1]);
    let link = format!(
        "Vs s 0 1.2\nLs s vdd 0.2n Rser=5m\nCs vdd 0 100p Rser=10m\nVen en 0 1\nVin in 0 {src}\n\
         X1 pa in en NC vdd 0 chip pin=1\nX2 pb 0 en NC vdd 0 chip pin=2\n\
         Ra pa 0 50\nRb pb 0 50\n"
    );
    for a in [".op", ".tran 0 4n", ".tran 0 4n uic", ".ac dec 5 1meg 10g"] {
        let r = f
            .try_run(&format!("{link}{a}"), &["--mode", "check"])
            .unwrap_or_else(|e| panic!("{a}: {e}"));
        assert!(r.log.contains("ibis:composite-current"), "{}", r.log);
    }
}
