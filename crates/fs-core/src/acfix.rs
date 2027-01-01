//! `.ac` of many circuits that differ in a few named parts only: the rest of the circuit is
//! eliminated once per frequency.
//!
//! The unknowns are the *border* (everything a changing part touches) and the inside of the fixed
//! part. For the inside `Yii xi = bi - Yib xb`, so with `W = Yii^-1 [Yib bi]` a circuit needs only
//! `(Ybb - Ybi Wb + changing parts) xb = bb - Ybi Wi`: a system of the size of the border. [`Kept`] has
//! the numbers in it that do not change, made from the circuit as written. They depend on that
//! circuit and on the list of names alone, not on the circuits solved with them or their order.
//!
//! Only linear circuits: there the small signal does not depend on the operating point, which is left
//! out. That the rest is the same is tested on the circuit itself, by names ([`Kept::fits`]): a
//! changing X line may have another part, with other nodes in it, or none.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use fs_dev::api::{AcSupport, Init, IterCx, Mode, Phase};
use fs_ir::output::{RowFlags, RowSink};
use fs_ir::{Circuit, InstId, InstKind, Instance, UnknownKind, Value};
use fs_lu::{C64, ComplexLu, Pattern, PivotParams, Scalar as _, Symbolic, Tier};

use crate::ac::{AcCol, ac_column, col_value, dc_step, engine_err, fold_rows, fold_slots};
use crate::engine::{AcBufs, Engine};
use crate::newton::Cycle;
use crate::op::op_checked;
use crate::plan::{Plan, Target, class_rank};
use crate::sim::{Diag, Driver, RunStats, SimError};

/// Most output columns (each inside unknown they read costs a row per frequency).
const MAX_COLUMNS: usize = 16;
/// Most memory of the kept numbers, bytes.
const MAX_BYTES: usize = 256 << 20;
const PIVOT: PivotParams = PivotParams {
    pivtol: 0.0,
    pivrel: 1e-3,
};
const NONE: u32 = u32::MAX;

/// What stays the same of a circuit (module docs).
pub struct Kept {
    plan: Arc<Plan>,
    /// The elements that change.
    names: Vec<String>,
    moves: Vec<bool>,
    /// The border as far as the fixed part touches it, and the inside unknowns that the output
    /// columns read.
    shared: Vec<u32>,
    reads: Vec<u32>,
    /// Per frequency: per `shared` a row of matrix entries for each `shared` and the right side, then
    /// per `reads` the same of `W`.
    kept: Vec<C64>,
    /// The last small system and its pattern: most circuits have the same.
    small: Mutex<Option<(Pattern, Symbolic)>>,
}

/// Per instance: it is one of the elements `names` (lower case) or a part of one (`c1#rser`, `x1.r1`).
fn moving(c: &Circuit, names: &[String]) -> Vec<bool> {
    let of = |i: &Instance, n: &String| {
        let rest = i.name.strip_prefix(n.as_str());
        rest.is_some_and(|r| r.is_empty() || r.starts_with(['.', '#']))
    };
    (c.instances.iter())
        .map(|i| names.iter().any(|n| of(i, n)))
        .collect()
}

/// A circuit it can be done for: linear, and no changing coupling (its number stands with the two
/// inductors) or coupled inductor.
fn linear(p: &Plan, moves: &[bool]) -> bool {
    let coupled = |k: usize| p.inds.mptr[k] != p.inds.mptr[k + 1];
    p.n_cells[2] <= 1
        && p.n_decisions == 0
        && !(p.circuit.instances.iter().zip(moves)).any(|(i, &m)| m && i.kind == InstKind::Mutual)
        && !(0..p.inds.l.len()).any(|k| moves[p.inds.inst[k] as usize] && coupled(k))
}

