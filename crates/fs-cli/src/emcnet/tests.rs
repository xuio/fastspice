use super::*;

#[test]
fn catalogue_is_consistent() {
    let mut seen = std::collections::BTreeSet::new();
    for n in catalog() {
        assert!(seen.insert(n.name), "{} twice", n.name);
        assert!(std::ptr::eq(find(n.name).unwrap(), n));
        let s = n.subckt();
        assert!(
            s.starts_with(&format!(".subckt {} {}", n.name, n.pins.join(" "))),
            "{}",
            n.name
        );
        assert!(s.ends_with(&format!("\n.ends {}\n", n.name)), "{}", n.name);
        // every pin is used by a part
        let words: Vec<&str> = s
            .lines()
            .skip(1)
            .filter(|l| !l.starts_with('*'))
            .flat_map(str::split_whitespace)
            .collect();
        for p in n.pins {
            assert!(words.contains(p), "{}: pin {p} hangs in the air", n.name);
        }
        if n.is_generator() {
            assert_eq!(n.pins, ["p", "n"], "{}", n.name);
            // the loops have more parameters, with these two in front
            let rest = n.params.strip_prefix("level=0 t0=0").expect(n.name);
            assert_eq!(
                !rest.is_empty(),
                n.name.starts_with("gen_hloop"),
                "{}",
                n.name
            );
            assert!(n.name.starts_with("gen_"));
        } else {
            assert_eq!(n.duration(), 0.0);
            // eut1..N, ae1..N first
            let w = n.pins.iter().filter(|p| p.starts_with("eut")).count();
            assert!(
                w > 0 && n.pins[w].starts_with("ae1") && n.pins[2 * w - 1] == format!("ae{w}"),
                "{}",
                n.name
            );
        }
        // each unconfirmed number is named in the text
        assert_eq!(n.open().len(), n.unconfirmed.len(), "{}", n.name);
        assert_eq!(
            ["* UNCONFIRMED", "* estimate", "* own choice"]
                .iter()
                .map(|k| s.matches(k).count())
                .sum::<usize>(),
            n.unconfirmed.len(),
            "{}",
            n.name
        );
    }
}

/// A list of the numbers nobody has compared with the standards. While one exists, no version
/// after 1.1.0 can pass its tests: the release needs them confirmed or taken out. (With
/// FS_RELEASE_CHECK=1 the test fails at 1.1.0 too.)
#[test]
fn release_check_no_unconfirmed_numbers() {
    let mut open = fs_emi::standards::unconfirmed();
    open.retain(|u| u.open());
    let list: String = open.iter().fold(String::new(), |s, u| {
        s + &format!("\n  {}: {}: {}", u.standard, u.name, u.what)
    });
    if env!("CARGO_PKG_VERSION") == "1.1.0" && std::env::var_os("FS_RELEASE_CHECK").is_none() {
        eprintln!(
            "{} numbers of standards are not confirmed yet:{list}",
            open.len()
        );
        return;
    }
    assert!(
        open.is_empty(),
        "{} numbers of standards are not confirmed:{list}",
        open.len()
    );
}

