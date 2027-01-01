//! `.dc` source sweeps and `.tf`. See `ac.rs` for the module
//! overview and the sweep end rule.
//!
//! `.dc` (LTspice 17.2.4 probes `tests/decks/ac/dc_*`): the core runs one sweep level over an
//! independent V or I source (nested sweeps decline, `lt:dc:nested`; the front end runs outer
//! levels as step points, and a single `.dc temp` level as warm-started `.op` points that the
//! job layer joins into one sweep, so `lt:dc:temp` here is only a guard). Values: `lin`
//! is the running sum
//! `x += step` from
//! `start` (`dc_frac`: -0.30000000000000004, -0.20000000000000004, ..., 2.7755575615628914e-17),
//! `dec`/`oct` the running product with `r = exp(ln(10 or 2)/points)`; the sweep ends with
//! exactly `stop` by the end rule of `ac.rs`; the step's sign is ignored (LTspice: "increment
//! has wrong sign -- fixing...", `dc_down`); the raw file is `reverse` when `start > stop`;
//! `start == stop` is one point. Every point after the first continues Newton (INITFLOAT,
//! limit `itl2`, default `itl1`) from the previous point's solution and states; if that
//! fails, the OP direct Newton (INITJCT, its limit) from the iterate it left (LTspice),
//! then the full OP sequence. The OP-only
//! conductances (capacitor `C*1e-12`, floating shunt) stay in every point (`dc_float`).
//!
//! `.tf` (probes `tf_*`): from the small-signal conductances at the OP (the AC `G`: without the
//! OP-only capacitor conductance and floating shunts, probe `tf_lap`): the
//! transfer function for a unit input, the input impedance (V input: `-1/I(V)`, I input:
//! `V(n) - V(p)`) and the output impedance (unit current into the output node pair, the input
//! source as a short (V) or open (I)); `I(V)` outputs report 1e20 as output impedance, `I()`
//! of an element without a branch gives 0 (LTspice); impedances beyond 1e20 are 1e20.

use fs_dev::api::{Decline, Init, Mode, Phase};
use fs_ir::output::{RowFlags, RowSink};
use fs_ir::{Circuit, DcKind, DcSweep, InstKind};
use fs_lu::{C64, Scalar};

use crate::ac::{DcLevel, DcSpec, DcTarget, TfOut, TfSpec, dc_step, engine_err};
use crate::engine::Engine;
use crate::newton::{Cycle, newton};
use crate::op::{note_uncertain, op, op_checked, op_loose};
use crate::plan::Plan;
use crate::sim::{Diag, OpPath, RunStats, SimError};

/// LTspice's cap on `.tf` impedances (`tf_i`, `tf_lap`: an open input or a current output).
pub(crate) const TF_BIG: f64 = 1e20;

fn bad(key: &str, msg: impl Into<String>) -> Decline {
    Decline::new(key, None, msg)
}

/// Values of one `.dc` level (module docs; shared with the front end's outer levels:
/// `fs_spec::sweep::dc_values`). Returns (values, reverse).
pub(crate) fn dc_values(s: &DcSweep) -> Result<(Vec<f64>, bool), Decline> {
    fs_spec::sweep::dc_values(s).map_err(|(k, m)| bad(k, m))
}

/// A single `.dc temp` level: the front end makes one circuit per
/// temperature and the job layer runs each as a warm-started `.op` (`Sim::set_op_start`).
pub(crate) fn dc_temp_level(sweeps: &[DcSweep]) -> bool {
    sweeps.len() == 1 && sweeps[0].source.eq_ignore_ascii_case("temp")
}

/// `c`'s analysis is a single `.dc temp` level ([`dc_temp_level`]).
pub(crate) fn is_dc_temp(c: &Circuit) -> bool {
    c.analyses
        .iter()
        .any(|a| matches!(a, fs_ir::Analysis::Dc { sweeps } if dc_temp_level(sweeps)))
}

