//! N-ports with a frequency-dependent matrix: one small-signal block for every element that is
//! given by its behaviour at the ports (lossy lines; S-parameter files).
//!
//! **Interface.** The element implements [`Source`]: at an angular frequency it writes the
//! constitutive rows
//!
//! ```text
//! P(w) v = Q(w) i          v_k = V(p_k) - V(n_k),  i_k = current into p_k (out of n_k)
//! ```
//!
//! ([`Rows`], `n x n` each). S parameters with one real reference per port are the special case
//! [`Rows::from_s`]: `v - r i = T S T^-1 (v + r i)`, `T = diag(sqrt r)`, i.e. `P = 1 - S'`,
//! `Q = (1 + S') diag(r)`, `S'_kj = sqrt(r_k / r_j) S_kj`. Rows exist for every passive network
//! (Z and Y do not), and an element may write better scaled ones than those of S.
//!
//! **Stamps.** Each port current is a branch unknown `<name>#i<k>`; row k is written into that
//! branch row: `+P_kj` at `p_j`, `-P_kj` at `n_j`, `-Q_kj` at branch j. The node rows get the
//! branch current (`+1` at `p_k`, `-1` at `n_k`). Outside `.ac` and `.noise` the constitutive cells
//! hold the real rows at `w = 0` (`.op`, `.dc`, `.tf`), in `.ac` they are 0 in `G` and come per
//! frequency ([`Group::ac_freq`]).
//!
//! **Transient.** An element added with [`NPortGroup::add_transient`] also has a time-domain form
//! ([`Transient`]): real rows `P v = Q i + e` per step, where `e` holds what is known when the step
//! starts (history). Its constitutive cells are then STEP instead of CONST, `e` goes into the RHS
//! of the branch rows, and its states are state slots of the core, so rejected steps, the
//! pseudo-transient OP and check mode need nothing from the element. In the DC phases its own rows
//! at `ag = 0` are used, so `.tran` starts from the operating point of the model it integrates.
//! Without this form a kind declines `.tran`.
//!
//! **Noise.** A passive network in thermal equilibrium at `T` has row sources `e` (`P v = Q i + e`)
//! with the one-sided correlation `<e e^H> = 2 k T (P Q^H + Q P^H)` (R. Twiss, "Nyquist's and
//! Thevenin's theorems generalized for nonreciprocal linear networks", J. Appl. Phys. 26, 1955,
//! p. 599; for the rows of S it is `4 k T (1 - S S^H)`, H. Bosma, "On the theory of linear noisy
//! systems", Philips Res. Repts Suppl. 10, 1967). With the adjoint solution `z` at the block's
//! branch rows the output density is `z^T <e e^H> z^* = 4 k T Re sum_j (P^T z)_j conj((Q^T z)_j)`:
//! no matrix product is formed. Two outputs with the adjoint solutions `z`, `y` have the
//! correlation `z^T <e e^H> y^* = 2 k T sum_j ((P^T z)_j conj((Q^T y)_j) + (Q^T z)_j conj((P^T y)_j))`.
//! A negative density (rounding of a lossless element, or a matrix that is not passive) counts as
//! 0, with its correlations; values below `-1e-9` ([`Source::passive_tol`]) of the sum of the
//! magnitudes are reported.
//!
//! Known noise waves `c` ([`Source::waves`], `b = S a + c`) are row sources `e_k = 2 sqrt(r_k) c_k`:
//! `z^T <e e^H> y^* = 4 sum_kj sqrt(r_k r_j) z_k C_kj conj(y_j)`.
//!
//! One scalar code for all tiers.

use fs_ir::{InstId, UnknownId, UnknownKind};
use fs_sparam::C64;

use crate::api::{
    AcCx, AcFreq, AcProbe, AcStamp, AcSupport, CellId, Class, Diagnostic, EvalError, Group,
    PhaseCx, PlanCx, StateId, States, StepCx, class_index, noise,
};
use crate::memory::{Pack, Unpack};

const ZERO: C64 = C64::new(0.0, 0.0);

fn mul(a: C64, b: C64) -> C64 {
    C64::new(a.re * b.re - a.im * b.im, a.re * b.im + a.im * b.re)
}

fn conj(a: C64) -> C64 {
    C64::new(a.re, -a.im)
}

