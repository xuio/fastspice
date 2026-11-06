//! Small signal of the stateful expression functions of behavioral sources (`ddt`,
//! `sdt`/`idt`, `delay`/`absdelay`) in `.ac` and `.noise`.
//!
//! **Rule (LTspice 17.2.4, probes `tests/decks/devprobe/tg_bfunc_*`, `bp_bfunc_ac_forms`,
//! `bp_mix_*`).** Each call is linearised in frequency at the operating point: `ddt` is `jw`,
//! `idt`/`sdt` `1/(jw)` (its `ic` does not enter; while its reset is true at the OP the value is
//! `ic` and its small signal `d(ic)`), `delay`/`absdelay` `exp(-jw*td)` with `td` the delay at the
//! OP (`td <= 0`: `exp(0)`), applied to the small signal of the call's argument; everything around
//! the calls is the ordinary Jacobian at the OP (lazy `if`: the arm selected at the OP). Nested
//! calls compose by the chain rule. The DC Jacobian the group stamps (the OP forms of the state
//! parameters: `ddt` 0, `idt` 0 plus `d(ic)`, `delay` 1) stays the `.tf`'s and AC's `G`; the
//! frequency part adds the difference.
//!
//! **Computation.** Per lane with stateful calls, a second canonical form ([`Canon::for_ac`])
//! carries each call's value as a pseudo-variable `u_k`. One T0 evaluation at the OP gives the
//! root's partial derivatives `fx` (real variables) and `fu` (call values), and for every call
//! those of its argument `ax`, `au`. Call `k`'s argument only depends on calls nested inside it,
//! which come earlier in canonical order, so per frequency and real variable `j`
//! `U_k = H_k (ax[k][j] + sum_{m<k} au[k][m] U_m)` by forward substitution and the small-signal
//! derivative is `fx[j] + sum_k fu[k] U_k`. Shared scalar code of every tier (T0 only, fs-libm
//! `cos`/`sin`): bit-identical across tiers and platforms.
//!
//! **Safety.** A call whose result is needed with a non-finite partial derivative is an
//! evaluation error (G1, loud); a non-finite frequency stamp (e.g. `idt` at `w = 0`) fails the
//! core's G1 check of the AC matrix.

use fs_expr::{CallKind, Canon, EvalOut, T0};

use fs_ir::{InstId, UnknownId};

use crate::api::CellId;

/// One behavioral-source lane with stateful calls in a small-signal analysis.
pub(crate) struct SsLane {
    /// Shape and lane in the group.
    pub(crate) shape: usize,
    pub(crate) lane: usize,
    pub(crate) inst: InstId,
    canon: Canon,
    t0: T0,
    eo: EvalOut,
    /// Real variables, calls.
    nv: usize,
    kinds: Vec<CallKind>,
    /// Matrix cells per real variable: `(primary, secondary)` (secondary 0 = none).
    cells: Vec<(CellId, CellId)>,
    /// From the OP (`load`): stamp factors of the primary and secondary cell, active (the root
    /// is not saturated), the DC Jacobian, the partials, the delays, the needed calls.
    fac: [f64; 2],
    active: bool,
    jdc: Vec<f64>,
    fx: Vec<f64>,
    fu: Vec<f64>,
    ax: Vec<f64>,
    au: Vec<f64>,
    tau: Vec<f64>,
    need: Vec<bool>,
    /// Scratch per call: `U_k` (re, im).
    u: Vec<(f64, f64)>,
    /// The lane's matrix rows (V=: the branch; I=/R=: p, n) and whether an `idt` takes part
    /// in its small signal at the OP (`.tf`: DC gain undefined).
    rows: Vec<UnknownId>,
    idt_live: bool,
}

/// Output kind of the lane (the stamp's dependence on the root's derivative).
#[derive(Clone, Copy)]
pub(crate) enum SsOut {
    /// V=: branch-row cell `-d`.
    V,
    /// I=: `+d` at p, `-d` at n.
    I,
    /// R=: `-i/R * d` at p, `+i/R * d` at n (`i = V(p,n)/R`).
    R,
}

