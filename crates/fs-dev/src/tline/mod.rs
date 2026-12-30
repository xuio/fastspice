//! Lossless transmission line `T` (helper).
//!
//! **Model (method of characteristics).** `T<name> p1 n1 p2 n2 Z0=<z> Td=<t>` (`Zo=` is an
//! alias; `F=` with `NL=` gives `Td = NL/F`). Port k has the voltage `Vk = V(pk) - V(nk)` and the
//! current `Ik` into `pk` (out of `nk`), a branch unknown `<name>#i1` / `<name>#i2`. Each port is
//! a Thevenin source `Z0` in series with `Ek`:
//!
//! ```text
//! V1(t) - Z0*I1(t) = E1(t) = w2(t - Td),   w2 = V2 + Z0*I2
//! V2(t) - Z0*I2(t) = E2(t) = w1(t - Td),   w1 = V1 + Z0*I1
//! ```
//!
//! Stamps per port k (branch bk): CONST `(pk,bk) +1`, `(nk,bk) -1`, `(bk,pk) +1`, `(bk,nk) -1`,
//! `(bk,bk) -Z0`; STEP RHS `bk = Ek`. In the DC and transient operating points the delay is zero
//! (SPICE3 and LTspice, probe `tl_op`): the RHS is 0 and six more CONST cells couple the ports,
//! `(b1,p2) -1`, `(b1,n2) +1`, `(b1,b2) -Z0` and symmetrically for b2, i.e. `V1 = V2`,
//! `I1 = -I2`; in the transient those cells hold `+0.0`.
//!
//! **History.** At each finally accepted point (`commit`) the line stores `(t, w1, w2)`; the
//! operating point is stored three times at `t = -2Td, -Td, 0` (SPICE3 TRA). `Ek` is the
//! quadratic Lagrange interpolation through the history points `(i-2, i-1, i)`, `i` the first
//! index >= 2 with `t_i > t - Td` (capped at the last point), in SPICE3's operation order
//! ([`delayed`]); LTspice matches it on 794 of 840 delayed samples of probe `tl_tdodd` after
//! undoing its output smoothing. Points older than the stencil can need are dropped.
//!
//! **Step control.** `max_step = Td/2` per line (LTspice: probes `tl_tdsmall`, `tl_tdfast` step at
//! exactly `Td/2` when it is below `maxstep`), so `t - Td` always lies inside the stored history.
//! No breakpoints in normal runs (LTspice posts none at delayed corners: probes `tl_match`,
//! `tl_tdodd`).
//!
//! **Wave LTE (`RunCx::wave_lte`): only the converged-reference path of `xtask
//! fsref` (`FASTSPICE_FASTMODE_DIAG` bit 8), never a normal run (byte-identical).** The
//! outgoing waves `w1`, `w2` are what the far port interpolates `Td` later, but no charge LTE
//! sees them (on a ringing line chain the cap LTE under-resolves them ~15x).
//! With the flag each wave is an LTE quantity with a charge's
//! form and weight 1 ([`wave_lte`]): divided differences over the committed history plus this
//! attempt, the core's factor (trap / Gear by order), tolerance
//! `reltol*max(|w0|, |w1|, wmax) + vntol` with `wmax` the wave's largest |w| at a committed
//! point so far (the signal's scale, as the core's node-voltage LTE `VLte`; volts:
//! `vntol` is the absolute floor a charge gets from `chgtol`), `trtol`, and the core's root.
//! **Floor (counted, `tline:fast-lte-floor`):** the estimate never goes below
//! `TLINE_LTE_FLOOR * Td` (`fs_spec::guards`); the core's G6 bounds stay the backstop.
//!
//! **Delayed corners (with the wave LTE).** A breakpoint landing
//! ([`Group::on_breakpoint`]) marks the stored point; at the next commit
//! (`Line::corner_test`) a slope jump `J` of `w1` or `w2` there with `J*hs/4 >
//! reltol*max(|w|, wmax) + vntol` (`hs = min(Td/2, larger adjacent step)`) flags it as a corner, which the stencil never
//! straddles, and posts `t + Td` (chains through reflections). Guard (counted,
//! `tline:fast-corner-gap`): none closer than `TLINE_BK_GAP * Td` after the previous one.
//!
//! **Guard (counted, `tline:stencil-linear`).** When the stencil's first gap is below `2^-20`
//! of its second (`t2 - t1 < 2^-20 * (t3 - t2)`, e.g. rescue steps of 1e-18 s next to 1 ns
//! steps), the quadratic weights grow like the gap ratio and amplify rounding; the line then
//! interpolates linearly between `t2` and `t3`. Never fires on the probes.
//!
//! T0 and T1 run this one scalar code (`eval_step` has no tier split), so they agree bitwise.

