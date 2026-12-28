//! A-device probes against LTspice 17.2.4 fixtures.
//!
//! Decks: `tests/decks/ltadev/` (our own probe decks); fixtures: `tests/fixtures/ltspice/ltadev/`
//! written by `tests/decks/ltadev/ltspice_fixtures.py` on the build host. Until fs-front and
//! fs-core land, the decks run through `support::minicore` (a small fixed-step engine driving the
//! real `LtADevice` group through the `PlanCx`/`Group` contract); the acceptance check is the one
//! of spec 10.1. When the workspace is packaged without `tests/` (nix build), the deck tests skip.

mod support;

use std::path::PathBuf;

use fs_dev::api::{Decisions, Group, Init, IterCx, Mode, Phase, RunCx, States, StepCx, Tier};
use fs_dev::ltadev::LtADevice;
use fs_dev::{DeviceKind, api::Diagnostic};
use fs_ir::Param;
use support::minicore::{self, Mock};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn read(rel: &str) -> Option<String> {
    fs_spec::read_test_input(root().join(rel))
}

fn deck_path(name: &str) -> String {
    for dir in [
        "tests/decks/ltadev",
        "tests/decks/ltadev/semantics",
        "tests/decks/ltadev/open",
        "tests/decks/ltadev/random",
    ] {
        let p = format!("{dir}/{name}.net");
        if root().join(&p).exists() {
            return p;
        }
    }
    panic!("no deck {name}")
}

enum Expect {
    /// Runs; every LTspice node passes the spec 10.1 check.
    Agree,
    /// Runs; these nodes are known to deviate (a known, accepted deviation).
    AgreeExcept(&'static [&'static str]),
    /// Declined with this feature key.
    Decline(&'static str),
    /// Runs; every node agrees with edge instants within this absolute tolerance (instead of
    /// the deck's tmax).
    AgreeTight(f64),
    /// Runs; every node agrees, levels compared at the OP and the end instead of min/max (decks
    /// with sub-step slewing stages whose trap ringing depends on each engine's step history),
    /// pulses < 2 ns dropped, edge instants within 3·max(1 ns, tmax) (random networks).
    AgreeSettled,
}

fn check_deck(name: &str, opts: &[&str], expect: Expect) {
    let Some(text) = read(&deck_path(name)) else {
        eprintln!("skip {name}: decks not present");
        return;
    };
    let Some(fx) = read(&format!("tests/fixtures/ltspice/ltadev/{name}.txt")) else {
        eprintln!("skip {name}: fixture not present");
        return;
    };
    let fx = minicore::fixture(&fx);
    let mut deck = minicore::parse(&text);
    for o in opts {
        deck.ir.options.other.push(Param {
            key: (*o).into(),
            value: fs_ir::Value::Num(1.0),
        });
    }
    let planned = minicore::plan(&deck);
    match expect {
        Expect::Decline(key) => {
            let e = planned
                .err()
                .unwrap_or_else(|| panic!("{name}: expected decline {key}"));
            assert_eq!(e.key, key, "{name}: {}", e.message);
            return;
        }
        _ => {
            if let Err(e) = &planned {
                panic!("{name}: declined {} ({})", e.key, e.message);
            }
        }
    }
    assert!(
        !fx.noraw,
        "{name}: LTspice failed on this deck: {:?}",
        fx.log
    );
    let mut sim = planned.unwrap();
    let run = sim
        .tran(deck.tstop, deck.tmax)
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
    let (checked, bad) = match expect {
        Expect::AgreeTight(tol) => {
            let mut fx = fx;
            fx.tmax = 0.0;
            minicore::compare(&run.wf, &fx, 0.02, tol)
        }
        // chains of up to 3 implicit stages, each quantized by both engines' steps; race
        // glitches (< 2 ns) dropped (spec 10)
        Expect::AgreeSettled => {
            let ttol = 3.0 * fs_spec::fmax(1e-9, fx.tmax);
            minicore::compare_with(&run.wf, &fx, 0.02, ttol, false, 2e-9)
        }
        _ => minicore::compare(&run.wf, &fx, 0.02, 1e-9),
    };
    let allowed: &[&str] = match expect {
        Expect::AgreeExcept(n) => n,
        _ => &[],
    };
    let unexpected: Vec<&String> = bad
        .iter()
        .filter(|m| !allowed.iter().any(|a| m.starts_with(&format!("{a}:"))))
        .collect();
    eprintln!(
        "{name}: {checked} nodes, {} deviate ({} allowed); {} points, {} rejected, {} iterations, {} breakpoints posted",
        bad.len(),
        bad.len() - unexpected.len(),
        run.points,
        run.rejected,
        run.iterations,
        run.breakpoints_posted
    );
    for m in &bad {
        eprintln!("  {m}");
    }
    assert!(checked > 0, "{name}: no node compared");
    assert!(
        unexpected.is_empty(),
        "{name}: {} nodes deviate",
        unexpected.len()
    );
}

macro_rules! deck {
    ($f:ident, $e:expr) => {
        #[test]
        fn $f() {
            check_deck(stringify!($f), &[], $e);
        }
    };
    ($f:ident, experimental, $e:expr) => {
        #[test]
        fn $f() {
            check_deck(stringify!($f), &["fs_adev_experimental"], $e);
        }
    };
}

/// The coarse-step event-placement decks t03/t04 (Td = 1.0371 us, 100 ns steps): with exact
/// breakpoints (D28, deviation X11) the edges land up to detection step + h/2 away from LTspice's
/// "first point >= t_e - h/2" (spec 5.3), beyond the one-step tolerance; LTspice placement agrees.
#[test]
fn t03_ltevents() {
    check_deck("t03", &["fs_ltevents"], Expect::Agree);
}
#[test]
fn t04_ltevents() {
    check_deck("t04", &["fs_ltevents"], Expect::Agree);
}

