//! `max`, `min`, `limit` and comparisons in `.meas` cards of `.ac`, `.ac ... hb` and `.hb`:
//! dB values by their sign, signals by magnitude with one NOTICE per card.

mod common;
use fs_spec::OutputTimeout as _;
use std::process::Command;

/// Log and stderr of a run.
fn run(name: &str, text: &str) -> (String, String) {
    let dir = std::env::temp_dir().join(format!("fs-e2e-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["--meas-f64", "-b"])
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(o.status.success(), "{err}");
    let log = std::fs::read(deck.with_extension("log")).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    (fs_out::log::decode_log(&log), err)
}

/// Real part of a `(re,im)` or plain result, one per step.
fn values(log: &str, name: &str) -> Vec<f64> {
    let num = |s: &str| -> f64 {
        let s = s.trim().trim_start_matches('(');
        s.split([',', ')', ' ']).next().unwrap().parse().unwrap()
    };
    let head = format!("{name}: ");
    if let Some(l) = log.lines().find(|l| l.starts_with(&head)) {
        return vec![num(l.rsplit_once('=').unwrap().1)];
    }
    let mut lines = log.lines();
    assert!(
        lines.any(|l| l == format!("Measurement: {name}")),
        "no {name}: {log}"
    );
    (lines.skip(1))
        .map_while(|l| l.split('\t').nth(1).map(num))
        .collect()
}

fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-5 * (1.0 + b.abs()), "{a}, not {b}");
}

fn orders<'a>(text: &'a str, card: &str) -> Vec<&'a str> {
    let head = format!("NOTICE: core:meas:order: .meas {card}:");
    text.lines().filter(|l| l.contains(&head)).collect()
}

#[test]
fn ac_cards() {
    // a divider with an inverting gain: V(b) = -0.1 A, V(c) = 0.5 A
    let (log, err) = run(
        "order",
        "* order\n.param A=1\nV1 a 0 AC {A}\nE1 b 0 a 0 -0.1\nR1 b 0 1k\nR2 a c 1k\nR3 c 0 1k\n\
         .step param A list 1 10\n.ac list 1k\n.options meascplxfmt=cartesian measdgt=12\n\
         .meas ac d1 FIND max(db(V(b)),-60) AT=1k\n.meas ac d2 FIND min(db(V(b)),-60) AT=1k\n\
         .meas ac d3 FIND limit(db(V(b)),-10,5) AT=1k\n.meas ac d4 PARAM max(d1,d2)\n\
         .meas ac n1 PARAM max(-20,-60)\n.meas ac n2 FIND max(re(V(b)),-0.5) AT=1k\n\
         .meas ac s1 FIND max(V(b),V(c)) AT=1k\n.meas ac s2 FIND min(V(b),V(c)) AT=1k\n\
         .meas ac s3 FIND if(V(b)>0.05,1,2) AT=1k\n.end\n",
    );
    let is = |name: &str, a: f64, b: f64| {
        let v = values(&log, name);
        assert_eq!(v.len(), 2, "{name}: {log}");
        close(v[0], a);
        close(v[1], b);
    };
    is("d1", -20.0, 0.0);
    is("d2", -60.0, -60.0);
    is("d3", -10.0, 0.0);
    is("d4", -20.0, 0.0);
    is("n1", -20.0, -20.0);
    is("n2", -0.1, -0.5);
    is("s1", 0.5, 5.0);
    is("s2", -0.1, -1.0);
    is("s3", 1.0, 1.0);
    for quiet in ["d1", "d2", "d3", "d4", "n1", "n2"] {
        assert!(
            orders(&log, quiet).is_empty() && orders(&err, quiet).is_empty(),
            "{quiet}: {log}"
        );
    }
    for (card, what) in [("s1", "max()"), ("s2", "min()"), ("s3", ">")] {
        // one per card in the terminal, one per step in the log
        let l = orders(&err, card);
        assert_eq!(l.len(), 1, "{card}: {err}");
        assert!(
            l[0].contains(&format!("{what} of a complex signal goes by its magnitude"))
                && l[0].ends_with("(2 of 2 points)"),
            "{err}"
        );
        assert_eq!(orders(&log, card).len(), 2, "{log}");
    }
}

