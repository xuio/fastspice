//! `fastspice level` (docs/USER-GUIDE.md 4.8): the level at which a `.meas` result crosses a
//! limit, against closed forms, and what it says when there is none.

mod common;
use fs_libm::{cos, log10, sqrt, tanh};
use fs_spec::OutputTimeout as _;
use std::f64::consts::TAU;
use std::process::Command;

/// Exit code, stdout, stderr of `fastspice level t.cir <args>`.
fn level(name: &str, deck: &str, args: &str) -> (i32, String, String) {
    let dir = std::env::temp_dir().join(format!("fs-e2e-lvl-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("t.cir"), deck).unwrap();
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .current_dir(&dir)
        .args(["level", "t.cir"])
        .args(args.split_whitespace())
        .output_timeout()
        .expect("spawn fastspice");
    let files = std::fs::read_dir(&dir).unwrap().count();
    assert_eq!(files, 1, "{name}: only the deck is there");
    std::fs::remove_dir_all(&dir).ok();
    (
        o.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

/// The numbers after `key` in the JSON, one per `.step` point.
fn numbers(json: &str, key: &str) -> Vec<f64> {
    (json.split(&format!("\"{key}\":")).skip(1))
        .filter_map(|s| s.split([',', '}']).next()?.trim().parse().ok())
        .collect()
}

const TANH: &str = "* t\n.param p=0\nV1 in 0 TONE(1Meg dbm={p} z=50)\nR2 in 0 50\n\
    B1 out 0 V=tanh(V(in))\n.hb 1Meg order=31\n.meas hb g GAIN V(out) AT=1Meg IN=V(in)\n\
    .meas hb o DBM V(out) AT=1Meg Z=50\n.meas hb v FIND V(out) AT=1Meg\n.end\n";

/// The 1 dB compression point of `tanh`, by quadrature.
#[test]
fn compression_point() {
    let gain = |dbm: f64| {
        let a = sqrt(0.1 * fs_libm::pow(10.0, dbm / 10.0));
        let n = 2000;
        let f = |k: i32| {
            let t = TAU * f64::from(k) / f64::from(n);
            tanh(a * cos(t)) * cos(t)
        };
        20.0 * log10(2.0 * (0..n).map(f).sum::<f64>() / f64::from(n) / a)
    };
    let (mut lo, mut hi) = (0.0, 15.0);
    for _ in 0..50 {
        let m = 0.5 * (lo + hi);
        if gain(-30.0) - gain(m) < 1.0 {
            lo = m;
        } else {
            hi = m;
        }
    }
    let how = "--param p --levels -30:20:10 --meas g --drop 1 --tol 0.02";
    let (code, json, err) = level("p1", TANH, &format!("{how} --json"));
    assert_eq!(code, 0, "{json}{err}");
    let (at, before) = (numbers(&json, "level"), numbers(&json, "before")[0]);
    // the first "level" is the answer, the others are those of the runs
    assert!(
        before < lo && lo <= at[0] && at[0] - before <= 0.02,
        "{json}"
    );
    // 0 to 10 dBm is halved nine times
    assert_eq!(numbers(&json, "level").len(), 1 + 6 + 9, "{json}");
    let (code, one, _) = level("p1a", TANH, how);
    assert_eq!(code, 0);
    assert!(one.contains("the first p at which g is 1 or more below its value at p = -30"));
    assert!(
        one.contains("Result: p = ") && !one.contains("WARNING"),
        "{one}"
    );
    let (_, four, _) = level("p1b", TANH, &format!("{how} --jobs 4"));
    assert_eq!(one, four);

    // no small signal at the start
    let (code, out, _) = level("p1c", TANH, &how.replace("-30:20:10", "0,5,10,20"));
    assert_eq!(code, 0);
    assert!(
        out.contains("between the first two levels, so its value at p = 0 may not be that"),
        "{out}"
    );
    // downwards: the gain of a falling level rises back
    let (code, out, _) = level(
        "p1d",
        TANH,
        "--param p --levels 20:-30:10 --meas o --below 0 --json",
    );
    assert_eq!(code, 0, "{out}");
    let (at, before) = (numbers(&out, "level")[0], numbers(&out, "before")[0]);
    assert!(at < before && before - at <= 0.05, "{out}");
    assert!((0.0..0.3).contains(&at), "{out}");
}

/// Rectified DC of a square law, `k a^2 / 2`, with an answer for every `.step` point.
#[test]
fn rectified_dc_at_every_step() {
    let deck = "* t\n.param a=1m\n.param k=1\nV1 in 0 TONE(80Meg v={a})\nR1 in 0 50\n\
        B1 out 0 V=1+k*V(in)**2\n.step param k list 1 4 1u\n.hb 80Meg order=3\n\
        .meas hb vdc FIND V(out) AT=0\n.end\n";
    let how = "--param a --levels 10m,100m,1 --meas vdc --change 50m";
    let (code, json, err) = level("dc", deck, &format!("{how} --json"));
    // one point has none
    assert_eq!(code, 7, "{json}{err}");
    let points: Vec<&str> = json.split("\"step\":").skip(1).collect();
    assert_eq!(points.len(), 3, "{json}");
    assert!(points[0].contains("\"never\""), "{json}");
    for (p, k) in [(points[1], 1.0), (points[2], 4.0)] {
        let want = sqrt(0.1 / k + 1e-4);
        let (at, before) = (numbers(p, "level")[0], numbers(p, "before")[0]);
        assert!(
            before < want && want <= at && at <= before * 1.01,
            "{want} {p}"
        );
    }
    let (_, out, _) = level("dct", deck, how);
    for s in [
        ".step k=1e-6",
        ".step k=4",
        "No result: no level of the list crosses the limit",
    ] {
        assert!(out.contains(s), "{s}: {out}");
    }
}

#[test]
fn said_by_name() {
    let base = "--param p --levels -30:20:10";
    for (args, code, why) in [
        (
            "--meas g --above -3",
            7,
            "the first level crosses the limit already",
        ),
        ("--meas g --above 3", 7, "no level of the list crosses"),
        (
            "--meas x --above 3",
            2,
            "x: no .meas of this deck has that name",
        ),
        (
            "--meas v --above 3",
            1,
            "v is complex: say what to read, such as --read mag",
        ),
    ] {
        let (c, out, err) = level("say", TANH, &format!("{base} {args}"));
        assert_eq!(c, code, "{args}: {out}{err}");
        assert!((out + &err).contains(why), "{args}: {why}");
    }
    let (c, out, err) = level(
        "mag",
        TANH,
        &format!("{base} --meas v --above 0.5 --read mag"),
    );
    assert_eq!(c, 0, "{out}{err}");
    let (c, _, err) = level("par", TANH, "--param q --levels 1,2 --meas g --drop 1");
    assert!(c == 2 && err.contains("--param: q"), "{err}");
    let swept = TANH.replace(".hb", ".step param p list 1 2\n.hb");
    let (c, _, err) = level("swp", &swept, "--param p --levels 1,2 --meas g --drop 1");
    assert!(
        c == 2 && err.contains("p is swept by the deck: make it a plain .param"),
        "{err}"
    );

    // levels without a solution are named, and one in the halving ends it
    let deck = "* t\n.param a=0.1\nV1 in 0 TONE(1Meg v={a})\n\
        B1 out 0 I=V(out)*V(out)-V(out)+V(in)\n.hb 1Meg order=31\n.meas hb d DBM V(out) AT=1Meg Z=50\n.end\n";
    let how = "--param a --meas d --above -10 --levels";
    let (c, out, _) = level("nos", deck, &format!("{how} 10m,0.1,0.4"));
    assert_eq!(c, 0, "{out}");
    assert!(out.contains("WARNING: no result at a = 0.4: "), "{out}");

    // the warning of a run goes with the answer
    let deck = "* t\n.param a=0.1\nV1 a 0 TONE(1Meg v={a})\nR1 a b 50\nD1 b 0 DX\n\
        .model DX D(IS=1p N=1)\n.hb 1Meg order=3\n.meas hb dc FIND V(b) AT=0\n.end\n";
    let (c, out, _) = level(
        "wrn",
        deck,
        "--param a --levels 0.1,1,2 --meas dc --below -0.1",
    );
    assert_eq!(c, 0, "{out}");
    assert!(out.contains("crossed, with a WARNING"), "{out}");
    assert!(
        out.contains("WARNING: .hb: too few harmonics (order=3)"),
        "{out}"
    );
}

/// Not only for `.hb`.
#[test]
fn a_transient() {
    let deck = "* t\n.param a=1\nV1 in 0 PULSE(0 {a} 0 1n 1n 1 2)\nR1 in out 1k\nR2 out 0 1k\n\
        .tran 0 1u\n.meas tran m MAX V(out)\n.end\n";
    let (c, out, err) = level(
        "tr",
        deck,
        "--param a --levels 1:10:3 --meas m --above 2.5 --tol 0.1",
    );
    assert_eq!(c, 0, "{out}{err}");
    assert!(
        out.contains("Result: a = 5.03125") || out.contains("Result: a = 5.0"),
        "{out}"
    );
}

/// The example of the guide.
#[test]
fn example_of_the_guide() {
    let deck = common::root().join("docs/examples/hb/rf_shift.cir");
    let deck = std::fs::read_to_string(deck).unwrap();
    let how = (deck.lines())
        .find_map(|l| l.strip_prefix("* fastspice level rf_shift.cir "))
        .unwrap()
        .to_string();
    let (c, out, err) = level("ex", &deck, &how);
    assert_eq!(c, 0, "{out}{err}");
    let want = "Result: lvl = 0.309179 (vc 3.90797); the last level before it: lvl = 0.307422";
    assert!(out.contains(want), "{out}");
}
