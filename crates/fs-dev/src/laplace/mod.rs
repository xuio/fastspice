//! Laplace sources: `E/G ... Laplace=H(s)` and `E/G ... LAPLACE {in} = {H(s)}`.
//! Evidence: probes `lap_tran`, `lap_dflt`, `lap_op`, `lap_dcin`, `lap_int`, `lap_int0`,
//! `lap_uic`.
//!
//! The front end expands H(s) = N(s)/D(s) exactly (ascending coefficients, proper). The kind
//! realizes it as a **controller-canonical state space in normalized time** `p = s*tau`,
//! `tau = (|a_n|/|a_0|)^(1/n)`:
//! - internal unknowns `w_0..w_{n-1}` (`<inst>#w<k>`, voltage-like, all of the input's order
//!   of magnitude), each with a linear capacitance `tau` to ground (the core integrates them
//!   with its method and order and runs LTE on them like any capacitor);
//! - rows: `tau*w_k' - w_{k+1} = 0` (k < n-1), `tau*w_{n-1}' + sum_k alpha_k*w_k - u = 0`;
//! - output `y = sum_k beta'_k*w_k + d*u` (`d` = direct feedthrough), stamped as the E branch
//!   equation `v(p) - v(n) - y = 0` or as the G current `y` from p through the source to n;
//! - `alpha_k = (a_k/a_n)*tau^(n-k)`, `beta_k = (b_k/a_n)*tau^(n-k)`, `d = beta_n`,
//!   `beta'_k = beta_k - d*alpha_k`.
//!
//! DC (OP and the transient's OP): `y = H(0)*u`. `a_0 = 0` (a pole at s = 0) is declined like
//! LTspice's "The Laplacian is singular at DC." A linear input (sums/differences/constant
//! multiples of node voltages and branch currents) makes every stamp CONST; any other input
//! expression is evaluated per iteration (fs-expr T0, shared by both tiers) and stamped
//! linearized (ITER).

mod delayed;
pub mod hexpr;
pub mod polesum;
pub mod split;

use fs_expr::{Canon, EvalOut, T0};
use fs_ir::{ExprNode, ExprPool, InstId, InstKind, Leaf, Op, UnknownId, UnknownKind, Value};

use self::delayed::{Block, DelayLane};
use self::split::Part;
use crate::api::{
    CellId, Class, Decisions, Decline, DeviceKind, Diagnostic, EvalError, Group, Init, IterCx,
    IterStatus, Phase, PhaseCx, PlanCx, States, StepCx, Tier,
};

/// The normalized realization of one H(s).
#[derive(Clone, Debug, PartialEq)]
pub struct Realization {
    /// Normalization time constant (1 for n = 0).
    pub tau: f64,
    /// `alpha_0..alpha_{n-1}` (the monic denominator in p, leading 1 implied).
    pub alpha: Vec<f64>,
    /// `beta'_0..beta'_{n-1}`.
    pub beta: Vec<f64>,
    /// Direct feedthrough.
    pub d: f64,
}

impl Realization {
    /// `tau x' + alpha x = u` with the output x.
    fn own(tau: f64, alpha: f64) -> Realization {
        Realization {
            tau,
            alpha: vec![alpha],
            beta: vec![1.0],
            d: 0.0,
        }
    }
}

/// Build the realization of `num/den` (ascending powers of s, `num.len() <= den.len()`).
pub fn realize(num: &[f64], den: &[f64]) -> Result<Realization, &'static str> {
    if den.is_empty() || num.len() > den.len() {
        return Err("improper transfer function");
    }
    if !num.iter().chain(den).all(|v| v.is_finite()) {
        return Err("non-finite coefficient");
    }
    let n = den.len() - 1;
    let an = den[n];
    if an == 0.0 {
        return Err("zero leading denominator coefficient");
    }
    if den[0] == 0.0 {
        return Err("singular at DC");
    }
    if n == 0 {
        let d = num.first().copied().unwrap_or(0.0) / an;
        return Ok(Realization {
            tau: 1.0,
            alpha: vec![],
            beta: vec![],
            d,
        });
    }
    let tau = fs_libm::pow(an.abs() / den[0].abs(), 1.0 / n as f64);
    // tp[j] = tau^j
    let mut tp = vec![1.0; n + 1];
    for j in 1..=n {
        tp[j] = tp[j - 1] * tau;
    }
    let alpha: Vec<f64> = (0..n).map(|k| den[k] / an * tp[n - k]).collect();
    let b = |k: usize| num.get(k).copied().unwrap_or(0.0) / an * tp[n - k];
    let d = b(n);
    let beta: Vec<f64> = (0..n).map(|k| b(k) - d * alpha[k]).collect();
    let ok = tau.is_finite()
        && tau > 0.0
        && alpha.iter().chain(&beta).all(|v| v.is_finite())
        && d.is_finite();
    if !ok {
        return Err("coefficients out of range after normalization");
    }
    Ok(Realization {
        tau,
        alpha,
        beta,
        d,
    })
}