impl SsLane {
    /// `canon` from [`Canon::for_ac`] of the lane's expression; `cells` per real variable.
    pub(crate) fn new(
        shape: usize,
        lane: usize,
        inst: InstId,
        canon: Canon,
        cells: Vec<(CellId, CellId)>,
        rows: Vec<UnknownId>,
    ) -> SsLane {
        let nv = canon.vars.len();
        let k = canon.calls.len();
        let kinds = canon.calls.iter().map(|c| c.kind).collect();
        let t0 = T0::new(&canon);
        let eo = EvalOut::new(canon.roots.len(), canon.n_vars(), canon.decisions.len());
        SsLane {
            shape,
            lane,
            inst,
            canon,
            t0,
            eo,
            nv,
            kinds,
            cells,
            fac: [0.0; 2],
            active: false,
            jdc: vec![0.0; nv],
            fx: vec![0.0; nv],
            fu: vec![0.0; k],
            ax: vec![0.0; k * nv],
            au: vec![0.0; k * k],
            tau: vec![0.0; k],
            need: vec![false; k],
            u: vec![(0.0, 0.0); k],
            rows,
            idt_live: false,
        }
    }

    /// The OP state parameters of the lane's calls (the `pars` tail of a T0 evaluation).
    pub(crate) fn op_spars(&self, out: &mut Vec<f64>) {
        let base = out.len();
        out.resize(base + self.canon.n_spars, 0.0);
        for c in &self.canon.calls {
            let v = crate::bstate::op_spars(c.kind);
            for (j, &x) in v[..c.kind.n_spars()].iter().enumerate() {
                out[base + c.spar as usize + j] = x;
            }
        }
    }

    /// At the OP: `vars` the real variables' values, `pars` the leaf then state parameters
    /// (OP forms), `f`/`jdc` the value and the Jacobian the group stamped at the OP (state
    /// canon), `kind` with `vpn` (R=: `V(p) - V(n)`). Err: a needed partial is not finite.
    pub(crate) fn load(
        &mut self,
        vars: &[f64],
        pars: &[f64],
        f: f64,
        jdc: &[f64],
        kind: SsOut,
        vpn: f64,
    ) -> Result<(), ()> {
        let (nv, k) = (self.nv, self.kinds.len());
        let nt = nv + k;
        let mut xin = Vec::with_capacity(nt);
        xin.extend_from_slice(vars);
        xin.resize(nt, 0.0);
        self.t0.eval(&self.canon, &xin, pars, &mut self.eo);
        let eo = &self.eo;
        self.jdc.copy_from_slice(jdc);
        self.fx.copy_from_slice(&eo.tans[..nv]);
        self.fu.copy_from_slice(&eo.tans[nv..nt]);
        for (q, c) in self.canon.calls.iter().enumerate() {
            let r = c.roots[0] as usize * nt;
            self.ax[q * nv..(q + 1) * nv].copy_from_slice(&eo.tans[r..r + nv]);
            self.au[q * k..(q + 1) * k].copy_from_slice(&eo.tans[r + nv..r + nt]);
            self.tau[q] = if c.kind == CallKind::Delay {
                fs_spec::fmax(eo.values[c.roots[1] as usize], 0.0)
            } else {
                0.0
            };
        }
        // needed calls: the root depends on them, directly or through a needed outer call
        for q in (0..k).rev() {
            self.need[q] =
                self.fu[q] != 0.0 || (q + 1..k).any(|m| self.need[m] && self.au[m * k + q] != 0.0);
        }
        let mut ok = !eo.flags[0] && f.is_finite() && self.fx.iter().all(|v| v.is_finite());
        for q in 0..k {
            if !self.need[q] {
                continue;
            }
            ok &= self.fu[q].is_finite()
                && self.tau[q].is_finite()
                && self.ax[q * nv..(q + 1) * nv].iter().all(|v| v.is_finite())
                && self.au[q * k..q * k + q].iter().all(|v| v.is_finite());
        }
        if !ok {
            return Err(());
        }
        // an idt that is needed and whose argument has a small signal (IEEE: 1/(j0) times
        // anything, 0 included, is NaN in LTspice's stamps)
        self.idt_live = (0..k).any(|q| {
            self.need[q]
                && self.kinds[q] == CallKind::Idt
                && (self.ax[q * nv..(q + 1) * nv].iter().any(|&v| v != 0.0)
                    || self.au[q * k..q * k + q].iter().any(|&v| v != 0.0))
        });
        // a saturated root has derivative 0 in the stamps (behavioral `stamp_lane`): keep it
        self.active = match kind {
            SsOut::V | SsOut::I => f.abs() != fs_expr::prim::BIG,
            SsOut::R => true,
        };
        self.fac = match kind {
            SsOut::V => [-1.0, 0.0],
            SsOut::I => [1.0, -1.0],
            SsOut::R => {
                // r = 0 carries no current at the OP (behavioral `r_gi`; else the
                // OP failed): no dr term
                let ig = if f != 0.0 { (vpn / f) / f } else { 0.0 };
                [-ig, ig]
            }
        };
        Ok(())
    }

