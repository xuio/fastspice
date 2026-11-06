//! Coverage features through the real `fastspice -b` binary, against the
//! LTspice fixtures `tests/fixtures/ltspice/devprobe/vd_*.json` and
//! `tests/fixtures/ltspice/front/coverage/*.json` (written from our own probe decks; transient rows
//! thinned to (k-1, k, k+1) triples, `vd_is0_dc` every 10th sweep row):
//! - VDMOS `Is <= 0` / `N <= 0` (junction off), `W`/`L`, `vt0`, `bex`, `vtotc`, `trd/trs/trb`;
//! - capacitor parallel count `xN` and `m` scaling the parasitics;
//! - SW `Lser` (series inductor) and its declined combinations;
//! - the declines that stay (NBV <= 0 with BV, bad `xN`); subthres alone runs.
//!
//! Decks that also hold a declined device run with that device's `.model` card and elements
//! removed (`drop`): the circuits of one probe deck are independent, so the remaining columns
//! keep their meaning (DC: the same solution; transient: LTspice's time steps differ, inside
//! the tolerance).
mod common;

use fs_spec::OutputTimeout as _;
use std::process::Command;

use common::{interp, root};
use fs_out::plot::{Column, Plot};

/// (column names, rows, DC rows kept: every n-th sweep point plus the last).
type Fixture = (Vec<String>, Vec<Vec<f64>>, usize);

fn fixture(dir: &str, name: &str) -> Option<Fixture> {
    let p = root().join(format!("tests/fixtures/ltspice/{dir}/{name}.json"));
    fs_spec::parse_test_input(p, |s| {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        let names = v["names"]
            .as_array()?
            .iter()
            .map(|n| n.as_str().unwrap().to_string())
            .collect();
        let rows = v["rows"]
            .as_array()?
            .iter()
            .map(|r| {
                r.as_array()
                    .unwrap()
                    .iter()
                    .map(|x| x.as_f64().unwrap())
                    .collect()
            })
            .collect();
        let every = v["rows_every"].as_u64().unwrap_or(1) as usize;
        Some((names, rows, every))
    })
}

/// `.model` names of `text` whose card matches `pred` (lower-case card text).
fn models_where(text: &str, pred: impl Fn(&str) -> bool) -> Vec<String> {
    text.lines()
        .map(str::to_lowercase)
        .filter(|l| l.starts_with(".model ") && pred(l))
        .filter_map(|l| l.split_whitespace().nth(1).map(str::to_string))
        .collect()
}

/// Run `fastspice -b --raw-double` on `tests/decks/<deck>.net` without the `.model` cards in
/// `drop` and the elements using them (last token). `None`: deck not present (packaged
/// build); `Err((exit code, stderr))` when the run fails or declines. `Ok` also returns the
/// current columns `i(v..)` the drop changes (not comparable with LTspice's full deck).
type Run = Result<(Plot, Vec<String>), (i32, String)>;