pub(crate) fn find_source(c: &Circuit, name: &str) -> Option<(u32, bool)> {
    c.instances.iter().enumerate().find_map(|(i, x)| {
        let src = matches!(x.kind, InstKind::Vsource | InstKind::Isource) && !x.flags.synthetic;
        (src && x.name.eq_ignore_ascii_case(name))
            .then_some((i as u32, x.kind == InstKind::Isource))
    })
}

pub(crate) fn resolve_dc(c: &Circuit, sweeps: &[DcSweep]) -> Result<DcSpec, Decline> {
    if sweeps.len() != 1 {
        return Err(bad(
            "lt:dc:nested",
            "nested .dc sweeps are not supported (one sweep level over a V or I source only)",
        ));
    }
    let s = &sweeps[0];
    if s.source.eq_ignore_ascii_case("temp") {
        return Err(bad(
            "lt:dc:temp",
            ".dc temp is not supported (one sweep level over a V or I source only)",
        ));
    }
    let Some((inst, _)) = find_source(c, &s.source) else {
        return Err(bad(
            "lt:dc:source",
            format!(".dc sweeps {}: not an independent V or I source", s.source),
        ));
    };
    let (values, reverse) = dc_values(s)?;
    Ok(DcSpec {
        levels: vec![DcLevel {
            target: DcTarget::Source(inst),
            name: s.source.to_lowercase(),
            values,
            reverse,
            log: matches!(s.kind, DcKind::Oct | DcKind::Dec),
        }],
    })
}

pub(crate) fn node(c: &Circuit, n: &str) -> Option<u32> {
    let n = n.trim();
    if n == "0" || n.eq_ignore_ascii_case("gnd") {
        return Some(0);
    }
    c.unknowns
        .iter()
        .position(|u| u.name.eq_ignore_ascii_case(n) && u.kind != fs_ir::UnknownKind::Branch)
        .map(|u| u as u32)
}

pub(crate) fn resolve_tf(c: &Circuit, output: &str, input: &str) -> Result<TfSpec, Decline> {
    let Some((src, is_i)) = find_source(c, input) else {
        return Err(bad(
            "lt:tf:input",
            format!(".tf input {input}: not an independent source"),
        ));
    };
    let o = output.trim().to_lowercase();
    let inner = |p: &str| -> Option<String> {
        o.strip_prefix(p)
            .and_then(|r| r.trim_start().strip_prefix('('))
            .and_then(|r| r.strip_suffix(')'))
            .map(|r| r.to_string())
    };
    let out = if let Some(a) = inner("v") {
        let mut it = a.split(',');
        let n1 = it.next().and_then(|n| node(c, n));
        let n2 = it.next().map_or(Some(0), |n| node(c, n));
        match (n1, n2, it.next()) {
            (Some(x), Some(y), None) => TfOut::V(x, y),
            _ => return Err(bad("lt:tf:output", format!(".tf output {output}"))),
        }
    } else if let Some(a) = inner("i") {
        let br = c
            .instances
            .iter()
            .find(|x| x.name.eq_ignore_ascii_case(a.trim()))
            .ok_or_else(|| bad("lt:tf:output", format!(".tf output {output}")))?
            .branch;
        match br {
            Some(b) => TfOut::I(b),
            None => TfOut::Zero,
        }
    } else {
        return Err(bad("lt:tf:output", format!(".tf output {output}")));
    };
    Ok(TfSpec {
        output: out,
        input: src,
        input_is_i: is_i,
        input_name: c.instances[src as usize].name.to_string(),
        output_text: o,
    })
}

/// `.dc`: one level over a source (module docs). The groups see the sweep through
/// `Engine::dc_mode` for its whole length, every point (the first included) and every exit
/// (LTspice ignores an OTA's `ic=0` at every `.dc` point; probes
/// `tests/decks/front/fe2/ota/d_ic.net`, `.dc temp` likewise, `.op` and `.step` reruns apply it).
pub(crate) fn run_dc<E: Engine>(
    p: &Plan,
    e: &mut E,
    sink: &mut dyn RowSink,
    stats: &mut RunStats,
    diag: Diag,
) -> Result<(), SimError> {
    e.dc_mode(true);
    let r = run_dc_points(p, e, sink, stats, diag);
    e.dc_mode(false);
    r
}

