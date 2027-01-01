//! End to end: the small-signal and sweep probes (`tests/decks/ac/*.net`: `.ac`, `.dc`, `.tf`)
//! through `fastspice -b` against their LTspice 17.2.4 fixtures (`tests/fixtures/ltspice/ac/`)
//! Per deck: the axis bit for bit, every common column within the
//! deck's relative tolerance (complex values as complex numbers, relative to
//! `max(|lt|, |ours|, 1e-12 * column peak)`), `--mode ref` writing the same raw bytes as `run`,
//! and `--mode check` (T0/T1 lockstep) passing.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::Column;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// LTspice fixture: names (lower case) and rows of complex values (real data: im = 0).
/// Fixture rows: per point, (re, im) per column.
type Rows = Vec<Vec<(f64, f64)>>;

/// The deck and fixture directory of `name`: `devprobe` for the `.dc` probes `rs4_*`.
fn dir_of(name: &str) -> &'static str {
    if name.starts_with("rs4_") {
        "devprobe"
    } else {
        "ac"
    }
}

fn fixture(name: &str) -> Option<(Vec<String>, Rows)> {
    let p = root().join(format!(
        "tests/fixtures/ltspice/{}/{name}.json",
        dir_of(name)
    ));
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
                    .map(|x| match x.as_array() {
                        Some(z) => (z[0].as_f64().unwrap(), z[1].as_f64().unwrap()),
                        None => (x.as_f64().unwrap(), 0.0),
                    })
                    .collect()
            })
            .collect();
        Some((names, rows))
    })
}

/// Run the deck in `mode`; the raw file's bytes, or the exit code and stderr.
fn run(name: &str, mode: &str) -> Result<Vec<u8>, (i32, String)> {
    run_log(name, mode).map(|(raw, _)| raw)
}