#[test]
fn hb_and_sideband_cards() {
    // v = -3 + 2 sin: the mean value has a sign
    let (log, err) = run(
        "orderhb",
        "* order\nV1 a 0 SINE(-3 2 1k)\nR1 a 0 1k\nV2 b 0 1\nR2 b 0 1k\n.hb 1k order=3\n\
         .options meascplxfmt=cartesian measdgt=12\n\
         .meas hb m0 FIND max(V(a),1) AT=0\n.meas hb l1 FIND max(db(V(a)),-60) AT=1k\n\
         .meas hb s1 FIND mag(max(V(a),1)) AT=1k\n.end\n",
    );
    close(values(&log, "m0")[0], 1.0);
    close(values(&log, "l1")[0], 20.0 * fs_libm::log10(2.0));
    close(values(&log, "s1")[0], 2.0);
    assert!(
        orders(&err, "m0").is_empty() && orders(&err, "l1").is_empty(),
        "{err}"
    );
    assert_eq!(orders(&err, "s1").len(), 1, "{err}");

    // V(o) at the sideband -1 = 0.5 of the small signal
    let (log, err) = run(
        "orderachb",
        "* order\nVL lo 0 SINE(0 1 100Meg)\nVS rf 0 0 AC 1\nB1 o 0 V=V(lo)*V(rf)\nR1 o 0 1k\n\
         .hb 100Meg order=4\n.ac list 110Meg hb\n.options meascplxfmt=cartesian measdgt=12\n\
         .meas ac d FIND max(db(V(o@-1)),-60) AT=110Meg\n\
         .meas ac s FIND mag(max(V(o@-1),0.1)) AT=110Meg\n.end\n",
    );
    close(values(&log, "d")[0], 20.0 * fs_libm::log10(0.5));
    close(values(&log, "s")[0], 0.5);
    assert!(orders(&err, "d").is_empty(), "{err}");
    assert_eq!(orders(&err, "s").len(), 1, "{err}");
}

/// Real numbers in a transient are compared as they are.
#[test]
fn transients_keep_their_rule() {
    let (log, err) = run(
        "ordertran",
        "* order\nV1 a 0 PWL(0 -1 1m 1)\nR1 a 0 1k\n.tran 0 1m 0 10u\n.options measdgt=12\n\
         .meas tran m FIND max(V(a),0.5) AT=0.1m\n.meas tran n FIND min(V(a),0.5) AT=0.1m\n\
         .meas tran c FIND if(V(a)>0.5,1,2) AT=0.1m\n.meas tran l FIND limit(V(a),-0.5,0.5) AT=0.1m\n\
         .end\n",
    );
    for (n, v) in [("m", 0.5), ("n", -0.8), ("c", 2.0), ("l", -0.5)] {
        close(values(&log, n)[0], v);
    }
    assert!(!err.contains("core:meas:order"), "{err}");
}

/// The dB of a negative voltage counts with its sign in `.tran`, `.dc` and `.op`, also over
/// `.step`: -0.1 V is -20 dB as 0.1 V is, 1e-4 V is -80 dB.
#[test]
fn db_of_a_negative_voltage() {
    for (an, at) in [("tran", " AT=0.5m"), ("dc", " AT=0.5"), ("op", "")] {
        let card = match an {
            "tran" => ".tran 1m",
            "dc" => ".dc Vx 0 1 0.1",
            _ => ".op",
        };
        // `.op` has no abscissa: PARAM
        let find = if an == "op" { "PARAM" } else { "FIND" };
        let deck = format!(
            "* db\n.param A=1\nV1 a 0 {{A}}\nR1 a 0 1k\nVx x 0 0\nR2 x 0 1k\n\
             .step param A list -0.1 -1e-4 1e-4 0.1\n{card}\n.options measdgt=12\n\
             .meas {an} d {find} db(V(a)){at}\n.meas {an} hi {find} max(db(V(a)),-60){at}\n\
             .meas {an} lo {find} min(db(V(a)),-60){at}\n\
             .meas {an} li {find} limit(db(V(a)),-70,-30){at}\n\
             .meas {an} ma {find} abs(db(V(a))){at}\n.meas {an} p PARAM max(d,-60)\n\
             .meas {an} c PARAM if(d>-60,1,0)\n.meas {an} n PARAM max(db(-0.1),-60)\n.end\n"
        );
        let (log, err) = run("orderdb", &deck);
        for (n, big, small) in [
            ("d", -20.0, -80.0),
            ("hi", -20.0, -60.0),
            ("lo", -60.0, -80.0),
            ("li", -30.0, -70.0),
            ("ma", 20.0, 80.0),
            ("p", -20.0, -60.0),
            ("c", 1.0, 0.0),
            ("n", -20.0, -20.0),
        ] {
            let v = values(&log, n);
            assert_eq!(v.len(), 4, "{an} {n}: {log}");
            for (v, want) in v.into_iter().zip([big, small, small, big]) {
                assert!((v - want).abs() < 1e-5, "{an} {n}: {v}, not {want}");
            }
        }
        assert!(!err.contains("core:meas:order"), "{err}");
    }
}