use std::collections::VecDeque;

use fs_ir::{InstId, InstKind, Method, UnknownId, UnknownKind};

use crate::api::{
    CellId, Class, Decline, DeviceKind, Diagnostic, Group, Phase, PhaseCx, PlanCx, States, StepCx,
};
use crate::memory::{Pack, Unpack};
use crate::params;

pub struct TLine;

const KEY: &str = "lt:elem:T";

/// Stencil conditioning bound of the guard (see the module docs).
const STENCIL_RATIO: f64 = 1.0 / 1_048_576.0;

/// One accepted history point.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Sample {
    t: f64,
    /// `V1 + Z0*I1` (travels to port 2).
    w1: f64,
    /// `V2 + Z0*I2` (travels to port 1).
    w2: f64,
    /// Wave LTE: the point landed on a breakpoint ([`Group::on_breakpoint`]).
    bk: bool,
    /// Wave LTE: a significant slope change of `w1` or `w2` sits on this point (delayed
    /// corners); the interpolation stencil never straddles it.
    kink: bool,
}

struct Line {
    inst: InstId,
    z0: f64,
    td: f64,
    /// p1, n1, p2, n2, b1, b2.
    u: [UnknownId; 6],
    /// Port cells: per port (p,b), (n,b), (b,p), (b,n), (b,b).
    port: [CellId; 10],
    /// DC coupling: (b1,p2), (b1,n2), (b1,b2), (b2,p1), (b2,n1), (b2,b1).
    dc: [CellId; 6],
    /// RHS b1, b2 (STEP).
    rhs: [CellId; 2],
    hist: VecDeque<Sample>,
    /// The point of the last `accept` (stored at `commit`).
    pending: Option<Sample>,
    /// Guard firings (linear fallback of the stencil).
    linear: u64,
    /// Wave LTE: wave-LTE estimates raised to the floor (`TLINE_LTE_FLOOR * Td`).
    floor_hits: std::cell::Cell<u64>,
    /// Wave LTE: delayed breakpoint to post (`t_kink + Td`), and the last one posted.
    post: Option<f64>,
    last_post: f64,
    /// Wave LTE: delayed corners posted, and skipped by the gap guard (`TLINE_BK_GAP`).
    posted: u64,
    gap_hits: u64,
    /// Wave LTE: per wave (`w1`, `w2`), the largest |w| at a committed point so far (the wave
    /// LTE's tolerance scale).
    wmax: [f64; 2],
}

struct TLineGroup {
    lines: Vec<Line>,
    phase: Phase,
}

/// Quadratic interpolation of the history at `tau` (SPICE3 TRA stencil and operation order);
/// `pick` selects the stored wave. `h.len() >= 3`. Returns the value and whether the guard
/// replaced the quadratic by the linear form.
fn delayed(h: &VecDeque<Sample>, tau: f64, pick: fn(&Sample) -> f64) -> (f64, bool) {
    let n = h.len();
    // first i >= 2 with t_i > tau, else the last point
    let mut i = 2;
    while i < n - 1 && h[i].t <= tau {
        i += 1;
    }
    // wave LTE: never straddle a corner (`kink`) at the middle point: the stencil one point
    // later when it exists and has no corner inside, else the line through (i-1, i)
    let i = if h[i - 1].kink {
        if i + 1 < n && !h[i].kink {
            i + 1
        } else {
            let (s2, s3) = (&h[i - 1], &h[i]);
            let w = (tau - s2.t) / (s3.t - s2.t);
            let (v2, v3) = (pick(s2), pick(s3));
            return (v2 + (v3 - v2) * w, false);
        }
    } else {
        i
    };
    let (s1, s2, s3) = (&h[i - 2], &h[i - 1], &h[i]);
    let (t1, t2, t3) = (s1.t, s2.t, s3.t);
    let (v1, v2, v3) = (pick(s1), pick(s2), pick(s3));
    if !(t2 - t1 >= STENCIL_RATIO * (t3 - t2)) {
        // ill-conditioned (or degenerate) stencil: the line through the last two points
        let w = (tau - t2) / (t3 - t2);
        return (v2 + (v3 - v2) * w, true);
    }
    let mut f1 = (tau - t2) * (tau - t3);
    f1 /= t1 - t2;
    f1 /= t1 - t3;
    let mut f2 = (tau - t1) * (tau - t3);
    f2 /= t2 - t1;
    f2 /= t2 - t3;
    let mut f3 = (tau - t1) * (tau - t2);
    f3 /= t3 - t1;
    f3 /= t3 - t2;
    (f1 * v1 + f2 * v2 + f3 * v3, false)
}