/// The matrix entries and right-hand rows of the elements that change (`true`) or do not:
/// `f(row, column)`, the same number twice for a row.
fn places(p: &Plan, moves: &[bool], which: bool, f: &mut dyn FnMut(u32, u32)) {
    let of = |i: u32| moves.get(i as usize).copied().unwrap_or(false) == which;
    for k in p.contribs.iter().filter(|k| of(k.inst)) {
        if (k.cell as usize) < p.n_dev_cells[class_rank(k.class)] {
            match k.target {
                Target::Mat(r, q) if r != 0 && q != 0 => f(r, q),
                Target::Rhs(r) if r != 0 && which => f(r, r),
                _ => {}
            }
        }
    }
    storage(p, of, &mut |r, q, _| f(r, q));
}

/// The matrix entries of the linear capacitors and inductors of the instances `of`: `f(row, column,
/// c)` for `j w c` (as the summed cells of [`Plan`]).
fn storage(p: &Plan, of: impl Fn(u32) -> bool, f: &mut dyn FnMut(u32, u32, f64)) {
    for k in (0..p.caps.c.len()).filter(|&k| of(p.caps.inst[k])) {
        let (a, b, c) = (p.caps.a[k], p.caps.b[k], p.caps.c[k]);
        for (r, q, v) in [(a, a, c), (b, b, c), (a, b, -c), (b, a, -c)] {
            if r != 0 && q != 0 {
                f(r, q, v);
            }
        }
    }
    for k in (0..p.inds.l.len()).filter(|&k| of(p.inds.inst[k])) {
        f(p.inds.br[k], p.inds.br[k], -p.inds.l[k]);
        for m in p.inds.mptr[k] as usize..p.inds.mptr[k + 1] as usize {
            f(p.inds.br[k], p.inds.other[m], -p.inds.m[m]);
        }
    }
}

/// The unknowns the column `c` reads; `false`: it needs cells that are not made here.
fn reads(
    p: &Plan,
    a: &AcBufs,
    fixed_f: &dyn Fn(u32) -> bool,
    c: &AcCol,
    out: &mut Vec<u32>,
) -> bool {
    let caps = |l: &[(usize, f64)], out: &mut Vec<u32>| {
        out.extend(l.iter().flat_map(|&(k, _)| [p.caps.a[k], p.caps.b[k]]));
    };
    match c {
        AcCol::Unk(u) | AcCol::Signed(u, _) => out.push(*u as u32),
        AcCol::Kcl(l) => return l.iter().all(|c| reads(p, a, fixed_f, c, out)),
        AcCol::Mix(l) => return l.iter().all(|(c, _)| reads(p, a, fixed_f, c, out)),
        AcCol::Sum { mat, caps: l, .. } => {
            caps(l, out);
            out.extend(mat.iter().map(|m| m.1 as u32));
            return !mat.iter().any(|m| fixed_f(p.contribs[m.0].inst));
        }
        AcCol::Row { k, caps: l } => {
            caps(l, out);
            out.extend(a.rows[*k].iter().map(|r| r.0));
            return !fixed_f(p.probes.list[*k].0);
        }
        AcCol::Nan => {}
    }
    true
}

/// The cells at DC and the small-signal load, without an operating point.
fn load<E: Engine>(p: &Plan, e: &mut E) -> Result<(), SimError> {
    let sc = dc_step(p);
    e.s2(Phase::DcOp).map_err(SimError::Internal)?;
    e.s3(&sc, 0.0).map_err(|x| engine_err(x, "AC load"))?;
    let ic = IterCx {
        step: &sc,
        mode: Mode {
            phase: Phase::DcOp,
            init: Init::Float,
        },
        iter: 1,
        lin_check: false,
    };
    e.ac_load(&ic).map_err(|x| engine_err(x, "AC load"))
}

/// Per instance: its cells depend on the frequency in another way than `G + jwC`.
fn with_frequency(p: &Plan) -> Vec<bool> {
    let mut v = vec![false; p.circuit.instances.len()];
    for g in p.groups.iter().filter(|g| g.ac == AcSupport::Frequency) {
        g.insts.iter().for_each(|&i| v[i as usize] = true);
    }
    v
}

fn finite(v: &[C64]) -> bool {
    v.iter().all(|z| z.re.is_finite() && z.im.is_finite())
}