    /// Frequency part at angular frequency `omega`: adds `fac * (d(omega) - jdc)` per real
    /// variable into `re`/`im` at the lane's cells.
    pub(crate) fn freq(&mut self, omega: f64, re: &mut [f64], im: &mut [f64]) {
        if !self.active {
            return;
        }
        let (nv, k) = (self.nv, self.kinds.len());
        for j in 0..nv {
            let (mut dr, mut di) = (self.fx[j], 0.0);
            for q in 0..k {
                if !self.need[q] {
                    self.u[q] = (0.0, 0.0);
                    continue;
                }
                let (mut ar, mut ai) = (self.ax[q * nv + j], 0.0);
                for m in 0..q {
                    let a = self.au[q * k + m];
                    if a != 0.0 {
                        ar += a * self.u[m].0;
                        ai += a * self.u[m].1;
                    }
                }
                let (hr, hi) = transfer(self.kinds[q], omega, self.tau[q]);
                let u = (hr * ar - hi * ai, hr * ai + hi * ar);
                self.u[q] = u;
                let g = self.fu[q];
                if g != 0.0 {
                    dr += g * u.0;
                    di += g * u.1;
                }
            }
            let (dr, di) = (dr - self.jdc[j], di);
            let (c0, c1) = self.cells[j];
            re[c0 as usize] += self.fac[0] * dr;
            im[c0 as usize] += self.fac[0] * di;
            if c1 != 0 {
                re[c1 as usize] += self.fac[1] * dr;
                im[c1 as usize] += self.fac[1] * di;
            }
        }
    }
}

impl SsLane {
    /// `.tf`: the lane's rows if an `idt` takes part in its small signal (module docs).
    pub(crate) fn tf_undefined(&self, sink: &mut dyn FnMut(UnknownId)) {
        if self.idt_live {
            for &r in &self.rows {
                if r != fs_ir::GROUND {
                    sink(r);
                }
            }
        }
    }
}

/// Transfer function of a call at `omega` (module docs): `jw`, `1/(jw) = -j/w`,
/// `exp(-jw tau)`.
fn transfer(kind: CallKind, omega: f64, tau: f64) -> (f64, f64) {
    match kind {
        CallKind::Ddt => (0.0, omega),
        CallKind::Idt => (0.0, -1.0 / omega),
        // not in a small-signal canon (`Canon::for_ac` passes x through): identity
        CallKind::Hold => (1.0, 0.0),
        CallKind::Delay => {
            let a = omega * tau;
            (fs_libm::cos(a), -fs_libm::sin(a))
        }
    }
}