impl Line {
    fn sample(&self, t: f64, x: &[f64]) -> Sample {
        let v = |u: UnknownId| x[u as usize];
        let [p1, n1, p2, n2, b1, b2] = self.u;
        Sample {
            t,
            w1: (v(p1) - v(n1)) + self.z0 * v(b1),
            w2: (v(p2) - v(n2)) + self.z0 * v(b2),
            bk: false,
            kink: false,
        }
    }

    /// Wave LTE, after a new point was stored: if the point before it landed on a breakpoint,
    /// decide whether `w1` or `w2` has a corner there (module docs) and queue `t + Td`.
    fn corner_test(&mut self, cx: &StepCx) {
        let n = self.hist.len();
        if n < 3 || !self.hist[n - 2].bk {
            return;
        }
        let (a, m, b) = (self.hist[n - 3], self.hist[n - 2], self.hist[n - 1]);
        let (hl, hr) = (m.t - a.t, b.t - m.t);
        if !(hl > 0.0 && hr > 0.0) {
            // accepted times increase strictly; nothing to test otherwise
            return;
        }
        // the step scale the far end interpolates with (at most the line's own bound Td/2)
        let hs = fs_spec::fmin(0.5 * self.td, fs_spec::fmax(hl, hr));
        let mut kink = false;
        // the tolerance follows the wave's scale `wmax` (module docs): with |w| alone a wave
        // passing near 0 V tests against `vntol` (1 uV), smooth curvature reads as a corner,
        // and on a reflecting chain every posted `t + Td` lands as a breakpoint on all lines
        // and posts more (`tline_chain`: 5.27M points, 64x LT-compat)
        let picks: [fn(&Sample) -> f64; 2] = [|s| s.w1, |s| s.w2];
        for (pick, scale) in picks.into_iter().zip(self.wmax) {
            let (va, vm, vb) = (pick(&a), pick(&m), pick(&b));
            let jump = ((vb - vm) / hr - (vm - va) / hl).abs();
            let mag = fs_spec::fmax(va.abs(), fs_spec::fmax(vm.abs(), vb.abs()));
            let mag = fs_spec::fmax(mag, scale);
            let tol = cx.run.reltol * mag + cx.run.vntol;
            // the corner-cutting error of an interpolation over a step hs across the corner
            if 0.25 * jump * hs > tol {
                kink = true;
            }
        }
        if !kink {
            return;
        }
        self.hist[n - 2].kink = true;
        let t = m.t + self.td;
        if t - self.last_post < fs_spec::guards::TLINE_BK_GAP * self.td {
            self.gap_hits += 1;
        } else {
            self.post = Some(t);
        }
    }
}

/// SPICE's LTE factors by order (the core's `TRAP_FACTOR` / `GEAR_FACTOR`).
const TRAP_FACTOR: [f64; 2] = [0.5, 0.08333333333];
const GEAR_FACTOR: [f64; 2] = [0.5, 0.2222222222];

/// Step estimate of one wave (module docs): `v`, `t` = values and times of this
/// attempt first, then the committed points (`ord + 2` of them); `scale` = the wave's largest
/// |w| so far (module docs). The core's charge form:
/// divided difference of order `ord + 1`, `r = trtol*tol/h / (factor*|d|)`, root `r` (order 1)
/// or `sqrt(r)` (order 2). +inf when the difference is 0.
fn wave_lte(cx: &StepCx, ord: usize, v: &[f64; 4], t: &[f64; 4], scale: f64) -> f64 {
    use fs_spec::fmax;
    let mut d = [0.0; 3];
    for k in 0..=ord {
        d[k] = (v[k] - v[k + 1]) / (t[k] - t[k + 1]);
    }
    for s in 1..=ord {
        for k in 0..=(ord - s) {
            d[k] = (d[k] - d[k + 1]) / (t[k] - t[k + s + 1]);
        }
    }
    let factor = match cx.method {
        Method::Gear => GEAR_FACTOR[ord - 1],
        _ => TRAP_FACTOR[ord - 1],
    };
    let e = factor * d[0].abs();
    if e.is_nan() {
        return f64::NAN;
    }
    if e == 0.0 {
        return f64::INFINITY;
    }
    let tol = cx.run.reltol * fmax(fmax(v[0].abs(), v[1].abs()), scale) + cx.run.vntol;
    let r = cx.run.trtol * tol / (t[0] - t[1]) / e;
    if ord == 1 { r } else { r.sqrt() }
}