// probes p1-p4 of the predecessor (p5 needs subcircuits: runs once fs-front lands)
deck!(p1_buf, Expect::Agree);
deck!(p2_schmitt_gates, Expect::Agree);
deck!(p3_dflop_delay, Expect::Agree);
// the slewing pins' trapezoidal overshoot at the end of the slew depends on the shared steps
// (open item 9 class): since the step-stage BUF and SCHMITT bracket their crossing (spec 5.4
// "Implicit step stages") the steps after the common edge differ from
// LTspice's and the overshoot is 0.16 V instead of 0.015 V
deck!(
    p4_rout_pins,
    Expect::AgreeExcept(&["v(nb2)", "v(o2)", "v(nb3)", "v(o3)", "v(nb6)", "v(o6)"])
);
// DFLOP toggle with D on its own n6, Td = 0 and 5n (spec 4.3)
deck!(p6_toggle, Expect::Agree);
// semantics probes
deck!(t01, Expect::Agree);
deck!(t02, Expect::Agree);
deck!(t03, Expect::AgreeExcept(&["v(o)", "v(nb)"]));
deck!(t04, Expect::AgreeExcept(&["v(o)", "v(nb)"]));
deck!(t05, Expect::Agree);
// tripdt = 1 ns at 100 ns steps: the crossing is bracketed in both engines -> edges within 2 ns
deck!(t06, Expect::AgreeTight(2e-9));
deck!(t07, Expect::Agree);
deck!(t08, Expect::Agree);
deck!(t09, Expect::Agree);
deck!(t10, Expect::Agree);
deck!(t11, Expect::Agree);
deck!(t12, Expect::Agree);
deck!(t13, Expect::Agree);
deck!(t14, Expect::AgreeTight(10e-9));
deck!(t15, Expect::Agree);
deck!(l1, Expect::Agree);
deck!(l2, Expect::Decline("lt:adev:PHASEDET:pin6"));
deck!(l2s, experimental, Expect::Agree);
deck!(l3, experimental, Expect::Decline("lt:adev:PHASEDET:pin6"));
deck!(l3s, experimental, Expect::Agree);
// synthetic edge cases (spec 10.3)
deck!(s1, Expect::Agree);
deck!(s2, Expect::Agree);
deck!(s3, Expect::Agree);
deck!(s4, Expect::Agree);
// seeded random gate networks (random/gen_random.py): edge sequences equal, timing within tmax
deck!(r1, Expect::AgreeSettled);
deck!(r2, Expect::AgreeSettled);
deck!(r3, Expect::AgreeSettled);
deck!(r4, Expect::AgreeSettled);
deck!(r5, Expect::AgreeSettled);
deck!(r6, Expect::AgreeSettled);
deck!(r7, Expect::AgreeSettled);
deck!(r8, Expect::AgreeSettled);
deck!(o29, Expect::Agree);
deck!(o30, Expect::Agree);
// open items (spec 12): what LTspice rejects we refuse; what it accepts we either match or refuse
deck!(o01, Expect::Decline("lt:adev:combo:tau-trise"));
deck!(o02, Expect::Agree);
deck!(o03, Expect::Agree);
deck!(o04, Expect::Agree);
deck!(o05, Expect::Agree);
deck!(o06, Expect::Decline("lt:adev:combo:trise-tfall0"));
deck!(o07, Expect::Agree);
deck!(o08, Expect::Agree);
deck!(o09, Expect::Decline("lt:adev:param:foo"));
deck!(o10, Expect::Agree);
deck!(o11, Expect::Decline("lt:adev:value:td"));
deck!(o12, Expect::Agree);
deck!(o13, Expect::Agree);
deck!(o14, Expect::Agree);
deck!(o15, Expect::Agree);
deck!(o16, Expect::Decline("lt:adev:value:rout"));
deck!(o17, Expect::Agree);
deck!(o18, Expect::Decline("lt:adev:combo:tau-cout"));
deck!(o20, Expect::Agree);
deck!(o21, Expect::Agree);
// o22 cycles=2.5 runs as N = 3 (spec 4.5, halves away from zero)
deck!(o22, Expect::Agree);
deck!(o23, Expect::Decline("lt:adev:COUNTER:cycles"));
deck!(o24, Expect::Agree);
deck!(o25, Expect::Agree);
deck!(o26, Expect::Decline("lt:adev:INV"));
deck!(o27, experimental, Expect::Agree);

/// Spec 6.1/6.2 static formulas: all 126 numeric g1 rows plus the 12 Rhigh/Tau/Cout/Rout=0 rows,
/// solved as an OP through the group, against LTspice's double-precision values.
#[test]
fn g1_static_rows() {
    let (Some(text), Some(fx)) = (
        read("tests/decks/ltadev/semantics/g1.net"),
        read("tests/fixtures/ltspice/ltadev/g1.txt"),
    ) else {
        eprintln!("skip g1: decks not present");
        return;
    };
    let fx = minicore::fixture(&fx);
    let deck = minicore::parse(&text);
    let mut sim = minicore::plan(&deck).expect("g1 plans");
    let x = sim.op().expect("g1 OP");
    let mut worst = (0.0f64, 0usize);
    let mut n = 0;
    for k in 1..=138usize {
        let name = format!("v(o{k})");
        let lt = fx
            .nodes
            .iter()
            .find(|(nm, _)| *nm == name)
            .map(|(_, v)| v[3])
            .unwrap();
        let ours = x[sim.unknown(&format!("o{k}"))];
        let err = (ours - lt).abs() / fs_spec::fmax(lt.abs(), 1e-9);
        if err > worst.0 {
            worst = (err, k);
        }
        n += 1;
        assert!(
            err < 1e-12,
            "A{k}: LTspice {lt:.17} ours {ours:.17} (rel {err:.2e})"
        );
    }
    eprintln!(
        "g1: {n} rows, worst relative error {:.2e} (A{})",
        worst.0, worst.1
    );
}

// ---------------------------------------------------------------- hand-driven group tests

/// One A-device on unknowns: 1 = input, 2 = output, plus the group.
fn single(line: &str, extra: &[(&str, f64)]) -> (fs_ir::Circuit, Mock<'static>) {
    let mut deck = minicore::parse(&format!(
        "* t\nV1 in 0 0\n{line}\nR1 o 0 1k\n.tran 0 1u 0 1n\n.end\n"
    ));
    for (k, v) in extra {
        deck.ir.options.other.push(Param {
            key: (*k).into(),
            value: fs_ir::Value::Num(*v),
        });
    }
    let ir: &'static fs_ir::Circuit = Box::leak(Box::new(deck.ir.clone()));
    (deck.ir, Mock::new(ir))
}

/// `nobreak` without `cycles` has no effect (width 0 at resolve, any source);
/// `nobreak cycles=N` is dropped only for a latch whose n1 is a TIMER's n7; a latch set from a
/// source keeps it.
#[test]
fn timer_set_latch_drops_nobreak() {
    let deck = minicore::parse(
        "* t\nVg g 0 1\nVs s2 0 0\n\
         A1 g 0 0 0 0 tb s 0 timer maxon=5u minoff=3u vtgo=.5 vhgo=.1\n\
         A2 s 0 0 0 0 0 q1 0 pwmlatch vt=.5 nobreak=1\n\
         A3 s 0 0 0 0 0 q2 0 pwmlatch vt=.5 nobreak=1 cycles=3\n\
         A4 s2 0 0 0 0 0 q3 0 pwmlatch vt=.5 nobreak=1 cycles=3\n\
         A5 tb 0 0 0 0 0 q4 0 pwmlatch vt=.5 nobreak=1\n\
         R1 s 0 1k\nR2 tb 0 1k\n.options fs_adev_timer=1\n.tran 0 1u\n.end\n",
    );
    let ir = &deck.ir;
    let sw = fs_dev::ltadev::Switches::from_options(&ir.options);
    let mut cfgs: Vec<_> = (0..ir.instances.len() as u32)
        .filter(|&i| LtADevice.handles(ir, i))
        .map(|i| {
            fs_dev::ltadev::config::resolve(i, &ir.instances[i as usize], sw, &ir.exprs).unwrap()
        })
        .collect();
    let before: Vec<_> = cfgs
        .iter()
        .map(|c| (c.logic.width, c.logic.cycles))
        .collect();
    assert_eq!(before, [(0, 0), (0, 0), (1, 3), (1, 3), (0, 0)]);
    assert_eq!(fs_dev::ltadev::config::clock_set_breaks(&mut cfgs), Ok(1));
    let after: Vec<_> = cfgs
        .iter()
        .map(|c| (c.logic.width, c.logic.cycles))
        .collect();
    assert_eq!(after, [(0, 0), (0, 0), (0, 0), (1, 3), (0, 0)]);
}

