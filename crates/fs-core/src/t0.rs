//! T0: the reference tier, the executable spec. Plain scalar loops: explicit
//! per-target contribution lists built here from the planner's raw declarations and folded
//! literally, per-instance linear C/L formulas (4.3), scalar LTE and convergence
//! loops (4.3, 4.4). Devices are called with `Tier::Ref`; every device cell is poisoned before
//! evaluation and checked afterwards (the "write every cell" contract).
#![forbid(unsafe_code)]

use fs_dev::api::{StepCx, Tier as DevTier};
use fs_ir::UnknownKind;
use fs_spec::{fmax, fmin};

use crate::coeffs::{LteStep, flow, history};
use crate::engine::{Bufs, LteMin, TierImpl};
use crate::lu;
use crate::plan::{Plan, Target, class_rank};

pub(crate) struct T0 {
    /// Per matrix slot: (class rank, cell) in fold order.
    mat: Vec<Vec<(usize, u32)>>,
    /// Per RHS row.
    rhs: Vec<Vec<(usize, u32)>>,
    has_iter: Vec<bool>,
}

fn fold(init: f64, list: &[(usize, u32)], rank: usize, cells: &[f64]) -> f64 {
    let mut acc = init;
    for &(r, c) in list {
        if r == rank {
            acc += cells[c as usize];
        }
    }
    acc
}

impl TierImpl for T0 {
    const DEV: DevTier = DevTier::Ref;
    const LU: lu::Tier = lu::Tier::Ref;
    const POISON: bool = true;

    fn build(p: &Plan) -> Self {
        // (rank, inst, seq, cell) per target, sorted: CONST, STEP, ITER; each in canonical
        // order (instance, then schema order).
        let mut mat: Vec<Vec<(usize, u32, u32, u32)>> = vec![Vec::new(); p.sym.n_slots()];
        let mut rhs: Vec<Vec<(usize, u32, u32, u32)>> = vec![Vec::new(); p.n_unk];
        for c in &p.contribs {
            let e = (class_rank(c.class), c.inst, c.seq, c.cell);
            match c.target {
                Target::Mat(..) => mat[c.index as usize].push(e),
                Target::Rhs(r) => rhs[r as usize].push(e),
            }
        }
        let finish = |v: Vec<Vec<(usize, u32, u32, u32)>>| -> Vec<Vec<(usize, u32)>> {
            v.into_iter()
                .map(|mut l| {
                    l.sort();
                    l.into_iter().map(|(r, _, _, c)| (r, c)).collect()
                })
                .collect()
        };
        let mat = finish(mat);
        let has_iter = mat.iter().map(|l| l.iter().any(|&(r, _)| r == 2)).collect();
        T0 {
            mat,
            rhs: finish(rhs),
            has_iter,
        }
    }

    fn s2_fold(&mut self, _p: &Plan, b: &mut Bufs) {
        for (s, l) in self.mat.iter().enumerate() {
            b.a_const[s] = fold(0.0, l, 0, &b.cells[0]);
        }
        for (r, l) in self.rhs.iter().enumerate() {
            b.rhs_const[r] = fold(0.0, l, 0, &b.cells[0]);
        }
    }

    fn s3_fold(&mut self, p: &Plan, b: &mut Bufs, gmin: f64) {
        for (s, l) in self.mat.iter().enumerate() {
            b.a_step[s] = fold(b.a_const[s], l, 1, &b.cells[1]);
            if !self.has_iter[s] {
                // the full fold of a slot without ITER contributions, known at S3
                let mut v = b.a_step[s];
                if p.slot_diag[s] && gmin != 0.0 {
                    v += gmin;
                }
                b.a[s] = v;
            }
        }
        for (r, l) in self.rhs.iter().enumerate() {
            b.rhs_step[r] = fold(b.rhs_const[r], l, 1, &b.cells[1]);
        }
    }

    fn iter_fold(&mut self, p: &Plan, b: &mut Bufs, gmin: f64) {
        for (s, l) in self.mat.iter().enumerate() {
            let mut v = fold(b.a_step[s], l, 2, &b.cells[2]);
            if p.slot_diag[s] && gmin != 0.0 {
                v += gmin;
            }
            b.a[s] = v;
        }
        for (r, l) in self.rhs.iter().enumerate() {
            b.rhs[r] = fold(b.rhs_step[r], l, 2, &b.cells[2]);
        }
    }

    fn step_finite(&self, _p: &Plan, b: &Bufs) -> bool {
        b.a_step.iter().all(|v| v.is_finite()) && b.rhs_step.iter().all(|v| v.is_finite())
    }

    fn iter_finite(&self, _p: &Plan, b: &Bufs) -> bool {
        b.a.iter().all(|v| v.is_finite()) && b.rhs.iter().all(|v| v.is_finite())
    }

    fn x_finite(&self, x: &[f64]) -> bool {
        x.iter().all(|v| v.is_finite())
    }

    fn conv_test(&self, p: &Plan, old: &[f64], new: &[f64]) -> bool {
        let o = &p.opts;
        for i in 1..p.n_unk {
            let tol0 = match p.unk_kind[i] {
                UnknownKind::Branch => o.abstol,
                _ => o.vntol,
            };
            let tol = o.reltol * fmax(old[i].abs(), new[i].abs()) + tol0;
            // x_new is finite here (checked first), so `>` equals `!(<=)`
            if (new[i] - old[i]).abs() > tol {
                return false;
            }
        }
        true
    }

