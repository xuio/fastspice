//! (`.options fs_bedge`, on by default): a comparator written with a
//! narrow smooth edge, `limit((V(c)-V(r))/w+0.5,0,1)` or a steep `tanh`, passes its whole edge
//! inside one time step. No charge estimate sees it, so its instant is off by up to a step. A
//! run locates these edges; one that jumps many (`fs_bedge=0`) ends with a WARNING.
#![allow(clippy::disallowed_methods)] // closed forms from std, not from the code under test

mod common;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::path::Path;
use std::process::Command;

/// A ramp 0..1 V (9.9 us up, 0.1 us down) against 0.37 V: high for exactly 0.37 of the period.
fn pwm(source: &str) -> String {
    format!(
        "* ramp against a constant\n\
         VR r 0 PULSE(0 1 0 9.9u 0.1u 0 10u)\nVC c 0 0.37\nB1 o 0 V={source}\n\
         R1 o 0 1k\nR2 o f 1k\nC1 f 0 1u IC=0.37\n.tran 0 1m\n\
         .meas tran duty AVG V(o) FROM 0.5m TO 1m\n.options plotwinsize=0 numdgt=15\n.end\n"
    )
}

/// The regulator buck, 12 V to 6 V, 333 kHz, type 3 amplifier, 10.6 degrees of phase
/// margin, a 10 kHz sine of 2 mV on its reference.
fn buck(source: &str, maxstep: &str) -> String {
    format!(
        "* voltage-mode buck\nVIN vin 0 12\nVR r 0 PULSE(0 2 30n 2.7u 0.24u 30n 3u)\n\
         B1 sw 0 V=V(vin)*{source}\nL1 sw out 10u Rser=0.05\nRCO out co 0.05\nCO co 0 22u\n\
         RL out 0 5\nVREF ref 0 SINE(1 2m 10k)\nR1 out fb 10k\nR2 fb 0 2k\n\
         BE ea 0 V=limit(3e4*(V(ref)-V(fb)),0.04,2.4)\nR3 fb z 1.7k\nC3 z ea 22n\n\
         C4 fb ea 220p\nVP ea c 0\n.tran 0 6.4m 6m {maxstep}\n\
         .meas tran re AVG V(out)*cos(360*10k*time)\n.meas tran im AVG V(out)*sin(360*10k*time)\n\
         .options plotwinsize=0 numdgt=15\n.end\n"
    )
}

const LIMIT: &str = "limit((V(c)-V(r))/10m+0.5,0,1)";
const TANH: &str = "(0.5+0.5*tanh((V(c)-V(r))/10m))";