/// `nobreak` without `cycles` has no effect for any source (EXTOSC n7/n6,
/// COUNTER, plain source); an EXTOSC's n7 drops `nobreak cycles=N` like a TIMER's; a COUNTER's n7
/// drops it for `cycles=1`, and with `cycles = N >= 2` it breaks at the N-th falling S (`cycles`
/// N - 1; chip AA dropout probe); a latch's own source keeps `nobreak cycles`.
#[test]
fn clock_set_latch_drops_nobreak() {
    let deck = minicore::parse(
        "* t\nVs s2 0 0\nR0 ct 0 1k\n\
         A1 ct 0 0 0 0 clkb clk 0 extosc duty=.5 icharge=7u vtcap=.75 vhcap=.46\n\
         A2 clk 0 0 0 0 cb c 0 counter cycles=2\n\
         A3 clk 0 0 0 0 0 q1 0 pwmlatch vt=.5 nobreak=1\n\
         A4 clkb 0 0 0 0 0 q2 0 pwmlatch vt=.5 nobreak=1\n\
         A5 c 0 0 0 0 0 q3 0 pwmlatch vt=.5 nobreak=1\n\
         A6 c 0 0 0 0 0 q4 0 pwmlatch vt=.5 nobreak=1 cycles=3\n\
         A7 s2 0 0 0 0 0 q5 0 pwmlatch vt=.5 nobreak=1\n\
         A8 c 0 0 0 0 0 q6 0 pwmlatch vt=.5 nobreak=1 cycles=1\n\
         A9 s2 0 0 0 0 0 q7 0 pwmlatch vt=.5 nobreak=1 cycles=3\n\
         A10 clk 0 0 0 0 0 q8 0 pwmlatch vt=.5 nobreak=1 cycles=3\n\
         R1 clk 0 1k\nR2 c 0 1k\n.tran 0 1u\n.end\n",
    );
    let ir = &deck.ir;
    let sw = fs_dev::ltadev::Switches::from_options(&ir.options);
    let mut cfgs: Vec<_> = (0..ir.instances.len() as u32)
        .filter(|&i| LtADevice.handles(ir, i))
        .map(|i| {
            fs_dev::ltadev::config::resolve(i, &ir.instances[i as usize], sw, &ir.exprs).unwrap()
        })
        .collect();
    let latches = |cfgs: &[fs_dev::ltadev::config::Cfg]| -> Vec<(u32, u32)> {
        cfgs.iter()
            .skip(2)
            .map(|c| (c.logic.width, c.logic.cycles))
            .collect()
    };
    assert_eq!(
        latches(&cfgs),
        [
            (0, 0),
            (0, 0),
            (0, 0),
            (1, 3),
            (0, 0),
            (1, 1),
            (1, 3),
            (1, 3)
        ]
    );
    assert_eq!(fs_dev::ltadev::config::clock_set_breaks(&mut cfgs), Ok(3));
    assert_eq!(
        latches(&cfgs),
        [
            (0, 0),
            (0, 0),
            (0, 0),
            (1, 2),
            (0, 0),
            (0, 0),
            (1, 3),
            (0, 0)
        ]
    );
}

/// `fullduty` overrides the clock-set rule for an EXTOSC-fed latch (it keeps
/// `width` = PWM_FULLDUTY); with `cycles`, or set from a TIMER's or COUNTER's n7, it is refused
/// with `lt:adev:PWMLATCH:fullduty` (unmeasured).
#[test]
fn fullduty_overrides_clock_set_rule() {
    use fs_dev::ltadev::logic::PWM_FULLDUTY;
    let head = "* t\nVs s2 0 0\nR0 ct 0 1k\nVg g 0 1\n\
         A1 ct 0 0 0 0 clkb clk 0 extosc duty=.5 icharge=7u vtcap=.75 vhcap=.46\n\
         A2 clk 0 0 0 0 cb c 0 counter cycles=2\n\
         A3 g 0 0 0 0 tb t 0 timer maxon=5u minoff=3u vtgo=.5 vhgo=.1\n\
         R1 clk 0 1k\nR2 c 0 1k\nR3 t 0 1k\n";
    let cfgs_of = |latch: &str| {
        let deck = minicore::parse(&format!("{head}{latch}\n.tran 0 1u\n.end\n"));
        let ir = &deck.ir;
        let sw = fs_dev::ltadev::Switches::from_options(&ir.options);
        (0..ir.instances.len() as u32)
            .filter(|&i| LtADevice.handles(ir, i))
            .map(|i| fs_dev::ltadev::config::resolve(i, &ir.instances[i as usize], sw, &ir.exprs))
            .collect::<Result<Vec<_>, _>>()
    };
    // EXTOSC-fed and source-fed, with and without nobreak: kept, never broken
    for latch in [
        "A4 clk 0 0 0 0 0 q 0 pwmlatch vt=.5 fullduty=1",
        "A4 clk 0 0 0 0 0 q 0 pwmlatch vt=.5 nobreak=1 fullduty=1",
        "A4 s2 0 0 0 0 0 q 0 pwmlatch vt=.5 fullduty=1",
    ] {
        let mut cfgs = cfgs_of(latch).unwrap();
        assert_eq!(cfgs[3].logic.width, PWM_FULLDUTY, "{latch}");
        assert_eq!(
            fs_dev::ltadev::config::clock_set_breaks(&mut cfgs),
            Ok(0),
            "{latch}"
        );
        assert_eq!(cfgs[3].logic.width, PWM_FULLDUTY, "{latch}");
    }
    // with cycles: refused at resolve
    let e =
        cfgs_of("A4 s2 0 0 0 0 0 q 0 pwmlatch vt=.5 nobreak=1 cycles=3 fullduty=1").unwrap_err();
    assert_eq!(e.key, "lt:adev:PWMLATCH:fullduty");
    // TIMER- or COUNTER-fed: refused at plan time
    for latch in [
        "A4 t 0 0 0 0 0 q 0 pwmlatch vt=.5 fullduty=1",
        "A4 c 0 0 0 0 0 q 0 pwmlatch vt=.5 nobreak=1 fullduty=1",
    ] {
        let mut cfgs = cfgs_of(latch).unwrap();
        let e = fs_dev::ltadev::config::clock_set_breaks(&mut cfgs).unwrap_err();
        assert_eq!(e.key, "lt:adev:PWMLATCH:fullduty", "{latch}");
    }
}

/// (ADP2302): an AND gate's Q with a clock operand passes the clock on
/// (latches with `nobreak cycles=1`: `nobreak` alone has no effect for any source); a COUNTER
/// through an AND into a latch with `cycles = N` >= 2 breaks at the N-th falling S like a direct
/// COUNTER (`cycles` N - 1; chip AB dropout probe); the AND's inverted output and an OR
/// keep `nobreak cycles`.
#[test]
fn and_of_clock_set_latch_drops_nobreak() {
    let deck = minicore::parse(
        "* t\nVe en 0 1\nR0 ct 0 1k\n\
         A1 ct 0 0 0 0 clkb clk 0 extosc duty=.5 icharge=7u vtcap=.75 vhcap=.46\n\
         A2 clk 0 0 0 0 cb c 0 counter cycles=2\n\
         A3 0 clk 0 en 0 sn s 0 and\n\
         A4 clk en 0 0 0 0 so 0 or\n\
         A5 c en 0 0 0 0 sc 0 and\n\
         A6 s 0 0 0 0 0 q1 0 pwmlatch vt=.5 nobreak=1 cycles=1\n\
         A7 sn 0 0 0 0 0 q2 0 pwmlatch vt=.5 nobreak=1 cycles=1\n\
         A8 so 0 0 0 0 0 q3 0 pwmlatch vt=.5 nobreak=1 cycles=1\n\
         A9 sc 0 0 0 0 0 q4 0 pwmlatch vt=.5 nobreak=1 cycles=1\n\
         A10 sc 0 0 0 0 0 q5 0 pwmlatch vt=.5 nobreak=1 cycles=3\n\
         R1 clk 0 1k\nR2 c 0 1k\nR3 s 0 1k\nR4 so 0 1k\nR5 sc 0 1k\n.tran 0 1u\n.end\n",
    );
    let ir = &deck.ir;
    let sw = fs_dev::ltadev::Switches::from_options(&ir.options);
    let mut cfgs: Vec<_> = (0..ir.instances.len() as u32)
        .filter(|&i| LtADevice.handles(ir, i))
        .map(|i| {
            fs_dev::ltadev::config::resolve(i, &ir.instances[i as usize], sw, &ir.exprs).unwrap()
        })
        .collect();
    let latches = |cfgs: &[fs_dev::ltadev::config::Cfg]| -> Vec<(u32, u32)> {
        cfgs.iter()
            .skip(5)
            .map(|c| (c.logic.width, c.logic.cycles))
            .collect()
    };
    assert_eq!(latches(&cfgs), [(1, 1), (1, 1), (1, 1), (1, 1), (1, 3)]);
    assert_eq!(fs_dev::ltadev::config::clock_set_breaks(&mut cfgs), Ok(3));
    assert_eq!(latches(&cfgs), [(0, 0), (1, 1), (1, 1), (0, 0), (1, 2)]);
    // spec 15.10 item 4: the inverted AND output and the OR are unmeasured sources
    let unm: Vec<bool> = cfgs.iter().skip(5).map(|c| c.clk_unm).collect();
    assert_eq!(unm, [false, true, true, false, false]);
}

