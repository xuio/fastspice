//! G16 Newton jump notice end to end on the public regression decks
//! `tests/decks/guards/newton_jump_counter{,_hold,_nofault}.net`: two-phase round()-held
//! counters clocked through slewing A-devices. With the bracketing of implicit slewing outputs
//! (also with `tripdt=1`) the engine counts like LTspice
//! (8 by 7.9 ms, fixtures `tests/fixtures/ltspice/guards/`; LTspice's run with `tripdt=1` is
//! identical to the one without, probes p1) and G16 stays silent. With step-stage
//! outputs (Trise/Tfall removed: nothing to bracket, one step spans each clock edge; LTspice
//! still counts 8, probes p2) the engine's counters end in another basin: `_nofault`
//! needs 15-17 Newton loads across each edge, and G16 must say so in the log and on stderr
//! without changing the result (the same count and value in run and check mode); the
//! fault-clear counter converges in 11 loads, as in its correct run, and is beyond G16 (the
//! recorded gap, `g16_gap_...`).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

/// `fastspice -b <args> deck` in `dir` (created fresh); (stderr with `dir` replaced by `DIR`,
/// log, raw bytes).
fn run_plain(dir: &std::path::Path, text: &str, args: &[&str]) -> (String, String, Vec<u8>) {
    std::fs::create_dir_all(dir).unwrap();
    let deck = dir.join("d.net");
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .args(args)
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let err = String::from_utf8_lossy(&out.stderr).replace(&*dir.to_string_lossy(), "DIR");
    let log = fs_out::log::decode_log(&std::fs::read(deck.with_extension("log")).unwrap());
    // the header's `Date:` line is wall-clock metadata (runs crossing a second differed)
    let raw = common::mask_date(std::fs::read(deck.with_extension("raw")).unwrap());
    assert!(
        raw.windows(6).any(|w| w == b"<date>"),
        "raw header without a Date: line"
    );
    std::fs::remove_dir_all(dir).ok();
    (err, log, raw)
}

