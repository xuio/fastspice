//! Files made by [`crate::selfmade`] only. The "silent error" tests each fail when the rule they
//! name is removed.

use crate::check::{CheckOptions, Report, check};
use crate::edges::{Course, Drive, Edge, Event, Settled};
use crate::ktab::{FLAT, Method};
use crate::replay::simulate;
use crate::selfmade::{Contents, DT, Kind, Load, OdtForm, Toy, component, file, header, model};
use crate::*;

fn read(s: &str) -> Ibis {
    Ibis::read(s.as_bytes().to_vec()).unwrap_or_else(|e| panic!("{e}"))
}

fn part(f: &Ibis, c: Corner) -> IbisPart {
    let name = &f.models[0].name;
    f.part(name, c, &PartOptions::default())
        .unwrap_or_else(|e| panic!("{e}"))
}

fn checked(s: &str) -> Report {
    check(&read(s), &CheckOptions::default()).unwrap()
}

fn codes(r: &Report, l: Level) -> Vec<&'static str> {
    r.notes
        .iter()
        .filter(|n| n.level >= l)
        .map(|n| n.code)
        .collect()
}

fn has<'a>(r: &'a Report, code: &str) -> &'a Note {
    let all = codes(r, Level::Notice);
    r.notes
        .iter()
        .find(|n| n.code == code)
        .unwrap_or_else(|| panic!("no {code} in {all:?}"))
}

/// A resistive driver: 40 ohm to 1.2 V and to ground, `tail` after the tables.
fn linear(tail: &str) -> String {
    format!(
        "{}[Model] M\nModel_type Output\nC_comp 2p NA NA\n[Voltage Range] 1.2 NA NA\n\
         [Pulldown]\n-1.2 -30m NA NA\n2.4 60m NA NA\n[Pullup]\n-1.2 30m NA NA\n2.4 -60m NA NA\n\
         {tail}\n[End]\n",
        header("m.ibs")
    )
}

fn max_diff(a: &[f64], b: &[f64]) -> f64 {
    a.iter()
        .zip(b)
        .fold(0.0, |m, (a, b)| fmax(m, (a - b).abs()))
}

#[test]
fn index_and_names() {
    let t = Toy::cmos();
    let o = Contents::default();
    let s = format!(
        "{}{}{}{}[End]\n",
        header("a.ibs"),
        component("Two words", &["DQ_40", "sel"]),
        model("DQ_40", &t, &o),
        "[Model Selector] sel\nDQ_40  40 ohm driver\nDQ_34  34 ohm driver\n",
    );
    let f = read(&s);
    assert_eq!(f.header.version, "5.0");
    assert_eq!(
        (f.models.len(), f.components.len(), f.selectors.len()),
        (1, 1, 1)
    );
    let c = f.component("Two words").unwrap();
    assert_eq!(c.pins.len(), 4);
    assert_eq!((c.pins[0].r, c.pins[0].l), (0.15, 1.1e-9));
    assert!(c.pins[0].c.is_nan());
    assert_eq!(
        (c.pins[2].kind, c.pins[3].kind),
        (PinKind::Power, PinKind::Gnd)
    );
    assert_eq!(c.package[1], Some([1e-9, 0.8e-9, 1.2e-9]));
    let q = f.selector("sel").unwrap();
    assert_eq!(q.choices[1].description, "34 ohm driver");
    // names are exact; the error helps
    let e = f.model("dq_40").unwrap_err().to_string();
    assert!(e.contains("similar: DQ_40"), "{e}");
    let r = checked(&s);
    assert!(has(&r, "selector").msg.contains("no model DQ_34"));
    assert!(r.notes.iter().any(|n| n.msg.contains("must name one")));
}

#[test]
fn text_rules_of_the_format() {
    // other comment character, underscores and case in keywords, CR LF, tabs, '=' or blank
    let s = "[ibis_ver]\t4.2\r\n[Comment Char] *_char\r\n[File Name] x.ibs * hi\r\n\
             [MODEL]  M|1 * the bar belongs to the name\r\nModel_Type=Input\r\nvinl 0.3V\r\n\
             Vinh= 900mV\r\nC_comp\t1pF 2pF 3pF\r\n[Voltage_Range]\r\n 1.2 1.1 1.3\r\n\
             [GND_clamp]\r\n-1 -10m NA NA\r\n 0 0 NA NA\r\n1 0 NA NA\r\n[end]\r\n";
    let f = read(s);
    assert_eq!(f.header.file_name, "x.ibs");
    let m = f.model("M|1").unwrap();
    assert!(m.notes.is_empty(), "{:?}", m.notes);
    assert_eq!(
        (m.model_type, m.vinl, m.vinh),
        (Some(ModelType::Input), 0.3, 0.9)
    );
    assert_eq!(m.voltage_range, Some([1.2, 1.1, 1.3]));
    assert_eq!(m.c_comp[0], Some([1e-12, 2e-12, 3e-12]));
    let g = m.gnd_clamp.unwrap();
    assert!(g.missing(Corner::Min) && !g.missing(Corner::Typ));
    // a missing corner is the typ column, with a notice
    let p = f.part("M|1", Corner::Max, &PartOptions::default()).unwrap();
    assert_eq!(p.gnd_clamp.as_ref().unwrap().at(-1.0).0, -10e-3);
    assert!(p.notes.iter().any(|n| n.code == "corner-na"));
}

#[test]
fn keywords_in_the_text_at_the_top_are_text() {
    let s = linear("").replace(
        "[Model] M",
        "[Notes] Choose a load\n  [Model Selector] for the output is in the list\n  [Model] M\n\
         [Model] M",
    );
    let f = read(&s);
    assert!(f.selectors.is_empty() && f.models.len() == 1);
    assert!(
        f.header.notes.ends_with("list\n[Model] M"),
        "{}",
        f.header.notes
    );
    // anywhere else an indented keyword is one
    let s = linear("").replace("[Voltage Range]", "  [Voltage Range]");
    assert!(read(&s).model("M").unwrap().voltage_range.is_some());
}

#[test]
fn refused_files() {
    let e = |s: &str| Ibis::read(s.as_bytes().to_vec()).unwrap_err().to_string();
    assert!(e("").contains("not an IBIS file"));
    assert!(e("* spice deck\nR1 1 0 1k\n").contains("not an IBIS file"));
    assert!(e("[Component] x\n").contains("not [IBIS Ver]"));
    assert!(e("\0\0").contains("zero bytes"));
    let long = format!("[IBIS Ver] 5.0\n[Notes] {}\n", "x".repeat(5000));
    assert!(Ibis::read(long.clone().into()).is_ok());
    let lim = Limits {
        line: 4096,
        ..Limits::default()
    };
    let e = Ibis::read_with(long.into(), lim).unwrap_err().to_string();
    assert!(e.contains("line 2"));
    let lim = Limits {
        models: 2,
        ..Limits::default()
    };
    let s = "[IBIS Ver] 5.0\n[Model] a\n[Model] b\n[Model] c\n";
    assert!(Ibis::read_with(s.into(), lim).is_err());
    assert!(Ibis::read_with(s.into(), Limits { bytes: 9, ..lim }).is_err());
}

#[test]
fn unreadable_models_are_refused_with_a_line() {
    for (bad, what) in [
        ("[GND Clamp]\n-1 -1m\u{41}x9 0 0\n1 0 0 0", "not a number"),
        ("[GND Clamp]\n-1 0 0 0\n1 0 0 0\n0.5 0 0 0", "not monotone"),
        (
            "[GND Clamp]\n-1 0 0 0\n-1 1 0 0\n1 0 0 0",
            "different values",
        ),
        ("[GND Clamp]\n-1 0 0 0", "at least 2 rows"),
        ("[GND Clamp]\n-1 NA 0 0\n1 0 0 0", "starts or ends with NA"),
        ("[GND Clamp]\n-1 NA 0 0\n1 NA 0 0", "typ column is NA"),
        (
            "[Rising Waveform]\nR_fixture 50\n1n 0 0 0\n0 1 1 1",
            "not monotone",
        ),
        ("[Composite Current]\n0 0 0 0\n1n 0 0 0", "does not follow"),
        (
            "[Voltage Range] 1 1 1\n[Voltage Range] 2 2 2",
            "given twice",
        ),
        ("[Ramp]\ndV/dt_r 1.2 1/1n 1/1n", "written as dV/dt"),
        ("[Add Submodel]\nx sometimes", "Non-Driving or All"),
        ("Model_type Outputt", "unknown model_type"),
    ] {
        let s = format!("[IBIS Ver] 5.0\n[Model] M\nModel_type Output\n{bad}\n[End]\n");
        let f = read(&s);
        let e = f
            .part("M", Corner::Typ, &PartOptions::default())
            .unwrap_err();
        assert!(e.msg.contains(what) && e.line > 0, "{bad}: {e}");
        assert_eq!(checked(&s).unusable, 1, "{bad}");
    }
}