fn run_dc_points<E: Engine>(
    p: &Plan,
    e: &mut E,
    sink: &mut dyn RowSink,
    stats: &mut RunStats,
    diag: Diag,
) -> Result<(), SimError> {
    let Some(spec) = &p.ss.dc else {
        return Err(SimError::NoAnalysis("dc"));
    };
    let lv = &spec.levels[0];
    let DcTarget::Source(inst) = lv.target;
    let sc = dc_step(p);
    e.s2(Phase::DcOp).map_err(SimError::Internal)?;
    let mut cyc = Cycle::new(p.n_unk, p.n_decisions);
    cyc.g7_off = diag.g7_off;
    let mut row = vec![0.0; p.saves.len()];
    let mut cols = p.columns.clone();
    cols.insert(0, lv.name.clone());
    sink.begin("dc", &p.columns);
    let mut meta = p.meta.clone();
    meta.axis_log = lv.log;
    meta.reverse = lv.reverse;
    sink.meta(&meta);
    let gshunt = p.opts.gshunt;
    for (k, &v) in lv.values.iter().enumerate() {
        e.dc_point(&sc, k == 0, k + 1 == lv.values.len());
        if !e.dc_set(inst, v) {
            return Err(SimError::Internal(format!(
                ".dc: no device group accepts the sweep of instance {inst}"
            )));
        }
        let mut done = false;
        let void0 = stats.guards.g7_void;
        if k > 0 {
            // the previous point is the last accepted one: a switch inside its hysteresis band
            // keeps that point's state
            e.copy_state(0, 1);
            e.s3(&sc, gshunt).map_err(|x| engine_err(x, ".dc step"))?;
            // the continued Newton (INITFLOAT, `itl2`); if it fails, LTspice's direct Newton
            // from the iterate it left (INITJCT, the OP direct limit; LTspice 17.2.4 logs
            // "Direct Newton iteration for .op point succeeded." for such a point and stays on
            // the branch, probes tests/decks/core/itl2/b_*); then the OP methods
            for (init, limit) in [
                (Init::Float, p.opts.itl2_dc),
                (Init::Jct, p.opts.itl1_direct),
            ] {
                let it0 = stats.iterations;
                let r = newton(e, &sc, Phase::DcOp, init, limit, gshunt, stats, &mut cyc);
                stats.op_iterations += stats.iterations - it0;
                match r {
                    Ok(_) => {
                        if init == Init::Jct {
                            stats.dc_point_paths.push(OpPath::Direct);
                        }
                        done = true;
                        break;
                    }
                    Err(crate::newton::NFail::Mismatch) => {
                        return Err(SimError::Internal("check mismatch".into()));
                    }
                    Err(crate::newton::NFail::TooLarge(sz)) => {
                        return Err(SimError::LuTooLarge(sz));
                    }
                    // A point whose continued Newton failed is counted once, whichever
                    // OP method then solves it (the direct Newton or the full sequence)
                    Err(_) if init == Init::Float => stats.dc_op_fallbacks += 1,
                    Err(_) => {}
                }
            }
        }
        if !done {
            let r = op(e, &sc, Phase::DcOp, stats, &mut cyc)
                .or_else(|err| op_loose(e, &sc, Phase::DcOp, stats, &mut cyc, err, void0));
            let path = r.map_err(|err| match crate::heat::why(p, err, false) {
                SimError::OpFailed { reason } => SimError::OpFailed {
                    reason: format!(".dc point {} = {v:e}: {reason}", lv.name),
                },
                SimError::OpDeclined { key, reason } => SimError::OpDeclined {
                    key,
                    reason: format!(".dc point {} = {v:e}: {reason}", lv.name),
                },
                x => x,
            })?;
            if k == 0 {
                stats.op_path = path;
            } else {
                stats.dc_point_paths.push(path);
            }
        }
        note_uncertain(e, stats, void0);
        if !p.circuit.heats.is_empty() {
            let at = format!(" at {} = {v:.6}", lv.name);
            crate::heat::balance(p, e, &sc, Phase::DcOp, stats, Some(&at))?;
        }
        crate::bias::at_dc(p, &lv.values, k, e.x(), stats);
        if k == 0 && p.circuit.dc_drop_first {
            // solved (the next point continues from it) but not written: LTspice's nested
            // `.dc` plotwinsize rule (fs-ir `Circuit::dc_drop_first`)
            continue;
        }
        e.output(&mut row);
        dc_cap_currents(p, e.x(), e.state(0), &mut row);
        sink.row_flags(
            v,
            &row,
            RowFlags {
                breakpoint: false,
                ..Default::default()
            },
        );
        stats.rows += 1;
    }
    sink.end();
    (stats.loads, stats.solves, stats.lu_fallbacks) = e.work();
    (stats.lu_branch_moved, stats.lu_branch_risk) = e.lu_branch();
    e.diagnostics(&mut stats.diagnostics);
    crate::sim::run_declined(stats)
}

