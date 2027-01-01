//! A point is accepted only where every nonlinear source
//! agrees with its own function. Before, a B source with a large gain in a feedback loop at a
//! large common mode was accepted at the value of its tangent (2.497 V at an output that cannot
//! exceed 2.35 V). Every expected value here is the exact solution of the deck (bisection on
//! the output voltage; the network around the amplifier is linear).

mod common;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::path::Path;
use std::process::Command;

/// The log and the standard error of a run.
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

fn meas(log: &str, name: &str) -> f64 {
    let head = format!("{name}: ");
    let line = log.lines().find(|l| l.starts_with(&head));
    let line = line.unwrap_or_else(|| panic!("no {name}:\n{log}"));
    let v = line.split_once('=').expect("a value").1;
    v.split_whitespace().next().unwrap().parse().unwrap()
}

/// The amplifier's output at the differential input `d`: `vcc/2` +- a tanh of slope `g`, 50 mV
/// from each rail.
fn law(vcc: f64, g: f64, d: f64) -> f64 {
    let (m, a) = (vcc / 2.0, vcc / 2.0 - 0.05);
    m + a * fs_libm::tanh(g * d / a)
}

/// Exact V(out) of [`deck`] at the load current `il`; `rout`: a current-output amplifier into
/// 10 ohm.
fn exact(vcc: f64, g: f64, rout: bool, il: f64) -> f64 {
    let (mut lo, mut hi) = (0.0, vcc);
    for _ in 0..100 {
        let o = 0.5 * (lo + hi);
        // (12 - load)/10m = il + (load - out)/51k
        let load = (12.0 / 0.01 - il + o / 51e3) / (1.0 / 0.01 + 1.0 / 51e3);
        let n = load + (o - load) / 51.0;
        let f = law(vcc, g, 12.0 * 50.0 / 51.0 - n);
        let r = if rout {
            (f - o) / 10.0 - (o - n) / 50e3
        } else {
            f - o
        };
        if r > 0.0 { lo = o } else { hi = o }
    }
    0.5 * (lo + hi)
}

/// High-side current sensor: 10 mohm shunt in a 12 V line, difference amplifier with gain 50.
fn deck(vcc: f64, amp: &str) -> String {
    format!(
        "* sense amplifier\nVBUS bus 0 12\nRSH bus load 10m\nILOAD load 0 5\nVCC vcc 0 {vcc}\n\
         R1 load n 1k\nR2 n out 50k\nR3 bus p 1k\nR4 p 0 50k\nVOS p pp 0\n{amp}\n\
         .op\n.meas op vout max V(out)\n.end\n"
    )
}

/// The amplifier as every kind of nonlinear source: (name, cards, current output).
fn amps(vcc: f64, g: f64) -> Vec<(&'static str, String, bool)> {
    let (m, a) = (vcc / 2.0, vcc / 2.0 - 0.05);
    let t = format!("{m}+{a}*tanh({g}*V(pp,n)/{a})");
    let rl = "RL out 0 10";
    vec![
        ("bv", format!("B1 out 0 V={t}"), false),
        ("bi", format!("B1 0 out I=({t})/10\n{rl}"), true),
        ("ev", format!("E1 out 0 value={{{t}}}"), false),
        ("gv", format!("G1 0 out value={{({t})/10}}\n{rl}"), true),
        (
            "el",
            format!("E1 out 0 LAPLACE {{{t}}} = {{1/(1+1e-7*s)}}"),
            false,
        ),
        (
            "ota",
            format!(
                "A1 n pp 0 0 0 0 out 0 OTA G={} Iout={} Vhigh=1e308 Vlow=-1e308 Rout=1T\n\
                 I1 0 out {}\n{rl}",
                g / 10.0,
                a / 10.0,
                m / 10.0
            ),
            true,
        ),
        (
            "vav",
            format!(".hdl \"amp.va\"\n.model vm vamp g={g} a={a} m={m}\nN1 out pp n vm"),
            false,
        ),
        (
            "vai",
            format!(".hdl \"amp.va\"\n.model vm iamp g={g} a={a} m={m}\nN1 out pp n vm\n{rl}"),
            true,
        ),
    ]
}

const VA: &str = "`include \"disciplines.vams\"
module vamp(o, p, n);
  inout o, p, n; electrical o, p, n;
  parameter real g = 1e5; parameter real a = 1.15; parameter real m = 1.2;
  analog V(o) <+ m + a*tanh(g*V(p,n)/a);
endmodule
module iamp(o, p, n);
  inout o, p, n; electrical o, p, n;
  parameter real g = 1e5; parameter real a = 1.15; parameter real m = 1.2;
  analog I(o) <+ -(m + a*tanh(g*V(p,n)/a))/10;
endmodule
";