#[test]
fn unsupported_keywords_are_named() {
    let f = read(&linear(
        "[Driver Schedule]\nx 1 2 3 4\n[Bogus Thing] 3\n[Ramp]\ndV/dt_r 0.4/100p NA NA\ndV/dt_f 0.4 / 100p NA NA",
    ));
    let p = part(&f, Corner::Typ);
    let v: Vec<_> = p
        .declined
        .iter()
        .map(|u| (u.what.as_str(), u.class))
        .collect();
    assert_eq!(
        v,
        [
            ("driver schedule", Class::Declined),
            ("bogus thing", Class::Unknown)
        ]
    );
    assert_eq!(p.declined[0].line, 16);
    assert!(p.drive.is_some());
}

/// `ku(t)` is known: `V(t)` is integrated with it, written as a file and solved back.
#[test]
fn switching_function_of_a_known_driver() {
    let ku = |t: f64| {
        let x = ((t - 100e-12) / 300e-12).clamp(0.0, 1.0);
        x * x * (3.0 - 2.0 * x)
    };
    let mut s = String::new();
    for (vf, rising) in [(0.0, true), (1.2, true), (0.0, false), (1.2, false)] {
        s += &format!(
            "[{} Waveform]\nR_fixture 50\nV_fixture {vf}\n",
            if rising { "Rising" } else { "Falling" }
        );
        // C dV/dt = -(k (V - 1.2)/40 + (1 - k) V/40 + (V - vf)/50): linear, so one step is exact
        // for the trapezoidal rule
        let k = |t: f64| if rising { ku(t) } else { 1.0 - ku(t) };
        let (g, h, c) = (1.0 / 40.0 + 1.0 / 50.0, 1e-13, 2e-12);
        let drive = |t: f64| k(t) * 1.2 / 40.0 + vf / 50.0;
        let mut v = drive(0.0) / g;
        for i in 0..=8000 {
            let t = i as f64 * h;
            if i > 0 {
                let d = 0.5 * (drive(t - h) + drive(t)) - 0.5 * g * v;
                v = (c / h * v + d) / (c / h + 0.5 * g);
            }
            if i % 50 == 0 {
                s += &format!("{t:e} {v:e} NA NA\n");
            }
        }
    }
    let p = part(&read(&linear(&s)), Corner::Typ);
    let d = p.drive.as_ref().unwrap();
    assert_eq!(d.rise.method, Method::TwoWaveforms);
    for (i, t) in d.rise.t.iter().enumerate() {
        assert!(
            (d.rise.ku[i] - ku(*t)).abs() < 2e-3,
            "{t:e}: {} {}",
            d.rise.ku[i],
            ku(*t)
        );
        assert!((d.rise.kd[i] - (1.0 - ku(*t))).abs() < 2e-3);
        assert!((d.fall.ku[i] - (1.0 - ku(*t))).abs() < 2e-3);
    }
    assert!(d.rise.det > 0.15 && d.rise.singular == 0);
    assert!(
        d.rise.end_error.iter().all(|e| e.abs() < 1e-4),
        "{:?}",
        d.rise.end_error
    );
    assert!(
        (d.rise.active.0 - 130e-12).abs() < 30e-12,
        "{:?}",
        d.rise.active
    );
}

/// Every kind and corner replays its own waveforms; the settled `k` are exact.
#[test]
fn replay_of_all_kinds() {
    for (t, name) in [
        (Toy::cmos(), "cmos"),
        (Toy::boost(), "boost"),
        (Toy::open_drain(), "open drain"),
        (Toy::ecl(), "ecl"),
    ] {
        // the open drain has to settle into 200 ohm
        let o = Contents {
            length: 5e-9,
            ..Contents::default()
        };
        let f = read(&file("M", &t, &o));
        for c in Corner::ALL {
            let mut p = part(&f, c);
            p.replay();
            let d = p.drive.as_ref().unwrap();
            assert_eq!(p.fits.len(), 4);
            for q in p.fits.iter().filter(|q| q.used) {
                // An emitter follower between its levels carries `(vg - v)^2`, which is not a
                // factor times the curve of the high state: at two pads above the low level two
                // equations are left for `ku` alone, and no pair of functions meets both
                // (1 to 8 % of the swing by strength in a quasi-static calculation).
                let limit = if t.kind == Kind::EclLike { 5e-2 } else { 1e-3 };
                assert!(
                    q.part < limit && q.failed == 0,
                    "{name} {}: {q:?}",
                    c.name()
                );
                assert!(
                    q.dc[0].abs() + q.dc[1].abs() < fmax(2e-3, 0.2 * limit) * q.swing,
                    "{name}: {q:?}"
                );
            }
            let one = |x: f64| x == 0.0 || x == 1.0;
            for high in [false, true] {
                let (u, k) = d.settled(high);
                assert!(one(u) && one(k), "{name}");
            }
            assert_eq!(
                d.range[0].1 > 1.5,
                t.kind == Kind::Boost,
                "{name} {:?}",
                d.range
            );
        }
        let r = checked(&file("M", &t, &o));
        let mut bad = codes(&r, Level::Warning);
        bad.retain(|c| t.kind != Kind::EclLike || *c != "replay");
        assert!(bad.is_empty(), "{name}: {bad:?} {:?}", r.notes);
    }
}

/// The step limit follows the curve: `k` between the ends of a step is a straight line. The number of
/// steps belongs to the edge, not to the noise of the extraction (61 per edge).
#[test]
fn step_limit_bounds_the_chord_error() {
    let ramp = Contents {
        waveforms: 0,
        ..Contents::default()
    };
    let long = Contents {
        length: 10e-9,
        ..Contents::default()
    };
    for (name, toy, o) in [
        ("cmos", Toy::cmos(), Contents::default()),
        ("boost", Toy::boost(), Contents::default()),
        ("open drain", Toy::open_drain(), Contents::default()),
        ("ecl", Toy::ecl(), Contents::default()),
        ("ramp", Toy::cmos(), ramp),
        ("long table", Toy::cmos(), long),
    ] {
        let p = part(&read(&file("M", &toy, &o)), Corner::Typ);
        let d = p.drive.as_ref().unwrap();
        for q in [&d.rise, &d.fall] {
            let (mut t, mut n, mut worst) = (0.0, 0, 0.0);
            let end = q.t[q.t.len() - 1];
            while t < end {
                let h = fmin(q.step_at(t), end - t);
                assert!(h > 0.0);
                let (a, b) = (q.at(t), q.at(t + h));
                for i in 1..16 {
                    let x = i as f64 / 16.0;
                    let k = q.at(t + x * h);
                    worst = fmax(worst, (k.0 - (a.0 + x * (b.0 - a.0))).abs());
                    worst = fmax(worst, (k.1 - (a.1 + x * (b.1 - a.1))).abs());
                }
                t += h;
                n += 1;
            }
            println!("{name}: {n} steps, chord error {worst:.4}");
            assert!(worst < 1.05 * ktab::STEP_TOL, "{name}: {worst}");
            // the pull-down of the falling edge of `ecl` goes to 17 and back within 60 ps
            let most = if name == "ecl" { 300 } else { 100 };
            assert!((20..=most).contains(&n), "{name}: {n} steps");
            assert_eq!(q.step_at(end), f64::INFINITY);
        }
    }
}

fn bits(ui: f64, bits: &[u8]) -> Vec<Edge> {
    (1..bits.len())
        .filter(|&i| bits[i] != bits[i - 1])
        .map(|i| Edge {
            start: 1e-10 + i as f64 * ui,
            rising: bits[i] == 1,
        })
        .collect()
}

/// Bits much shorter than the table against the circuit itself, in two circuits (one with
/// pre-emphasis) and two loads (silent error: starting the table anew).
#[test]
fn overlapping_edges() {
    let pattern = [0, 1, 0, 1, 1, 0, 1, 0, 0, 1, 0];
    for (t, name, limit) in [(Toy::cmos(), "cmos", 0.04), (Toy::boost(), "boost", 0.08)] {
        let p = part(&read(&file("M", &t, &Contents::default())), Corner::Typ);
        let d = p.drive.as_ref().unwrap();
        for ui in [1500e-12, 300e-12, 200e-12] {
            for (r, v) in [(50.0, 0.6), (40.0, 1.2)] {
                let e = bits(ui, &pattern);
                let n = ((12.0 * ui + 1.2e-9) / DT) as usize;
                let truth = t.simulate(false, &e, Load { r, v, c: 0.0 }, n);
                let time: Vec<f64> = (0..n).map(|i| i as f64 * DT).collect();
                let run = |k: &dyn Fn(usize) -> (f64, f64)| {
                    let s = simulate(&p, r, v, 0.0, &time, k);
                    assert_eq!(s.failed, 0);
                    max_diff(&s.v, &truth)
                };
                let sum = run(&|i| {
                    let k = d.at(false, &e, time[i]);
                    (k.ku, k.kd)
                });
                let anew = run(&|i| match e.iter().rev().find(|e| e.start <= time[i]) {
                    Some(e) => d.table(e.rising).at(time[i] - e.start),
                    None => d.settled(false),
                });
                let hi = truth.iter().fold(f64::NEG_INFINITY, |a, b| fmax(a, *b));
                let lo = truth.iter().fold(f64::INFINITY, |a, b| fmin(a, *b));
                let swing = hi - lo;
                println!("{name} {ui:e} {r}: sum {sum:.4} anew {anew:.4} swing {swing:.3}");
                assert!(sum < limit * swing, "{name} {ui:e} {r}: {sum} of {swing}");
                if ui < 1e-9 {
                    assert!(anew > 3.0 * sum, "{name} {ui:e} {r}: {anew} {sum}");
                }
            }
        }
    }
}