/// (chip AC topology): an AND gate fed by the COUNTER's inverted output
/// n6 gates a latch like one fed by n7: `cycles = N` breaks at the N-th falling S (LTspice 12449:
/// both channels, one from n7 and one from n6, break every 10.00 clocks at `cycles = 10`), and
/// `cycles = 1` breaks every clock. A latch set from n6 directly keeps `nobreak cycles`.
#[test]
fn and_of_counter_n6_set_latch_breaks_like_n7() {
    let deck = minicore::parse(
        "* t\nVe en 0 1\nR0 ct 0 1k\n\
         A1 ct 0 0 0 0 clkb clk 0 extosc duty=.5 icharge=7u vtcap=.75 vhcap=.46\n\
         A2 clk 0 0 0 0 cb c 0 counter cycles=12\n\
         A3 c en 0 0 0 0 sa 0 and\n\
         A4 cb en 0 0 0 0 sb 0 and\n\
         A5 sa 0 0 0 0 0 q1 0 pwmlatch vt=.5 nobreak=1 cycles=10\n\
         A6 sb 0 0 0 0 0 q2 0 pwmlatch vt=.5 nobreak=1 cycles=10\n\
         A7 sb 0 0 0 0 0 q3 0 pwmlatch vt=.5 nobreak=1 cycles=1\n\
         A8 cb 0 0 0 0 0 q4 0 pwmlatch vt=.5 nobreak=1 cycles=10\n\
         R1 clk 0 1k\nR2 c 0 1k\nR3 cb 0 1k\nR4 sa 0 1k\nR5 sb 0 1k\n.tran 0 1u\n.end\n",
    );
    let ir = &deck.ir;
    let sw = fs_dev::ltadev::Switches::from_options(&ir.options);
    let mut cfgs: Vec<_> = (0..ir.instances.len() as u32)
        .filter(|&i| LtADevice.handles(ir, i))
        .map(|i| {
            fs_dev::ltadev::config::resolve(i, &ir.instances[i as usize], sw, &ir.exprs).unwrap()
        })
        .collect();
    let latches = |cfgs: &[fs_dev::ltadev::config::Cfg]| -> Vec<(u32, u32)> {
        cfgs.iter()
            .skip(4)
            .map(|c| (c.logic.width, c.logic.cycles))
            .collect()
    };
    assert_eq!(latches(&cfgs), [(1, 10), (1, 10), (1, 1), (1, 10)]);
    assert_eq!(fs_dev::ltadev::config::clock_set_breaks(&mut cfgs), Ok(3));
    assert_eq!(latches(&cfgs), [(1, 9), (1, 9), (0, 0), (1, 10)]);
    // spec 15.10 item 4: the latch set from n6 directly is an unmeasured source
    let unm: Vec<bool> = cfgs.iter().skip(4).map(|c| c.clk_unm).collect();
    assert_eq!(unm, [false, false, false, true]);
}

/// EXTOSC and TIMER are on by default; `=0` turns each off, the last option wins.
#[test]
fn extosc_timer_switches_default_on() {
    let sw = |opts: &str| {
        let deck = minicore::parse(&format!("* s\nR1 a 0 1k\n{opts}.tran 0 1u\n.end\n"));
        let s = fs_dev::ltadev::Switches::from_options(&deck.ir.options);
        (s.extosc, s.timer)
    };
    assert_eq!(sw(""), (true, true));
    assert_eq!(sw(".options fs_adev_extosc=0\n"), (false, true));
    assert_eq!(sw(".options fs_adev_timer=0\n"), (true, false));
    assert_eq!(
        sw(".options fs_adev_timer=0\n.options fs_adev_timer=1\n"),
        (true, true)
    );
    assert_eq!(
        sw(".options fs_adev_extosc=1 fs_adev_timer=1\n"),
        (true, true)
    );
}

fn plan_single(mock: &mut Mock) -> Box<dyn Group> {
    let insts: Vec<u32> = (0..mock.ir.instances.len() as u32)
        .filter(|&i| LtADevice.handles(mock.ir, i))
        .collect();
    LtADevice.plan(&insts, mock).unwrap().unwrap()
}

fn step_cx(t: f64, h: f64) -> StepCx {
    StepCx {
        run: RunCx {
            temp: 27.0,
            tnom: 27.0,
            gmin: 1e-12,
            reltol: 1e-3,
            abstol: 1e-12,
            vntol: 1e-6,
            tstep: 0.0,
            tstop: 1e-6,
            uic: false,
            trtol: 2.0,
            op_ic: false,
            conv_volt: false,
            bypass: 0.0,
            bypass_bsim3: 0.0,
            bypass_bjt: 0.0,
            bypass_diode: 0.0,
            bypass_mos1: 0.0,
            bypass_iter1: false,
            fastexp: true,
            latent_bsim3: 0.0,
            wave_lte: false,
            s1_lanes: 0,
        },
        t,
        h,
        order: 1,
        method: fs_ir::Method::Trap,
        ag: [0.0; 7],
        delta_old: [h; 7],
        minbreak: 0.0,
        src_fact: 1.0,
        src_lt: false,
    }
}

struct Harness {
    g: Box<dyn Group>,
    hist: [Vec<f64>; 3],
    s0: Vec<f64>,
    out: Vec<f64>,
    bits: Vec<bool>,
    cross: Vec<f64>,
    n: usize,
    /// max_step after the last committed point.
    lim: f64,
}

impl Harness {
    fn new(line: &str, extra: &[(&str, f64)]) -> Harness {
        let (_ir, mut mock) = single(line, extra);
        let g = plan_single(&mut mock);
        let ns = mock.nstates as usize;
        Harness {
            g,
            hist: [vec![0.0; ns], vec![0.0; ns], vec![0.0; ns]],
            s0: vec![0.0; ns],
            out: vec![0.0; mock.cells[2].len()],
            bits: vec![false; mock.ndec as usize],
            cross: vec![0.0; mock.ndec as usize],
            n: mock.n,
            lim: f64::INFINITY,
        }
    }
    fn x(&self, vin: f64) -> Vec<f64> {
        let mut x = vec![0.0; self.n];
        x[1] = vin;
        x
    }
    fn iter(&mut self, phase: Phase, sc: &StepCx, it: u32, vin: f64) -> Result<u32, String> {
        let x = self.x(vin);
        let icx = IterCx {
            step: sc,
            mode: Mode {
                phase,
                init: Init::Float,
            },
            iter: it,
            lin_check: false,
        };
        let mut st = States {
            s0: &mut self.s0,
            hist: [&self.hist[0], &self.hist[1], &self.hist[2]],
        };
        let mut dec = Decisions {
            bits: &mut self.bits,
            cross: &mut self.cross,
        };
        self.g
            .eval_iter(Tier::Ref, &icx, &x, &mut st, &mut self.out, &mut dec)
            .map(|s| s.noncon)
            .map_err(|e| e.what.to_string())
    }
    /// accept + commit + rotate; returns posted breakpoints.
    fn accept(&mut self, sc: &StepCx, vin: f64, commit: bool) -> Vec<f64> {
        let x = self.x(vin);
        let mut st = States {
            s0: &mut self.s0,
            hist: [&self.hist[0], &self.hist[1], &self.hist[2]],
        };
        self.g.accept(sc, &x, &mut st);
        let mut bk = Vec::new();
        if commit {
            self.g.commit(sc);
            self.g.breakpoints(sc, &mut |b| bk.push(b));
            let st = States {
                s0: &mut self.s0,
                hist: [&self.hist[0], &self.hist[1], &self.hist[2]],
            };
            self.lim = self.g.max_step(sc, &x, &st);
            self.hist.rotate_right(1);
            self.hist[0].copy_from_slice(&self.s0);
        }
        bk
    }
    /// Output decision bit (the last declared decision is the output).
    fn q(&self) -> bool {
        self.bits[self.bits.len() - 1]
    }
    fn op(&mut self, vin: f64) {
        let sc = step_cx(0.0, 0.0);
        self.iter(Phase::TranOp, &sc, 1, vin).unwrap();
        self.iter(Phase::TranOp, &sc, 2, vin).unwrap();
        self.accept(&sc, vin, true);
        for k in 1..3 {
            self.hist[k] = self.hist[0].clone();
        }
    }
    fn diags(&self) -> Vec<Diagnostic> {
        let mut v = Vec::new();
        self.g.diagnostics(&mut |d| v.push(d.clone()));
        v
    }
}