#[test]
fn op_every_source_class_agrees_with_its_function() {
    let d = TempDir::new("fntest-op");
    std::fs::write(d.path().join("amp.va"), VA).unwrap();
    let mut bad = Vec::new();
    for vcc in [2.0, 2.4, 2.5, 3.3] {
        for g in [1e4, 1e5, 1e6] {
            let ex = [exact(vcc, g, false, 5.0), exact(vcc, g, true, 5.0)];
            for (name, amp, rout) in amps(vcc, g) {
                let (log, err) = run(d.path(), name, &deck(vcc, &amp), &[]);
                let (v, ex) = (meas(&log, "vout"), ex[usize::from(rout)]);
                // twice the source's tolerance: the function test plus the node test
                if (v - ex).abs() > 2.0 * (1e-3 * ex + 1e-6) || err.contains("fn-unmet") {
                    bad.push(format!("{name} vcc {vcc} gain {g:e}: {v} exact {ex}"));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The deck of the finding in every tier.
#[test]
fn op_tiers_agree() {
    let d = TempDir::new("fntest-tier");
    for vcc in [2.4, 2.5] {
        let amp = &amps(vcc, 1e5)[0].1;
        for mode in ["run", "ref", "check"] {
            let (log, _) = run(d.path(), "t", &deck(vcc, amp), &["--mode", mode]);
            let v = meas(&log, "vout");
            assert!((v - (vcc - 0.05)).abs() < 1e-4, "vcc {vcc} {mode}: {v}");
        }
    }
}

/// A transient: its operating point (0.05 A) and a point where the output reaches its
/// upper rail (t = 90 us) were accepted on the tangent, 27 mV and 11 mV off.
#[test]
fn tran_points_agree_with_the_function() {
    let d = TempDir::new("fntest-tran");
    let amp = &amps(5.0, 1e7)[1].1;
    let pwl =
        "PWL(0 0.05 1e-4 11 2e-4 0.05 2.00001e-4 9 2.5e-4 9 2.50001e-4 1 3e-4 1 3.1e-4 7 4e-4 0)";
    let deck = deck(5.0, amp)
        .replace("ILOAD load 0 5", &format!("ILOAD load 0 {pwl}"))
        .replace(
            ".op\n.meas op vout max V(out)",
            ".options method=gear plotwinsize=0\n.tran 0 400u 0\n\
             .meas tran v0 FIND V(out) AT 0\n.meas tran vm MAX V(out)",
        );
    let (lo, hi) = (exact(5.0, 1e7, true, 0.05), exact(5.0, 1e7, true, 11.0));
    for mode in ["run", "check"] {
        let (log, err) = run(d.path(), "tr", &deck, &["--mode", mode]);
        let (v0, vm) = (meas(&log, "v0"), meas(&log, "vm"));
        assert!((v0 - lo).abs() < 2e-4, "{mode}: {v0} exact {lo}");
        assert!((vm - hi).abs() < 1.5e-3 * hi, "{mode}: {vm} exact {hi}");
        assert!(!err.contains("fn-unmet"), "{err}");
    }
}

/// Corners at the solution: the direct Newton must still find the point, without a warning.
#[test]
fn kinks_converge_in_the_direct_newton() {
    let d = TempDir::new("fntest-kink");
    let decks = [
        // the corner of limit() at V(out) = 2
        (
            "limit",
            "V1 r 0 4\nB1 0 out I=limit(1m*(4-V(out)),0,2m)\nR1 out 0 1k",
            2.0,
        ),
        // the corner of abs() at V(out) = 1
        (
            "abs",
            "V1 r 0 1\nB1 out 0 V=1+abs(V(out)-V(r))/2\nR1 out b 1k\nB2 0 b I=1m*abs(V(b)-V(out))",
            1.0,
        ),
        // a table corner at V(out) = 1
        (
            "table",
            "V1 in 0 2\nB1 out 0 V=table(V(in)-V(out),0,0,1,1,2,1.5)",
            1.0,
        ),
        // a clamp amplifier with gain 1e5 at its upper limit
        (
            "uplim",
            "V1 p 0 12\nR1 p n 1k\nR2 n out 50k\nI1 n 0 100u\n\
             B1 out 0 V=uplim(dnlim(1.2+1e5*V(p,n),0.05,0.02),2.35,0.02)",
            2.35,
        ),
    ];
    for (name, cards, want) in decks {
        let deck = format!("* {name}\n{cards}\n.op\n.meas op vout max V(out)\n.end\n");
        for mode in ["run", "check"] {
            let (log, err) = run(d.path(), name, &deck, &["--mode", mode]);
            assert!(
                log.contains("Direct Newton iteration for .op point succeeded"),
                "{name}: {log}"
            );
            assert!(!err.contains("fn-unmet"), "{name}: {err}");
            let v = meas(&log, "vout");
            assert!(
                (v - want).abs() <= 2.0 * (1e-3 * want + 1e-6),
                "{name} {mode}: {v}"
            );
        }
    }
}

/// A current source that jumps by 1 A at V(out) = 9.9995 V, where 1 A moves V(out) by 1 mV: no
/// voltage satisfies both. The run ends with a value and a warning that names the source.
#[test]
fn a_jump_without_a_solution_is_accepted_with_a_warning() {
    let d = TempDir::new("fntest-jump");
    for (name, i1, an) in [
        ("jop", "10k", ".op"),
        // the DC value, not the pulse's
        ("jpulse", "10k PULSE(7k 8k 1 1u 1u 1 2)", ".op"),
        ("jtr", "PWL(0 9.998k 1m 10.002k)", ".tran 1m"),
    ] {
        let deck = format!(
            "* jump\nI1 0 out {i1}\nR1 out 0 1m\nB1 out 0 I=if(V(out)>9.9995,1,0)\n{an}\n.end\n"
        );
        for mode in ["run", "check"] {
            let (log, err) = run(d.path(), name, &deck, &["--mode", mode]);
            for t in [&log, &err] {
                assert!(t.contains("WARNING: core:fn-unmet"), "{name} {mode}: {t}");
                assert!(t.contains("(first: b1 at t = "), "{name} {mode}: {t}");
            }
        }
    }
}
