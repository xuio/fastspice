//! The PWM latch `pwmlatch` end to
//! end on synthetic decks of our own: the type is written as the masked type name in the plain
//! models (the only way a deck reaches it; feature `lt:adev:hidden`). LTspice refuses every plain-text form of it, so these decks have no
//! LTspice fixtures: the expectations are the measured rules of section 15 (set on a rising set
//! input unless the comparator trips, comparator reset after the `minon` blanking, break on the
//! falling set input; with `nobreak cycles=N` at most N breaks skipped in a row) on stimuli whose
//! event times are known in closed form. Every deck also runs in check mode (T0 ≡ T1).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::read_raw;

/// The masked type name in the plain models (six equal bytes).
const MASKED: &[u8] = &[0xfd; 6];

/// Run `fastspice -b [--mode m]` on the deck text (`@MASKED@` = the masked type) under the default
/// spec; `(exit, stderr, plot)`.
fn run(name: &str, text: &str, mode: &str) -> (i32, String, Option<Plot>) {
    run_spec(name, text, mode, None)
}

/// As [`run`], with `--spec` when given.
fn run_spec(name: &str, text: &str, mode: &str, spec: Option<&str>) -> (i32, String, Option<Plot>) {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "fs-e2e-pwmlatch-{name}-{mode}-{}-{}",
        spec.unwrap_or("default"),
        common::tmp_tag()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    let mut b = Vec::new();
    for (i, part) in text.split("@MASKED@").enumerate() {
        if i > 0 {
            b.extend_from_slice(MASKED);
        }
        b.extend_from_slice(part.as_bytes());
    }
    std::fs::write(&deck, &b).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .args(["--mode", mode])
        .args(spec.map(|s| ["--spec", s]).into_iter().flatten())
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let plot = std::fs::read(deck.with_extension("raw"))
        .ok()
        .map(|b| read_raw(&b).expect("our raw readable").plots.remove(0));
    std::fs::remove_dir_all(&dir).ok();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        plot,
    )
}

/// Rising (`true`) and falling crossings of `col` through `mid`, linearly interpolated.
fn edges(p: &Plot, col: &str, mid: f64) -> Vec<(bool, f64)> {
    let (t, v) = match (p.column("time"), p.column(col)) {
        (_, Some(Column::Real(v))) => (p.x(), v),
        _ => panic!("no column {col}: {:?}", p.names),
    };
    let mut e = Vec::new();
    for i in 1..t.len() {
        let (a, b) = (v[i - 1] - mid, v[i] - mid);
        if (a < 0.0) != (b < 0.0) {
            e.push((b >= 0.0, t[i - 1] + (t[i] - t[i - 1]) * a / (a - b)));
        }
    }
    e
}

/// Check mode under both specs (T0 ≡ T1; FSSPEC-2 with the S1 lever), then a
/// run under the default spec; the run's rising and falling edges of `v(q)`.
fn q_edges(name: &str, text: &str) -> Vec<(bool, f64)> {
    for spec in ["FSSPEC-1", "FSSPEC-2"] {
        let (code, err, _) = run_spec(name, text, "check", Some(spec));
        assert_eq!(code, 0, "{name}: check mode ({spec}) failed: {err}");
    }
    let (code, err, plot) = run(name, text, "run");
    assert_eq!(code, 0, "{name}: {err}");
    edges(&plot.expect("raw"), "v(q)", 0.5)
}

