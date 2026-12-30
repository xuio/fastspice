//! `.ac ... hb` through the program (USER-GUIDE 4.9): sideband columns in the raw file and
//! in `.meas`, `.step`, the messages, `--mode ref` and `--mode check`, the refusals. Closed form:
//! a product of the small signal and a sine puts half of it at each sideband, the square of the
//! sine a quarter of it two tones away.

mod common;
use common::{complex, root, tmp_tag, try_run_text};

const DECK: &str = "* product mixer\n\
.param A=1\n\
VL lo 0 SINE(0 {A} 100Meg)\n\
VS rf 0 0 AC 1\n\
B1 o1 0 V=V(lo)*V(rf)\n\
B2 o2 0 V=V(lo)*V(lo)*V(rf)\n\
R1 o1 0 1k\n\
R2 o2 0 1k\n\
.step param A list 1 2\n\
.hb 100Meg order=4\n\
.ac list 110Meg 130Meg hb\n\
.meas ac if FIND mag(V(o1@-1)) AT=110Meg\n\
.meas ac two FIND re(V(o2@2)) AT=130Meg\n\
.end\n";

#[test]
fn sidebands_in_raw_and_meas() {
    let runs: Vec<_> = (["run", "ref", "check"].iter())
        .map(|m| try_run_text("achb", DECK, &["--mode", m]).unwrap_or_else(|e| panic!("{e}")))
        .collect();
    for r in &runs {
        assert_eq!(r.plots.len(), 2);
        for (p, a) in r.plots.iter().zip([1.0f64, 2.0]) {
            let is = |col: &str, re: f64, im: f64| {
                let v = complex(p, &col.to_lowercase());
                assert_eq!(v.len(), 2, "{col}");
                for z in v {
                    let d = fs_libm::hypot(z.0 - re, z.1 - im);
                    assert!(d < 1e-7 * a * a, "{col}: {z:?}, not ({re}, {im})");
                }
            };
            is("V(rf)", 1.0, 0.0);
            is("V(o1)", 0.0, 0.0);
            // sin wt = (e^jwt - e^-jwt) / 2j
            is("V(o1@1)", 0.0, -0.5 * a);
            is("V(o1@-1)", 0.0, 0.5 * a);
            is("V(o2)", 0.5 * a * a, 0.0);
            // beyond the default sidebands: written because a .meas names it, and only that one
            is("V(o2@2)", -0.25 * a * a, 0.0);
            assert!(p.column("v(o2@-2)").is_none());
        }
        // the log has LTspice's form of a step table: `  1\t0.5\t1.1e+008`
        let row = |name: &str| -> Vec<f64> {
            let t = &r.log[r.log.find(&format!("Measurement: {name}")).expect(name)..];
            (t.lines().skip(2).take(2))
                .map(|l| {
                    let v = l.split_whitespace().nth(1).unwrap();
                    let v = v.trim_start_matches('(').split([',', 'd']).next().unwrap();
                    v.parse().unwrap_or_else(|_| panic!("{l}"))
                })
                .collect()
        };
        for (name, want) in [("if", [0.5, 1.0]), ("two", [0.25, 1.0])] {
            for (v, w) in row(name).iter().zip(want) {
                // complex results are printed in dB
                let db = 20.0 * fs_libm::log10(w);
                assert!((v - db).abs() < 1e-4, "{name}: {v} is not {db}\n{}", r.log);
            }
        }
        assert!(r.log.contains("more left out"), "{}", r.log);
        assert!(!r.stderr.contains("WARNING"), "{}", r.stderr);
    }
}

#[test]
fn too_few_harmonics_is_on_stderr() {
    let deck = "* t\nVL a 0 SINE(0 2 100Meg) AC 1\nR1 a b 1k\nD1 b 0 DX\n\
                .model DX D(IS=1e-14)\n.hb 100Meg order=3\n.ac list 110Meg hb\n.end\n";
    let r = try_run_text("achbfew", deck, &[]).unwrap_or_else(|e| panic!("{e}"));
    let line = "WARNING: .ac hb: too few harmonics for the small signal (order=3): with order=7";
    assert!(r.stderr.contains(line), "{}", r.stderr);
    assert!(r.log.contains(line), "{}", r.log);
}