fn run(deck: &str, drop: &[String]) -> Option<Run> {
    let src = root().join(format!("tests/decks/{deck}.net"));
    let text = fs_spec::read_test_input(&src)?;
    let dropped = |l: &str| {
        let l = l.to_lowercase();
        let t: Vec<&str> = l.split_whitespace().collect();
        let hit = |n: &str| drop.iter().any(|d| d == n);
        match t.as_slice() {
            [".model", name, ..] => hit(name),
            [first, .., last] if !first.starts_with(['.', '*', '+']) => hit(last),
            _ => false,
        }
    };
    // Element lines as lower-case tokens (empty for comments, dot and continuation lines).
    let elem = |l: &str| -> Vec<String> {
        let t: Vec<String> = l.split_whitespace().map(str::to_lowercase).collect();
        match t.first() {
            Some(f) if !f.starts_with(['.', '*', '+']) => t,
            _ => Vec::new(),
        }
    };
    let on = |t: &[String], n: &str| t.iter().skip(1).any(|x| x == n);
    let (kept, mut removed): (Vec<&str>, Vec<&str>) = text.lines().partition(|l| !dropped(l));
    // Voltage sources left with a node that no other kept element touches (the 0 V sense
    // sources of dropped devices) carry no current: drop them too.
    let elems: Vec<Vec<String>> = kept.iter().map(|l| elem(l)).collect();
    let dangling = |t: &[String]| {
        !drop.is_empty()
            && t.len() >= 3
            && t[0].starts_with('v')
            && t[1..3]
                .iter()
                .any(|n| n != "0" && elems.iter().filter(|e| on(e, n)).count() == 1)
    };
    let (kept, sense): (Vec<_>, Vec<_>) = kept.iter().zip(&elems).partition(|(_, t)| !dangling(t));
    removed.extend(sense.iter().map(|(l, _)| *l));
    // Voltage sources whose current the removal may change: each of their nodes is ground or
    // touched by a removed element (nodes over-approximated by all tokens after the name), so
    // no KCL equation without a removed branch fixes the current (a sense source keeps it
    // through its device-side node; the supply loses the removed branches).
    let gone: Vec<Vec<String>> = removed.iter().map(|l| elem(l)).collect();
    let changed: Vec<String> = kept
        .iter()
        .filter(|(_, t)| {
            t.len() >= 3
                && t[0].starts_with('v')
                && t[1..3]
                    .iter()
                    .all(|n| n == "0" || gone.iter().any(|g| on(g, n)))
        })
        .map(|(_, t)| format!("i({})", t[0]))
        .collect();
    let kept: Vec<&str> = kept.iter().map(|(l, _)| **l).collect();
    let name = deck.rsplit('/').next().unwrap();
    // one dir per call: tests running in parallel in this process may stage the same deck
    // (vd_px2_dc: vdmos_parameters_vs_ltspice and the theta decline), and each removes its dir
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "fs-e2e-coverage-{name}-{}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.net"));
    std::fs::write(&path, kept.join("\n") + "\n").unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&path)
        .arg("--raw-double")
        .output_timeout()
        .expect("spawn fastspice");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let res = if out.status.success() {
        let raw = std::fs::read(path.with_extension("raw")).expect("raw written");
        let mut rf = fs_out::raw::read_raw(&raw).expect("raw readable");
        Ok((rf.plots.remove(0), changed))
    } else {
        Err((out.status.code().unwrap_or(-1), stderr))
    };
    std::fs::remove_dir_all(&dir).ok();
    Some(res)
}

fn col<'a>(p: &'a Plot, n: &str) -> Option<&'a [f64]> {
    match p.column(n) {
        Some(Column::Real(v)) => Some(v),
        _ => None,
    }
}

/// Worst error over the fixture's columns that our run also has: DC rows matched by index
/// (LTspice's sweep column does not hold the swept value, e.g. the negated source value: only
/// the row count is checked), relative to the column's largest |value| (+ `floor`); transient columns interpolated
/// at LTspice's times outside `skip` (`(from, to)` windows), relative to the column's span.
/// Returns (worst, column, x, columns compared).
fn worst(
    ours: &Plot,
    lt: &Fixture,
    not: &[String],
    floor: f64,
    skip: &[(f64, f64)],
) -> (f64, String, f64, usize) {
    let tran = lt.0[0] == "time";
    let xs = ours.x();
    let mut w = (0.0, String::new(), 0.0, 0);
    for (j, n) in lt.0.iter().enumerate().skip(1) {
        if not.iter().any(|c| c.eq_ignore_ascii_case(n)) {
            continue;
        }
        let Some(ys) = col(ours, n) else { continue };
        w.3 += 1;
        let (mut lo, mut hi, mut amax) = (f64::INFINITY, f64::NEG_INFINITY, 0.0f64);
        for r in &lt.1 {
            lo = fs_spec::fmin(lo, r[j]);
            hi = fs_spec::fmax(hi, r[j]);
            amax = fs_spec::fmax(amax, r[j].abs());
        }
        // span (transient) or largest |value| (DC); a constant column falls back to its
        // |value|, an all-zero one to absolute error
        let scale = if tran && hi > lo { hi - lo } else { amax } + floor;
        let scale = if scale > 0.0 { scale } else { 1.0 };
        for (i, r) in lt.1.iter().enumerate() {
            let x = r[0].abs();
            let y = if tran {
                if skip.iter().any(|&(a, b)| x > a && x < b) {
                    continue;
                }
                interp(xs, ys, x)
            } else {
                let (rows, last) = (lt.1.len(), xs.len() - 1);
                assert!(
                    (rows - 1) * lt.2 >= last && (rows < 2 || (rows - 2) * lt.2 < last),
                    "{n}: {rows} fixture rows (every {}) vs {} sweep points",
                    lt.2,
                    xs.len()
                );
                ys[(i * lt.2).min(last)]
            };
            let e = (y - r[j]).abs() / scale;
            if e.is_nan() || e > w.0 {
                w = (e, n.clone(), x, w.3);
            }
        }
    }
    w
}