impl Group for TLineGroup {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::Own
    }
    fn memory_save(&self, sink: &mut dyn FnMut(InstId, Pack)) {
        for l in &self.lines {
            let mut p = Pack::default();
            p.f(l.z0).u(l.hist.len() as u64);
            for s in &l.hist {
                p.f(s.t).f(s.w1).f(s.w2).b(s.bk).b(s.kink);
            }
            p.of(l.post).f(l.last_post).f(l.wmax[0]).f(l.wmax[1]);
            sink(l.inst, p);
        }
    }
    fn memory_load(
        &mut self,
        inst: InstId,
        _t: f64,
        w: &mut Unpack,
        _s0: &mut [f64],
    ) -> Result<(), String> {
        let l = (self.lines.iter_mut().find(|l| l.inst == inst)).ok_or("no such line")?;
        if w.f()?.to_bits() != l.z0.to_bits() {
            return Err("its Z0 was changed, and the waves on it belong to the old one".into());
        }
        l.hist.clear();
        for _ in 0..w.count()? {
            l.hist.push_back(Sample {
                t: w.f()?,
                w1: w.f()?,
                w2: w.f()?,
                bk: w.b()?,
                kink: w.b()?,
            });
        }
        (l.post, l.last_post) = (w.of()?, w.f()?);
        l.wmax = [w.f()?, w.f()?];
        if (l.hist.back()).is_some_and(|b| b.t - l.td < l.hist[1].t) {
            return Err(crate::memory::SHORT.into());
        }
        w.end()
    }
    /// Small signal: the port equations with the delay as
    /// `e^{-jwTd}`, `V1 - Z0*I1 = e^{-jwTd} (V2 + Z0*I2)` and symmetrically (probe
    /// `tests/decks/ac/ac_tline`): the DC coupling cells hold `-e`, `+e`, `-Z0*e`.
    fn ac_support(&self) -> crate::api::AcSupport {
        crate::api::AcSupport::Frequency
    }
    /// Lossless, so noiseless (LTspice probe `tests/decks/noise/nz_lap`).
    fn noise_support(&self) -> bool {
        true
    }
    fn ac_load(
        &mut self,
        _cx: &crate::api::AcCx,
        _x: &[f64],
        _st: &mut States,
        ac: &mut crate::api::AcStamp,
    ) -> Result<(), crate::api::EvalError> {
        let g = ac.g(Class::Const);
        for l in &self.lines {
            for &c in &l.dc {
                g[c as usize] = 0.0;
            }
        }
        Ok(())
    }
    fn ac_freq(&mut self, _cx: &crate::api::AcCx, omega: f64, out: &mut crate::api::AcFreq) {
        let k = crate::api::class_index(Class::Const);
        for l in &self.lines {
            let a = omega * l.td;
            let (c, s) = (fs_libm::cos(a), fs_libm::sin(a));
            for (j, &cell) in l.dc.iter().enumerate() {
                let dc = match j % 3 {
                    0 => -1.0,
                    1 => 1.0,
                    _ => -l.z0,
                };
                out.re[k][cell as usize] = dc * c;
                out.im[k][cell as usize] = -(dc * s);
            }
        }
    }
    /// `Ia = I1`, `Ib = I2`, `Ic = -I1`, `Id = -I2` (as [`Group::currents`]).
    fn ac_probe(&self, k: usize) -> crate::api::AcProbe {
        let l = &self.lines[k / 4];
        let (u, s) = match k % 4 {
            0 => (l.u[4], 1.0),
            1 => (l.u[5], 1.0),
            2 => (l.u[4], -1.0),
            _ => (l.u[5], -1.0),
        };
        crate::api::AcProbe::Unknown(u, s)
    }
    /// LTspice saves four currents per line, each into a terminal: `Ia` (port 1 +), `Ib`
    /// (port 2 +), `Ic` (port 1 -), `Id` (port 2 -) = `I1, I2, -I1, -I2` (devprobe tl_match).
    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for l in &self.lines {
            for n in ["Ia", "Ib", "Ic", "Id"] {
                sink(l.inst, n);
            }
        }
    }

    fn currents(&self, x: &[f64], _st: &States, out: &mut [f64]) {
        for (o, l) in out.chunks_exact_mut(4).zip(&self.lines) {
            let (i1, i2) = (x[l.u[4] as usize], x[l.u[5] as usize]);
            o.copy_from_slice(&[i1, i2, -i1, -i2]);
        }
    }

    fn begin_phase(&mut self, cx: &PhaseCx) {
        // a new history starts with every operating point, and with a transient that does not
        // follow its own operating point (`uic`)
        let fresh = cx.phase != Phase::Tran || self.phase != Phase::TranOp;
        self.phase = cx.phase;
        if fresh {
            for l in &mut self.lines {
                l.hist.clear();
                l.pending = None;
            }
        }
    }

    fn eval_const(&self, out: &mut [f64]) {
        let dc = self.phase != Phase::Tran;
        for l in &self.lines {
            for k in 0..2 {
                let c = &l.port[5 * k..5 * k + 5];
                out[c[0] as usize] = 1.0;
                out[c[1] as usize] = -1.0;
                out[c[2] as usize] = 1.0;
                out[c[3] as usize] = -1.0;
                out[c[4] as usize] = -l.z0;
            }
            let v = if dc {
                [-1.0, 1.0, -l.z0, -1.0, 1.0, -l.z0]
            } else {
                [0.0; 6]
            };
            for (&c, v) in l.dc.iter().zip(v) {
                out[c as usize] = v;
            }
        }
    }

    fn eval_step(&mut self, cx: &StepCx, _st: &mut States, out: &mut [f64]) {
        let tran = self.phase == Phase::Tran;
        for l in &mut self.lines {
            let (e1, e2) = if tran && l.hist.len() >= 3 {
                let tau = cx.t - l.td;
                let (e1, g1) = delayed(&l.hist, tau, |s| s.w2);
                let (e2, g2) = delayed(&l.hist, tau, |s| s.w1);
                l.linear += u64::from(g1) + u64::from(g2);
                (e1, e2)
            } else {
                (0.0, 0.0)
            };
            out[l.rhs[0] as usize] = e1;
            out[l.rhs[1] as usize] = e2;
        }
    }

    fn accept(&mut self, cx: &StepCx, x: &[f64], _st: &mut States) {
        for l in &mut self.lines {
            l.pending = Some(l.sample(cx.t, x));
        }
    }

    fn commit(&mut self, cx: &StepCx) {
        for l in &mut self.lines {
            let Some(s) = l.pending.take() else {
                continue;
            };
            if l.hist.is_empty() {
                // the operating point (t = 0) stands for all earlier times
                for t in [-2.0 * l.td, -l.td] {
                    l.hist.push_back(Sample { t, ..s });
                }
            }
            l.hist.push_back(s);
            if cx.run.wave_lte {
                l.wmax = [
                    fs_spec::fmax(l.wmax[0], s.w1.abs()),
                    fs_spec::fmax(l.wmax[1], s.w2.abs()),
                ];
                l.corner_test(cx);
            }
            // the next delayed sample lies after s.t - Td: drop what its stencil cannot use
            let cut = s.t - l.td;
            while l.hist.len() > 3 && l.hist[2].t <= cut {
                l.hist.pop_front();
            }
        }
    }

    /// Wave LTE: mark the stored point as a breakpoint landing (module docs, delayed corners).
    fn on_breakpoint(&mut self, cx: &StepCx) {
        if !cx.run.wave_lte || self.phase != Phase::Tran && self.phase != Phase::TranOp {
            return;
        }
        for l in &mut self.lines {
            if let Some(s) = l.hist.back_mut() {
                s.bk = true;
            }
        }
    }

    fn breakpoints(&mut self, _cx: &StepCx, sink: &mut dyn FnMut(f64)) {
        for l in &mut self.lines {
            if let Some(t) = l.post.take() {
                l.last_post = t;
                l.posted += 1;
                sink(t);
            }
        }
    }

    fn max_step(&self, _cx: &StepCx, _x: &[f64], _st: &States) -> f64 {
        let mut h = f64::INFINITY;
        if self.phase == Phase::Tran || self.phase == Phase::TranOp {
            for l in &self.lines {
                h = fs_spec::fmin(h, 0.5 * l.td);
            }
        }
        h
    }

    fn longest_delay(&self, _st: &States) -> f64 {
        (self.lines.iter()).fold(0.0, |a, l| fs_spec::fmax(a, l.td))
    }

    /// Wave LTE only (`cx.run.wave_lte`): the wave LTE of the module docs, floored at
    /// `TLINE_LTE_FLOOR * Td`.
    fn trunc(&self, cx: &StepCx, _x: &[f64], _st: &States) -> f64 {
        let mut h = f64::INFINITY;
        if !cx.run.wave_lte || self.phase != Phase::Tran {
            return h;
        }
        let ord = if cx.order >= 2 { 2 } else { 1 };
        for l in &self.lines {
            let (Some(p), n) = (l.pending, l.hist.len()) else {
                continue;
            };
            // committed points of the transient only (the OP copies at t < 0 are not a history)
            if n < ord + 1 || l.hist[n - ord - 1].t < 0.0 {
                continue;
            }
            let mut t = [p.t; 4];
            let (mut a, mut b) = ([p.w1; 4], [p.w2; 4]);
            for k in 1..=ord + 1 {
                let s = l.hist[n - k];
                (t[k], a[k], b[k]) = (s.t, s.w1, s.w2);
            }
            let floor = fs_spec::guards::TLINE_LTE_FLOOR * l.td;
            for (v, scale) in [(&a, l.wmax[0]), (&b, l.wmax[1])] {
                let e = wave_lte(cx, ord, v, &t, scale);
                if e.is_nan() {
                    return f64::NAN;
                }
                let e = if e < floor {
                    l.floor_hits.set(l.floor_hits.get() + 1);
                    floor
                } else {
                    e
                };
                h = fs_spec::fmin(h, e);
            }
        }
        h
    }

    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        for l in &self.lines {
            if l.floor_hits.get() > 0 {
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "tline:fast-lte-floor",
                    count: l.floor_hits.get(),
                    message: "fast-mode wave LTE raised to its floor (Td/1024)",
                });
            }
            if l.posted > 0 {
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "tline:fast-delayed-corner",
                    count: l.posted,
                    message: "fast-mode delayed corner breakpoints posted (t_corner + Td)",
                });
            }
            if l.gap_hits > 0 {
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "tline:fast-corner-gap",
                    count: l.gap_hits,
                    message: "fast-mode delayed corner within Td/16 of the previous one not posted",
                });
            }
            if l.linear > 0 {
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "tline:stencil-linear",
                    count: l.linear,
                    message: "ill-conditioned delay stencil interpolated linearly",
                });
            }
        }
    }
}

