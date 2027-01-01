//! `.noise` (M2): output and input-referred noise densities.
//!
//! A driver over the same [`Engine`] and small-signal load as `.ac` (`crate::ac`): the OP
//! sequence, one small-signal load, then per frequency `Y = G + jwC (+ F)` factored once and
//!
//! - the forward solve with the `.noise` input source excited by one unit (V: 1 V on its
//!   branch row; I: 1 A from its `+` node through it to its `-` node, as `.tf`): the gain
//!   `H = x[out+] - x[out-]` (every other AC excitation is ignored; LTspice probe `nz_gain`:
//!   the source's own `AC 2 30` and a second AC source change nothing);
//! - the adjoint solve `Y^T z = e_out` on the same factors (`e_out` = +1 at the output node, -1
//!   at the reference node): a unit current injected at unknown `a` and taken out at `b`
//!   moves the output by `z[a] - z[b]`;
//! - every group's noise sources (`Group::ac_noise`): column `k` gets `|z_a - z_b|^2 * psd`.
//! - correlated sources of frequency-dependent groups (`Group::ac_noise_freq`): the group gives
//!   the output density of a whole column.
//!
//! Rows (analysis `"noise"`, real): `gain` = |H|, one column per declared noise component of
//! a top-level instance (`V(r1)`, `V(d1.rs)`, `V(d1.sid)`, ..., the instance total `V(d1)` after
//! its components; synthetic parasitics count for their element: `V(c1)` holds `C1`'s Rser and
//! Rpar), `V(onoise)` = sqrt of the sum of every source (subcircuit-internal ones included,
//! which have no column), and the input-referred `V(inoise)` = onoise / |H| (`inoise` for a
//! current-source input). Column order: LTspice's device-type order (`type_rank`: Q, M, C,
//! W, D, L, J, R, S, V), then the models by first use, then netlist order (probes `nz_order*`,
//! `nz_q`, `nz_vser`, `nz_lser`, `nz_sub`). Values are densities in V/sqrt(Hz)
//! (A/sqrt(Hz) for `inoise`).
//!
//! Bits: the sums run in a fixed order (per column in the group's call order; onoise over the
//! components in column order, hidden ones after), the same in every tier; check mode compares
//! the adjoint solutions and every listed source.

use fs_dev::api::noise::Psd;
use fs_dev::api::{Decline, Init, IterCx, Mode, Phase};
use fs_ir::output::{RowFlags, RowMeta, RowSink};
use fs_ir::{Analysis, Circuit};
use fs_lu::{C64, Scalar};

use crate::ac::{Fold, dc_step, engine_err, fold_slots, freq_list};
use crate::engine::{Engine, IterOut};
use crate::hb::Difference;
use crate::newton::Cycle;
use crate::op::op_checked;
use crate::plan::Plan;
use crate::sim::{Diag, RunStats, SimError};

/// `.noise` parameters, resolved.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NoiseSpec {
    pub freqs: Vec<f64>,
    /// `dec`/`oct` (the raw file's `log` flag).
    pub log: bool,
    /// Output node and reference node (unknown ids, 0 = ground).
    pub out: (u32, u32),
    /// Input source instance.
    pub input: u32,
    pub input_is_i: bool,
    /// `.noise ... hb`: the sideband of the input.
    pub hb: Option<Vec<i32>>,
    /// ... and the option `fs_hbside`.
    pub limit: u32,
}

fn bad(key: &str, msg: impl Into<String>) -> Decline {
    Decline::new(key, None, msg)
}