/// `--notices summary`: the G16 notice lines and G16's total leave stderr and come back
/// as one count line at the end; every other stderr line, the log and the raw are
/// byte-identical to the default run (`--notices all` = no flag).
#[test]
fn notices_summary_counts_g16_per_kind() {
    let Some(text) = deck("newton_jump_counter_nofault") else {
        return;
    };
    let text = no_bloc(&no_btrip(&no_itlrej(&behavioural(&text))));
    let dir = std::env::temp_dir().join(format!("fs-e2e-njump-notices-{}", common::tmp_tag()));
    let (e0, l0, r0) = run_plain(&dir, &text, &[]);
    let (e1, l1, r1) = run_plain(&dir, &text, &["--notices", "all"]);
    let (e2, l2, r2) = run_plain(&dir, &text, &["--notices", "summary"]);
    // the log differs only in its clock lines
    let clockless = |l: &str| {
        l.lines()
            .filter(|x| !x.starts_with("Start Time:") && !x.starts_with("Total elapsed time:"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let (l0, l1, l2) = (clockless(&l0), clockless(&l1), clockless(&l2));
    assert!(
        e1 == e0 && l1 == l0,
        "--notices all differs from the default"
    );
    assert!(r1 == r0 && r2 == r0, "raw differs");
    assert!(l2 == l0, "the log must keep every line");
    let notice =
        |l: &&str| l.starts_with("fastspice: NOTICE: ") || l.starts_with("fastspice: G16: ");
    let summ = |l: &&str| l.starts_with("fastspice: NOTICE summary: ");
    let g16 = e0
        .lines()
        .filter(|l| l.starts_with("fastspice: NOTICE: G16") || l.starts_with("fastspice: G16: "))
        .count();
    assert!(g16 >= 2, "G16 did not fire");
    let rest0: Vec<&str> = e0.lines().filter(|l| !notice(l)).collect();
    let rest2: Vec<&str> = e2.lines().filter(|l| !summ(l)).collect();
    assert_eq!(rest2, rest0, "the other stderr lines are unchanged");
    assert!(!e2.contains("NOTICE: G16") && !e2.contains("fastspice: G16: "));
    // one line per kind, the counts add up to the hidden lines, at the end of stderr
    let lines: Vec<&str> = e2.lines().filter(summ).collect();
    let mut total = 0;
    let mut kinds = Vec::new();
    for l in &lines {
        let r = l.strip_prefix("fastspice: NOTICE summary: ").unwrap();
        let (k, n) = r.split_once(": ").unwrap();
        let n: usize = n.split(' ').next().unwrap().parse().unwrap();
        assert!(
            r.ends_with("line(s) not shown (--notices summary; the full lines are in the log)"),
            "{l}"
        );
        assert!(!kinds.contains(&k), "kind {k} twice");
        kinds.push(k);
        if k == "G16" {
            assert_eq!(n, g16, "G16 count");
        }
        total += n;
    }
    assert!(kinds.contains(&"G16"), "{lines:?}");
    assert_eq!(total, e0.lines().filter(notice).count(), "{lines:?}");
    let tail: Vec<&str> = e2.lines().rev().take(lines.len()).collect();
    assert!(tail.iter().all(summ), "summary at the end: {tail:?}");
}

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

struct Out {
    code: i32,
    stderr: String,
    log: String,
    g16_points: u64,
}

/// `fastspice -b --stats --mode <mode>` on `text` in a fresh directory.
fn run(name: &str, text: &str, mode: &str) -> Out {
    run_lim(name, text, mode, fs_spec::testproc::DEFAULT_TIMEOUT_S)
}

/// [`run`] with the e2e process limit raised to at least `min_s` seconds (known-slow decks).
fn run_lim(name: &str, text: &str, mode: &str, min_s: f64) -> Out {
    let dir =
        std::env::temp_dir().join(format!("fs-e2e-njump-{name}-{mode}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["-b", "--stats", "--mode", mode])
        .arg(&deck)
        .output_timeout_at_least(min_s)
        .expect("spawn fastspice");
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    let stats: serde_json::Value = std::fs::read_to_string(deck.with_extension("stats.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::Value::Null);
    std::fs::remove_dir_all(&dir).ok();
    Out {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        log,
        g16_points: stats["g16_points"].as_u64().unwrap_or(u64::MAX),
    }
}

/// The value of `.meas` `name` in an LTspice-style log (`cfin: v(cnt)=8 at 0.0079`).
fn meas(log: &str, name: &str) -> f64 {
    let l = log
        .lines()
        .find(|l| l.starts_with(&format!("{name}:")))
        .unwrap_or_else(|| panic!("no .meas {name} in the log:\n{log}"));
    let v = l
        .split('=')
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    v.parse().unwrap()
}

/// The LTspice 17.2.4 value of `.meas` `name` from the committed fixture.
fn lt_meas(deck: &str, name: &str) -> f64 {
    let p = root().join(format!("tests/fixtures/ltspice/guards/{deck}.lt.json"));
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
    v["log"]["meas"][name].as_f64().unwrap()
}

fn deck(name: &str) -> Option<String> {
    fs_spec::read_test_input(root().join(format!("tests/decks/guards/{name}.net")))
}

/// `tripdt=1` (longer than any step) on every A-device.
fn with_tripdt(text: &str) -> String {
    text.lines()
        .map(|l| {
            if l.starts_with('A') {
                format!("{l} tripdt=1\n")
            } else {
                format!("{l}\n")
            }
        })
        .collect()
}

/// Every A-device output a step stage (`trise=.. tfall=..` removed).
fn step_stages(text: &str) -> String {
    text.lines()
        .map(|l| {
            if l.starts_with('A') {
                let w: Vec<&str> = l
                    .split_whitespace()
                    .filter(|w| !w.starts_with("trise=") && !w.starts_with("tfall="))
                    .collect();
                format!("{}\n", w.join(" "))
            } else {
                format!("{l}\n")
            }
        })
        .collect()
}

/// The deck without any bracketing: the A-device chain (SCHMITT, 8 BUFs, the last one's
/// inverted output the counter clock) replaced by behavioural sources with the same logic,
/// whose discontinuities nothing locates in time (LTspice still counts 8).
/// The deck with `.options fs_itlrej=0` (the storm window).
fn no_itlrej(text: &str) -> String {
    text.replace(".end\n", ".options fs_itlrej=0\n.end\n")
}

/// The deck with `.options fs_bloc=0`: G16's positive controls need clock flips of B sources
/// inside a step, and the jump location (on by default since 1.1.0) leaves none.
fn no_bloc(text: &str) -> String {
    text.replace(".end\n", ".options fs_bloc=0\n.end\n")
}

/// The deck with `.options fs_btrip=0` (no B-source trip cut).
fn no_btrip(text: &str) -> String {
    text.replace(".end\n", ".options fs_btrip=0\n.end\n")
}

/// With the default storm window (`fs_itlrej`) the behavioural
/// counter that is G16's silent-wrong control under the storm window counts like LTspice (8,
/// probe p5 b8).
#[test]
fn itlrej_counts_the_behavioural_counter_like_ltspice() {
    let Some(text) = deck("newton_jump_counter_nofault") else {
        return;
    };
    let r = run("nofault_behav_itlrej", &behavioural(&text), "run");
    assert_eq!(r.code, 0, "{}", r.stderr);
    let c = meas(&r.log, "cfin");
    assert!((c - 8.0).abs() <= 0.5, "cfin {c} (LTspice 8)\n{}", r.stderr);
}

fn behavioural(text: &str) -> String {
    let mut out = String::new();
    for l in text.lines() {
        if l.starts_with('A') {
            continue;
        }
        if l.starts_with(".tran") {
            out.push_str("Bq q 0 V=if(V(ct)>1.5,5,0)\n");
            let mut prev = "q".to_string();
            for k in 1..=8 {
                out.push_str(&format!("Bs{k} s{k} 0 V=if(V({prev})>2.5,5,0)\n"));
                prev = format!("s{k}");
            }
            out.push_str(&format!("Bk clkb 0 V=if(V({prev})>2.5,0,5)\n"));
        }
        out.push_str(l);
        out.push('\n');
    }
    out
}

fn g16_line(s: &str) -> bool {
    s.lines()
        .any(|l| l.contains("NOTICE: G16") || l.contains("G16: "))
}

#[test]
fn bracketed_counter_counts_like_ltspice_without_notice() {
    for name in [
        "newton_jump_counter",
        "newton_jump_counter_hold",
        "newton_jump_counter_nofault",
    ] {
        let Some(text) = deck(name) else {
            return; // packaged without tests/
        };
        // tripdt=1: LTspice's run is the same as without (probes p1); before the change
        // it switched the bracketing off here and the fault-clear counter counted 1
        for (tag, text) in [("", text.clone()), ("_tripdt", with_tripdt(&text))] {
            let r = run(&format!("{name}{tag}"), &text, "run");
            assert_eq!(r.code, 0, "{name}{tag}: {}", r.stderr);
            let (c, lt) = (meas(&r.log, "cfin"), lt_meas(name, "cfin"));
            assert!((c - lt).abs() < 0.01, "{name}{tag}: cfin {c}, LTspice {lt}");
            assert_eq!(r.g16_points, 0, "{name}{tag}: G16 fired:\n{}", r.stderr);
            assert!(
                !g16_line(&r.log) && !g16_line(&r.stderr),
                "{name}{tag}: {}",
                r.stderr
            );
        }
    }
}

#[test]
fn g16_notices_the_unbracketed_counter() {
    let Some(text) = deck("newton_jump_counter_nofault") else {
        return;
    };
    // the control needs the storm window: with `fs_itlrej` (default) the
    // behavioural counter counts like LTspice (test below); it also needs the B-source trip cut
    // off: with it (LTspice tripdv/tripdt) the counter counts 8 like LTspice
    let text = no_bloc(&no_btrip(&no_itlrej(&behavioural(&text))));
    let r = run("nofault_behav", &text, "run");
    assert_eq!(r.code, 0, "{}", r.stderr);
    // positive control: the known silent-wrong result (24 counts; LTspice 8, probe
    // p5 b8) ...
    let c = meas(&r.log, "cfin");
    assert!(
        (c - 8.0).abs() > 0.5,
        "the behavioural counter is right now ({c}): G16's control is gone"
    );
    // ... is never silent: rate-limited notices and the total, in the log and on stderr
    assert!(r.g16_points > 0, "G16 did not fire:\n{}", r.stderr);
    let notices = |s: &str| s.lines().filter(|l| l.contains("NOTICE: G16")).count();
    let n = notices(&r.stderr);
    assert!(
        (1..=fs_spec::guards::G16_NOTICE_MAX).contains(&n),
        "{}",
        r.stderr
    );
    assert_eq!(notices(&r.log), n, "the same notices in the log");
    let total = format!("G16: {} accepted point(s)", r.g16_points);
    assert!(
        r.stderr.contains(&total) && r.log.contains(&total),
        "the total line:\n{}",
        r.stderr
    );
    // warn only: check mode (T0 = T1 per iteration) gives the same count and the same result
    let k = run("nofault_behav", &text, "check");
    assert_eq!(k.code, 0, "check mode: {}", k.stderr);
    assert_eq!(k.g16_points, r.g16_points);
    assert_eq!(meas(&k.log, "cfin").to_bits(), c.to_bits());
}

/// Step-stage outputs: before, the
/// `_nofault` counter counted 24 and the fault-clear counter 1 (the G16 control and its recorded
/// gap); with the bracket both count like LTspice (8; probes p2 g1_step/g3_step).
#[test]
fn step_stage_counters_count_like_ltspice() {
    for name in [
        "newton_jump_counter",
        "newton_jump_counter_hold",
        "newton_jump_counter_nofault",
    ] {
        let Some(text) = deck(name) else {
            return;
        };
        let r = run(&format!("{name}_step"), &step_stages(&text), "run");
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let (c, lt) = (meas(&r.log, "cfin"), lt_meas(name, "cfin"));
        assert!(
            (c - lt).abs() < 0.01,
            "{name} step stages: cfin {c}, LTspice {lt}"
        );
    }
}

/// The static held-state notice: a B source applying round()/floor()/ceil()/
/// int() to its own node voltage is named once, in the log and on stderr; a quantised read of
/// another node (here the clock) is not held state of that source and stays silent.
#[test]
fn held_state_notice_names_the_quantised_sources() {
    let Some(text) = deck("newton_jump_counter") else {
        return;
    };
    let r = run("held", &text, "run");
    assert_eq!(r.code, 0, "{}", r.stderr);
    let held = |s: &str| {
        s.lines()
            .filter(|l| l.contains("applies round() to its own node voltage"))
            .count()
    };
    // Bm reads round(V(m)), Bc round(V(cnt))
    assert_eq!(held(&r.stderr), 2, "{}", r.stderr);
    assert_eq!(held(&r.log), 2, "{}", r.log);
    assert!(!g16_line(&r.stderr), "not a G16 line: {}", r.stderr);
    let other = "* quantised read of another node\nV1 a 0 SIN(0 2 1k)\nB1 0 b I=floor(V(a))-V(b)\nR1 b 0 1k\n.tran 2m\n.end\n";
    let k = run("held_other", other, "run");
    assert_eq!(k.code, 0, "{}", k.stderr);
    assert!(!k.stderr.contains("NOTICE"), "{}", k.stderr);
    let own = other.replace("floor(V(a))-V(b)", "floor(V(b)+V(a))-V(b)");
    let k = run("held_own", &own, "run");
    assert!(
        k.stderr.contains("applies floor() to its own node voltage"),
        "{}",
        k.stderr
    );
}

/// A failed run keeps its G16 notices: the unbracketed counter (now
/// its behavioural variant, as step stages are bracketed now; G16 fires on its first clock edges) with a source that turns infinite at 7 ms, so the run fails with a too
/// small time step after its G16 points; the notices and the total come on stderr before the
/// failure line. (Earlier this used tests/decks/gen/gen_98, which failed for a while
/// before any G16 point; see `gen_98_completes_through_switch_chatter`.)
#[test]
fn g16_notices_of_a_failed_run_are_printed() {
    let Some(text) = deck("newton_jump_counter_nofault") else {
        return;
    };
    let text = no_bloc(&no_itlrej(&behavioural(&text))).replace(
        ".end\n",
        "Bx x 0 V=if(time>7m, 1e300*1e300, 0)\nRx x 0 1k\n.end\n",
    );
    let r = run("fail_after_g16", &text, "run");
    assert_ne!(
        r.code, 0,
        "the run no longer fails: update this test\n{}",
        r.stderr
    );
    let notice = r.stderr.find("NOTICE: G16");
    let total = r.stderr.find("G16: ");
    let failed = r.stderr.find("simulation failed");
    assert!(
        notice.is_some() && total.is_some() && failed.is_some(),
        "{}",
        r.stderr
    );
    assert!(notice < failed && total < failed, "{}", r.stderr);
}

/// Implicit step stages and slewing outputs:
/// COUNTER (step and slewing stage) and PHASEDET bracket their switching crossings like the other
/// types. Unbracketed, a COUNTER edge came one step (~2 us at 8 ms) after its clock crossing and
/// a 10 kHz PHASEDET pump charged 19 % too little (0.2 us / 20 ns-maxstep references and
/// LTspice: probes q1/q3). Clock and a rise through 2.5 V at (k + 3/4)·0.5 ms; the pump
/// is UP for 30° (8.33 us) of each 100 us period, 0.833 nC into 100 nF = 8.333 mV per period.
#[test]
fn counter_and_phasedet_events_bracketed() {
    let text = "* COUNTER and PHASEDET bracketing\n\
        Vs ct 0 SIN(2.5 1 2k 0 0 90)\n\
        A1 ct 0 0 0 0 qb q 0 COUNTER cycles=2 vhigh=5 vlow=0\n\
        A2 ct 0 0 0 0 qb2 q2 0 COUNTER cycles=2 vhigh=5 vlow=0 trise=20n tfall=20n\n\
        Rq q 0 1k\nRq2 q2 0 1k\nRqb qb 0 1k\nRqb2 qb2 0 1k\n\
        Va a 0 SIN(0.5 0.4 10k 0 0 -30)\nVb b 0 SIN(0.5 0.4 10k 0 0 -60)\n\
        A3 a b 0 0 0 0 p 0 PHASEDET iout=100u\nCp p 0 100n\nRp p 0 1G\n\
        .tran 0 2m\n\
        .meas tran tc WHEN V(ct)=2.5 RISE=1 TD=0.8m\n\
        .meas tran tq WHEN V(q)=2.5 CROSS=1 TD=0.8m\n\
        .meas tran tq2 WHEN V(q2)=2.5 CROSS=1 TD=0.8m\n\
        .meas tran vp FIND V(p) AT=1.995m\n\
        .end\n";
    for mode in ["check", "run"] {
        let o = run("ctrpd", text, mode);
        assert_eq!(o.code, 0, "{mode}: {}", o.stderr);
        if mode == "check" {
            continue;
        }
        let w = 2e-3 / 65536.0;
        // `tc: v(ct)=2.5 AT 0.000875`: the instant after AT
        let at = |name: &str| -> f64 {
            let l = o
                .log
                .lines()
                .find(|l| l.starts_with(&format!("{name}:")))
                .unwrap();
            let v = l.split(" AT ").nth(1).unwrap_or_else(|| panic!("{l}"));
            v.trim().parse().unwrap()
        };
        let (tc, tq, tq2) = (at("tc"), at("tq"), at("tq2"));
        assert!((tc - 0.875e-3).abs() < 1e-9, "clock crossing {tc:e}");
        // step stage: the edge lies inside the bracketed step across the crossing
        assert!(
            (tq - tc).abs() <= w,
            "step COUNTER edge {tq:e} vs clock {tc:e}"
        );
        // slewing stage: half the 20 ns ramp after a step of at most 20 ns across the crossing
        assert!(
            tq2 - tc >= 0.0 && tq2 - tc <= 30e-9,
            "slewing COUNTER edge {tq2:e} vs clock {tc:e}"
        );
        // 20 complete UP pulses by 1.995 ms (the last 1.9083..1.9167 ms)
        let vp = meas(&o.log, "vp");
        assert!(
            (vp / (20.0 * 8.3333e-3) - 1.0).abs() < 0.01,
            "pump charge {vp}"
        );
    }
}

/// gen_98 (fs-testgen seed 98): a hard switch (`SM3`, Vh=0) chatters inside
/// Newton from 9.061 us (no consistent state at small steps), as in LTspice, whose log has
/// Def Con intervals from 9.06104 us on (~95k in the run) and which finishes. Since then the
/// run failed at 9.66 us on the G6 bound of 1000 uncontrolled points per analysis; with that
/// bound removed it completes and every `.meas` is within 3 % of
/// LTspice 17.2.4 (m4 = MAX V(n5) ~ 437 kV from the inductive kick).
#[test]
fn gen_98_completes_through_switch_chatter() {
    let Ok(text) = std::fs::read_to_string(root().join("tests/decks/gen/gen_98.net")) else {
        return;
    };
    // ~4-5 min in the debug profile under suite load (260 s)
    let r = run_lim("gen_98", &text, "run", fs_spec::testproc::SLOW_TIMEOUT_S);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let p = root().join("tests/fixtures/ltspice/gen/gen_98.lt.json");
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
    for m in ["m1", "m2", "m3", "m4"] {
        let (ours, lt) = (meas(&r.log, m), v["log"]["meas"][m].as_f64().unwrap());
        assert!(
            (ours - lt).abs() <= 0.03 * lt.abs(),
            "{m}: ours {ours}, LTspice {lt}"
        );
    }
}