/// A negative density of an output (reported to `seen`) counts as 0, with its correlations.
fn drop_negative(m: usize, sum: &mut [C64], mut seen: impl FnMut(usize, f64)) {
    for o in 0..m {
        let own = sum[noise::tri(o, o)].re;
        if own < 0.0 {
            seen(o, own);
            for u in 0..m {
                sum[noise::tri(o.max(u), o.min(u))] = ZERO;
            }
        }
    }
}

/// The constitutive rows `P v = Q i` at one frequency, row-major.
#[derive(Clone, Debug, PartialEq)]
pub struct Rows {
    pub n: usize,
    pub p: Vec<C64>,
    pub q: Vec<C64>,
}

impl Rows {
    pub fn new(n: usize) -> Rows {
        Rows {
            n,
            p: vec![ZERO; n * n],
            q: vec![ZERO; n * n],
        }
    }

    /// The rows of an S matrix (`n x n`, row-major) with the reference `r[k]` ohm at port k.
    pub fn from_s(&mut self, s: &[C64], r: &[f64]) {
        let n = self.n;
        assert!(s.len() == n * n && r.len() == n);
        for k in 0..n {
            for j in 0..n {
                // mostly equal: the root of 1 without computing it
                let t = if r[k] == r[j] {
                    1.0
                } else {
                    (r[k] / r[j]).sqrt()
                };
                let d = if k == j { 1.0 } else { 0.0 };
                let v = s[k * n + j];
                let (re, im) = (t * v.re, t * v.im);
                self.p[k * n + j] = C64::new(d - re, -im);
                self.q[k * n + j] = C64::new((d + re) * r[j], im * r[j]);
            }
        }
    }

    /// The rows of a real relation between the voltage waves `v - r i = S' (v + r i)`; `s'_kj` is
    /// `sqrt(r_k / r_j) S_kj`.
    pub fn from_waves(&mut self, s: &[f64], r: &[f64]) {
        let n = self.n;
        assert!(s.len() == n * n && r.len() == n);
        for k in 0..n {
            for j in 0..n {
                let d = if k == j { 1.0 } else { 0.0 };
                let v = s[k * n + j];
                self.p[k * n + j] = C64::new(d - v, 0.0);
                self.q[k * n + j] = C64::new((d + v) * r[j], 0.0);
            }
        }
    }
}

/// An element given by its rows ([`Rows`]); see the module docs.
pub trait Source: Send {
    /// Writes every entry of `rows` for `omega` (rad/s, >= 0). At `omega = 0` the imaginary parts
    /// are ignored. A value that cannot be formed is NaN (the analysis then stops with an error).
    fn rows(&mut self, omega: f64, rows: &mut Rows);

    /// Known noise at the frequency of the last [`Source::rows`]: the correlation matrix `C` of the
    /// noise waves (W/Hz, row-major, [`fs_sparam::noise`]) and the reference per port, for rows made
    /// by [`Rows::from_s`] with the same references. It replaces the thermal noise.
    fn waves(&self) -> Option<(&[C64], &[f64])> {
        None
    }

    /// Negative thermal noise power up to this share of the sum of the magnitudes is not reported.
    fn passive_tol(&self) -> f64 {
        1e-9
    }
}

/// The time-domain form of an element: rows `P v = Q i + e` with real `P`, `Q` per step (see the
/// module docs). `st` holds the element's own [`Transient::states`] slots only: `s0` the point being
/// computed, `hist[k]` the point `k + 1` steps back.
pub trait Transient: Send {
    /// Number of state slots.
    fn states(&self) -> u32;
    /// As [`Group::memory_save`]: what it remembers besides its slots (no default, on purpose).
    fn memory_save(&self, p: &mut Pack);
    /// As [`Group::memory_load`].
    fn memory_load(&mut self, t: f64, w: &mut Unpack) -> Result<(), String>;
    fn begin_phase(&mut self, _cx: &PhaseCx) {}
    /// Start of an attempt (also a repeated one, and of an OP solve with `ag = 0`): `rows` (imaginary
    /// parts are ignored) and `e`. Nobody else changes `rows`, so what is the same as at the last call
    /// need not be written again.
    fn step(&mut self, cx: &StepCx, st: &mut States, rows: &mut Rows, e: &mut [f64]);
    /// The port voltages and currents of the solution: writes every state in `st.s0`. The attempt
    /// may still be rejected. Also called for the first point (`ag = 0`; with `uic` without a
    /// [`Transient::step`] before it: `v` are then the `.ic` values, `i` is 0).
    fn accept(&mut self, cx: &StepCx, v: &[f64], i: &[f64], st: &mut States);
    /// The last accepted attempt is final.
    fn commit(&mut self, _cx: &StepCx) {}
    /// Truncation error estimate as [`Group::trunc`], after [`Transient::accept`]; `st[k]` = the
    /// element's slots `k` points back, `st[0]` the new point.
    fn trunc(&self, cx: &StepCx, st: [&[f64]; 4]) -> f64;
    /// Bound on the next step as [`Group::max_step`].
    fn max_step(&self, _cx: &StepCx, _st: [&[f64]; 4]) -> f64 {
        f64::INFINITY
    }
    /// The longest delay, as [`Group::longest_delay`].
    fn longest_delay(&self) -> f64 {
        0.0
    }
    /// The committed point lies on a breakpoint, as [`Group::on_breakpoint`].
    fn on_breakpoint(&mut self, _cx: &StepCx) {}
    /// Posts breakpoints, as [`Group::breakpoints`].
    fn breakpoints(&mut self, _cx: &StepCx, _sink: &mut dyn FnMut(f64)) {}
}