/// The level of a sample that is exactly 0 in a sweep with negative values.
#[test]
fn the_level_of_an_exact_zero() {
    let (log, _) = run(
        "zero",
        "* zero\nV1 x 0 0\nR1 x 0 1k\n.dc V1 -1 1 1\n\
         .meas dc hit MAX if(db(V(x))<-40,1,0)\n\
         .meas dc refhit MAX if(db(abs(V(x)))<-40,1,0)\n.end\n",
    );
    assert_eq!(values(&log, "hit"), [1.0]);
    assert_eq!(values(&log, "refhit"), [1.0]);
}

/// The first point of an `.ac` at 0 Hz, where the voltage across R1 is exactly 0, is not the
/// `MAX` of its level; `AVG` has no number, as in 1.1.0, and says why.
#[test]
fn a_first_point_at_zero_hertz() {
    let (log, err) = run(
        "dc0",
        "* dc0\nV1 a 0 AC 1\nR1 a b 1k\nC1 b 0 1u\n.ac lin 5 0 1000\n.options meascplxfmt=cartesian measdgt=12\n\
         .meas ac hi max db(V(a)-V(b))\n.meas ac hi1 max db(V(a)-V(b)) from=250\n\
         .meas ac lo min db(V(a)-V(b))\n.meas ac mean avg db(V(a)-V(b))\n.end\n",
    );
    let hi = values(&log, "hi");
    assert_eq!(hi, values(&log, "hi1"));
    let w = 2.0 * std::f64::consts::PI * 250.0 * 1e-3;
    close(hi[0], 20.0 * fs_libm::log10(w / fs_libm::hypot(w, 1.0)));
    assert!(log.contains("mean: AVG(db(v(a)-v(b)))=nan"), "{log}");
    for text in [&log, &err] {
        let [lo] = orders(text, "lo")[..] else {
            panic!("{text}")
        };
        assert!(lo.contains("the smallest would be minus infinity"), "{lo}");
        let [mean] = orders(text, "mean")[..] else {
            panic!("{text}")
        };
        assert!(mean.contains("exactly 0"), "{mean}");
    }
}

/// `db()` of a line of `.hb` is that of its size, whatever its phase, a real number; it was
/// the complex logarithm, 27.3 at 90 degrees for -1, and the line of 0 dB counted as small.
#[test]
fn the_db_of_a_line() {
    let (log, _) = run(
        "dbhb",
        "* db\nV1 a 0 SINE(0 1 1Meg)\nR1 a 0 1k\n.hb 1Meg order=3\n.print hb db(-V(a)) db(V(a))\n\
         .meas hb m1 FIND db(-V(a)) AT=1Meg\n.meas hb m2 FIND 20*log10(V(a)) AT=1Meg\n\
         .meas hb m3 FIND max(db(V(a)),-60) AT=2Meg\n.meas hb m4 FIND db(V(a)) AT=2Meg\n.end\n",
    );
    for (name, want) in [("m1", 0.0), ("m2", 0.0), ("m3", -60.0)] {
        close(values(&log, name)[0], want);
    }
    assert_eq!(values(&log, "m4"), [f64::NEG_INFINITY]);
    let row = |f: &str| -> Vec<f64> {
        let l = log.lines().find(|l| l.trim_start().starts_with(f));
        let l = l.unwrap_or_else(|| panic!("no {f}: {log}"));
        (l.split_whitespace().skip(1))
            .map(|x| x.parse().unwrap())
            .collect()
    };
    assert_eq!(row("0.000000e+00"), [f64::NEG_INFINITY; 2]);
    let line = row("1.000000e+06");
    assert!(
        line.len() == 2 && line.iter().all(|x| x.abs() < 1e-9),
        "{line:?}"
    );
    assert!(log.contains("2 of 4 lines not shown"), "{log}");
}