struct Case {
    deck: &'static str,
    dir: &'static str,
    /// Drop the models whose lower-case card matches.
    drop: fn(&str) -> bool,
    tol: f64,
    floor: f64,
    skip: &'static [(f64, f64)],
}

fn none(_: &str) -> bool {
    false
}

/// theta runs since e7bf47f9 (e2e_decl4), compared there.
fn theta(card: &str) -> bool {
    card.contains("theta=")
}

fn check(cases: &[Case]) {
    let mut bad = Vec::new();
    for c in cases {
        let name = c.deck.rsplit('/').next().unwrap();
        let Some(text) =
            fs_spec::read_test_input(root().join(format!("tests/decks/{}.net", c.deck)))
        else {
            eprintln!("skip: decks not present");
            return;
        };
        let drop = models_where(&text, c.drop);
        let lt = fixture(c.dir, name).expect("fixture");
        let (ours, changed) = match run(c.deck, &drop).expect("deck") {
            Ok(r) => r,
            Err((code, err)) => {
                bad.push(format!("{name}: exit {code}: {err}"));
                continue;
            }
        };
        let (w, n, x, ncols) = worst(&ours, &lt, &changed, c.floor, c.skip);
        eprintln!(
            "{name} (dropped {drop:?}, not compared {changed:?}): worst {w:.3e} in {n} at {x:e}, {ncols} columns"
        );
        if ncols == 0 || w.is_nan() || w > c.tol {
            bad.push(format!(
                "{name}: {w:e} > {} in {n} at {x:e} ({ncols} columns)",
                c.tol
            ));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

fn expect_decline(deck: &str, key: &str) {
    let Some(r) = run(deck, &[]) else {
        return;
    };
    match r {
        Err((3, err)) if err.contains(key) => {}
        Err((code, err)) => panic!("{deck}: expected the decline {key}: exit {code}: {err}"),
        Ok(_) => panic!("{deck}: expected the decline {key}, it ran"),
    }
}

/// Is <= 0 and N <= 0 (junction off). DC: LTspice's reltol 1e-9 settings, within 1e-8 of a
/// column's largest value (measured <= 1.1e-10). Transient (pulsed drain, Cjo/Tt): 2e-3 of the
/// span, the level of the default-Is reference device MB of vd_is0_tran (6.1e-4, step placement
/// at the pulse corners).
#[test]
fn vdmos_junction_off_vs_ltspice() {
    let dc = |deck| Case {
        deck,
        dir: "devprobe",
        drop: none,
        tol: 1e-8,
        floor: 1e-15,
        skip: &[],
    };
    let tran = |deck| Case {
        deck,
        dir: "devprobe",
        drop: none,
        tol: 2e-3,
        floor: 0.0,
        skip: &[],
    };
    check(&[
        dc("devprobe/vd_is0_dc"),
        dc("devprobe/vd_is0_temp"),
        dc("devprobe/vd_isneg_dc"),
        dc("devprobe/vd_n0_dc"),
        tran("devprobe/vd_is0_tran"),
        tran("devprobe/vd_is0_tran2"),
    ]);
}

/// W/L, vt0, bex, vtotc, trd/trs/trb, subthres with ksubthres (DC, LTspice reltol 1e-9).
#[test]
fn vdmos_parameters_vs_ltspice() {
    let dc = |deck, drop: fn(&str) -> bool| Case {
        deck,
        dir: "devprobe",
        drop,
        tol: 1e-8,
        floor: 1e-15,
        skip: &[],
    };
    check(&[
        dc("devprobe/vd_px2_dc", theta),
        dc("devprobe/vd_px2_temp", theta),
        dc("devprobe/vd_px2_body", none),
        dc("devprobe/vd_px2_body85", none),
    ]);
}

/// subthres without ksubthres: the softplus width measured from LTspice 17.2.4
/// plateau, bisection steps, mid range, clamp, cutoff, lambda,
/// mtriode, W/L, m, pchan, T != Tnom (vdmos_sub_v/_t, vdmos_sub_a/_b; vd_sub_dc also with
/// ksubthres given). DC at LTspice reltol 1e-9; error relative to the column's largest |Id|.
#[test]
fn vdmos_subthres_alone_vs_ltspice() {
    let dc = |deck| Case {
        deck,
        dir: "devprobe",
        drop: none,
        tol: 1e-6,
        floor: 1e-15,
        skip: &[],
    };
    check(&[
        dc("devprobe/vd_sub_dc"),
        dc("devprobe/vd_sub_pchan"),
        dc("devprobe/vdmos_sub_v"),
        dc("devprobe/vdmos_sub_t"),
        dc("devprobe/vdmos_sub_a"),
        dc("devprobe/vdmos_sub_b"),
    ]);
}

/// A VDMOS whose 4th node is its source, read by `Is`/`Id`/`Ig` (LT3905.sub's
/// `B4 6 4 I=.2*Is(M1)` declined lt:model:VDMOS:bulk because the sense source moved only the
/// source): top level, pchan, inside a subcircuit with numeric nodes and `temp=27`. LTspice
/// 17.2.4 runs it like the 3-node form (vdmos_bulk); `Ib(M1)` stops LTspice ("Unknown
/// device current", vdmos_bulk_ib) and is declined here.
#[test]
fn vdmos_bulk_is_source_with_current_probes_vs_ltspice() {
    check(&[Case {
        deck: "devprobe/vdmos_bulk",
        dir: "devprobe",
        drop: none,
        tol: 1e-6,
        // the DC gate currents are 0 in both (|LT| <= 1.4e-15 A): a 1 nA floor
        floor: 1e-9,
        skip: &[],
    }]);
    expect_decline("devprobe/vdmos_bulk_ib", "lt:expr:terminal-current:vdmos:b");
}

/// VDMOS thermal-network parameters (RthetaJA, Imult, R1-R6, C1-C6) on 3- and 4-node
/// instances: no effect in LTspice 17.2.4 (vdmos/mod.rs THERMAL), so the decks match
/// LTspice like the same devices without them (vdmos_rth_dc, vdmos_rth_tran): every
/// variant's worst error equals the plain device's (MA). DC at LTspice's default reltol 1e-3
/// (measured 5.5e-4 of the largest |Id|, MA included); transient outside the gate edges
/// (10 us before to 100 us after; step placement: fs and LTspice points differ before the gate
/// fall), measured 6.2e-8 of the span at 7a7f4d552.
#[test]
fn vdmos_thermal_params_without_thermal_nodes_vs_ltspice() {
    const EDGES: &[(f64, f64)] = &[
        (90e-6, 200e-6),
        (2.090e-3, 2.2e-3),
        (4.090e-3, 4.2e-3),
        (6.090e-3, 6.2e-3),
        (8.090e-3, 8.2e-3),
    ];
    let c = |deck, tol, skip| Case {
        deck,
        dir: "devprobe",
        drop: none,
        tol,
        // the DC gate currents are 0 in both (|LT| <= 6.4e-15 A): a 1 nA floor
        floor: 1e-9,
        skip,
    };
    check(&[
        c("devprobe/vdmos_rth_dc", 1e-3, &[]),
        c("devprobe/vdmos_rth_tran", 1e-5, EDGES),
        // Iexponent .5/2/4 on top of that network (bitwise equal variants in LTspice)
        c("devprobe/vdmos_iexp_tran", 1e-5, EDGES),
    ]);
}

#[test]
fn vdmos_declines_kept() {
    // (theta runs since e7bf47f9: e2e_decl4 vdmos_theta_matches_ltspice)
    expect_decline("devprobe/vd_nbv0_dc", "lt:model:VDMOS:value");
}

/// Capacitor `xN` and `m` with parasitics: node voltages within 2e-5 of the span (measured
/// <= 3.4e-6) outside the pulse edges (5 us before to 60 us after; the step placement there is
/// the plain RC's too); cx_ic from 60 us on (LTspice's first uic steps differ, 4.x step
/// control). Branch currents of capacitors with Rpar/Cpar are not compared (I(C) with
/// parasitics: open item).
#[test]
fn cap_parallel_count_vs_ltspice() {
    const EDGES: &[(f64, f64)] = &[(5e-6, 70e-6), (1.006e-3, 1.071e-3)];
    let v = |deck, skip| Case {
        deck,
        dir: "front/coverage",
        drop: none,
        tol: 2e-5,
        floor: 0.0,
        skip,
    };
    check(&[
        v("front/coverage/cx_tran", EDGES),
        v("front/coverage/cx_prec", EDGES),
        v("front/coverage/cx_ic", &[(-1.0, 60e-6)]),
    ]);
    // LTspice: "Unknown parameter" (ignored); declined here
    expect_decline("front/coverage/cx_r", "lt:elem:R:x2");
    expect_decline("front/coverage/cx_l", "lt:elem:L:x2");
    expect_decline("front/coverage/cx_bad", "syntax:elem:C");
}

/// SW Lser as a series inductor (hard and smooth laws, the operating point's current carried
/// into the transient: sw_lser_dcbias P, Q) and, with Ilimit/Vser, the whole-element law
/// (fs-dev switch.rs `Lane::far_law`): limit and one-way rule on
/// `V(n1) - V(n2) + Vser`, transient start `V_OP/R_eff` (sw_lser_dcbias G, sw_lser_far S4/S5)
/// or 0 with uic (sw_lser_far_uic); corpus-like smooth one-way switches in sw_lser_far.
///
/// Not compared (measured): the first interval (LTspice's first step is 5 ps,
/// ours `tstep/100`; both outputs jump from the OP's `I(S)` to `V_OP/R_eff` there); the hard
/// switch S7's crossings (+-step placement); and 1 us before to 10 us after each one-way
/// onset/offset of sw_lser_vser H and sw_lser_law D (Roff = 1G): LTspice integrates the blocked,
/// stiff `Lser` (h*Roff/L ~ 1e6) with plain trapezoidal steps whose undamped inductor-voltage
/// memory gives a current jump at the next onset (replayed exactly on LTspice's time points
/// plus its [1/4 1/2 1/4] output smoothing), which decays with L/R;
/// ours follows the law. Worst measured outside: far 5.3e-3 (S7 after turn-on), law 4.9e-3,
/// ilim_rt6 6.2e-4 (where it leaves the limit, step placement at the kink), vser 8.8e-5,
/// dcbias 1.1e-5.
#[test]
fn sw_lser_vs_ltspice() {
    const FIRST_5N: &[(f64, f64)] = &[(0.0, 1e-8)];
    // one-way onsets (V = -0.6 falling) and offsets (rising) of SIN(0 3 2k)
    const ONEWAY: &[(f64, f64)] = &[
        (0.0, 1e-8),
        (2.6502e-4, 2.7602e-4),
        (4.8298e-4, 4.9398e-4),
        (7.6502e-4, 7.7602e-4),
        (9.8298e-4, 9.9398e-4),
    ];
    // S7 control crossings of PULSE(0 1 5u 1u 1u 10u 25u)
    const FAR: &[(f64, f64)] = &[
        (0.0, 2e-10),
        (5.45e-6, 5.7e-6),
        (16.45e-6, 16.7e-6),
        (30.45e-6, 30.7e-6),
        (41.45e-6, 41.7e-6),
    ];
    let case = |deck, dir, tol, skip| Case {
        deck,
        dir,
        drop: none,
        tol,
        floor: 0.0,
        skip,
    };
    check(&[
        case(
            "front/coverage/sw_lser_dcbias",
            "front/coverage",
            1e-4,
            FIRST_5N,
        ),
        case(
            "front/coverage/sw_lser_vser",
            "front/coverage",
            1e-3,
            ONEWAY,
        ),
        case("front/coverage/sw_lser_law", "front/coverage", 1e-2, ONEWAY),
        case(
            "front/coverage/sw_lser_ilim_rt6",
            "front/coverage",
            1e-3,
            &[(0.0, 2e-8)],
        ),
        case("devprobe/sw_lser_far", "devprobe", 1e-2, FAR),
        case("devprobe/sw_lser_far_uic", "devprobe", 1e-2, FAR),
    ]);
}

/// G15: devprobe q_dc1 (nested .dc, BJTs at kA, reltol 1e-9) stalls at
/// vb = 1.18, Vc = 0 with the node test held and device tests failing at roundoff level; the
/// stall is accepted (was the decline `core:op:device-test-stall`) with the NOTICE on stderr,
/// and the whole sweep (every outer step, 816 rows) matches LTspice's fixture within 1e-8 of
/// each column's largest |value| (measured 7.0e-10).
#[test]
fn q_dc1_device_test_stall_accepted() {
    let src = root().join("tests/decks/devprobe/q_dc1.net");
    let (Ok(text), Some(lt)) = (std::fs::read_to_string(&src), fixture("devprobe", "q_dc1")) else {
        eprintln!("skip: deck or fixture not present");
        return;
    };
    let dir = std::env::temp_dir().join(format!("fs-e2e-cov4-q_dc1-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("q_dc1.net");
    std::fs::write(&path, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&path)
        .arg("--raw-double")
        .output_timeout()
        .expect("spawn fastspice");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "q_dc1: {stderr}");
    assert!(stderr.contains("NOTICE: core:op:stall-accept"), "{stderr}");
    let raw = std::fs::read(path.with_extension("raw")).expect("raw written");
    std::fs::remove_dir_all(&dir).ok();
    let rf = fs_out::raw::read_raw(&raw).expect("raw readable");
    let mut bad = Vec::new();
    for (j, n) in lt.0.iter().enumerate().skip(1) {
        // every outer step's rows in order
        let ys: Vec<f64> = rf
            .plots
            .iter()
            .filter_map(|p| col(p, n))
            .flatten()
            .copied()
            .collect();
        assert_eq!(ys.len(), lt.1.len(), "{n}: rows");
        let amax =
            lt.1.iter()
                .fold(0.0f64, |a, r| fs_spec::fmax(a, r[j].abs()));
        let scale = if amax > 0.0 { amax } else { 1.0 };
        let w = lt.1.iter().zip(&ys).fold(0.0f64, |a, (r, y)| {
            fs_spec::fmax(a, (y - r[j]).abs() / scale)
        });
        if w.is_nan() || w > 1e-8 {
            bad.push(format!("{n}: {w:e}"));
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}