impl Kept {
    /// Of the circuit of `plan`, in which only the elements `names` (lower case) will change. `None`:
    /// every circuit is solved whole.
    pub(crate) fn make<E: Engine>(
        p: &Arc<Plan>,
        names: &[String],
        e: &mut E,
        diag: Diag,
        stats: &mut RunStats,
    ) -> Option<Kept> {
        let c = &*p.circuit;
        let spec = p.ss.ac.as_ref()?;
        let plain = spec.hb.is_none()
            && spec.loops.is_empty()
            && c.nets.is_empty()
            && c.savebias.is_empty()
            && !c.saves.is_empty()
            && (c.options.gshunt.is_none() && c.options.cshunt.is_none())
            && p.saves.len() <= MAX_COLUMNS;
        let moves = moving(c, names);
        let snp = c.instances.iter().any(|i| i.kind == InstKind::SParam);
        if !plain || !snp || !linear(p, &moves) {
            return None;
        }
        let of = |i: u32| moves.get(i as usize).copied().unwrap_or(false);
        let mut cyc = Cycle::new(p.n_unk, p.n_decisions);
        cyc.g7_off = diag.g7_off;
        op_checked(e, &dc_step(p), Phase::DcOp, stats, &mut cyc).ok()?;
        load(p, e).ok()?;

        // where the two parts touch the unknowns
        let (mut touch, mut rest) = (vec![false; p.n_unk], Vec::new());
        places(p, &moves, true, &mut |r, q| {
            (touch[r as usize], touch[q as usize]) = (true, true);
        });
        places(p, &moves, false, &mut |r, q| rest.push((r, q)));
        // a source between border nodes has nothing inside to solve its current with
        let mut alone: Vec<bool> = (0..p.n_unk)
            .map(|u| p.unk_kind[u] == UnknownKind::Branch)
            .collect();
        let mut both = vec![false; p.n_unk];
        for &(r, q) in &rest {
            alone[r as usize] &= touch[q as usize];
            alone[q as usize] &= touch[r as usize];
            (both[r as usize], both[q as usize]) = (true, true);
        }
        (1..p.n_unk).for_each(|u| touch[u] |= alone[u]);
        let of_all = |t: &dyn Fn(usize) -> bool| -> Vec<u32> {
            (1..p.n_unk as u32).filter(|&u| t(u as usize)).collect()
        };
        let border = of_all(&|u| touch[u] && both[u]);
        let inside = of_all(&|u| !touch[u]);
        let shared = border.len();
        let mut at = vec![NONE; p.n_unk];
        for l in [&border, &inside] {
            (l.iter().enumerate()).for_each(|(k, &u)| at[u as usize] = k as u32);
        }

        let with_f = with_frequency(p);
        let mut read = Vec::new();
        let cols: Vec<AcCol> = p.saves.iter().map(|s| ac_column(p, s)).collect();
        let fixed_f = |i: u32| with_f[i as usize] && !of(i);
        if !(cols.iter()).all(|c| reads(p, e.ac_bufs(), &fixed_f, c, &mut read)) {
            return None;
        }
        read.retain(|&u| u != 0 && !touch[u as usize]);
        read.sort_unstable();
        read.dedup();
        let (width, rows) = (shared + 1, shared + read.len());
        let size = spec.freqs.len() * rows * width;
        if 3 * shared > p.n_unk || inside.is_empty() || size * size_of::<C64>() > MAX_BYTES {
            return None;
        }

        // the fixed part alone: the cells of the others and all summed ones are 0, its own
        // capacitors and inductors are added
        let slots = &p.slot_rc;
        let own = |v: &[Vec<f64>; 3]| -> [Vec<f64>; 3] {
            std::array::from_fn(|k| {
                let cells = v[k].iter().zip(&p.cell_inst[k]).enumerate();
                cells
                    .map(|(j, (&x, &i))| {
                        if j < p.n_dev_cells[k] && !of(i) {
                            x
                        } else {
                            0.0
                        }
                    })
                    .collect()
            })
        };
        let fold = |v: &[Vec<f64>; 3], rhs: bool| {
            let o = own(v);
            let mut out = vec![0.0; if rhs { p.n_unk } else { p.sym.n_slots() }];
            let f = if rhs { fold_rows } else { fold_slots };
            f(p, [&o[0], &o[1], &o[2]], &mut out);
            out
        };
        let a = e.ac_bufs();
        let (g, mut cs) = (fold(&a.g, false), fold(&a.c, false));
        let (bre, bim) = (fold(&a.sre, true), fold(&a.sim, true));
        let slot_of: HashMap<(u32, u32), usize> =
            slots.iter().enumerate().map(|(s, &rc)| (rc, s)).collect();
        storage(p, |i| !of(i), &mut |r, q, v| cs[slot_of[&(r, q)]] += v);

        let deep = |u: u32| u != 0 && !touch[u as usize];
        let entries = slots.iter().filter(|s| deep(s.0) && deep(s.1));
        let sym = Symbolic::analyze(&Pattern {
            n: inside.len(),
            entries: entries
                .map(|s| (at[s.0 as usize], at[s.1 as usize]))
                .collect(),
            ..Pattern::default()
        })
        .ok()?;
        let place = |s: &(u32, u32)| sym.slot(at[s.0 as usize], at[s.1 as usize]);
        let mut lu = ComplexLu::new(&sym, Tier::Tape);
        let mut kept = Vec::with_capacity(size);
        for (n, &f) in spec.freqs.iter().enumerate() {
            let w = 2.0 * std::f64::consts::PI * f;
            e.ac_freq(w);
            let a = e.ac_bufs();
            let (fre, fim) = (fold(&a.fre, false), fold(&a.fim, false));
            let mut yi = vec![C64::ZERO; sym.n_slots()];
            // columns of the shared unknowns, then the right side
            let mut x = vec![vec![C64::ZERO; inside.len()]; width];
            let mut out = vec![C64::ZERO; rows * width];
            let mut back = Vec::new();
            for (s, rc) in slots.iter().enumerate() {
                let y = C64::new(g[s] + fre[s], w * cs[s] + fim[s]);
                let (r, q) = (at[rc.0 as usize] as usize, at[rc.1 as usize] as usize);
                match (deep(rc.0), deep(rc.1)) {
                    (true, true) => yi[place(rc)? as usize] = y,
                    // (an entry of the changing parts alone is 0 here)
                    (true, false) if q < shared => x[q][r] = y,
                    (false, true) if r < shared => back.push((r, q, y)),
                    (false, false) if r < shared && q < shared => out[r * width + q] = y,
                    _ => {}
                }
            }
            for u in 1..p.n_unk {
                let (b, k) = (C64::new(bre[u], bim[u]), at[u] as usize);
                if deep(u as u32) {
                    x[shared][k] = b;
                } else if k < shared {
                    out[k * width + shared] = b;
                }
            }
            if (n == 0 || lu.factor(&yi, PIVOT).is_err()) && lu.reorder(&yi, PIVOT).is_err() {
                return None;
            }
            x.iter_mut().for_each(|x| lu.solve(x));
            for &(r, i, y) in &back {
                for (q, x) in x.iter().enumerate() {
                    out[r * width + q] = out[r * width + q].sub(y.mul(x[i]));
                }
            }
            for (k, &u) in read.iter().enumerate() {
                for (q, x) in x.iter().enumerate() {
                    out[(shared + k) * width + q] = x[at[u as usize] as usize];
                }
            }
            if !finite(&out) {
                return None;
            }
            kept.extend(out);
        }

        Some(Kept {
            plan: Arc::clone(p),
            names: names.to_vec(),
            moves,
            shared: border,
            reads: read,
            kept,
            small: Mutex::default(),
        })
    }