fn near(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

/// Clock edges at k µs set the latch; the comparator `V(cs) - V(ea) >= Vt` (cs a 0..1 V ramp
/// over 900 ns, ea = 0.6 V, Vt = -0.1) resets it at 450 ns into each cycle; n6 is the
/// complement.
#[test]
fn set_on_clock_reset_by_comparator() {
    let e = q_edges(
        "cmp",
        "* PWMLATCH clock + ramp comparator\n\
         Vclk clk 0 PULSE(0 1 0 1n 1n 500n 1u)\nVcs cs 0 PULSE(0 1 0 900n 1n 1n 1u)\n\
         Vea ea 0 0.6\nA1 clk cs 0 0 ea qb q 0 @MASKED@ vt=-.1 minon=20n tripdt=1n trise=2n\n\
         Rq q 0 1k\nRqb qb 0 1k\n.tran 0 4.5u\n.end\n",
    );
    assert_eq!(e.len(), 10, "{e:?}");
    for (k, pair) in e.chunks(2).enumerate() {
        let t0 = k as f64 * 1e-6;
        assert!(
            pair[0].0 && near(pair[0].1, t0 + 1.5e-9, 2e-9),
            "set {k}: {pair:?}"
        );
        assert!(
            !pair[1].0 && near(pair[1].1, t0 + 450e-9, 3e-9),
            "reset {k}: {pair:?}"
        );
    }
}

/// `slope`: a term of the reset comparator, c = V(n2) - V(n3) + V(n4) - V(n5) + slope,
/// evaluated at every iterate (constant or expression of node voltages). The 0-1 V ramp on cs over
/// 900 ns against Vea = 0.6 and Vt = -0.1 resets at V(cs) = 0.5 - slope: slope=0.2 at 270 ns,
/// slope=V(cs) at V(cs) = 0.25 (225 ns); without slope at 450 ns (set_on_clock_reset_by_comparator).
#[test]
fn slope_shifts_the_reset() {
    for (slope, t_reset) in [("slope=0.2", 270e-9), ("slope=V(cs)", 225e-9)] {
        let e = q_edges(
            "slope",
            &format!(
                "* PWMLATCH slope term\n\
                 Vclk clk 0 PULSE(0 1 0 1n 1n 500n 1u)\nVcs cs 0 PULSE(0 1 0 900n 1n 1n 1u)\n\
                 Vea ea 0 0.6\nA1 clk cs 0 0 ea qb q 0 @MASKED@ vt=-.1 minon=20n tripdt=1n \
                 trise=2n {slope}\nRq q 0 1k\nRqb qb 0 1k\n.tran 0 2.5u\n.end\n"
            ),
        );
        assert_eq!(e.len(), 6, "{slope}: {e:?}");
        for (k, pair) in e.chunks(2).enumerate() {
            let t0 = k as f64 * 1e-6;
            assert!(pair[0].0, "{slope} set {k}: {pair:?}");
            assert!(
                !pair[1].0 && near(pair[1].1, t0 + t_reset, 3e-9),
                "{slope} reset {k}: {pair:?}"
            );
        }
    }
}

/// Implicit step stages: a step-stage latch (no
/// Trise/Tfall, no tripdt) brackets its set and comparator crossings to tstop/65536 (61 ns at
/// 4 ms), so its edges follow the slow sine inputs within that bound; before, one step late
/// (~1.5 us at 8 ms, probes q1/q3). Set: n1 rises through 0.5 at (k + 1/4) ms;
/// reset: V(cs) rises through Vt = 0.2 at (k + 1/2 + asin(0.2)/2π) ms.
#[test]
fn step_stage_edges_bracketed() {
    let e = q_edges(
        "stepbr",
        "* PWMLATCH step stage, slow inputs
         Vs ct 0 SIN(0.5 0.3 1k 0 0 -90)
Vc cs 0 SIN(0 1 1k 0 0 180)
         A1 ct cs 0 0 0 qb q 0 @MASKED@ vt=0.2 nobreak
Rq q 0 1k
Rqb qb 0 1k
         .tran 0 4m
.end
",
    );
    assert_eq!(e.len(), 8, "{e:?}");
    let w = 4e-3 / 65536.0;
    let reset = 0.5e-3 + fs_libm::asin(0.2) / (2.0 * std::f64::consts::PI) * 1e-3;
    for (k, pair) in e.chunks(2).enumerate() {
        let t0 = k as f64 * 1e-3;
        assert!(
            pair[0].0 && near(pair[0].1, t0 + 0.25e-3, w),
            "set {k}: {pair:?}"
        );
        assert!(
            !pair[1].0 && near(pair[1].1, t0 + reset, w),
            "reset {k}: {pair:?}"
        );
    }
}

/// A comparator crossing inside the blanking resets at `tset + minon`; a comparator already
/// tripped at the clock edge skips the cycle (no minimum-on pulse; chip G probe m3894).
#[test]
fn minon_blanking_and_skip() {
    // ramp crosses the threshold 20 ns after the clock edge, minon = 100 ns
    let e = q_edges(
        "minon",
        "* PWMLATCH blanking\n\
         Vclk clk 0 PULSE(0 1 0 1n 1n 500n 1u)\nVcs cs 0 PULSE(0.48 1 0 900n 1n 1n 1u)\n\
         Vea ea 0 0.6\nA1 clk cs 0 0 ea 0 q 0 @MASKED@ vt=-.1 minon=100n trise=2n\n\
         Rq q 0 1k\n.tran 0 2.5u\n.end\n",
    );
    assert_eq!(e.len(), 6, "{e:?}");
    for pair in e.chunks(2) {
        let w = pair[1].1 - pair[0].1;
        assert!(near(w, 100e-9, 2e-9), "pulse width {w:e}: {pair:?}");
    }
    let e = q_edges(
        "skip",
        "* PWMLATCH skip\n\
         Vclk clk 0 PULSE(0 1 0 1n 1n 500n 1u)\nVcs cs 0 0.7\nVea ea 0 0.6\n\
         A1 clk cs 0 0 ea 0 q 0 @MASKED@ vt=-.1 minon=100n trise=2n\n\
         Rq q 0 1k\n.tran 0 2.5u\n.end\n",
    );
    assert!(
        e.is_empty(),
        "comparator tripped at every set: no pulse expected, got {e:?}"
    );
    // `forceon`: the clock edge sets also while the
    // comparator trips, which then resets at the end of the blanking (100 ns pulses)
    let e = q_edges(
        "forceon",
        "* PWMLATCH forceon\n\
         Vclk clk 0 PULSE(0 1 0 1n 1n 500n 1u)\nVcs cs 0 0.7\nVea ea 0 0.6\n\
         A1 clk cs 0 0 ea 0 q 0 @MASKED@ vt=-.1 minon=100n trise=2n forceon\n\
         Rq q 0 1k\n.tran 0 2.5u\n.end\n",
    );
    assert_eq!(e.len(), 6, "{e:?}");
    for (k, pair) in e.chunks(2).enumerate() {
        assert!(pair[0].0 && !pair[1].0, "{pair:?}");
        assert!(near(pair[0].1, k as f64 * 1e-6, 2e-9), "set {k}: {pair:?}");
        let w = pair[1].1 - pair[0].1;
        assert!(near(w, 100e-9, 2e-9), "pulse width {w:e}: {pair:?}");
    }
}

/// The minon deck of [`minon_blanking_and_skip`] (set at k µs, comparator reset 100 ns later,
/// clock high for 500 ns) with `minoff` added.
fn minoff_deck(minoff: &str) -> String {
    format!(
        "* PWMLATCH minoff\n\
         Vclk clk 0 PULSE(0 1 0 1n 1n 500n 1u)\nVcs cs 0 PULSE(0.48 1 0 900n 1n 1n 1u)\n\
         Vea ea 0 0.6\nA1 clk cs 0 0 ea 0 q 0 @MASKED@ vt=-.1 minon=100n trise=2n {minoff}\n\
         Rq q 0 1k\n.tran 0 2.5u\n.end\n"
    )
}

/// `minoff`: no effect (law m0; the reset at 100 ns, the clock low from
/// 501 ns, the next rise at 1 µs): the edges equal those without it, bit for bit, in run and
/// check mode. Without a rising set input inside the window `(reset, reset + minoff]` (600 ns;
/// 300 ns with the clock still high at the window end) the run is silent; a rising set input
/// inside it (950 ns, 1.5 µs) keeps the same edges and logs the warning
/// `lt:adev:PWMLATCH:minoff_unverified` (on stderr too), exit 0.
#[test]
fn minoff_no_effect_and_unverified_warning() {
    const KEY: &str = "lt:adev:PWMLATCH:minoff_unverified";
    let base = q_edges("minoff0", &minoff_deck(""));
    for (name, flags, warns) in [
        ("minoff600", "minoff=600n", false),
        ("minoff300", "minoff=300n", false),
        ("minoff950", "minoff=950n", true),
        ("minoff1500", "minoff=1.5u", true),
    ] {
        assert_eq!(base, q_edges(name, &minoff_deck(flags)), "{flags}");
        for mode in ["run", "check"] {
            let (code, err, _) = run(name, &minoff_deck(flags), mode);
            assert_eq!(code, 0, "{flags} {mode}: {err}");
            assert_eq!(err.contains(KEY), warns, "{flags} {mode}: {err}");
        }
    }
}

/// The falling set input resets the latch (clock low 100 ns per µs, the comparator never trips:
/// Chip G probe u3894_a); `nobreak` alone has no effect
/// With `nobreak cycles=3` every fourth falling edge applies (chip H probe dd3822u).
#[test]
fn break_nobreak_cycles() {
    let deck = |flags: &str| {
        format!(
            "* PWMLATCH break\n\
             Vclk clk 0 PULSE(1 0 900n 1n 1n 98n 1u)\nVea ea 0 0.6\n\
             A1 clk 0 0 0 ea 0 q 0 @MASKED@ vt=-.1 minon=20n trise=2n {flags}\n\
             Rq q 0 1k\n.tran 0 8.5u\n.end\n"
        )
    };
    // the clock is high at the OP: its first rising edge counts at the first point (spec 7)
    for (name, flags) in [("brk", ""), ("nobrk", "nobreak")] {
        let e = q_edges(name, &deck(flags));
        let falls: Vec<f64> = e.iter().filter(|x| !x.0).map(|x| x.1).collect();
        assert_eq!(falls.len(), 8, "{flags}: {e:?}");
        for (k, t) in falls.iter().enumerate() {
            assert!(
                near(*t, k as f64 * 1e-6 + 901.5e-9, 2e-9),
                "{flags}: break {k} at {t:e}"
            );
        }
    }
    // `cycles` implies `nobreak` (LTspice); `ref=.5` is the default set
    // threshold and has no effect (15.3)
    for (name, flags) in [
        ("cyc", "nobreak cycles=3"),
        ("cycnb", "cycles=3"),
        ("cycref", "cycles=3 ref=.5"),
        // `vh=1m` has no effect (15.3)
        ("cycvh", "cycles=3 vh=1m"),
    ] {
        let e = q_edges(name, &deck(flags));
        let falls: Vec<f64> = e.iter().filter(|x| !x.0).map(|x| x.1).collect();
        assert_eq!(falls.len(), 2, "{flags}: {e:?}");
        // set at 0; falling edges at 0.9, 1.9, 2.9 µs skipped, the one at 3.9 µs applies; set
        // again at 4 µs, the one at 7.9 µs applies
        assert!(
            near(falls[0], 3.9015e-6, 2e-9) && near(falls[1], 7.9015e-6, 2e-9),
            "{flags}: {falls:?}"
        );
    }
}

/// `cycles` saturation (value:cycles, vendor `cycles=1G`): a `cycles` above 2^29 - 1
/// saturates there: no break applies on this deck, bit for bit the same run as `cycles=2^29-1`
/// (the run declines `lt:adev:PWMLATCH:cycles-cap` only once that many breaks are skipped);
/// above 2^31 - 1 it declines `lt:adev:value:cycles`.
#[test]
fn cycles_above_cap_saturates() {
    let deck = |flags: &str| {
        format!(
            "* PWMLATCH cycles cap\n\
             Vclk clk 0 PULSE(1 0 900n 1n 1n 98n 1u)\nVea ea 0 0.6\n\
             A1 clk 0 0 0 ea 0 q 0 @MASKED@ vt=-.1 minon=20n trise=2n {flags}\n\
             Rq q 0 1k\n.tran 0 8.5u\n.end\n"
        )
    };
    let e = q_edges("cyc1g", &deck("cycles=1G"));
    assert_eq!(e.len(), 1, "one set, no break: {e:?}");
    let (c0, e0, p0) = run("cyc1gb", &deck("cycles=1G"), "run");
    let (c1, e1, p1) = run("cycmax", &deck("cycles=536870911"), "run");
    assert_eq!((c0, c1), (0, 0), "{e0} / {e1}");
    assert!(!e0.contains("cycles-cap"), "{e0}");
    let (p0, p1) = (p0.expect("raw"), p1.expect("raw"));
    assert_eq!(p0.names, p1.names);
    for n in &p0.names {
        let l = n.to_lowercase();
        match (p0.column(&l), p1.column(&l)) {
            (Some(Column::Real(a)), Some(Column::Real(b))) => {
                assert_eq!(a.len(), b.len(), "{n}");
                assert!(
                    a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits()),
                    "{n} differs between cycles=1G and cycles=2^29-1"
                );
            }
            _ => panic!("column {n}"),
        }
    }
    let (code, err, _) = run("cyc3g", &deck("cycles=3G"), "run");
    assert_eq!(code, 3, "{err}");
    assert!(err.contains("lt:adev:value:cycles"), "{err}");
}

