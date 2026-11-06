//! `fastspice analyze power` end to end on two public probe decks (own):
//!
//! * RL: 325 V / 50 Hz on R = 100 ohm and on R-L (50 ohm, wL = 50 ohm, 45 deg). Closed forms:
//!   Vrms = 325 / sqrt 2 = 229.81 V; P(R) = P(RL) = 325^2 / 200 = 528.125 W; PF(R) = 1,
//!   PF(RL) = DPF(RL) = 1 / sqrt 2, phi1(RL) = 45 deg, Q1(RL) = 528.125 var; the source pair
//!   P = 1056.25 W, PF = 2 / sqrt 5.
//! * Rectifier: 230 V / 50 Hz bridge, capacitor-input filter, 500 ohm load (~180 W). No closed
//!   form; the analysis must agree with fastspice's own `.meas AVG / RMS` and `.four` of the
//!   same run, and the IEC 61000-3-2 limits follow the standards note (Table 1 Class A:
//!   15 <= h <= 39 -> 0.15 x 15 / h A; Table 3 Class D: 3.4 mA/W at h = 3).
//!
//! LTspice 17.2.4 on the same decks
//! (for reference); the checks below use the closed forms and fastspice's own
//! `.meas` / `.four`, which agree with these to the printed digits except where noted:
//!
//! | deck | quantity           | LTspice 17.2.4 | fastspice (.meas/.four) | analyze power      |
//! |------|--------------------|----------------|-------------------------|--------------------|
//! | rl   | AVG v(a) i(r1)     | 528.123        | 528.123                 | p(r)  528.1228     |
//! | rl   | AVG v(a) i(rl)     | 528.122        | 528.122                 | p(rl) 528.1224     |
//! | rl   | AVG -v(a) i(v1)    | 1056.25        | 1056.25                 | p(in) 1056.245     |
//! | rl   | RMS i(rl)          | 3.24996        | 3.24996                 | irms(rl) 3.249955  |
//! | rl   | .four I(rl) h1 pk  | 4.596, 135.00° | 4.596, 135.00°          | phi1(rl) 44.9995°  |
//! | rect | AVG v(l) i(rs)     | 182.889        | 182.878                 | p(in) 182.8782     |
//! | rect | AVG v(p,m) i(rload)| 180.573        | 180.572                 | p(dc) 180.5722     |
//! | rect | RMS i(rs)          | 1.51853        | 1.51854                 | irms(in) 1.518536  |
//! | rect | Pout / Pin         | 0.987336       | 0.987391                | eta 0.987391       |
//! | rect | .four I(rs) h3 pk  | 1.087          | 1.087                   | I3 rms 0.76862     |
//! | rect | .four I(rs) h17 pk | 0.2323         | 0.2323                  | I17 rms 0.16425    |
//! | rect | .four PHD (2..40)  | 149.4408 %     | 149.4488 %              | thd_i 1.494488     |
//!
//! (rect P_in differs from LTspice by 6e-5 relative: the engines' own trajectories, not the
//! analysis.) Also: the failure path (`--to 30m` leaves no settled window -> exit 9 with
//! `--fail`; a Class A FAIL -> exit 9 with `--fail`), text output and usage errors.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const RL: &str = "* analyze power e2e: 325 V / 50 Hz on R and R-L (45 deg)\n\
V1 a 0 SIN(0 325 50)\nR1 a 0 100\nRl a b 50\nL1 b 0 0.15915494309189535\n\
.tran 0 200m 0 10u\n\
.meas tran Pr AVG V(a)*I(R1) FROM=100m TO=200m\n\
.meas tran Prl AVG V(a)*I(Rl) FROM=100m TO=200m\n\
.meas tran Pin AVG -V(a)*I(V1) FROM=100m TO=200m\n\
.meas tran Irl RMS I(Rl) FROM=100m TO=200m\n\
.four 50 5 5 I(Rl)\n.options plotwinsize=0\n.end\n";

const RECT: &str = "* analyze power e2e: 230 V / 50 Hz bridge rectifier, C filter\n\
V1 l 0 SIN(0 325.27 50)\nRs l a 0.5\nD1 a p DR\nD2 0 p DR\nD3 m a DR\nD4 m 0 DR\n\
C1 p m 100u\nRload p m 500\nRm m 0 10Meg\n\
.model DR D(Is=10n N=1.8 Rs=20m Cjo=30p)\n.tran 0 400m 0 10u\n\
.meas tran Pin AVG V(l)*I(Rs) FROM=200m TO=400m\n\
.meas tran Pout AVG V(p,m)*I(Rload) FROM=200m TO=400m\n\
.meas tran Iin RMS I(Rs) FROM=200m TO=400m\n\
.four 50 40 10 I(Rs)\n.options plotwinsize=0\n.end\n";

/// `fastspice -b` on `text` in `dir`: (raw path, decoded log).
fn sim(dir: &Path, name: &str, text: &str) -> (PathBuf, String) {
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .arg("--no-ltspice-lib")
        .output_timeout()
        .expect("spawn fastspice");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log = fs_out::log::decode_log(&std::fs::read(deck.with_extension("log")).unwrap());
    (deck.with_extension("raw"), log)
}