#[test]
fn sum_rule_of_settled_edges_is_exact() {
    let p = part(
        &read(&file("M", &Toy::cmos(), &Contents::default())),
        Corner::Typ,
    );
    let d = p.drive.as_ref().unwrap();
    let e = bits(5e-9, &[0, 1, 0, 1, 0, 1]);
    for (k, x) in e.iter().enumerate() {
        let s = d.at(false, &e, x.start + 4e-9);
        assert_eq!((s.ku, s.kd), d.settled(k % 2 == 0));
        assert!(!s.limited);
        // folding old edges into the static level changes no bit
        let t = x.start + 0.3e-9;
        assert_eq!(d.at(false, &e, t), d.at(k % 2 == 1, &e[k..], t));
    }
}

/// Silent errors "submodel ignored" and "termination active while driving": the three forms of an
/// on-die termination give the same receiver current; the submodel is off while driving.
#[test]
fn termination_in_three_forms() {
    let t = Toy::cmos();
    let mut seen = vec![];
    for form in [OdtForm::InputModel, OdtForm::Submodel, OdtForm::Clamps] {
        let o = Contents {
            odt: Some((form, 48.0)),
            ..Contents::default()
        };
        let s = file("M", &t, &o);
        let p = part(&read(&s), Corner::Typ);
        let i: Vec<f64> = (0..=24)
            .map(|k| {
                let v = -0.6 + 0.1 * k as f64;
                p.clamps_at(v).0 + p.submodels_at(v, false).0
            })
            .collect();
        assert!(
            (i[12] - 0.0).abs() < 1e-12 && (i[18] - 0.6 / 48.0).abs() < 1e-12,
            "{form:?} {i:?}"
        );
        seen.push(i);
        assert_eq!(p.submodels_at(0.3, true), (0.0, 0.0));
        let r = checked(&s);
        assert!(
            codes(&r, Level::Warning).is_empty(),
            "{form:?} {:?}",
            r.notes
        );
        match form {
            OdtForm::InputModel => {
                assert!(has(&r, "termination").msg.contains("48 ohm to 0.60 V"));
            }
            OdtForm::Submodel => {
                let n = &has(&r, "submodel").msg;
                assert!(n.contains("M_odt") && n.contains("does not drive"), "{n}");
                assert!(n.contains("48 ohm to 0.60 V"), "{n}");
            }
            OdtForm::Clamps => {}
        }
    }
    assert!(max_diff(&seen[0], &seen[1]) < 1e-12 && max_diff(&seen[0], &seen[2]) < 1e-12);
}

#[test]
fn triggered_submodels_are_handed_over() {
    let s = linear(
        "[Add Submodel]\nkeep Non-Driving\npulse All\nnone All\n[Ramp]\ndV/dt_r 0.4/1n NA NA\ndV/dt_f 0.4/1n NA NA\n\
         [Submodel] keep\nSubmodel_type Bus_hold\n[Submodel Spec]\nV_trigger_r 0.7 0.6 0.8\nV_trigger_f 0.3 NA NA\nOff_delay 3n 2n 4n\n\
         [Ramp]\ndV/dt_r 1/1n NA NA\ndV/dt_f 1/1n NA NA\n\
         [Pullup]\n0 0 NA NA\n1 -1m NA NA\n[Submodel] pulse\nSubmodel_type Dynamic_clamp\n\
         [Submodel Spec]\nV_trigger_f 0.4 0.3 0.5\n\
         [GND Pulse Table]\n0 0 0 0\n1n 0.5 0.4 0.6\n2n 0 0 0\n[GND Clamp]\n-1 -1 -1 -1\n0 0 0 0",
    );
    // every value from the column of the corner; no value: typ
    for (corner, rise, off, trigger, top) in [
        (Corner::Typ, 0.7, 3e-9, 0.4, 0.5),
        (Corner::Min, 0.6, 2e-9, 0.3, 0.4),
        (Corner::Max, 0.8, 4e-9, 0.5, 0.6),
    ] {
        let p = part(&read(&s), corner);
        assert_eq!((p.static_clamps.len(), p.triggered.len()), (0, 0));
        let ([h], [c]) = (&p.holds[..], &p.pulsed[..]) else {
            panic!("{} {}", p.holds.len(), p.pulsed.len());
        };
        assert_eq!((h.rise, h.fall, h.off_delay), (rise, 0.3, Some(off)));
        assert!(h.pullup.is_some() && h.pulldown.is_none());
        assert_eq!((c.power, c.trigger), (false, trigger));
        assert_eq!(c.offset.at(1e-9).0, top);
        assert_eq!(c.offset.at(5e-9).0, 0.0);
    }
    let r = checked(&s);
    assert!(
        r.notes
            .iter()
            .any(|n| n.level == Level::Error && n.msg.contains("no submodel 'none'"))
    );
    let bus = r.notes.iter().find(|n| n.msg.contains("bus hold")).unwrap();
    assert!(bus.msg.contains("high above 0.7 V, low below 0.3 V") && bus.level == Level::Notice);
}

/// Switching the driver on and off is part of the same sum as the edges: continuous at every
/// moment, exactly the settled values afterwards, never outside of 0 to 1 for monotone tables.
#[test]
fn enable_events_are_part_of_the_sum() {
    let s = file("M", &Toy::cmos(), &Contents::default());
    let p = part(&read(&s), Corner::Typ);
    let d = p.drive.as_ref().unwrap();
    let rise = Edge {
        start: 1e-9,
        rising: true,
    };
    // rises, is switched off in the middle of that edge, on again, falls
    let events = [
        Event::input(rise),
        Event::enable(1.3e-9, false, true),
        Event::enable(1.7e-9, true, true),
        Event::input(Edge {
            start: 1.9e-9,
            rising: false,
        }),
        Event::enable(2.0e-9, false, false),
    ];
    let low = Settled::new(true, false);
    let mut last = (0.0, 1.0, 1.0);
    for i in 0..5000 {
        let t = i as f64 * 1e-12;
        let k = d.after(low, &events, t);
        let m = d.mode(low, &events, t);
        // no more than what the tables of the running events and the limits move by themselves
        let most = events.iter().fold([1e-9, 1e-9], |s, e| {
            let x = t - e.edge.start;
            let (a, b) = (
                d.table(e.edge.rising).at(x),
                d.table(e.edge.rising).at(x - 1e-12),
            );
            [s[0] + (a.0 - b.0).abs(), s[1] + (a.1 - b.1).abs()]
        });
        let both = most[0] + most[1] + 0.1 * (m - last.2).abs();
        for (a, b, most) in [
            // the limit of one follows the other
            (k.ku, last.0, both),
            (k.kd, last.1, both),
            (m, last.2, 0.03),
        ] {
            assert!((a - b).abs() <= most, "{t:e}: {a} {b} {most}");
        }
        // off: a switch never delivers
        assert!(m > 0.0 || (k.ku >= 0.0 && k.kd >= 0.0), "{t:e}: {k:?}");
        last = (k.ku, k.kd, m);
    }
    assert_eq!(last, (0.0, 0.0, 0.0));
    let end = events.iter().fold(low, |s, e| s.after(e));
    assert_eq!(end, Settled::new(false, false));
    // each prefix that has run out is the settled state it leads to
    let (mut c, mut s) = (Course::default(), low);
    c.settle(low);
    for (n, e) in events.iter().enumerate() {
        let shifted = Event {
            edge: Edge {
                start: e.edge.start + 1e-8 * n as f64,
                ..e.edge
            },
            ..*e
        };
        assert!(c.push(d, shifted, shifted.edge.start, 64));
        assert_eq!((c.events.len(), c.settled), (1, s));
        s = s.after(e);
        let k = d.after(c.settled, &c.events, shifted.edge.start + 5e-9);
        let on = |b: bool| if b { 1.0 } else { 0.0 };
        assert_eq!((k.ku, k.kd), (on(s.up), on(s.down)));
    }
    // too many at once: the oldest ends, and that is said
    assert!(!c.push(d, events[0], 0.0, 1));
}