/// `fullduty`: a falling set input never resets,
/// with or without `nobreak` (LTspice chip I dropout probe: no off-pulses), and the clock-set rule
/// does not apply (LTspice chip J, EXTOSC-fed: the gate stays on). The comparator reset after the
/// blanking is unchanged.
#[test]
fn fullduty_never_breaks() {
    let brk = |flags: &str| {
        format!(
            "* PWMLATCH fullduty\n\
             Vclk clk 0 PULSE(1 0 900n 1n 1n 98n 1u)\nVea ea 0 0.6\n\
             A1 clk 0 0 0 ea 0 q 0 @MASKED@ vt=-.1 minon=20n trise=2n {flags}\n\
             Rq q 0 1k\n.tran 0 8.5u\n.end\n"
        )
    };
    for flags in ["fullduty", "nobreak fullduty"] {
        let e = q_edges("fd", &brk(flags));
        assert_eq!(e.len(), 1, "{flags}: one set, never reset: {e:?}");
        assert!(e[0].0, "{flags}: {e:?}");
    }
    // the comparator still resets (same edges as set_on_clock_reset_by_comparator)
    let e = q_edges(
        "fdcmp",
        "* PWMLATCH fullduty + ramp comparator\n\
         Vclk clk 0 PULSE(0 1 0 1n 1n 50n 1u)\nVcs cs 0 PULSE(0 1 0 900n 1n 1n 1u)\n\
         Vea ea 0 0.6\nA1 clk cs 0 0 ea qb q 0 @MASKED@ vt=-.1 minon=20n tripdt=1n trise=2n fullduty\n\
         Rq q 0 1k\nRqb qb 0 1k\n.tran 0 4.5u\n.end\n",
    );
    assert_eq!(e.len(), 10, "{e:?}");
    for (k, pair) in e.chunks(2).enumerate() {
        let t0 = k as f64 * 1e-6;
        assert!(pair[0].0 && near(pair[0].1, t0 + 1.5e-9, 2e-9), "{pair:?}");
        assert!(!pair[1].0 && near(pair[1].1, t0 + 450e-9, 3e-9), "{pair:?}");
    }
    // set from an EXTOSC n7 (period ~39.4 us, comparator held off): nobreak alone has no effect
    // and breaks at every falling clock; fullduty holds
    let osc = |flags: &str| {
        format!(
            "* PWMLATCH set by an EXTOSC\nC1 ct 0 150p\n\
             A1 ct 0 0 0 0 0 clk 0 extosc duty=.5 icharge=7u vtcap=.75 vhcap=.46 trise=10n\n\
             Rk clk 0 1k\nVea ea 0 0.6\n\
             A2 clk 0 0 0 ea 0 q 0 @MASKED@ vt=-.1 trise=2n {flags}\n\
             Rq q 0 1k\n.tran 0 200u\n.end\n"
        )
    };
    let e = q_edges("fdosc0", &osc("nobreak"));
    assert!(e.iter().filter(|x| !x.0).count() >= 4, "{e:?}");
    for flags in ["fullduty", "nobreak fullduty"] {
        let e = q_edges("fdosc", &osc(flags));
        assert_eq!(e.len(), 1, "{flags}: {e:?}");
        assert!(e[0].0, "{flags}: {e:?}");
    }
    // unmeasured: with cycles, or set from a TIMER's or COUNTER's n7
    for (name, text) in [
        ("fdcyc", brk("nobreak cycles=3 fullduty")),
        (
            "fdtmr",
            "* PWMLATCH fullduty set by a TIMER\nVg g 0 1\n\
             A1 g 0 0 0 0 0 s 0 timer maxon=5u minoff=3u vtgo=.5 vhgo=.1\nRs s 0 1k\n\
             Vea ea 0 0.6\nA2 s 0 0 0 ea 0 q 0 @MASKED@ vt=-.1 fullduty\nRq q 0 1k\n\
             .tran 0 10u\n.end\n"
                .to_string(),
        ),
        (
            "fdcnt",
            "* PWMLATCH fullduty set by a COUNTER\nVc c 0 PULSE(0 1 0 1n 1n 50n 1u)\n\
             A1 c 0 0 0 0 0 s 0 counter cycles=2\nRs s 0 1k\n\
             Vea ea 0 0.6\nA2 s 0 0 0 ea 0 q 0 @MASKED@ vt=-.1 nobreak fullduty\nRq q 0 1k\n\
             .tran 0 10u\n.end\n"
                .to_string(),
        ),
    ] {
        let (code, err, _) = run(name, &text, "run");
        assert_eq!(code, 3, "{name}: {err}");
        assert!(err.contains("lt:adev:PWMLATCH:fullduty"), "{name}: {err}");
    }
}