/// `.dc` rows report a netlist capacitor's current through its OP conductance `C * 1e-12`
/// (LTspice probe `dc_float`: `I(C1) = 1e-12 * C * (V(a) - V(b))`).
fn dc_cap_currents(p: &Plan, x: &[f64], st0: &[f64], row: &mut [f64]) {
    use crate::plan::SaveCol;
    let g = fs_spec::defaults::CAP_OP_G.value;
    let cap = |j: u32| {
        let c = (j - p.caps.i_base) as usize;
        g * p.caps.c[c] * (x[p.caps.a[c] as usize] - x[p.caps.b[c] as usize])
    };
    for (k, s) in p.saves.iter().enumerate() {
        match s {
            SaveCol::State(j) => row[k] = cap(*j),
            // a whole element's current (plan `whole_element_currents`): its capacitor parts
            // take the OP conductance instead of their transient state
            SaveCol::Sum(v) => {
                for part in v {
                    if let SaveCol::State(j) = *part {
                        row[k] += cap(j) - st0[j as usize];
                    }
                }
            }
            _ => {}
        }
    }
}

/// `.tf` (module docs): one row `[transfer, input impedance, output impedance]`.
pub(crate) fn run_tf<E: Engine>(
    p: &Plan,
    e: &mut E,
    sink: &mut dyn RowSink,
    stats: &mut RunStats,
    diag: Diag,
) -> Result<(), SimError> {
    let Some(tf) = &p.ss.tf else {
        return Err(SimError::NoAnalysis("tf"));
    };
    let sc = dc_step(p);
    e.s2(Phase::DcOp).map_err(SimError::Internal)?;
    let mut cyc = Cycle::new(p.n_unk, p.n_decisions);
    cyc.g7_off = diag.g7_off;
    stats.op_path = op_checked(e, &sc, Phase::DcOp, stats, &mut cyc)?;
    crate::bias::at_op(p, e.x(), stats);
    let ic = fs_dev::api::IterCx {
        step: &sc,
        mode: Mode {
            phase: Phase::DcOp,
            init: Init::Float,
        },
        iter: 1,
        lin_check: false,
    };
    e.ac_load(&ic).map_err(|x| engine_err(x, ".tf load"))?;
    let mut g = vec![0.0; p.sym.n_slots()];
    {
        let a = e.ac_bufs();
        crate::ac::fold_slots(p, [&a.g[0], &a.g[1], &a.g[2]], &mut g);
    }
    let y: Vec<C64> = g.iter().map(|&v| C64::new(v, 0.0)).collect();
    let inst = &p.circuit.instances[tf.input as usize];
    let (tp, tn) = (inst.terminals[0] as usize, inst.terminals[1] as usize);
    let solve = |e: &mut E, rhs: &[(usize, f64)]| -> Result<Vec<f64>, SimError> {
        let mut b = vec![C64::ZERO; p.n];
        for &(r, v) in rhs {
            if r != 0 {
                b[r - 1] = C64::new(b[r - 1].re + v, 0.0);
            }
        }
        e.ac_solve(&y, &mut b).map_err(|err| match err {
            crate::engine::IterOut::Mismatch => SimError::Internal("check mismatch".into()),
            crate::engine::IterOut::TooLarge(sz) => SimError::LuTooLarge(sz),
            _ => SimError::OpFailed {
                reason: ".tf: singular matrix".into(),
            },
        })?;
        let mut x = vec![0.0; p.n_unk];
        for (k, v) in b.iter().enumerate() {
            x[k + 1] = v.re;
        }
        Ok(x)
    };
    // unit input: V source = 1 V on its branch row; I source = 1 A from p through it to n
    let unit: Vec<(usize, f64)> = if tf.input_is_i {
        vec![(tp, -1.0), (tn, 1.0)]
    } else {
        vec![(inst.branch.map_or(0, |b| b as usize), 1.0)]
    };
    let x = solve(e, &unit)?;
    // beyond 1e20 (and NaN) is LTspice's open
    let big = |z: f64| if z.abs() < TF_BIG { z } else { TF_BIG };
    let out = |x: &[f64]| match tf.output {
        TfOut::V(a, b) => x[a as usize] - x[b as usize],
        TfOut::I(br) => x[br as usize],
        TfOut::Zero => 0.0,
    };
    let transfer = out(&x);
    let zin = if tf.input_is_i {
        big(x[tn] - x[tp])
    } else {
        let i = inst.branch.map_or(0.0, |b| x[b as usize]);
        if i == 0.0 { TF_BIG } else { big(-1.0 / i) }
    };
    let zout = match tf.output {
        TfOut::V(a, b) => {
            let xo = solve(e, &[(a as usize, 1.0), (b as usize, -1.0)])?;
            big(xo[a as usize] - xo[b as usize])
        }
        _ => TF_BIG,
    };
    // rows with an undefined DC gain (a behavioral idt's 1/(j0)): LTspice's NaN reaches every
    // output that depends on them and no other (probes tg_bfunc_tf_c, bp_tf_x: NaN; bp_tf_u,
    // tg_bfunc_tf_b: finite). Dependence: the adjoint `Y^T z = w` of the output's functional
    // `w` is nonzero at such a row.
    let mut undef = Vec::new();
    e.tf_undefined(&mut undef);
    let (mut transfer, mut zin, mut zout) = (transfer, zin, zout);
    if !undef.is_empty() {
        let depends = |e: &mut E, w: &[(usize, f64)]| -> Result<bool, SimError> {
            let mut c = vec![C64::ZERO; p.n];
            for &(r, v) in w {
                if r != 0 {
                    c[r - 1] = C64::new(c[r - 1].re + v, 0.0);
                }
            }
            e.ac_solve_t(&mut c)
                .map_err(|x| engine_err(x, ".tf adjoint"))?;
            Ok(undef.iter().any(|&u| {
                u != 0 && {
                    let z = c[u as usize - 1];
                    z.re != 0.0 || z.im != 0.0
                }
            }))
        };
        let wout: Vec<(usize, f64)> = match tf.output {
            TfOut::V(a, b) => vec![(a as usize, 1.0), (b as usize, -1.0)],
            TfOut::I(br) => vec![(br as usize, 1.0)],
            TfOut::Zero => Vec::new(),
        };
        let win: Vec<(usize, f64)> = if tf.input_is_i {
            vec![(tn, 1.0), (tp, -1.0)]
        } else {
            vec![(inst.branch.map_or(0, |b| b as usize), 1.0)]
        };
        if depends(e, &wout)? {
            transfer = f64::NAN;
            if matches!(tf.output, TfOut::V(..)) {
                zout = f64::NAN;
            }
        }
        if depends(e, &win)? {
            zin = f64::NAN;
        }
    }
    let names = tf_names(tf);
    sink.begin("tf", &names);
    sink.meta(&fs_ir::output::RowMeta::default());
    sink.row_flags(
        0.0,
        &[transfer, zin, zout],
        RowFlags {
            breakpoint: false,
            ..Default::default()
        },
    );
    sink.end();
    stats.rows = 1;
    (stats.loads, stats.solves, stats.lu_fallbacks) = e.work();
    (stats.lu_branch_moved, stats.lu_branch_risk) = e.lu_branch();
    e.diagnostics(&mut stats.diagnostics);
    crate::sim::run_declined(stats)
}