/// Silent error "continuation with the wrong sign": the pull-up table ends with a current that
/// falls, which would cross the load line again far above the supply.
#[test]
fn end_slopes_are_continued_only_when_passive() {
    let s = format!(
        "{}[Model] M\nModel_type 3-state\nC_comp 1p 1p 1p\n[Voltage Range] 1.8 1.8 1.8\n\
         [Pulldown]\n-1.8 -20m NA NA\n0 0 NA NA\n3.6 20m NA NA\n\
         [Pullup]\n-5 40m NA NA\n-4 50m NA NA\n0 0 NA NA\n3.6 -20m NA NA\n\
         [Ramp]\ndV/dt_r 0.5/1n NA NA\ndV/dt_f 0.5/1n NA NA\n[End]\n",
        header("m.ibs")
    );
    let p = part(&read(&s), Corner::Typ);
    let u = p.pullup.as_ref().unwrap();
    assert_eq!(u.hi, 0.0);
    assert_eq!(p.pullup_at(30.0).0, 40e-3);
    let n = checked(&s);
    assert!(has(&n, "iv-end-slope").msg.contains("ends at -5 V"));
    // the passive end goes on
    assert!((p.pullup_at(-3.6).0 + 30e-3).abs() < 1e-9);
}

/// Silent error "end levels that contradict the I/V tables".
#[test]
fn contradicting_levels_are_reported() {
    let w = |vf: f64, a: f64, z: f64, k: &str| {
        format!(
            "[{k} Waveform]\nR_fixture 50\nV_fixture {vf}\n0 {a} NA NA\n0.1n {a} NA NA\n0.4n {z} NA NA\n2n {z} NA NA\n"
        )
    };
    // 40 ohm against 50 ohm: 0.6667 V high into ground, 0.5333 V low into 1.2 V
    let (h, l) = (1.2 / 90.0 * 50.0, 1.2 / 90.0 * 40.0);
    let ok = w(0.0, 0.0, h, "Rising")
        + &w(1.2, l, 1.2, "Rising")
        + &w(0.0, h, 0.0, "Falling")
        + &w(1.2, 1.2, l, "Falling");
    let r = checked(&linear(&ok));
    assert!(codes(&r, Level::Warning).is_empty(), "{:?}", r.notes);
    let bad = ok.replace(&format!("{h}"), &format!("{}", 0.9 * h));
    let r = checked(&linear(&bad));
    let n = has(&r, "dc-levels");
    assert!(n.msg.contains("11.1 %") && n.line > 10, "{n:?}");
    // the run still settles on the I/V tables
    let p = part(&read(&linear(&bad)), Corner::Typ);
    let d = p.drive.as_ref().unwrap();
    assert_eq!(d.settled(true), (1.0, 0.0));
    assert!(d.rise.end_error[1].abs() > 0.02);
}

/// Silent error "V_fixture_min / _max missing".
#[test]
fn missing_fixture_corners_are_guessed_at() {
    let s: String = file("M", &Toy::cmos(), &Contents::default())
        .lines()
        .filter(|l| !l.starts_with("V_fixture_m"))
        .map(|l| format!("{l}\n"))
        .collect();
    let r = checked(&s);
    assert!(has(&r, "fixture-corner").msg.contains("V_fixture_min"));
}

/// Silent error "speed that depends on the load": one switching function cannot describe it.
#[test]
fn waveforms_that_were_not_used_are_compared() {
    let fast = file("M", &Toy::open_drain(), &Contents::default());
    let slow = file(
        "M",
        &Toy {
            on: 400e-12,
            off: 400e-12,
            ..Toy::open_drain()
        },
        &Contents::default(),
    );
    assert!(
        checked(&fast)
            .notes
            .iter()
            .all(|n| n.code != "unused-waveform")
    );
    // the second waveform of each edge from the slow circuit
    let split =
        |s: &str| -> Vec<String> { s.split_inclusive("Waveform]\n").map(String::from).collect() };
    let (mut a, b) = (split(&fast), split(&slow));
    assert_eq!(a.len(), 5);
    a[2] = b[2].clone();
    let r = checked(&a.concat());
    let n = has(&r, "unused-waveform");
    assert!(n.msg.contains("depends on its load"), "{n:?}");
}

/// Silent errors "C_comp different in extraction and run" and "min / max read as smallest /
/// largest".
#[test]
fn capacitance_rules() {
    let s = file("M", &Toy::cmos(), &Contents::default());
    let f = read(&s);
    let o = PartOptions {
        c_comp: Some(3e-12),
    };
    let mut p = f.part("M", Corner::Typ, &o).unwrap();
    // solved with the value that the run uses: still exact
    p.replay();
    assert!(p.fits.iter().all(|q| q.part < 2e-3), "{:?}", p.fits);
    let with = |c: &str| s.replacen("C_comp 2e-12 2e-12 2e-12", c, 1);
    let v = |s: &str, c| part(&read(s), c).c_comp;
    let a = with("C_comp 2p 1p 3p");
    assert_eq!(v(&a, Corner::Min), CComp::Lumped(1e-12));
    assert!(
        has(&checked(&a), "c-comp-order")
            .msg
            .contains("other corner")
    );
    let b = with("C_comp 2p 1p 3p\n[C Comp Corner]\nC_comp 2p 3p 1p");
    assert_eq!(v(&b, Corner::Min), CComp::Lumped(3e-12));
    assert!(checked(&b).notes.iter().all(|n| n.code != "c-comp-order"));
    let c = with("C_comp 2p 2p 2p\nC_comp_pullup 0.5p 0.5p 0.5p\nC_comp_pulldown 1p 1p 1p");
    assert_eq!(v(&c, Corner::Typ), CComp::Split([0.5e-12, 1e-12, 0.0, 0.0]));
    assert!(has(&checked(&c), "c-comp").msg.contains("these are used"));
}

#[test]
fn supply_droop_factor() {
    let t = Toy::cmos();
    let o = Contents {
        isso: true,
        ..Contents::default()
    };
    let p = part(&read(&file("M", &t, &o)), Corner::Typ);
    let f = p.isso_pu.as_ref().unwrap();
    assert_eq!(f.at(0.0).0, 1.0);
    for x in [0.06, 0.12, 0.18] {
        // settled high into 50 ohm with the supply x lower: circuit, tables alone, tables * factor
        let solve = |i: &dyn Fn(f64) -> f64| {
            let (mut a, mut b) = (-1.0, 2.0);
            for _ in 0..60 {
                let m = 0.5 * (a + b);
                if i(m) + m / 50.0 > 0.0 { b = m } else { a = m }
            }
            a
        };
        let truth = solve(&|v| t.current(v, &t.settled(true), t.vdd - x).0);
        let plain = solve(&|v| p.pullup_at(v + x).0);
        let with = solve(&|v| f.at(x).0 * p.pullup_at(v + x).0);
        let (e0, e1) = ((plain - truth).abs(), (with - truth).abs());
        assert!(e1 < 5e-3 && e0 > 8.0 * e1, "{x}: {e0} {e1}");
    }
    let s = file("M", &t, &o).replace("[ISSO PU]\n", "[ISSO PU]\n-9 -1 -1 -1\n");
    assert!(codes(&checked(&s), Level::Warning).is_empty());
}

#[test]
fn composite_current_is_time_correlated() {
    let t = Toy::cmos();
    let o = Contents {
        composite: true,
        ..Contents::default()
    };
    let s = file("M", &t, &o);
    let p = part(&read(&s), Corner::Typ);
    assert_eq!(p.composite.len(), 4);
    let c = &p.composite[0];
    let v = p.waves[0].v.last().unwrap();
    assert!((c.i.last().unwrap() + p.pullup_at(*v).0).abs() < 1e-5);
    assert!(checked(&s).notes.iter().all(|n| n.code != "composite"));
    let r = checked(&s.replace(
        "[Composite Current]\n0e0 ",
        "[Composite Current]\n0e0 9e-2 1 1\n1e-15 ",
    ));
    assert!(has(&r, "composite").msg.contains("90.000 mA"));
}

#[test]
fn edges_without_waveforms() {
    // two ramps: the shape is unknown, level and duration are right
    let o = Contents {
        waveforms: 0,
        ..Contents::default()
    };
    let f = read(&file("M", &Toy::cmos(), &o));
    let p = part(&f, Corner::Typ);
    let d = p.drive.as_ref().unwrap();
    assert_eq!(d.rise.method, Method::Ramp);
    assert!(
        p.notes
            .iter()
            .any(|n| n.code == "one-source" && n.msg.contains("[Ramp] only"))
    );
    let full = part(
        &read(&file("M", &Toy::cmos(), &Contents::default())),
        Corner::Typ,
    );
    let q = &full.drive.as_ref().unwrap().rise;
    let len = d.rise.t.last().unwrap();
    assert!(*len > 0.5 * (q.active.1 - q.active.0) && *len < 2.0 * (q.active.1 - q.active.0));
    let one = Contents {
        waveforms: 1,
        ..Contents::default()
    };
    let p = part(&read(&file("M", &Toy::cmos(), &one)), Corner::Typ);
    let q = &p.drive.as_ref().unwrap().rise;
    assert_eq!(q.method, Method::OneWaveform);
    let n = q.ku.len() / 2;
    assert!((q.ku[n] + q.kd[n] - 1.0).abs() < 1e-12);
    // neither: an error, not a guess
    let p = part(&read(&linear("")), Corner::Typ);
    assert!(p.drive.is_none());
    assert!(
        p.notes
            .iter()
            .any(|n| n.level == Level::Error && n.code == "no-edge-data")
    );
}