/// Spec 5.1: Td = 0 flips inside Newton at the detecting point; a flip reports NONCON once.
#[test]
fn implicit_flip_in_newton() {
    let mut h = Harness::new("A1 in 0 0 0 0 0 o 0 BUF Vhigh=5 Ref=0.5", &[]);
    h.op(0.0);
    assert!(!h.q());
    let sc = step_cx(1e-9, 1e-9);
    assert_eq!(h.iter(Phase::Tran, &sc, 1, 0.0), Ok(0));
    assert!(!h.q());
    assert_eq!(
        h.iter(Phase::Tran, &sc, 2, 1.0),
        Ok(1),
        "flip: not converged"
    );
    assert!(h.q(), "the output flips in this solve");
    assert_eq!(h.iter(Phase::Tran, &sc, 3, 1.0), Ok(0));
    // Norton RHS of the step stage: Vhigh / Rout
    assert!(h.out.contains(&5.0));
}

/// Spec 8 S5: an implicit SCHMITT fired by the iterate whose accepted solution lies just
/// below Vt+Vh (its own output reversed the input current within the Newton tolerance) commits
/// the fired state it was solved with: the next step keeps it inside the hysteresis band
/// (before: the unfired word of the solution was committed, the output bounced back).
#[test]
fn implicit_accept_commits_the_stamped_word() {
    let mut h = Harness::new("A1 in 0 0 0 0 0 o 0 SCHMITT Vt=0.5 Vh=0.1", &[]);
    h.op(0.0);
    assert!(!h.q());
    let sc = step_cx(1e-9, 1e-9);
    h.iter(Phase::Tran, &sc, 1, 0.61).unwrap();
    assert!(h.q(), "fires at the iterate above Vt+Vh");
    assert_eq!(h.iter(Phase::Tran, &sc, 2, 0.61), Ok(0));
    // the solution of that stamp: just below Vt+Vh
    h.accept(&sc, 0.59, true);
    assert!(
        h.diags()
            .iter()
            .any(|d| d.key == "lt:adev:stamp-commit" && d.count == 1),
        "{:?}",
        h.diags()
    );
    let sc2 = step_cx(2e-9, 1e-9);
    h.iter(Phase::Tran, &sc2, 1, 0.59).unwrap();
    assert!(
        h.q(),
        "the committed state is the fired one (inside the band)"
    );
    assert_eq!(h.iter(Phase::Tran, &sc2, 2, 0.59), Ok(0));
    h.accept(&sc2, 0.59, true);
    // equal words: no further firing of the rule
    assert!(
        h.diags()
            .iter()
            .any(|d| d.key == "lt:adev:stamp-commit" && d.count == 1)
    );
}

/// Spec 9: an A B A B cycle of an implicit instance's input word freezes it; a hold that stays
/// inconsistent with the iterate is released (NONCON throughout, so the attempt cannot converge on
/// it and the core shrinks the step); nothing is committed by iterations.
#[test]
fn branch_hold_on_newton_two_cycle() {
    let mut h = Harness::new("A1 in 0 0 0 0 0 o 0 BUF Vhigh=5 Ref=0.5", &[]);
    h.op(0.0);
    let committed = h.hist[0].clone();
    let sc = step_cx(1e-9, 1e-9);
    let mut r = Vec::new();
    let mut q = Vec::new();
    for (it, v) in [
        (1, 0.0),
        (2, 1.0),
        (3, 0.0),
        (4, 1.0),
        (5, 0.0),
        (6, 1.0),
        (7, 0.0),
    ] {
        r.push(h.iter(Phase::Tran, &sc, it, v));
        q.push(h.q());
    }
    assert_eq!(r[..3], [Ok(0), Ok(1), Ok(1)]);
    assert_eq!(
        (r[3].clone(), q[3]),
        (Ok(1), false),
        "hold engages at iteration 4 (low word)"
    );
    assert_eq!(
        (r[4].clone(), q[4]),
        (Ok(0), false),
        "consistent with the low input"
    );
    assert_eq!(
        (r[5].clone(), q[5]),
        (Ok(1), true),
        "inconsistent: released, NONCON"
    );
    assert_eq!(r[6], Ok(1), "the cycle continues: held again");
    assert_eq!(h.hist[0], committed, "iterations commit nothing");
    let d = h.diags();
    assert!(
        d.iter().any(|d| d.key == "lt:adev:hold" && d.count == 2),
        "{d:?}"
    );
    assert!(
        d.iter()
            .any(|d| d.key == "lt:adev:hold-release" && d.count == 1)
    );
    // settling without a cycle (A B B A ...) never holds
    let mut h = Harness::new("A1 in 0 0 0 0 0 o 0 BUF Vhigh=5 Ref=0.5", &[]);
    h.op(0.0);
    for (it, v) in [(1, 0.0), (2, 1.0), (3, 1.0), (4, 0.0), (5, 0.0), (6, 0.0)] {
        let _ = h.iter(Phase::Tran, &sc, it, v);
    }
    assert_eq!(h.iter(Phase::Tran, &sc, 7, 0.0), Ok(0));
    assert!(!h.diags().iter().any(|d| d.key == "lt:adev:hold"));
}

/// Spec 8: rejected attempts never commit; t_e is posted once, after commit, never in the past.
#[test]
fn rejected_steps_never_commit() {
    let mut h = Harness::new("A1 in 0 0 0 0 0 o 0 BUF Vhigh=5 Ref=0.5 Td=100n", &[]);
    h.op(0.0);
    // attempt at 10 ns sees the input high, converges, is accepted by Newton but rejected by LTE
    let sc = step_cx(10e-9, 10e-9);
    h.iter(Phase::Tran, &sc, 1, 1.0).unwrap();
    h.iter(Phase::Tran, &sc, 2, 1.0).unwrap();
    let bk = h.accept(&sc, 1.0, false);
    assert!(bk.is_empty());
    // the retry at 5 ns sees the input still low: nothing scheduled, nothing posted
    let sc = step_cx(5e-9, 5e-9);
    h.iter(Phase::Tran, &sc, 1, 0.0).unwrap();
    h.iter(Phase::Tran, &sc, 2, 0.0).unwrap();
    let bk = h.accept(&sc, 0.0, true);
    assert!(bk.is_empty(), "the rejected attempt's t_e leaked: {bk:?}");
    // a real detection at 8 ns posts t_e exactly once: Td after the input crossing (Ref 0.5)
    // interpolated between the accepted 0 V at 5 ns and 1 V at 8 ns, 6.5 ns (spec 5.3
    // before: 8 ns + Td)
    let sc = step_cx(8e-9, 3e-9);
    h.iter(Phase::Tran, &sc, 1, 1.0).unwrap();
    h.iter(Phase::Tran, &sc, 2, 1.0).unwrap();
    assert!(!h.q(), "Td > 0: the output does not move at detection");
    let bk = h.accept(&sc, 1.0, true);
    assert_eq!(bk, vec![(8e-9 - 3e-9) + 0.5 * 3e-9 + minicore::si("100n")]);
    let sc = step_cx(50e-9, 42e-9);
    h.iter(Phase::Tran, &sc, 1, 1.0).unwrap();
    assert!(h.accept(&sc, 1.0, true).is_empty(), "posted once");
    // left limit at t_e (the posted breakpoint): the solution at t_e keeps the old output...
    let sc = step_cx(bk[0], bk[0] - 50e-9);
    h.iter(Phase::Tran, &sc, 1, 1.0).unwrap();
    assert!(!h.q());
    h.accept(&sc, 1.0, true);
    // ...and the first point after it has the new one
    let sc = step_cx(bk[0] + 1e-12, 1e-12);
    h.iter(Phase::Tran, &sc, 1, 1.0).unwrap();
    assert!(h.q());
}

