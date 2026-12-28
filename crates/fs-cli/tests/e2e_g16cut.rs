//! The G16 step cut `.options fs_g16cut=N` end to end.
//!
//! The decks are the smallest forms of the failure the option exists for: a clock that comes
//! from the circuit itself (no source corner, so no breakpoint) runs through a gate chain; an
//! edge detector (clock AND delayed inverse clock) makes a pulse of a few ns from it, far
//! shorter than the 50 ns maxstep; the latch behind it only changes state if some time point
//! falls inside the pulse.

mod common;

use common::*;
use fs_out::plot::Column;
use fs_spec::OutputTimeout as _;
use std::process::Command;

/// Edge-detector latch: set at rising, reset at falling clock edges. `gates` buffers in the
/// clock path, a pulse of about 0.7 * `tau_p` ns.
fn latch_deck(freq: &str, gates: usize, tau_p: u32) -> String {
    let mut s = format!(
        "* self-timed pulse into a latch\nVs ct 0 SIN(2.5 2.5 {freq})\n\
         Bclk c0 0 V=if(V(ct)>2.6,5,0)\nRc0 c0 a0 100\nCc0 a0 0 1p\n"
    );
    for i in 0..gates {
        let k = i + 1;
        s += &format!("Bg{i} g{i} 0 V=if(V(a{i})>2.5,5,0)\nRg{i} g{i} a{k} 100\nCg{i} a{k} 0 1p\n");
    }
    s + &format!(
        "Rd a{gates} d 1k\nCd d 0 {tau_p}p\n\
         Bs s 0 V=if(V(a{gates})>2.5,if(V(d)<2.5,5,0),0)\n\
         Br r 0 V=if(V(a{gates})<2.5,if(V(d)>2.5,5,0),0)\n\
         A1 s r 0 0 0 0 q 0 SRFLOP vhigh=5 vlow=0 ref=2.5 trise=1n tfall=1n\nRq q 0 1k\n\
         .options reltol=3e-3\n.meas tran qa AVG V(q) FROM 1u TO 5u\n"
    )
}

/// Devices with memory behind the latch: a Schmitt trigger with delay, two hysteresis switches
/// with charged capacitors, a transmission line, a `delay()` source, a divide-by-two flop.
fn memory_deck(freq: &str, gates: usize, tau_p: u32, cl: &str) -> String {
    latch_deck(freq, gates, tau_p)
        + &format!(
            "A2 q 0 0 0 0 0 qs 0 SCHMITT vt=2.5 vh=1 vhigh=5 vlow=0 trise=2n tfall=2n td=5n\n\
             Rqs qs 0 1k\n\
             S1 vp x s 0 SWH\nRx x 0 10k\nCx x 0 {cl}\nVp vp 0 5\n\
             .model SWH SW(Ron=100 Roff=1G vt=2.5 vh=2)\n\
             S2 vp y qs 0 SWH\nRy y 0 1k\nCy y 0 {cl}\n\
             T1 y 0 z 0 Z0=1k Td=400n\nRz z 0 1k\n\
             Bz w 0 V=delay(V(z),300n)\n\
             A3 nq 0 a{gates} 0 0 nq tq 0 DFLOP vhigh=5 vlow=0 trise=1n tfall=1n td=2n\n\
             Rnq nq 0 1k\nRtq tq 0 1k\n\
             .meas tran mqs AVG V(qs) FROM 1u TO 5u\n.meas tran mx AVG V(x) FROM 1u TO 5u\n\
             .meas tran my AVG V(y) FROM 1u TO 5u\n.meas tran mz AVG V(z) FROM 1u TO 5u\n\
             .meas tran mw AVG V(w) FROM 1u TO 5u\n.meas tran mtq AVG V(tq) FROM 1u TO 5u\n"
        )
}

/// A zero-delay chain of `gates` gates whose input flips at random between any two time
/// points: no step length resolves it.
fn restless_deck(gates: usize) -> String {
    let mut s =
        "* a chain that flips at every step\nBin g0 0 V=if(sin(3.7e10*time)>0,5,0)\n".to_string();
    for i in 0..gates {
        s += &format!("B{i} g{} 0 V=if(V(g{i})>2.5,5,0)\n", i + 1);
    }
    s + &format!("R1 g{gates} q 1k\nC1 q 0 10n\n.meas tran qa AVG V(q) FROM 1u TO 5u\n")
}

fn run(name: &str, deck: &str, maxstep: &str, args: &[&str]) -> Run {
    let text = format!("{deck}.tran 0 5u 0 {maxstep}\n.end\n");
    let mut a = vec!["--stats", "--raw-double"];
    a.extend(args);
    try_run_text(name, &text, &a).unwrap_or_else(|e| panic!("{e}"))
}

const ON: [&str; 2] = ["--option", "fs_g16cut=1"];
const OFF: [&str; 2] = ["--option", "fs_bloc=0"];

/// The run's total of the counter `key` (the first in stats.json; the per-step ones follow).
fn stat(r: &Run, key: &str) -> u64 {
    let pat = format!("\"{key}\":");
    let k = (r.stats.find(&pat)).unwrap_or_else(|| panic!("{key} missing in stats.json"));
    let v = r.stats[k + pat.len()..].trim_start();
    let n = v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len());
    v[..n].parse().unwrap()
}

