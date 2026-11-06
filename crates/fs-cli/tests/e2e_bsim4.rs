//! BSIM4 end to end: `fastspice -b --mode check` (T0 and T1 in
//! lockstep, bitwise) on the LTspice probe decks `tests/decks/devprobe/bsim4_*` (synthetic
//! cards, generator gen_bsim4.py) against the LTspice 17.2.4 fixtures.
//!
//! The DC probes use LTspice features fastspice declines today (nested `.dc`, `.step` of a
//! source). The harness rewrites them into the equivalent single `.dc` plus `.step param`
//! cards and matches rows by their sweep values (v(g), v(d), v(b), and the `.step temp` block),
//! so the comparison does not depend on the step order.

mod common;

use common::*;

/// The rewrite: `.dc A a1 a2 a3 B b1 b2 b3` -> `.dc A a1 a2 a3` + `.step param fsdc2 b1 b2 b3`
/// (B's DC value `{fsdc2}`), and `.step <source> list ...` -> `.step param fsstep list ...`
/// (the source's DC value `{fsstep}`). The `.dc` card's step card comes first. `.save` cards
/// are dropped.
fn rewrite(text: String) -> String {
    let words = |l: &str| -> Vec<String> { l.split_whitespace().map(|w| w.to_string()).collect() };
    let lc = |s: &str| s.to_ascii_lowercase();
    let mut subst: Vec<(String, &str)> = Vec::new();
    let mut dc_step = None;
    let mut src_step = None;
    for l in text.lines() {
        let w = words(l);
        if w.len() == 9 && lc(&w[0]) == ".dc" {
            subst.push((lc(&w[5]), "fsdc2"));
            dc_step = Some(format!(".step param fsdc2 {} {} {}", w[6], w[7], w[8]));
        }
        if w.len() > 3 && lc(&w[0]) == ".step" && lc(&w[1]).starts_with('v') && lc(&w[2]) == "list"
        {
            subst.push((lc(&w[1]), "fsstep"));
            src_step = Some(format!(".step param fsstep {}", w[2..].join(" ")));
        }
    }
    let mut out = String::new();
    for (k, l) in text.lines().enumerate() {
        let w = words(l);
        let is = |c: &str| !w.is_empty() && lc(&w[0]) == c;
        if k > 0 && w.len() == 4 {
            if let Some((_, p)) = subst.iter().find(|(s, _)| *s == lc(&w[0])) {
                out += &format!("{} {} {} {{{p}}}\n.param {p}=0\n", w[0], w[1], w[2]);
                continue;
            }
        }
        if is(".dc") && w.len() == 9 {
            out += &format!("{}\n", w[..5].join(" "));
            out += &format!("{}\n", dc_step.as_ref().unwrap());
            if let Some(s) = &src_step {
                out += &format!("{s}\n");
            }
            continue;
        }
        if is(".step") && w.len() > 1 && subst.iter().any(|(s, _)| *s == lc(&w[1])) {
            continue;
        }
        // `.save Id(m1)` is not understood by fastspice's front end yet (warning, and the
        // run then saves only the understood items); without `.save` everything is saved
        if is(".save") {
            continue;
        }
        out += l;
        out += "\n";
    }
    out
}

/// `.step temp list` values in the deck (1 without).
fn temp_blocks(text: &str) -> usize {
    text.lines()
        .find_map(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            (w.len() > 3 && w[0].eq_ignore_ascii_case(".step") && w[1].eq_ignore_ascii_case("temp"))
                .then(|| w.len() - 3)
        })
        .unwrap_or(1)
}