/// [`run`], also returning the `.log` text.
fn run_log(name: &str, mode: &str) -> Result<(Vec<u8>, String), (i32, String)> {
    let src = root().join(format!("tests/decks/{}/{name}.net", dir_of(name)));
    let dir = std::env::temp_dir().join(format!("fs-e2e-ac-{name}-{mode}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .args(["--mode", mode])
        .output_timeout()
        .expect("spawn fastspice");
    let r = if out.status.success() {
        Ok((
            std::fs::read(deck.with_extension("raw")).expect("raw written"),
            fs_out::log::decode_log(&std::fs::read(deck.with_extension("log")).unwrap()),
        ))
    } else {
        Err((
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ))
    };
    std::fs::remove_dir_all(&dir).ok();
    r
}

/// The raw bytes with every header `Date:` line's text zeroed: the two runs may straddle a
/// second (the same mask as `xtask identity`).
fn undated(mut raw: Vec<u8>) -> Vec<u8> {
    let pat: Vec<u8> = "\nDate: "
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let mut i = 0;
    while let Some(p) = raw[i..]
        .windows(pat.len())
        .position(|w| w == pat.as_slice())
    {
        let mut e = i + p + pat.len();
        while e + 1 < raw.len() && !(raw[e] == b'\n' && raw[e + 1] == 0) {
            raw[e] = 0;
            raw[e + 1] = 0;
            e += 2;
        }
        i = e;
    }
    raw
}

fn value(c: &Column, k: usize) -> (f64, f64) {
    match c {
        Column::Real(v) => (v[k], 0.0),
        Column::Complex(v) => (v[k].re, v[k].im),
    }
}

fn mag(z: (f64, f64)) -> f64 {
    fs_libm::hypot(z.0, z.1)
}

/// Compare one deck; `skip` columns are not compared (documented deviations).
fn check(name: &str, tol: f64, skip: &[&str]) {
    check_floor(name, tol, skip, 1e-12)
}

/// [`check`] with the relative floor `floor * column peak`.
fn check_floor(name: &str, tol: f64, skip: &[&str], floor: f64) {
    check_abs(name, tol, skip, floor, 0.0)
}

/// [`check_floor`] where differences up to `abs` (in the column's unit) also pass.
fn check_abs(name: &str, tol: f64, skip: &[&str], floor: f64, abs: f64) {
    let Some((names, rows)) = fixture(name) else {
        eprintln!("skip {name}: fixtures not present");
        return;
    };
    let raw = run(name, "run").unwrap_or_else(|e| panic!("{name}: {e:?}"));
    assert!(
        undated(run(name, "ref").unwrap_or_else(|e| panic!("{name} ref: {e:?}")))
            == undated(raw.clone()),
        "{name}: T0 and T1 raw files differ"
    );
    run(name, "check").unwrap_or_else(|e| panic!("{name} check: {e:?}"));
    let rf = fs_out::raw::read_raw(&raw).expect("raw readable");
    // stepped runs: the plots of every step, concatenated as the fixture rows are
    let p0 = &rf.plots[0];
    let ours: Vec<String> = p0.names.iter().map(|n| n.to_lowercase()).collect();
    let cols: Vec<Vec<(f64, f64)>> = (0..p0.cols.len())
        .map(|c| {
            rf.plots
                .iter()
                .flat_map(|p| (0..p.cols[c].len()).map(move |k| value(&p.cols[c], k)))
                .collect()
        })
        .collect();
    assert_eq!(cols[0].len(), rows.len(), "{name}: point count");
    // the axis bit for bit (the devprobe fixtures keep |x| of real axes); `.tf` has none
    let has_axis = p0.axis.is_some() && p0.kind != fs_out::plot::AnalysisKind::Tf;
    if has_axis {
        for (k, r) in rows.iter().enumerate() {
            let a = cols[0][k].0;
            assert_eq!(
                a.abs().to_bits(),
                r[0].0.abs().to_bits(),
                "{name}: axis at {k}"
            );
        }
    }
    let first = usize::from(has_axis);
    // A column on one side only is a failure unless `skip` names it (a silently
    // dropped probe passed vacuously before), and every `skip` entry must name a column
    let only = |a: &[String], b: &[String]| -> Vec<String> {
        a.iter()
            .skip(first)
            .filter(|n| !b.contains(n) && !skip.contains(&n.as_str()))
            .cloned()
            .collect()
    };
    let (lt_only, ours_only) = (only(&names, &ours), only(&ours, &names));
    assert!(
        lt_only.is_empty() && ours_only.is_empty(),
        "{name}: columns only in the LTspice fixture {lt_only:?}, only in ours {ours_only:?}"
    );
    let stale: Vec<&&str> = skip
        .iter()
        .filter(|s| !names.iter().chain(&ours).any(|n| n == *s))
        .collect();
    assert!(stale.is_empty(), "{name}: skip names no column: {stale:?}");
    let mut acc = fs_testkit::Worst::new();
    for (j, n) in names.iter().enumerate().skip(first) {
        if skip.contains(&n.as_str()) {
            continue;
        }
        let Some(c) = ours.iter().position(|o| o == n) else {
            continue;
        };
        let peak = rows.iter().map(|r| mag(r[j])).fold(0.0, fs_spec::fmax);
        for (k, r) in rows.iter().enumerate() {
            let (a, b) = (r[j], cols[c][k]);
            let d = mag((a.0 - b.0, a.1 - b.1));
            let den = fs_spec::fmax(fs_spec::fmax(mag(a), mag(b)), floor * peak);
            let den = fs_spec::fmax(den, abs / tol);
            // a NaN on either side is a failure (fs_testkit::Worst), not a silent pass
            let e = d / fs_spec::fmax(den, 1e-300);
            acc.add(e, format!("{n} at point {k}: LTspice {a:?}, ours {b:?}"));
        }
    }
    // at least one column must be compared
    let worst = acc.result(name, rows.len().max(1));
    eprintln!("{name}: worst {:.2e} {}", worst.0, worst.1);
    assert!(
        worst.0 <= tol,
        "{name}: {:.3e} > {tol:e}: {}",
        worst.0,
        worst.1
    );
}

#[test]
fn ac_frequency_axes_are_ltspices() {
    for d in [
        "ac_dec",
        "ac_dec2",
        "ac_dec_rev",
        "ac_oct",
        "ac_oct2",
        "ac_lin",
        "ac_lin1",
        "ac_lin2",
        "ac_lin3",
        "ac_list",
        "ac_end0",
        "ac_end1",
        "ac_end2",
        "ac_end3",
        "ac_end4",
        "ac_end5",
        "ac_end6",
        "ac_end7",
        "ac_endb0",
        "ac_endb1",
        "ac_endb2",
        "ac_endb3",
        "ac_endb4",
        "ac_endb5",
        "ac_endb6",
        "ac_linb0",
        "ac_linb1",
        "ac_linb2",
        "ac_linb3",
    ] {
        check(d, 1e-15, &[]);
    }
}

#[test]
fn ac_linear_elements_and_sources() {
    for d in [
        "ac_rc",
        "ac_meas",
        "ac_step",
        "ac_multi2",
        "ac_ic",
        "ac_ctl",
    ] {
        check(d, 1e-12, &[]);
    }
    // V6 Cpar=1u: LTspice's I(V6) excludes the Cpar current (front-end expansion, open)
    check("ac_src", 1e-12, &["i(v6)"]);
    // capacitor-only nodes at 1 nHz: no OP shunt, no absolute pivot floor
    check("ac_float", 1e-8, &[]);
}

/// The AC program of the first frequency (1 Hz), reused decades later without a
/// relative pivot test, gave garbage above ~1 MHz on this 1 F / 1 kH open-loop bench (`fu` not
/// found, worst 1.77; v1.0.3). With the reuse screen every column matches LTspice
/// 17.2.4 to 1e-8 (worst ~1e-9 near 1 kHz, where the screen fires: it lets a pivot's ratio fall
/// by up to 1 / pivrel past the reorder point; the full per-entry test, 12-30 % M4 wall, gave
/// 7e-15) except I(C1) = I(V1), whose high-frequency values are cancellation noise in LTspice
/// (1 F carrying ~1e-14 A between two ~1 V nodes: LTspice's imaginary parts are 2^-26, 2^-23, ...).
#[test]
fn ac_reused_order_relative_pivot_test() {
    check("ac_aol_wide", 1e-8, &["i(c1)", "i(v1)"]);
    let Some(lt) = fixture_log("ac_aol_wide") else {
        eprintln!("skip ac_aol_wide: fixtures not present");
        return;
    };
    let (_, log) = run_log("ac_aol_wide", "run").unwrap_or_else(|e| panic!("{e:?}"));
    // `fu: mag(v(o)/v(n))=1 AT <f>`: the crossing frequency (LTspice 1.0251e+07)
    let at = |log: &str| -> f64 {
        let l = log
            .lines()
            .find(|l| l.starts_with("fu:"))
            .unwrap_or_else(|| panic!("no .meas fu\n{log}"));
        l.rsplit(" AT ").next().unwrap().trim().parse().unwrap()
    };
    let (v, want) = (at(&log), at(&lt));
    assert!(
        (v - want).abs() <= 1e-5 * want,
        "fu: {v} vs LTspice {want}\n{log}"
    );
}

/// The `.log` lines of a fixture (newline-joined).
fn fixture_log(name: &str) -> Option<String> {
    let p = root().join(format!("tests/fixtures/ltspice/ac/{name}.json"));
    fs_spec::parse_test_input(p, |s| {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        let l: Vec<&str> = v["log"]
            .as_array()?
            .iter()
            .filter_map(|x| x.as_str())
            .collect();
        Some(l.join("\n"))
    })
}

#[test]
fn ac_controlled_laplace_tline() {
    check("ac_lap", 1e-12, &[]);
    check("ac_tline", 1e-12, &[]);
    check("ac_qflux", 1e-12, &[]);
}

#[test]
fn ac_semiconductors_switches_adevices() {
    // OP at reltol 1e-9: the small-signal values carry LTspice's Newton tolerance
    check("ac_diode", 1e-8, &[]);
    check("ac_vdmos", 1e-8, &[]);
    check("ac_mos1", 1e-8, &[]);
    check("ac_bsrc", 1e-8, &[]);
    check("ac_ideal", 1e-12, &[]);
    check("ac_sw", 1e-12, &[]);
    // every column incl. the A-device terminal currents I6/I7/I8 (LTspice reports up to 1 mA
    // here), and no notice about them any more
    let (_, log) = run_log("ac_adev", "run").unwrap_or_else(|e| panic!("ac_adev: {e:?}"));
    assert!(!log.contains("adev:pins"), "ac_adev: {log}");
    check("ac_adev", 1e-12, &[]);
    // OTA: 108 rows, every pin, mux/reciprocal/Powerup/ic/clamp
    // exceptions to the tangent, Cout, com excitation, I7/I8
    check("ac_ota", 1e-12, &[]);
    // smooth voltage-controlled switches: LTspice's control transconductance is 1.0 % smaller
    // (open)
    check("ac_sw2", 1.2e-2, &[]);
    check("ac_vsw", 1.2e-2, &[]);
}

/// Accuracy class of the classic semiconductor probes (`ac_bjt*`, `ac_jfet`, `ac_mos2`).
const TOL_CLASSIC: f64 = 2e-6;

#[test]
fn ac_bipolar_jfet_mos2() {
    // BJT charges (TF/XTF/VTF/ITF, TR, XCJC with RB/IRB), RC/RE, substrate
    // (vertical, lateral, 3-terminal CJS), area/m, quasi-saturation with QCO, JFET (gate caps,
    // ISR, RD/RS, pjf, inverse mode), MOS level 2 (gmin dropped, bulk column for vbs > 0);
    // OP at reltol 1e-9: the values carry LTspice's Newton tolerance
    // absolute floor 1e-15 A: the AC currents of grounded terminals (minus the
    // other terminals' rows, before NaN) carry that sum's roundoff, and LTspice's of a cut-off
    // device are rounding residues (ac_bjt_q ie(q4): 7e-116 A, ours 0)
    for d in ["ac_bjt", "ac_bjt_q"] {
        check_abs(d, TOL_CLASSIC, &[], 1e-12, 1e-15);
    }
    // ib(m8) (s = b = 0: the device's own bulk row): the reverse junction
    // conductance's real part at LTspice's Newton tolerance, 4e-20 A on |Ib| 1.6e-14 A
    check_abs("ac_mos2", TOL_CLASSIC, &[], 1e-12, 1e-19);
    // J4 in cutoff: Is = -(Id + Ig) is zero up to roundoff (LTspice 0, ours <= 1.4e-17)
    check("ac_jfet", TOL_CLASSIC, &["is(j4)"]);
    // C19: JFET terminals tied to node 0 (D, G, S, G+S, D+G; with and without RD/RS; pjf).
    // With TWO terminals on node 0 (J7/J8 G+S, J9/J10 D+G) each reports its own row of the
    // device's stamp, not the KCL remainder that would absorb the other's current
    // (e.g. J10: id = channel only, ig = Cgs only). Abs 1e-16 A: the 1 Hz gate current of J7
    // (-1.0e-12 A from the gmin-level reverse g-d conductance) differs by 1e-17 A (2.2e-6 of it).
    check_abs("ac_jfet_gnd", TOL_CLASSIC, &[], 1e-12, 1e-16);
    // for BJTs (LTspice 17.2.4 fixture): C+E, B+E, C+B on node 0 with and
    // without RB/RC/RE, the substrate junction with S and E or C on 0, PTF, JFET D+S. Abs
    // 1e-16 A: Q3's 1 Hz ic/ib are gmin-level currents that differ by ~1.7e-17 A.
    check_abs("ac_bjt_gnd", TOL_CLASSIC, &[], 1e-12, 1e-16);
    // excess phase (gm + go)·e^{-jw td}: exact
    check("ac_bjt_ptf", 1e-12, &[]);
    // BVcbo and MOS level 3: LTspice's AC matrix is not identified: declined
    for d in ["ac_bjt_bv", "ac_mos23"] {
        assert_eq!(run(d, "run").unwrap_err().0, 3, "{d}");
    }
}

// C19b (beside 's JFET/BJT): AC terminal currents of other devices with two or more
// current-carrying terminals on node 0, one test per deck (LTspice 17.2.4 fixtures).

/// G/F with both outputs on node 0: the output current k*u (was the KCL remainder over the
/// control terminals, 0; LTspice drops F1 "both pins shorted together", so only I(G1) is
/// compared: our i(f1) is skipped as one-sided, a documented deviation); BJT B+E (Q1) and C+B
/// (Q2) on node 0 alongside.
#[test]
fn ac_gnd_pairs_ctl() {
    check("ac_ctl_gnd", TOL_CLASSIC, &["i(f1)"]);
}

/// BSIM4 with S+B, G+S+B, D+S+B on node 0: the slot rows of its own small-signal stamp (was
/// NaN); BSIM3 alongside (unchanged).
#[test]
fn ac_gnd_pairs_bsim() {
    check("ac_b4_gnd", TOL_CLASSIC, &[]);
    check("ac_b3_gnd", TOL_CLASSIC, &[]);
}

/// BJT junction gmin with m (rule 12): the DC current is not
/// m-scaled at any junction (lpnp, pnp, npn SUBS = ±1, m = 1/2/4, area 2), the substrate
/// junction's AC conductance is (lateral and vertical), b'e'/b'c' are not, and the Newton
/// conductance is the current's derivative (gsub6: substrate held by gmin alone, m up to 100).
#[test]
fn bjt_substrate_gmin_and_m() {
    // absolute floor 1e-20 A: LTspice's ie of the gmin-only devices is m·IS = 1e-30..1e-28 A
    // (ours 0, also before the change); ic of the lateral q1-q4 (gsub1) and q1-q3 (gsub3): LTspice
    // loses the 2/20 nA gmin term beside the 8e8..3e9 A capped substrate current of a forward
    // substrate junction (0 there; as in devprobe q_jcap; the lateral ic with m is covered by
    // gsub2)
    let lat_ic = ["ic(q1)", "ic(q2)", "ic(q3)", "ic(q4)"];
    check_abs("dc_bjt_gsub1", 1e-12, &lat_ic, 1e-12, 1e-20);
    check_abs("dc_bjt_gsub3", 1e-12, &lat_ic[..3], 1e-12, 1e-20);
    check_abs("dc_bjt_gsub6", 1e-12, &[], 1e-12, 1e-20);
    // RB/RC/RE at the default reltol: the forward substrate currents carry LTspice's Newton
    // tolerance (1.9e-4 at 1 mA), the gmin-level ones its abstol (ic of q5-q7 at vs = -2.5 V:
    // 1.1e-12·m A)
    check_abs("dc_bjt_gsub2", 3e-4, &[], 1e-12, 1e-11);
    // gmin-only admittances at 1 Hz, Ie of the grounded emitter included
    for d in ["ac_bjt_gsub4", "ac_bjt_gsub5"] {
        check(d, 1e-12, &[]);
    }
}

#[test]
fn dc_sweeps() {
    for d in [
        "dc_dec",
        "dc_oct",
        "dc_lin",
        "dc_down",
        "dc_negstep",
        "dc_frac",
        "dc_end",
        "dc_end2",
        "dc_endb0",
        "dc_endb1",
        "dc_endb2",
        "dc_endb3",
        "dc_endb4",
        "dc_endb5",
        "dc_endb6",
        "dc_zero",
        "dc_op",
        "dc_float",
        "dc_hyst",
    ] {
        check(d, 1e-12, &[]);
    }
    // diode sweeps at the default reltol: LTspice's reported values carry its Newton tolerance
    // (its KCL does not close by up to 5e-4 relative; ours closes)
    // (near-zero currents compared against 1e-6 of the column's peak)
    for d in ["dc_src", "dc_isrc", "dc_wave", "dc_meas"] {
        check_floor(d, 1e-3, &[], 1e-6);
    }
}

/// `.dc` with the control going down through both thresholds of a switch with hysteresis:
/// off below VT-VH, not VT+VH. SW, CSW, a switch that raises its own control, and VSWITCH with
/// VT and VH (LTspice ignores the two there: its deck had the same card as SW). Expected: V1 and
/// the voltage at the last point before and the first after the switching in LTspice 26.2.1.
#[test]
fn dc_down_keeps_the_hysteresis_state() {
    let deck = "* hysteresis switch
V1 c 0 0
V2 a 0 1
R1 a b 1
S1 b 0 c 0 S
R2 a d 1
W1 d 0 V3 W
R3 c e 1k
V3 e 0 0
R4 f 0 1
S2 a f g 0 S
R5 c g 1k
R6 f g 3k
R7 a h 1
S3 h 0 c 0 P
.model S SW(RON=1 ROFF=1e6 VT=3 VH=1)
.model W CSW(RON=1 ROFF=1e6 IT=3m IH=1m)
.model P VSWITCH(RON=1 ROFF=1e6 VT=3 VH=1)
.dc V1 6.01 -2 -0.05
.options plotwinsize=0 numdgt=15
.end
";
    for mode in ["run", "ref", "check"] {
        let r = common::try_run_text("dc_down_hyst", deck, &["--mode", mode]).unwrap();
        let p = &r.plots[0];
        let v1 = common::real(p, "v(c)");
        for (col, on, off) in [
            ("v(b)", (2.01, 0.49999999999975), (1.96, 0.999999)),
            ("v(d)", (2.01, 0.5), (1.96, 0.9999990000010001)),
            (
                "v(f)",
                (2.51, 0.5002512185979252),
                (2.46, 0.0006158454237980107),
            ),
            ("v(h)", (2.01, 0.49999999999975), (1.96, 0.999999)),
        ] {
            let y = common::real(p, col);
            let flips: Vec<usize> = (1..y.len())
                .filter(|&k| (y[k] - y[k - 1]).abs() > 0.2)
                .collect();
            assert_eq!(flips.len(), 1, "{mode} {col}: switches once, {flips:?}");
            for (k, (x, v)) in [(flips[0] - 1, on), (flips[0], off)] {
                assert!((v1[k] - x).abs() < 1e-9, "{mode} {col}: at {}", v1[k]);
                assert!((y[k] - v).abs() < 1e-9, "{mode} {col}: {} {v}", y[k]);
            }
        }
    }
}

/// A SCHMITT keeps its state from point to point of a `.dc` sweep: the input goes down
/// through the band and up again (A1), a feedback resistor moves the threshold (A2), `ic=` counts
/// at the first point only (A3). Expected: V1 at the first point after each change of V(q) in
/// LTspice 26.2.1 (both thresholds inclusive).
#[test]
fn dc_schmitt_keeps_its_state() {
    let deck = "* schmitt
V1 t 0 0
B1 i 0 V=abs(V(t)-10)
A1 i 0 0 0 0 0 q1 0 SCHMITT vt=3 vh=1
R1 q1 0 1k
R3 t j 1k
R4 j q2 10k
A2 j 0 0 0 0 0 q2 0 SCHMITT vt=3 vh=1 vhigh=5
R2 q2 0 1k
A3 i 0 0 0 0 0 q3 0 SCHMITT vt=3 vh=1 ic=1
R5 q3 0 1k
.dc V1 LIST
.options plotwinsize=0 numdgt=15
.end
";
    for (range, want) in [
        ("0 20 0.5", [&[8.0, 14.0][..], &[4.5], &[8.0, 14.0]]),
        ("20 0 -0.5", [&[12.0, 6.0][..], &[1.5], &[12.0, 6.0]]),
    ] {
        for mode in ["run", "ref", "check"] {
            let deck = deck.replace("LIST", range);
            let r = common::try_run_text("dc_schmitt", &deck, &["--mode", mode]).unwrap();
            let p = &r.plots[0];
            let v1 = common::real(p, "v(t)");
            for (col, want) in ["v(q1)", "v(q2)", "v(q3)"].iter().zip(want) {
                let y = common::real(p, col);
                let flips: Vec<f64> = (1..y.len())
                    .filter(|&k| (y[k] - y[k - 1]).abs() > 0.5)
                    .map(|k| v1[k])
                    .collect();
                assert_eq!(flips, want, "{mode} {range} {col}");
            }
        }
    }
}

/// A `.dc temp` sweep keeps the states of SW, CSW and SCHMITT from temperature to
/// temperature; the next value of an outer source and `.step temp` start anew. Expected: the
/// first temperature after each change in LTspice 26.2.1 (control 0.1 V/C, band 2 to 4 V).
#[test]
fn dc_temp_keeps_the_hysteresis_state() {
    let deck = "* hysteresis switch over temperature
I1 0 c 1m
R3 c 0 2.7k tc=0.037037037037037035
E1 g 0 c 0 1
R4 g h 1k
V3 h 0 0
V2 a 0 1
R1 a q1 1
S1 q1 0 c 0 S
R2 a q2 1
W1 q2 0 V3 W
A1 c 0 0 0 0 0 q3 0 SCHMITT vt=3 vh=1
R5 q3 0 1k
V4 u 0 0
R6 u 0 1k
.model S SW(Ron=1 Roff=1e9 Vt=3 Vh=1)
.model W CSW(Ron=1 Roff=1e9 It=3m Ih=1m)
.options plotwinsize=0 numdgt=15
";
    let flips = |x: &[f64], y: &[f64]| -> Vec<f64> {
        (1..y.len())
            .filter(|&k| (y[k] - y[k - 1]).abs() > 0.2)
            .map(|k| x[k])
            .collect()
    };
    for (card, want) in [
        (".dc temp 56 6 -2.5", [18.5; 3]),
        (".dc temp 6 56 2.5", [41.0; 3]),
        (".dc temp 56 6 -2.5 V4 0 1 1", [18.5; 3]),
    ] {
        let text = format!("{deck}{card}\n.end\n");
        for args in [
            ["--mode", "run"],
            ["--mode", "ref"],
            ["--mode", "check"],
            ["--jobs", "4"],
        ] {
            let r = common::try_run_text("dc_temp_hyst", &text, &args).unwrap();
            assert_eq!(r.plots.len(), if card.contains("V4") { 2 } else { 1 });
            for p in &r.plots {
                for (col, want) in ["v(q1)", "v(q2)", "v(q3)"].iter().zip(want) {
                    let got = flips(common::real(p, "temperature"), common::real(p, col));
                    assert_eq!(got, [want], "{args:?} {card} {col}");
                }
            }
        }
    }
    // the control falls with the temperature: a kept state would hold down to 2 V (41 C)
    let deck = deck.replace(
        "2.7k tc=0.037037037037037035",
        "3.3k tc=-0.030303030303030304",
    );
    let text = format!("{deck}.op\n.step temp 6 56 2.5\n.end\n");
    let r = common::try_run_text("st_temp_hyst", &text, &[]).unwrap();
    let temps: Vec<f64> = (0..21).map(|k| 6.0 + 2.5 * f64::from(k)).collect();
    for col in ["v(q1)", "v(q2)", "v(q3)"] {
        let y: Vec<f64> = (r.plots.iter())
            .flat_map(|p| common::real(p, col).iter().copied())
            .collect();
        assert_eq!(flips(&temps, &y), [21.0], ".step temp {col}");
    }
}

/// Nested `.dc` (probes dc_nest1..3): the outer levels run as step points setting the source
/// value (`fs_front::step` docs): the data of every point, LTspice's `.step` lines (the second
/// level fastest, a descending outer level kept in order, `.dc` levels faster than `.step`
/// cards) and one `.meas` row per point.
#[test]
fn dc_nested_as_steps() {
    // (I(V2) is exactly 0 in LTspice at some points, ours 3e-20: floor 1e-6 of the peak)
    check_floor("dc_nest", 1e-9, &[], 1e-6);
    for d in ["dc_nest1", "dc_nest2", "dc_nest3"] {
        check_floor(d, 1e-3, &[], 1e-6);
    }
    let steps = |d: &str| -> Vec<String> {
        let (_, log) = run_log(d, "run").unwrap_or_else(|e| panic!("{d}: {e:?}"));
        log.lines()
            .filter(|l| l.starts_with(".step "))
            .map(str::to_string)
            .collect()
    };
    assert_eq!(
        steps("dc_nest1"),
        [".step v2=0", ".step v2=0.5", ".step v2=1"]
    );
    assert_eq!(
        steps("dc_nest2"),
        [
            ".step v2=2 i1=0.001",
            ".step v2=1.5 i1=0.001",
            ".step v2=1 i1=0.001",
            ".step v2=2 i1=0.002",
            ".step v2=1.5 i1=0.002",
            ".step v2=1 i1=0.002",
        ]
    );
    assert_eq!(
        steps("dc_nest3"),
        [
            ".step v2=0 rr=1000",
            ".step v2=1 rr=1000",
            ".step v2=0 rr=2000",
            ".step v2=1 rr=2000",
        ]
    );
    // LTspice: imax 0.00133732, 0.00084911, 0.000370545 (6 digits)
    let (_, log) = run_log("dc_nest1", "run").unwrap();
    let rows: Vec<f64> = log
        .lines()
        .skip_while(|l| !l.starts_with("Measurement: imax"))
        .skip(2)
        .take(3)
        .map(|l| l.split_whitespace().nth(1).unwrap().parse().unwrap())
        .collect();
    for (o, lt) in rows.iter().zip([0.00133732, 0.00084911, 0.000370545]) {
        // the diode at the default reltol, as the data above
        assert!((o - lt).abs() <= 1e-3 * lt, "imax {o} vs LTspice {lt}");
    }
    assert_eq!(rows.len(), 3);
}

/// Nested `.dc` with an explicit `.options plotwinsize=W` (probes dc_nestw1..5;
/// `fs_front::step::nested_dc_drop`): an inner sweep of `N` points with `(N - 1) % W == 0`
/// (W = 0 counts as 300) drops the first inner point of every outer point after the first, in
/// the raw file and for `.meas`; W = 1000 with N = 101 and no plotwinsize option keep every
/// point (the point counts come from the fixtures).
#[test]
fn dc_nested_plotwinsize() {
    for d in [
        "dc_nestw1",
        "dc_nestw2",
        "dc_nestw3",
        "dc_nestw4",
        "dc_nestw5",
    ] {
        check(d, 1e-12, &[]);
    }
    // LTspice: np 0.3 FROM 0, then 0.299 FROM 0.001 (the dropped point is not measured)
    let (_, log) = run_log("dc_nestw1", "run").unwrap();
    let rows: Vec<Vec<String>> = log
        .lines()
        .skip_while(|l| !l.starts_with("Measurement: np"))
        .skip(2)
        .take(2)
        .map(|l| l.split_whitespace().map(str::to_string).collect())
        .collect();
    assert_eq!(rows.len(), 2, "{log}");
    assert_eq!(rows[0][1..3], ["0.3", "0"], "{log}");
    assert_eq!(rows[1][1..3], ["0.299", "0.001"], "{log}");
}

#[test]
fn tf_transfer_functions() {
    for d in ["tf_v", "tf_i", "tf_ir", "tf_lap"] {
        check(d, 1e-7, &[]);
    }
    // OP of a diode at the default reltol (LTspice's linearization point)
    check("tf_diff", 1e-6, &[]);
}

#[test]
fn laplace_pole_at_dc_and_capacitor_parasitics() {
    // H(s) with a pole at s = 0 in an AC-only deck: H(jw) directly
    check("ac_lap0", 1e-12, &[]);
    // LTspice's minimum Cpar = 1e-6 C with Lser (the voltages; I(C) of a capacitor with series
    // parasitics is LTspice's whole-element current: open). Near the series resonance of C2
    // the impedance differs by 1e-6 relative (LTspice's exact parasitic topology: open).
    let skip = ["i(c1)", "i(c2)", "i(c3)", "i(c4)", "i(c5)", "i(c6)"];
    check_floor("cpar_lser", 2e-4, &skip, 1e-12);
    // inductors coupled by K have Rser = 0
    // (v(b) is LTspice's roundoff -5.6e-17 against our 0)
    check("k_op", 1e-11, &["v(b)"]);
}

/// non-rational Laplace H(s) (`exp(-s*T)`, `sqrt`, `ln`, `cosh`, `tanh`, `log10`,
/// fractional powers) evaluated directly at s = jω in `.ac`, `H(0)` times the input at the OP
/// (LTspice 17.2.4 fixtures `ac_lap_nr`, `ac_lap_nr_op`).
#[test]
fn laplace_non_rational_in_ac_and_op() {
    check("ac_lap_nr", 1e-12, &[]);
    check("ac_lap_nr_op", 1e-12, &[]);
}

/// H(0) not finite (`1/sqrt(s)`): AC as LTspice 17.2.4 (fixture `ac_lap_nr_inf`)
/// the DC/OP contribution 0 as LTspice ("Trouble evaluating Laplacian at DC."), but
/// never silent: a WARNING `lt:laplace:dc-trouble` naming the instance in the `.log` and on
/// stderr. `1/(1+ln(s))` has a finite H(0) (-0) and no warning (LTspice: no message either).
#[test]
fn laplace_non_rational_dc_trouble_warns() {
    check("ac_lap_nr_inf", 1e-12, &[]);
    let dir = std::env::temp_dir().join(format!("fs-e2e-ac-lapinf-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("inf.net");
    std::fs::write(
        &deck,
        "* inf\nV1 a 0 0.5\nE1 b 0 a 0 Laplace=1/sqrt(s/1e3)\nR1 b 0 1k\n\
         E2 c 0 a 0 Laplace=1/(1+ln(s/1e3))\nR2 c 0 1k\n.op\n.end\n",
    )
    .unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{err}");
    let log = fs_out::log::decode_log(&std::fs::read(deck.with_extension("log")).unwrap());
    std::fs::remove_dir_all(&dir).ok();
    for text in [&err, &log] {
        let w: Vec<&str> = text
            .lines()
            .filter(|l| l.contains("lt:laplace:dc-trouble"))
            .collect();
        assert_eq!(w.len(), 1, "{text}");
        let l = w[0].to_ascii_lowercase();
        assert!(
            l.contains("warning: device lt:laplace:dc-trouble"),
            "{text}"
        );
        assert!(l.contains("e1") && !l.contains("e2"), "{text}");
        assert!(l.contains("not finite") && l.contains("set to 0"), "{text}");
    }
    // the OP: v(b) = 0 (H(0) not finite), v(c) = -0 * 0.5
    let op = |n: &str| -> f64 {
        log.lines()
            .find_map(|l| {
                let mut t = l.split_whitespace();
                (t.next()? == n).then(|| t.next()?.parse().ok())?
            })
            .unwrap_or_else(|| panic!("{n} not in {log}"))
    };
    assert_eq!(op("V(b)"), 0.0, "{log}");
    assert_eq!(op("V(c)"), 0.0, "{log}");
    assert_eq!(op("V(a)"), 0.5, "{log}");
}

/// `.tran` with a non-rational Laplace H(s) is a loud decline (delays run: `e2e_lap_delay`).
#[test]
fn laplace_non_rational_tran_declines() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-ac-lapnr-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("nr.net");
    std::fs::write(
        &deck,
        "* nr\nV1 a 0 1\nE1 b 0 a 0 Laplace=sqrt(s*1u)\nR1 b 0 1k\n.tran 1u\n.end\n",
    )
    .unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    std::fs::remove_dir_all(&dir).ok();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{err}");
    assert!(
        err.contains("lt:laplace:non-rational") && err.contains("not in .tran"),
        "{err}"
    );
}

/// stage 2: `.meas dc` on a `.dc temp` sweep measures on the temperature axis (deck
/// `rs4_dtlist` plus two cards; the values are the LTspice fixture's v(b) at 27 degC and its
/// largest v(b), at 0 degC, within LTspice's Newton tolerance).
#[test]
fn dc_temp_meas_on_the_temperature_axis() {
    let Some((names, rows)) = fixture("rs4_dtlist") else {
        eprintln!("skip: fixtures not present");
        return;
    };
    let vb = names.iter().position(|n| n == "v(b)").expect("v(b)");
    let at = |t: f64| rows.iter().find(|r| r[0].0 == t).expect("row")[vb].0;
    let src = std::fs::read_to_string(root().join("tests/decks/devprobe/rs4_dtlist.net")).unwrap();
    let text = src.replace(
        ".end",
        ".meas dc vb27 find v(b) at=27\n.meas dc vbmax max v(b)\n.end",
    );
    let dir = std::env::temp_dir().join(format!("fs-e2e-ac-dtmeas-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("dtmeas.net");
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .arg("--no-raw")
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log = fs_out::log::decode_log(&std::fs::read(deck.with_extension("log")).unwrap());
    std::fs::remove_dir_all(&dir).ok();
    for (name, lt) in [("vb27", at(27.0)), ("vbmax", at(0.0))] {
        let v = meas_value(&log, name);
        assert!(
            (v - lt).abs() <= 1e-3 * lt.abs(),
            "{name}: {v} vs LTspice {lt}\n{log}"
        );
    }
}

/// `name: ...=<value> ...` of a `.meas` line.
fn meas_value(log: &str, name: &str) -> f64 {
    let l = log
        .lines()
        .find(|l| l.starts_with(&format!("{name}:")))
        .unwrap_or_else(|| panic!("no .meas {name}"));
    let v = l
        .split('=')
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    v.parse().unwrap()
}

#[test]
fn automatic_cpar_in_the_transient() {
    // LTspice: Lser without Cpar gets Cpar = 1e-6 C (cpar_t_lser == cpar_t_min in its .meas);
    // an explicit Cpar is kept even below that (cpar_t_low differs)
    let mut v = Vec::new();
    for d in ["cpar_t_lser", "cpar_t_min", "cpar_t_low", "cpar_t_high"] {
        let (_, log) = run_log(d, "run").unwrap_or_else(|e| panic!("{d}: {e:?}"));
        let p = root().join(format!("tests/fixtures/ltspice/ac/{d}.json"));
        let lt = fs_spec::read_test_input(p).map(|t| {
            let j: serde_json::Value = serde_json::from_str(&t).unwrap();
            let lines: Vec<String> = j["log"]
                .as_array()
                .unwrap()
                .iter()
                .map(|l| l.as_str().unwrap().to_string())
                .collect();
            meas_value(&lines.join("\n"), "vmax")
        });
        let ours = meas_value(&log, "vmax");
        if let Some(lt) = lt {
            assert!(
                (ours - lt).abs() <= 2e-3 * lt.abs(),
                "{d}: vmax {ours} vs LTspice {lt}"
            );
        }
        v.push(ours);
    }
    assert!(
        (v[0] - v[1]).abs() <= 1e-9 * v[0].abs(),
        "auto Cpar = explicit 1e-6 C"
    );
    assert!((v[0] - v[2]).abs() > 1e-4, "explicit low Cpar kept");
}

#[test]
fn meas_complex_formats() {
    // `.options meascplxfmt`: the `.meas` lines exactly as LTspice prints them
    for f in ["cartesian", "polar", "bode"] {
        let name = format!("cfmt_{f}");
        let Some((_, log)) = run_log(&name, "run").ok() else {
            panic!("{name} failed");
        };
        let p = root().join(format!("tests/fixtures/ltspice/ac/{name}.json"));
        let Ok(text) = std::fs::read_to_string(p) else {
            eprintln!("skip {name}: fixtures not present");
            return;
        };
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let lt: Vec<&str> = v["log"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l.as_str().unwrap())
            .filter(|l| l.contains(": "))
            .filter(|l| !l.starts_with("Maximum"))
            .collect();
        for l in lt {
            // the two .meas lines whose interpolation LTspice does differently (m1, mx) are
            // compared by value elsewhere; the format is what this test checks
            let name_part = l.split(':').next().unwrap();
            let ours = log
                .lines()
                .find(|x| x.starts_with(&format!("{name_part}:")))
                .unwrap_or_else(|| panic!("{name}: no line {name_part}"));
            if ["m1", "mx", "w1"].contains(&name_part) {
                assert_eq!(
                    ours.matches(',').count(),
                    l.matches(',').count(),
                    "{name}: {l}"
                );
                continue;
            }
            assert_eq!(ours.trim_end(), l.trim_end(), "{name}");
        }
    }
}

#[test]
fn analysis_declines_are_ltspices() {
    // .tran + .ac: LTspice "Previous analysis already found"
    assert_eq!(run("ac_multi", "run").unwrap_err().0, 3);
    // A non-ascending `.dc` list (LTspice mangles its order), `.dc list V1` and a
    // `param` level after the first (LTspice syntax errors) decline
    for d in ["dc_list", "dc_list2", "rs4_dl5r", "rs4_dpnest"] {
        assert_eq!(run(d, "run").unwrap_err().0, 3, "{d}");
    }
}

/// (LTspice 17.2.4 probes `devprobe/rs4_*`): `.dc` list levels (ascending,
/// as given; raw flag `linear`), `.dc param X` (a stepped `.op`: plot `Operating Point`, first
/// column `x`, also inner to an outer source level) and an outer `temp` level (`.step temp`).
/// stage 2: a single or inner `temp` level (`rs4_dtdec`, `rs4_dtfirst` inner to an outer
/// V1 level, `rs4_dtlist`, `rs4_dtneg` descending through negative temperatures, `dc_temp`):
/// one `DC transfer characteristic` plot on the axis `temperature` per outer point.
#[test]
fn dc_list_param_temp_levels() {
    let lt_flags = |name: &str| -> Option<(String, String)> {
        let p = root().join(format!(
            "tests/fixtures/ltspice/{}/{name}.json",
            dir_of(name)
        ));
        fs_spec::parse_test_input(p, |s| {
            let v: serde_json::Value = serde_json::from_str(s).ok()?;
            Some((
                v["plot"].as_str()?.to_string(),
                v["flags"].as_str()?.to_string(),
            ))
        })
    };
    for d in [
        "rs4_dl1",
        "rs4_dl2",
        "rs4_dl5",
        "rs4_dlin2",
        "rs4_dlnest",
        "rs4_dpdec",
        "rs4_dplist",
        "rs4_dpfirst",
        "rs4_dtnest",
        "dc_param",
        "rs4_dtdec",
        "rs4_dtfirst",
        "rs4_dtlist",
        "rs4_dtneg",
        "dc_temp",
    ] {
        // the axis, point counts and columns exactly; values within LTspice's Newton tolerance
        // at the default reltol (its diode voltage stops 2.5e-4 short at 0.66 V, i.e. 0.4 %
        // in a 2 uA diode current, `rs4_dlin2`). LTspice's KCL does not close at
        // `rs4_dtnest` point 1 (v(b) = v(a) = 0.5 exactly, i(r1) 5e-13 against its own i(d1)
        // 1.81e-7; ours closes, i(r1) = i(d1) = 1.81e-7): i(r1) not compared there
        let skip: &[&str] = if d == "rs4_dtnest" { &["i(r1)"] } else { &[] };
        check_floor(d, 1e-2, skip, 1e-6);
        if let Some((plot, flags)) = lt_flags(d) {
            let rf = fs_out::raw::read_raw(&run(d, "run").unwrap()).unwrap();
            let h = &rf.header;
            assert_eq!(h.plotname, plot, "{d}");
            let has = |w: &str| flags.split_whitespace().any(|f| f == w);
            let ours = [h.forward, h.linear, h.log, h.reverse, h.stepped];
            let mut lt = ["forward", "linear", "log", "reverse", "stepped"].map(has);
            // the raw reader's `forward` means "swept": a `reverse` sweep is written with the
            // `reverse` word alone (LTspice `rs4_dtneg`), which `read_raw` reads as forward too
            lt[0] |= lt[3];
            assert_eq!(
                ours, lt,
                "{d}: forward/linear/log/reverse/stepped ({flags})"
            );
        }
    }
    let steps = |d: &str| -> Vec<String> {
        let (_, log) = run_log(d, "run").unwrap_or_else(|e| panic!("{d}: {e:?}"));
        log.lines()
            .filter(|l| l.starts_with(".step "))
            .map(str::to_string)
            .collect()
    };
    assert_eq!(
        steps("rs4_dtnest"),
        [".step temp=0", ".step temp=25", ".step temp=50"]
    );
    assert_eq!(
        steps("rs4_dlnest"),
        [".step v2=10", ".step v2=20", ".step v2=30"]
    );
    // an inner `temp` level is the plot's axis, not a `.step` (LTspice's log names the outer
    // levels only)
    assert_eq!(
        steps("rs4_dtfirst"),
        [".step v1=0", ".step v1=0.5", ".step v1=1"]
    );
    assert!(steps("rs4_dtdec").is_empty());
    // the temperature axis with its sign: `check_floor` compares |axis| because older fixture
    // conversions dropped the sign of real axes (`ac/dc_temp`: -40 and -15 appear as 40 and
    // 15 while v(b) follows -40/-15 degC); the rs4 probes keep it, so the signed
    // axis is checked against them
    for d in ["rs4_dtneg", "rs4_dtlist"] {
        let Some((_, rows)) = fixture(d) else {
            continue;
        };
        let rf = fs_out::raw::read_raw(&run(d, "run").unwrap()).unwrap();
        let p = &rf.plots[0];
        assert_eq!(p.names[0].to_lowercase(), "temperature", "{d}");
        let ax: Vec<f64> = (0..p.cols[0].len())
            .map(|k| value(&p.cols[0], k).0)
            .collect();
        let lt: Vec<f64> = rows.iter().map(|r| r[0].0).collect();
        assert_eq!(ax, lt, "{d}: signed temperature axis");
    }
}

/// D4: `--stats` counted only transient points, so a `.ac`/`.dc` deck reported
/// `points` 0 (a Tier-1 `.ac + .step` deck: 0 against LTspice's raw `No. Points`). The sweep
/// analyses report their sweep points, summed over `.step`: the LTspice fixture's row count.
#[test]
fn sweep_stats_count_ltspice_points() {
    for name in ["ac_step", "ac_dec", "dc_src"] {
        let Some((_, lt)) = fixture(name) else {
            eprintln!("skip {name}: fixtures not present");
            continue;
        };
        let src = root().join(format!("tests/decks/ac/{name}.net"));
        let dir = std::env::temp_dir().join(format!("fs-e2e-ac-d4-{name}-{}", common::tmp_tag()));
        std::fs::create_dir_all(&dir).unwrap();
        let deck = dir.join(format!("{name}.net"));
        std::fs::copy(&src, &deck).unwrap();
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("-b")
            .arg(&deck)
            .args(["--stats", "--no-raw"])
            .output_timeout()
            .expect("spawn fastspice");
        assert!(
            out.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = std::fs::read_to_string(deck.with_extension("stats.json")).expect("stats");
        std::fs::remove_dir_all(&dir).ok();
        let v: serde_json::Value = serde_json::from_str(&text).expect("stats json");
        assert_eq!(
            v["points"].as_u64(),
            Some(lt.len() as u64),
            "{name}: {text}"
        );
        assert_eq!(v["points"], v["rows"], "{name}");
    }
}

/// The instance names of the NOTICE line with `key` (None: no such line).
fn notice_names(log: &str, key: &str) -> Option<Vec<String>> {
    let line = log.lines().find(|l| l.contains(key))?;
    assert!(line.starts_with("NOTICE: "), "{line}");
    let on = line.rsplit(" on ").next().unwrap_or("");
    Some(on.split(", ").map(|n| n.trim().to_string()).collect())
}

/// an expression slope at a base of exactly 0 with exponent in (0, 1)
/// (pwrs/pwr/sqrt). Where the composed slope has no resolvable finite limit (B1, C1: the bare
/// infinite slope; B4: sqrt, a one-sided domain) it is used as 0 like LTspice 17.2.4 (fixture)
/// with the NOTICE zero-power-slope. L1's flux 1u*pwrs(tanh(pwrs(x,0.5)),2) has the limit
/// slope 1u (L = 1 uH; NOTICE zero-power-limit; LTspice uses 0, so the L1 branch columns are
/// checked against the analytic value instead of the fixture). pwrs(x, 1) has its exact slope
/// 1 at x = 0 (B2: V(o2) = -1; LTspice 0, skipped likewise). Not B3 (off zero).
#[test]
fn ac_zero_power_slope_notice() {
    let (raw, log) = run_log("ac_zpow", "run").unwrap_or_else(|e| panic!("ac_zpow: {e:?}"));
    let zero = notice_names(&log, "lt:expr:zero-power-slope")
        .unwrap_or_else(|| panic!("ac_zpow: no zero-power-slope notice in {log}"));
    let lim = notice_names(&log, "lt:expr:zero-power-limit")
        .unwrap_or_else(|| panic!("ac_zpow: no zero-power-limit notice in {log}"));
    let mut zero_s: Vec<&str> = zero.iter().map(String::as_str).collect();
    zero_s.sort_unstable();
    assert_eq!(zero_s, ["b1", "b4", "c1"], "{log}");
    assert_eq!(lim, ["l1"], "{log}");
    let rf = fs_out::raw::read_raw(&raw).expect("raw readable");
    let p0 = &rf.plots[0];
    let col = |n: &str| {
        let k = p0
            .names
            .iter()
            .position(|m| m.eq_ignore_ascii_case(n))
            .unwrap_or_else(|| panic!("{n}"));
        value(&p0.cols[k], 0)
    };
    assert_eq!(col("v(o2)"), (-1.0, 0.0), "pwrs(x,1) slope at 0");
    // V(a) = jwL / (1 + jwL), L = 1 uH, f = 100 kHz
    let w = 2.0 * std::f64::consts::PI * 1e5 * 1e-6;
    let d = 1.0 + w * w;
    let (re, im) = col("v(a)");
    assert!(
        (re - w * w / d).abs() <= 2e-6 * (w * w / d) && (im - w / d).abs() <= 2e-6 * (w / d),
        "v(a) {re} {im}"
    );
    check(
        "ac_zpow",
        1e-12,
        &["v(o2)", "i(b2)", "i(r2)", "v(a)", "i(l1)", "i(rf)", "i(vf)"],
    );
}

/// The small-signal slope through a singular power root resolved as a limit, against
/// the analytic values (deck ac_zpowlim: a flux inductor, a charge capacitor, B I= and V=
/// sources, each of the shape Y0*S*pwrs(tanh(pwrs(x/S, a)), 1/a) with slope Y0 at x = 0; one
/// pair of variables with the base V(p)-V(q) at V(p) = V(q) = 2). T0 and T1 raws are
/// identical and check mode (T0 == T1 == T2) passes.
#[test]
fn ac_zero_power_limit_analytic() {
    let name = "ac_zpowlim";
    let (raw, log) = run_log(name, "run").unwrap_or_else(|e| panic!("{name}: {e:?}"));
    let mut lim = notice_names(&log, "lt:expr:zero-power-limit")
        .unwrap_or_else(|| panic!("{name}: no zero-power-limit notice in {log}"));
    lim.sort_unstable();
    assert_eq!(lim, ["b1", "b2", "b3", "c1", "l1"], "{log}");
    assert!(!log.contains("lt:expr:zero-power-slope"), "{log}");
    assert!(
        undated(run(name, "ref").unwrap_or_else(|e| panic!("{name} ref: {e:?}")))
            == undated(raw.clone()),
        "{name}: T0 and T1 raw files differ"
    );
    run(name, "check").unwrap_or_else(|e| panic!("{name} check: {e:?}"));
    let rf = fs_out::raw::read_raw(&raw).expect("raw readable");
    let p0 = &rf.plots[0];
    let col = |n: &str, k: usize| {
        let c = p0
            .names
            .iter()
            .position(|m| m.eq_ignore_ascii_case(n))
            .unwrap_or_else(|| panic!("{n}"));
        value(&p0.cols[c], k)
    };
    let near = |got: (f64, f64), want: (f64, f64), what: &str| {
        let e = mag((got.0 - want.0, got.1 - want.1));
        let m = mag(want);
        assert!(e <= 2e-6 * m, "{what}: {got:?} vs {want:?}");
    };
    // frequency points of the .ac list
    for (k, f) in [1e3, 15915.494309189535, 1e6].into_iter().enumerate() {
        let w = 2.0 * std::f64::consts::PI * f;
        // L1 = 10 uH behind 1 ohm: V(a) = jwL / (1 + jwL)
        let wl = w * 10e-6;
        let d = 1.0 + wl * wl;
        near(
            col("v(a)", k),
            (wl * wl / d, wl / d),
            &format!("v(a) at {f}"),
        );
        // C1 = 10 nF behind 1 ohm: V(c) = 1 / (1 + jwC)
        let wc = w * 10e-9;
        let d = 1.0 + wc * wc;
        near(col("v(c)", k), (1.0 / d, -wc / d), &format!("v(c) at {f}"));
        // B1 I = 2 * ... (slope 2 S) into 1 ohm: V(o1) = -2
        near(col("v(o1)", k), (-2.0, 0.0), "v(o1)");
        // B2 V = 3 * ... : V(o2) = 3
        near(col("v(o2)", k), (3.0, 0.0), "v(o2)");
        // B3 I = 0.5 * ...(V(p) - V(q)) into 1 ohm, V(p) AC 1, V(q) DC only: V(o3) = -0.5
        near(col("v(o3)", k), (-0.5, 0.0), "v(o3)");
    }
}