/// The `.meas` results (`q...`/`m...`; `meas_lines` also takes other log lines with a `=`).
fn meas(r: &Run) -> Vec<(String, f64)> {
    let lines = (r.log.lines()).filter(|l| l.contains(": AVG("));
    let m = meas_lines(lines);
    assert!(!m.is_empty(), "no .meas result in {}", r.log);
    m
}

/// Every column of every plot, as bits.
fn bits(r: &Run) -> Vec<(String, Vec<u64>)> {
    (r.plots.iter())
        .flat_map(|p| p.names.iter().map(move |n| (p, n)))
        .map(|(p, n)| match p.column(&n.to_lowercase()) {
            Some(Column::Real(v)) => (n.clone(), v.iter().map(|x| x.to_bits()).collect()),
            _ => panic!("no real column {n}"),
        })
        .collect()
}

#[test]
fn a_pulse_shorter_than_the_step_reaches_the_latch() {
    let deck = latch_deck("1meg", 6, 5);
    let q = |r: &Run| meas(r)[0].1;
    let fine = run("g16cut-latch", &deck, "0.5n", &[]);
    assert!((q(&fine) - 2.436).abs() < 0.01, "converged {}", q(&fine));
    // without the cut the latch is never reset: it stays high
    // (`fs_bloc=0`: the jump location, on by default since 1.1.0, finds the pulse without the cut)
    let off = run("g16cut-latch", &deck, "50n", &OFF);
    assert!(q(&off) > 4.9, "off {}", q(&off));
    assert!(!off.log.contains("G16 step cut") && !off.stderr.contains("G16 step cut"));
    let on = run("g16cut-latch", &deck, "50n", &[ON, OFF].concat());
    assert!((q(&on) - q(&fine)).abs() < 0.02, "on {}", q(&on));
    let located = run("g16cut-latch", &deck, "50n", &[]);
    assert!((q(&located) - q(&fine)).abs() < 0.02, "{}", q(&located));
    let cuts = stat(&on, "g16_cuts");
    assert!(cuts > 0);
    let line = format!("G16 step cut: {cuts} step(s)");
    assert!(on.log.contains(&line), "{}", on.log);
    assert!(on.stderr.contains(&line), "{}", on.stderr);
}

#[test]
fn a_circuit_that_always_flips_finishes_and_reports_the_bound() {
    let deck = restless_deck(8);
    let off = run("g16cut-restless", &deck, "50n", &[]);
    let on = run("g16cut-restless", &deck, "50n", &ON);
    let (cuts, bound) = (stat(&on, "g16_cuts"), stat(&on, "g16_cut_bound"));
    let (points, points_off) = (stat(&on, "points"), stat(&off, "points"));
    assert!(bound > 0 && cuts > 0, "{cuts} {bound}");
    assert!(cuts <= 4 * points, "{cuts} cuts, {points} points");
    // one bound hit costs at most the 64 floor steps of its window and the regrowth
    assert!(points < 10 * points_off, "{points} vs {points_off}");
    let line = format!("WARNING: G16 step cut: {bound} step(s) accepted at the cut's bound");
    assert!(on.log.contains(&line), "{}", on.log);
    assert!(on.stderr.contains(&line), "{}", on.stderr);
}

/// The structured notices of a run with G16's own lines (a chain long enough for its
/// 15 iterations) and the cut's: the cuts and the bound are entries of their own, G16's entry
/// keeps its own total.
#[test]
fn the_cut_has_its_own_structured_notices() {
    let on = run("g16cut-notices", &restless_deck(20), "50n", &ON);
    let (cuts, bound) = (stat(&on, "g16_cuts"), stat(&on, "g16_cut_bound"));
    assert!(bound > 0 && cuts > 0, "{cuts} {bound}");
    let lines: Vec<String> = (on.stderr.lines())
        .filter_map(|l| Some(l.strip_prefix("fastspice: ")?.to_string()))
        .collect();
    let got = fs_cli::notices::collect(&[], [(0, &lines[..])]);
    let of = |kind: &str| -> Vec<_> {
        (got.iter().filter(|n| n.kind == kind))
            .map(|n| (n.warning, n.t.is_some(), n.count))
            .collect()
    };
    assert_eq!(of("G16-cut"), [(false, false, cuts), (true, true, bound)]);
    let long = (lines.iter())
        .find_map(|l| l.strip_prefix("G16: ")?.split(' ').next()?.parse().ok())
        .unwrap_or_else(|| panic!("no G16 total in {}", on.stderr));
    assert_eq!(of("G16"), [(false, true, long)]);
}

#[test]
fn devices_with_memory_follow_the_converged_run_after_a_cut() {
    let deck = memory_deck("1meg", 6, 15, "20p");
    let fine = run("g16cut-mem", &deck, "0.5n", &[]);
    let on = run("g16cut-mem", &deck, "50n", &ON);
    assert!(stat(&on, "g16_cuts") > 0);
    let (a, b) = (meas(&fine), meas(&on));
    assert_eq!(a.len(), 7);
    for ((n, x), (_, y)) in a.iter().zip(&b) {
        assert!((x - y).abs() < 0.03 * x.abs(), "{n}: {x} converged, {y} on");
    }
}