/// LtEvents placement: no breakpoints; the transition applies at the first point >= t_e - h/2.
#[test]
fn lt_events_mode() {
    let mut h = Harness::new(
        "A1 in 0 0 0 0 0 o 0 BUF Vhigh=5 Ref=0.5 Td=100n",
        &[("fs_ltevents", 1.0)],
    );
    h.op(0.0);
    let sc = step_cx(10e-9, 10e-9);
    h.iter(Phase::Tran, &sc, 1, 1.0).unwrap();
    assert!(h.accept(&sc, 1.0, true).is_empty());
    // t_e = 110 ns; a point at 90 ns with h = 50 ns: 90 >= 110 - 25 -> applies
    let sc = step_cx(90e-9, 50e-9);
    h.iter(Phase::Tran, &sc, 1, 1.0).unwrap();
    assert!(h.q());
    // ...but not with h = 30 ns: 90 < 110 - 15
    let sc = step_cx(90e-9, 30e-9);
    h.iter(Phase::Tran, &sc, 1, 1.0).unwrap();
    assert!(!h.q());
}

/// Spec 11: chattering (transitions on more than half of 64 accepted points) is counted.
#[test]
fn chatter_is_counted() {
    let mut h = Harness::new("A1 in 0 0 0 0 0 o 0 BUF Vhigh=5 Ref=0.5", &[]);
    h.op(0.0);
    for k in 1..=128 {
        let sc = step_cx(k as f64 * 1e-9, 1e-9);
        let v = if k % 2 == 1 { 1.0 } else { 0.0 };
        h.iter(Phase::Tran, &sc, 1, v).unwrap();
        h.accept(&sc, v, true);
    }
    let d = h.diags();
    let c = d
        .iter()
        .find(|d| d.key == "lt:adev:chatter")
        .expect("chatter");
    assert_eq!(c.count, 2);
}

/// Chatter of an output that is a switch's control node is
/// also a WARNING diagnostic; without the switch only the info one.
#[test]
fn chatter_driving_a_switch_warns() {
    for (sw, want) in [(true, true), (false, false)] {
        let line = if sw {
            "A1 in 0 0 0 0 0 o 0 BUF Vhigh=5 Ref=0.5\nS1 x 0 o 0 SW1\nRx x 0 1"
        } else {
            "A1 in 0 0 0 0 0 o 0 BUF Vhigh=5 Ref=0.5"
        };
        let mut h = Harness::new(line, &[]);
        h.op(0.0);
        for k in 1..=128 {
            let sc = step_cx(k as f64 * 1e-9, 1e-9);
            let v = if k % 2 == 1 { 1.0 } else { 0.0 };
            h.iter(Phase::Tran, &sc, 1, v).unwrap();
            h.accept(&sc, v, true);
        }
        let d = h.diags();
        assert!(d.iter().any(|d| d.key == "lt:adev:chatter"));
        let w = d.iter().find(|d| d.key == "lt:adev:chatter-drive");
        assert_eq!(w.is_some(), want, "switch {sw}");
        if let Some(w) = w {
            assert!(w.message.starts_with("WARNING: "));
        }
    }
}

/// G-A: a SCHMITT whose input stays below its trip band over
/// the transient is reported once; one that crosses it, or only an OP, is not.
#[test]
fn schmitt_idle_is_reported() {
    for (amp, tran, want) in [(0.2, true, true), (1.0, true, false), (0.2, false, false)] {
        let mut h = Harness::new("A1 in 0 0 0 0 0 o 0 SCHMITT Vt=0.5 Vh=0.1", &[]);
        h.op(0.0);
        for k in 1..=(if tran { 64 } else { 0 }) {
            let sc = step_cx(k as f64 * 1e-9, 1e-9);
            let v = amp * (k % 8) as f64 / 7.0;
            h.iter(Phase::Tran, &sc, 1, v).unwrap();
            h.accept(&sc, v, true);
        }
        let n = h
            .diags()
            .iter()
            .filter(|d| d.key == "lt:adev:schmitt-idle")
            .count();
        assert_eq!(n, usize::from(want), "amp {amp} tran {tran}");
    }
    // statistics only: a run counter, no log line
    assert_eq!(
        fs_dev::api::stat_counter("lt:adev:schmitt-idle"),
        Some("adev_schmitt_idle")
    );
    assert_eq!(fs_dev::api::stat_counter("lt:adev:chatter-drive"), None);
}

/// G-B: an A-device whose input word changes over the
/// transient while its output never fires is reported once (an AND whose second input `en`
/// stays low); one whose output follows (BUF), one with only an OP, and a SCHMITT (G-A's) are
/// not.
#[test]
fn logic_idle_is_reported() {
    for (line, tran, want) in [
        ("A1 in en 0 0 0 0 o 0 AND", true, true),
        ("A1 in 0 0 0 0 0 o 0 BUF", true, false),
        ("A1 in en 0 0 0 0 o 0 AND", false, false),
        ("A1 in 0 0 0 0 0 o 0 SCHMITT Vt=0.5 Vh=0.1", true, false),
    ] {
        let mut h = Harness::new(line, &[]);
        h.op(0.0);
        for k in 1..=(if tran { 64 } else { 0 }) {
            let sc = step_cx(k as f64 * 1e-9, 1e-9);
            let v = if (k / 4) % 2 == 1 { 1.0 } else { 0.0 };
            h.iter(Phase::Tran, &sc, 1, v).unwrap();
            h.accept(&sc, v, true);
        }
        let n = h
            .diags()
            .iter()
            .filter(|d| d.key == "lt:adev:logic-idle")
            .count();
        assert_eq!(n, usize::from(want), "{line} tran {tran}");
    }
    assert_eq!(
        fs_dev::api::stat_counter("lt:adev:logic-idle"),
        Some("adev_logic_idle")
    );
}

/// Planning declares the measured structure: Cs (1e-7, no LTE) per driven slewing pin, a lag
/// unknown per Tau pin, an input crossing per read input and one output decision per instance
/// (crossing-only for every stage: no G4 order-1 restart at its flip, spec 6.2.1; step stages
/// too since).
#[test]
fn plan_structure() {
    let (_ir, mut m) = single(
        "A1 in 0 0 0 0 nb o 0 BUF Vhigh=5 Ref=0.5 Trise=10n Rout=10",
        &[],
    );
    let _g = plan_single(&mut m);
    assert_eq!(m.caps.len(), 2);
    assert!(m.caps.iter().all(|c| c.2 == 1e-7 && !c.3));
    assert_eq!((m.crossings.len(), m.out_decisions.len()), (2, 0));
    // Tau is a pin capacitor Tau·(1/Rhigh + 1/Rlow)/2 (spec 6.3)
    let (_ir, mut m) = single(
        "A1 in 0 0 0 0 nb o 0 BUF Vhigh=5 Ref=0.5 Tau=100n Rhigh=10 Rlow=100",
        &[],
    );
    let _g = plan_single(&mut m);
    assert!(m.internal.is_empty());
    assert_eq!(m.caps.len(), 2);
    assert!(m.caps.iter().all(|c| (c.2 - 5.5e-9).abs() < 1e-22 && c.3));
    let (_ir, mut m) = single("A1 in 0 0 0 0 nb o 0 SCHMITT Vhigh=5 Vt=0.5 Vh=0.1", &[]);
    let _g = plan_single(&mut m);
    // two trip points plus the (crossing-only) output decision
    assert_eq!(
        (m.crossings.len(), m.out_decisions.len()),
        (3, 0),
        "two trip points"
    );
    let (_ir, mut m) = single("A1 in 0 0 0 0 0 0 0 BUF", &[]);
    let _g = plan_single(&mut m);
    assert_eq!(m.cells[2].len(), 1, "no driven output: no ITER cells");
}