/// LTspice's `.tf` raw names (probes `tf_*`).
pub(crate) fn tf_names(tf: &TfSpec) -> Vec<String> {
    let input = tf.input_name.to_uppercase();
    let out = match tf.output {
        TfOut::V(..) => format!("output_impedance_at_{}", up_v(&tf.output_text)),
        _ => {
            let name = tf
                .output_text
                .trim_start_matches(['i', 'I'])
                .trim()
                .trim_start_matches('(')
                .trim_end_matches(')')
                .to_uppercase();
            format!("V({name}#Output_impedance)")
        }
    };
    vec![
        "Transfer_function".to_string(),
        format!("{input}#Input_impedance"),
        out,
    ]
}

fn up_v(t: &str) -> String {
    match t.strip_prefix('v') {
        Some(r) => format!("V{r}"),
        None => t.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sw(start: f64, stop: f64, step: f64, kind: DcKind) -> Vec<f64> {
        dc_values(&DcSweep {
            source: "v1".into(),
            start,
            stop,
            step,
            kind,
            list: Vec::new(),
        })
        .unwrap()
        .0
    }

    /// `.dc src list ...` (probes `devprobe/rs4_dl*`): an ascending list runs as given;
    /// any other order is declined (LTspice mangles it).
    #[test]
    fn dc_list_rules() {
        let l = |list: Vec<f64>| {
            dc_values(&DcSweep {
                source: "v1".into(),
                start: list.first().copied().unwrap_or(0.0),
                stop: list.last().copied().unwrap_or(0.0),
                step: 0.0,
                kind: DcKind::List,
                list,
            })
        };
        assert_eq!(l(vec![0.7]).unwrap(), (vec![0.7], false));
        assert_eq!(
            l(vec![1.0, 2.0, 5.0]).unwrap(),
            (vec![1.0, 2.0, 5.0], false)
        );
        for bad in [
            vec![5.0, 4.0, 3.0],
            vec![1.0, 1.0],
            vec![3.0, 1.0, 2.0],
            vec![],
        ] {
            assert!(l(bad).is_err());
        }
        assert_eq!(l(vec![2.0, 1.0]).unwrap_err().key, "lt:dc:list-order");
    }

    #[test]
    fn dc_axis_rules() {
        // probe dc_frac: running sum from the netlist-read start, last point = stop
        let v = sw(-0.30000000000000004, 0.75, 0.1, DcKind::Lin);
        assert_eq!(v[1], -0.20000000000000004);
        assert_eq!(v[3], -2.7755575615628914e-17);
        assert_eq!(v.len(), 12);
        assert_eq!(*v.last().unwrap(), 0.75);
        // dc_down / dc_negstep
        assert_eq!(
            sw(2.0, 0.0, 0.5, DcKind::Lin),
            vec![2.0, 1.5, 1.0, 0.5, 0.0]
        );
        assert_eq!(
            sw(2.0, 0.0, -0.5, DcKind::Lin),
            vec![2.0, 1.5, 1.0, 0.5, 0.0]
        );
        // dc_end: 1.0000001 replaces the grid point 0.9999999999999999
        let v = sw(0.0, 1.0000001, 0.1, DcKind::Lin);
        assert_eq!(v.len(), 11);
        // dc_endb5: 1.001 does not
        let v = sw(0.0, 1.001, 0.1, DcKind::Lin);
        assert_eq!(v.len(), 12);
        assert_eq!(sw(1.0, 1.0, 0.1, DcKind::Lin), vec![1.0]);
        let v = sw(1.0, 16.0, 2.0, DcKind::Oct);
        assert_eq!(v.len(), 9);
        assert_eq!(v[2], 1.9999999999999996);
    }
}
