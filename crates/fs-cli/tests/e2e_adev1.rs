//! Analog special-function A-devices end to end:
//! VARISTOR, SAMPLEHOLD, MODULATOR, DAC5 against LTspice 17.2.4 on the probes
//! `tests/decks/front/fe2/adev1/*.net` (fixtures `tests/fixtures/ltspice/front/fe2/adev1/`).
//! The `.dc` probes (our engine has no `.dc` yet) check the device law directly against
//! LTspice's sweep points; the `.op` and `.tran` probes run `fastspice -b`. Skips when the decks
//! are not present (nix build without `tests/`).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_dev::ltasf::varistor::{VaLaw, resolve as va_resolve};
use fs_ir::{Circuit, InstKind};
use fs_out::plot::{Column, Plot};
use fs_out::raw::read_raw;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn decks() -> PathBuf {
    root().join("tests/decks/front/fe2/adev1")
}

fn have() -> bool {
    fs_spec::test_input(&decks().join("va_tran.net"))
}

struct Run {
    code: i32,
    stderr: String,
    plot: Option<Plot>,
}

/// `fastspice -b` on a copy of the deck.
fn run(name: &str) -> Run {
    let dir = std::env::temp_dir().join(format!("fs-e2e-adev1-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(decks().join(format!("{name}.net")), &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let plot = std::fs::read(deck.with_extension("raw"))
        .ok()
        .map(|b| read_raw(&b).expect("our raw readable").plots.remove(0));
    std::fs::remove_dir_all(&dir).ok();
    Run {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        plot,
    }
}

fn lt(name: &str) -> Plot {
    let p = root().join(format!("tests/fixtures/ltspice/front/fe2/adev1/{name}.raw"));
    read_raw(&std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display())))
        .expect("LTspice raw")
        .plots
        .remove(0)
}

fn lt_log(name: &str) -> String {
    let p = root().join(format!("tests/fixtures/ltspice/front/fe2/adev1/{name}.log"));
    fs_out::log::decode_log(&std::fs::read(p).unwrap())
}

fn ir(name: &str) -> Circuit {
    let d = fs_front::load(
        &decks().join(format!("{name}.net")),
        &fs_front::FrontOptions::default(),
    )
    .unwrap();
    // only the analysis card may be unsupported (`.dc ... list`): the elements must elaborate
    assert!(
        d.diagnostics
            .iter()
            .all(|x| x.severity < fs_front::Severity::Unsupported || x.key.starts_with("lt:dc")),
        "{}",
        d.render_diagnostics()
    );
    d.circuits
        .into_iter()
        .next()
        .map(std::sync::Arc::unwrap_or_clone)
        .unwrap()
}

fn col<'a>(p: &'a Plot, c: &str) -> &'a [f64] {
    match p.column(c) {
        Some(Column::Real(v)) => v,
        _ => panic!("no real column {c}; have {:?}", p.names),
    }
}

/// `V(node)` column, 0 for ground.
fn vcol(p: &Plot, node: &str) -> Vec<f64> {
    if node == "0" {
        return vec![0.0; p.x().len().max(1)];
    }
    col(p, &format!("v({node})")).to_vec()
}

fn interp(xs: &[f64], ys: &[f64], t: f64) -> f64 {
    let k = xs.partition_point(|&x| x < t).clamp(1, xs.len() - 1);
    let (x0, x1) = (xs[k - 1], xs[k]);
    if x1 > x0 {
        ys[k - 1] + (ys[k] - ys[k - 1]) * (t - x0) / (x1 - x0)
    } else {
        ys[k]
    }
}