/// The transient part of a [`Block`].
struct Tran {
    model: Box<dyn Transient>,
    first: StateId,
    len: usize,
    /// RHS cell of each branch row (STEP).
    rhs: Vec<CellId>,
    rows: Rows,
    /// Scratch: `e`, or `v` and `i`.
    e: Vec<f64>,
    i: Vec<f64>,
}

impl Tran {
    /// The element's own slots.
    fn view<'a>(&self, st: &'a mut States) -> States<'a> {
        let r = self.first as usize..self.first as usize + self.len;
        let [a, b, c] = st.hist;
        States {
            s0: &mut st.s0[r.clone()],
            hist: [&a[r.clone()], &b[r.clone()], &c[r]],
        }
    }
}

/// One port: its nodes and the name of its current column (`Some("I1")`: `I1(<name>)`).
#[derive(Clone, Copy, Debug)]
pub struct Port {
    pub p: UnknownId,
    pub n: UnknownId,
    pub probe: Option<&'static str>,
    /// Name of the column of the current into `n` (the same with the other sign).
    pub back: Option<&'static str>,
}

impl Port {
    /// Names and signs of the current columns.
    fn columns(&self) -> impl Iterator<Item = (&'static str, f64)> {
        let p = self.probe.map(|n| (n, 1.0));
        p.into_iter().chain(self.back.map(|n| (n, -1.0)))
    }
}

struct Block {
    inst: InstId,
    src: Box<dyn Source>,
    ports: Vec<Port>,
    /// Branch unknown per port.
    b: Vec<UnknownId>,
    /// `(p_k, b_k) +1`, `(n_k, b_k) -1` per port.
    kcl: Vec<[CellId; 2]>,
    /// `(b_k, p_j)`, `(b_k, n_j)`, `(b_k, b_j)`, row-major.
    rows_at: Vec<[CellId; 3]>,
    /// Class of the constitutive cells: CONST, or STEP with a transient form.
    class: Class,
    tran: Option<Tran>,
    /// The rows at `w = 0`.
    dc: Rows,
    /// The rows of the last [`Group::ac_freq`].
    ac: Rows,
    /// Temperature of its thermal noise (Celsius); `None`: noiseless.
    temp: Option<f64>,
    /// Frequencies with a noise power that is negative beyond rounding.
    not_passive: u64,
}

/// The device group of [`NPortGroup::add`]ed blocks.
#[derive(Default)]
pub struct NPortGroup {
    blocks: Vec<Block>,
}

impl NPortGroup {
    /// Declares the unknowns and cells of one element. `temp`: temperature of its thermal noise in
    /// Celsius, `None` = noiseless.
    pub fn add(
        &mut self,
        cx: &mut dyn PlanCx,
        inst: InstId,
        ports: Vec<Port>,
        src: Box<dyn Source>,
        temp: Option<f64>,
    ) {
        self.push(cx, inst, ports, src, None, temp);
    }

    /// [`NPortGroup::add`] with a transient form.
    pub fn add_transient(
        &mut self,
        cx: &mut dyn PlanCx,
        inst: InstId,
        ports: Vec<Port>,
        src: Box<dyn Source>,
        tran: Box<dyn Transient>,
        temp: Option<f64>,
    ) {
        self.push(cx, inst, ports, src, Some(tran), temp);
    }

