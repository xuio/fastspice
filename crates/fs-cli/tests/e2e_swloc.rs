//! switch-crossing location (`.options fs_swloc`): a free hard switch
//! that closes into a node without a capacitive path to ground jumps it at the crossing; the
//! located crossing plus the order-1 jump step make the sampled peak the converged one.
mod common;

/// `fastspice -b --stats` on `tests/decks/swpeak/<name>.net` with `.options plotwinsize=0
/// <opts>` (the peak is a single sample: no output compression): (meas `pk`, stats `swlocs`).
fn pk(name: &str, opts: &str) -> (f64, u64) {
    let src = common::root().join(format!("tests/decks/swpeak/{name}.net"));
    let text = std::fs::read_to_string(&src).unwrap_or_else(|e| panic!("{}: {e}", src.display()));
    let (title, rest) = text.split_once('\n').unwrap();
    let text = format!("{title}\n.options plotwinsize=0 {opts}\n{rest}");
    let r = common::try_run_text(name, &text, &["--stats"]).unwrap_or_else(|e| panic!("{e}"));
    let pk = common::meas_lines(r.log.lines())
        .into_iter()
        .find(|(n, _)| n == "pk")
        .unwrap_or_else(|| panic!("{name}: no pk in\n{}", r.log))
        .1;
    let swlocs = r
        .stats
        .split("\"swlocs\": ")
        .nth(1)
        .and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("{name}: no swlocs in stats"));
    (pk, swlocs)
}

/// swr_ramp: S1 closes from a 1 V/us ramp into L1 to ground; analytic peak v(b) = v(a)(tc) =
/// 33.37 V (tc = 33.37 us). Without the location the sample after the jump sits 24.1 V high.
#[test]
fn swloc_converges_the_ramp_peak() {
    // default jump step maxstep/10: the sample sits within the jump step's slope error
    let (on, n) = pk("swr_ramp", "fs_swloc=1");
    assert_eq!(n, 1, "one located crossing");
    assert!((on - 33.37).abs() < 0.2, "pk {on} vs analytic 33.37");
    // the default is fs_swloc=1
    assert_eq!(pk("swr_ramp", ""), (on, n), "default = fs_swloc=1");
    // a shorter jump step converges to the analytic peak
    let (on, n) = pk("swr_ramp", "fs_swloc=1 fs_swlocj=4");
    assert_eq!(n, 1, "one located crossing");
    assert!(
        (on - 33.37).abs() < 0.05,
        "pk {on} vs analytic 33.37 (fs_swlocj=4)"
    );
    let (off, n) = pk("swr_ramp", "fs_swloc=0");
    assert_eq!(n, 0);
    assert!(off < 30.0, "fs_swloc=0 keeps the unlocated sample ({off})");
}

/// swpeak_free: S1 closes into L1 (L/Ron = 1 ns) from v(a) = 9.99 V held by C1: the true peak
/// is v(a) at the crossing (9.99 V); unlocated the sample reads 9.16 V.
#[test]
fn swloc_converges_the_free_node_peak() {
    let (on, n) = pk("swpeak_free", "fs_swloc=1");
    assert_eq!(n, 1, "one located crossing");
    // within 0.1 V: the step floor around the located crossing (`swloc_hj * 1e-4`)
    // bounds how closely the steps home in on it (9.92 V at the floor, 9.96 V without)
    assert!((on - 9.99).abs() < 0.1, "pk {on} vs true 9.99");
    let (off, _) = pk("swpeak_free", "fs_swloc=0");
    assert!(off < 9.5, "fs_swloc=0 keeps the unlocated sample ({off})");
}