/// A pull-down without current between the supplies: the falling edge is the pull-up letting go.
#[test]
fn ramp_of_a_stage_that_pulls_one_way() {
    let s = linear("[Ramp]\nR_load 50\ndV/dt_r 0.4/100p NA NA\ndV/dt_f 0.4/100p NA NA").replace(
        "[Pulldown]\n-1.2 -30m NA NA\n",
        "[Pulldown]\n-1.2 0 NA NA\n1.3 0 NA NA\n",
    );
    let p = part(&read(&s), Corner::Typ);
    assert!(p.refusals().is_empty(), "{:?}", p.notes);
    let d = p.drive.as_ref().unwrap();
    for (t, rising) in [(&d.rise, true), (&d.fall, false)] {
        let n = t.t.len() - 1;
        let (a, z) = (
            p.dc(t.ku[0], t.kd[0], 50.0, 0.0),
            p.dc(t.ku[n], t.kd[n], 50.0, 0.0),
        );
        let (lo, hi) = if rising { (a, z) } else { (z, a) };
        assert!(
            lo.abs() < 1e-9 && (hi - 1.2 * 50.0 / 90.0).abs() < 1e-9,
            "{lo} {hi}"
        );
    }
}

/// Two waveforms of one edge that do not belong together: the pads meet, where no pair of switches
/// gives two different fixture currents. Followed exactly, `ku` and `kd` leave every bound and the
/// driver becomes a negative resistance.
#[test]
fn contradicting_waveforms_give_a_usable_driver() {
    let smooth = |x: f64| {
        let x = x.clamp(0.0, 1.0);
        x * x * (3.0 - 2.0 * x)
    };
    let (g, r) = (1.0 / 40.0, 1.0 / 50.0);
    let level = |high: bool, vf: f64| ((if high { 1.2 * g } else { 0.0 }) + vf * r) / (g + r);
    let mut s = String::new();
    for (vf, rising, at) in [
        (0.0, true, 100.0),
        (1.2, true, 260.0),
        (0.0, false, 100.0),
        (1.2, false, 100.0),
    ] {
        s += &format!(
            "[{} Waveform]\nR_fixture 50\nV_fixture {vf}\n",
            if rising { "Rising" } else { "Falling" }
        );
        for i in 0..=80 {
            let k = smooth((10.0 * i as f64 - at) / 120.0);
            let v = level(!rising, vf) + k * (level(rising, vf) - level(!rising, vf));
            s += &format!("{}p {v:.6} NA NA\n", 10 * i);
        }
    }
    let f = read(&linear(&s));
    let mut p = part(&f, Corner::Typ);
    let n = p.notes.iter().filter(|n| n.code == "switching-range");
    assert_eq!(n.count(), 1, "{:?}", p.notes);
    // limited, and bounded at a load that is nearly none
    let d = p.drive.as_ref().unwrap();
    let mut k = d.rise.ku.iter().chain(&d.rise.kd);
    assert!(k.all(|k| (0.0..=1.0).contains(k)));
    let k = |i: usize| (d.rise.ku[i], d.rise.kd[i]);
    let run = simulate(&p, 1e6, 0.6, 0.0, &d.rise.t, k);
    assert!(run.v.iter().all(|v| (-1.2..2.4).contains(v)), "{:?}", run.v);
    // the edge without a contradiction is solved as before
    let worst = |rising: bool, p: &IbisPart| {
        let f = p.fits.iter().filter(|f| f.rising == rising);
        f.fold(0.0, |a, f| fmax(a, f.part))
    };
    p.replay();
    let (up, down) = (worst(true, &p), worst(false, &p));
    assert!(up < 0.8 && down < 0.02, "{up} {down}");
}

/// Several loads of an open drain: the strongest one shows the switch.
#[test]
fn open_drain_is_solved_from_its_strongest_load() {
    let wave = |r: f64, rising: bool| {
        let low = 1.2 * 40.0 / (40.0 + r);
        let (a, z) = if rising { (low, 1.2) } else { (1.2, low) };
        let edge = if rising { "Rising" } else { "Falling" };
        format!(
            "[{edge} Waveform]\nR_fixture {r}\nV_fixture 1.2\n0 {a} NA NA\n100p {a} NA NA\n\
             300p {z} NA NA\n500p {z} NA NA\n"
        )
    };
    let s = linear(&format!(
        "{}{}{}{}",
        wave(1000.0, true),
        wave(50.0, true),
        wave(50.0, false),
        wave(1000.0, false)
    ));
    let i = s.find("[Pullup]").unwrap();
    let j = s.find("[Rising").unwrap();
    let s = format!("{}{}", &s[..i], &s[j..]).replace("Model_type Output", "Model_type Open_drain");
    let mut p = part(&read(&s), Corner::Typ);
    let fits = p.replay().to_vec();
    let r = |line: usize| p.waves.iter().find(|w| w.line == line).unwrap().r;
    let used: Vec<f64> = fits.iter().filter(|f| f.used).map(|f| r(f.line)).collect();
    assert_eq!(used, [50.0, 50.0]);
}

/// One waveform into a weak load that dips below ground at the start of the edge, pulled by the
/// gate: the switch is still on there. Set to 0 in the dip it would release the pad 5 ns too early.
#[test]
fn a_dip_below_the_supply_is_not_the_edge() {
    let wave = |edge: &str, rows: &[(f64, f64)]| {
        let rows: String = (rows.iter())
            .map(|(t, v)| format!("{t}n {v} NA NA\n"))
            .collect();
        format!("[{edge} Waveform]\nV_fixture = 1\nR_fixture = 2000\n{rows}")
    };
    let rise = [
        (0.0, 0.0083),
        (1.0, 0.0083),
        (3.0, -0.05),
        (8.0, -0.05),
        (12.0, 0.02),
        (40.0, 0.98),
        (50.0, 1.0),
    ];
    let fall = [(0.0, 1.0), (1.0, 1.0), (5.0, 0.0083), (50.0, 0.0083)];
    let s = format!(
        "{}[Model] M\nModel_type Open_drain\nC_comp 1.7p NA NA\n[Voltage Range] 1 NA NA\n\
         [Pulldown]\n-1 -0.06 NA NA\n0 0 NA NA\n2 0.12 NA NA\n{}{}[End]\n",
        header("m.ibs"),
        wave("Rising", &rise),
        wave("Falling", &fall)
    );
    let mut p = part(&read(&s), Corner::Typ);
    let worst = p.replay().iter().fold(0.0, |m, f| fmax(m, f.part));
    let d = p.drive.as_ref().unwrap();
    assert!(d.range[1].0 >= -FLAT, "{:?}", d.range);
    assert!(worst < 0.08, "{worst}");
}

/// The format has `[Rac]`, `[Cac]` for terminators only. A driver with them was measured with them:
/// next to its waveforms they would act twice.
#[test]
fn an_ac_termination_of_a_driver_is_in_its_waveforms() {
    let ramp = "[Rac] 50 NA NA\n[Cac] 2p NA NA\n[Ramp]\ndV/dt_r 0.4/100p NA NA\n\
                dV/dt_f 0.4/100p NA NA";
    let p = part(&read(&linear(ramp)), Corner::Typ);
    assert!(p.terminator.rac_cac.is_none());
    let n = (p.notes.iter()).filter(|n| n.code == "terminator" && n.level == Level::Warning);
    assert_eq!(n.count(), 1, "{:?}", p.notes);
}

/// `C_fixture = 1F` is one farad: no driver moves it. The waveform is not used, `[Ramp]` is.
#[test]
fn a_fixture_capacitance_in_farads_is_not_used() {
    let wave = |edge: &str, a: f64, z: f64, c: &str| {
        format!(
            "[{edge} Waveform]\nR_fixture 50\nV_fixture 0\nC_fixture {c}\n0 {a} NA NA\n\
             100p {a} NA NA\n300p {z} NA NA\n500p {z} NA NA\n"
        )
    };
    for (c, used) in [("1F", false), ("1p", true)] {
        let s = linear(&format!(
            "[Ramp]\ndV/dt_r 0.4/100p NA NA\ndV/dt_f 0.4/100p NA NA\n{}{}",
            wave("Rising", 0.0, 0.6667, c),
            wave("Falling", 0.6667, 0.0, c)
        ));
        let p = part(&read(&s), Corner::Typ);
        let ramp = p.drive.as_ref().unwrap().rise.method == Method::Ramp;
        assert_eq!(ramp, !used, "{c}");
        let n = p.notes.iter().filter(|n| n.code == "waveform-unused");
        assert_eq!(n.count(), if used { 0 } else { 2 }, "{:?}", p.notes);
    }
}