pub(crate) fn resolve(c: &Circuit, a: &Analysis) -> Result<NoiseSpec, Decline> {
    let Analysis::Noise {
        output,
        input,
        sweep,
        points,
        fstart,
        fstop,
        list,
        hb,
    } = a
    else {
        return Err(bad("core:noise:internal", "not a .noise analysis"));
    };
    let o = output.trim().to_lowercase();
    let inner = o
        .strip_prefix('v')
        .and_then(|r| r.trim_start().strip_prefix('('))
        .and_then(|r| r.strip_suffix(')'));
    let Some(inner) = inner else {
        return Err(bad(
            "lt:noise:output",
            format!(".noise output {output}: only V(node[,ref]) is supported"),
        ));
    };
    let mut it = inner.split(',');
    let n1 = it.next().and_then(|n| crate::sweep::node(c, n));
    let n2 = it.next().map_or(Some(0), |n| crate::sweep::node(c, n));
    let out = match (n1, n2, it.next()) {
        (Some(x), Some(y), None) => (x, y),
        _ => {
            return Err(bad(
                "lt:noise:output",
                format!(".noise output {output}: unknown node"),
            ));
        }
    };
    let Some((src, is_i)) = crate::sweep::find_source(c, input) else {
        return Err(bad(
            "lt:noise:input",
            format!(".noise input {input}: not an independent source"),
        ));
    };
    Ok(NoiseSpec {
        freqs: freq_list(*sweep, *points, *fstart, *fstop, list)?,
        log: matches!(sweep, fs_ir::Sweep::Dec | fs_ir::Sweep::Oct),
        out,
        input: src,
        input_is_i: is_i,
        hb: hb.clone(),
        limit: if hb.is_some() {
            crate::hb::side_option(c)?
        } else {
            0
        },
    })
}

/// Where each declared noise component goes (module docs).
pub(crate) struct Layout {
    /// Device column names (between `gain` and `V(onoise)`).
    pub names: Vec<String>,
    /// Per plan group: first declaration index.
    pub goff: Vec<usize>,
    /// Per declaration: its power slot.
    pub slot: Vec<usize>,
    pub nslots: usize,
    /// Per device column: the power slots it sums, a contiguous range `start..end` (one
    /// component, or all components of an element; summed in slot order).
    pub cols: Vec<(usize, usize)>,
}

/// LTspice's position of a device type in its `.noise` columns (probes
/// `tests/decks/noise/nz_order*`): B (its `Rpar` resistor, probe nz_brpar_order), Q, M
/// (MOS1, then MOS2, MOS3, VDMOS), C, W, D (incl. the ideal diode), L, J, R, S (SW and
/// VSWITCH), V. `key` is the kind key of the declaring group
/// (`None` for a synthetic parasitic: its element's letter decides). Letters without a measured
/// position (no LTspice element of theirs has noise we model) sort after, alphabetically.
fn type_rank(letter: char, key: Option<&str>) -> u32 {
    match key {
        Some("lt:model:MOS2") => return 21,
        Some("lt:model:MOS3") => return 22,
        Some("lt:model:VDMOS") => return 25,
        _ => {}
    }
    match letter {
        'b' => 5,
        'q' => 10,
        'm' => 20,
        'c' => 30,
        'w' => 40,
        'd' => 50,
        'l' => 60,
        'j' => 70,
        'r' => 80,
        's' => 90,
        'v' => 100,
        c => 200 + c as u32,
    }
}