#[test]
fn command_line() {
    let go = |a: &[&str]| {
        let args: Vec<String> = a.iter().map(|s| s.to_string()).collect();
        let (mut o, mut e) = (String::new(), String::new());
        (run(&args, &mut o, &mut e), o, e)
    };
    let (c, o, _) = go(&["list"]);
    assert!(c == 0 && catalog().iter().all(|n| o.contains(n.name)));
    let (c, o, _) = go(&["list", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&o).unwrap();
    assert_eq!(
        (c, v["networks"].as_array().unwrap().len()),
        (0, catalog().len())
    );
    let (c, o, _) = go(&["write", "lisn_50u_1", "-o", "-"]);
    assert_eq!((c, o), (0, find("lisn_50u_1").unwrap().lib_text()));
    let (c, _, e) = go(&["write", "lisn_50u_9"]);
    assert!(c == 2 && e.contains("did you mean"), "{e}");
    assert_eq!(go(&["write", "all", "-o", "-"]).0, 2);
    assert_eq!(go(&["wrote"]).0, 2);
}

/// Lengths of the generators, against what the formulas give by hand.
#[test]
fn durations() {
    let d = |n: &str| find(n).unwrap().duration();
    // 5/50 ns pulse: 51 ns x ln(100 x 0.92 / 0.9) = about 0.24 us; bursts: 74 periods more
    assert!(
        (0.2e-6..0.3e-6).contains(&d("gen_burst_pulse")),
        "{}",
        d("gen_burst_pulse")
    );
    assert!((d("gen_burst_5k") - d("gen_burst_pulse") - 74.0 / 5e3).abs() < 1e-9);
    // 50 us and 700 us half-value times: 4 to 8 of them
    assert!(
        (200e-6..400e-6).contains(&d("gen_surge")),
        "{}",
        d("gen_surge")
    );
    assert!(
        (3e-3..6e-3).contains(&d("gen_telecom")),
        "{}",
        d("gen_telecom")
    );
    // envelopes: the last peak above 1 % lies within half a period before tau x ln(100 x A)
    let ring = d("gen_ring_12");
    assert!((44.6e-6..49.7e-6).contains(&ring), "{ring}");
    assert!(
        (180e-6..220e-6).contains(&d("gen_dosc_100k")),
        "{}",
        d("gen_dosc_100k")
    );
}

#[test]
fn field_rule_and_inputs() {
    use super::field::{Conductor, Line, Wave, rule};
    // 50 mm: free to 120 MHz, warned to 600 MHz
    assert_eq!(rule(0.05, 119e6), Ok(None));
    let w = rule(0.05, 121e6).unwrap().unwrap();
    assert!(w.contains("7 dB") && w.contains("119.9"), "{w}");
    assert!(rule(0.05, 599e6).unwrap().is_some());
    assert!(rule(0.05, 601e6).unwrap_err().contains("1/10"));
    let good = Line {
        length: 1.0,
        height: 0.05,
        conductor: Conductor::Wire { radius: 5e-4 },
        wave: Wave {
            azimuth: 0.0,
            elevation: 0.0,
            vertical: true,
        },
    };
    // 60 arcosh(h / a); 50 ohm trace in air: about 4.9 times as wide as high
    assert!((good.z0() - 317.8).abs() < 0.3, "{}", good.z0());
    let trace = |width| Line {
        conductor: Conductor::Trace { width },
        height: 1e-3,
        ..good
    };
    assert!((trace(4.9e-3).z0() - 50.0).abs() < 1.0);
    // the two approximations differ by 0.4 % where they meet, less than their own error
    assert!((trace(0.999e-3).z0() - trace(1.001e-3).z0()).abs() < 1.0);
    assert!(good.subckt("x", 100e6).unwrap().1.is_none());
    assert!(good.subckt("x", 300e6).unwrap().0.contains("* WARNING"));
    assert!(good.subckt("x", 1e9).is_err() && good.subckt("x", f64::NAN).is_err());
    for bad in [
        Line {
            length: 0.1,
            ..good
        },
        Line {
            height: f64::NAN,
            ..good
        },
        Line {
            conductor: Conductor::Wire { radius: 0.03 },
            ..good
        },
        Line {
            wave: Wave {
                elevation: -5.0,
                ..good.wave
            },
            ..good
        },
    ] {
        assert!(bad.subckt("x", 1e6).is_err(), "{bad:?}");
    }
    let go = |a: &str| {
        let args: Vec<String> = a.split(' ').map(str::to_string).collect();
        let (mut o, mut e) = (String::new(), String::new());
        (run(&args, &mut o, &mut e), o, e)
    };
    let all = "field --length 1 --height 50m --radius 0.5m --azimuth 0 --elevation 0 --pol v -o -";
    let (c, o, e) = go(&format!("{all} --fmax 100meg"));
    assert!(c == 0 && e.is_empty() && o.contains(&good.subckt("field_line", 100e6).unwrap().0));
    let (c, _, e) = go(&format!("{all} --fmax 300meg"));
    assert!(c == 0 && e.starts_with("WARNING: "), "{e}");
    for (bad, word) in [
        ("--fmax 1g", "1/10"),
        ("", "--fmax is missing"),
        ("--fmax x", "not a number"),
        ("--fmax 1meg --width 1m", "either"),
        ("--fmax", "needs a value"),
        ("--fmax 1meg --depth 3", "unexpected"),
    ] {
        let (c, _, e) = go(format!("{all} {bad}").trim());
        assert!(c == 2 && e.contains(word), "{bad}: {e}");
    }
}

/// Coupling and decoupling where the text of the standard and the first version differed.
#[test]
fn values_of_the_text() {
    for (net, part) in [
        ("lisn_5u_1", "Cs1 ae1 ref 2e-6"),
        ("ring_cdn_ll", "Cc src eut1 3e-6"),
        ("ring_cdn_lg_2", "Cc src eut1 3e-6"),
        ("dosc_cdn_fast_1", "Lk cc ref 0.0015"),
    ] {
        let s = find(net).unwrap().subckt();
        assert!(s.contains(part), "{net}: {part}: {s}");
    }
}