/// Whether the realization has a pole in the right half plane (Re(p) > 0): Routh's table
/// of the monic denominator. The rows of a polynomial with every root in Re(p) <= 0 are
/// non-negative, and a row vanishes only as a whole (roots on the imaginary axis: the table then
/// goes on with the derivative of the row above). Each entry carries a bound of its rounding
/// error; `true` only where the sign is certain, so a marginal filter (an ideal resonator, an
/// oscillator) is never reported.
pub fn unstable(r: &Realization) -> bool {
    let n = r.alpha.len();
    // rounding of the expansion of H(s) and of the normalization above
    let u = 4.0 * (n + 2) as f64 * f64::EPSILON;
    let row = |k: usize| -> Vec<(f64, f64)> {
        // the coefficients of p^(n-k), p^(n-k-2), ... with their error bounds
        let c = |j: usize| r.alpha.get(j).copied().unwrap_or(1.0);
        let v = (0..=n - k).rev().step_by(2).map(c);
        v.map(|a| (a, u * a.abs())).collect()
    };
    if n == 0 {
        return false;
    }
    let (mut above, mut cur) = (row(0), row(1));
    if above.iter().any(|&(a, e)| a < -e) {
        return true;
    }
    // `deg`: the degree of the row above
    for deg in (1..=n).rev() {
        if cur.iter().all(|&(a, e)| a.abs() <= e) {
            for (j, (c, &(a, e))) in cur.iter_mut().zip(&above).enumerate() {
                let k = (deg - 2 * j) as f64;
                *c = (k * a, k * e);
            }
        }
        if cur.iter().any(|&(a, e)| a < -e) {
            return true;
        }
        let ((p0, e0), (p1, e1)) = (above[0], cur[0]);
        if p1 <= e1 {
            // a vanishing first entry beside others: the next row gets a negative entry for
            // every first entry within its error bound
            return cur
                .iter()
                .zip(&above)
                .skip(1)
                .any(|(&(b, eb), &(a, ea))| (a + ea) * e1 < (p0 - e0) * (b - eb));
        }
        let t = p0 / p1;
        let et = (e0 + t * e1) / (p1 - e1);
        let next = (1..above.len())
            .map(|j| {
                let (a, ea) = above[j];
                let (b, eb) = cur.get(j).copied().unwrap_or((0.0, 0.0));
                let err = ea + t * eb + et * b.abs() + 4.0 * f64::EPSILON * (a.abs() + t * b.abs());
                (a - t * b, err)
            })
            .collect();
        above = std::mem::replace(&mut cur, next);
        if cur.is_empty() {
            break;
        }
    }
    false
}

/// `expr` as `sum c_j * x[u_j]` if it is linear in node voltages/branch currents (no
/// constant term), merged per unknown in first-appearance order.
pub fn linear_form(pool: &ExprPool, id: u32) -> Option<Vec<(UnknownId, f64)>> {
    linear_form_with(pool, id, false)
}

/// Is `id` linear in node voltages and branch currents ([`linear_form_with`], a constant 0 allowed)?
pub fn linear_input(pool: &ExprPool, id: u32) -> bool {
    linear_form_with(pool, id, true).is_some()
}

/// [`linear_form`]; `zero_const`: a constant `0.0` term (the ground of `V(a,0)`) is allowed and
/// contributes nothing (the frequency-domain lanes).
fn linear_form_with(pool: &ExprPool, id: u32, zero_const: bool) -> Option<Vec<(UnknownId, f64)>> {
    fn go(pool: &ExprPool, id: u32, k: f64, z: bool, out: &mut Vec<(UnknownId, f64)>) -> bool {
        fs_spec::stack::check(0);
        match pool.get(id) {
            ExprNode::Const(c) if z && *c == 0.0 => true,
            ExprNode::Leaf(Leaf::V(u) | Leaf::Branch(u)) => {
                match out.iter_mut().find(|(v, _)| v == u) {
                    Some((_, c)) => *c += k,
                    None => out.push((*u, k)),
                }
                true
            }
            ExprNode::Op(Op::Neg, a) if a.len() == 1 => go(pool, a[0], -k, z, out),
            ExprNode::Op(Op::Add, a) if a.len() == 2 => {
                go(pool, a[0], k, z, out) && go(pool, a[1], k, z, out)
            }
            ExprNode::Op(Op::Sub, a) if a.len() == 2 => {
                go(pool, a[0], k, z, out) && go(pool, a[1], -k, z, out)
            }
            ExprNode::Op(Op::Mul, a) if a.len() == 2 => match (pool.get(a[0]), pool.get(a[1])) {
                (ExprNode::Const(c), _) if c.is_finite() => go(pool, a[1], k * c, z, out),
                (_, ExprNode::Const(c)) if c.is_finite() => go(pool, a[0], k * c, z, out),
                _ => false,
            },
            _ => false,
        }
    }
    let mut out = Vec::new();
    go(pool, id, 1.0, zero_const, &mut out).then_some(out)
}

pub struct Laplace;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Output {
    /// E: branch unknown.
    V(UnknownId),
    /// G: current from p through the source to n.
    I(UnknownId, UnknownId),
}

#[derive(Clone, Copy)]
enum Par {
    Time,
    Temp,
    Zero,
}

/// A non-linear input expression, evaluated per iteration.
struct Generic {
    canon: Canon,
    t0: T0,
    var_unk: Vec<UnknownId>,
    par: Vec<Par>,
    /// ITER cells: input row (w_{n-1}, or the output row for n = 0 handled by `out_*`) per
    /// var, its RHS; then the output feedthrough cells per var (one or two rows) and RHS.
    cells: Vec<CellId>,
    stamp: Vec<f64>,
    inbuf: Vec<f64>,
    last_in: Vec<f64>,
    have_last: bool,
    /// function test: what the previous linearization gives at the last evaluation's
    /// inputs, and whether the last load's test failed.
    lin: f64,
    cf: bool,
    err: bool,
    /// Last linearization: value, tangents (for `current` and `consistency`).
    f0: f64,
    d0: Vec<f64>,
}