/// Rejected attempts before the cut carry hysteresis-switch flips into the retry (step 13; all
/// of them with `fs_xhard=0`, a low `itl4` gives the Newton failures): the cut must take them
/// back. The engine asserts the restored memories against the accepted ones in debug builds;
/// before the fix this deck fails that assertion.
#[test]
fn the_cut_takes_back_flips_carried_by_earlier_attempts() {
    let deck = memory_deck("2meg", 4, 10, "1p") + ".options itl4=6 fs_xhard=0\n";
    let on = run(
        "g16cut-carried",
        &deck,
        "200n",
        &["--option", "fs_g16cut=3"],
    );
    assert!(stat(&on, "g16_cuts") > 0 && stat(&on, "rejected_newton") > stat(&on, "g16_cuts"));
}

#[test]
fn off_is_bit_identical_to_no_option() {
    for deck in [memory_deck("1meg", 6, 15, "20p"), restless_deck(8)] {
        let none = run("g16cut-off", &deck, "50n", &[]);
        let zero = run("g16cut-off", &deck, "50n", &["--option", "fs_g16cut=0"]);
        assert!(bits(&none) == bits(&zero));
        for k in ["points", "rejected", "iterations"] {
            assert_eq!(stat(&none, k), stat(&zero, k), "{k}");
        }
        for r in [&none, &zero] {
            assert_eq!((stat(r, "g16_cuts"), stat(r, "g16_cut_bound")), (0, 0));
        }
    }
}

#[test]
fn invalid_values_decline() {
    for v in ["-1", "0.5", "1001", "1e30", "on"] {
        let text = format!(
            "{}.options fs_g16cut={v}\n.tran 0 5u 0 50n\n.end\n",
            restless_deck(8)
        );
        let Err(e) = try_run_text("g16cut-bad", &text, &[]) else {
            panic!("fs_g16cut={v} was accepted");
        };
        assert!(e.contains("lt:option:fs_g16cut:invalid"), "{v}: {e}");
    }
}

/// T0 against T1 load by load (check mode), and the reference and fast runs' results bitwise.
#[test]
fn tiers_agree_bitwise_with_the_cut_on() {
    for deck in [memory_deck("1meg", 6, 15, "20p"), restless_deck(8)] {
        let go = |mode: &str| {
            run(
                "g16cut-tiers",
                &deck,
                "50n",
                &["--option", "fs_g16cut=1", "--mode", mode],
            )
        };
        let (t0, t1, check) = (go("ref"), go("run"), go("check"));
        assert!(stat(&t1, "g16_cuts") > 0);
        for r in [&t0, &check] {
            assert!(bits(r) == bits(&t1));
            assert_eq!(stat(r, "g16_cuts"), stat(&t1, "g16_cuts"));
        }
    }
}

/// T2 (the JIT LU kernels, forced by `FASTSPICE_LU=t2`): load by load against T0 (check mode),
/// and the raw file equal to T1's.
#[test]
fn t2_agrees_bitwise_with_the_cut_on() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-g16cut-t2-{}", tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = memory_deck("1meg", 6, 15, "20p");
    let net = dir.join("d.net");
    std::fs::write(&net, format!("{deck}.tran 0 5u 0 50n\n.end\n")).unwrap();
    let go = |lu: &str, mode: &str| {
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .env("FASTSPICE_LU", lu)
            .args(["-b", "--raw-double", "--mode", mode])
            .args(ON)
            .arg(&net)
            .output_timeout()
            .expect("spawn fastspice");
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{lu} {mode}: {err}");
        assert!(err.contains("G16 step cut"), "{lu} {mode}: {err}");
        mask_date(std::fs::read(net.with_extension("raw")).unwrap())
    };
    let t1 = go("t1", "run");
    assert!(go("t2", "run") == t1, "T2 differs from T1");
    assert!(
        go("t2", "check") == t1,
        "check mode with T2 differs from T1"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The cut's window and hold belong to one run: each `.step` point equals its own single run.
#[test]
fn step_points_equal_single_runs() {
    let stepped = latch_deck("{f}", 6, 15) + ".step param f list 1meg 2meg\n";
    let all = run("g16cut-step", &stepped, "50n", &ON);
    assert_eq!(all.plots.len(), 2);
    let mut cuts = 0;
    for (k, f) in ["1meg", "2meg"].iter().enumerate() {
        let one = latch_deck("{f}", 6, 15) + &format!(".param f={f}\n");
        let one = run("g16cut-step", &one, "50n", &ON);
        for n in ["time", "v(q)"] {
            let b = |p| real(p, n).iter().map(|x| x.to_bits()).collect::<Vec<_>>();
            assert!(b(&all.plots[k]) == b(&one.plots[0]), "f={f} {n}");
        }
        cuts += stat(&one, "g16_cuts");
    }
    assert!(cuts > 0);
    assert_eq!(stat(&all, "g16_cuts"), cuts);
}