/// The program for the equalisation is not needed for the tables: a notice, not a refusal.
#[test]
fn a_model_with_an_algorithmic_part_is_its_tables() {
    let ami = "[Algorithmic Model]\nExecutable Windows_VisualStudio_64 a.dll a.ami\n\
               [End Algorithmic Model]\n";
    let ramp = "[Ramp]\ndV/dt_r 0.4/100p NA NA\ndV/dt_f 0.4/100p NA NA";
    let s = linear(&format!("{ami}{ramp}"));
    let p = part(&read(&s), Corner::Typ);
    assert!(p.refusals().is_empty() && p.declined.is_empty());
    assert_eq!(p.notes.iter().filter(|n| n.code == "not-used").count(), 1);
    let plain = part(&read(&linear(ramp)), Corner::Typ);
    let k = |p: &IbisPart| {
        p.drive
            .as_ref()
            .map(|d| (d.rise.ku.clone(), d.fall.kd.clone()))
    };
    assert_eq!(k(&p), k(&plain));
    let r = checked(&s);
    let n = has(&r, "not-used");
    assert!(n.level == Level::Notice && n.msg.contains("[algorithmic model]"));
    let all = codes(&r, Level::Notice);
    assert_eq!(all.iter().filter(|c| **c == "not-used").count(), 1);
    assert!(!all.contains(&"keyword") && !all.contains(&"unsupported"));
}

#[test]
fn rows_that_differ_by_rounding_are_one() {
    let s = |i: &str| {
        let t = format!("[GND Clamp]\n-1 -50m 0 0\n0 {i} 0 0\n0 0 0 0\n1 0 0 0");
        format!(
            "[IBIS Ver] 5.0\n[Model] M\nModel_type Input\nC_comp 1p 1p 1p\n\
                 [Voltage Range] 1 1 1\n{t}\n[End]\n"
        )
    };
    let p = part(&read(&s("-1u")), Corner::Typ);
    assert_eq!(p.gnd_clamp.as_ref().unwrap().x.len(), 3);
    assert!(
        p.notes
            .iter()
            .any(|n| n.code == "double-row" && n.line == 9)
    );
    // nor is a voltage that differs in the last digit of a double
    let near = s("-1u").replace("\n0 -1u", "\n-3e-14 -1u");
    let p = part(&read(&near), Corner::Typ);
    assert_eq!(p.gnd_clamp.as_ref().unwrap().x.len(), 3);
    // a small step is more than rounding, and named
    for near in [s("-10u"), s("-10u").replace("\n0 -10u", "\n-3e-14 -10u")] {
        let p = part(&read(&near), Corner::Typ);
        assert_eq!(p.gnd_clamp.as_ref().unwrap().x.len(), 3);
        assert!(
            p.notes
                .iter()
                .any(|n| n.msg.contains("0.02 % of the largest"))
        );
    }
    // a larger one is a step of the file
    let near = s("-1m").replace("\n0 -1m", "\n-3e-14 -1m");
    let p = part(&read(&near), Corner::Typ);
    assert_eq!(p.gnd_clamp.as_ref().unwrap().x.len(), 4);
    let e = read(&s("-1m")).part("M", Corner::Typ, &PartOptions::default());
    assert!(e.unwrap_err().to_string().contains("different values"));
}

#[test]
fn a_scheduled_driver_is_refused_for_its_schedule() {
    let s = linear(
        "[Driver Schedule]\nx 1n NA 1n NA\n[Ramp]\ndV/dt_r 0.4/1n NA NA\ndV/dt_f 0.4/1n NA NA",
    )
    .replace("30m", "0")
    .replace("60m", "0");
    let p = part(&read(&s), Corner::Typ);
    let e = p.refusals().remove(0).to_string();
    assert!(e.contains("driver schedule"), "{e}");
}

#[test]
fn receiver_levels() {
    let input = |spec: &str| {
        format!(
            "{}[Model] M\nModel_type Input\nC_comp 1p 1p 1p\n[Voltage Range] 1.5 1.4 1.6\n{spec}\n[End]\n",
            header("m.ibs")
        )
    };
    let t = |s: &str, c| part(&read(&input(s)), c).thresholds.unwrap();
    let a = t("", Corner::Typ);
    assert!(a.assumed && a.vinl == 0.8 && a.vinh == 2.0);
    let a = t(
        "[Model Spec]\nVinl 0.5 0.4 0.6\nVinh 1 0.9 1.1\nVinh+ 1 1 1\nVinh- 0.9 0.9 0.9\nVinl+ 0.6 0.6 0.6\nVinl- 0.5 0.5 0.5",
        Corner::Min,
    );
    assert_eq!((a.vinl, a.vinh, a.assumed), (0.4, 0.9, false));
    assert_eq!(a.hysteresis.unwrap().fall_min, 0.5);
    let a = t(
        "[Receiver Thresholds]\nVth = 750mV\nVinh_ac = +175mV\nVinl_ac=-175mV\nVinh_dc = 100mV\nVinl_dc = -100mV\nThreshold_sensitivity = 0.5\nReference_supply Power_clamp_ref",
        Corner::Max,
    );
    assert_eq!(a.vth, Some(0.75 + 0.5 * (1.6 - 1.5)));
    assert_eq!(a.tracks, Some((Supply::PowerClamp, 0.5)));
    assert_eq!(a.vinh, a.vth.unwrap() + 0.175);
}

#[test]
fn pins_and_pairs() {
    let s = format!(
        "{}[Component] C\n[Package]\nR_pkg 1 NA NA\nL_pkg 1n NA NA\nC_pkg 1p NA NA\n\
         [Pin] signal_name model_name L_pin R_pin C_pin\nA1 dq M 2n 0.1 3p\nA2 dqn M NA NA NA\nP VDD POWER\nX nc NC\nB q MM\n\
         [Diff Pin] inv_pin vdiff tdelay_typ tdelay_min tdelay_max\nA1 A2 NA 1n NA NA\nA1 Z9 0.1 0\n\
         [Pin Mapping] pulldown_ref pullup_ref gnd_clamp_ref power_clamp_ref\nA1 VSS VDD\nA2 VSS VDD NC VDDC\n\
         {}[End]\n",
        header("m.ibs"),
        model("M", &Toy::cmos(), &Contents::default())
    );
    let c = read(&s).component("C").unwrap();
    let p = c.pin("A1").unwrap();
    assert_eq!((p.r, p.l, p.c), (0.1, 2e-9, 3e-12));
    assert_eq!(
        (c.diff[0].vdiff, c.diff[0].tdelay),
        (0.2, [1e-9, 0.0, 1e-9])
    );
    assert_eq!(c.mapping[0].power_clamp.as_deref(), Some("VDD"));
    assert_eq!(
        (
            c.mapping[1].gnd_clamp.as_deref(),
            c.mapping[1].power_clamp.as_deref()
        ),
        (None, Some("VDDC"))
    );
    let r = checked(&s);
    assert!(has(&r, "pin-model").msg.contains("similar: M"));
    assert!(has(&r, "pin").msg.contains("no pin Z9"));
    assert!(has(&r, "pin-mapping").msg.contains("1 signal pins"));
}

#[test]
fn package_matrices() {
    let p = |body: &str| {
        let s = format!(
            "[IBIS Ver] 5.0\n[Define Package Model] four pins\n[Description] d\n[Number Of Pins] 4\n\
             [Pin Numbers]\nA\nB\nC\nD\n[Model Data]\n{body}\n[End Model Data]\n[End Package Model]\n[End]\n"
        );
        let r = checked(&s);
        (read(&s).package_model("four pins").unwrap(), r)
    };
    let full = "[Inductance Matrix] Full_matrix\n[Row] A\n4n 1n\n0.5n 0.2n\n[Row] B\n4n 1n 0.5n\n[Row] C\n4n 1n\n[Row] D\n4n\n";
    let sparse = "[Capacitance Matrix] Sparse_matrix\n[Row] A\nA 2p\nC -0.5p\n[Row] B\nB 2p\n[Row] C\nC 2p\n[Row] D\nD 2p\n";
    let band = "[Resistance Matrix] Banded_matrix\n[Bandwidth] 1\n[Row] A\n1 0.1\n[Row] B\n1 0.2\n[Row] C\n1 0.3\n[Row] D\n1 0.4";
    let (m, r) = p(&format!("{full}{sparse}{band}"));
    assert!(
        m.notes.is_empty() && codes(&r, Level::Warning).is_empty(),
        "{:?}",
        r.notes
    );
    let (l, c, q) = (m.l.unwrap(), m.c.unwrap(), m.r.unwrap());
    assert_eq!(
        (l.get(0, 2), l.get(3, 0), l.get(3, 3)),
        (0.5e-9, 0.2e-9, 4e-9)
    );
    assert_eq!((c.get(2, 0), c.get(0, 1)), (-0.5e-12, 0.0));
    // the band goes on at the first pin
    assert_eq!((q.get(2, 3), q.get(0, 3), q.get(0, 2)), (0.3, 0.4, 0.0));
    let (m, _) = p(&format!("{full}{sparse}{}", band.replace("1 0.4", "1")));
    assert_eq!(m.r.unwrap().get(0, 3), 0.0);
    // a wrong sign in the last digits of a field solver is no error
    let (_, r) = p(&format!(
        "{full}{band}\n{}",
        sparse.replace("C -0.5p", "C 0.01p")
    ));
    assert!(codes(&r, Level::Warning).is_empty() && has(&r, "matrix").msg.contains("noise"));
    for bad in [
        full.replace("[Row] D\n4n\n", "") + sparse,
        full.replace("4n 1n 0.5n", "4n 1n") + sparse,
        full.to_string() + &sparse.replace("C -0.5p", "Q -0.5p"),
        full.to_string() + &sparse.replace("C -0.5p", "C -2.5p"),
        full.to_string() + &sparse.replace("C -0.5p", "C 0.5p"),
        full.to_string(),
    ] {
        assert!(
            codes(&p(&bad).1, Level::Error).contains(&"matrix") || bad == full,
            "{bad}"
        );
        assert!(!codes(&p(&bad).1, Level::Error).is_empty());
    }
}