struct Lane {
    inst: InstId,
    out: Output,
    r: Realization,
    /// State unknowns w_0..w_{n-1}.
    w: Vec<UnknownId>,
    /// Linear input (CONST) or generic (ITER).
    lin: Option<Vec<(UnknownId, f64)>>,
    inp: Option<Generic>,
    /// CONST cells and their values (fixed at S1).
    ccells: Vec<CellId>,
    cvals: Vec<f64>,
    /// H(s) singular at DC (a pole at s = 0) in a deck without `.tran`: no
    /// state space; 0 at DC, `H(jw)` from the coefficients in AC (LTspice: "Trouble
    /// evaluating Laplacian at DC", the AC result is exact; probe `tests/decks/ac/ac_lap0`).
    direct: Option<Direct>,
    /// A non-rational H whose H(0) is not finite: DC/OP contribution set to 0 as
    /// LTspice 17.2.4 does, reported as a WARNING (`lt:laplace:dc-trouble`), never silent.
    dc_trouble: bool,
    /// H(0) is infinite and H(1e-11) stands for it ([`near_dc`]): the output cells, for `.ac` to
    /// take them out.
    short: Option<Vec<CellId>>,
    /// H(s) has a pole in the right half plane: reported as a NOTICE.
    unstable: bool,
}

/// The frequency-domain form of a lane (see [`Lane::direct`]).
struct Direct {
    num: Vec<f64>,
    den: Vec<f64>,
    /// A non-rational H instead of `num/den`: the lane's static gain is `H(0)` (the
    /// feedthrough `d`), and AC adds `H(jw) - H(0)` through `cells`.
    tree: Option<(fs_ir::HExpr, f64)>,
    /// CONST cells (0 in DC) and the factor of `H(jw)` written into them in AC.
    cells: Vec<(CellId, f64)>,
}

/// `p(jw)` for ascending real coefficients (Horner, complex).
fn poly_jw(c: &[f64], w: f64) -> (f64, f64) {
    let (mut re, mut im) = (0.0, 0.0);
    for &a in c.iter().rev() {
        // (re + j im) * (j w) + a
        let (r2, i2) = (-(im * w), re * w);
        re = r2 + a;
        im = i2;
    }
    (re, im)
}

struct LapGroup {
    lanes: Vec<Lane>,
    /// The lanes with delays in a deck with `.tran`.
    delayed: Vec<DelayLane>,
    phase: Phase,
    temp: f64,
    /// The explicit `time` is held at the OP time 0 (pseudo-transient OP;
    /// `Group::hold_sources`).
    time_held: bool,
    eo: EvalOut,
}

impl Lane {
    /// Stamp the generic input at `x` (T0 spec evaluation, both tiers).
    fn eval_generic(&mut self, x: &[f64], t: f64, temp: f64, eo: &mut EvalOut, skip: bool) {
        let d = self.r.d;
        let has_states = !self.w.is_empty();
        let out = self.out;
        let Some(g) = self.inp.as_mut() else { return };
        g.inbuf.clear();
        for &u in &g.var_unk {
            g.inbuf.push(x[u as usize]);
        }
        for p in &g.par {
            g.inbuf.push(match p {
                Par::Time => t,
                Par::Temp => temp,
                Par::Zero => 0.0,
            });
        }
        let same = skip
            && g.have_last
            && g.last_in.len() == g.inbuf.len()
            && g.last_in
                .iter()
                .zip(&g.inbuf)
                .all(|(a, b)| a.to_bits() == b.to_bits());
        if same {
            g.lin = g.f0;
            return;
        }
        g.lin = g.f0;
        if g.have_last && g.last_in.len() == g.inbuf.len() {
            for (j, d) in g.d0.iter().enumerate() {
                g.lin += d * (g.inbuf[j] - g.last_in[j]);
            }
        }
        g.last_in.clone_from(&g.inbuf);
        g.have_last = true;
        let nv = g.canon.n_vars();
        let (vars, pars) = g.inbuf.split_at(nv);
        g.t0.eval(&g.canon, vars, pars, eo);
        let f = fs_expr::prim::clamp_output(eo.values[0]);
        let clamped = f != eo.values[0];
        g.err = eo.flags[0] || eo.values[0].is_nan();
        g.f0 = f;
        g.d0.clear();
        let mut r0 = f;
        for (j, &xj) in vars.iter().enumerate() {
            let dj = if clamped { 0.0 } else { eo.tans[j] };
            g.err |= dj.is_nan();
            g.d0.push(dj);
            r0 -= dj * xj;
        }
        g.stamp.clear();
        if has_states {
            for &dj in &g.d0 {
                g.stamp.push(-dj);
            }
            g.stamp.push(r0);
        }
        if d != 0.0 {
            match out {
                Output::V(_) => {
                    for &dj in &g.d0 {
                        g.stamp.push(-(d * dj));
                    }
                    g.stamp.push(d * r0);
                }
                Output::I(..) => {
                    for &dj in &g.d0 {
                        g.stamp.push(d * dj);
                    }
                    for &dj in &g.d0 {
                        g.stamp.push(-(d * dj));
                    }
                    g.stamp.push(-(d * r0));
                    g.stamp.push(d * r0);
                }
            }
        }
        if g.stamp.iter().any(|v| !v.is_finite()) {
            g.err = true;
        }
    }