/// Keys whose semantics are not measured are refused with their own key (spec 15.6).
#[test]
fn unmeasured_keys_decline() {
    for (flags, key) in [
        ("vhigh=2", "lt:adev:PWMLATCH:vhigh"),
        ("duty=.99", "lt:adev:PWMLATCH:duty"),
        ("vh=2m", "lt:adev:PWMLATCH:vh"),
        ("vh=-1m", "lt:adev:PWMLATCH:vh"),
        ("verr=1", "lt:adev:PWMLATCH:verr"),
        ("ref=.4", "lt:adev:PWMLATCH:ref"),
        ("ref=.763", "lt:adev:PWMLATCH:ref"),
        ("ic=2", "lt:adev:PWMLATCH:ic"),
        ("ic=-1", "lt:adev:PWMLATCH:ic"),
        ("cycles=2.5", "lt:adev:value:cycles"),
        ("frob=1", "lt:adev:param:frob"),
    ] {
        let (code, err, _) = run(
            "decl",
            &format!(
                "* PWMLATCH decline\nV1 a 0 1\nA1 a 0 0 0 0 0 q 0 @MASKED@ vt=-.1 {flags}\nRq q 0 1k\n\
                 .tran 0 1u\n.end\n"
            ),
            "run",
        );
        assert_eq!(code, 3, "{flags}: {err}");
        assert!(err.contains(key), "{flags}: expected {key} in {err}");
    }
}