/// One displayed element (top-level instance with its synthetic parasitics).
struct Elem {
    /// Sort key: device type ([`type_rank`]), then the element's model by first use in the
    /// netlist (its own index without a model), then netlist order.
    rank: u32,
    model_first: usize,
    order: usize,
    base: String,
    hidden: bool,
    /// (component, declarations).
    comps: Vec<(&'static str, Vec<usize>)>,
}

pub(crate) fn layout(p: &Plan) -> Layout {
    let c = &p.circuit;
    let mut by_name: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (i, inst) in c.instances.iter().enumerate() {
        if !inst.flags.synthetic {
            by_name.entry(inst.name.to_lowercase()).or_insert(i);
        }
    }
    // per model: the first instance (netlist order) that uses it
    let mut first_use = vec![usize::MAX; c.models.len()];
    for (i, inst) in c.instances.iter().enumerate() {
        if let Some(m) = inst.model {
            let f = &mut first_use[m as usize];
            *f = (*f).min(i);
        }
    }
    let mut elems: Vec<Elem> = Vec::new();
    let mut elem_of: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    let mut goff = Vec::new();
    let mut decl = 0usize;
    let mut decl_elem: Vec<(usize, &'static str)> = Vec::new();
    for r in &p.groups {
        let key = r.kind.key();
        goff.push(decl);
        for &(inst, comp) in &r.noise_names {
            let x = &c.instances[inst as usize];
            let lname = x.name.to_lowercase();
            let base = if x.flags.synthetic {
                lname.split('#').next().unwrap_or(&lname).to_string()
            } else {
                lname.clone()
            };
            let parent = if x.flags.synthetic {
                by_name.get(&base).copied().unwrap_or(inst as usize)
            } else {
                inst as usize
            };
            let e = *elem_of.entry(parent).or_insert_with(|| {
                let letter = base.chars().next().unwrap_or('?');
                let pm = c.instances[parent].model;
                elems.push(Elem {
                    rank: type_rank(letter, (!x.flags.synthetic).then_some(key)),
                    model_first: pm.map_or(parent, |m| first_use[m as usize]),
                    order: parent,
                    hidden: fs_ir::inside(&base),
                    base: base.clone(),
                    comps: Vec::new(),
                });
                elems.len() - 1
            });
            decl_elem.push((e, comp));
            decl += 1;
        }
    }
    for (d, &(e, comp)) in decl_elem.iter().enumerate() {
        let comps = &mut elems[e].comps;
        match comps.iter_mut().find(|(n, _)| *n == comp) {
            Some((_, v)) => v.push(d),
            None => comps.push((comp, vec![d])),
        }
    }
    let mut order: Vec<usize> = (0..elems.len()).collect();
    order.sort_by_key(|&e| {
        let el = &elems[e];
        (el.hidden, el.rank, el.model_first, el.order)
    });
    let mut slot = vec![0usize; decl];
    let (mut names, mut cols) = (Vec::new(), Vec::new());
    let mut nslots = 0;
    for &e in &order {
        let el = &elems[e];
        let first = nslots;
        for (comp, ds) in &el.comps {
            for &d in ds {
                slot[d] = nslots;
            }
            if !el.hidden && !comp.is_empty() {
                names.push(format!("V({}.{comp})", el.base));
                cols.push((nslots, nslots + 1));
            }
            nslots += 1;
        }
        if !el.hidden {
            names.push(format!("V({})", el.base));
            cols.push((first, nslots));
        }
    }
    Layout {
        names,
        goff,
        slot,
        nslots,
        cols,
    }
}

/// One noise source as its group lists it ([`list_sources`]): declaration `k` of group `gi`, a
/// current with the density `psd` that enters at unknown `a` and leaves at `b`.
pub(crate) struct Listed {
    pub gi: usize,
    pub k: usize,
    pub a: usize,
    pub b: usize,
    pub psd: fs_dev::api::noise::Psd,
    /// The density of LTspice's formula where `psd` is another (`fs_noiselin=1`).
    pub plain: Option<Psd>,
    /// The declaration and both unknowns exist.
    pub ok: bool,
}

impl Listed {
    /// The error of an invalid source or density (NaN or negative) at `f`.
    pub fn invalid(&self, f: f64) -> SimError {
        let Listed { gi, k, a, b, .. } = self;
        let psd = self.psd.at(f);
        SimError::Internal(format!(
            "invalid noise source at {f:e} Hz: group {gi}: source k={k} ({a},{b}) psd={psd:e}"
        ))
    }
}

/// The noise sources of the circuit at the operating point (after `ac_load`), in the groups'
/// call order: the order of every sum over them.
pub(crate) fn list_sources<E: Engine>(p: &Plan, e: &mut E) -> Vec<Listed> {
    let mut v = Vec::new();
    let mut add = |gi: usize, k: u32, a: u32, b: u32, psd: Psd, plain: Option<Psd>| {
        let (k, a, b) = (k as usize, a as usize, b as usize);
        let ok = k < p.groups[gi].noise_names.len() && a < p.n_unk && b < p.n_unk;
        v.push(Listed {
            gi,
            k,
            a,
            b,
            psd,
            plain,
            ok,
        });
    };
    if p.opts.noise_linear {
        e.noise_moving(&mut |gi, m| add(gi, m.k, m.a, m.b, m.psd, m.plain));
    } else {
        e.ac_noise(&mut |gi, k, a, b, psd| add(gi, k, a, b, psd, None));
    }
    v
}

/// The correlated sources (`Group::ac_noise_freq`) at `f`, after `ac_freq` at `f`: `add(group, k,
/// c)` per column with the correlation of the outputs whose adjoint solutions are `z` (by unknown,
/// ground = 0). Returns the error of the first invalid one (unknown column, a density that is
/// negative or NaN), which is not added.
pub(crate) fn correlated<E: Engine>(
    p: &Plan,
    e: &mut E,
    z: &[&[C64]],
    f: f64,
    mut add: impl FnMut(usize, usize, &[C64]),
) -> Option<SimError> {
    let mut bad = None;
    e.ac_noise_freq(z, &mut |gi, k, c| {
        let own = |o: usize| c[fs_dev::api::noise::tri(o, o)].re;
        let ok =
            (k as usize) < p.groups[gi].noise_names.len() && (0..z.len()).all(|o| own(o) >= 0.0);
        if ok {
            add(gi, k as usize, c);
        } else {
            bad.get_or_insert_with(|| {
                let v: Vec<f64> = (0..z.len()).map(own).collect();
                SimError::Internal(format!(
                    "invalid noise source at {f:e} Hz: group {gi}: column k={k} {v:?}"
                ))
            });
        }
    });
    bad
}

/// One noise source of the per-analysis table: its `pw` slot, the unknowns of its current's
/// entry and exit, and its PSD as a function of the frequency.
struct NoiseSrc {
    slot: usize,
    a: usize,
    b: usize,
    psd: fs_dev::api::noise::Psd,
}

/// The device columns of a `.noise` run: the elements that make noise in this circuit.
pub fn noise_names(p: &Plan) -> Vec<String> {
    layout(p).names
}

/// The raw column names of a `.noise` run (gain, device columns, onoise, inoise).
pub(crate) fn noise_columns(p: &Plan, spec: &NoiseSpec) -> Vec<String> {
    let mut v = vec!["gain".to_string()];
    v.extend(layout(p).names);
    v.push("V(onoise)".into());
    v.push(if spec.input_is_i {
        "inoise".into()
    } else {
        "V(inoise)".into()
    });
    v
}

/// One frequency of the per-source noise power sum (`.noise` hot loop): adds
/// `|z[a]-z[b]|^2 * psd(f)` into `pw[slot]` in table order and returns true at the first invalid
/// PSD value (NaN or negative; the caller then re-runs the listing loop). Kept out of line so its
/// codegen does not depend on `run_noise`'s body (same source cost +896M Ir inlined there);
/// the float ops and their order are those of the former inline loop, so results are
/// bit-identical.
#[inline(never)]
fn accumulate_sources(
    src_ix: &[[u32; 3]],
    src_psd: &[fs_dev::api::noise::Psd],
    z: &[C64],
    pw: &mut [f64],
    f: f64,
) -> bool {
    for (&[sl, a, b], &psd) in src_ix.iter().zip(src_psd) {
        let psd = psd.at(f);
        // the listing's test (NaN or negative)
        if psd.is_nan() || psd < 0.0 {
            return true;
        }
        let d = z[a as usize].sub(z[b as usize]);
        pw[sl as usize] += (d.re * d.re + d.im * d.im) * psd;
    }
    false
}

/// `.noise`: the OP, the small-signal load, then per frequency one factorization, the forward
/// solve (gain) and the adjoint solve (noise transfer).
pub(crate) fn run_noise<E: Engine>(
    p: &Plan,
    e: &mut E,
    sink: &mut dyn RowSink,
    stats: &mut RunStats,
    diag: Diag,
) -> Result<(), SimError> {
    let Some(spec) = &p.ss.noise else {
        return Err(SimError::NoAnalysis("noise"));
    };
    if let Some(k) = &spec.hb {
        let run = if (p.ss.hb.as_ref()).is_some_and(|h| h.osc.is_some()) {
            crate::hb::run_noise_osc
        } else {
            crate::hb::run_noise_hb
        };
        return run(p, (spec, k), e, sink, stats, diag);
    }
    let sc = dc_step(p);
    e.s2(Phase::DcOp).map_err(SimError::Internal)?;
    let mut cyc = Cycle::new(p.n_unk, p.n_decisions);
    cyc.g7_off = diag.g7_off;
    stats.op_path = op_checked(e, &sc, Phase::DcOp, stats, &mut cyc)?;
    crate::bias::at_op(p, e.x(), stats);
    let ic = IterCx {
        step: &sc,
        mode: Mode {
            phase: Phase::DcOp,
            init: Init::Float,
        },
        iter: 1,
        lin_check: false,
    };
    e.ac_load(&ic).map_err(|x| engine_err(x, "noise load"))?;
    e.ac_sweep(spec.freqs.len());
    let n_slots = p.sym.n_slots();
    let (mut g, mut c) = (vec![0.0; n_slots], vec![0.0; n_slots]);
    let freq_dep = p
        .groups
        .iter()
        .any(|r| r.ac == fs_dev::api::AcSupport::Frequency);
    {
        let a = e.ac_bufs();
        fold_slots(p, [&a.g[0], &a.g[1], &a.g[2]], &mut g);
        fold_slots(p, [&a.c[0], &a.c[1], &a.c[2]], &mut c);
    }
    if !g.iter().chain(&c).all(|v| v.is_finite()) {
        return Err(SimError::OpFailed {
            reason: "non-finite small-signal matrix (G1)".into(),
        });
    }
    // one immutable `G + jwC` system per sweep (`fs_lu::GcSys`: the LU keeps its per-sweep
    // screen terms by its id)
    let gc = fs_lu::GcSys::new(g, c);
    let (g, c) = (gc.g(), gc.c());
    let lay = layout(p);
    let cols = noise_columns(p, spec);
    // the unit input (unknown, value) and the output selector
    let inst = &p.circuit.instances[spec.input as usize];
    let unit: Vec<(usize, f64)> = if spec.input_is_i {
        vec![
            (inst.terminals[0] as usize, -1.0),
            (inst.terminals[1] as usize, 1.0),
        ]
    } else {
        vec![(inst.branch.map_or(0, |b| b as usize), 1.0)]
    };
    let (o1, o2) = (spec.out.0 as usize, spec.out.1 as usize);
    let (mut fre, mut fim) = (vec![0.0; n_slots], vec![0.0; n_slots]);
    // consecutive frequencies are solved in lanes (T1: in lockstep, `Engine::ac_noise_lanes`);
    // frequency-dependent groups keep one frequency at a time (`correlated` reads their state)
    let fold = Fold::new(p, if freq_dep { n_slots } else { 0 });
    let lanes = if freq_dep { 1 } else { fs_lu::AC_LANES };
    // frequency-dependent: the lane matrices are built here; otherwise the engine builds
    // `G + j w C` itself (`Engine::ac_noise_gc_lanes`), as `ac::run_ac` does
    let mut ys: Vec<Vec<C64>> = (0..if freq_dep { 1 } else { 0 })
        .map(|_| vec![C64::ZERO; n_slots])
        .collect();
    // G1 on `w * c[s]` for every slot without forming it (as `ac::run_ac`): every product is
    // finite iff the one with the largest |c| is (all c finite, checked above)
    let c_max = c.iter().fold(0.0f64, |m, v| fs_spec::fmax(m, v.abs()));
    let mut ws = [0.0f64; fs_lu::AC_LANES];
    // the forward right-hand side (unit input) and the adjoint one (output selector)
    let mut b0 = vec![C64::ZERO; p.n];
    for &(r, v) in &unit {
        if r != 0 {
            b0[r - 1] = C64::new(b0[r - 1].re + v, 0.0);
        }
    }
    let mut c0 = vec![C64::ZERO; p.n];
    if o1 != 0 {
        c0[o1 - 1] = C64::new(1.0, 0.0);
    }
    if o2 != 0 {
        c0[o2 - 1] = C64::new(c0[o2 - 1].re - 1.0, 0.0);
    }
    let mut bl = vec![vec![C64::ZERO; p.n]; lanes];
    let mut cl = vec![vec![C64::ZERO; p.n]; lanes];
    let mut z = vec![C64::ZERO; p.n_unk];
    // the noise source table, once per analysis in the groups' call order (the order of the
    // sums into `pw`); per frequency only `psd.at(f)` (the device's own expression) and the
    // weighting. An invalid entry (`slot == usize::MAX`) fails at the first frequency, as
    // the per-frequency listing did.
    let listed = list_sources(p, e);
    let srcs: Vec<NoiseSrc> = (listed.iter())
        .map(|s| NoiseSrc {
            slot: if s.ok {
                lay.slot[lay.goff[s.gi] + s.k]
            } else {
                usize::MAX
            },
            a: if s.ok { s.a } else { 0 },
            b: if s.ok { s.b } else { 0 },
            psd: s.psd,
        })
        .collect();
    // the table as compact arrays for the per-frequency loop: the same
    // sources, terms and order into `pw`; a table with an invalid entry keeps the listing loop
    // below (it fails at the first frequency), as does a frequency with an invalid PSD value
    let static_bad = srcs.iter().any(|s| s.slot == usize::MAX);
    let u32_of = |v: usize| u32::try_from(v).expect("noise source index fits u32");
    let src_ix: Vec<[u32; 3]> = if static_bad {
        Vec::new()
    } else {
        srcs.iter()
            .map(|s| [u32_of(s.slot), u32_of(s.a), u32_of(s.b)])
            .collect()
    };
    let src_psd: Vec<fs_dev::api::noise::Psd> = srcs.iter().map(|s| s.psd).collect();
    // `fs_noiselin=1`: the sources that are not those of LTspice's formula
    let moved: Vec<(&Listed, Psd)> = (listed.iter())
        .filter_map(|s| Some((s, s.plain.filter(|_| s.ok)?)))
        .collect();
    let mut most = Difference::default();
    let mut pw = vec![0.0; lay.nslots];
    let mut row = vec![0.0; cols.len()];
    sink.begin("noise", &cols);
    sink.meta(&RowMeta {
        axis_log: spec.log,
        plain_columns: vec![false; cols.len()],
        ..RowMeta::default()
    });
    let singular = |f: f64| SimError::OpFailed {
        reason: format!("singular AC matrix at {f:e} Hz (.noise)"),
    };
    let solve_err = |err: IterOut, f: f64| match err {
        IterOut::Mismatch => SimError::Internal("check mismatch".into()),
        IterOut::TooLarge(sz) => SimError::LuTooLarge(sz),
        _ => singular(f),
    };
    for chunk in spec.freqs.chunks(lanes) {
        if let Some(stop) = e.interrupt() {
            // (it counts them: the same number on every machine)
            chunk.iter().for_each(|_| stop());
        }
        // y = G + jwC per lane (frequency-dependent: built here with the G1 check folded in;
        // else G1 by `c_max` and the engine builds it), as in `ac::run_ac`; a failing
        // lane ends the chunk: the lanes before it are solved and written first, as one
        // frequency at a time would
        let mut m = chunk.len();
        for (l, &f) in chunk.iter().enumerate() {
            let w = 2.0 * std::f64::consts::PI * f;
            if !freq_dep {
                ws[l] = w;
                if n_slots > 0 && !(w * c_max).is_finite() {
                    m = l;
                    break;
                }
                continue;
            }
            e.ac_freq(w);
            let a = e.ac_bufs();
            fold.run([&a.fre[0], &a.fre[1], &a.fre[2]], &mut fre);
            fold.run([&a.fim[0], &a.fim[1], &a.fim[2]], &mut fim);
            let y = &mut ys[l];
            let mut fin = true;
            for s in 0..n_slots {
                let v = C64::new(g[s] + fre[s], w * c[s] + fim[s]);
                fin &= v.re.is_finite() & v.im.is_finite();
                y[s] = v;
            }
            if !fin {
                m = l;
                break;
            }
        }
        // forward: the gain from the input source; adjoint: z = Y^-T e_out
        let r = {
            let mut br: Vec<&mut [C64]> = bl[..m].iter_mut().map(Vec::as_mut_slice).collect();
            let mut cr: Vec<&mut [C64]> = cl[..m].iter_mut().map(Vec::as_mut_slice).collect();
            if freq_dep {
                for (b, cv) in br.iter_mut().zip(cr.iter_mut()) {
                    b.copy_from_slice(&b0);
                    cv.copy_from_slice(&c0);
                }
                let yr: Vec<&[C64]> = ys[..m].iter().map(Vec::as_slice).collect();
                e.ac_noise_lanes(&yr, &mut br, &mut cr)
            } else {
                e.ac_noise_gc_lanes(&gc, &ws[..m], &b0, &c0, &mut br, &mut cr)
            }
        };
        let done = match &r {
            Ok(()) => m,
            Err((l, _)) => *l,
        };
        for ((&f, b), cv) in chunk.iter().zip(&bl).zip(&cl).take(done) {
            let at = |v: &[C64], u: usize| if u == 0 { C64::ZERO } else { v[u - 1] };
            let h = at(b, o1).sub(at(b, o2));
            z[0] = C64::ZERO;
            let mut fin = true;
            for (zs, bs) in z[1..].iter_mut().zip(cv) {
                fin &= bs.re.is_finite() & bs.im.is_finite();
                *zs = *bs;
            }
            if !(fin && h.re.is_finite() && h.im.is_finite()) {
                return Err(SimError::OpFailed {
                    reason: format!("non-finite AC solution at {f:e} Hz (G1, .noise)"),
                });
            }
            pw.iter_mut().for_each(|v| *v = 0.0);
            let mut bad = static_bad;
            if !bad {
                bad = accumulate_sources(&src_ix, &src_psd, &z, &mut pw, f);
            }
            let mut bad_src: Option<SimError> = None;
            if bad {
                // the listing loop: names the first invalid source in table order
                pw.iter_mut().for_each(|v| *v = 0.0);
                for (i, s) in srcs.iter().enumerate() {
                    let psd = s.psd.at(f);
                    if s.slot == usize::MAX || psd.is_nan() || psd < 0.0 {
                        bad_src.get_or_insert_with(|| listed[i].invalid(f));
                        continue;
                    }
                    let d = z[s.a].sub(z[s.b]);
                    pw[s.slot] += (d.re * d.re + d.im * d.im) * psd;
                }
            }
            if freq_dep && bad_src.is_none() {
                bad_src = correlated(p, e, &[&z[..]], f, |gi, k, c| {
                    pw[lay.slot[lay.goff[gi] + k]] += c[0].re;
                });
            }
            if let Some(e) = bad_src {
                return Err(e);
            }
            let gain = (h.re * h.re + h.im * h.im).sqrt();
            row[0] = gain;
            for (j, &(a, b)) in lay.cols.iter().enumerate() {
                let mut s: f64 = 0.0;
                for &v in &pw[a..b] {
                    s += v;
                }
                row[1 + j] = s.sqrt();
            }
            let mut tot: f64 = 0.0;
            for &v in &pw {
                tot += v;
            }
            let onoise = tot.sqrt();
            if !onoise.is_finite() {
                return Err(SimError::OpFailed {
                    reason: format!("non-finite noise density at {f:e} Hz (G1)"),
                });
            }
            if !moved.is_empty() {
                let mut plain = tot;
                for (s, psd) in &moved {
                    let d = z[s.a].sub(z[s.b]);
                    plain += (d.re * d.re + d.im * d.im) * (psd.at(f) - s.psd.at(f));
                }
                most.see(tot, plain, f);
            }
            let n = row.len();
            row[n - 2] = onoise;
            // LTspice: inf when the gain is 0 (probe nz_adev)
            row[n - 1] = onoise / gain;
            sink.row_flags(
                f,
                &row,
                RowFlags {
                    breakpoint: false,
                    ..Default::default()
                },
            );
            stats.rows += 1;
        }
        if let Err((l, err)) = r {
            return Err(solve_err(err, chunk[l]));
        }
        if m < chunk.len() {
            return Err(SimError::OpFailed {
                reason: format!("non-finite AC matrix at {:e} Hz (G1)", chunk[m]),
            });
        }
    }
    sink.end();
    let mut linear: Vec<u32> = (moved.iter())
        .map(|(s, _)| p.groups[s.gi].noise_names[s.k].0)
        .collect();
    linear.dedup();
    most.say(p, (".noise", "", "LTspice"), &linear, stats);
    (stats.loads, stats.solves, stats.lu_fallbacks) = e.work();
    (stats.lu_branch_moved, stats.lu_branch_risk) = e.lu_branch();
    e.diagnostics(&mut stats.diagnostics);
    crate::sim::run_declined(stats)
}