    fn push(
        &mut self,
        cx: &mut dyn PlanCx,
        inst: InstId,
        ports: Vec<Port>,
        mut src: Box<dyn Source>,
        tran: Option<Box<dyn Transient>>,
        temp: Option<f64>,
    ) {
        let class = if tran.is_some() {
            Class::Step
        } else {
            Class::Const
        };
        let n = ports.len();
        let b: Vec<UnknownId> = (1..=n)
            .map(|k| cx.internal(inst, &format!("i{k}"), UnknownKind::Branch))
            .collect();
        let kcl = (ports.iter().zip(&b))
            .map(|(p, &b)| {
                [
                    cx.matrix(inst, p.p, b, Class::Const),
                    cx.matrix(inst, p.n, b, Class::Const),
                ]
            })
            .collect();
        let mut rows_at = Vec::with_capacity(n * n);
        for &row in &b {
            for (p, &col) in ports.iter().zip(&b) {
                rows_at.push([
                    cx.matrix(inst, row, p.p, class),
                    cx.matrix(inst, row, p.n, class),
                    cx.matrix(inst, row, col, class),
                ]);
            }
        }
        let tran = tran.map(|model| {
            let len = model.states();
            Tran {
                first: cx.states(inst, len),
                len: len as usize,
                rhs: b.iter().map(|&b| cx.rhs(inst, b, Class::Step)).collect(),
                rows: Rows::new(n),
                e: vec![0.0; n],
                i: vec![0.0; n],
                model,
            }
        });
        let mut dc = Rows::new(n);
        src.rows(0.0, &mut dc);
        self.blocks.push(Block {
            inst,
            src,
            ports,
            b,
            kcl,
            rows_at,
            class,
            tran,
            dc,
            ac: Rows::new(n),
            temp,
            not_passive: 0,
        });
    }

    /// The smallest `f` over the transient forms (NaN if one is NaN).
    fn bound(&self, st: &States, f: impl Fn(&dyn Transient, [&[f64]; 4]) -> f64) -> f64 {
        let mut h = f64::INFINITY;
        for t in self.blocks.iter().filter_map(|b| b.tran.as_ref()) {
            let r = t.first as usize..t.first as usize + t.len;
            let [a, b, c] = st.hist;
            let v = f(
                &*t.model,
                [&st.s0[r.clone()], &a[r.clone()], &b[r.clone()], &c[r]],
            );
            if v.is_nan() {
                return v;
            }
            h = fs_spec::fmin(h, v);
        }
        h
    }

    /// Branch unknown and sign of the declared currents.
    fn probes(&self) -> impl Iterator<Item = (UnknownId, f64)> {
        (self.blocks.iter())
            .flat_map(|b| b.ports.iter().zip(&b.b))
            .flat_map(|(p, &b)| p.columns().map(move |(_, s)| (b, s)))
    }
}

/// `P` at the voltages, `-Q` at the currents of the constitutive rows (real parts).
fn write_rows(at: &[[CellId; 3]], m: &Rows, out: &mut [f64]) {
    for ((c, p), q) in at.iter().zip(&m.p).zip(&m.q) {
        out[c[0] as usize] = p.re;
        out[c[1] as usize] = -p.re;
        out[c[2] as usize] = -q.re;
    }
}