/// Worst |ours - LTspice| at LTspice's points; ours interpolated at t and, with `dt > 0`, the
/// best match within `[t - dt, t + dt]` (event instants differ by up to one step).
fn tran_err(ours: &Plot, lt: &Plot, c: &str, dt: f64) -> (f64, f64) {
    let (xs, ys) = (ours.x(), col(ours, c));
    let (lx, ly) = (lt.x(), col(lt, c));
    let mut acc = fs_testkit::Worst::new();
    for (&t, &y) in lx.iter().zip(ly) {
        let mut e = (interp(xs, ys, t) - y).abs();
        // fmin drops a NaN operand: track non-finite values in the window separately
        let mut nonfinite = !e.is_finite();
        if dt > 0.0 {
            for tt in [t - dt, t + dt] {
                let d = (interp(xs, ys, tt) - y).abs();
                nonfinite |= !d.is_finite();
                e = fs_spec::fmin(e, d);
            }
            let (a, b) = (
                xs.partition_point(|&x| x < t - dt),
                xs.partition_point(|&x| x <= t + dt),
            );
            for v in &ys[a..b] {
                nonfinite |= !v.is_finite();
                e = fs_spec::fmin(e, (v - y).abs());
            }
        }
        acc.add(if nonfinite { f64::NAN } else { e }, t);
    }
    acc.result(c, 10)
}

fn node_name(c: &Circuit, u: u32) -> String {
    c.unknowns[u as usize].name.to_lowercase()
}

/// VARISTOR instances of a deck with their law, control nodes, output node and the ammeter
/// (`Vm<k> s o<k> 0`) whose current flows into the clamp, if any.
fn varistors(c: &Circuit) -> Vec<(String, VaLaw, [String; 4], Option<String>)> {
    let mut out = Vec::new();
    for (i, inst) in c.instances.iter().enumerate() {
        if inst.kind != InstKind::LtADevice {
            continue;
        }
        let (law, pins) = va_resolve(c, i as u32).unwrap_or_else(|e| panic!("{e:?}"));
        let t = pins.t;
        let names = [t[0], t[1], t[6], t[7]].map(|u| node_name(c, u));
        let vm = c
            .instances
            .iter()
            .find(|v| v.kind == InstKind::Vsource && v.terminals[1] == t[6])
            .map(|v| v.name.to_lowercase());
        out.push((inst.name.to_string(), law, names, vm));
    }
    out
}

