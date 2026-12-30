//! G22 kink bracketing (C1): a transient Newton whose decision bits
//! alternate between the two flat sides of a steep `limit()` clamp (1 kS over a 0.1 uV band)
//! finds a load point inside the band by bisection and converges there, instead of cycling
//! until the step is cut to ~1e-10 s. Probe deck `tests/decks/devprobe/limit_clamp.net`
//! (LTspice 17.2.4: 1662 steps, V(vc) 0.29999998 V in the clamp).

use std::path::PathBuf;

use fs_core::{ExecTier, PlanOptions, RunStats, Sim, plan};
use fs_ir::output::Waveforms;

fn run(g22: bool, tier: ExecTier) -> (Waveforms, RunStats) {
    run_deck("devprobe/limit_clamp.net", g22, tier)
}

fn run_deck(deck: &str, g22: bool, tier: ExecTier) -> (Waveforms, RunStats) {
    let p = fs_spec::manifest_dir!()
        .join("../../tests/decks")
        .join(deck);
    let p: PathBuf = p;
    let d = fs_front::load(&p, &fs_front::FrontOptions::default()).expect("deck loads");
    assert!(!d.has_errors(), "{}", d.render_diagnostics());
    let c = d
        .circuits
        .into_iter()
        .next()
        .map(std::sync::Arc::unwrap_or_clone)
        .expect("one circuit");
    let pl = plan(&c, &PlanOptions::default()).unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&pl).unwrap();
    sim.set_g22(g22);
    let mut w = Waveforms::default();
    let st = sim.run_tran(tier, &mut w).unwrap_or_else(|e| panic!("{e}"));
    (w, st)
}

fn col(w: &Waveforms, name: &str) -> usize {
    w.columns
        .iter()
        .position(|n| n.eq_ignore_ascii_case(name))
        .unwrap_or_else(|| panic!("no column {name}: {:?}", w.columns))
}

#[test]
fn g22_clamp_converges_inside_the_band() {
    let (w, st) = run(true, ExecTier::Check);
    let (w1, _) = run(true, ExecTier::T1);
    let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
    assert_eq!(bits(&w.scale), bits(&w1.scale), "check vs T1");
    let (_, off) = run(false, ExecTier::T1);
    let g = &st.guards;
    println!(
        "G22 on: points {} rejections {} searches {} found {} loads {}; off: points {} rejections {}",
        st.points,
        st.rejected_newton,
        g.kink_searches,
        g.kink_found,
        g.kink_loads,
        off.points,
        off.rejected_newton
    );
    assert!(g.kink_found >= 1, "the clamp's bit 2-cycle is bracketed");
    assert!(g.kink_found <= g.kink_searches);
    assert!(
        g.kink_loads <= g.kink_searches * fs_spec::guards::G22_MAX_LOADS as u64,
        "firing bound"
    );
    // LTspice 1662 steps. Without G22: ~15.8k points (h ~4e-10 s in the clamp) until 1167
    // since: the source's function test ends the crawl on this deck too
    assert!(st.points < 2 * 1662, "points {} vs LTspice 1662", st.points);
    assert!(off.points < 2 * 1662, "no crawl without G22 either");
    // the retries at a located edge of the clamp are in the same counter
    assert_eq!(st.rejected_newton, g.blocs, "no failed attempt with G22");
    assert!(
        off.rejected_newton > off.guards.blocs,
        "without G22 the 2-cycle ends attempts"
    );
    // in the clamp (t = 12..22 us: entered at ~9.5 us, the source sits at 0.1 V until 23 us) the node holds at 0.3 V - 20 nV
    let (t, v) = (&w.scale, &w.data[col(&w, "V(vc)")]);
    let mut n = 0;
    for (&ti, &vi) in t.iter().zip(v) {
        if (12e-6..22e-6).contains(&ti) {
            assert!((vi - 0.29999998).abs() < 1e-7, "V(vc) {vi} at {ti:e}");
            n += 1;
        }
    }
    assert!(n > 0);
}

/// no-progress bound: a chattering switch deck (tests/decks/g6/ring6n_sw.net) has bit
/// 2-cycles on nearly every attempt and no load inside a kink; without the bound G22 searched
/// 533243 times (0 found) and the run took 733795 points (2613 without G22); with
/// the bound 2981.
#[test]
fn g22_switches_off_after_searches_without_a_find() {
    let max = u64::from(fs_spec::guards::G22_MAX_MISSES);
    let (_, st) = run_deck("g6/ring6n_sw.net", true, ExecTier::T1);
    let (_, off) = run_deck("g6/ring6n_sw.net", false, ExecTier::T1);
    let g = &st.guards;
    println!(
        "G22 on: points {} searches {} found {} miss_max {} off {} at {}; off: points {}",
        st.points,
        g.kink_searches,
        g.kink_found,
        g.kink_miss_max,
        g.kink_off,
        g.kink_off_at,
        off.points
    );
    assert_eq!(g.kink_found, 0);
    assert_eq!(g.kink_off, 1, "the bound fires once");
    assert_eq!(g.kink_off_at, max, "switched off at the bound");
    assert_eq!(g.kink_searches, max, "no search after the switch-off");
    assert_eq!(g.kink_miss_max, max);
    assert!(g.kink_loads <= max * u64::from(fs_spec::guards::G22_MAX_LOADS));
    assert!(
        st.points < off.points + off.points / 4,
        "points {} vs {} without G22",
        st.points,
        off.points
    );
}