    /// Input value at `x` (linear form, or the generic input's last linearization).
    fn input(&self, x: &[f64]) -> f64 {
        match (&self.lin, &self.inp) {
            (Some(l), _) => {
                let mut u = 0.0;
                for &(k, c) in l {
                    u += c * x[k as usize];
                }
                u
            }
            (None, Some(g)) => {
                let mut u = g.f0;
                for (j, &k) in g.var_unk.iter().enumerate() {
                    u += g.d0[j] * (x[k as usize] - g.last_in[j]);
                }
                u
            }
            _ => 0.0,
        }
    }
}

impl Group for LapGroup {
    /// The state unknowns carry linear capacitances, which the core keeps; a delay keeps its input.
    fn memory(&self) -> crate::memory::Memory {
        if self.delayed.is_empty() {
            crate::memory::Memory::Nothing
        } else {
            crate::memory::Memory::Own
        }
    }
    fn memory_save(&self, sink: &mut dyn FnMut(InstId, crate::memory::Pack)) {
        for l in &self.delayed {
            sink(l.inst, l.save());
        }
    }
    fn memory_load(
        &mut self,
        inst: InstId,
        t: f64,
        w: &mut crate::memory::Unpack,
        _s0: &mut [f64],
    ) -> Result<(), String> {
        let l = self.delayed.iter_mut().find(|l| l.inst == inst);
        l.ok_or("no such delay")?.load(t, w)
    }
    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        for l in self.lanes.iter().filter(|l| l.dc_trouble) {
            sink(&Diagnostic {
                inst: l.inst,
                key: "lt:laplace:dc-trouble",
                count: 1,
                message: "WARNING: Laplace H(0) is not finite; its DC/operating-point \
                          contribution is set to 0, as LTspice 17.2.4 does (\"Trouble evaluating \
                          Laplacian at DC.\")",
            });
        }
        let short = self.lanes.iter().map(|l| (l.inst, l.short.is_some()));
        let run = (self.delayed.iter()).map(|l| (l.inst, l.summed == Some(true)));
        for (inst, _) in short.chain(run).filter(|l| l.1) {
            sink(&Diagnostic {
                inst,
                key: "sx:laplace:dc",
                count: 1,
                message: "NOTICE: Laplace H(0) is infinite: the operating point takes H(s) at \
                          s = 1e-11 rad/s, almost a short",
            });
        }
        for l in &self.delayed {
            if l.summed.is_some() {
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "lt:laplace:pole-sum",
                    count: 1,
                    message: "NOTICE: .tran runs the Laplace H(s) as a sum of first-order terms, \
                              checked to be within 0.1 % of H(s) from 1 Hz to 10 GHz",
                });
            }
        }
        let plain = self.lanes.iter().filter(|l| l.unstable).map(|l| l.inst);
        let delayed = self.delayed.iter().filter(|l| l.unstable).map(|l| l.inst);
        for inst in plain.chain(delayed) {
            sink(&Diagnostic {
                inst,
                key: "lt:laplace:unstable",
                count: 1,
                message: "NOTICE: Laplace H(s) has a pole in the right half plane: its transient \
                          response grows without bound (a wrong sign in the denominator?); \
                          simulated as written",
            });
        }
    }
    fn hold_sources(&mut self, phase: Option<crate::api::Phase>) {
        self.time_held = phase.is_some();
    }
    /// Small signal: the state space with its core-owned
    /// capacitances is exact in AC (`G + jwC` gives `H(jw)`); lanes singular at DC add
    /// `H(jw)` directly per frequency.
    fn ac_support(&self) -> crate::api::AcSupport {
        if !self.delayed.is_empty() {
            // (planned only for `.tran`, and a deck has one analysis)
            crate::api::AcSupport::No
        } else if self.lanes.iter().any(|l| l.direct.is_some()) {
            crate::api::AcSupport::Frequency
        } else {
            crate::api::AcSupport::Static
        }
    }
    /// A controlled source without noise of its own (LTspice probe `tests/decks/noise/nz_lap`).
    fn noise_support(&self) -> bool {
        true
    }
    /// H(jw) stands alone where H(1e-11) was the operating point: next to it nothing would be left of
    /// it.
    fn ac_load(
        &mut self,
        _cx: &crate::api::AcCx,
        _x: &[f64],
        _st: &mut States,
        ac: &mut crate::api::AcStamp,
    ) -> Result<(), crate::api::EvalError> {
        for &c in self.lanes.iter().filter_map(|l| l.short.as_ref()).flatten() {
            ac.g[crate::api::class_index(Class::Const)][c as usize] = 0.0;
        }
        Ok(())
    }
    fn ac_freq(&mut self, _cx: &crate::api::AcCx, omega: f64, out: &mut crate::api::AcFreq) {
        let k = crate::api::class_index(Class::Const);
        for l in &self.lanes {
            let Some(d) = &l.direct else { continue };
            let (hr, hi) = if let Some((h, h0)) = &d.tree {
                let (hr, hi) = hexpr::eval(h, (0.0, omega));
                (hr - h0, hi)
            } else {
                let (nr, ni) = poly_jw(&d.num, omega);
                let (dr, di) = poly_jw(&d.den, omega);
                // (nr + j ni) / (dr + j di)
                let den = dr * dr + di * di;
                ((nr * dr + ni * di) / den, (ni * dr - nr * di) / den)
            };
            for &(c, f) in &d.cells {
                out.re[k][c as usize] = f * hr;
                out.im[k][c as usize] = f * hi;
            }
        }
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.temp = cx.run.temp;
        // as the T line: a new history with every operating point, and with a transient that does
        // not follow its own
        let fresh = cx.phase != Phase::Tran || self.phase != Phase::TranOp;
        self.phase = cx.phase;
        if fresh {
            self.delayed.iter_mut().for_each(DelayLane::clear);
        }
        for l in &mut self.lanes {
            if let Some(g) = l.inp.as_mut() {
                g.have_last = false;
            }
        }
    }

    fn eval_const(&self, out: &mut [f64]) {
        for l in &self.lanes {
            for (&c, &v) in l.ccells.iter().zip(&l.cvals) {
                out[c as usize] = v;
            }
        }
        for l in &self.delayed {
            l.eval_const(out);
        }
    }

    fn eval_step(&mut self, cx: &StepCx, _st: &mut States, out: &mut [f64]) {
        let tran = self.phase == Phase::Tran;
        for l in &mut self.delayed {
            l.eval_step(cx, tran, out);
        }
    }

    fn accept(&mut self, cx: &StepCx, x: &[f64], _st: &mut States) {
        for l in &mut self.delayed {
            l.accept(cx.t, x);
        }
    }

    fn commit(&mut self, cx: &StepCx) {
        for l in &mut self.delayed {
            l.commit(cx);
        }
    }

    fn on_breakpoint(&mut self, _cx: &StepCx) {
        for l in &mut self.delayed {
            l.on_breakpoint();
        }
    }

    fn breakpoints(&mut self, _cx: &StepCx, sink: &mut dyn FnMut(f64)) {
        for l in &mut self.delayed {
            l.breakpoints(sink);
        }
    }

    fn max_step(&self, cx: &StepCx, _x: &[f64], _st: &States) -> f64 {
        if !matches!(self.phase, Phase::Tran | Phase::TranOp) {
            return f64::INFINITY;
        }
        let h = self.delayed.iter().map(|l| l.max_step(cx));
        h.fold(f64::INFINITY, fs_spec::fmin)
    }

    fn longest_delay(&self, _st: &States) -> f64 {
        let d = self.delayed.iter().map(DelayLane::longest_delay);
        d.fold(0.0, fs_spec::fmax)
    }

    fn trunc(&self, cx: &StepCx, _x: &[f64], _st: &States) -> f64 {
        let mut h = f64::INFINITY;
        for l in &self.delayed {
            let e = l.trunc(cx);
            if e.is_nan() {
                return e;
            }
            h = fs_spec::fmin(h, e);
        }
        h
    }

    fn eval_iter(
        &mut self,
        tier: Tier,
        cx: &IterCx,
        x: &[f64],
        _st: &mut States,
        out: &mut [f64],
        _dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        let skip = tier == Tier::Fast && cx.mode.init == Init::Float;
        let temp = self.temp;
        let mut status = IterStatus::default();
        for l in &mut self.lanes {
            if l.inp.is_none() {
                continue;
            }
            l.eval_generic(
                x,
                crate::api::held_time(self.time_held, cx.step.t),
                temp,
                &mut self.eo,
                skip,
            );
            let g = l.inp.as_mut().expect("generic lane");
            // The input expression against its previous linearization at this x
            let tol =
                cx.step.run.reltol * fs_spec::fmax(g.f0.abs(), g.lin.abs()) + cx.step.run.vntol;
            g.cf = cx.fn_test() && !((g.f0 - g.lin).abs() <= tol);
            status.convfail += u32::from(g.cf);
            if g.err {
                return Err(EvalError {
                    inst: l.inst,
                    what: "Laplace input expression is NaN or its stamp is not finite",
                });
            }
            for (&c, &v) in g.cells.iter().zip(&g.stamp) {
                out[c as usize] = v;
            }
        }
        Ok(status)
    }

    fn fn_test(&self) -> bool {
        true
    }

    fn convfail_insts(&self, sink: &mut dyn FnMut(InstId)) {
        for l in self.lanes.iter() {
            if l.inp.as_ref().is_some_and(|g| g.cf) {
                sink(l.inst);
            }
        }
    }

    fn consistency(&mut self, cx: &IterCx, x: &[f64], _st: &mut States) -> Option<bool> {
        let temp = self.temp;
        for l in &mut self.lanes {
            let Some(g) = l.inp.as_mut() else { continue };
            if !g.have_last {
                return Some(false);
            }
            let mut buf = Vec::with_capacity(g.inbuf.len());
            for &u in &g.var_unk {
                buf.push(x[u as usize]);
            }
            for p in &g.par {
                buf.push(match p {
                    Par::Time => crate::api::held_time(self.time_held, cx.step.t),
                    Par::Temp => temp,
                    Par::Zero => 0.0,
                });
            }
            let nv = g.canon.n_vars();
            let (vars, pars) = buf.split_at(nv);
            g.t0.eval(&g.canon, vars, pars, &mut self.eo);
            let f1 = fs_expr::prim::clamp_output(self.eo.values[0]);
            let mut lin = g.f0;
            for (j, &xj) in vars.iter().enumerate() {
                lin += g.d0[j] * (xj - g.last_in[j]);
            }
            let tol = cx.step.run.reltol * fs_spec::fmax(f1.abs(), g.f0.abs()) + cx.step.run.vntol;
            if self.eo.flags[0] || !((f1 - lin).abs() <= tol) {
                return Some(false);
            }
        }
        Some(true)
    }

    /// G outputs only (E outputs are branch unknowns): the current from p through the source
    /// to n, `y = beta·w + d·u` at x.
    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for l in &self.lanes {
            if matches!(l.out, Output::I(..)) {
                sink(l.inst, "I");
            }
        }
        for l in &self.delayed {
            if matches!(l.out, Output::I(..)) {
                sink(l.inst, "I");
            }
        }
    }

    fn currents(&self, x: &[f64], _st: &States, out: &mut [f64]) {
        let mut k = 0;
        for l in &self.lanes {
            if !matches!(l.out, Output::I(..)) {
                continue;
            }
            let mut y = 0.0;
            for (j, &w) in l.w.iter().enumerate() {
                y += l.r.beta[j] * x[w as usize];
            }
            if l.r.d != 0.0 {
                y += l.r.d * l.input(x);
            }
            out[k] = y;
            k += 1;
        }
        for l in &self.delayed {
            if matches!(l.out, Output::I(..)) {
                out[k] = l.output(x);
                k += 1;
            }
        }
    }
}