    fn lin_step(&mut self, p: &Plan, b: &mut Bufs, sc: &StepCx, op: bool) {
        let (m, o, ag) = (sc.method, sc.order, &sc.ag);
        let c = &p.caps;
        for k in 0..c.c.len() {
            let (q, i) = ((c.q_base as usize) + k, (c.i_base as usize) + k);
            let qh = [b.st[1][q], b.st[2][q], b.st[3][q]];
            let h = history(m, o, ag, qh, b.st[1][i]);
            b.cells[1][c.cell_a[k] as usize] = -h;
            b.cells[1][c.cell_b[k] as usize] = h;
        }
        for g in &p.cagg {
            b.cells[1][g.cell as usize] = g.c_value(ag[0], op);
        }
        let l = &p.inds;
        for k in 0..l.l.len() {
            let (f, v) = ((l.phi_base as usize) + k, (l.v_base as usize) + k);
            let fh = [b.st[1][f], b.st[2][f], b.st[3][f]];
            b.cells[1][l.cell[k] as usize] = history(m, o, ag, fh, b.st[1][v]);
        }
        for g in &p.lagg {
            b.cells[1][g.cell as usize] = -(ag[0] * g.sum);
        }
    }

    fn lin_accept(&mut self, p: &Plan, b: &mut Bufs, sc: &StepCx) {
        let (m, o, ag) = (sc.method, sc.order, &sc.ag);
        let c = &p.caps;
        for k in 0..c.c.len() {
            let (q, i) = ((c.q_base as usize) + k, (c.i_base as usize) + k);
            let v = b.x[c.a[k] as usize] - b.x[c.b[k] as usize];
            let q0 = c.c[k] * v;
            let qh = [b.st[1][q], b.st[2][q], b.st[3][q]];
            let i0 = flow(m, o, ag, q0, qh, b.st[1][i]);
            b.st[0][q] = q0;
            b.st[0][i] = i0;
        }
        let l = &p.inds;
        for k in 0..l.l.len() {
            let (f, v) = ((l.phi_base as usize) + k, (l.v_base as usize) + k);
            let phi0 = flux(p, &b.x, k);
            let fh = [b.st[1][f], b.st[2][f], b.st[3][f]];
            let v0 = flow(m, o, ag, phi0, fh, b.st[1][v]);
            b.st[0][f] = phi0;
            b.st[0][v] = v0;
        }
    }

    fn lin_init(&mut self, p: &Plan, b: &mut Bufs, uic: bool) {
        let c = &p.caps;
        for k in 0..c.c.len() {
            let v = if uic && !c.ic[k].is_nan() {
                c.ic[k]
            } else {
                b.x[c.a[k] as usize] - b.x[c.b[k] as usize]
            };
            b.st[0][(c.q_base as usize) + k] = c.c[k] * v;
            b.st[0][(c.i_base as usize) + k] = 0.0;
        }
        let l = &p.inds;
        for k in 0..l.l.len() {
            b.st[0][(l.phi_base as usize) + k] = flux(p, &b.x, k);
            b.st[0][(l.v_base as usize) + k] = 0.0;
        }
        if !uic {
            ic_start_fluxes(p, &b.x, &mut b.st[0]);
        }
    }

    fn lte_min(&mut self, p: &Plan, b: &Bufs, l: &LteStep) -> LteMin {
        let mut rmin = f64::INFINITY;
        let mut nan = false;
        let mut unres = false;
        for &(q, i) in &p.lte {
            let (q, i) = (q as usize, i as usize);
            let qs = [b.st[0][q], b.st[1][q], b.st[2][q], b.st[3][q]];
            let (r, u) = l.ratio_x(qs, b.st[0][i], b.st[1][i]);
            if r.is_nan() {
                nan = true;
            }
            unres |= u;
            rmin = fmin(rmin, r);
        }
        (rmin, nan, unres)
    }
}

/// The starting fluxes of the inductors with an `ic=` hold share
/// ([`crate::plan::LinInds::ic_frac`]) after a transient OP (no `uic`): the self term uses the
/// state current `i_s = ic + frac*(x[br] - ic)` (LTspice 17.2.4 `l_ic_rser0`, `tg_ic_l_op`: the
/// `1e-5` S `Rser = 0` part of the hold is not in the state current), the mutual terms keep
/// `x[other]` as in [`flux`]. Every other inductor keeps the flux already stored. Shared by
/// T0 and T1 (same expressions, same bits).
pub(crate) fn ic_start_fluxes(p: &Plan, x: &[f64], s0: &mut [f64]) {
    let l = &p.inds;
    if !l.any_ic_frac {
        return;
    }
    for k in 0..l.l.len() {
        let frac = l.ic_frac[k];
        if frac.is_nan() {
            continue;
        }
        let ic = l.ic[k];
        let i_s = ic + frac * (x[l.br[k] as usize] - ic);
        let mut phi = l.l[k] * i_s;
        for j in l.mptr[k] as usize..l.mptr[k + 1] as usize {
            phi += l.m[j] * x[l.other[j] as usize];
        }
        s0[(l.phi_base as usize) + k] = phi;
    }
}

/// Flux of inductor k: `L*x[br]`, then `+ M*x[other]` per mutual in canonical order.
pub(crate) fn flux(p: &Plan, x: &[f64], k: usize) -> f64 {
    let l = &p.inds;
    let mut phi = l.l[k] * x[l.br[k] as usize];
    for j in l.mptr[k] as usize..l.mptr[k + 1] as usize {
        phi += l.m[j] * x[l.other[j] as usize];
    }
    phi
}