fn analyze(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("analyze")
        .arg("power")
        .args(args)
        .output_timeout()
        .expect("spawn fastspice analyze power");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn json(args: &[&str]) -> serde_json::Value {
    let (code, out, err) = analyze(&[args, &["--json"]].concat());
    assert_eq!(code, 0, "{err}");
    serde_json::from_str(&out).expect("valid JSON")
}

fn meas(log: &str, name: &str) -> f64 {
    common::meas_lines(log.lines())
        .into_iter()
        .find(|(n, _)| n == name)
        .unwrap_or_else(|| panic!("no .meas {name} in\n{log}"))
        .1
}

/// The `.four` table of the log: harmonic number -> peak amplitude.
fn four(log: &str) -> Vec<(usize, f64)> {
    log.lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            let h = w.next()?.parse::<usize>().ok()?;
            let _f = w.next()?.parse::<f64>().ok()?;
            Some((h, w.next()?.parse::<f64>().ok()?))
        })
        .collect()
}

fn num(v: &serde_json::Value, k: &str) -> f64 {
    v[k].as_f64()
        .unwrap_or_else(|| panic!("{k} missing in {v}"))
}

fn pair<'a>(run: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    run["pairs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == name)
        .unwrap_or_else(|| panic!("no pair {name}"))
}