fn decline(i: InstId, key: &str, msg: impl Into<String>) -> Decline {
    Decline::new(key, Some(i), msg)
}

fn output_of(i: InstId, inst: &fs_ir::Instance) -> Result<Output, Decline> {
    match crate::params::get(&inst.params, "output") {
        Some(Value::Str(s)) if s == "v" => {
            let no = "voltage output without a branch";
            let b = inst.branch;
            Ok(Output::V(
                b.ok_or_else(|| decline(i, "lt:elem:laplace:branch", no))?,
            ))
        }
        Some(Value::Str(s)) if s == "i" => Ok(Output::I(inst.terminals[0], inst.terminals[1])),
        _ => Err(decline(i, "lt:elem:laplace:output", "unknown output kind")),
    }
}

/// An infinite H(0) of this source counts as H(1e-11) (the `U` element of SIMetrix files) and not as 0.
fn near_dc(inst: &fs_ir::Instance) -> bool {
    crate::params::get(&inst.params, "near_dc").is_some()
}

/// A lane whose H(s) is a sum of fractions with delays, for `.tran`, or one of first-order
/// terms.
fn delay_lane(
    i: InstId,
    inst: &fs_ir::Instance,
    h: &fs_ir::HExpr,
    lin: Vec<(UnknownId, f64)>,
    cx: &mut dyn PlanCx,
) -> Result<DelayLane, Decline> {
    let mut spaces = Vec::new();
    let mut summed = None;
    match split::split(h).and_then(|t| split::parts(&t)) {
        Ok(parts) => {
            for part in parts {
                let r = realize(&part.num, &part.den).map_err(|why| {
                    let msg = format!("{}: Laplace H(s) {why}", inst.name);
                    decline(i, "lt:laplace:value", msg)
                })?;
                spaces.push((part, r));
            }
        }
        // No such form; as a sum of first-order terms, if it is one
        Err(r) => {
            let finite = hexpr::eval(h, (0.0, 0.0)).0.is_finite();
            let known = matches!(r.0, "lt:laplace:non-rational" | "lt:laplace:singular-dc");
            if !known || !(finite || near_dc(inst)) {
                return Err(decline(i, r.0, format!("{}: {}", inst.name, r.1)));
            }
            let sum = polesum::pole_sum(h).map_err(|s| {
                let msg = format!(
                    "{}: {} (nor is it a sum of first-order terms with positive weights: {:.2} % \
                     off at {:.1e} Hz; a lossy line exp(-sqrt(..)) is an O element with an LTRA \
                     model)",
                    inst.name,
                    r.1,
                    100.0 * s.worst.0,
                    s.worst.1
                );
                decline(i, r.0, msg)
            })?;
            summed = Some(!finite);
            let part = Part {
                num: vec![],
                den: vec![],
                taps: vec![(0.0, 1.0)],
                window: None,
            };
            // `x' / r + (p / r) x = u`: the state is the output of the term, so its error test is the
            // one of a coil `1/r` with the resistance `p/r`
            for (r, p) in sum.terms {
                spaces.push((part.clone(), Realization::own(1.0 / r, p / r)));
            }
            spaces.push((part, realize(&[sum.g], &[1.0]).expect("a constant")));
        }
    }
    let mut blocks = Vec::new();
    let mut n = 0;
    for (part, r) in spaces {
        let w = (n..n + r.alpha.len())
            .map(|k| cx.internal(i, &format!("w{k}"), UnknownKind::Internal))
            .collect();
        n += r.alpha.len();
        blocks.push(Block::new(part, r, w));
    }
    let mut l = DelayLane::new(i, output_of(i, inst)?, blocks);
    l.summed = summed;
    let (p, n) = (inst.terminals[0], inst.terminals[1]);
    let (mut ccells, mut cvals) = (Vec::new(), Vec::new());
    let mut put = |cx: &mut dyn PlanCx, row, col, v: f64| {
        let c = cx.matrix(i, row, col, Class::Const);
        ccells.push(c);
        cvals.push(v);
        c
    };
    // the rows of the output, and the sign of `y` on their matrix side
    let rows = match l.out {
        Output::V(b) => {
            put(cx, p, b, 1.0);
            put(cx, n, b, -1.0);
            put(cx, b, p, 1.0);
            put(cx, b, n, -1.0);
            vec![(b, -1.0)]
        }
        Output::I(p, n) => vec![(p, 1.0), (n, -1.0)],
    };
    for b in &l.blocks {
        let mut a = Vec::new();
        for (k, &w) in b.w.iter().enumerate() {
            cx.capacitance(i, w, fs_ir::GROUND, b.r.tau, true);
            if let Some(&next) = b.w.get(k + 1) {
                put(cx, w, next, -1.0);
                continue;
            }
            for (&w0, &alpha) in b.w.iter().zip(&b.r.alpha) {
                put(cx, w, w0, alpha);
            }
            for &(u, c) in &lin {
                a.push((cx.matrix(i, w, u, Class::Step), -c));
            }
        }
        l.in_a.push(a);
        let last = b.w.last();
        l.in_b.push(last.map(|&w| cx.rhs(i, w, Class::Step)));
        for (&w, &beta) in b.w.iter().zip(&b.r.beta) {
            for &(row, sign) in &rows {
                put(cx, row, w, sign * beta);
            }
        }
    }
    for &(row, sign) in &rows {
        for &(u, c) in &lin {
            l.out_a.push((cx.matrix(i, row, u, Class::Step), sign * c));
        }
        l.out_b.push((cx.rhs(i, row, Class::Step), -sign));
    }
    (l.ccells, l.cvals, l.lin) = (ccells, cvals, lin);
    Ok(l)
}