fn decline(i: InstId, what: &str, msg: String) -> Decline {
    Decline::new(format!("{KEY}:{what}"), Some(i), msg)
}

/// A line's `Z0=` (alias `Zo=`), `None` when neither is given. Shared with the core's output
/// columns: LTspice's `V(t1#int1)` is the node behind the port's Z0 resistor, `V(p1) - Z0*I1`
/// (probe devprobe/print_w_vstar).
pub fn z0_param(inst: &fs_ir::Instance, i: InstId) -> Result<Option<f64>, Decline> {
    Ok(
        match (
            params::opt_num(inst, i, "z0", KEY)?,
            params::opt_num(inst, i, "zo", KEY)?,
        ) {
            (Some(z), _) | (None, Some(z)) => Some(z),
            (None, None) => None,
        },
    )
}

impl DeviceKind for TLine {
    fn key(&self) -> &'static str {
        KEY
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::TLine
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut lines = Vec::with_capacity(insts.len());
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            params::check_known(&inst, i, &["z0", "zo", "td", "f", "nl"], KEY)?;
            if inst.m != 1.0 {
                // LTspice: `Unknown parameter "m"` (ignored with an error line)
                return Err(decline(
                    i,
                    "m",
                    format!("m on transmission line {}", inst.name),
                ));
            }
            if inst.terminals.len() != 4 {
                return Err(decline(
                    i,
                    "terminals",
                    format!("{} needs 4 terminals", inst.name),
                ));
            }
            let z0 = match z0_param(&inst, i)? {
                Some(z) => z,
                // LTspice: "Fatal Error: transmission line Z0 must be given"
                None => {
                    return Err(decline(i, "z0", format!("{}: Z0 must be given", inst.name)));
                }
            };
            let td = match (
                params::opt_num(&inst, i, "td", KEY)?,
                params::opt_num(&inst, i, "f", KEY)?,
                params::opt_num(&inst, i, "nl", KEY)?,
            ) {
                (Some(td), _, _) => td,
                (None, Some(f), Some(nl)) => nl / f,
                _ => {
                    return Err(decline(
                        i,
                        "td",
                        format!("{}: Td (or F with NL) must be given", inst.name),
                    ));
                }
            };
            if !(z0.is_finite() && z0 > 0.0) {
                return Err(decline(i, "z0", format!("{}: Z0 = {z0}", inst.name)));
            }
            if !(td.is_finite() && td > 0.0) {
                return Err(decline(i, "td", format!("{}: Td = {td}", inst.name)));
            }
            let t = &inst.terminals;
            let (p1, n1, p2, n2) = (t[0], t[1], t[2], t[3]);
            let b1 = cx.internal(i, "i1", UnknownKind::Branch);
            let b2 = cx.internal(i, "i2", UnknownKind::Branch);
            let mut port = [0; 10];
            for (k, (p, n, b)) in [(p1, n1, b1), (p2, n2, b2)].into_iter().enumerate() {
                port[5 * k] = cx.matrix(i, p, b, Class::Const);
                port[5 * k + 1] = cx.matrix(i, n, b, Class::Const);
                port[5 * k + 2] = cx.matrix(i, b, p, Class::Const);
                port[5 * k + 3] = cx.matrix(i, b, n, Class::Const);
                port[5 * k + 4] = cx.matrix(i, b, b, Class::Const);
            }
            let dc = [
                cx.matrix(i, b1, p2, Class::Const),
                cx.matrix(i, b1, n2, Class::Const),
                cx.matrix(i, b1, b2, Class::Const),
                cx.matrix(i, b2, p1, Class::Const),
                cx.matrix(i, b2, n1, Class::Const),
                cx.matrix(i, b2, b1, Class::Const),
            ];
            let rhs = [cx.rhs(i, b1, Class::Step), cx.rhs(i, b2, Class::Step)];
            lines.push(Line {
                inst: i,
                z0,
                td,
                u: [p1, n1, p2, n2, b1, b2],
                port,
                dc,
                rhs,
                hist: VecDeque::new(),
                pending: None,
                linear: 0,
                floor_hits: std::cell::Cell::new(0),
                post: None,
                last_post: f64::NEG_INFINITY,
                posted: 0,
                gap_hits: 0,
                wmax: [0.0; 2],
            });
        }
        Ok(Some(Box::new(TLineGroup {
            lines,
            phase: Phase::Tran,
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hist(pts: &[(f64, f64)]) -> VecDeque<Sample> {
        pts.iter()
            .map(|&(t, w)| Sample {
                t,
                w1: w,
                w2: -w,
                bk: false,
                kink: false,
            })
            .collect()
    }

    #[test]
    fn stencil_is_exact_on_quadratics_and_constant_before_zero() {
        let q = |t: f64| 1.0 + 2.0 * t - 0.5 * t * t;
        let h = hist(&[
            (-2.0, 3.0),
            (-1.0, 3.0),
            (0.0, 3.0),
            (0.5, q(0.5)),
            (1.25, q(1.25)),
        ]);
        // before the OP point: the constant OP value
        let (v, g) = delayed(&h, -0.3, |s| s.w1);
        assert!(!g);
        assert!((v - 3.0).abs() < 1e-15, "{v}");
        // inside: the stencil (0, 0.5, 1.25) for tau in [0.5, 1.25)
        let h2 = hist(&[(0.0, q(0.0)), (0.5, q(0.5)), (1.25, q(1.25)), (2.0, q(2.0))]);
        for tau in [0.6, 1.0, 1.2, 1.5, 1.9] {
            let (v, _) = delayed(&h2, tau, |s| s.w1);
            assert!((v - q(tau)).abs() < 1e-14, "{tau}: {v} vs {}", q(tau));
            let (v2, _) = delayed(&h2, tau, |s| s.w2);
            assert_eq!(v2, -v);
        }
    }

    #[test]
    fn stencil_bracket_follows_spice3() {
        // tau exactly on a point moves to the next interval (t_{i-1} <= tau < t_i)
        let h = hist(&[(0.0, 0.0), (1.0, 1.0), (2.0, 0.0), (3.0, 5.0)]);
        // stencil (1, 2, 3) at tau = 2: the value at t = 2
        assert_eq!(delayed(&h, 2.0, |s| s.w1).0, 0.0);
        // stencil (0, 1, 2) at tau = 1.5: the parabola through (0,0), (1,1), (2,0)
        assert_eq!(delayed(&h, 1.5, |s| s.w1).0, 0.75);
    }

    #[test]
    fn guard_falls_back_to_linear() {
        let h = hist(&[(0.0, 1.0), (1e-18, 1.0), (1e-9, 2.0)]);
        let (v, g) = delayed(&h, 0.5e-9, |s| s.w1);
        assert!(g);
        assert!((v - 1.5).abs() < 1e-9, "{v}");
    }

    fn step_cx(method: Method) -> StepCx {
        StepCx {
            run: crate::testkit::default_run(),
            t: 0.0,
            h: 0.0,
            order: 2,
            method,
            ag: [0.0; 7],
            delta_old: [0.0; 7],
            minbreak: 0.0,
            src_fact: 1.0,
            src_lt: false,
        }
    }

    #[test]
    fn wave_lte_has_the_charge_form() {
        let cx = step_cx(Method::Trap);
        let t = [3.0, 2.0, 1.0, 0.0];
        // w = t^3: third divided difference 1, factor 1/12; tol = reltol*27 + vntol, h = 1
        let v = t.map(|x| x * x * x);
        let r = cx.run.trtol * (cx.run.reltol * 27.0 + cx.run.vntol) / 1.0 / 0.08333333333;
        assert_eq!(wave_lte(&cx, 2, &v, &t, 0.0), r.sqrt());
        // order 1: second divided difference of t^2 = 1, factor 1/2, no root
        let v = t.map(|x| x * x);
        let r = cx.run.trtol * (cx.run.reltol * 9.0 + cx.run.vntol) / 1.0 / 0.5;
        assert_eq!(wave_lte(&cx, 1, &v, &t, 0.0), r);
        // a quadratic wave has no third difference: no limit; Gear uses its own factor
        assert_eq!(wave_lte(&cx, 2, &v, &t, 0.0), f64::INFINITY);
        let g = wave_lte(&step_cx(Method::Gear), 2, &t.map(|x| x * x * x), &t, 0.0);
        let r = cx.run.trtol * (cx.run.reltol * 27.0 + cx.run.vntol) / 1.0 / 0.2222222222;
        assert_eq!(g, r.sqrt());
        assert!(wave_lte(&cx, 2, &[f64::NAN, 0.0, 0.0, 0.0], &t, 0.0).is_nan());
        // the signal's scale: below it the tolerance stays at reltol*scale (a wave that swung
        // to 100 V earlier keeps a 100 V tolerance near 27 V); below |w| it changes nothing
        let v = t.map(|x| x * x * x);
        let r = cx.run.trtol * (cx.run.reltol * 100.0 + cx.run.vntol) / 1.0 / 0.08333333333;
        assert_eq!(wave_lte(&cx, 2, &v, &t, 100.0), r.sqrt());
        assert_eq!(wave_lte(&cx, 2, &v, &t, 5.0), wave_lte(&cx, 2, &v, &t, 0.0));
    }

    #[test]
    fn stencil_never_straddles_a_corner() {
        // w = max(0, t - 1): corner at t = 1
        let w = |t: f64| fs_spec::fmax(t - 1.0, 0.0);
        let pts = [0.0, 0.5, 1.0, 1.4, 2.0, 2.5];
        let mut h = hist(&pts.map(|t| (t, w(t))));
        // unflagged: the stencil (0.5, 1, 1.4) cuts the corner
        let (v, _) = delayed(&h, 1.2, |s| s.w1);
        assert!((v - 0.2).abs() > 1e-3, "{v}");
        h[2].kink = true;
        // flagged: (1, 1.4, 2) is exact on the linear piece; before the corner unchanged
        for tau in [1.0, 1.2, 1.39, 1.7] {
            let (v, _) = delayed(&h, tau, |s| s.w1);
            assert!((v - w(tau)).abs() < 1e-15, "{tau}: {v}");
        }
        assert!(delayed(&h, 0.7, |s| s.w1).0.abs() < 1e-15);
        // a second corner at the shifted stencil's middle: the line through (1, 1.4)
        h[3].kink = true;
        let (v, _) = delayed(&h, 1.2, |s| s.w1);
        assert!((v - 0.2).abs() < 1e-15, "{v}");
    }

    fn line(td: f64) -> Line {
        Line {
            inst: 0,
            z0: 50.0,
            td,
            u: [0; 6],
            port: [0; 10],
            dc: [0; 6],
            rhs: [0; 2],
            hist: VecDeque::new(),
            pending: None,
            linear: 0,
            floor_hits: std::cell::Cell::new(0),
            post: None,
            last_post: f64::NEG_INFINITY,
            posted: 0,
            gap_hits: 0,
            wmax: [0.0; 2],
        }
    }

    #[test]
    fn corner_test_posts_significant_corners_once_per_gap() {
        let mut cx = step_cx(Method::Trap);
        cx.run.wave_lte = true;
        let td = 1e-8;
        let mut l = line(td);
        // a ramp 1 V/ns ending at t = 1 ns (landed breakpoint), flat afterwards
        l.hist = hist(&[(0.5e-9, 0.5), (1e-9, 1.0)]);
        l.hist[1].bk = true;
        l.hist.push_back(Sample {
            t: 1.2e-9,
            w1: 1.0,
            w2: -1.0,
            bk: false,
            kink: false,
        });
        l.corner_test(&cx);
        assert!(l.hist[1].kink);
        assert_eq!(l.post, Some(1e-9 + td));
        // a straight line through a landed point: no corner, nothing posted
        let mut l = line(td);
        l.hist = hist(&[(0.5e-9, 0.5), (1e-9, 1.0), (1.2e-9, 1.2)]);
        l.hist[1].bk = true;
        l.corner_test(&cx);
        assert!(!l.hist[1].kink && l.post.is_none());
        // gap guard: a corner within Td/16 of the last posted one is counted, not posted
        let mut l = line(td);
        l.last_post = 1e-9 + td - 0.01 * td;
        l.hist = hist(&[(0.5e-9, 0.5), (1e-9, 1.0), (1.2e-9, 1.0)]);
        l.hist[1].bk = true;
        l.corner_test(&cx);
        assert!(l.hist[1].kink && l.post.is_none());
        assert_eq!(l.gap_hits, 1); // the wave's scale: the same 0.125 V corner-cutting error on a wave that swung to
        // 1000 V (tolerance reltol*1000 = 1 V) is no corner
        let mut l = line(td);
        l.wmax = [1000.0; 2];
        l.hist = hist(&[(0.5e-9, 0.5), (1e-9, 1.0), (1.2e-9, 1.0)]);
        l.hist[1].bk = true;
        l.corner_test(&cx);
        assert!(!l.hist[1].kink && l.post.is_none());
    }
}
