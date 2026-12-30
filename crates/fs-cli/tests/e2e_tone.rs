//! `TONE(...)` words of V and I sources (docs/USER-GUIDE.md 4.8): the same waveform in `.hb`,
//! `.tran` and by its formula; levels as a power; what is refused.

mod common;
use fs_libm::{cos, hypot, pow, sin};
use fs_out::plot::{Column, Plot};
use fs_spec::OutputTimeout as _;
use std::f64::consts::PI;
use std::process::Command;

/// Exit code, plots, log, stderr of a deck.
fn run(name: &str, text: &str) -> (Option<i32>, Vec<Plot>, String, String) {
    let dir = std::env::temp_dir().join(format!("fs-e2e-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let read = |ext: &str| std::fs::read(deck.with_extension(ext)).unwrap_or_default();
    let r = (
        o.status.code(),
        fs_out::raw::read_raw(&read("raw")).map_or(Vec::new(), |f| f.plots),
        fs_out::log::decode_log(&read("log")),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    );
    std::fs::remove_dir_all(&dir).ok();
    r
}

fn real<'a>(p: &'a Plot, name: &str) -> &'a [f64] {
    match p.column(name) {
        Some(Column::Real(v)) => v,
        _ => panic!("no {name}"),
    }
}

/// The line of a node at `f` in a `.hb` result.
fn line(p: &Plot, name: &str, f: f64) -> (f64, f64) {
    let r = (p.x().iter()).position(|x| (x - f).abs() < 1.0).unwrap();
    common::complex(p, name)[r]
}

const AM: &str = "* t\nV1 a 0 0.7 TONE(80Meg v=2 ph=30 am=0.8 fam=1Meg)\nR1 a 0 50\n\
                  I1 0 b TONE(80Meg i=2m, ph = 30) DC 1m\nR2 b 0 1k\n";

#[test]
fn modulated_tone_in_hb_and_tran() {
    let (code, plots, log, err) = run("tone_hb", &format!("{AM}.hb 80Meg 1Meg order=3,2\n.end\n"));
    assert_eq!(code, Some(0), "{log}{err}");
    let at = |node: &str, f: f64| line(&plots[0], node, f);
    // va sin(w t + p): the phasor va (sin p, -cos p)
    let sine = |va: f64, deg: f64| (va * sin(deg.to_radians()), -va * cos(deg.to_radians()));
    for (got, want) in [
        (at("v(a)", 0.0), (0.7, 0.0)),
        (at("v(a)", 80e6), sine(2.0, 30.0)),
        (at("v(a)", 79e6), sine(0.8, 120.0)),
        (at("v(a)", 81e6), sine(0.8, -60.0)),
        (at("v(a)", 1e6), (0.0, 0.0)),
        (at("v(b)", 0.0), (1.0, 0.0)),
        (at("v(b)", 80e6), sine(2.0, 30.0)),
    ] {
        let d = hypot(got.0 - want.0, got.1 - want.1);
        assert!(d < 1e-9, "{got:?} {want:?}");
    }

    let (code, plots, log, err) = run("tone_tr", &format!("{AM}.tran 0 2u 0 1n\n.end\n"));
    assert_eq!(code, Some(0), "{log}{err}");
    let (t, v) = (real(&plots[0], "time"), real(&plots[0], "v(a)"));
    assert!(t.len() > 1000);
    for (t, v) in t.iter().zip(v) {
        let t = t.abs();
        let a = 2.0 * (1.0 + 0.8 * sin(2.0 * PI * 1e6 * t));
        let want = 0.7 + a * sin(2.0 * PI * 80e6 * t + PI / 6.0);
        assert!((v - want).abs() < 2e-6, "{t} {v} {want}");
    }

    // the operating point has the DC value alone
    let (code, plots, log, err) = run("tone_op", &format!("{AM}.op\n.end\n"));
    assert_eq!(code, Some(0), "{log}{err}");
    assert!((real(&plots[0], "v(a)")[0] - 0.7).abs() < 1e-6);
}

/// The mean and the largest lines of a nonlinear circuit against a long transient.
#[test]
fn a_diode_deck_is_tran() {
    let deck = std::fs::read_to_string(common::root().join("tests/decks/hb/src_tone.net")).unwrap();
    let (code, hb, log, err) = run("tone_dhb", &deck);
    assert_eq!(code, Some(0), "{log}{err}");
    let card = deck.lines().find(|l| l.starts_with(".hb")).unwrap();
    let (code, tr, log, err) = run(
        "tone_dtr",
        &deck.replace(card, ".tran 0 3u 2u 50p\n.options reltol=1e-5"),
    );
    assert_eq!(code, Some(0), "{log}{err}");
    let (t, v) = (tr[0].x(), real(&tr[0], "v(a)"));
    let top = line(&hb[0], "v(a)", 80e6);
    let top = hypot(top.0, top.1);
    for f in [0.0, 1e6, 78e6, 79e6, 80e6, 81e6, 160e6] {
        // the saved part is the common period 1 us; time counts from the start of the saving
        let mut z = (0.0, 0.0);
        for k in 1..t.len() {
            let h = 1e6 * (t[k] - t[k - 1]) * if f == 0.0 { 0.5 } else { 1.0 };
            for q in [k - 1, k] {
                let a = 2.0 * PI * f * t[q];
                z = (z.0 + h * v[q] * cos(a), z.1 - h * v[q] * sin(a));
            }
        }
        let h = line(&hb[0], "v(a)", f);
        let d = hypot(z.0 - h.0, z.1 - h.1) / top;
        println!("{f:e}: {h:?} {z:?} {d:.1e}");
        assert!(d < 1e-3, "{f}: {h:?} {z:?}");
    }
}

