//! (`.options fs_bloc`, on by default): a comparison of a behavioral source that
//! flips inside a step is located. Without it the source switches at the end of whatever step
//! the flip lies in (no charge estimate sees an algebraic source), and a latch or switch behind
//! it is late by up to that step.
#![allow(clippy::disallowed_methods)] // closed forms from std, not from the code under test

mod common;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::path::Path;
use std::process::Command;

const PWM: &str = include_str!("../../../tests/decks/devprobe/bloc_pwm.net");
const BUCK: &str = include_str!("../../../tests/decks/devprobe/bloc_buck.net");
const GATES: &str = include_str!("../../../tests/decks/devprobe/bloc_gates.net");

/// The log of a run of `deck` with the options `opt` added.
fn run(dir: &Path, name: &str, deck: &str, opt: &str, args: &[&str]) -> String {
    let f = format!("{name}.net");
    let deck = deck.replace("plotwinsize=0", &format!("plotwinsize=0 {opt}"));
    std::fs::write(dir.join(&f), deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .current_dir(dir)
        .args(["-b", &f])
        .args(args)
        .output_timeout()
        .expect("run fastspice");
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{name} {args:?}: {err}");
    fs_out::log::decode_log(&std::fs::read(dir.join(format!("{name}.log"))).unwrap())
}

/// The data of a `.raw` (its header names the date).
fn raw_rows(dir: &Path, name: &str) -> Vec<u8> {
    let raw = std::fs::read(dir.join(format!("{name}.raw"))).unwrap();
    let key: Vec<u8> = "Binary:\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let at = raw.windows(key.len()).position(|w| w == key).unwrap();
    raw[at..].to_vec()
}

/// The value of a `.meas` line: `name: what=value ...`, or `name=value ...` of a TRIG / TARG one.
fn meas(log: &str, name: &str) -> f64 {
    let heads = [format!("{name}: "), format!("{name}=")];
    let line = log.lines().find(|l| heads.iter().any(|h| l.starts_with(h)));
    let line = line.unwrap_or_else(|| panic!("no {name}:\n{log}"));
    let v = line.split_once('=').expect("a value").1;
    v.split_whitespace().next().unwrap().parse().unwrap()
}

/// A ramp against a constant: the ramp passes 0.63 V 6.2937 us after its start on the way up and
/// 3.7 ns after its top on the way down, so the comparator is high for exactly 0.37 of the
/// 10 us period, and 1 mA into 1 kohm for the rest of it averages 0.63 V in the steady state.
#[test]
fn pwm_duty_is_exact() {
    let d = TempDir::new("bloc_pwm");
    // an RC of 100 us settles within the first ms
    let deck = PWM.replace("Cx x 0 1u", "Cx x 0 0.1u");
    let on = run(d.path(), "on", &deck, "fs_bloc=1", &[]);
    let duty = meas(&on, "duty");
    assert!((duty - 0.37).abs() < 1e-5, "duty {duty}");
    let vx = meas(&on, "vx");
    assert!((vx - 0.63).abs() < 1e-3, "V(x) {vx}");
    // the error the option removes
    let off = run(d.path(), "off", &deck, "fs_bloc=0", &[]);
    let duty = meas(&off, "duty");
    assert!((duty - 0.37).abs() > 0.02, "duty without the option {duty}");
}

/// Every steady cycle of a buck at a fixed control voltage is the same: without the location the
/// turn-off jitters by the step, which shows as output ripple.
#[test]
fn buck_ripple_without_jitter() {
    let d = TempDir::new("bloc_buck");
    let t = |opt: &str, name: &str| {
        let log = run(d.path(), name, BUCK, opt, &[]);
        (meas(&log, "rip"), meas(&log, "ipk"))
    };
    let (on, ipk) = t("fs_bloc=1", "on");
    let (fine, ipk_fine) = t("fs_bloc=1 maxstep=20n", "fine");
    assert!((on / fine - 1.0).abs() < 0.05, "ripple {on} against {fine}");
    assert!(
        (ipk / ipk_fine - 1.0).abs() < 2e-3,
        "{ipk} against {ipk_fine}"
    );
    let (off, _) = t("fs_bloc=0", "off");
    assert!(off > 1.3 * fine, "ripple without the option {off}");
}

/// Twelve gates flip one after the other at each clock edge. The timing errors of the gates
/// add up along the chain, so each flip must be located, also in steps far below `reltol` times
/// the clock period. Converged (`reltol=1e-6 maxstep=0.05n`): 8.3175 ns, either edge.
#[test]
fn delay_through_a_chain_of_gates() {
    let d = TempDir::new("bloc_gates");
    let err = |name: &str, opt: &str| {
        let log = run(d.path(), name, GATES, opt, &[]);
        ["tdr", "tdf"].map(|m| (meas(&log, m) / 8.3175e-9 - 1.0).abs())
    };
    let (on, off) = (err("on", ""), err("off", "fs_bloc=0"));
    assert!(on.iter().all(|e| *e < 0.01), "delay errors {on:?}");
    assert!(off.iter().all(|e| *e > 0.01), "without the option {off:?}");
}

/// The tiers agree step by step, and 1 is the default.
#[test]
fn tiers_agree_and_on_is_the_default() {
    let d = TempDir::new("bloc_tiers");
    let short = BUCK
        .replace(".tran 0 400u", ".tran 0 20u")
        .replace("FROM=300u TO=400u", "FROM=10u TO=20u");
    run(d.path(), "chk", &short, "fs_bloc=1", &["--mode", "check"]);
    let rows = |opt: &str, name: &str| {
        run(d.path(), name, PWM, opt, &[]);
        raw_rows(d.path(), name)
    };
    assert!(rows("", "none") == rows("fs_bloc=1", "one"));
}

/// `if(x>0, k*x, 0)` is a rectifier, `k*max(x,0)`: nothing jumps where `x` crosses 0, so
/// nothing is located and the run is the one without the rule. With an offset it jumps.
#[test]
fn a_kink_is_not_located() {
    let d = TempDir::new("bloc_kink");
    let deck = |off: &str| {
        format!(
            "* rectifier\nV1 a 0 SIN(0 1 10k)\nB1 0 out I=if(V(a)>0, 1m*V(a)+{off}, 0)\n\
             R1 out 0 1k\nC1 out 0 10n\n.options plotwinsize=0\n.tran 1m\n.end\n"
        )
    };
    let same = |name: &str, off: &str| {
        let [on, no] = ["fs_bloc=1", "fs_bloc=0"].map(|opt| {
            let name = format!("{name}{}", &opt[8..]);
            run(d.path(), &name, &deck(off), opt, &[]);
            raw_rows(d.path(), &name)
        });
        on == no
    };
    assert!(same("kink", "0"), "a kink was located");
    assert!(!same("jump", "0.1m"), "a jump was not located");
}

/// The first step of a run is no exception. A ramp of 1 V/ms reaches `th` at th * 1 ms; the
/// first step ends at 9.77 ns. 24 thresholds from 0.2 ns to 30 ns.
#[test]
fn a_jump_in_the_first_step_is_located() {
    let d = TempDir::new("bloc_first");
    let th: Vec<f64> = (0..24)
        .map(|k| {
            let u = fs_analysis::draw::uniform("first", &[&k]);
            if k == 0 {
                1e-6
            } else {
                0.2e-6 * 150f64.powf(u)
            }
        })
        .collect();
    for (k, th) in th.iter().enumerate() {
        // every source 0 at t = 0 (the operating point is found by inspection), or the
        // other way round and a bias (it is solved)
        let b = [
            format!("if(V(ramp)>{th:e},1,0)"),
            format!("if(V(ramp)<{th:e},0,1)"),
            format!("if(time>{:e},1,0)", th * 1e-3),
            format!("if(V(ramp)>{th:e},1,0)\nV2 bias 0 1\nR2 bias 0 1k"),
        ];
        let b = &b[k % 4];
        let deck = format!(
            "* first\nVr ramp 0 PWL(0 0 1m 1)\nB1 out 0 V={b}\nR1 out 0 1k\n\
             .options plotwinsize=0 fs_meassmooth=0 numdgt=15 measdgt=12\n.tran 0 1m\n\
             .meas tran edge WHEN V(out)=0.5 rise=1\n.end\n"
        );
        let log = run(d.path(), "first", &deck, "", &[]);
        let line = log.lines().find(|l| l.starts_with("edge:")).unwrap();
        let t: f64 = line.rsplit_once("AT ").unwrap().1.trim().parse().unwrap();
        let want = th * 1e-3;
        // half a bracket: 1 % of the step the jump was found in
        assert!(
            (t - want).abs() < 0.02 * want + 1e-10,
            "{k}: {t:e}, not {want:e}"
        );
    }
}