/// `duty`: on a latch set directly from an EXTOSC n7 whose own
/// duty is not larger, the clock-set rule ends every on-phase at the clock's duty end, so `duty`
/// changes nothing (edges bit-identical to the deck without it). Every other `duty` latch (lower
/// than the clock's, `fullduty`, a source other than an EXTOSC n7, outside (0, 1]) declines
/// `lt:adev:PWMLATCH:duty` (exit 3).
#[test]
fn duty_on_extosc_clock_no_effect_else_declined() {
    let osc = |flags: &str| {
        format!(
            "* PWMLATCH duty, set by an EXTOSC\nC1 ct 0 150p\n\
             A1 ct 0 0 0 0 0 clk 0 extosc duty=.5 icharge=7u vtcap=.75 vhcap=.46 trise=10n\n\
             Rk clk 0 1k\nVea ea 0 0.6\n\
             A2 clk 0 0 0 ea 0 q 0 @MASKED@ vt=-.1 trise=2n {flags}\n\
             Rq q 0 1k\n.tran 0 200u\n.end\n"
        )
    };
    let base = q_edges("dty0", &osc(""));
    assert!(base.len() >= 6, "{base:?}");
    for (name, flags) in [
        ("dty5", "duty=.5"),
        ("dty99", "duty=.99"),
        ("dty1", "duty=1"),
    ] {
        assert_eq!(base, q_edges(name, &osc(flags)), "{flags}");
    }
    let pulse = "* PWMLATCH duty, pulse clock\nVclk clk 0 PULSE(0 1 0 1n 1n 500n 1u)\n\
                 A1 clk 0 0 0 0 0 q 0 @MASKED@ vt=-.1 duty=.99\nRq q 0 1k\n.tran 0 3u\n.end\n";
    for (name, deck) in [
        ("dtylow", osc("duty=.4")),
        ("dtyfd", osc("duty=.99 fullduty")),
        ("dtyhi", osc("duty=1.5")),
        ("dtypulse", pulse.to_string()),
    ] {
        let (code, err, _) = run(name, &deck, "run");
        assert_eq!(code, 3, "{name}: {err}");
        assert!(err.contains("lt:adev:PWMLATCH:duty"), "{name}: {err}");
    }
}