/// `(log, stderr)` of a run.
fn run(dir: &Path, name: &str, deck: &str, args: &[&str]) -> (String, String) {
    let f = format!("{name}.net");
    std::fs::write(dir.join(&f), deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .current_dir(dir)
        .args(["-b", &f])
        .args(args)
        .output_timeout()
        .expect("run fastspice");
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{name} {args:?}: {err}");
    let log = std::fs::read(dir.join(format!("{name}.log"))).unwrap();
    (fs_out::log::decode_log(&log), err)
}

const OFF: [&str; 2] = ["--option", "fs_bedge=0"];

fn meas(log: &str, name: &str) -> f64 {
    let head = format!("{name}: ");
    let line = log.lines().find(|l| l.starts_with(&head));
    let line = line.unwrap_or_else(|| panic!("no {name}:\n{log}"));
    let v = line.split_once('=').expect("a value").1;
    v.split_whitespace().next().unwrap().parse().unwrap()
}

/// Amplitude at 10 kHz over the last four periods (angles in .meas are degrees).
fn at_10k(log: &str) -> f64 {
    2.0 * meas(log, "re").hypot(meas(log, "im"))
}

/// The duty of the comparator is known exactly; without the option it is 13 % short, with a
/// WARNING that names the source; `if()` needs neither.
#[test]
fn the_duty_is_right_for_every_steep_function() {
    let d = TempDir::new("bedge_pwm");
    let sources = [
        "limit((V(c)-V(r))/5m+0.5,0,1)",
        "0.5+0.5*tanh((V(c)-V(r))/5m)",
        "uramp((V(c)-V(r))/5m+0.5)-uramp((V(c)-V(r))/5m-0.5)",
        "min(max((V(c)-V(r))/5m+0.5,0),1)",
        "table(V(c)-V(r),-2.5m,0,2.5m,1)",
        "0.5+atan((V(c)-V(r))/0.1m)/pi",
    ];
    for (i, s) in sources.iter().enumerate() {
        let (log, err) = run(d.path(), &format!("on{i}"), &pwm(s), &[]);
        let duty = meas(&log, "duty");
        assert!((duty - 0.37).abs() < 2e-3, "{s}: {duty}");
        assert!(!err.contains("jumped edges"), "{s}: {err}");
        let (log, err) = run(d.path(), &format!("off{i}"), &pwm(s), &OFF);
        let duty = meas(&log, "duty");
        assert!((duty - 0.37).abs() > 0.02, "{s} without: {duty}");
        assert!(err.contains("WARNING: jumped edges: b1"), "{s}: {err}");
    }
    let (_, err) = run(d.path(), "if", &pwm("if(V(c)>V(r),1,0)"), &OFF);
    assert!(!err.contains("jumped edges"), "{err}");
}

/// The closed loop turns timing errors of nanoseconds into millivolts. Converged (maxstep 1 ns):
/// 20.84 mV (`limit`) and 21.05 mV (`tanh`); without the option 82.7 and 53.2 mV. A step limit
/// of 10 ns lies between the widths of the two edges of a cycle.
#[test]
fn a_regulator_answers_right() {
    let d = TempDir::new("bedge_buck");
    for (name, s, step, want) in [
        ("limit", LIMIT, "", 20.84e-3),
        ("tanh", TANH, "", 21.05e-3),
        ("limit10", LIMIT, "10n", 20.84e-3),
    ] {
        let (log, _) = run(d.path(), name, &buck(s, step), &[]);
        let a = at_10k(&log);
        assert!((a / want - 1.0).abs() < 0.05, "{name}: {a}");
    }
    let (log, err) = run(d.path(), "off", &buck(LIMIT, ""), &OFF);
    assert!(at_10k(&log) > 0.05, "{}", at_10k(&log));
    assert!(err.contains("WARNING: jumped edges: b1"), "{err}");
}

/// The control of this loop bends inside the long step, so the first retry ends a little
/// inside the 19 ns edge. Exact 3.1570 V (an integration of the circuit equation outside of
/// fastspice); 3.1424 V when a step then ran over most of the edge.
#[test]
fn an_edge_is_crossed_whole_when_the_control_is_curved() {
    let d = TempDir::new("bedge_curved");
    // without a step limit the steps are up to 0.6 us long
    for (step, tol) in [("", 2e-3), ("150n", 1e-3), ("100n", 1e-3), ("50n", 1e-3)] {
        let deck = format!(
            "* loop\nVr r 0 PULSE(0 1 20n 1.9u 80n 20n 2.02u)\n\
             B1 sw 0 V=12*table((0.43-0.035*V(out)-V(r))/5m,-1,0,-0.3,0.12,0.4,0.86,1,1)\n\
             R1 sw out 1k\nC1 out 0 22n\nRl out 0 4.7k\n.tran 0 404u 0 {step}\n\
             .meas tran vdc AVG V(out) FROM 383.8u TO 404u\n.end\n"
        );
        let (log, _) = run(d.path(), &format!("c{step}"), &deck, &[]);
        let v = meas(&log, "vdc");
        assert!((v / 3.1570 - 1.0).abs() < tol, "{step}: {v}");
    }
}

/// A sine clipped far below its top at steps of half its period: every edge is located, with a
/// bounded number of points for each (no crawl).
#[test]
fn a_clipped_sine_costs_a_few_points_per_edge() {
    let d = TempDir::new("bedge_sine");
    let deck = "* clipped sine\nB1 o 0 V=limit(100*sin(2*pi*2.5k*time+0.7),0,1)\nR1 o 0 1k\n\
                .tran 0 0.1 0 200u\n.meas tran duty AVG V(o)\n.options plotwinsize=0\n.end\n";
    let (log, _) = run(d.path(), "on", deck, &["--stats"]);
    let duty = meas(&log, "duty");
    assert!((duty - 0.5).abs() < 0.02, "{duty}");
    let stats = std::fs::read_to_string(d.path().join("on.stats.json")).unwrap();
    let points = stats.split_once("\"points\":").unwrap().1;
    let points = points.trim_start().split(|c: char| !c.is_ascii_digit());
    let points: u64 = points.into_iter().next().unwrap().parse().unwrap();
    // 250 cycles with two edges each
    assert!(points < 500 * 15, "{points} points");
}

/// The tiers agree step by step.
#[test]
fn tiers_agree() {
    let d = TempDir::new("bedge_tiers");
    let deck = buck(TANH, "").replace(".tran 0 6.4m 6m", ".tran 0 60u");
    run(d.path(), "on", &deck, &["--mode", "check"]);
    let off = [&OFF[..], &["--mode", "check"]].concat();
    run(d.path(), "off", &deck, &off);
}