    /// The circuit of `p` is the kept one but for the changing parts: the same input gives the same
    /// cells. Its changing instances and its numbers of `shared` and `reads`.
    fn fits(&self, p: &Plan) -> Option<(Vec<bool>, Vec<u32>, Vec<u32>)> {
        let (a, b): (&Circuit, &Circuit) = (&self.plan.circuit, &p.circuit);
        let moves = moving(b, &self.names);
        let same = a.exprs == b.exprs
            && a.options == b.options
            && a.temp.to_bits() == b.temp.to_bits()
            && self.plan.ss == p.ss
            && self.plan.columns == p.columns
            && linear(p, &moves);
        if !same {
            return None;
        }
        let names = b.unknowns.iter().enumerate();
        let id: HashMap<&str, u32> = names.map(|(k, u)| (&*u.name, k as u32)).collect();
        let to = |u: u32| id.get(&*a.unknowns[u as usize].name).copied();
        let model = |c: &Circuit, i: &Instance| i.model.map(|m| c.models[m as usize].clone());
        // as it has to stand in `b`
        let moved = |x: &Instance, y: &Instance| -> Option<Instance> {
            let mut w = x.clone();
            w.terminals = x.terminals.iter().map(|&t| to(t)).collect::<Option<_>>()?;
            w.branch = match x.branch {
                Some(t) => Some(to(t)?),
                None => None,
            };
            let name = |c: &Circuit, i: &InstId| c.instances[*i as usize].name.clone();
            if model(a, x) != model(b, y)
                || !(x.controls.iter().map(|i| name(a, i)))
                    .eq(y.controls.iter().map(|i| name(b, i)))
            {
                return None;
            }
            (w.model, w.controls) = (y.model, y.controls.clone());
            if x.kind == InstKind::SParam && y.kind == InstKind::SParam {
                let block = |c: &Circuit, i: &Instance| -> Option<fs_ir::SnpBlock> {
                    let v = i.params.iter().find(|q| q.key == "snp").map(|q| &q.value);
                    match v {
                        Some(Value::Num(n)) => c.snps.get(*n as usize).cloned(),
                        _ => None,
                    }
                };
                let (s, t) = (block(a, x)?, block(b, y)?);
                if !(Arc::ptr_eq(&s.data, &t.data) && s.dc == t.dc && s.active == t.active) {
                    return None;
                }
                w.params.clone_from(&y.params);
            }
            Some(w)
        };
        let fixed = |c: &Circuit, m: &[bool]| -> Vec<usize> {
            (0..c.instances.len()).filter(|&i| !m[i]).collect()
        };
        let (l, m) = (fixed(a, &self.moves), fixed(b, &moves));
        let all = l.len() == m.len()
            && l.iter().zip(&m).all(|(&i, &j)| {
                let (x, y) = (&a.instances[i], &b.instances[j]);
                x.name == y.name && moved(x, y).as_ref() == Some(y)
            });
        let ids = |l: &[u32]| l.iter().map(|&u| to(u)).collect::<Option<Vec<u32>>>();
        all.then_some((moves, ids(&self.shared)?, ids(&self.reads)?))
    }

