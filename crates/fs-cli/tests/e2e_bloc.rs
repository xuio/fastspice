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

/// `fs_bloc=2`: the edge of a gate without `Td` lies where its input crosses, and moves with it. A
/// ramp of 0.1 V/us reaches `th` at th * 10 us; the comparator drives an AND through resistors and
/// a flop behind it, whose inputs jump and must not mislead the search.
#[test]
fn gate_edges_follow_their_inputs() {
    let d = TempDir::new("bloc_edge");
    let edge = |th: f64, opt: &str| {
        let deck = format!(
            "* edge\nVr ramp 0 PWL(0 0 10u 1)\nVt th 0 {th:.12}\nV1 one 0 1\n\
             A1 ramp th 0 0 0 0 a 0 SCHMITT Vt=0 Vh=0 Vhigh=1 Vlow=0\nR1 a b 100\nR2 b 0 1Meg\n\
             A2 b one 0 0 0 0 c 0 AND Vhigh=1 Vlow=0 Ref=0.5\n\
             A3 one 0 c 0 0 0 q 0 DFLOP Vhigh=1 Vlow=0 Ref=0.5\nR3 q 0 1k\n\
             .options plotwinsize=0 fs_meassmooth=0 numdgt=15 measdgt=14\n.tran 0 10u\n\
             .meas tran edge WHEN V(q)=0.5 rise=1\n.end\n"
        );
        let log = run(d.path(), "edge", &deck, opt, &["--mode", "check"]);
        let line = log.lines().find(|l| l.starts_with("edge:")).unwrap();
        let t: f64 = line.rsplit_once("AT ").unwrap().1.trim().parse().unwrap();
        t - th * 1e-5
    };
    // late by the delay of the three gates, always the same time
    let late: Vec<f64> = (0..12)
        .map(|k| edge(0.37 + 1.7e-4 * f64::from(k), "fs_bloc=2"))
        .collect();
    let near = |t: &f64| (t - 3e-12).abs() < 1e-13 && (t - late[0]).abs() < 5e-14;
    assert!(late.iter().all(near), "late by {late:?}");
    // the edges without it lie on the time grid
    let grid: Vec<f64> = (0..4)
        .map(|k| edge(0.37 + 1.7e-4 * f64::from(k), ""))
        .collect();
    assert!(grid.iter().any(|t| t.abs() > 5e-11), "late by {grid:?}");
}

/// `fs_bloc=2`: a flop takes the data of a source that jumps in the clock's own instant as they
/// are after it, and those of another flop on the same clock as they were before.
#[test]
fn a_clock_reads_sources_new_and_flops_old() {
    let d = TempDir::new("bloc_clock");
    let deck = "* clock\nVc c 0 PULSE(0 1 1u 2n 2n 1u 4u)\nVu u 0 PWL(0 0 1u 0 1.002u 1)\n\
                Vd d 0 PWL(0 1 1u 1 1.002u 0)\nV1 one 0 1\n\
                A1 u 0 c 0 0 0 qu 0 DFLOP Ref=0.5\nA2 d 0 c 0 0 0 qd 0 DFLOP Ref=0.5\n\
                A3 one 0 c 0 0 0 q1 0 DFLOP Ref=0.5\nA4 q1 0 c 0 0 0 q2 0 DFLOP Ref=0.5\nA5 q2 0 c 0 0 0 q3 0 DFLOP Ref=0.5\n\
                .options plotwinsize=0\n.tran 0 11u\n\
                .meas tran u FIND V(qu) AT 2u\n.meas tran d FIND V(qd) AT 2u\n\
                .meas tran a FIND V(q1)+10*V(q2)+100*V(q3) AT 2u\n\
                .meas tran b FIND V(q1)+10*V(q2)+100*V(q3) AT 6u\n\
                .meas tran c FIND V(q1)+10*V(q2)+100*V(q3) AT 10u\n.end\n";
    let log = run(d.path(), "clock", deck, "fs_bloc=2", &["--mode", "check"]);
    let v = ["u", "d", "a", "b", "c"].map(|n| meas(&log, n));
    assert_eq!(v, [1.0, 0.0, 1.0, 11.0, 111.0]);
}

/// `fs_bloc=2`: a latch without `Td` that is reset by the current it ends, with nothing but an
/// ideal diode at the switch. The first reset is that of a coil with a resistance.
#[test]
fn a_latch_ends_the_current_that_resets_it() {
    let d = TempDir::new("bloc_latch");
    let deck = "* boost\nVIN in 0 6\nVC ck 0 PULSE(0 1 0.199u 2n 2n 40n 2u)\n\
                L1 in sw 10u Rser=0 IC=0\nS1 sw 0 q 0 SW\nD1 sw o DI\nC1 o 0 47u Rser=0 IC=10\n\
                R1 o 0 10\nB1 r 0 V=0.2*I(L1)-0.1\n\
                A1 ck r 0 0 0 0 q 0 SRFLOP Vhigh=1 Vlow=0 Ref=0.5\n\
                .model SW SW(Ron=20m Roff=1G Vt=0.5 Vh=0)\n\
                .model DI D(Ron=20m Roff=1G Vfwd=0)\n\
                .options plotwinsize=0 numdgt=15 measdgt=14\n.tran 0 600u 0 4n uic\n\
                .meas tran t WHEN V(q)=0.5 fall=1\n.meas tran top MAX I(L1)\n.end\n";
    let log = run(d.path(), "latch", deck, "fs_bloc=2", &[]);
    let want = 0.2e-6 - 500e-6 * (1.0f64 - 3.0 * 0.02 / 6.0).ln();
    let line = log.lines().find(|l| l.starts_with("t:")).unwrap();
    let t: f64 = line.rsplit_once("AT ").unwrap().1.trim().parse().unwrap();
    assert!((t - want).abs() < 2e-11, "{t}, not {want}");
    let top = meas(&log, "top");
    assert!((top - 3.0).abs() < 1e-5, "{top}");
}

/// `fs_bloc=2`: gates that switch each other round and round are named.
#[test]
fn a_ring_without_a_delay_is_named() {
    let d = TempDir::new("bloc_ring");
    let deck = "* ring\nV1 on 0 PWL(0 0 1u 0 1.01u 1)\nA1 a on 0 0 0 b 0 0 AND\nA2 b 0 0 0 0 0 a 0 BUF\n\
                R1 a 0 1k\n.options fs_bloc=2\n.tran 0 10u\n.end\n";
    std::fs::write(d.path().join("ring.net"), deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .current_dir(d.path())
        .args(["-b", "ring.net"])
        .output_timeout()
        .expect("run fastspice");
    let e = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{e}");
    assert!(e.contains("without a delay") && e.contains("a2, a1"), "{e}");
}