/// Silent error "restart ... straight-line dV/dt": coarse tables. With straight lines between the
/// rows the current of C_comp would jump at every row.
#[test]
fn coarse_tables_keep_a_smooth_slope() {
    let o = Contents {
        row: 40e-12,
        ..Contents::default()
    };
    let t = Toy {
        c: 5e-12,
        ..Toy::cmos()
    };
    let p = part(&read(&file("M", &t, &o)), Corner::Typ);
    let q = &p.drive.as_ref().unwrap().rise;
    let dt = q.t[1] - q.t[0];
    let jump =
        q.ku.windows(2)
            .fold(0.0, |m, w| fmax(m, (w[1] - w[0]).abs()));
    // the gates move with 60 ps: k changes by at most dt / 60 ps, twice that with the table error
    assert!(jump < 2.0 * dt / 60e-12, "{jump} per {dt:e} s");
}

/// A table that ends too early is told apart from tables that contradict each other.
#[test]
fn unsettled_waveforms() {
    let r = checked(&file("M", &Toy::open_drain(), &Contents::default()));
    assert!(
        has(&r, "dc-levels")
            .msg
            .contains("still moves at the end of the table")
    );
}

/// Random circuits are replayed and broken files never panic; the same bits on every platform and
/// in debug and release builds.
#[test]
fn random_files() {
    let mut digest = 0xcbf2_9ce4_8422_2325u64;
    for seed in 0..60 {
        digest = (digest ^ fuzz::case(seed).digest).wrapping_mul(0x100_0000_01b3);
    }
    assert_eq!(format!("{digest:016x}"), "c8d1a797403c9544");
}

/// Largest error of the charge that the supply has delivered, as a part of all of it, for the
/// circuit `t` under the load `l`: with the extra current and without.
fn supply_charge_error(t: &Toy, ui: f64, l: Load) -> (f64, f64) {
    let o = Contents {
        composite: true,
        ..Contents::default()
    };
    let p = part(&read(&file("M", t, &o)), Corner::Typ);
    let (d, s) = (
        p.drive.as_ref().unwrap(),
        p.supply_current.as_ref().unwrap(),
    );
    let e = bits(ui, &[0, 1, 0, 1, 1, 0, 1, 0, 0, 1, 0]);
    let n = ((12.0 * ui + 1.2e-9) / DT) as usize;
    let pad = t.simulate(false, &e, l, n);
    let truth = t.supply_current(&pad, &t.gates(false, &e, n));
    let time: Vec<f64> = (0..n).map(|i| i as f64 * DT).collect();
    let k = |i: usize| {
        let k = d.at(false, &e, time[i]);
        (k.ku, k.kd)
    };
    let run = simulate(&p, l.r, l.v, l.c, &time, k);
    let all: f64 = truth.iter().sum();
    let (mut a, mut b, mut worst) = (0.0f64, 0.0f64, (0.0, 0.0));
    for i in 0..n {
        let tables = -k(i).0 * p.pullup_at(run.v[i]).0;
        // C_up takes its charge from the supply, whose voltage is constant here
        let up = if i > 0 { run.v[i] - run.v[i - 1] } else { 0.0 };
        a += tables + s.at(false, &e, time[i]) - s.c_up * up / DT - truth[i];
        b += tables - truth[i];
        worst = (fmax(worst.0, a.abs()), fmax(worst.1, b.abs()));
    }
    (worst.0 / all, worst.1 / all)
}

/// The supply current of circuits with a pre-driver, at loads that are not those of the file and
/// with bits shorter than the tables. `up`: half of the die capacitance ends at the supply, which
/// only the difference of the two fixtures says.
#[test]
fn supply_current_of_a_known_driver() {
    for (name, t) in [("cmos", Toy::cmos()), ("boost", Toy::boost())] {
        for up in [0.0, 1e-12] {
            let t = Toy {
                up,
                ..t.with_predriver()
            };
            let mut worst = 0.0;
            for ui in [2000e-12, 300e-12, 200e-12] {
                for (r, v, c) in [
                    (50.0, 0.6, 0.0),
                    (40.0, 1.2, 0.0),
                    (50.0, 0.0, 0.0),
                    (1000.0, 0.6, 5e-12),
                ] {
                    let (with, without) = supply_charge_error(&t, ui, Load { r, v, c });
                    assert!(without > 0.25, "{name} {ui:e} {r}: {without}");
                    worst = fmax(worst, with);
                }
            }
            println!("{name} {up:e}: largest charge error {:.1} %", 100.0 * worst);
            assert!(worst < 0.05, "{name} {up:e}: {worst}");
        }
    }
}

/// Before and after an edge the file's own supply current flows; both edges meet in one level.
#[test]
fn settled_supply_current_is_that_of_the_file() {
    let t = Toy::cmos().with_predriver();
    let o = Contents {
        composite: true,
        ..Contents::default()
    };
    let text = file("M", &t, &o);
    let p = part(&read(&text), Corner::Typ);
    let s = p.supply_current.as_ref().unwrap();
    for high in [false, true] {
        assert!(
            (s.settled(high) - t.bias).abs() < 1e-5,
            "{}",
            s.settled(high)
        );
        let c = s.curve(high);
        assert_eq!(c.i[c.i.len() - 1], s.settled(high));
    }
    for (c, w) in p.composite.iter().zip(&p.waves) {
        assert_eq!(c.wave, w.line);
        for (i, v, high) in [
            (c.i[0], w.v[0], !w.rising),
            (c.i[c.i.len() - 1], w.v[w.v.len() - 1], w.rising),
        ] {
            let k = p.drive.as_ref().unwrap().settled(high).0;
            let sum = s.settled(high) - k * p.pullup_at(v).0;
            assert!((sum - i).abs() < 1e-5, "{sum} {i}");
        }
    }
    // steps as long as allowed miss little of the current
    let c = &s.rise;
    let (mut x, mut worst, mut n) = (c.t[0], 0.0, 0);
    while x < c.t[c.t.len() - 1] {
        let h = s.step_at(true, x);
        let (a, b) = (c.at(x), c.at(x + h));
        for j in 1..8 {
            let u = j as f64 / 8.0;
            worst = fmax(worst, (a + u * (b - a) - c.at(x + u * h)).abs());
        }
        (x, n) = (x + h, n + 1);
    }
    assert!(
        worst < 1.05 * ktab::STEP_TOL * s.size && n < 100,
        "{worst} {n}"
    );
    // one edge without the table: not used, and said
    let at = text.rfind("[Composite Current]").unwrap();
    let first = text[..at].rfind("[Falling Waveform]").unwrap();
    let cut = |s: &str| {
        let a = s.find("[Composite Current]").unwrap();
        let b = s[a + 1..].find('[').map_or(s.len(), |b| a + 1 + b);
        format!("{}{}", &s[..a], &s[b..])
    };
    let first = text[..first].rfind("[Falling Waveform]").unwrap_or(first);
    let less = cut(&cut(&text[first..]));
    let less = format!("{}{less}", &text[..first]);
    let p = part(&read(&less), Corner::Typ);
    assert!(p.supply_current.is_none() && p.drive.is_some());
    assert!(p.notes.iter().any(|n| n.code == "composite"));
    assert!(
        part(&read(&file("M", &t, &Contents::default())), Corner::Typ)
            .supply_current
            .is_none()
    );
}