    /// `.ac` of the circuit of `p`; `false`: it has to be solved whole, nothing was written.
    pub(crate) fn run<E: Engine>(
        &self,
        p: &Plan,
        e: &mut E,
        sink: &mut dyn RowSink,
        stats: &mut RunStats,
    ) -> Result<bool, SimError> {
        let (Some(spec), Some((moves, shared, inside))) = (p.ss.ac.as_ref(), self.fits(p)) else {
            return Ok(false);
        };
        load(p, e)?;
        // the border: `shared`, then what is of the changing parts alone
        let (k, width) = (shared.len(), shared.len() + 1);
        let mut at = vec![NONE; p.n_unk];
        let mut border = shared;
        (border.iter().enumerate()).for_each(|(j, &u)| at[u as usize] = j as u32);
        let mut pairs = Vec::new();
        places(p, &moves, true, &mut |r, q| {
            for u in [r, q] {
                if at[u as usize] == NONE {
                    at[u as usize] = border.len() as u32;
                    border.push(u);
                }
            }
            pairs.push((at[r as usize], at[q as usize]));
        });
        let n = border.len();
        let mut apart = true;
        places(p, &moves, false, &mut |r, q| {
            apart &= [r, q]
                .iter()
                .all(|&u| at[u as usize] == NONE || (at[u as usize] as usize) < k);
        });
        let of = |i: u32| moves.get(i as usize).copied().unwrap_or(false);
        let with_f = with_frequency(p);
        let cols: Vec<AcCol> = p.saves.iter().map(|s| ac_column(p, s)).collect();
        let mut read = Vec::new();
        let fixed_f = |i: u32| with_f[i as usize] && !of(i);
        let known = (cols.iter()).all(|c| reads(p, e.ac_bufs(), &fixed_f, c, &mut read))
            && (read.iter()).all(|&u| u == 0 || at[u as usize] != NONE || inside.contains(&u));
        if !apart || !known {
            return Ok(false);
        }
        pairs.extend((0..(k * k) as u32).map(|j| (j / k as u32, j % k as u32)));
        pairs.sort_unstable();
        pairs.dedup();
        let pattern = Pattern {
            n,
            entries: pairs,
            ..Pattern::default()
        };
        let small = {
            let mut last = self.small.lock().unwrap_or_else(|e| e.into_inner());
            match &*last {
                Some((q, s)) if *q == pattern => s.clone(),
                _ => {
                    let s = Symbolic::analyze(&pattern)
                        .map_err(|e| SimError::Internal(format!("small AC system: {e:?}")))?;
                    last.insert((pattern, s)).1.clone()
                }
            }
        };
        let slot =
            |r: u32, q: u32| small.slot(at[r as usize], at[q as usize]).unwrap_or(NONE) as usize;
        // the changing parts: G and C per entry, and the entries that depend on the frequency
        let mut gc = vec![(0.0, 0.0); small.n_slots()];
        let (mut own_b, mut cells) = (vec![C64::ZERO; n], Vec::new());
        let a = e.ac_bufs();
        for x in p.contribs.iter().filter(|x| of(x.inst)) {
            let (l, j) = (class_rank(x.class), x.cell as usize);
            match x.target {
                _ if j >= p.n_dev_cells[l] => {}
                Target::Mat(r, q) => {
                    let s = &mut gc[slot(r, q)];
                    *s = (s.0 + a.g[l][j], s.1 + a.c[l][j]);
                    if with_f[x.inst as usize] {
                        cells.push((slot(r, q), l, j));
                    }
                }
                Target::Rhs(r) => {
                    let b = &mut own_b[at[r as usize] as usize];
                    *b = C64::new(b.re + a.sre[l][j], b.im + a.sim[l][j]);
                }
            }
        }
        storage(p, of, &mut |r, q, v| gc[slot(r, q)].1 += v);
        let dense: Vec<u32> = (0..k * k)
            .map(|j| small.slot((j / k) as u32, (j % k) as u32).unwrap_or(NONE))
            .collect();

        sink.begin("ac", &p.columns);
        let mut meta = p.meta.clone();
        meta.axis_log = spec.log;
        sink.meta(&meta);
        let mut lu = ComplexLu::new(&small, Tier::Tape);
        let mut x = vec![C64::ZERO; p.n_unk];
        let mut row = vec![0.0; 2 * cols.len()];
        const L: usize = fs_lu::AC_LANES;
        // (other output columns read the frequency cells of the last `ac_freq`)
        let plain = |c: &AcCol| matches!(c, AcCol::Unk(_) | AcCol::Signed(..));
        let lanes = if cells.is_empty() || cols.iter().all(plain) {
            L
        } else {
            1
        };
        let mut ys = vec![vec![C64::ZERO; small.n_slots()]; lanes];
        let mut bs = vec![vec![C64::ZERO; n]; lanes];
        let block = (k + inside.len()) * width;
        let mut ordered = false;
        let all = spec
            .freqs
            .chunks(lanes)
            .zip(self.kept.chunks(lanes * block));
        for (fs, kept) in all {
            if let Some(stop) = e.interrupt() {
                fs.iter().for_each(|_| stop());
            }
            for (l, (&f, kept)) in fs.iter().zip(kept.chunks(block)).enumerate() {
                let w = 2.0 * std::f64::consts::PI * f;
                let (y, b) = (&mut ys[l], &mut bs[l]);
                for (y, &(g, c)) in y.iter_mut().zip(&gc) {
                    *y = C64::new(g, w * c);
                }
                if !cells.is_empty() {
                    e.ac_freq_of(w, &moves);
                    let a = e.ac_bufs();
                    for &(s, l, j) in &cells {
                        y[s] = C64::new(y[s].re + a.fre[l][j], y[s].im + a.fim[l][j]);
                    }
                }
                b.copy_from_slice(&own_b);
                for (r, kept) in kept.chunks(width).take(k).enumerate() {
                    for (&s, v) in dense[r * k..].iter().zip(&kept[..k]) {
                        let y = &mut y[s as usize];
                        *y = C64::new(y.re + v.re, y.im + v.im);
                    }
                    b[r] = C64::new(b[r].re + kept[k].re, b[r].im + kept[k].im);
                }
            }
            let mut done = 0;
            if ordered && fs.len() == lu.lanes() {
                let yr: Vec<&[C64]> = ys.iter().map(Vec::as_slice).collect();
                let mut br: Vec<&mut [C64]> = bs.iter_mut().map(Vec::as_mut_slice).collect();
                done = lu.factor_solve_lanes(&yr, &mut br, PIVOT);
            }
            for l in done..fs.len() {
                if !(ordered && lu.factor(&ys[l], PIVOT).is_ok()) {
                    lu.reorder(&ys[l], PIVOT).map_err(|_| SimError::OpFailed {
                        reason: format!("singular AC matrix at {:e} Hz", fs[l]),
                    })?;
                    ordered = true;
                }
                lu.solve(&mut bs[l]);
            }
            for ((&f, b), kept) in fs.iter().zip(&bs).zip(kept.chunks(block)) {
                if !finite(b) {
                    return Err(SimError::OpFailed {
                        reason: format!("non-finite AC solution at {f:e} Hz (G1)"),
                    });
                }
                (border.iter().zip(b)).for_each(|(&u, v)| x[u as usize] = *v);
                for (&u, w) in inside.iter().zip(kept[k * width..].chunks(width)) {
                    let sum = w
                        .iter()
                        .zip(b)
                        .take(k)
                        .fold(w[k], |s, (w, v)| s.sub(w.mul(*v)));
                    x[u as usize] = sum;
                }
                let w = 2.0 * std::f64::consts::PI * f;
                for (o, c) in row.chunks_exact_mut(2).zip(&cols) {
                    let v = col_value(p, e.ac_bufs(), &x, w, !cells.is_empty(), c);
                    (o[0], o[1]) = (v.re, v.im);
                }
                sink.row_flags(f, &row, RowFlags::default());
                stats.rows += 1;
            }
        }
        sink.end();
        e.diagnostics(&mut stats.diagnostics);
        Ok(true)
    }
}

/// [`Kept::make`] on the engine of a [`crate::Sim`].
pub(crate) struct KeepDriver<'a> {
    pub plan: &'a Arc<Plan>,
    pub names: &'a [String],
    pub kept: Option<Kept>,
}

impl Driver for KeepDriver<'_> {
    fn run<E: Engine>(&mut self, e: &mut E, st: &mut RunStats, d: Diag) -> Result<(), SimError> {
        self.kept = Kept::make(self.plan, self.names, e, d, st);
        Ok(())
    }
}

/// [`Kept::run`] on it.
pub(crate) struct KeptDriver<'a, 's> {
    pub p: &'a Plan,
    pub kept: &'a Kept,
    pub sink: &'s mut dyn RowSink,
    pub done: bool,
}

impl Driver for KeptDriver<'_, '_> {
    fn run<E: Engine>(&mut self, e: &mut E, st: &mut RunStats, _: Diag) -> Result<(), SimError> {
        self.done = self.kept.run(self.p, e, self.sink, st)?;
        Ok(())
    }
}