/// Refusal keys (spec 11 "Refuse").
#[test]
fn refusals() {
    let cases = [
        ("BUF Td=-1n", "lt:adev:value:td"),
        ("BUF Rout=-1", "lt:adev:value:rout"),
        ("BUF Trise=10n Tau=1n", "lt:adev:combo:tau-trise"),
        ("BUF Cout=1n Tau=1n", "lt:adev:combo:tau-cout"),
        ("BUF Trise=10n Tfall=0", "lt:adev:combo:trise-tfall0"),
        ("BUF Trise=10n Vhigh=0 Vlow=1", "lt:adev:value:vhigh"),
        ("BUF tripdt=-1n", "lt:adev:value:tripdt"),
        ("COUNTER cycles=2 ic=1", "lt:adev:COUNTER:ic"),
        ("COUNTER cycles=2 isrc=1", "lt:adev:param:isrc"),
        ("BUF bogus=1", "lt:adev:param:bogus"),
        ("INV", "lt:adev:INV"),
        ("SAMPLEHOLD", "lt:adev:SAMPLEHOLD"),
        ("OTA", "lt:adev:OTA"),
        ("FROB", "lt:adev:FROB"),
        ("PHASEDET", "lt:adev:PHASEDET:pin6"),
        ("PHASEDET Td=1n", "lt:adev:PHASEDET:td"),
        ("COUNTER", "lt:adev:COUNTER:cycles"),
        ("COUNTER cycles=0", "lt:adev:value:cycles"),
        ("COUNTER cycles=0.4", "lt:adev:value:cycles"),
        ("COUNTER cycles=1.5e9", "lt:adev:value:cycles"),
        // n6 is connected in this deck (spec 4.5)
        ("COUNTER cycles=1 div1clk=1", "lt:adev:param:div1clk"),
        ("COUNTER cycles=1 pseudo=4", "lt:adev:param:pseudo"),
    ];
    for (tail, key) in cases {
        let (_ir, mut m) = single(&format!("A1 in 0 0 0 0 nb o 0 {tail}"), &[]);
        let e = LtADevice
            .plan(&[1], &mut m)
            .err()
            .unwrap_or_else(|| panic!("{tail}: accepted"));
        assert_eq!(e.key, key, "{tail}");
    }
    // pins: SRFLOP/PHASEDET extra pins are open items (COUNTER n2..n5 are supported since)
    for (line, key) in [
        ("A1 in 0 in 0 0 nb o 0 SRFLOP", "lt:adev:SRFLOP:pin3"),
        ("A1 in 0 0 0 0 nb o 0 PHASEDET", "lt:adev:PHASEDET:pin6"),
        (
            "A1 in in 0 0 0 0 o 0 PHASEDET Trise=1n",
            "lt:adev:PHASEDET:trise",
        ),
    ] {
        let (_ir, mut m) = single(line, &[("fs_adev_experimental", 1.0)]);
        let e = LtADevice.plan(&[1], &mut m).err().expect(line);
        assert_eq!(e.key, key, "{line}");
    }
}

/// Spec 5.4: tripdt bounds the next step by max(d/2, tripdt), d = linear time to the threshold.
#[test]
fn tripdt_step_bound() {
    let mut h = Harness::new("A1 in 0 0 0 0 0 o 0 BUF Vhigh=5 Ref=0.5 tripdt=1n", &[]);
    h.op(0.0);
    let mut t = 0.0;
    let mut accept = |h: &mut Harness, dt: f64, v: f64| {
        t += dt;
        let sc = step_cx(t, dt);
        h.iter(Phase::Tran, &sc, 1, v).unwrap();
        h.accept(&sc, v, true);
        h.lim
    };
    // 0.1 V per 10 ns towards 0.5 V: d = 30 ns after 0.2 V -> bound 15 ns
    accept(&mut h, 10e-9, 0.1);
    let lim = accept(&mut h, 10e-9, 0.2);
    assert!((lim - 15e-9).abs() < 1e-18, "{lim}");
    // close to the threshold: the bound is tripdt
    let lim = accept(&mut h, 1e-9, 0.2999);
    assert!((lim - 1e-9).abs() < 1e-21 || lim > 1e-9, "{lim}");
    let lim = accept(&mut h, 1e-9, 0.4999);
    assert_eq!(lim, 1e-9);
    // moving away from the threshold: no bound
    let lim = accept(&mut h, 1e-9, 0.6);
    assert_eq!(lim, f64::INFINITY);
    let lim = accept(&mut h, 1e-9, 0.7);
    assert_eq!(lim, f64::INFINITY);
    // without tripdt there is never a bound
    let mut g = Harness::new("A1 in 0 0 0 0 0 o 0 BUF Vhigh=5 Ref=0.5", &[]);
    g.op(0.0);
    let sc = step_cx(1e-9, 1e-9);
    g.iter(Phase::Tran, &sc, 1, 0.4).unwrap();
    g.accept(&sc, 0.4, true);
    assert_eq!(g.lim, f64::INFINITY);
}

/// Spec 5.4 (fe2-adev2): only crossings that switch the output function bound the
/// step. DFLOP with D tied to com (reads 1): a rising clock switches Q 0 -> 1 (bound); with
/// `ic` making Q = 1 already, the same clock does not (no bound, probe adev2 tf_dflop).
#[test]
fn tripdt_only_switching_crossings() {
    for (line, bounded) in [
        ("A1 0 0 in 0 0 0 o 0 DFLOP Vhigh=5 Ref=0.5 tripdt=1n", true),
        (
            "A1 0 0 in 0 0 0 o 0 DFLOP Vhigh=5 Ref=0.5 tripdt=1n ic=1",
            false,
        ),
        ("A1 in 0 0 0 0 0 o 0 SRFLOP Vhigh=5 Ref=0.5 tripdt=1n", true),
        (
            "A1 in 0 0 0 0 0 o 0 SRFLOP Vhigh=5 Ref=0.5 tripdt=1n ic=1",
            false,
        ),
        (
            "A1 in 0 0 0 0 0 o 0 COUNTER cycles=2 Vhigh=5 Ref=0.5 tripdt=1n",
            false,
        ),
        (
            "A1 in 0 0 0 0 0 o 0 SCHMITT Vhigh=5 Vt=0.5 Vh=0.1 tripdt=1n",
            true,
        ),
    ] {
        let mut h = Harness::new(line, &[]);
        h.op(0.0);
        let mut t = 0.0;
        let mut lim = f64::INFINITY;
        for v in [0.1, 0.2] {
            t += 10e-9;
            let sc = step_cx(t, 10e-9);
            h.iter(Phase::Tran, &sc, 1, v).unwrap();
            h.accept(&sc, v, true);
            lim = h.lim;
        }
        assert_eq!(lim.is_finite(), bounded, "{line}: {lim}");
        if bounded {
            // SCHMITT: towards Vt+Vh = 0.6 (d = 40 ns); others: towards Ref = 0.5 (d = 30 ns)
            let near = |x: f64| (lim - x).abs() <= 1e-21;
            assert!(near(15e-9) || near(20e-9), "{line}: {lim}");
        }
    }
}