/// The fixture log's `.step a=1 b=2` lines: per block, (lower-case name, value).
fn step_lines(name: &str) -> Vec<Vec<(String, f64)>> {
    let p = root().join(format!("tests/fixtures/ltspice/devprobe/{name}.json"));
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
    v["log"]
        .as_array()
        .map(|l| {
            l.iter()
                .filter_map(|x| x.as_str()?.strip_prefix(".step "))
                .map(|t| {
                    t.split_whitespace()
                        .filter_map(|kv| {
                            let (k, v) = kv.split_once('=')?;
                            Some((
                                k.to_ascii_lowercase(),
                                v.trim_end_matches("°C").parse().ok()?,
                            ))
                        })
                        .collect()
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Row key: the step block and the sweep values (scale column, v(g), v(d), v(b); 0 if absent).
fn key(block: usize, v: [f64; 4]) -> (usize, [i64; 4]) {
    (block, v.map(|x| (x * 1e9).round() as i64))
}

const KEYS: [&str; 3] = ["v(g)", "v(d)", "v(b)"];

/// Every column of a DC probe deck against LTspice; rows matched by sweep values; error
/// relative to max(|LTspice|, floor). Ok(worst error), Err(fastspice's stderr) if the run
/// failed (declined).
fn dc_deck(name: &str) -> Result<Errs, String> {
    let path = root().join(format!("tests/decks/devprobe/{name}.net"));
    let (Ok(text), Some(lt)) = (std::fs::read_to_string(&path), fixture(name)) else {
        eprintln!("skip {name}: deck or fixture not present");
        return Ok(Errs::default());
    };
    let run = try_run_deck_with(name, &["--mode", "check", "--raw-double"], rewrite).unwrap()?;
    let nt = temp_blocks(&text);
    let col = |names: &[String], c: &str| names.iter().position(|n| n.eq_ignore_ascii_case(c));
    let (names, rows) = lt;
    // LTspice's `.step vd=0.05 vb=-0.5` log lines (nested .dc and .step blocks, run order):
    // the value of a swept source whose node voltage the fixture did not save
    let steps: Vec<Vec<(String, f64)>> = step_lines(name);
    let from_step = |c: &str| {
        let src = c.replace(['(', ')'], "");
        (!steps.is_empty() && steps[0].iter().any(|(n, _)| *n == src)).then_some(src)
    };
    // ours: key -> (plot, row)
    let mut ours = std::collections::HashMap::new();
    let per_block = run.plots.len() / nt;
    assert_eq!(
        per_block * nt,
        run.plots.len(),
        "{name}: plots vs temp steps"
    );
    for (k, p) in run.plots.iter().enumerate() {
        let v = |c: &str| col(&p.names, c).map(|_| real(p, &c.to_ascii_lowercase()).to_vec());
        let scale = v(&names[0]).expect("scale column");
        // only the key columns LTspice saved or stepped
        let ks: Vec<Option<Vec<f64>>> = KEYS
            .iter()
            .map(|c| {
                (col(&names, c).is_some() || from_step(c).is_some())
                    .then(|| v(c))
                    .flatten()
            })
            .collect();
        for r in 0..scale.len() {
            let f = |i: usize| ks[i].as_ref().map_or(0.0, |x| x[r]);
            ours.insert(key(k / per_block, [scale[r], f(0), f(1), f(2)]), (k, r));
        }
    }
    let kc: Vec<Option<usize>> = KEYS.iter().map(|c| col(&names, c)).collect();
    let ksrc: Vec<Option<String>> = KEYS.iter().map(|c| from_step(c)).collect();
    let lt_block = rows.len() / nt;
    let st_block = rows.len() / steps.len().max(1);
    assert_eq!(ours.len(), rows.len(), "{name}: row count");
    // per row and instance: the largest |terminal current| LTspice reports (`i?(mN)`)
    let inst_of = |c: &str| c.find('(').map(|i| c[i..].to_string());
    let devmax = |r: &[f64], inst: &str| {
        names
            .iter()
            .enumerate()
            .filter(|(_, n)| n.starts_with('i') && inst_of(n).as_deref() == Some(inst))
            .map(|(j, _)| r[j].abs())
            .fold(0.0f64, fs_spec::fmax)
    };
    let mut errs = Errs::default();
    for (j, c) in names.iter().enumerate().skip(1) {
        let mut worst = (0.0f64, 0usize, 0.0f64);
        let mut worst_lt = 0.0f64;
        let current = c.starts_with('i');
        for (k, r) in rows.iter().enumerate() {
            let f = |i: usize| match (kc[i], &ksrc[i]) {
                (Some(x), _) => r[x],
                (None, Some(src)) => {
                    steps[k / st_block]
                        .iter()
                        .find(|(n, _)| n == src)
                        .unwrap()
                        .1
                }
                _ => 0.0,
            };
            let kk = key(k / lt_block, [r[0], f(0), f(1), f(2)]);
            let Some(&(p, i)) = ours.get(&kk) else {
                panic!("{name}: LTspice row {k} ({kk:?}) has no match in our output");
            };
            let pl = &run.plots[p];
            let Some(cc) = col(&pl.names, c) else {
                panic!("{name}: no column {c} in our output ({:?})", pl.names);
            };
            let o = real(pl, &pl.names[cc].to_ascii_lowercase())[i];
            let d = (o - r[j]).abs();
            let e = d / (1e-6 * r[j].abs() + 1e-15);
            let lt_tol = if current {
                1e-3 * devmax(r, &inst_of(c).unwrap()) + 1e-12
            } else {
                1e-3 * r[j].abs() + 1e-6
            };
            let e_lt = d / lt_tol;
            if e_lt > worst_lt || e_lt.is_nan() {
                worst_lt = e_lt;
            }
            if std::env::var("FS_E2E_DUMP").is_ok_and(|d| d == name) {
                eprintln!("DUMP {name} {c} {k} {o:e} {:e} {:e}", r[j], o - r[j]);
            }
            if e > worst.0 || e.is_nan() {
                worst = (e, k, o);
            }
        }
        eprintln!(
            "{name} {c}: worst {:.2e} at row {} (ours {:e}, LTspice {:e}) lt {worst_lt:.2e}",
            worst.0, worst.1, worst.2, rows[worst.1][j]
        );
        let nan = |x: f64| if x.is_nan() { f64::INFINITY } else { x };
        errs.tight = fs_spec::fmax(errs.tight, nan(worst.0));
        errs.lt = fs_spec::fmax(errs.lt, nan(worst_lt));
    }
    Ok(errs)
}

/// Worst errors of a deck, in units of a tolerance (pass: <= 1).
/// `tight`: |ours - LTspice| / (1e-6 |LTspice| + 1e-15) — identical equations and Newton
/// path; the 1e-15 (A or V) absorbs the rounding of node voltages across the gate and body
/// resistors (random-signed ~1e-17 A in Ig/Ib).
/// `lt`: LTspice's own convergence tolerance (reltol 1e-3 of the device's largest terminal
/// current + abstol 1e-12 A; voltages 1e-3 + 1e-6 V) — two solutions both converged by
/// LTspice's criteria can differ by this much.
#[derive(Default, Clone, Copy, Debug)]
struct Errs {
    tight: f64,
    lt: f64,
}

/// DC probes that run in LTspice, (deck, tight): every deck within LTspice's own tolerance
/// (`Errs::lt`), and the `tight` ones also equal to ~1e-6 (`Errs::tight`). Not tight: nested
/// sweeps rewritten as `.step param` start every point from a different guess (dc_vgs, dc_vds,
/// temp, inst), rdsMod 1 (card c in dc_vds/temp: up to 3e-4 rel in strong
/// inversion, open item) and rbodyMod 2 (node rounding through 1e3 S body
/// conductances).
const DC_DECKS: &[(&str, bool)] = &[
    ("bsim4_ver", true),
    ("bsim4_dc_vgs", false),
    ("bsim4_dc_vds", false),
    ("bsim4_dc_p", true),
    // model-set binning (nb.1, nb.2, ... by lmin/lmax/wmin/wmax)
    ("bsim4_bin", true),
    // binning rule probes (gen_bsim4_bin.py)
    ("bsim4_bb_bsim3", true),
    ("bsim4_bb_bsim3_ref", true),
    ("bsim4_bb_full_name", true),
    ("bsim4_bb_l_eq_100n", true),
    ("bsim4_bb_l_eq_1u", true),
    ("bsim4_bb_l_eq_20u", true),
    ("bsim4_bb_l_eq_40n", true),
    ("bsim4_bb_l_only", true),
    ("bsim4_bb_nf", true),
    ("bsim4_bb_nf1", true),
    ("bsim4_bb_order_fwd", true),
    ("bsim4_bb_order_names", true),
    ("bsim4_bb_overlap", true),
    ("bsim4_bb_plain_and_set", true),
    ("bsim4_bb_plain_last", true),
    ("bsim4_bb_plain_only_miss", true),
    ("bsim4_bb_ref", true),
    ("bsim4_bb_ref2", true),
    ("bsim4_bb_suffix_alpha", true),
    ("bsim4_bb_w_eq_wmax", true),
    ("bsim4_bb_w_eq_wmin", true),
    ("bsim4_bb_xl", true),
    // rdsMod 1, VG 1.0..1.2 V in 5 mV steps (the LTspice Newton-stop question)
    ("bsim4_rds_finestep", false),
    ("bsim4_temp", false),
    ("bsim4_inst", false),
    ("bsim4_warn", true),
    ("bsim4_acc_base", true),
    ("bsim4_acc_bogus", true),
    ("bsim4_acc_capmod1", true),
    ("bsim4_acc_capmod3", true),
    ("bsim4_acc_cvcharge", true),
    ("bsim4_acc_diomod2", true),
    ("bsim4_acc_dtox", true),
    ("bsim4_acc_geomod10", true),
    ("bsim4_acc_gidlmod", true),
    ("bsim4_acc_igcmod2", true),
    ("bsim4_acc_js", true),
    ("bsim4_acc_jts", true),
    ("bsim4_acc_lambda", true),
    ("bsim4_acc_lod", true),
    ("bsim4_acc_mobmod2", true),
    ("bsim4_acc_mobmod3", true),
    ("bsim4_acc_mtrlcompat", true),
    ("bsim4_acc_mtrlmod", true),
    ("bsim4_acc_paramchk0", true),
    ("bsim4_acc_rbodymod2", false),
    ("bsim4_acc_rdsmod1", false),
    ("bsim4_acc_rgatemod3", true),
    ("bsim4_acc_tempeot", true),
    ("bsim4_acc_tempmod1", true),
    ("bsim4_acc_tempmod2", true),
    ("bsim4_acc_wpemod", true),
    ("bsim4_acc_xw", true),
    ("bsim4_chk_nfactor_neg", true),
    ("bsim4_chk_noff_out", true),
    ("bsim4_chk_toxe_thin", true),
    ("bsim4_chk_w0_neg", true),
];

#[test]
fn bsim4_dc_vs_ltspice() {
    let mut bad = Vec::new();
    for &(name, tight) in DC_DECKS {
        let w = dc_deck(name).unwrap_or_else(|e| panic!("{e}"));
        eprintln!("== {name}: {w:?}");
        // two solutions that each stop within LTspice's tolerance of the exact one differ by
        // up to twice that tolerance
        if w.lt > 2.0 || (tight && w.tight > 1.0) {
            bad.push((name, w));
        }
    }
    assert!(bad.is_empty(), "BSIM4 DC beyond tolerance: {bad:?}");
}

/// Decks LTspice refuses (b4check.c fatals, a length outside every bin) are declined, with
/// the same reason; decks with features not ported decline loudly.
#[test]
fn bsim4_declines() {
    for (name, key) in [
        ("bsim4_chk_delta_neg", "lt:model:BSIM4:check:fatal"),
        ("bsim4_chk_lpe0", "lt:model:BSIM4:check:fatal"),
        ("bsim4_chk_ndep_neg", "lt:model:BSIM4:check:fatal"),
        ("bsim4_chk_pclm_neg", "lt:model:BSIM4:check:fatal"),
        ("bsim4_chk_toxe_neg", "lt:model:BSIM4:check:fatal"),
        ("bsim4_chk_toxp_zero", "lt:model:BSIM4:check:fatal"),
        ("bsim4_chk_u0_neg", "lt:model:BSIM4:check:fatal"),
        ("bsim4_bin_out", "lt:model:unresolved"),
        ("bsim4_acc_trnqs", "lt:model:BSIM4:nqs"),
        ("bsim4_acc_acnqs", "lt:model:BSIM4:nqs"),
    ] {
        let Some(r) = try_run_deck_with(name, &["--mode", "check"], rewrite) else {
            continue;
        };
        let e = r
            .err()
            .unwrap_or_else(|| panic!("{name}: expected a decline ({key})"));
        assert!(e.contains(key), "{name}: expected {key}, got:\n{e}");
    }
}

/// Survey (not a gate): every DC probe deck, its outcome (worst error or the decline).
#[test]
#[ignore]
fn bsim4_survey() {
    let dir = root().join("tests/decks/devprobe");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| {
            let n = e.ok()?.file_name().into_string().ok()?;
            (n.starts_with("bsim4_") && n.ends_with(".net"))
                .then(|| n.trim_end_matches(".net").to_string())
        })
        .collect();
    names.sort();
    for n in names {
        if ["bsim4_tran", "bsim4_tran_bc", "bsim4_ac"].contains(&n.as_str())
            || n.starts_with("bsim4_cv")
        {
            continue;
        }
        match std::panic::catch_unwind(|| dc_deck(&n)) {
            Ok(Ok(w)) => eprintln!("SURVEY {n}: tight {:.2e} lt {:.2e}", w.tight, w.lt),
            Ok(Err(e)) => {
                let l: Vec<&str> = e.lines().filter(|l| !l.contains("lt:save")).collect();
                eprintln!("SURVEY {n}: FAILED {}", l.join(" | "));
            }
            Err(_) => eprintln!("SURVEY {n}: PANIC"),
        }
    }
}

/// Transient probes: every LTspice column against ours (linear interpolation at LTspice's
/// time points), worst error as a fraction of the column's span, outside the `skip` windows
/// (input edges and the switching that follows: there the two simulators' time points, not
/// the device, decide the interpolated difference; LTspice takes ~3x fewer points). Returns
/// (column, error).
fn tran_deck(name: &str, skip: &[(f64, f64)]) -> Vec<(String, f64)> {
    let (Some(run), Some((names, rows))) = (
        run_deck_with(name, &["--mode", "check", "--raw-double"], rewrite),
        fixture(name),
    ) else {
        eprintln!("skip {name}: deck or fixture not present");
        return Vec::new();
    };
    let p = &run.plots[0];
    let mut out = Vec::new();
    for (j, c) in names.iter().enumerate().skip(1) {
        let ys = real(p, &c.to_ascii_lowercase());
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for r in &rows {
            lo = fs_spec::fmin(lo, r[j]);
            hi = fs_spec::fmax(hi, r[j]);
        }
        let mut worst = (0.0f64, 0.0);
        for r in &rows {
            if skip.iter().any(|&(a, b)| r[0] >= a && r[0] <= b) {
                continue;
            }
            let e = (interp(p.x(), ys, r[0]) - r[j]).abs() / (hi - lo);
            if e > worst.0 || e.is_nan() {
                worst = (e, r[0]);
            }
        }
        eprintln!(
            "{name} {c}: worst {:.2e} of span at {:e} s",
            worst.0, worst.1
        );
        out.push((c.clone(), worst.0));
    }
    eprintln!(
        "{name} points: ours {}, LTspice {}",
        p.x().len(),
        rows.len()
    );
    out
}

#[test]
fn bsim4_tran_vs_ltspice() {
    // edges: PULSE delay + k*period .. + rise/fall, plus 150 ps of switching
    let win = |t0: f64, tr: f64| (t0, t0 + tr + 150e-12);
    let tran = [
        win(50e-12, 20e-12),
        win(470e-12, 20e-12),
        win(1.05e-9, 20e-12),
        win(1.47e-9, 20e-12),
        win(2.05e-9, 20e-12),
        win(2.47e-9, 20e-12),
    ];
    let bc = [
        win(0.1e-9, 50e-12),
        win(1.15e-9, 50e-12),
        win(2.1e-9, 50e-12),
        win(3.15e-9, 50e-12),
    ];
    let mut bad = Vec::new();
    for (name, skip) in [("bsim4_tran", &tran[..]), ("bsim4_tran_bc", &bc[..])] {
        for (c, e) in tran_deck(name, skip) {
            // node voltages to 0.2 % of their span; terminal currents (capacitive spikes,
            // tiny gate/body currents) to 5 %
            let bound = if c.starts_with('v') { 2e-3 } else { 5e-2 };
            if e > bound || e.is_nan() {
                bad.push((name, c, e));
            }
        }
    }
    assert!(bad.is_empty(), "BSIM4 transient beyond bounds: {bad:?}");
}

/// LTspice complex fixture: column names (lower case) and rows of (re, im).
type AcRows = Vec<Vec<(f64, f64)>>;

fn ac_fixture(name: &str) -> Option<(Vec<String>, AcRows)> {
    let p = root().join(format!("tests/fixtures/ltspice/devprobe/{name}.json"));
    fs_spec::parse_test_input(&p, |s| {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        let names = v["names"]
            .as_array()?
            .iter()
            .map(|n| n.as_str().unwrap().to_lowercase())
            .collect();
        let rows = v["rows"]
            .as_array()?
            .iter()
            .map(|r| {
                r.as_array()
                    .unwrap()
                    .iter()
                    .map(|z| (z[0].as_f64().unwrap(), z[1].as_f64().unwrap()))
                    .collect()
            })
            .collect();
        Some((names, rows))
    })
}

/// Worst AC differences of one deck against LTspice, per column: `tight` = |ours - LT| /
/// (1e-6 |LT| + 1e-18), `lt` = |ours - LT| / (1e-3 max_rows |LT| + 1e-18) (LTspice's reltol on
/// the column's scale). Stepped decks (`.step param`, one frequency) have one plot per step and
/// one fixture row per step; swept decks one plot and one row per frequency.
fn ac_deck(name: &str) -> Option<Vec<(String, f64, f64)>> {
    let (names, rows) = ac_fixture(name)?;
    let run = run_deck_with(name, &["--mode", "check", "--raw-double"], rewrite)?;
    let stepped = run.plots.len() > 1;
    let ours = |row: usize, col: &str| -> (f64, f64) {
        let (p, k) = if stepped {
            (&run.plots[row], 0)
        } else {
            (&run.plots[0], row)
        };
        match p.column(col) {
            Some(fs_out::plot::Column::Complex(v)) => (v[k].re, v[k].im),
            _ => panic!("{name}: no complex column {col}; have {:?}", p.names),
        }
    };
    if stepped {
        assert_eq!(run.plots.len(), rows.len(), "{name}: step count");
    }
    let mut out = Vec::new();
    for (c, col) in names.iter().enumerate().skip(1) {
        let scale = rows.iter().fold(0.0f64, |a, r| {
            fs_spec::fmax(a, fs_libm::hypot(r[c].0, r[c].1))
        });
        let (mut tight, mut lt, mut at) = (0.0f64, 0.0f64, 0);
        for (k, r) in rows.iter().enumerate() {
            let o = ours(k, col);
            let d = fs_libm::hypot(o.0 - r[c].0, o.1 - r[c].1);
            let m = fs_libm::hypot(r[c].0, r[c].1);
            tight = fs_spec::fmax(tight, d / (1e-6 * m + 1e-18));
            if d / (1e-3 * scale + 1e-18) > lt {
                lt = d / (1e-3 * scale + 1e-18);
                at = k;
            }
            assert!(d.is_finite(), "{name}: {col} row {k}: {o:?}");
        }
        eprintln!(
            "   {name} {col} worst row {at} ({:?}): ours {:?} LT {:?}",
            rows[at][0],
            ours(at, col),
            rows[at][c]
        );
        out.push((col.clone(), tight, lt));
    }
    Some(out)
}

/// AC (b4acld.c) against LTspice: common-source stages on cards a/b/c/p (`bsim4_ac`, 1 kHz to
/// 100 GHz) and the C-V probes (`bsim4_cv_*`: AC at w = 1e6 rad/s on gate, drain or bulk over a
/// stepped gate bias; imag(I)/w is the capacitance). Check mode (T0 = T1 bitwise). Every
/// value within 1e-6 relative (or 1e-18 absolute) of LTspice.
#[test]
fn bsim4_ac_vs_ltspice() {
    let mut bad = Vec::new();
    for name in ["bsim4_ac", "bsim4_cv_a", "bsim4_cv_b", "bsim4_cv_c"] {
        let Some(cols) = ac_deck(name) else {
            eprintln!("skip: {name} not present");
            continue;
        };
        for (col, tight, lt) in cols {
            eprintln!("== {name} {col}: tight {tight:.3e} lt {lt:.3e}");
            // measured worst: tight 0.35 (Ig of cv_a m3), lt 9e-6 (Ig of cv_c m5)
            if tight > 1.0 || lt > 2.0 {
                bad.push((name, col, tight));
            }
        }
    }
    assert!(bad.is_empty(), "BSIM4 AC beyond tolerance: {bad:?}");
}

/// bsim4_ac_tied: AC terminal currents with tied terminals (ours only, no LTspice). The slot
/// rows keep tied terminals apart (device.rs), so m1 (s=b on a resistor node) equals m2 (the
/// tie through a 0 V source) in Id, Ig, Is, Ib and its four currents sum to 0; m4 (d=g, s=b=0)
/// equals m5 (ties through 0 V sources) in Id, Ig, Is and Ib (a shared ground node has no
/// cells: its stamp's own slot row, C19b; was NaN). Check mode.
#[test]
fn bsim4_ac_tied_terminals() {
    let Some(run) = run_deck_with(
        "bsim4_ac_tied",
        &["--mode", "check", "--raw-double"],
        rewrite,
    ) else {
        eprintln!("skip: deck not present");
        return;
    };
    let p = &run.plots[0];
    let z = |col: &str| match p.column(col) {
        Some(fs_out::plot::Column::Complex(v)) => (v[0].re, v[0].im),
        _ => panic!("no complex column {col}; have {:?}", p.names),
    };
    // relative to the instance's drain current: Ig and Ib carry ~1e-17 A of OP rounding
    // through the gate/body resistors (the extra 0 V source changes the OP's last bits)
    let id_scale = |m: &str| {
        let v = z(&format!("id({m})"));
        fs_libm::hypot(v.0, v.1)
    };
    let close = |a: (f64, f64), b: (f64, f64), what: &str, m: &str| {
        let e = fs_libm::hypot(a.0 - b.0, a.1 - b.1);
        let s = fs_spec::fmax(fs_libm::hypot(b.0, b.1), id_scale(m));
        eprintln!("{what}: {a:?} vs {b:?} rel {:.2e}", e / s);
        assert!(e <= 1e-9 * s, "{what}: {a:?} vs {b:?}");
    };
    for t in ["id", "ig", "is", "ib"] {
        close(
            z(&format!("{t}(m1)")),
            z(&format!("{t}(m2)")),
            &format!("{t} m1/m2"),
            "m2",
        );
    }
    let sum = ["id", "ig", "is", "ib"].iter().fold((0.0, 0.0), |a, t| {
        let v = z(&format!("{t}(m1)"));
        (a.0 + v.0, a.1 + v.1)
    });
    let scale = fs_libm::hypot(z("id(m1)").0, z("id(m1)").1);
    assert!(
        fs_libm::hypot(sum.0, sum.1) <= 1e-9 * scale,
        "KCL m1: {sum:?} (|Id| {scale:e})"
    );
    // C19b: Is and Ib of m4 (s = b = 0) are the slot rows of its own small-signal stamp (were
    // NaN), equal to m5's through the 0 V sources (rgatemod=1, rbodymod=1: behind RG and the
    // body network)
    for t in ["id", "ig", "is", "ib"] {
        close(
            z(&format!("{t}(m4)")),
            z(&format!("{t}(m5)")),
            &format!("{t} m4/m5"),
            "m5",
        );
    }
}