impl DeviceKind for Laplace {
    fn key(&self) -> &'static str {
        "lt:elem:laplace"
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Laplace
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let temp = cx.run().temp;
        let mut lanes = Vec::new();
        let mut delayed = Vec::new();
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            crate::params::check_known(&inst, i, &["output", "near_dc"], "lt:elem:laplace")?;
            if inst.m != 1.0 {
                return Err(decline(i, "lt:elem:laplace:m", "m on a Laplace source"));
            }
            let Some(lp) = inst.laplace.clone() else {
                return Err(decline(
                    i,
                    "lt:elem:laplace:missing",
                    "no transfer function",
                ));
            };
            let has_tran = cx
                .circuit()
                .analyses
                .iter()
                .any(|a| matches!(a, fs_ir::Analysis::Tran { .. }));
            let lin0 = linear_form_with(&cx.circuit().exprs, lp.input, true);
            // A non-rational H (front `laplace::direct`): in `.ac` and the OP the static gain
            // H(0) plus `H(jw) - H(0)` per frequency (`Direct::tree`); with `.tran` a sum of
            // fractions with delays (`DelayLane`)
            let mut tree = None;
            let mut dc_trouble = false;
            let mut short = None;
            if let Some(h) = &lp.h {
                if lin0.is_none() {
                    return Err(decline(
                        i,
                        "lt:laplace:non-rational:input",
                        format!(
                            "{}: a non-rational Laplace H(s) needs a linear input (node voltages, branch currents)",
                            inst.name
                        ),
                    ));
                }
                if has_tran {
                    let lin = lin0.unwrap_or_default();
                    delayed.push(delay_lane(i, &inst, h, lin, cx)?);
                    continue;
                }
                let (mut h0, mut h0i) = hexpr::eval(h, (0.0, 0.0));
                // 0/0 of a pole that cancels (a zero-order hold): the limit
                if let (true, Some(v)) = (h0.is_nan(), split::limit_at_dc(h)) {
                    (h0, h0i) = (v, 0.0);
                }
                // H(0) not finite (`1/sqrt(s)`, NaN): output 0 at DC like the pole at s = 0
                // above (LTspice: "Trouble evaluating Laplacian at DC.", inf.net),
                // with a WARNING (`Group::diagnostics`)
                if !h0.is_finite() || !h0i.is_finite() {
                    let near = near_dc(&inst).then(|| hexpr::eval(h, (polesum::SLOWEST, 0.0)).0);
                    short = near.filter(|h| h.is_normal());
                    dc_trouble = short.is_none();
                    h0 = 0.0;
                } else if h0i != 0.0 {
                    return Err(decline(
                        i,
                        "lt:laplace:non-rational:dc",
                        format!(
                            "{}: Laplace H(0) = ({h0}, {h0i}) is not a finite real number",
                            inst.name
                        ),
                    ));
                }
                tree = Some((h.clone(), h0));
            }
            let (num, den) = match &tree {
                Some((_, h0)) => (vec![*h0], vec![1.0]),
                None => (lp.num.clone(), lp.den.clone()),
            };
            let (r, singular) = match realize(&num, &den) {
                // a huge conductance: its current is an unknown, `x / H(1e-11) = u`
                _ if short.is_some() => (Realization::own(0.0, 1.0 / short.unwrap_or(1.0)), false),
                Ok(r) => (r, false),
                // a pole at s = 0 without a transient: frequency-domain lane (see `Direct`)
                Err("singular at DC") if !has_tran && lin0.is_some() => (
                    Realization {
                        tau: 1.0,
                        alpha: vec![],
                        beta: vec![],
                        d: 0.0,
                    },
                    true,
                ),
                Err(why) => {
                    let key = if why == "singular at DC" {
                        "lt:laplace:singular-dc"
                    } else {
                        "lt:laplace:value"
                    };
                    return Err(decline(
                        i,
                        key,
                        format!("{}: Laplace H(s) {why}", inst.name),
                    ));
                }
            };
            let (p, n) = (inst.terminals[0], inst.terminals[1]);
            let out = output_of(i, &inst)?;
            let unstable = unstable(&r);
            let ns = r.alpha.len();
            let w: Vec<UnknownId> = (0..ns)
                .map(|k| cx.internal(i, &format!("w{k}"), UnknownKind::Internal))
                .collect();
            let lin = linear_form_with(&cx.circuit().exprs, lp.input, short.is_some());
            let mut ccells = Vec::new();
            let mut cvals = Vec::new();
            let mut push = |cx: &mut dyn PlanCx, row, col, v: f64| {
                ccells.push(cx.matrix(i, row, col, Class::Const));
                cvals.push(v);
            };
            // output incidence (E)
            if let Output::V(b) = out {
                push(cx, p, b, 1.0);
                push(cx, n, b, -1.0);
                push(cx, b, p, 1.0);
                push(cx, b, n, -1.0);
            }
            // state rows
            for k in 0..ns {
                cx.capacitance(i, w[k], fs_ir::GROUND, r.tau, true);
                if k + 1 < ns {
                    push(cx, w[k], w[k + 1], -1.0);
                } else {
                    for (j, &a) in r.alpha.iter().enumerate() {
                        push(cx, w[k], w[j], a);
                    }
                    if let Some(lf) = &lin {
                        for &(u, c) in lf {
                            push(cx, w[k], u, -c);
                        }
                    }
                }
            }
            // output from the states
            for (k, &bk) in r.beta.iter().enumerate() {
                match out {
                    Output::V(b) => push(cx, b, w[k], -bk),
                    Output::I(p, n) => {
                        push(cx, p, w[k], bk);
                        push(cx, n, w[k], -bk);
                    }
                }
            }
            // direct feedthrough of a linear input
            if r.d != 0.0 {
                if let Some(lf) = &lin {
                    for &(u, c) in lf {
                        match out {
                            Output::V(b) => push(cx, b, u, -(r.d * c)),
                            Output::I(p, n) => {
                                push(cx, p, u, r.d * c);
                                push(cx, n, u, -(r.d * c));
                            }
                        }
                    }
                }
            }
            let mut direct = None;
            if singular || tree.is_some() {
                let lf = lin0.clone().expect("linear input");
                let mut cells = Vec::new();
                for &(u, c) in &lf {
                    match out {
                        Output::V(b) => {
                            ccells.push(cx.matrix(i, b, u, Class::Const));
                            cvals.push(0.0);
                            cells.push((*ccells.last().expect("cell"), -c));
                        }
                        Output::I(p, n) => {
                            ccells.push(cx.matrix(i, p, u, Class::Const));
                            cvals.push(0.0);
                            cells.push((*ccells.last().expect("cell"), c));
                            ccells.push(cx.matrix(i, n, u, Class::Const));
                            cvals.push(0.0);
                            cells.push((*ccells.last().expect("cell"), -c));
                        }
                    }
                }
                direct = Some(Direct {
                    num: lp.num.clone(),
                    den: lp.den.clone(),
                    tree: tree.take(),
                    cells,
                });
            }
            let inp = if lin.is_some() {
                None
            } else {
                let canon = Canon::new(&cx.circuit().exprs, &[lp.input])
                    .map_err(|u| Decline::new(u.key, Some(i), u.message))?;
                let mut var_unk = Vec::new();
                for v in &canon.vars {
                    var_unk.push(match v {
                        Leaf::V(u) | Leaf::Branch(u) => *u,
                        _ => {
                            return Err(decline(
                                i,
                                "lt:elem:laplace:leaf",
                                "unsupported leaf in a Laplace input",
                            ));
                        }
                    });
                }
                let par = canon
                    .pars
                    .iter()
                    .map(|l| match l {
                        Leaf::Time => Par::Time,
                        Leaf::Temp => Par::Temp,
                        _ => Par::Zero,
                    })
                    .collect();
                let mut cells = Vec::new();
                if ns > 0 {
                    let row = w[ns - 1];
                    for &u in &var_unk {
                        cells.push(cx.matrix(i, row, u, Class::Iter));
                    }
                    cells.push(cx.rhs(i, row, Class::Iter));
                }
                if r.d != 0.0 {
                    match out {
                        Output::V(b) => {
                            for &u in &var_unk {
                                cells.push(cx.matrix(i, b, u, Class::Iter));
                            }
                            cells.push(cx.rhs(i, b, Class::Iter));
                        }
                        Output::I(p, n) => {
                            for &u in &var_unk {
                                cells.push(cx.matrix(i, p, u, Class::Iter));
                            }
                            for &u in &var_unk {
                                cells.push(cx.matrix(i, n, u, Class::Iter));
                            }
                            cells.push(cx.rhs(i, p, Class::Iter));
                            cells.push(cx.rhs(i, n, Class::Iter));
                        }
                    }
                }
                let t0 = T0::new(&canon);
                let nv = var_unk.len();
                Some(Generic {
                    canon,
                    t0,
                    var_unk,
                    par,
                    stamp: Vec::with_capacity(cells.len()),
                    cells,
                    inbuf: Vec::new(),
                    last_in: Vec::new(),
                    have_last: false,
                    lin: 0.0,
                    cf: false,
                    err: false,
                    f0: 0.0,
                    d0: Vec::with_capacity(nv),
                })
            };
            // (behind the cells of its one state row)
            let row = 1 + lin.as_ref().map_or(0, Vec::len);
            let short = short.map(|_| ccells[row..row + 2].to_vec());
            lanes.push(Lane {
                inst: i,
                out,
                r,
                w,
                lin,
                inp,
                ccells,
                cvals,
                direct,
                dc_trouble,
                short,
                unstable,
            });
        }
        Ok(Some(Box::new(LapGroup {
            lanes,
            delayed,
            phase: Phase::Tran,
            temp,
            time_held: false,
            eo: EvalOut::default(),
        })))
    }
}

#[cfg(test)]
mod tests;