impl Group for NPortGroup {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::Own
    }
    fn memory_save(&self, sink: &mut dyn FnMut(InstId, Pack)) {
        for b in &self.blocks {
            let mut p = Pack::default();
            if let Some(t) = &b.tran {
                t.model.memory_save(&mut p);
            }
            sink(b.inst, p);
        }
    }
    fn memory_load(
        &mut self,
        inst: InstId,
        t: f64,
        w: &mut Unpack,
        _s0: &mut [f64],
    ) -> Result<(), String> {
        let b = (self.blocks.iter_mut().find(|b| b.inst == inst)).ok_or("no such block")?;
        if let Some(m) = &mut b.tran {
            m.model.memory_load(t, w)?;
        }
        w.end()
    }
    fn eval_const(&self, out: &mut [f64]) {
        for b in &self.blocks {
            for c in &b.kcl {
                out[c[0] as usize] = 1.0;
                out[c[1] as usize] = -1.0;
            }
            if b.tran.is_none() {
                write_rows(&b.rows_at, &b.dc, out);
            }
        }
    }

    fn begin_phase(&mut self, cx: &PhaseCx) {
        for t in self.blocks.iter_mut().filter_map(|b| b.tran.as_mut()) {
            t.model.begin_phase(cx);
        }
    }

    fn eval_step(&mut self, cx: &StepCx, st: &mut States, out: &mut [f64]) {
        for b in &mut self.blocks {
            let Some(t) = b.tran.as_mut() else { continue };
            let mut own = t.view(st);
            t.model.step(cx, &mut own, &mut t.rows, &mut t.e);
            write_rows(&b.rows_at, &t.rows, out);
            for (&c, e) in t.rhs.iter().zip(&t.e) {
                out[c as usize] = *e;
            }
        }
    }

    fn accept(&mut self, cx: &StepCx, x: &[f64], st: &mut States) {
        for b in &mut self.blocks {
            let Some(t) = b.tran.as_mut() else { continue };
            for (k, (p, &br)) in b.ports.iter().zip(&b.b).enumerate() {
                t.e[k] = x[p.p as usize] - x[p.n as usize];
                t.i[k] = x[br as usize];
            }
            let mut own = t.view(st);
            t.model.accept(cx, &t.e, &t.i, &mut own);
        }
    }

    fn commit(&mut self, cx: &StepCx) {
        for t in self.blocks.iter_mut().filter_map(|b| b.tran.as_mut()) {
            t.model.commit(cx);
        }
    }

    fn on_breakpoint(&mut self, cx: &StepCx) {
        for t in self.blocks.iter_mut().filter_map(|b| b.tran.as_mut()) {
            t.model.on_breakpoint(cx);
        }
    }

    fn breakpoints(&mut self, cx: &StepCx, sink: &mut dyn FnMut(f64)) {
        for t in self.blocks.iter_mut().filter_map(|b| b.tran.as_mut()) {
            t.model.breakpoints(cx, sink);
        }
    }

    fn trunc(&self, cx: &StepCx, _x: &[f64], st: &States) -> f64 {
        self.bound(st, |m, own| m.trunc(cx, own))
    }

    fn max_step(&self, cx: &StepCx, _x: &[f64], st: &States) -> f64 {
        self.bound(st, |m, own| m.max_step(cx, own))
    }

    fn longest_delay(&self, _st: &States) -> f64 {
        let t = self.blocks.iter().filter_map(|b| b.tran.as_ref());
        t.fold(0.0, |a, t| fs_spec::fmax(a, t.model.longest_delay()))
    }

    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for b in &self.blocks {
            for (name, _) in b.ports.iter().flat_map(Port::columns) {
                sink(b.inst, name);
            }
        }
    }

    fn currents(&self, x: &[f64], _st: &States, out: &mut [f64]) {
        for (o, (b, sign)) in out.iter_mut().zip(self.probes()) {
            *o = sign * x[b as usize];
        }
    }

    fn ac_support(&self) -> AcSupport {
        AcSupport::Frequency
    }

    fn ac_load(
        &mut self,
        _cx: &AcCx,
        _x: &[f64],
        _st: &mut States,
        ac: &mut AcStamp,
    ) -> Result<(), EvalError> {
        for b in &self.blocks {
            let g = ac.g(b.class);
            for c in b.rows_at.iter().flatten() {
                g[*c as usize] = 0.0;
            }
        }
        Ok(())
    }

    fn ac_freq(&mut self, cx: &AcCx, omega: f64, out: &mut AcFreq) {
        self.ac_freq_of(cx, omega, &[], out);
    }

    fn ac_freq_of(&mut self, _cx: &AcCx, omega: f64, of: &[bool], out: &mut AcFreq) {
        let wanted = |b: &&mut Block| of.is_empty() || of[b.inst as usize];
        for b in self.blocks.iter_mut().filter(wanted) {
            let k = class_index(b.class);
            b.src.rows(omega, &mut b.ac);
            for ((c, p), q) in b.rows_at.iter().zip(&b.ac.p).zip(&b.ac.q) {
                out.re[k][c[0] as usize] = p.re;
                out.im[k][c[0] as usize] = p.im;
                out.re[k][c[1] as usize] = -p.re;
                out.im[k][c[1] as usize] = -p.im;
                out.re[k][c[2] as usize] = -q.re;
                out.im[k][c[2] as usize] = -q.im;
            }
        }
    }

    fn ac_probe(&self, k: usize) -> AcProbe {
        (self.probes().nth(k)).map_or(AcProbe::None, |(b, sign)| AcProbe::Unknown(b, sign))
    }

    fn noise_support(&self) -> bool {
        true
    }

    fn noise_names(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for b in self.blocks.iter().filter(|b| b.temp.is_some()) {
            sink(b.inst, "");
        }
    }

    fn ac_noise_freq(&mut self, _cx: &AcCx, z: &[&[C64]], sink: &mut dyn FnMut(u32, &[C64])) {
        let m = z.len();
        let (mut pz, mut qz) = (vec![ZERO; m], vec![ZERO; m]);
        let (mut sum, mut mag) = (vec![ZERO; noise::tri(m, 0)], vec![0.0; m]);
        let mut column = 0;
        for b in &mut self.blocks {
            let Some(temp) = b.temp else { continue };
            let n = b.b.len();
            sum.fill(ZERO);
            mag.fill(0.0);
            if let Some((c, r)) = b.src.waves() {
                for (k, &rk) in b.b.iter().enumerate() {
                    for (j, &rj) in b.b.iter().enumerate() {
                        let t = 4.0 * (r[k] * r[j]).sqrt();
                        for o in 0..m {
                            let x = mul(z[o][rk as usize], c[k * n + j]);
                            for u in 0..=o {
                                let v = mul(x, conj(z[u][rj as usize]));
                                let s = &mut sum[noise::tri(o, u)];
                                *s = C64::new(s.re + t * v.re, s.im + t * v.im);
                            }
                        }
                    }
                }
                // the diagonal is real; below 0 only by the rounding of the file
                for o in 0..m {
                    sum[noise::tri(o, o)].im = 0.0;
                }
                drop_negative(m, &mut sum, |_, _| ());
                sink(column, &sum);
                column += 1;
                continue;
            }
            for j in 0..n {
                for (o, z) in z.iter().enumerate() {
                    (pz[o], qz[o]) = (ZERO, ZERO);
                    for (k, &row) in b.b.iter().enumerate() {
                        let zk = z[row as usize];
                        let (dp, dq) = (mul(b.ac.p[k * n + j], zk), mul(b.ac.q[k * n + j], zk));
                        pz[o] = C64::new(pz[o].re + dp.re, pz[o].im + dp.im);
                        qz[o] = C64::new(qz[o].re + dq.re, qz[o].im + dq.im);
                    }
                    let (x, y) = (pz[o].re * qz[o].re, pz[o].im * qz[o].im);
                    sum[noise::tri(o, o)].re += x + y;
                    mag[o] += x.abs() + y.abs();
                    for u in 0..o {
                        // half of pz_o conj(qz_u) + qz_o conj(pz_u)
                        let c = &mut sum[noise::tri(o, u)];
                        let (a, d) = (mul(pz[o], conj(qz[u])), mul(qz[o], conj(pz[u])));
                        c.re += 0.5 * (a.re + d.re);
                        c.im += 0.5 * (a.im + d.im);
                    }
                }
            }
            let mut active = false;
            let tol = b.src.passive_tol();
            drop_negative(m, &mut sum, |o, own| active |= own < -tol * mag[o]);
            b.not_passive += u64::from(active);
            // thermal(T, g) = 4 k T g
            let t = noise::thermal(temp, 1.0);
            for c in &mut sum {
                *c = C64::new(t * c.re, t * c.im);
            }
            sink(column, &sum);
            column += 1;
        }
    }

    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        for b in self.blocks.iter().filter(|b| b.not_passive > 0) {
            sink(&Diagnostic {
                inst: b.inst,
                key: "nport:noise-not-passive",
                count: b.not_passive,
                message: "the network parameters are not passive: negative thermal noise power \
                          counted as 0",
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_of_s_are_the_wave_equations() {
        // a 30 ohm series resistor between ports with 50 and 75 ohm
        let (r1, r2, rs) = (50.0, 75.0, 30.0);
        let d = r1 + r2 + rs;
        let t = 2.0 * f64::sqrt(r1 * r2) / d;
        let s = [(rs + r2 - r1) / d, t, t, (rs + r1 - r2) / d].map(|x| C64::new(x, 0.0));
        let mut m = Rows::new(2);
        m.from_s(&s, &[r1, r2]);
        // i1 = -i2 = 1 A, v1 - v2 = 30 V for any common voltage
        for common in [0.0, 7.0] {
            let (v, i) = ([common + 30.0, common], [1.0, -1.0]);
            for k in 0..2 {
                let e: f64 = (0..2)
                    .map(|j| m.p[k * 2 + j].re * v[j] - m.q[k * 2 + j].re * i[j])
                    .sum();
                assert!(e.abs() < 1e-13, "{e}");
            }
        }
    }
}