#[test]
fn refusals() {
    let run = |cards: &str| {
        let t = format!("* t\nV1 a 0 SINE(0 1 1Meg) AC 1\nR1 a b 1k\nR2 b 0 1k\n{cards}.end\n");
        try_run_text("achbno", &t, &[]).err().unwrap_or_default()
    };
    let e = run(".ac list 1k hb\n");
    assert!(e.contains("fs:hb:no-card"), "{e}");
    let e = run(".hb 1Meg\n.ac list 1k hb\n.net I(R2) V1\n");
    assert!(e.contains("fs:hb:net"), "{e}");
}

/// Van der Pol's oscillator: a weak tone does not hold it. Every `.step` point is checked, the
/// check changes no value, and the outputs do not depend on `--jobs`.
#[test]
fn an_unstable_state_is_said_at_its_step() {
    let deck = |o: &str| {
        format!(
            "* vdp\n.step param a list 60m 20m 50m 30m\nIS 0 x SINE(0 {{a}} 3Meg)\nL1 x 0 1u Rser=0\n\
             C1 x 0 1n\nB1 x 0 I=-2m*V(x)+1m*V(x)**3\n.hb 3Meg order=15\n{o}.end\n"
        )
    };
    let run = |o: &str, args: &[&str]| {
        try_run_text("hbstable", &deck(o), args).unwrap_or_else(|e| panic!("{e}"))
    };
    let on = run("", &["--jobs", "1"]);
    let said = |t: &str| {
        t.matches("WARNING: .hb: the solution is not stable")
            .count()
    };
    assert_eq!(said(&on.log), 2, "{}", on.log);
    assert!(said(&on.stderr) >= 1, "{}", on.stderr);
    let two = run("", &["--jobs", "3"]);
    let off = run(".options fs_hbstable=0\n", &["--jobs", "1"]);
    assert_eq!(said(&off.log) + said(&off.stderr), 0);
    for other in [&two, &off] {
        assert_eq!(on.plots.len(), other.plots.len());
        for (a, b) in on.plots.iter().zip(&other.plots) {
            assert_eq!(complex(a, "v(x)"), complex(b, "v(x)"));
            assert_eq!(complex(a, "i(l1)"), complex(b, "i(l1)"));
        }
    }
    assert_eq!(said(&two.log), 2);
    run("", &["--mode", "check"]);
}

#[test]
fn loop_gain_line_is_in_the_log() {
    let deck = "* t\n.param A=0.2\nVRF s 0 SINE(0 {A} 10Meg)\nRS s in 1k\nE1 o1 0 0 in 1000\nR1 o1 o2 1k\n\
                C1 o2 0 1u\nD1 o2 0 DX\nVP o2 fb 0\nRF fb in 1k\n.model DX D(IS=1e-12)\n.hb 10Meg order=15\n\
                .ac dec 20 10 10Meg hb\n.loopgain VP\n.meas ac pm FIND ph(loopgain(vp)) AT=1k\n.end\n";
    let r = try_run_text("hbloop", deck, &[]).unwrap_or_else(|e| panic!("{e}"));
    assert!(r.log.contains("Loop gain vp: F(0dB) = "), "{}", r.log);
    assert!(r.log.contains("not the verdict"), "{}", r.log);
    assert!(r.plots[0].column("loopgain(vp)").is_some());
}