/// Spec 7.1: `ic` sets the OP output of gates and SCHMITT and the latch of flops; the OP
/// solution shows it (probes adev2 ic_*).
#[test]
fn ic_operating_point() {
    for (line, q) in [
        ("A1 in 0 0 0 0 0 o 0 BUF ic=1", true),
        ("A1 in 0 0 0 0 0 o 0 BUF Vhigh=5 ic=5", false),
        ("A1 in 0 0 0 0 0 o 0 BUF Vhigh=5 Ref=0.5 ic=5", true),
        ("A1 in 0 0 0 0 0 o 0 SCHMITT Vhigh=5 Vt=0.5 ic=5", true),
        ("A1 in 0 0 0 0 0 o 0 DFLOP Vhigh=5 ic=2.6", true),
        ("A1 in 0 0 0 0 0 o 0 DFLOP Vhigh=5 ic=2.5", false),
        ("A1 in 0 0 0 0 0 o 0 SRFLOP Ref=1 Vhigh=5 ic=2", true),
    ] {
        let mut h = Harness::new(line, &[]);
        h.op(0.0);
        assert_eq!(h.q(), q, "{line}");
    }
    // the BUF with Vlow=-3, Ref=-1, ic=-2: the bit 0 compared with Ref = -1 reads high
    let mut h = Harness::new("A1 in 0 0 0 0 0 o 0 BUF Vlow=-3 ic=-2", &[]);
    h.op(-3.0);
    assert!(h.q(), "(ic > Ref) as 0/1 compared with Ref once more");
}

/// One tier of [`t0_equals_t1_retry`]: the group with the arrays the core keeps for it.
struct TierRun {
    g: Box<dyn Group>,
    tier: Tier,
    hist: [Vec<f64>; 3],
    s0: Vec<f64>,
    step: Vec<f64>,
    out: Vec<f64>,
    bits: Vec<bool>,
    cross: Vec<f64>,
}

type Load = (Vec<u64>, Vec<u64>, Vec<bool>, Vec<u64>, u32, u32);

impl TierRun {
    fn new(lines: &str, tier: Tier) -> (TierRun, usize) {
        let (_ir, mut mock) = single(lines, &[]);
        let g = plan_single(&mut mock);
        let ns = mock.nstates as usize;
        let nd = mock.ndec as usize;
        let r = TierRun {
            g,
            tier,
            hist: [vec![0.0; ns], vec![0.0; ns], vec![0.0; ns]],
            s0: vec![0.0; ns],
            step: vec![0.0; mock.cells[1].len()],
            out: vec![0.0; mock.cells[2].len()],
            bits: vec![false; nd],
            cross: vec![0.0; nd],
        };
        (r, mock.n)
    }
    /// The core's per-attempt STEP evaluation (`Engine::s3`, before every attempt).
    fn eval_step(&mut self, sc: &StepCx) -> Vec<u64> {
        self.step.iter_mut().for_each(|v| *v = f64::NAN);
        let mut st = States {
            s0: &mut self.s0,
            hist: [&self.hist[0], &self.hist[1], &self.hist[2]],
        };
        self.g.eval_step(sc, &mut st, &mut self.step);
        self.step[1..].iter().map(|v| v.to_bits()).collect()
    }
    /// One load; T0 gets poisoned ITER cells (as the core's T0 engine), T1 keeps its array.
    fn load(&mut self, phase: Phase, sc: &StepCx, it: u32, x: &[f64]) -> Load {
        if self.tier == Tier::Ref {
            self.out.iter_mut().for_each(|v| *v = f64::NAN);
        }
        let icx = IterCx {
            step: sc,
            mode: Mode {
                phase,
                init: Init::Float,
            },
            iter: it,
            lin_check: false,
        };
        let mut st = States {
            s0: &mut self.s0,
            hist: [&self.hist[0], &self.hist[1], &self.hist[2]],
        };
        let mut dec = Decisions {
            bits: &mut self.bits,
            cross: &mut self.cross,
        };
        let s = self
            .g
            .eval_iter(self.tier, &icx, x, &mut st, &mut self.out, &mut dec)
            .unwrap();
        (
            self.out[1..].iter().map(|v| v.to_bits()).collect(),
            self.s0.iter().map(|v| v.to_bits()).collect(),
            self.bits.clone(),
            self.cross.iter().map(|v| v.to_bits()).collect(),
            s.noncon,
            s.lin_fail,
        )
    }
    /// accept + commit + rotate (the accepted state becomes S1).
    fn accept(&mut self, sc: &StepCx, x: &[f64]) -> (Vec<u64>, Vec<u64>) {
        let mut st = States {
            s0: &mut self.s0,
            hist: [&self.hist[0], &self.hist[1], &self.hist[2]],
        };
        self.g.accept(sc, x, &mut st);
        self.g.commit(sc);
        let mut bk = Vec::new();
        self.g.breakpoints(sc, &mut |b| bk.push(b.to_bits()));
        self.hist.rotate_right(1);
        self.hist[0].copy_from_slice(&self.s0);
        (self.s0.iter().map(|v| v.to_bits()).collect(), bk)
    }
}

/// T0 and T1 (A-device exact skip) agree bitwise on every load, also on attempts
/// retried at the same step key after the core's S0 := S1 (the scenario 's
/// `t0_equals_t1_per_kind_retry`): the retry's first load sees the first attempt's inputs while
/// state0 holds S1, so a skip hit there would leave the trial states unwritten. Implicit
/// (Td = 0), delayed slewing, flip-flop and Schmitt stages; iterates repeat often (skip hits).
#[test]
fn t0_equals_t1_retry() {
    let lines = "A1 in 0 0 0 0 nb1 o1 0 BUF Vhigh=5 Ref=0.5\n\
                 A2 in 0 0 0 0 nb2 o2 0 BUF Vhigh=5 Ref=0.5 Td=10n Trise=5n Tfall=5n\n\
                 A3 o1 0 in 0 0 qn3 q3 0 DFLOP Vhigh=5 Ref=0.5\n\
                 A4 o2 0 0 0 0 nb4 o4 0 SCHMITT Vhigh=5 Vt=0.5 Vh=0.1";
    let (mut a, n) = TierRun::new(lines, Tier::Ref);
    let (mut b, _) = TierRun::new(lines, Tier::Fast);
    // xorshift: deterministic iterates
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut x = vec![0.0; n];
    let sc0 = step_cx(0.0, 0.0);
    for it in 1..=2 {
        assert_eq!(
            a.load(Phase::TranOp, &sc0, it, &x),
            b.load(Phase::TranOp, &sc0, it, &x)
        );
    }
    assert_eq!(a.accept(&sc0, &x), b.accept(&sc0, &x));
    for r in [&mut a, &mut b] {
        r.hist[1] = r.hist[0].clone();
        r.hist[2] = r.hist[0].clone();
    }
    let (mut t, mut skips, mut retries) = (0.0, 0, 0);
    for stepno in 0..120 {
        let h = 2e-9 * (0.5 + rnd());
        t += h;
        let mut sc = step_cx(t, h);
        sc.order = 2;
        let x_start = x.clone();
        let attempts = if stepno % 3 == 1 { 2 } else { 1 };
        for attempt in 0..attempts {
            if attempt > 0 {
                // retry at the same step key: S0 := S1, the same prediction
                for r in [&mut a, &mut b] {
                    r.s0 = r.hist[0].clone();
                }
                x = x_start.clone();
                retries += 1;
            }
            assert_eq!(a.eval_step(&sc), b.eval_step(&sc), "step {stepno}");
            // a failing first attempt stops after one load (as Newton's first solve can)
            let iters = if attempt + 1 < attempts { 1 } else { 6 };
            for it in 1..=iters {
                if (attempt == 0 && it == 1) || rnd() < 0.35 {
                    for v in x.iter_mut().skip(1) {
                        *v = -0.5 + 2.0 * rnd();
                    }
                } else {
                    skips += 1;
                }
                let la = a.load(Phase::Tran, &sc, it, &x);
                let lb = b.load(Phase::Tran, &sc, it, &x);
                assert_eq!(la, lb, "step {stepno} attempt {attempt} iter {it}");
            }
        }
        assert_eq!(a.accept(&sc, &x), b.accept(&sc, &x), "accept {stepno}");
    }
    assert!(
        skips > 100 && retries == 40,
        "skips {skips} retries {retries}"
    );
}