/// Spec 15.3: an absent Vt is 0 (the comparator's differential zero, not the level
/// midpoint): the deck without it gives, bit for bit, the waveforms of the deck with `vt=0`, in
/// run and check mode, and the comparator resets.
#[test]
fn default_vt_is_zero() {
    let deck = |vt: &str| {
        format!(
            "* PWMLATCH default vt\nVclk clk 0 PULSE(0 1 0 1n 1n 500n 1u)\n\
             Vcs cs 0 PULSE(0 1 0 400n 1n 1n 1u)\nVea ea 0 0.3\n\
             A1 clk cs 0 0 ea qb q 0 @MASKED@ minon=20n tripdt=1n trise=2n{vt}\n\
             Rq q 0 1k\nRqb qb 0 1k\n.tran 0 2.5u\n.end\n"
        )
    };
    let (c0, e0, p0) = run("dvt", &deck(""), "run");
    let (c1, e1, p1) = run("dvt0", &deck(" vt=0"), "run");
    assert_eq!((c0, c1), (0, 0), "{e0} / {e1}");
    let (p0, p1) = (p0.expect("raw"), p1.expect("raw"));
    assert_eq!(p0.names, p1.names);
    for n in &p0.names {
        let l = n.to_lowercase();
        match (p0.column(&l), p1.column(&l)) {
            (Some(Column::Real(a)), Some(Column::Real(b))) => {
                assert_eq!(a.len(), b.len(), "{n}");
                assert!(
                    a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits()),
                    "{n} differs from vt=0"
                );
            }
            _ => panic!("column {n}"),
        }
    }
    // check mode (both specs) inside q_edges; set at each clock, reset when the cs ramp
    // (1 V in 400 ns) minus ea = 0.3 V reaches Vt = 0, at 120 ns of each period (after the 20 ns
    // blanking, before the clock falls at 500 ns; the midpoint 0.5 would reset at 320 ns)
    let e = q_edges("dvtedges", &deck(""));
    assert!(e.len() >= 4, "{e:?}");
    assert!(
        e.iter()
            .filter(|&&(up, _)| !up)
            .all(|&(_, t)| (t % 1e-6) > 0.12e-6 && (t % 1e-6) < 0.13e-6),
        "{e:?}"
    );
}

/// `ic=0` is the operating-point rule of spec 15.5 (q = 0 at the OP; LTspice agrees on the
/// Chip K/chip L/chip M carriers): accepted without effect, so a deck with it gives the same
/// waveforms, bit for bit, as the same deck without it, in run and check mode.
#[test]
fn ic_zero_is_the_op_rule() {
    let deck = |ic: &str| {
        format!(
            "* PWMLATCH ic\nVclk clk 0 PULSE(0 1 0 1n 1n 500n 1u)\nVcs cs 0 PULSE(0 1 0 900n 1n 1n 1u)\n\
             Vea ea 0 0.6\nA1 clk cs 0 0 ea qb q 0 @MASKED@ vt=-.1 minon=20n tripdt=1n trise=2n {ic}\n\
             Rq q 0 1k\nRqb qb 0 1k\n.tran 0 2.5u\n.end\n"
        )
    };
    let with = q_edges("ic0", &deck("ic=0"));
    assert_eq!(with.len(), 6, "{with:?}");
    let (c0, e0, p0) = run("ic0b", &deck("ic=0"), "run");
    let (c1, e1, p1) = run("icnone", &deck(""), "run");
    assert_eq!((c0, c1), (0, 0), "{e0} / {e1}");
    let (p0, p1) = (p0.expect("raw"), p1.expect("raw"));
    assert_eq!(p0.names, p1.names);
    for n in &p0.names {
        let l = n.to_lowercase();
        match (p0.column(&l), p1.column(&l)) {
            (Some(Column::Real(a)), Some(Column::Real(b))) => {
                assert_eq!(a.len(), b.len(), "{n}");
                assert!(
                    a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits()),
                    "{n} differs with ic=0"
                );
            }
            _ => panic!("column {n}"),
        }
    }
}

/// Small signal is declined for decks with the latch: its OP state is not
/// measured against LTspice. Other A-devices keep their static `.ac` stamp.
#[test]
fn small_signal_declines() {
    let deck =
        |a: &str| format!("* PWMLATCH .ac\nV1 a 0 1 AC 1\n{a}\nRq q 0 1k\n.ac dec 2 1 1k\n.end\n");
    let (code, err, _) = run(
        "ac",
        &deck("A1 a 0 0 0 0 0 q 0 @MASKED@ vt=-.1 nobreak"),
        "run",
    );
    assert_eq!(code, 3, "{err}");
    assert!(err.contains("core:ac:lt:adev"), "{err}");
    let (code, err, _) = run("acbuf", &deck("A1 a 0 0 0 0 0 q 0 BUF"), "run");
    assert_eq!(code, 0, "BUF keeps .ac: {err}");
    // `.noise` declines for every A-device (no noise sources written down)
    let nz = "* PWMLATCH .noise\nV1 a 0 1 AC 1\nA1 a 0 0 0 0 0 q 0 @MASKED@ vt=-.1 nobreak\nRq q 0 1k\n\
              .noise v(q) V1 dec 2 1 1k\n.end\n";
    let (code, err, _) = run("noise", nz, "run");
    assert_eq!(code, 3, "{err}");
    assert!(err.contains(":lt:adev"), "{err}");
}