/// The mixer of USER-GUIDE 4.9 (LO 100 MHz, RF 101 to 121 MHz, IF 1 to 21 MHz) with a part from a
/// file that starts at 50 MHz: the log says that the IF lies below the file, also below its noise
/// data. Without the word `hb` nothing of the kind is there to be said.
#[test]
fn sideband_below_the_first_point_of_a_file() {
    let dir = std::env::temp_dir().join(format!("fs-achbsnp-{}", tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, text: &str| {
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        p.display().to_string()
    };
    // a coupling capacitor of 200 nF, which cannot be read from the file's low end; an amplifier
    // with noise data
    let mut cap = String::from("# HZ S RI R 50\n");
    for k in 1..=60 {
        let f = 50e6 * f64::from(k);
        let u = -1.0 / (std::f64::consts::TAU * f * 200e-9 * 100.0);
        // measurement scatter of 1e-3
        let e = (1e-3 * (f64::from(k * k * 7 % 13) / 6.0 - 1.0)).abs();
        let (r, t) = (
            format!("{e:e} {u:e}"),
            format!("{:e} {:e}", 1.0 - e, -u - e),
        );
        cap += &format!("{f} {r} {t} {t} {r}\n");
    }
    let cap = write("cap.s2p", &cap);
    let amp = write(
        "amp.s2p",
        "# HZ S RI R 50\n0 0.1 0 2 0 0 0 0.1 0\n5e7 0.1 0 2 0 0 0 0.1 0\n1e9 0.1 0 2 0 0 0 0.1 0\n2e9 0.1 0 2 0 0 0 0.1 0\n4e9 0.1 0 2 0 0 0 0.1 0\n\
         5e7 1 0.2 0 0.2\n4e9 1 0.2 0 0.2\n",
    );
    let run = |part: &str, card: &str, hb: &str| {
        let deck = format!(
            "* mixer\nVLO lo 0 SINE(0.2 0.8 100Meg)\nVRF rf lo 0 AC 1\nR1 rf a 50\nD1 a b DX\nR2 b 0 200\n\
             .snp F {part}\nX1 b c F\nR3 c 0 50\n.model DX D(IS=1e-12 CJO=1p)\n{hb}{card}\n.end\n"
        );
        try_run_text("achbsnp", &deck, &[])
            .unwrap_or_else(|e| panic!("{e}\n{deck}"))
            .log
    };
    let hb = ".hb 100Meg order=31\n";
    let begins = "starts at 50 MHz, the analysis at 1 MHz";
    let gap = "it has no points between 0 Hz and 50 MHz";
    let noise = "its noise data covers 50 MHz to 4 GHz, the analysis 1 MHz to";
    let cap = format!("\"{cap}\" dc=open");
    let amp = format!("\"{amp}\" active=1");
    let log = run(&cap, ".ac lin 11 101Meg 121Meg hb", hb);
    assert!(log.contains(begins) && log.contains(gap), "{log}");
    let log = run(&amp, ".noise V(c) VRF lin 11 101Meg 121Meg hb", hb);
    assert!(log.contains(noise), "{log}");
    // .hb alone is at 100 MHz and above
    for (part, card, hb) in [
        (&cap, ".ac lin 11 101Meg 121Meg", ""),
        (&cap, "", hb),
        (&amp, ".noise V(c) VRF lin 11 101Meg 121Meg", ""),
    ] {
        let log = run(part, card, hb);
        assert!(!log.contains("the analysis at"), "{card}: {log}");
        assert!(!log.contains("no points between"), "{card}: {log}");
        assert!(!log.contains("its noise data covers"), "{card}: {log}");
    }
    let log = run(&cap, ".ac list 160Meg hb", ".hb 100Meg order=2\n");
    // sidebands: 160 - 200 = -40 MHz is below the file
    assert!(log.contains("the analysis at 40 MHz"), "{log}");
    // two tones: their difference is a line of .hb itself
    let log = run(&cap, "", ".hb 100Meg 110Meg order=5\n");
    assert!(log.contains("the analysis at 10 MHz"), "{log}");
    std::fs::remove_dir_all(&dir).ok();
}

/// The example of USER-GUIDE 4.9: a converter whose loop sets its own pulse width. With a
/// width of the comparison there is a solution; its answer at 10 kHz is that of `.tran` with the
/// plain comparison (21.0 mV for 2 mV). Without one the message names the element and the way out;
/// the amplifier with its limits only bends and is not named.
#[test]
fn regulator_that_sets_its_own_pulse_width() {
    let deck = std::fs::read_to_string(root().join("docs/examples/hb/regulator.cir")).unwrap();
    let deck = deck.replace("order=255", "order=63");
    let r = try_run_text("hbreg", &deck, &[]).unwrap_or_else(|e| panic!("{e}"));
    // (20.44 dB = 10.52; the margin: LC at 10.7 kHz, zero at 4.3 kHz, 11 degrees by hand)
    for part in [
        "g10k: mag(v(out))=(20.4",
        "Loop gain vp: F(0dB) = 14.9",
        "Phase Margin = 10.",
    ] {
        assert!(r.log.contains(part), "{part}: {}", r.log);
    }
    let narrow = "limit((V(c)-V(r))/10m+0.5,0,1)";
    assert!(deck.contains(narrow));
    let plain = deck
        .replacen(narrow, "if(V(c)>V(r),1,0)", 1)
        .replace("order=63", "order=15");
    let e = try_run_text("hbreg0", &plain, &[])
        .err()
        .expect("no solution");
    for part in [
        "b1 switches at an instant that depends on the solution",
        "for .hb give the comparison",
        "limit(",
    ] {
        assert!(e.to_lowercase().contains(part), "{part}: {e}");
    }
}
