//! Corners of time-dependent waveforms that a step must not pass: PWL points
//! closer together than the breakpoint table resolves, and `table(time, ...)` in B sources.
mod common;

fn meas(name: &str, text: &str) -> Vec<(String, f64)> {
    // check mode: the reference tier and the fast tiers agree bit for bit
    let r =
        common::try_run_text(name, text, &["--mode", "check"]).unwrap_or_else(|e| panic!("{e}"));
    common::meas_lines(r.log.lines())
}

fn get(m: &[(String, f64)], n: &str) -> f64 {
    m.iter()
        .find(|(k, _)| k == n)
        .unwrap_or_else(|| panic!("no {n} in {m:?}"))
        .1
}

/// Three PWL points within 0.4 ps (the table keeps corners more than 20 ps apart here), then a
/// 1 us pulse inside the first step after them. Before the fix no corner of the pulse was posted
/// and the run read 0 V throughout.
#[test]
fn a_pulse_behind_close_pwl_points_is_not_skipped() {
    let f = common::root().join("tests/decks/core/pwl_near/pwl_near.net");
    let m = meas("pwl_near", &std::fs::read_to_string(f).unwrap());
    // the divider's 2.5 V (5 ns time constant) and the trapezoid 5 V * (1 us + 2 * 0.1 us / 2)
    assert!((get(&m, "vmax") - 2.5).abs() < 2.5e-3, "{m:?}");
    assert!((get(&m, "area") - 5.5e-6).abs() < 5.5e-9, "{m:?}");
}

/// The same 3 us pulse in a 10 ms run as a PWL source and as a table of the time, plain, shifted
/// and scaled: before the fix the tables' pulses were lost (LTspice 17.2.4 loses them too).
#[test]
fn a_table_of_the_time_is_followed_like_a_pwl_source() {
    let run = |src: &str| {
        let m = meas(
            "table_time",
            &format!(
                "* table(time)\n{src}\nR1 a b 1k\nC1 b 0 1n\n.tran 10m\n.options plotwinsize=0\n\
                 .meas tran area INTEG V(a)\n.meas tran pk MAX V(b)\n.end\n"
            ),
        );
        (get(&m, "area"), get(&m, "pk"))
    };
    let pwl = run("V1 a 0 PWL(0 0 3m 0 3.001m 5 3.002m 5 3.003m 0)");
    assert!((pwl.0 - 1e-5).abs() < 1e-8, "{pwl:?}");
    for src in [
        "B1 a 0 V=table(time,0,0,3m,0,3.001m,5,3.002m,5,3.003m,0)",
        "B1 a 0 V=table(time-3m,0,0,1u,5,2u,5,3u,0)",
        "B1 a 0 V=5*table(1e6*time,3000,0,3001,1,3002,1,3003,0)",
        "B1 0 a I=table(time,3m,0,3.001m,5,3.002m,5,3.003m,0)\nR2 a 0 1\n",
    ] {
        let t = run(src);
        assert!((t.0 / pwl.0 - 1.0).abs() < 2e-3, "{src}: {t:?} vs {pwl:?}");
        assert!((t.1 / pwl.1 - 1.0).abs() < 2e-2, "{src}: {t:?} vs {pwl:?}");
    }
}

/// A window of the time in a comparison, `u()` or `uramp()`, 3 us wide in a 10 ms run. Before
/// the fix it was lost (LTspice 17.2.4 loses it too). Whether the edge itself belongs to the window
/// (`>` or `>=`) makes no difference: the step that lands on it has the value of before it.
#[test]
fn a_window_of_the_time_is_not_skipped() {
    for src in [
        "B1 a 0 V=if(time>3m & time<3.003m, 5, 0)",
        "B1 a 0 V=if(time>=3m & time<=3.003m, 5, 0)",
        "B1 a 0 V=if(3m<time, if(time<3.003m, 5, 0), 0)",
        "B1 a 0 V=5*(u(time-3m)-u(time-3.003m))",
        "B1 a 0 V=5*u(time-3m)*u(3.003m-time)",
        "B1 a 0 V=5*(1000*time>=3)*(1000*time<3.003)",
        "B1 a 0 V=2.5*(sgn(time-3m)-sgn(time-3.003m))",
        "B1 a 0 V=5meg*(uramp(time-3m)-uramp(time-3.001m)-uramp(time-3.003m)+uramp(time-3.004m))",
        ".param w=3u\nB1 a 0 V=if(time>3m & time<3m+w, 5, 0)",
        "B1 0 a I=if(time>3m & time<3.003m, 5, 0)\nR2 a 0 1",
        "E1 a 0 VALUE={if(time>3m & time<3.003m, 5, 0)}",
    ] {
        let m = meas(
            "window_time",
            &format!(
                "* window of the time\n{src}\nR1 a b 1k\nC1 b 0 1n\n.tran 10m\n\
                 .options plotwinsize=0\n.meas tran area INTEG V(a)\n.meas tran pk MAX V(b)\n.end\n"
            ),
        );
        let (area, pk) = (get(&m, "area"), get(&m, "pk"));
        // a trapezoid with the same area or a box; the RC (1 us) charges for 3 us
        assert!((area / 15e-6 - 1.0).abs() < 5e-3, "{src}: {area}");
        assert!(pk > 4.5 && pk < 5.0, "{src}: {pk}");
    }
}

/// `.ic` with `uic` on a bistable without any capacitor. Its equations have three
/// solutions; fastspice stays on the one `.ic` names, as without `uic`. LTspice 17.2.4 agrees
/// without `uic`, but with it reads 1.8 V on both sides, the unstable balance point.
#[test]
fn uic_keeps_the_side_of_a_capacitor_free_bistable() {
    let run = |ic: &str, uic: &str| {
        let m = meas(
            "bistable",
            &format!(
                "* bistable\nVdd vdd 0 5\nRa vdd a 10k\nRb vdd b 10k\nM1 a b 0 0 NM W=10u L=1u\n\
                 M2 b a 0 0 NM W=10u L=1u\n.model NM NMOS(Level=1 Vto=1 Kp=100u)\n.ic {ic}\n\
                 .tran 0 1m 0 10u {uic}\n.meas tran a FIND V(a) AT=1m\n\
                 .meas tran b FIND V(b) AT=1m\n.end\n"
            ),
        );
        (get(&m, "a"), get(&m, "b"))
    };
    // on side: 5 = v + 10k * 1 mA/V^2 * ((5 - 1) v - v^2 / 2), the lower root
    let lo = (41.0 - (41.0f64 * 41.0 - 4.0 * 5.0 * 5.0).sqrt()) / 10.0;
    for uic in ["uic", ""] {
        let (a, b) = run("V(a)=5 V(b)=0", uic);
        assert!((a - 5.0).abs() < 1e-3 && (b - lo).abs() < 1e-3, "{a} {b}");
        let (a, b) = run("V(a)=0 V(b)=5", uic);
        assert!((b - 5.0).abs() < 1e-3 && (a - lo).abs() < 1e-3, "{a} {b}");
    }
}