/// The power arrives in the resistance that is named: `z`, or `Rser` (available power).
#[test]
fn level_as_a_power() {
    let text = "* t\n.param lvl=0\n\
        V1 a 0 TONE(1Meg dbm={lvl}) TONE(1.1Meg dbm={lvl-3}) Rser=50\nR1 a 0 50\n\
        V2 b 0 TONE(1Meg dbm={lvl} z=100)\nR2 b 0 100\n\
        V3 c 0 TONE(1Meg dbm={lvl} z=100) Rser=50\nR3 c 0 100\n\
        I4 0 d TONE(1Meg dbm={lvl} z=75)\nR4 d 0 75\n\
        .step param lvl list -20 0\n.hb 1Meg 1.1Meg order=3\n\
        .print hb P(R1)\n.end\n";
    let (code, plots, log, err) = run("tone_dbm", text);
    assert_eq!(code, Some(0), "{log}{err}");
    assert_eq!(plots.len(), 2);
    // the peak values are said once per source, not per step
    for (line, n) in [
        ("peak value from dbm=", 4),
        (
            "v1: peak value from dbm= (first .step point): -20 dBm into 50 ohm = 0.0632456 V, \
             -23 dBm into 50 ohm = 0.0447744 V",
            1,
        ),
        (
            "i4: peak value from dbm= (first .step point): -20 dBm into 75 ohm = 0.000516398 A",
            1,
        ),
    ] {
        assert_eq!(log.matches(line).count(), n, "{line}: {log}");
    }
    for (p, w) in plots.iter().zip([1e-5, 1e-3]) {
        let power = |node: &str, r: f64, f: f64| {
            let v = line(p, node, f);
            (v.0 * v.0 + v.1 * v.1) / (2.0 * r)
        };
        for (node, r) in [
            ("v(a)", 50.0),
            ("v(b)", 100.0),
            ("v(c)", 100.0),
            ("v(d)", 75.0),
        ] {
            let got = power(node, r, 1e6);
            assert!((got / w - 1.0).abs() < 1e-9, "{node} {got}");
        }
        let got = power("v(a)", 50.0, 1.1e6);
        assert!((got / w / pow(10.0, -0.3) - 1.0).abs() < 1e-9, "{got}");
    }
}

#[test]
fn refused_by_name() {
    for (card, why) in [
        ("V1 a 0 TONE(1Meg dbm=0)", "z=50"),
        ("V1 a 0 TONE(1Meg)", "level is missing"),
        ("V1 a 0 TONE(1Meg v=1 dbm=0 z=50)", "level is missing"),
        ("V1 a 0 TONE(v=1)", "frequency is missing"),
        ("V1 a 0 TONE(1Meg 1)", "without a name"),
        ("V1 a 0 TONE(1Meg i=1)", "i= is not known"),
        ("V1 a 0 TONE(1Meg v=1 z=50)", "z= belongs to dbm="),
        ("V1 a 0 TONE(1Meg v=1 am=80 fam=1k)", "80 % = 0.8"),
        ("V1 a 0 TONE(1Meg v=1 am=0.8)", "both am= and fam="),
        ("V1 a 0 TONE(1Meg v=1 am=0.8 fam=2Meg)", "below the carrier"),
        ("V1 a 0 TONE(0 v=1)", "above 0"),
        ("V1 a 0 TONE(1Meg v=1) SINE(0 1 1Meg)", "another waveform"),
        (
            "V1 a 0 TONE(1.5Meg v=1)",
            "1.5e6 Hz is none of the .hb frequencies",
        ),
    ] {
        let (code, _, log, err) = run(
            "tone_no",
            &format!("* t\n{card}\nR1 a 0 1k\n.hb 1Meg\n.end\n"),
        );
        assert_ne!(code, Some(0), "{card}");
        assert!((log + &err).contains(why), "{card}: {err}");
    }
}

/// `.tran ... steady` with a modulated source: its period is that of the modulation.
#[test]
fn steady_takes_the_period_of_the_modulation() {
    let deck = |stop: &str| {
        format!(
            "* t\nV1 a 0 TONE(80Meg v=1 am=0.8 fam=1Meg)\nR1 a b 1k\nD1 b 0 DX\nC1 b 0 10p\n\
             .model DX D(IS=1e-12)\n.tran 0 {stop} 0 1n steady\n.end\n"
        )
    };
    let (code, _, log, err) = run("tone_st", &deck("20u"));
    assert_eq!(code, Some(0), "{log}{err}");
    assert!(
        log.contains("1.000000e-6 s") || log.contains("1.000000e-06 s"),
        "{log}"
    );
    let (code, _, log, err) = run("tone_ss", &deck("1.5u"));
    assert_eq!(code, Some(0), "{log}{err}");
    assert!(!log.contains("no usable common multiple"), "{log}");
    println!("{log}");
}