/// TIMER-set latch: a latch set directly by a TIMER Q
/// (n7) ignores `nobreak` and `cycles`, so each falling S resets it and the on-phase ends with the
/// TIMER's maxon (LTspice on six TIMER-fed models; own generic decks here, the reset comparator
/// held off by V(cs) - V(ea) = -0.6 < Vt). The same latch set by a pulse source breaks at every
/// falling S with `nobreak` alone (no effect) and skips three breaks with `nobreak cycles=3`.
#[test]
fn timer_set_ignores_nobreak() {
    for extra in [" nobreak", " nobreak cycles=3", ""] {
        let deck = format!(
            "* PWMLATCH set by a TIMER Q\nVg g 0 PWL(0 0 1u 0 1.001u 1)\n\
             A1 g 0 0 0 0 0 s 0 timer maxon=5u minoff=3u vtgo=.5 vhgo=.1 trise=10n\nRs s 0 1k\n\
             Vcs cs 0 0\nVea ea 0 0.6\nA2 s cs 0 0 ea 0 q 0 @MASKED@ vt=-.1 trise=2n{extra}\n\
             Rq q 0 1k\n.options fs_adev_timer=1\n.tran 0 40u\n.end\n"
        );
        let e = q_edges("tset", &deck);
        // TIMER on-phases start at ~1 us + k * 8 us and last 5 us
        assert_eq!(e.len(), 10, "{extra}: {e:?}");
        for (k, pair) in e.chunks(2).enumerate() {
            assert!(pair[0].0 && !pair[1].0, "{extra} {k}: {pair:?}");
            let on = pair[1].1 - pair[0].1;
            assert!(near(on, 5e-6, 20e-9), "{extra} {k}: on {on:e}");
            let t0 = 1e-6 + k as f64 * 8e-6;
            assert!(near(pair[0].1, t0, 50e-9), "{extra} {k}: {pair:?}");
        }
    }
    // control: S from a pulse source with the same timing (rises at 1 + 8k us, falls 5.01 us
    // later): nobreak alone breaks at every falling S; nobreak cycles=3 skips the falls at 6, 14
    // and 22 us, applies the one at 30 us and is set again at 33 us
    let src = |extra: &str| {
        format!(
            "* PWMLATCH set by a source\nVs s 0 PULSE(0 1 1u 10n 10n 5u 8u)\n\
             Vcs cs 0 0\nVea ea 0 0.6\nA2 s cs 0 0 ea 0 q 0 @MASKED@ vt=-.1 trise=2n {extra}\n\
             Rq q 0 1k\n.tran 0 40u\n.end\n"
        )
    };
    let e = q_edges("tsetctl", &src("nobreak"));
    assert_eq!(e.len(), 10, "{e:?}");
    for (k, pair) in e.chunks(2).enumerate() {
        let on = pair[1].1 - pair[0].1;
        assert!(pair[0].0 && near(on, 5.01e-6, 20e-9), "{k}: on {on:e}");
    }
    let e = q_edges("tsetcyc", &src("nobreak cycles=3"));
    assert_eq!(e.len(), 3, "{e:?}");
    assert!(e[0].0 && !e[1].0 && e[2].0, "{e:?}");
    assert!(near(e[1].1, 30.015e-6, 20e-9), "{e:?}");
}

/// A latch with `nobreak cycles=N` set from an A-device outside the
/// measured clock classes (here an OR gate) keeps the generic count and logs the result-neutral
/// notice `lt:adev:PWMLATCH:clock-unmeasured` (on stderr too) once it skips a falling set input,
/// in run and check mode, exit 0. The same latch without `cycles`, and the measured set sources
/// (an independent source as in `break_nobreak_cycles`) stay silent.
#[test]
fn unmeasured_clock_source_notice() {
    const KEY: &str = "lt:adev:PWMLATCH:clock-unmeasured";
    let deck = |via_or: bool, flags: &str| {
        let (set, gate) = if via_or {
            ("s", "A0 clk 0 0 0 0 0 s 0 OR\nRs s 0 1k\n")
        } else {
            ("clk", "")
        };
        format!(
            "* PWMLATCH clock source\n\
             Vclk clk 0 PULSE(1 0 900n 1n 1n 98n 1u)\nVea ea 0 0.6\n{gate}\
             A1 {set} 0 0 0 ea 0 q 0 @MASKED@ vt=-.1 minon=20n trise=2n {flags}\n\
             Rq q 0 1k\n.tran 0 8.5u\n.end\n"
        )
    };
    for (name, via_or, flags, notice) in [
        ("cu_or_cyc", true, "nobreak cycles=3", true),
        ("cu_or", true, "", false),
        ("cu_src_cyc", false, "nobreak cycles=3", false),
    ] {
        for mode in ["run", "check"] {
            let (code, err, _) = run(name, &deck(via_or, flags), mode);
            assert_eq!(code, 0, "{name} {mode}: {err}");
            assert_eq!(err.contains(KEY), notice, "{name} {mode}: {err}");
        }
    }
    // result-neutral: the OR-fed latch follows the generic count (breaks at 3.9 and 7.9 us)
    let e = q_edges("cu_or_cyc", &deck(true, "nobreak cycles=3"));
    let falls: Vec<f64> = e.iter().filter(|x| !x.0).map(|x| x.1).collect();
    assert_eq!(falls.len(), 2, "{e:?}");
}