/// A driver that is switched off in the middle of an edge and on again: the current goes to 0 and
/// comes back to the level of the input, without a jump, also when old events are folded away.
#[test]
fn supply_current_with_the_enable_input() {
    let o = Contents {
        composite: true,
        ..Contents::default()
    };
    // more bias in one level, so that the level counts
    let mut p = part(
        &read(&file("M", &Toy::cmos().with_predriver(), &o)),
        Corner::Typ,
    );
    let d = p.drive.take().unwrap();
    let mut s = p.supply_current.take().unwrap();
    let (n, m) = (s.rise.i.len(), s.fall.i.len());
    for (k, i) in s.rise.i.iter_mut().enumerate() {
        *i += 1e-3 * k as f64 / (n - 1) as f64;
    }
    for (k, i) in s.fall.i.iter_mut().enumerate() {
        *i += 1e-3 * (m - 1 - k) as f64 / (m - 1) as f64;
    }
    let (low, high) = (s.settled(false), s.settled(true));
    assert!(high - low > 0.9e-3);
    let edge = |start, rising| Event::input(Edge { start, rising });
    let long = fmax(s.rise.t[n - 1], fmax(s.fall.t[m - 1], d.length()));
    // on again when the input is low, then a rising edge
    let events = [
        edge(0.0, true),
        Event::enable(300e-12, false, true),
        Event::enable(3.0 * long, true, false),
        edge(5.0 * long, true),
    ];
    let start = Settled::new(true, false);
    let i = |t: f64| s.after(&d, start, &events, t);
    let run = [long; 2];
    let mut c = Course::default();
    c.settle(start);
    let (mut next, mut last) = (0, low);
    for k in 0..(7.0 * long / 1e-12) as usize {
        let t = k as f64 * 1e-12;
        while next < events.len() && events[next].edge.start <= t {
            assert!(c.push_within(run, events[next], t, 64));
            next += 1;
        }
        let now = i(t);
        assert!(
            (now - last).abs() < 0.05 * s.size,
            "jump at {t:e}: {last} {now}"
        );
        let folded = s.after(&d, c.settled, &c.events, t);
        assert!((folded - now).abs() < 1e-15, "{t:e}: {folded} {now}");
        last = now;
    }
    assert_eq!(i(0.0), low);
    assert!(i(2.9 * long).abs() < 1e-15);
    assert!((i(4.9 * long) - low).abs() < 1e-15);
    assert!((i(6.9 * long) - high).abs() < 1e-15);
    // without enable events the sum of the edges
    let e = [edge(0.0, true), edge(250e-12, false)];
    let plain = [e[0].edge, e[1].edge];
    for k in 0..200 {
        let t = k as f64 * 10e-12;
        assert_eq!(s.after(&d, start, &e, t), s.at(false, &plain, t));
    }
}

/// The part of the die capacitance at the supply is found; one fixture says nothing about it.
#[test]
fn capacitance_to_the_supply_from_two_fixtures() {
    for up in [0.0, 0.5e-12, 1e-12] {
        let t = Toy {
            up,
            ..Toy::cmos().with_predriver()
        };
        let mut o = Contents {
            composite: true,
            ..Contents::default()
        };
        let get = |o: &Contents| {
            let p = part(&read(&file("M", &t, o)), Corner::Typ);
            p.supply_current.unwrap().c_up
        };
        let c = get(&o);
        assert!((c - up).abs() < 0.02e-12, "{up:e}: {c:e}");
        // a file that itself puts a quarter of it at the supply: only the rest is missing
        let whole = file("M", &t, &o);
        let line = whole.lines().find(|l| l.starts_with("C_comp ")).unwrap();
        let (a, b) = (0.25 * t.c, 0.75 * t.c);
        let split = format!("C_comp_pullup {a:e} {a:e} {a:e}\nC_comp_pulldown {b:e} {b:e} {b:e}");
        let q = part(&read(&whole.replace(line, &split)), Corner::Typ);
        let c = q.supply_current.unwrap().c_up;
        assert!((c + a - up).abs() < 0.02e-12, "{up:e}: {c:e} beside {a:e}");
        o.waveforms = 1;
        assert_eq!(get(&o), 0.0);
        // without it a pad that is loaded with 5 pF gives a wrong charge
        let l = Load {
            r: 1000.0,
            v: 0.6,
            c: 5e-12,
        };
        let (e, _) = supply_charge_error(&t, 300e-12, l);
        assert!(e < 0.01, "{up:e}: {e}");
    }
}

/// The switches cannot make the pad run away without a load, not even with very little capacitance:
/// a single edge was tested at a weak load, and overlapping ones are passive beyond the ends of the
/// I/V tables at every moment. A single edge of a normal driver keeps its `k` below 0.
#[test]
fn the_switches_never_run_away() {
    for t in [Toy::cmos(), Toy::boost(), Toy::open_drain()] {
        for c in [t.c, 0.02 * t.c, 0.0] {
            let s = file("M", &t, &Contents::default());
            let mut p = part(&read(&s), Corner::Typ);
            p.c_comp = CComp::Lumped(c);
            p.driver();
            let d = p.drive.as_ref().unwrap();
            let low = d.range.iter().any(|r| r.0 < 0.0);
            assert_eq!(d.guard.is_some(), low);
            for q in [&d.rise, &d.fall] {
                let one = [Edge {
                    start: 0.0,
                    rising: q.kd[0] == 1.0,
                }];
                for (i, &t) in q.t.iter().enumerate() {
                    let k = d.at(!one[0].rising, &one, t);
                    assert!((k.ku - q.ku[i]).abs() + (k.kd - q.kd[i]).abs() < 1e-12);
                }
            }
            let supply = p.supplies.pullup;
            let ends = [-9.0, 9.0].map(|x| (x, p.pullup_at(x * supply), p.pulldown_at(x * supply)));
            for gap in [40e-12, 90e-12, 160e-12, 1e-9] {
                let edges: Vec<Edge> = (0..6)
                    .map(|i| Edge {
                        start: gap * i as f64,
                        rising: i % 2 == 0,
                    })
                    .collect();
                let time: Vec<f64> = (0..7000).map(|i| i as f64 * 1e-12).collect();
                let k = |i: usize| {
                    let k = d.at(false, &edges, time[i]);
                    (k.ku, k.kd)
                };
                for (i, t) in time.iter().enumerate() {
                    let (ku, kd) = k(i);
                    for (x, u, d) in ends {
                        assert!(ku * u.1 + kd * d.1 >= -1e-15, "{gap:e} {t:e}: {ku} {kd}");
                        assert!(
                            x * (ku * u.0 + kd * d.0) >= -1e-15,
                            "{gap:e} {t:e}: {ku} {kd}"
                        );
                    }
                }
                // without a capacitance the pad has no single voltage
                for vf in [0.0, supply].into_iter().filter(|_| c > 0.0) {
                    let run = simulate(&p, 1e6, vf, 0.0, &time, k);
                    let ok = |v: &f64| (-supply..2.0 * supply).contains(v);
                    assert!(run.v.iter().all(ok), "{gap:e} {c:e} {vf}");
                }
            }
        }
    }
}

/// A single edge with a `ku` far below 0, as contradicting waveforms give it: some loads let the pad run
/// away without the guard, none with it. Inside the range of the pad nothing changes.
#[test]
fn a_pad_outside_of_its_range_is_not_driven_further() {
    let s = file("M", &Toy::boost(), &Contents::default());
    let mut p = part(&read(&s), Corner::Typ);
    let d = p.drive.clone().unwrap();
    let guard = d.guard.unwrap();
    let mut q = d.fall.clone();
    let n = q.t.len();
    for i in n / 4..3 * n / 4 {
        q.ku[i] = -5.0;
        q.kd[i] = 0.2;
    }
    let supply = p.supplies.pullup;
    let mut far = |guard| {
        let d = Drive::new(d.rise.clone(), q.clone(), guard);
        assert_eq!(d.at_pad((-5.0, 0.2), [0.5 * supply; 2]), None);
        p.drive = Some(d);
        let mut far: f64 = 0.0;
        for r in [10.0, 75.0, 300.0, 5e3, 1e6] {
            for vf in [0.0, supply] {
                // finer than the table: the replay has no step control
                let m = 40 * n;
                let t: Vec<f64> = (0..m)
                    .map(|i| q.t[n - 1] * i as f64 / (m - 1) as f64)
                    .collect();
                let one = [Edge {
                    start: 0.0,
                    rising: false,
                }];
                let d = p.drive.as_ref().unwrap();
                let run = simulate(&p, r, vf, 0.0, &t, |i| {
                    let k = d.at(true, &one, t[i]);
                    (k.ku, k.kd)
                });
                for v in run.v {
                    far = crate::fmax(far, (v / supply - 0.5).abs());
                }
            }
        }
        far
    };
    let (free, held) = (far(None), far(Some(guard)));
    assert!(free > 5.0 && held < 2.0, "{free} {held}");
}

#[test]
fn a_clamp_with_the_wrong_sign_is_reported() {
    let s = |i: &str| {
        let head =
            "[IBIS Ver] 5.0\n[Model] M\nModel_type Input\nC_comp 1p 1p 1p\n[Voltage Range] 1 1 1\n";
        format!("{head}[GND Clamp]\n-1 {i} NA NA\n0 0 NA NA\n1 0 NA NA\n[End]\n")
    };
    // leakage may have either sign
    for i in ["-50m", "5u"] {
        let p = part(&read(&s(i)), Corner::Typ);
        assert!(p.notes.iter().all(|n| n.code != "pushes-away"));
    }
    let p = part(&read(&s("50m")), Corner::Typ);
    let n = p.notes.iter().find(|n| n.code == "pushes-away").unwrap();
    assert!(n.level == Level::Warning && n.line == 6 && n.msg.contains("[GND Clamp] pushes"));
}