/// The VARISTOR law (`resolve` + `VaLaw`) against every LTspice `.dc` sweep
/// point of the output-law, control-law and Vt-boundary probes. Tolerance 1e-12 A + 1e-12
/// relative: LTspice's double-precision rows and our law differ only by rounding.
#[test]
fn varistor_law_vs_ltspice_dc() {
    if !have() {
        return;
    }
    let mut checked = 0;
    for name in ["va_out", "va_ctl", "va_vt"] {
        let c = ir(name);
        let p = lt(name);
        for (inst, law, [n1, n2, o, com], vm) in varistors(&c) {
            let (v1, v2, vo, vc) = (vcol(&p, &n1), vcol(&p, &n2), vcol(&p, &o), vcol(&p, &com));
            let im = col(&p, &format!("i({})", vm.expect("ammeter")));
            for k in 0..im.len() {
                let (i, ..) = law.eval(vo[k] - vc[k], v1[k] - v2[k]);
                let tol = 1e-12 + 1e-12 * im[k].abs();
                assert!(
                    (i - im[k]).abs() <= tol,
                    "{name} {inst} row {k}: ours {i} LTspice {}",
                    im[k]
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 20_000, "{checked}");
}

/// `.op` probes: every node voltage and ammeter current of LTspice's operating point
/// (VARISTOR pins, SAMPLEHOLD ic/clamps, MODULATOR stage, DAC5 words and pins) within 1e-9
/// relative + 1e-12 (both solve the same linear(ized) system; Newton tolerance).
#[test]
fn op_probes_match_ltspice() {
    if !have() {
        return;
    }
    for name in ["va_pins", "sh_op", "mo_stage", "da_words", "da_pins"] {
        let r = run(name);
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let ours = r.plot.expect("raw");
        let l = lt(name);
        let mut n = 0;
        for c in &l.names {
            let c = c.to_lowercase();
            if !(c.starts_with("v(") || c.starts_with("i(vm")) {
                continue;
            }
            let (a, b) = (col(&ours, &c)[0], col(&l, &c)[0]);
            assert!(
                (a - b).abs() <= 1e-12 + 1e-9 * b.abs(),
                "{name} {c}: ours {a} LTspice {b}"
            );
            n += 1;
        }
        assert!(n >= 5, "{name}: {n} columns");
    }
}

/// VARISTOR transient (va_tran): the static law holds at every one of our points (KCL with
/// the series resistor; Newton on a piecewise-linear law converges onto its segment, 1e-9
/// relative), and at LTspice's points except for LTspice's single one-iteration-lag point
/// right after the 1 us corner of the control PWL.
#[test]
fn varistor_tran_static_law() {
    if !have() {
        return;
    }
    let c = ir("va_tran");
    let r = run("va_tran");
    assert_eq!(r.code, 0, "{}", r.stderr);
    let ours = r.plot.expect("raw");
    let l = lt("va_tran");
    let rs = [10.0, 10.0, 10.0, 100.0];
    for (p, max_off) in [(&ours, 0usize), (&l, 1)] {
        let vs = vcol(p, "s");
        for (k, (inst, law, [n1, n2, o, _], _)) in varistors(&c).into_iter().enumerate() {
            let (v1, v2, vo) = (vcol(p, &n1), vcol(p, &n2), vcol(p, &o));
            let mut off = 0;
            for j in 0..vo.len() {
                let ir = (vs[j] - vo[j]) / rs[k];
                let (i, ..) = law.eval(vo[j], v1[j] - v2[j]);
                if (i - ir).abs() > 1e-9 * (1.0 + ir.abs()) {
                    off += 1;
                }
            }
            assert!(off <= max_off, "{inst}: {off} points off the law");
        }
    }
}

/// SAMPLEHOLD output stage (sh_stage): a value held from the OP (`ic`), the forced output
/// ramped from -15 to 15 V: the currents (Rout, Rclamp, Vhigh/Vlow defaults and one-sided
/// limits, com offset) at LTspice's points, ours interpolated. The current is piecewise linear
/// in time; both engines' modified-trap smoothing touches only the points next to a knee:
/// 1e-4 of the span.
#[test]
fn samplehold_stage() {
    if !have() {
        return;
    }
    let r = run("sh_stage");
    assert_eq!(r.code, 0, "{}", r.stderr);
    let ours = r.plot.expect("raw");
    let l = lt("sh_stage");
    for k in 0..9 {
        let c = format!("i(vm{k})");
        let y = col(&l, &c);
        let span = y.iter().cloned().fold(f64::NEG_INFINITY, fs_spec::fmax)
            - y.iter().cloned().fold(f64::INFINITY, fs_spec::fmin);
        let (e, t) = tran_err(&ours, &l, &c, 0.0);
        assert!(e <= 1e-4 * span, "{c}: {e} at {t} (span {span})");
    }
}

/// SAMPLEHOLD edge and level modes (sh_edge, sh_level): every output at LTspice's points
/// within a +-10 ns window (tmax): both engines sample at their first accepted point past the
/// threshold, so instants differ by < 10 ns; the input moves 1 V/us, so held values differ by
/// < 0.01 V (plus < 0.005 V of Tau droop over the differing instants); LTspice's tracking output
/// lags one Newton iteration (< 0.01 V here). 0.015 V.
#[test]
fn samplehold_modes() {
    if !have() {
        return;
    }
    for name in ["sh_edge", "sh_level"] {
        let r = run(name);
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let ours = r.plot.expect("raw");
        let l = lt(name);
        for c in l.names.iter().map(|c| c.to_lowercase()) {
            if !c.starts_with("v(o") {
                continue;
            }
            let (e, t) = tran_err(&ours, &l, &c, 10e-9);
            assert!(e <= 0.015, "{name} {c}: {e} at {t}");
        }
    }
    // coarse steps (sh_coarse_none/_tripdt): no time-step control at the clock crossing in
    // either engine, tripdt without effect; the edge-mode sample at the first point past the
    // crossing agrees; in level mode the last tracked point differs with the step grid: within
    // a +-2 us window (the step) 0.02 V (input slope 0.09 V/us)
    for name in ["sh_coarse_none", "sh_coarse_tripdt"] {
        let r = run(name);
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let ours = r.plot.expect("raw");
        let l = lt(name);
        for c in ["v(o1)", "v(o2)"] {
            let (e, t) = tran_err(&ours, &l, c, 2e-6);
            assert!(e <= 0.02, "{name} {c}: {e} at {t}");
        }
    }
}

/// MODULATOR (mo_levels, constant FM): sin/cos outputs with AM, Vlow/Vhigh, com offset,
/// enable equality, FM tied to com, tripdt. Phase = 2 pi f (t - t1) in both engines (the
/// first point keeps the phase); t1 differs (< 1e-10 s here) and sines are interpolated
/// between points <= 1 ns apart: 1e-3 of the span.
#[test]
fn modulator_levels() {
    if !have() {
        return;
    }
    let r = run("mo_levels");
    assert_eq!(r.code, 0, "{}", r.stderr);
    let ours = r.plot.expect("raw");
    let l = lt("mo_levels");
    for c in l.names.iter().map(|c| c.to_lowercase()) {
        if !c.starts_with("v(o") {
            continue;
        }
        let y = col(&l, &c);
        let span = y.iter().cloned().fold(f64::NEG_INFINITY, fs_spec::fmax)
            - y.iter().cloned().fold(f64::INFINITY, fs_spec::fmin);
        let (e, t) = tran_err(&ours, &l, &c, 0.0);
        assert!(e <= 1e-3 * fs_spec::fmax(span, 1.0), "{c}: {e} at {t}");
    }
}

/// Unwrapped phase atan2(sin, cos) of an unloaded quadrature pair (default levels).
fn phase(p: &Plot, s: &str, c: &str) -> Vec<f64> {
    let (ys, yc) = (col(p, s), col(p, c));
    let mut out = Vec::with_capacity(ys.len());
    let mut prev = 0.0;
    for (a, b) in ys.iter().zip(yc) {
        let mut q = fs_libm::atan2(*a, *b);
        while q - prev > std::f64::consts::PI {
            q -= 2.0 * std::f64::consts::PI;
        }
        while q - prev < -std::f64::consts::PI {
            q += 2.0 * std::f64::consts::PI;
        }
        out.push(q);
        prev = q;
    }
    out
}

/// MODULATOR phase law and step bound (mo_phase, mo_step, mo_negf): both engines integrate the
/// phase by backward Euler at their own steps, so the phases differ by
/// `pi*(mark-space)/T_ramp * sum(h^2)` differences (<= 0.02 rad on these probes, LTspice's own
/// one-iteration-lag noise <= 1e-3 rad), compared on the enabled points. Our steps after an
/// enabled point obey `h <= 0.2/(2 pi |f|)` with f at the previous point.
#[test]
fn modulator_phase_and_steps() {
    if !have() {
        return;
    }
    for (name, space, mark) in [
        ("mo_phase", 1e6, 3e6),
        ("mo_step", 1e4, 1e5),
        ("mo_negf", -1e4, -1e5),
    ] {
        let r = run(name);
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let ours = r.plot.expect("raw");
        let l = lt(name);
        let (po, pl) = (
            phase(&ours, "v(o1)", "v(o1c)"),
            phase(&l, "v(o1)", "v(o1c)"),
        );
        let en_l: Vec<bool> = match l.column("v(en)") {
            Some(Column::Real(v)) => v.iter().map(|&e| e >= 0.5).collect(),
            _ => vec![true; pl.len()],
        };
        let mut worst = 0.0f64;
        for (k, &t) in l.x().iter().enumerate() {
            if !en_l[k] {
                continue;
            }
            worst = fs_testkit::nan_max(worst, (interp(ours.x(), &po, t) - pl[k]).abs());
        }
        assert!(worst <= 0.02, "{name}: phase differs by {worst} rad");
        // step bound
        let (xs, fm) = (ours.x(), col(&ours, "v(fm)"));
        let en: Vec<bool> = match ours.column("v(en)") {
            Some(Column::Real(v)) => v.iter().map(|&e| e >= 0.5).collect(),
            _ => vec![true; xs.len()],
        };
        for k in 1..xs.len() {
            let f = (space + (mark - space) * fm[k - 1]).abs();
            if en[k - 1] && f > 0.0 {
                let lim = 0.2 / (2.0 * std::f64::consts::PI * f);
                assert!(
                    xs[k] - xs[k - 1] <= lim * (1.0 + 1e-9),
                    "{name}: step {} at {} above {lim}",
                    xs[k] - xs[k - 1],
                    xs[k]
                );
            }
        }
    }
}

/// MODULATOR with one output tied to com (mo_tied: cos output tied, FM ramp, disabled interval;
/// mo_tied7: sin output tied, f = mark): LTspice has no `0.2/(2 pi |f|)` cap there (its steps
/// reach a phase advance well above 0.2) and takes about 16 points per cycle. Our steps after an
/// enabled point obey `h <= 1/(16 |f|)` (f at the previous point), the point counts stay within
/// 10 % of LTspice's, and the driven output agrees within 0.1 V at LTspice's enabled points
/// (linear interpolation at 16 points per cycle alone errs by up to 1 - cos(pi/16) = 0.02).
#[test]
fn modulator_tied_output_steps() {
    if !have() {
        return;
    }
    for (name, out, space, mark) in [
        ("mo_tied", "v(o1)", 1e4, 1e5),
        ("mo_tied7", "v(o1c)", 1e6, 3.4e6),
    ] {
        let r = run(name);
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let ours = r.plot.expect("raw");
        let l = lt(name);
        let freq = |p: &Plot, k: usize| match p.column("v(fm)") {
            Some(Column::Real(v)) => (space + (mark - space) * v[k]).abs(),
            _ => mark.abs(),
        };
        let enabled = |p: &Plot| -> Vec<bool> {
            match p.column("v(en)") {
                Some(Column::Real(v)) => v.iter().map(|&e| e >= 0.5).collect(),
                _ => vec![true; p.x().len()],
            }
        };
        // LTspice: no 0.2 cap with a tied output
        let (lx, len) = (l.x(), enabled(&l));
        let mut lt_max = 0.0f64;
        for k in 1..lx.len() {
            if len[k - 1] {
                lt_max = fs_testkit::nan_max(
                    lt_max,
                    2.0 * std::f64::consts::PI * freq(&l, k - 1) * (lx[k] - lx[k - 1]),
                );
            }
        }
        assert!(
            lt_max > 0.4,
            "{name}: LTspice phase advance per step only {lt_max}"
        );
        // ours: h <= 1/(16 |f|) after an enabled point
        let (xs, en) = (ours.x(), enabled(&ours));
        for k in 1..xs.len() {
            let f = freq(&ours, k - 1);
            if en[k - 1] && f > 0.0 {
                let lim = 1.0 / (16.0 * f);
                assert!(
                    xs[k] - xs[k - 1] <= lim * (1.0 + 1e-9),
                    "{name}: step {} at {} above {lim}",
                    xs[k] - xs[k - 1],
                    xs[k]
                );
            }
        }
        let ratio = xs.len() as f64 / lx.len() as f64;
        assert!(
            (0.9..=1.1).contains(&ratio),
            "{name}: points ours/LTspice {ratio}"
        );
        let (vo, vl) = (col(&ours, out), col(&l, out));
        let mut worst = 0.0f64;
        for (k, &t) in lx.iter().enumerate() {
            if len[k] {
                worst = fs_testkit::nan_max(worst, (interp(xs, vo, t) - vl[k]).abs());
            }
        }
        assert!(worst <= 0.1, "{name}: {out} differs by {worst} V");
    }
}

/// "Tied to com" is structural: only an output that is the same node as com takes
/// the tied-output step law. An output to com through 1 uOhm (mo_tie_r1u) or a 0 V source
/// (mo_tie_v0) is driven and keeps the 0.2 rad cap, in LTspice and here; an output named as a
/// com that is not ground (mo_tie_comc) is tied. f = mark = 3.4 MHz throughout.
#[test]
fn modulator_tie_is_structural() {
    if !have() {
        return;
    }
    let f = 3.4e6;
    let max_dphi = |p: &Plot| {
        let x = p.x();
        (1..x.len()).fold(0.0f64, |m, k| {
            fs_testkit::nan_max(m, 2.0 * std::f64::consts::PI * f * (x[k] - x[k - 1]))
        })
    };
    for (name, tied) in [
        ("mo_tie_r1u", false),
        ("mo_tie_v0", false),
        ("mo_tie_comc", true),
    ] {
        let r = run(name);
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let ours = r.plot.expect("raw");
        let l = lt(name);
        let (mo, ml) = (max_dphi(&ours), max_dphi(&l));
        if tied {
            assert!(
                ml > 0.4,
                "{name}: LTspice max phase advance {ml}, expected uncapped"
            );
            assert!(
                mo <= std::f64::consts::PI / 8.0 * (1.0 + 1e-9),
                "{name}: ours {mo}"
            );
        } else {
            assert!(
                ml <= 0.2 * (1.0 + 1e-6),
                "{name}: LTspice max phase advance {ml}"
            );
            assert!(mo <= 0.2 * (1.0 + 1e-9), "{name}: ours {mo}");
        }
        let ratio = ours.x().len() as f64 / l.x().len() as f64;
        assert!(
            (0.9..=1.1).contains(&ratio),
            "{name}: points ours/LTspice {ratio}"
        );
    }
}

/// MODULATOR enable (mo_enable): Vlow while disabled, frozen phase, threshold Ref. The phase
/// increment of the step into an enabling point depends on that step (<= 10 ns: <= 2 pi * 1 MHz
/// * 10 ns = 0.063 rad), so outputs (amplitude 1) agree within 0.07 V in a +-10 ns window.
#[test]
fn modulator_enable() {
    if !have() {
        return;
    }
    let r = run("mo_enable");
    assert_eq!(r.code, 0, "{}", r.stderr);
    let ours = r.plot.expect("raw");
    let l = lt("mo_enable");
    for c in l.names.iter().map(|c| c.to_lowercase()) {
        if !c.starts_with("v(o") {
            continue;
        }
        let (e, t) = tran_err(&ours, &l, &c, 10e-9);
        assert!(e <= 0.07, "{c}: {e} at {t}");
    }
}

/// DAC5 transient (da_tran): the resistance switches at the first point past a bit threshold
/// in both engines; within a +-20 ns window (tmax) the outputs agree to 1e-3 V.
#[test]
fn dac5_tran() {
    if !have() {
        return;
    }
    let r = run("da_tran");
    assert_eq!(r.code, 0, "{}", r.stderr);
    let ours = r.plot.expect("raw");
    let l = lt("da_tran");
    for c in ["v(o1)", "v(o2)"] {
        let (e, t) = tran_err(&ours, &l, c, 20e-9);
        assert!(e <= 1e-3, "{c}: {e} at {t}");
    }
}

/// LTspice leaves every A-device terminal node out of its modified-trap output
/// smoothing (inputs, outputs and com of VARISTOR, BUF, SAMPLEHOLD, DAC5, MODULATOR), while a
/// plain divider is smoothed (probe mt_pins). Both engines: the dividers feeding A-device inputs
/// (m1..m4) and the inert varistor's com (k1) equal V(s)/2 at every point (1e-12), the plain
/// divider m5 does not.
#[test]
fn smoothing_spares_adevice_pins() {
    if !have() {
        return;
    }
    let r = run("mt_pins");
    assert_eq!(r.code, 0, "{}", r.stderr);
    let ours = r.plot.expect("raw");
    let l = lt("mt_pins");
    for p in [&ours, &l] {
        let s = col(p, "v(s)");
        for (node, plain) in [
            ("m1", true),
            ("m2", true),
            ("m3", true),
            ("m4", true),
            ("k1", true),
            ("m5", false),
        ] {
            let v = col(p, &format!("v({node})"));
            let off = v
                .iter()
                .zip(s)
                .filter(|(a, b)| (**a - **b / 2.0).abs() > 1e-12 * (1.0 + b.abs()))
                .count();
            if plain {
                assert_eq!(off, 0, "{node}: {off} smoothed points");
            } else {
                assert!(off > v.len() / 2, "{node}: only {off} smoothed points");
            }
        }
    }
}

/// Refusals: what LTspice rejects (fatal) and what is not measured decline with a precise key.
#[test]
fn refusals() {
    if !have() {
        return;
    }
    for (name, key, lt_fatal) in [
        ("va_err_tab1", "lt:adev:VARISTOR:table", true),
        ("va_err_tabodd", "lt:adev:VARISTOR:table", true),
        ("va_err_unknown", "lt:adev:VARISTOR:param:foo", true),
        ("va_pin6", "lt:adev:VARISTOR:pin6", false),
        ("sh_err_both", "lt:adev:SAMPLEHOLD:clk-sh", true),
        ("sh_err_none", "lt:adev:SAMPLEHOLD:noclock", true),
        ("sh_err_unknown", "lt:adev:SAMPLEHOLD:param:foo", true),
        ("sh_pin6", "lt:adev:SAMPLEHOLD:pin6", false),
        ("mo_err_mark", "lt:adev:MODULATOR:mark", true),
        ("mo_err_space", "lt:adev:MODULATOR:space", true),
        ("mo_trise", "lt:adev:MODULATOR:param:trise", false),
        ("da_err_unknown", "lt:adev:DAC5:param:foo", true),
    ] {
        let r = run(name);
        assert_eq!(r.code, 3, "{name}: {}", r.stderr);
        assert!(r.stderr.contains(key), "{name}: {}", r.stderr);
        assert_eq!(
            lt_log(name).contains("Fatal Error"),
            lt_fatal,
            "{name}: LTspice log"
        );
    }
    // the unsorted VARISTOR table: LTspice runs it (position-dependent lookup); we refuse
    let c = ir("va_unsorted");
    let i = c
        .instances
        .iter()
        .position(|i| i.kind == InstKind::LtADevice)
        .unwrap();
    let e = va_resolve(&c, i as u32).expect_err("refused");
    assert_eq!(e.key, "lt:adev:VARISTOR:table-order");
}

/// A DAC5 without `table` uses LTspice 17.2.4's built-in 32-entry
/// table (was declined `lt:adev:DAC5:table`); devprobe dac5_nt drives all 32 words with
/// 1.5 V across and every current matches the LTspice fixture.
#[test]
fn dac5_default_table_through_cli() {
    let (Some(run), Some(lt)) = (
        common::run_deck("dac5_nt", &["--mode", "check", "--raw-double"]),
        common::fixture("dac5_nt"),
    ) else {
        eprintln!("skip: decks not present");
        return;
    };
    let p = &run.plots[0];
    let mut cols = 0;
    for (j, name) in lt.0.iter().enumerate() {
        if !name.starts_with("i(vm") {
            continue;
        }
        let ours = common::real(p, name)[0];
        let r = common::rel(ours, lt.1[0][j], 1e-15);
        assert!(
            r < 1e-12,
            "{name}: ours {ours:e} LTspice {:e} (rel {r:e})",
            lt.1[0][j]
        );
        cols += 1;
    }
    assert_eq!(cols, 32, "word currents compared");
}