/// `ic=1` has no effect at an operating point (spec 15.5: PASS on
/// the 3 LT-ok carriers): the same waveforms, bit for bit, as without it; without an OP (uic)
/// it is unmeasured and the run declines with `lt:adev:PWMLATCH:ic`.
#[test]
fn ic_one_has_no_effect_at_the_op() {
    let deck = |ic: &str, uic: &str| {
        format!(
            "* PWMLATCH ic\nVclk clk 0 PULSE(0 1 0 1n 1n 500n 1u)\nVcs cs 0 PULSE(0 1 0 900n 1n 1n 1u)\n\
             Vea ea 0 0.6\nA1 clk cs 0 0 ea qb q 0 @MASKED@ vt=-.1 minon=20n tripdt=1n trise=2n {ic}\n\
             Rq q 0 1k\nRqb qb 0 1k\n.tran 0 2.5u{uic}\n.end\n"
        )
    };
    for mode in ["run", "check"] {
        let (c0, e0, p0) = run("ic1", &deck("ic=1", ""), mode);
        let (c1, e1, p1) = run("ic1none", &deck("", ""), mode);
        assert_eq!((c0, c1), (0, 0), "{mode}: {e0} / {e1}");
        let (p0, p1) = (p0.expect("raw"), p1.expect("raw"));
        assert_eq!(p0.names, p1.names);
        for n in &p0.names {
            let l = n.to_lowercase();
            match (p0.column(&l), p1.column(&l)) {
                (Some(Column::Real(a)), Some(Column::Real(b))) => {
                    assert_eq!(a.len(), b.len(), "{n}");
                    assert!(
                        a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits()),
                        "{mode}: {n} differs with ic=1"
                    );
                }
                _ => panic!("column {n}"),
            }
        }
    }
    let (code, err, _) = run("ic1uic", &deck("ic=1", " uic"), "run");
    assert_ne!(code, 0, "{err}");
    assert!(
        err.contains("lt:adev:PWMLATCH:ic"),
        "expected lt:adev:PWMLATCH:ic in {err}"
    );
}

/// A latch set from an EXTOSC inside a subcircuit (`set` = the clock node of the latch's n1;
/// `flags` = extra latch parameters).
fn eaclk_deck(set: &str, flags: &str) -> String {
    format!(
        "* PWMLATCH eaclk\n.subckt cell q\nC1 ct 0 150p\n\
         Aosc ct 0 0 0 0 clkb clk 0 extosc duty=.5 icharge=7u vtcap=.75 vhcap=.46 trise=10n\n\
         Rk clk 0 1k\nVo other 0 PULSE(0 1 0 1n 1n 20u 40u)\nVcs cs 0 PULSE(0 1 0 1n 1n 5u 10u)\n\
         A1 {set} cs 0 0 0 0 q 0 @MASKED@ vt=.5 trise=2n {flags}\nRq q 0 1k\n.ends\n\
         X1 q cell\n.tran 0 200u\n.end\n"
    )
}

/// Spec 15.3: `EAclk` naming the EXTOSC of the latch's own scope whose output is the
/// set input n1 has no effect (any letter case): the edges equal those without it, bit for bit,
/// in run and check mode. Any other target (a non-oscillator, an unknown name, the oscillator
/// while n1 comes from elsewhere) or value form declines `lt:adev:PWMLATCH:eaclk`, exit 3.
#[test]
fn eaclk_naming_the_set_oscillator() {
    let base = q_edges("eaclk0", &eaclk_deck("clk", ""));
    assert!(base.len() >= 4, "{base:?}");
    for flags in ["EAclk=Aosc", "eaclk=aOSC"] {
        assert_eq!(
            base,
            q_edges("eaclk1", &eaclk_deck("clk", flags)),
            "{flags}"
        );
    }
    for (set, flags) in [
        ("clk", "EAclk=Rk"),
        ("clk", "EAclk=A9"),
        ("clk", "EAclk=1"),
        ("other", "EAclk=Aosc"),
    ] {
        let (code, err, _) = run("eaclkd", &eaclk_deck(set, flags), "run");
        assert_eq!(code, 3, "{set} {flags}: {err}");
        assert!(
            err.contains("lt:adev:PWMLATCH:eaclk"),
            "{set} {flags}: {err}"
        );
    }
}