fn tmpdir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fs-e2e-analyze-power-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn power_of_r_and_rl_matches_the_closed_forms() {
    let dir = tmpdir();
    let (raw, log) = sim(&dir, "power_rl", RL);
    let r = raw.to_str().unwrap();
    let args = [
        r,
        "--pair",
        "r=V(a);I(R1)",
        "--pair",
        "rl=V(a);I(Rl)",
        "--pair",
        "in=V(a);-I(V1)",
        "--freq",
        "50",
        "--window-cycles",
        "5",
    ];
    let j = json(&args);
    assert_eq!(j["format"], "fastspice-analysis-1");
    assert_eq!(j["kind"], "power");
    let run = &j["runs"][0];
    assert_eq!(run["status"], "ok", "{run}");
    let w = &run["window"];
    assert!((num(w, "period") - 20e-3).abs() < 1e-12, "{w}");
    assert!(num(w, "t0") >= 0.1 - 1e-9, "{w}");

    let rel = |a: f64, b: f64| common::rel(a, b, 0.0);
    let vrms = 325.0 / std::f64::consts::SQRT_2;
    let s2 = std::f64::consts::FRAC_1_SQRT_2;
    let (pr, prl, pin) = (pair(run, "r"), pair(run, "rl"), pair(run, "in"));
    // closed forms (the 10 us trapezoid run is good to ~1e-5)
    for p in [pr, prl, pin] {
        assert!(rel(num(p, "vrms"), vrms) < 1e-5, "{p}");
        assert!(num(p, "s") >= num(p, "p") * (1.0 - 1e-12), "{p}");
        assert!(num(p, "thd_i") < 1e-6, "{p}");
    }
    assert!(rel(num(pr, "p"), 528.125) < 2e-5, "{pr}");
    assert!(rel(num(prl, "p"), 528.125) < 2e-5, "{prl}");
    assert!(rel(num(pin, "p"), 1056.25) < 2e-5, "{pin}");
    assert!((num(pr, "pf") - 1.0).abs() < 1e-9, "{pr}");
    assert!(num(pr, "q1").abs() < 1e-3, "{pr}");
    assert!(rel(num(prl, "pf"), s2) < 2e-5, "{prl}");
    assert!(rel(num(prl, "dpf"), s2) < 2e-5, "{prl}");
    assert!((num(prl, "phi1") - 45.0).abs() < 1e-3, "{prl}");
    // Q1 carries the inductor's trapezoid phase error (~(wh)^2/12 rad = 5e-4 deg at h = 10 us)
    assert!(rel(num(prl, "q1"), 528.125) < 1e-4, "{prl}");
    assert!(rel(num(pin, "pf"), 2.0 / 5f64.sqrt()) < 2e-5, "{pin}");
    assert!(rel(num(pin, "q1"), 528.125) < 1e-4, "{pin}");

    // fastspice's own .meas / .four of the same run (6 printed digits; .four 4 digits)
    assert!(rel(num(pr, "p"), meas(&log, "pr")) < 1e-5);
    assert!(rel(num(prl, "p"), meas(&log, "prl")) < 1e-5);
    assert!(rel(num(pin, "p"), meas(&log, "pin")) < 1e-5);
    assert!(rel(num(prl, "irms"), meas(&log, "irl")) < 1e-5);
    let f = four(&log);
    let h1 = f.iter().find(|(h, _)| *h == 1).expect(".four h1").1;
    assert!(
        rel(num(prl, "i1"), h1 / std::f64::consts::SQRT_2) < 1e-3,
        "{prl} vs .four {h1}"
    );

    // text output names every pair
    let (code, out, err) = analyze(&args);
    assert_eq!(code, 0, "{err}");
    for k in ["p(r)=", "pf(rl)=", "q1(in)="] {
        assert!(out.contains(k), "{k} in {out}");
    }

    // failure path: cut at 30 ms there are no settled whole cycles -> no result; exit 9 with
    // --fail, 0 without
    let cut = [&args[..9], &["--to", "30m"]].concat();
    let (code, _, err) = analyze(&cut);
    assert_eq!(code, 0, "{err}");
    let (code, _, err) = analyze(&[&cut[..], &["--fail"]].concat());
    assert_eq!(code, 9, "{err}");

    // usage errors -> 2
    let (code, _, _) = analyze(&[r, "--pair", "p=V(a)"]);
    assert_eq!(code, 2);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn rectifier_agrees_with_meas_four_and_the_iec_tables() {
    let dir = tmpdir();
    let (raw, log) = sim(&dir, "power_rect", RECT);
    let r = raw.to_str().unwrap();
    let base = [
        r,
        "--pair",
        "in=V(l);I(Rs)",
        "--pair",
        "dc=V(p,m);I(Rload)",
        "--input",
        "in",
        "--output",
        "dc",
        "--freq",
        "50",
        "--window-cycles",
        "10",
    ];
    let j = json(&[&base[..], &["--iec61000-3-2", "A"]].concat());
    let run = &j["runs"][0];
    assert_eq!(run["status"], "ok", "{run}");
    let rel = |a: f64, b: f64| common::rel(a, b, 0.0);
    let (pi, pd) = (pair(run, "in"), pair(run, "dc"));
    assert!(rel(num(pi, "p"), meas(&log, "pin")) < 1e-5, "{pi}");
    assert!(rel(num(pd, "p"), meas(&log, "pout")) < 1e-5, "{pd}");
    assert!(rel(num(pi, "irms"), meas(&log, "iin")) < 1e-5, "{pi}");
    let e = &run["efficiency"];
    assert!(
        rel(num(e, "eta"), meas(&log, "pout") / meas(&log, "pin")) < 2e-5,
        "{e}"
    );
    assert!(
        (num(e, "loss") - (num(pi, "p") - num(pd, "p"))).abs() < 1e-9,
        "{e}"
    );
    // a capacitor-input rectifier: PF well below the DPF
    assert!(num(pi, "pf") < 0.6 && num(pi, "dpf") > 0.9, "{pi}");

    // harmonic currents vs .four (peak, 4 printed digits) and the Class A limits
    let f = four(&log);
    let iec = &run["iec61000_3_2"];
    assert_eq!(iec["class"], "A");
    assert_eq!(iec["pass"], false, "{iec}");
    let alt = &iec["alternatives"][0];
    let hs = alt["harmonics"].as_array().unwrap();
    assert_eq!(hs.len(), 39, "orders 2..40");
    for h in hs {
        let n = h["order"].as_u64().unwrap() as usize;
        let i = num(h, "current");
        let pk = f.iter().find(|(k, _)| *k == n).expect(".four order").1;
        if pk > 1e-3 {
            assert!(
                rel(i, pk / std::f64::consts::SQRT_2) < 2e-3,
                "h{n}: {i} vs {pk}"
            );
        }
        if (15..=39).contains(&n) && n % 2 == 1 {
            let lim = 0.15 * 15.0 / n as f64;
            assert!(rel(num(h, "limit"), lim) < 1e-12, "h{n} {h}");
            let st = h["status"].as_str().unwrap();
            assert_eq!(st == "fail", i > lim, "h{n} {h}");
        }
    }
    let (thd, phd) = (num(pi, "thd_i"), {
        let l = log
            .lines()
            .find(|l| l.starts_with("Partial Harmonic Distortion:"))
            .expect("PHD line");
        l.split(':')
            .nth(1)
            .unwrap()
            .trim()
            .trim_end_matches('%')
            .parse::<f64>()
            .unwrap()
            / 100.0
    });
    assert!(rel(thd, phd) < 1e-4, "thd_i {thd} vs .four PHD {phd}");

    // Class D: 3.4 mA/W x P at h = 3
    let j = json(&[&base[..], &["--iec61000-3-2", "D"]].concat());
    let iec = &j["runs"][0]["iec61000_3_2"];
    assert_eq!(iec["class"], "D");
    let h3 = iec["alternatives"][0]["harmonics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["order"] == 3)
        .unwrap();
    assert!(
        rel(num(h3, "limit"), 3.4e-3 * num(iec, "power")) < 1e-12,
        "{h3}"
    );

    // the Class A FAIL is exit 9 with --fail
    let (code, out, err) = analyze(&[&base[..], &["--iec61000-3-2", "A", "--fail"]].concat());
    assert_eq!(code, 9, "{err}");
    assert!(out.contains("FAIL"), "{out}");
    std::fs::remove_dir_all(&dir).ok();
}
