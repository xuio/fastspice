//! Source waveform spec functions: PULSE (incl. Ncycles), SIN (incl. Ncycles), EXP,
//! PWL, with LTspice's defaults for missing coefficients, and their breakpoints.
//!
//! Defaults measured in LTspice 17.2.4 (probe F3: `tests/decks/devprobe/wave_*.net`). Unlike
//! SPICE3, none depends on tstep; only EXP's depend on the transient's maxstep:
//! - PULSE needs at least 5 coefficients (LTspice: fatal error otherwise). Missing Ton = 0,
//!   missing Tperiod = not periodic. A period shorter than `Tr + Ton + Tf` becomes
//!   `Tr + Ton + Tf` (`Tperiod = 0` repeats back to back). A zero (or negative) Tr or Tf becomes
//!   `m/10`, `m` = the smallest positive of {Ton, Tperiod - Ton} (Tperiod only when given), and
//!   10 ns if neither is positive. Ncycles counts pulses; afterwards V1. A negative Td acts
//!   as 0.
//! - SIN: missing coefficients are 0 (no frequency → constant `Voff + Vamp*sin(phi)`). Before
//!   Td: `Voff + Vamp*sin(phi)`. After Ncycles the value at the end of the last cycle is held.
//! - EXP(V1 V2 [Td1 [Tau1 [Td2 [Tau2]]]]) (probes `wave_exp_*`, bit-exact on the raws): with
//!   `h = min(maxstep * 1e-3, 1e-7)` ([`exp_scale`], `maxstep` = LTspice's transient maxstep,
//!   [`lt_maxstep`]): missing Td1 = h (an explicit 0 stays 0), missing or zero Tau1/Tau2 = h,
//!   missing or zero Td2 = Td1 + h. Negative values are used as written (a negative Tau grows
//!   exponentially). The value is
//!   `v = V1; if t > Td1 { v = fma(V2-V1, 1-exp(-(t-Td1)/Tau1), v) };
//!    if t > g { v = fma(V1-V2, 1-exp(-(t-Td2)/Tau2), v) }` with `g = Td2 > 0 ? Td2 : Td1`: the
//!   second edge starts at Td2 even before Td1, but a negative Td2 only starts it at Td1.
//!   Breakpoints: Td1 and g.
//!   A 7th coefficient T > 0 repeats the pulse with superposition (LTspice 17.2.4, probes
//!   lt_exp2 and `tests/decks/front/fe2/parse/exp_rep`): `v(t) = v0(t) + sum_{k >= 1,
//!   kT <= t} (v0(t - kT) - V1)` with `v0` the single-pulse value above; T = 0 does not repeat,
//!   a negative T is declined. Repetitions whose two exponentials are both exactly 0 (more than
//!   [`EXP_DECAYED`] time constants after both edges) contribute nothing and are skipped; more
//!   than [`EXP_MAX_TERMS`] live repetitions are declined (`lt:wave:exp:period`). Breakpoints:
//!   Td1 + kT and g + kT.
//! - PWL: before the first point its value, after the last point the last value. Points repeated
//!   at one time are a vertical edge: the value AT that time is the one before the edge
//!   (the first point's), the last point's holds from there on. The transient lands on the edge,
//!   so an integral over the landing step does not see the jump.

use std::f64::consts::PI;

/// Waveform construction error (a decline with a feature key).
#[derive(Clone, Debug, PartialEq)]
pub struct WaveError {
    pub key: &'static str,
    pub message: String,
}

fn err(key: &'static str, message: impl Into<String>) -> WaveError {
    WaveError {
        key,
        message: message.into(),
    }
}

/// Edge time when Tr/Tf is zero and no positive Ton/period exists (probe wave_pulse2).
pub const PULSE_MIN_EDGE: f64 = 10e-9;

#[derive(Clone, Debug, PartialEq)]
pub struct Pulse {
    pub v1: f64,
    pub v2: f64,
    pub td: f64,
    pub tr: f64,
    pub tf: f64,
    pub ton: f64,
    /// `None` = single pulse.
    pub per: Option<f64>,
    pub ncycles: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sin {
    pub vo: f64,
    pub va: f64,
    pub freq: f64,
    pub td: f64,
    pub theta: f64,
    /// Phase in degrees as written.
    pub phi: f64,
    pub ncycles: Option<f64>,
}

/// SFFM(Voff Vamp Fcar MDI Fsig): `Voff + Vamp sin(2 pi Fcar t + MDI sin(2 pi Fsig t))` from
/// t = 0, missing values 0 (LTspice 17.2.4 probes `tests/decks/devprobe/rs1_sffm_*`, fixtures
/// `tests/fixtures/ltspice/devprobe/rs1_sffm_*`: the values match to 1.4e-14; a 6th and 7th
/// value are accepted and ignored, no delay or phase; no breakpoints).
#[derive(Clone, Debug, PartialEq)]
pub struct Sffm {
    pub vo: f64,
    pub va: f64,
    pub fc: f64,
    pub mdi: f64,
    pub fs: f64,
}

/// EXP with LTspice's defaults applied (effective coefficients).
#[derive(Clone, Debug, PartialEq)]
pub struct Exp {
    pub v1: f64,
    pub v2: f64,
    pub td1: f64,
    pub tau1: f64,
    pub td2: f64,
    pub tau2: f64,
    /// Repetition period (7th coefficient, > 0), module docs.
    pub period: Option<f64>,
}

/// `exp(-x)` is exactly 0 in binary64 for `x > EXP_DECAYED` (module docs, EXP period).
pub const EXP_DECAYED: f64 = 746.0;
/// Most live EXP repetitions summed per evaluation (module docs).
pub const EXP_MAX_TERMS: f64 = 4096.0;

/// Time scale of EXP's missing or zero coefficients: `min(maxstep * 1e-3, 1e-7)` (probes
/// `wave_exp_*`: `.tran 0 1m 0 1u` gives exactly `1e-9` (`1u / 1000` would be
/// 9.999999999999999e-10), `.tran 0 102.4m` gives exactly `1e-7` (`1e-4 * 1e-3` would be
/// 1.0000000000000001e-7)).
pub fn exp_scale(maxstep: f64) -> f64 {
    let h = maxstep * 1e-3;
    if h < 1e-7 { h } else { 1e-7 }
}

/// LTspice's transient maxstep as EXP's defaults see it (probes `wave_exp_*`): the smaller of
/// `.tran` Tmax and `.options maxstep` (each when given and positive; `wave_exp_both`,
/// `wave_exp_both2`), else `tstop / 1024` (`fs_spec::defaults::MAXSTEP_DIVISOR`). A Tmax above
/// tstop is not clamped. Without a `.tran` (`tstop = None`) and options: infinity (the scale is
/// then the 1e-7 cap; the values at t = 0 do not depend on it, probe `wave_exp_oponly`).
pub fn lt_maxstep(tstop: Option<f64>, tmax: Option<f64>, opt_maxstep: Option<f64>) -> f64 {
    let pos = |m: Option<f64>| m.filter(|&m| m > 0.0);
    match (pos(tmax), pos(opt_maxstep)) {
        (Some(a), Some(b)) => crate::fmin(a, b),
        (Some(m), None) | (None, Some(m)) => m,
        (None, None) => match tstop {
            Some(t) => t / crate::defaults::MAXSTEP_DIVISOR.value,
            None => f64::INFINITY,
        },
    }
}

/// How far (in units of the time's epsilon) past a vertical PWL edge a time still counts as the
/// edge's own ([`Pwl::value`]): the rounding of a landing step.
pub const PWL_EDGE_ULPS: f64 = 4.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Pwl {
    /// Absolute times, non-decreasing.
    pub pts: Vec<(f64, f64)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Waveform {
    Pulse(Pulse),
    Sin(Sin),
    Exp(Exp),
    Pwl(Pwl),
    Sffm(Sffm),
    /// `@` FRA device stimulus (fs-spec `fra`).
    Fra(FraWave),
    Tones(Tones),
    /// `wavefile=`: straight lines between the samples of a sound file.
    File(fs_ir::pcm::Samples),
}

/// A sum of sines from t = 0: `vo + sum va sin(2 pi f t + phi)`, the `TONE(...)` words of a
/// source (fastspice's own; no delay, no damping, no breakpoints).
#[derive(Clone, Debug, PartialEq)]
pub struct Tones {
    pub vo: f64,
    pub tones: Vec<Tone>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tone {
    pub va: f64,
    pub freq: f64,
    /// Phase in degrees.
    pub phi: f64,
}

impl Tones {
    pub fn value(&self, t: f64) -> f64 {
        let t = if t > 0.0 { t } else { 0.0 };
        self.tones.iter().fold(self.vo, |v, s| {
            v + s.va * fs_libm::sin(2.0 * PI * s.freq * t + s.phi * (PI / 180.0))
        })
    }
}

/// An FRA stimulus with its segment bounds (the breakpoints).
#[derive(Clone, Debug, PartialEq)]
pub struct FraWave {
    pub sched: crate::fra::Schedule,
    bounds: Vec<f64>,
}

fn arg(a: &[f64], k: usize) -> Option<f64> {
    a.get(k).copied()
}

/// The lazy PWL posting rule of [`Waveform::breakpoints_lazy`] over a plain list of
/// non-decreasing times (corners of a waveform that is not a source's).
pub fn times_lazy(
    times: &[f64],
    cur: &mut BreakCursor,
    t: f64,
    near: f64,
    sink: &mut dyn FnMut(f64),
) {
    post_times_lazy(times.len(), |i| times[i], cur, t, near, sink);
}

impl Waveform {
    /// PULSE(V1 V2 Td Tr Tf Ton Tper [Ncycles]) with coefficients as written. A ninth one, which
    /// no netlist can give (front end, SIMPLIS sources), takes a negative Td as it stands: the
    /// source has been running since then.
    pub fn pulse(a: &[f64], ncycles: Option<f64>) -> Result<Waveform, WaveError> {
        if a.len() < 5 {
            return Err(err(
                "lt:wave:pulse:args",
                format!("PULSE needs at least 5 coefficients, got {}", a.len()),
            ));
        }
        if a.len() > 9 {
            return Err(err(
                "lt:wave:pulse:args",
                "PULSE with more than 8 coefficients",
            ));
        }
        let ton = arg(a, 5).unwrap_or(0.0);
        let ton = if ton > 0.0 { ton } else { 0.0 };
        let per = arg(a, 6);
        let ncycles = ncycles.or(arg(a, 7));
        let mut m = f64::INFINITY;
        if ton > 0.0 {
            m = ton;
        }
        if let Some(p) = per {
            let off = p - ton;
            if off > 0.0 && off < m {
                m = off;
            }
        }
        let edge = if m.is_finite() {
            m / 10.0
        } else {
            PULSE_MIN_EDGE
        };
        let tr = if a[3] > 0.0 { a[3] } else { edge };
        let tf = if a[4] > 0.0 { a[4] } else { edge };
        let per = per.map(|p| {
            let min = tr + ton + tf;
            if p < min { min } else { p }
        });
        Ok(Waveform::Pulse(Pulse {
            v1: a[0],
            v2: a[1],
            // a negative delay acts as 0 (probe wave_pulse V7)
            td: if a[2] > 0.0 || a.len() == 9 {
                a[2]
            } else {
                0.0
            },
            tr,
            tf,
            ton,
            per,
            ncycles,
        }))
    }

    /// SIN(Voff Vamp Freq Td Theta Phi [Ncycles]).
    pub fn sin(a: &[f64], ncycles: Option<f64>) -> Result<Waveform, WaveError> {
        if a.len() < 2 || a.len() > 7 {
            return Err(err(
                "lt:wave:sin:args",
                format!("SIN with {} coefficients", a.len()),
            ));
        }
        let g = |k| arg(a, k).unwrap_or(0.0);
        Ok(Waveform::Sin(Sin {
            vo: a[0],
            va: a[1],
            freq: g(2),
            td: g(3),
            theta: g(4),
            phi: g(5),
            ncycles: ncycles.or(arg(a, 6)),
        }))
    }

    /// SFFM(Voff Vamp Fcar MDI Fsig [x x]) with coefficients as written, missing ones 0 (the
    /// front end passes at most 7; LTspice ignores the 6th and 7th).
    pub fn sffm(a: &[f64]) -> Result<Waveform, WaveError> {
        if a.len() > 7 {
            return Err(err(
                "lt:wave:sffm:args",
                format!("SFFM with {} coefficients", a.len()),
            ));
        }
        let g = |k| arg(a, k).unwrap_or(0.0);
        Ok(Waveform::Sffm(Sffm {
            vo: g(0),
            va: g(1),
            fc: g(2),
            mdi: g(3),
            fs: g(4),
        }))
    }

    /// EXP(V1 V2 [Td1 [Tau1 [Td2 [Tau2 [T]]]]]) with coefficients as written; `h` =
    /// [`exp_scale`] of the run's maxstep (module docs for the defaults and the period T).
    pub fn exp(a: &[f64], h: f64) -> Result<Waveform, WaveError> {
        if a.len() < 2 || a.len() > 7 {
            return Err(err(
                "lt:wave:exp:args",
                format!("EXP with {} coefficients", a.len()),
            ));
        }
        if !(h > 0.0 && h.is_finite()) {
            return Err(err(
                "lt:wave:exp:scale",
                "EXP default time scale is not positive",
            ));
        }
        // a zero (or missing) coefficient takes the default, except Td1 = 0 as written
        let nz = |k| arg(a, k).filter(|&x| x != 0.0);
        let td1 = arg(a, 2).unwrap_or(h);
        let mut e = Exp {
            v1: a[0],
            v2: a[1],
            td1,
            tau1: nz(3).unwrap_or(h),
            td2: nz(4).unwrap_or(td1 + h),
            tau2: nz(5).unwrap_or(h),
            period: None,
        };
        // T = 0 (as written) does not repeat
        if let Some(p) = arg(a, 6).filter(|&p| p != 0.0) {
            let live = e.live_window() / p;
            if !(p > 0.0 && p.is_finite() && live.is_finite() && live <= EXP_MAX_TERMS) {
                return Err(err(
                    "lt:wave:exp:period",
                    format!(
                        "EXP period {p}: must be positive with at most {EXP_MAX_TERMS} overlapping repetitions"
                    ),
                ));
            }
            e.period = Some(p);
        }
        Ok(Waveform::Exp(e))
    }

    /// PWL with absolute, non-decreasing times.
    pub fn pwl(pts: &[(f64, f64)]) -> Result<Waveform, WaveError> {
        if pts.is_empty() {
            return Err(err("lt:wave:pwl:empty", "PWL without points"));
        }
        if pts.windows(2).any(|w| !(w[1].0 >= w[0].0)) {
            return Err(err("lt:wave:pwl:order", "PWL times must not decrease"));
        }
        Ok(Waveform::Pwl(Pwl { pts: pts.to_vec() }))
    }

    /// The samples of a sound file.
    pub fn file(w: &fs_ir::Wave) -> Result<Waveform, WaveError> {
        let s = w.samples.clone();
        s.map(Waveform::File)
            .ok_or_else(|| err("lt:src:wavefile", "the samples of the file are missing"))
    }

    /// The `@` FRA stimulus from its encoded schedule (`fs_ir::WaveKind::Fra` args).
    pub fn fra(args: &[f64]) -> Result<Waveform, WaveError> {
        let sched = crate::fra::Schedule::decode(args).map_err(|m| err("lt:fra:schedule", m))?;
        let bounds = sched.bounds();
        Ok(Waveform::Fra(FraWave { sched, bounds }))
    }

    /// Mean value, then peak value, frequency and phase of each tone (`fs_ir::WaveKind::Tones`).
    pub fn tones(a: &[f64]) -> Result<Waveform, WaveError> {
        let good = a.len() % 3 == 1 && a.iter().all(|x| x.is_finite());
        let tones: Vec<Tone> = (a.get(1..).unwrap_or(&[]).chunks_exact(3))
            .map(|c| Tone {
                va: c[0],
                freq: c[1],
                phi: c[2],
            })
            .collect();
        if !good || tones.iter().any(|t| t.freq <= 0.0) {
            return Err(err(
                "wave:tone:args",
                "TONE needs finite values and frequencies above 0",
            ));
        }
        Ok(Waveform::Tones(Tones { vo: a[0], tones }))
    }

    /// Value at time t.
    pub fn value(&self, t: f64) -> f64 {
        match self {
            Waveform::Tones(s) => s.value(t),
            Waveform::Fra(f) => f.sched.value(t),
            Waveform::Pulse(p) => p.value(t),
            Waveform::Sin(s) => s.value(t),
            Waveform::Sffm(s) => s.value(t),
            Waveform::Exp(e) => e.value(t),
            Waveform::Pwl(w) => w.value(t),
            Waveform::File(s) => s.value(t),
        }
    }

    /// Post the breakpoints in `[t, t + horizon]` plus the first one after it (lazy posting:
    /// callers ask again later).
    pub fn breakpoints(&self, t: f64, horizon: f64, sink: &mut dyn FnMut(f64)) {
        match self {
            Waveform::Pulse(p) => p.breakpoints(t, horizon, sink),
            Waveform::Sin(s) => {
                for b in [Some(s.td), s.end()].into_iter().flatten() {
                    if b >= t {
                        sink(b);
                    }
                }
            }
            Waveform::Exp(e) => {
                let s2 = e.start2();
                for b in [Some(e.td1), (s2 != e.td1).then_some(s2)]
                    .into_iter()
                    .flatten()
                {
                    match e.period {
                        None => {
                            if b >= t {
                                sink(b);
                            }
                        }
                        Some(p) => post_series(b, p, t, horizon, &mut 0.0, sink),
                    }
                }
            }
            Waveform::Fra(f) => post_times(&f.bounds, t, horizon, sink),
            // no breakpoints (LTspice: a constant SFFM steps like a DC source, probe
            // rs1_sffm_fc0); the step cap is fs-core steprules'
            Waveform::Sffm(_) | Waveform::Tones(_) => {}
            Waveform::File(s) => {
                let cur = &mut BreakCursor::default();
                post_times_lazy(s.pcm.frames(), |k| s.time(k), cur, t, horizon, sink);
            }
            Waveform::Pwl(w) => {
                let mut past = false;
                for &(pt, _) in &w.pts {
                    if pt >= t {
                        sink(pt);
                        if pt > t + horizon {
                            if past {
                                break;
                            }
                            past = true;
                        }
                    }
                }
            }
        }
    }

    /// Lazy form of `breakpoints(t, near, sink)` (sources post their corners one
    /// period ahead, not at every accepted point). Called with non-decreasing `t` (one cursor
    /// per source and analysis phase), it posts every time that the eager call at the same `t`
    /// would post **for the first time**, in the same order, and skips the re-posts of times an
    /// earlier call already posted. Window per call (as the eager call): PULSE the current and
    /// the next period, PWL the points up to the second one after `t + near`, SIN/EXP their
    /// fixed times (posted once).
    ///
    /// `near`: the caller's table keeps no entry within `near` of `t`. PWL points there
    /// do not count as the corners ahead: they are dropped as passed, and with only those posted
    /// the next step could cross a whole pulse behind them.
    pub fn breakpoints_lazy(
        &self,
        cur: &mut BreakCursor,
        t: f64,
        near: f64,
        sink: &mut dyn FnMut(f64),
    ) {
        match self {
            Waveform::Pulse(p) => p.breakpoints_lazy(cur, t, sink),
            Waveform::Fra(f) => times_lazy(&f.bounds, cur, t, near, sink),
            Waveform::Exp(e) if e.period.is_some() => {
                // a periodic EXP: each corner series as PULSE's periods (`next_k`, `next_k2`)
                let p = e.period.unwrap_or(f64::INFINITY);
                let s2 = e.start2();
                post_series(e.td1, p, t, 0.0, &mut cur.next_k, sink);
                if s2 != e.td1 {
                    post_series(s2, p, t, 0.0, &mut cur.next_k2, sink);
                }
            }
            Waveform::Pwl(w) => post_times_lazy(w.pts.len(), |i| w.pts[i].0, cur, t, near, sink),
            // (a time point on every sample, as LTspice)
            Waveform::File(s) => {
                post_times_lazy(s.pcm.frames(), |k| s.time(k), cur, t, near, sink);
            }
            _ => {
                if !cur.done {
                    self.breakpoints(t, 0.0, sink);
                    cur.done = true;
                }
            }
        }
    }
}

/// The PWL posting rule over a non-decreasing list of times (eager form): every time in
/// `[t, t + horizon]` plus the first one after it.
fn post_times(times: &[f64], t: f64, horizon: f64, sink: &mut dyn FnMut(f64)) {
    let mut past = false;
    for &pt in times {
        if pt >= t {
            sink(pt);
            if pt > t + horizon {
                if past {
                    break;
                }
                past = true;
            }
        }
    }
}

/// Lazy form of [`post_times`] with the horizon `near` over the times `at(0..n)`: the eager
/// loop's control flow from the first time >= t (times are non-decreasing and t never decreases,
/// so the ones before stay < t); only times at or after the post cursor are new.
fn post_times_lazy(
    n: usize,
    at: impl Fn(usize) -> f64,
    cur: &mut BreakCursor,
    t: f64,
    near: f64,
    sink: &mut dyn FnMut(f64),
) {
    while cur.lo_i < n && !(at(cur.lo_i) >= t) {
        cur.lo_i += 1;
    }
    let mut past = false;
    for i in cur.lo_i..n {
        let pt = at(i);
        if i >= cur.next_i {
            sink(pt);
            cur.next_i = i + 1;
        }
        if pt > t + near {
            if past {
                break;
            }
            past = true;
        }
    }
}

/// Per-source state of [`Waveform::breakpoints_lazy`]. A fresh cursor posts like the eager
/// call; reset it whenever `t` may go backwards (new analysis phase).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BreakCursor {
    /// PULSE: first period not yet posted.
    next_k: f64,
    /// PWL: first point not yet posted; first point >= the last `t`.
    next_i: usize,
    lo_i: usize,
    /// SIN/EXP/single PULSE: fixed times posted.
    done: bool,
    /// Periodic EXP: first repetition of the second corner not yet posted (`next_k`: first).
    next_k2: f64,
}

/// Periodic corner series `b + k*p` (k >= 0): post every time in `[t, t + horizon]` plus the
/// first one after it, skipping repetitions below `*next` (the lazy cursor; the eager call
/// passes a fresh 0) and advancing it past what was posted.
fn post_series(b: f64, p: f64, t: f64, horizon: f64, next: &mut f64, sink: &mut dyn FnMut(f64)) {
    let mut k = crate::fmax(((t - b) / p).ceil(), 0.0);
    loop {
        let bk = b + k * p;
        if bk >= t {
            if k >= *next {
                sink(bk);
                *next = k + 1.0;
            }
            if bk > t + horizon {
                break;
            }
        }
        k += 1.0;
    }
}

impl Pulse {
    pub fn value(&self, t: f64) -> f64 {
        if !(t >= self.td) {
            return self.v1;
        }
        let mut tt = t - self.td;
        if let Some(per) = self.per {
            let k = (tt / per).floor();
            if let Some(n) = self.ncycles {
                if k >= n {
                    return self.v1;
                }
            }
            tt -= k * per;
        } else if let Some(n) = self.ncycles {
            if n < 1.0 {
                return self.v1;
            }
        }
        if tt < self.tr {
            self.v1 + (self.v2 - self.v1) * (tt / self.tr)
        } else if tt < self.tr + self.ton {
            self.v2
        } else if tt < self.tr + self.ton + self.tf {
            self.v2 + (self.v1 - self.v2) * ((tt - self.tr - self.ton) / self.tf)
        } else {
            self.v1
        }
    }

    fn breakpoints(&self, t: f64, horizon: f64, sink: &mut dyn FnMut(f64)) {
        let corners = [
            0.0,
            self.tr,
            self.tr + self.ton,
            self.tr + self.ton + self.tf,
        ];
        let Some(per) = self.per else {
            for c in corners {
                if self.td + c >= t {
                    sink(self.td + c);
                }
            }
            return;
        };
        let rel = t - self.td;
        let k0 = if rel > 0.0 { (rel / per).floor() } else { 0.0 };
        let mut k = k0;
        loop {
            if let Some(n) = self.ncycles {
                if k >= n {
                    break;
                }
            }
            let base = self.td + k * per;
            for c in corners {
                if base + c >= t {
                    sink(base + c);
                }
            }
            if base > t + horizon {
                break;
            }
            k += 1.0;
        }
    }

    /// The first corner strictly after `tmin` and the distance from it to the following corner
    /// (`+inf` when none follows), for the PULSE corner step rule. Corners
    /// are computed with the same arithmetic as [`Pulse::breakpoints`] (`td + k*per + c`), so a
    /// step that lands on one lands on the posted breakpoint; a corner within `merge` of the
    /// first one is the same corner (zero Ton, back-to-back periods). `None` when no corner
    /// lies after `tmin`.
    pub fn corner_after(&self, tmin: f64, merge: f64) -> Option<(f64, f64)> {
        let corners = [
            0.0,
            self.tr,
            self.tr + self.ton,
            self.tr + self.ton + self.tf,
        ];
        let mut first: Option<f64> = None;
        // single pulse: period 0 only; periodic: start one period early (floor rounding) and
        // stop after three periods (the first corner after tmin and its successor lie in two
        // consecutive periods)
        let (k0, k1) = match self.per {
            None => (0.0, 0.0),
            Some(per) => {
                let rel = tmin - self.td;
                let k = if rel > 0.0 { (rel / per).floor() } else { 0.0 };
                let k = if k >= 1.0 { k - 1.0 } else { 0.0 };
                (k, k + 3.0)
            }
        };
        let mut k = k0;
        while k <= k1 {
            if let (Some(_), Some(n)) = (self.per, self.ncycles) {
                if k >= n {
                    break;
                }
            }
            let base = self.td + k * self.per.unwrap_or(0.0);
            for c in corners {
                let x = base + c;
                if !(x > tmin) {
                    continue;
                }
                match first {
                    None => first = Some(x),
                    Some(f) if x > f + merge => return Some((f, x - f)),
                    Some(_) => {}
                }
            }
            k += 1.0;
        }
        first.map(|f| (f, f64::INFINITY))
    }

    /// [`Pulse::breakpoints`] with horizon 0, posting only periods `k >= cur.next_k` (the
    /// periods below were posted by an earlier call; the loop's control flow is the eager one).
    fn breakpoints_lazy(&self, cur: &mut BreakCursor, t: f64, sink: &mut dyn FnMut(f64)) {
        let corners = [
            0.0,
            self.tr,
            self.tr + self.ton,
            self.tr + self.ton + self.tf,
        ];
        let Some(per) = self.per else {
            if !cur.done {
                for c in corners {
                    if self.td + c >= t {
                        sink(self.td + c);
                    }
                }
                cur.done = true;
            }
            return;
        };
        let rel = t - self.td;
        let k0 = if rel > 0.0 { (rel / per).floor() } else { 0.0 };
        let mut k = k0;
        loop {
            if let Some(n) = self.ncycles {
                if k >= n {
                    break;
                }
            }
            let base = self.td + k * per;
            if k >= cur.next_k {
                for c in corners {
                    if base + c >= t {
                        sink(base + c);
                    }
                }
                cur.next_k = k + 1.0;
            }
            if base > t {
                break;
            }
            k += 1.0;
        }
    }
}

impl Sin {
    /// End of the last cycle, if Ncycles is given.
    pub fn end(&self) -> Option<f64> {
        match self.ncycles {
            Some(n) if self.freq > 0.0 => Some(self.td + n / self.freq),
            _ => None,
        }
    }

    pub fn value(&self, t: f64) -> f64 {
        let ph = self.phi * (PI / 180.0);
        if !(t > self.td) {
            return self.vo + self.va * fs_libm::sin(ph);
        }
        let t = match self.end() {
            Some(e) if t > e => e,
            _ => t,
        };
        let x = t - self.td;
        self.vo
            + self.va * fs_libm::exp(-x * self.theta) * fs_libm::sin(2.0 * PI * self.freq * x + ph)
    }
}

impl Sffm {
    /// The instantaneous phase `2 pi Fcar t + MDI sin(2 pi Fsig t)` (radians).
    pub fn phase(&self, t: f64) -> f64 {
        2.0 * PI * self.fc * t + self.mdi * fs_libm::sin(2.0 * PI * self.fs * t)
    }

    pub fn value(&self, t: f64) -> f64 {
        self.vo + self.va * fs_libm::sin(self.phase(t))
    }
}

impl Exp {
    /// Time after which the second edge acts: Td2, or Td1 when Td2 is not positive (probe
    /// `wave_exp_ord`: Td2 < Td1 starts it before Td1, a negative Td2 only at Td1).
    pub fn start2(&self) -> f64 {
        if self.td2 > 0.0 { self.td2 } else { self.td1 }
    }

    /// LTspice's evaluation, bit-exact on the probe raws: two fused multiply-adds (the
    /// unfused `v1 + (v2-v1)*(1-e)` differs in the last bits when V1 != 0).
    pub fn value(&self, t: f64) -> f64 {
        let mut v = self.single(t);
        if let Some(p) = self.period {
            let w = self.live_window();
            let mut k = crate::fmax(((t - w) / p).ceil(), 1.0);
            while k * p <= t {
                v += self.single(t - k * p) - self.v1;
                k += 1.0;
            }
        }
        v
    }

    /// Time after the pulse start beyond which both exponentials are exactly 0 (module docs).
    fn live_window(&self) -> f64 {
        crate::fmax(
            crate::fmax(self.td1 + EXP_DECAYED * self.tau1, self.start2()),
            self.td2 + EXP_DECAYED * self.tau2,
        )
    }

    /// One pulse (no repetition).
    fn single(&self, t: f64) -> f64 {
        let mut v = self.v1;
        if t > self.td1 {
            let e = fs_libm::exp(-(t - self.td1) / self.tau1);
            v = fs_libm::fma(self.v2 - self.v1, 1.0 - e, v);
        }
        if t > self.start2() {
            let e = fs_libm::exp(-(t - self.td2) / self.tau2);
            v = fs_libm::fma(self.v1 - self.v2, 1.0 - e, v);
        }
        v
    }
}

impl Pwl {
    pub fn value(&self, t: f64) -> f64 {
        let p = &self.pts;
        let n = p.len();
        if !(t > p[0].0) {
            return p[0].1;
        }
        if t >= p[n - 1].0 {
            return self.before_edge(n - 1, t).unwrap_or(p[n - 1].1);
        }
        // last i with p[i].0 <= t (i < n-1)
        let (mut lo, mut hi) = (0usize, n - 1);
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if p[mid].0 <= t {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        if let Some(v) = self.before_edge(lo, t) {
            return v;
        }
        let (t0, v0) = p[lo];
        let (t1, v1) = p[lo + 1];
        v0 + (t - t0) * ((v1 - v0) / (t1 - t0))
    }

    /// `i` is the last point at or before `t`. If it ends a vertical edge (points repeated
    /// at its time with another value) and `t` is that time (within [`PWL_EDGE_ULPS`]: a landing
    /// `t + (T - t)` may round past it), the value before the edge.
    #[inline]
    fn before_edge(&self, i: usize, t: f64) -> Option<f64> {
        let p = &self.pts;
        let (te, after) = p[i];
        if i == 0 || p[i - 1].0 != te || t - te > PWL_EDGE_ULPS * f64::EPSILON * te {
            return None;
        }
        let j = p.partition_point(|q| q.0 < te);
        (p[j].1 != after).then_some(p[j].1)
    }

    /// The vertical edges: each time with repeated points of different first and last
    /// value, and the distance to the next point (infinite after the last one).
    pub fn vertical_edges(&self) -> Vec<(f64, f64)> {
        let mut out = Vec::new();
        let mut rest = &self.pts[..];
        while let Some(&(te, before)) = rest.first() {
            let n = rest.partition_point(|q| q.0 <= te);
            if rest[n - 1].1 != before {
                out.push((te, rest.get(n).map_or(f64::INFINITY, |q| q.0 - te)));
            }
            rest = &rest[n..];
        }
        out
    }
}

/// Does `.tran ... startup` ramp this independent V/I source? Only a DC-only source (no
/// waveform) at the top level: a source inside a subcircuit (flattened name `x<inst>.<name>`,
/// `fs_ir::Instance::name`) keeps its DC value at the OP and after it (LTspice probes
/// tests/decks/devprobe/src_startup_sub, src_startup_subcap). The single rule for the source
/// kind (its value) and the OP-by-inspection predicate (its value at t = 0): they must agree.
pub fn startup_ramps(flat_name: &str, has_wave: bool) -> bool {
    // (`#amb`: the ambient temperature of a `.heat` card)
    !has_wave && !flat_name.starts_with('x') && !flat_name.ends_with("#amb")
}

/// `.tran ... startup`: DC-only sources ramp from 0 to their value over this time (LTspice;
/// the reference converter expands them to `PWL(0 0 20u dc)`).
pub fn startup_ramp(dc: f64, ramp: f64) -> Waveform {
    Waveform::Pwl(Pwl {
        pts: vec![(0.0, 0.0), (ramp, dc)],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pulse_defaults() {
        let w = Waveform::pulse(&[0.0, 1.0, 100e-6, 0.0, 0.0, 50e-6, 300e-6], None).unwrap();
        let Waveform::Pulse(p) = &w else { panic!() };
        assert_eq!(p.tr, 5e-6);
        let w = Waveform::pulse(&[0.0, 1.0, 100e-6, 0.0, 0.0, 200e-6, 300e-6], None).unwrap();
        let Waveform::Pulse(p) = &w else { panic!() };
        assert_eq!(p.tr, (300e-6 - 200e-6) / 10.0);
        let w = Waveform::pulse(&[0.0, 1.0, 100e-6, 0.0, 0.0], None).unwrap();
        let Waveform::Pulse(p) = &w else { panic!() };
        assert_eq!((p.tr, p.ton, p.per), (PULSE_MIN_EDGE, 0.0, None));
        let w = Waveform::pulse(&[0.0, 1.0, 100e-6, 10e-6, 20e-6, 50e-6, 0.0], None).unwrap();
        let Waveform::Pulse(p) = &w else { panic!() };
        assert_eq!(p.per, Some(80e-6));
        assert!(Waveform::pulse(&[0.0, 1.0], None).is_err());
    }

    /// Corners agree with the posted breakpoints and the following-corner distance is the
    /// segment after the corner (Tr, Ton, Tf, the off time).
    #[test]
    fn pulse_corner_after() {
        let w = Waveform::pulse(&[0.0, 1.0, 1e-6, 1e-9, 2e-9, 5e-6, 10e-6], None).unwrap();
        let Waveform::Pulse(p) = &w else { panic!() };
        let mut posted = Vec::new();
        p.breakpoints(0.0, 30e-6, &mut |b| posted.push(b));
        let mut t = -1.0;
        let mut found = Vec::new();
        while let Some((c, e)) = p.corner_after(t, 0.0) {
            if c > 25e-6 {
                break;
            }
            found.push(c);
            assert!(e > 0.0);
            t = c;
        }
        assert_eq!(found, posted[..found.len()].to_vec());
        let close = |a: f64, b: f64| (a - b).abs() <= 1e-6 * b;
        let (c, e) = p.corner_after(0.5e-6, 0.0).unwrap();
        assert!(c == 1e-6 && close(e, 1e-9));
        let (c, e) = p.corner_after(1e-6, 0.0).unwrap();
        assert!(c == 1e-6 + 1e-9 && close(e, 5e-6));
        let (_, e) = p.corner_after(3e-6, 0.0).unwrap();
        assert!(close(e, 2e-9));
        // single pulse: the last corner has no successor, nothing after it
        let w = Waveform::pulse(&[0.0, 1.0, 1e-6, 1e-9, 1e-9, 1e-6], None).unwrap();
        let Waveform::Pulse(p) = &w else { panic!() };
        assert_eq!(p.corner_after(2.0015e-6, 0.0).unwrap().1, f64::INFINITY);
        assert_eq!(p.corner_after(3e-6, 0.0), None);
        // Ncycles 1: no corner of the second period; zero Ton merges two corners
        let w = Waveform::pulse(&[0.0, 1.0, 0.0, 1e-9, 1e-9, 0.0, 1e-6, 1.0], None).unwrap();
        let Waveform::Pulse(p) = &w else { panic!() };
        let (c, e) = p.corner_after(0.0, 0.0).unwrap();
        assert!(c == 1e-9 && close(e, 1e-9));
        assert_eq!(
            p.corner_after(1e-9, 0.0),
            Some((1e-9 + 0.0 + 1e-9, f64::INFINITY))
        );
        assert_eq!(p.corner_after(2e-9, 0.0), None);
    }

    /// The value before a vertical edge at its time, the one after it from there on.
    #[test]
    fn pwl_vertical_edges() {
        let w = |p: &[(f64, f64)]| match Waveform::pwl(p).unwrap() {
            Waveform::Pwl(w) => w,
            _ => unreachable!(),
        };
        let up = |t: f64| f64::from_bits(t.to_bits() + 1);
        let a = w(&[
            (0.0, 0.0),
            (1e-3, 0.0),
            (1e-3, 5.0),
            (2e-3, 5.0),
            (2e-3, 1.0),
        ]);
        assert_eq!(a.value(1e-3), 0.0);
        assert_eq!(a.value(up(1e-3)), 0.0, "a landing rounded past the edge");
        assert_eq!(a.value(1e-3 + 1e-15), 5.0);
        assert_eq!(a.value(2e-3), 5.0);
        assert_eq!(a.value(2.1e-3), 1.0);
        let e = a.vertical_edges();
        assert_eq!(e.len(), 2);
        assert_eq!((e[0], e[1].0), ((1e-3, 1e-3), 2e-3));
        assert_eq!(e[1].1, f64::INFINITY);
        // three points at one time; an edge at the first point
        let b = w(&[(0.0, 0.0), (1.0, 1.0), (1.0, 9.0), (1.0, 3.0), (2.0, 3.0)]);
        assert_eq!((b.value(1.0), b.value(1.0 + 1e-12)), (1.0, 3.0));
        assert_eq!(b.vertical_edges(), [(1.0, 1.0)]);
        let c = w(&[(0.0, 0.0), (0.0, 5.0)]);
        assert_eq!((c.value(0.0), c.value(1e-18)), (0.0, 5.0));
        // no edge: distinct times, or a repeated point that returns to its value
        let d = w(&[(0.0, 0.0), (1.0, 2.0), (1.0, 2.0), (2.0, 4.0)]);
        assert!(d.vertical_edges().is_empty());
        assert_eq!(d.value(1.0), 2.0);
        assert_eq!(d.value(up(1.0)), 2.0 + 2.0 * f64::EPSILON);
    }

    #[test]
    fn exp_scale_rule() {
        // probes wave_exp_tmax (1u * 1e-3, not 1u / 1000), wave_exp_cap (the 1e-7 cap)
        assert_eq!(exp_scale(1e-6), 1e-9);
        assert_eq!(exp_scale(1e-3 / 1024.0), 9.765625e-10);
        assert_eq!(exp_scale(102.4e-3 / 1024.0), 1e-7);
        assert_eq!(exp_scale(1.0 / 1024.0), 1e-7);
        assert_eq!(lt_maxstep(Some(1e-3), None, None), 1e-3 / 1024.0);
        assert_eq!(lt_maxstep(Some(1e-3), Some(1e-6), None), 1e-6);
        assert_eq!(lt_maxstep(Some(10e-6), Some(1e-3), None), 1e-3);
        assert_eq!(lt_maxstep(Some(1e-3), Some(10e-6), Some(1e-6)), 1e-6);
        assert_eq!(lt_maxstep(Some(1e-3), Some(1e-6), Some(10e-6)), 1e-6);
        assert_eq!(lt_maxstep(Some(1e-3), None, Some(1e-6)), 1e-6);
        assert_eq!(lt_maxstep(None, None, None), f64::INFINITY);
        assert_eq!(exp_scale(lt_maxstep(None, None, None)), 1e-7);
    }

    #[test]
    fn exp_defaults() {
        let h = 9.765625e-10;
        let e = |a: &[f64]| match Waveform::exp(a, h).unwrap() {
            Waveform::Exp(e) => (e.td1, e.tau1, e.td2, e.tau2),
            _ => unreachable!(),
        };
        assert_eq!(e(&[0.0, 1.0]), (h, h, 2.0 * h, h));
        assert_eq!(e(&[0.0, 1.0, 1e-4]), (1e-4, h, 1e-4 + h, h));
        assert_eq!(e(&[0.0, 1.0, 1e-4, 5e-5]), (1e-4, 5e-5, 1e-4 + h, h));
        assert_eq!(e(&[0.0, 1.0, 1e-4, 5e-5, 4e-4]), (1e-4, 5e-5, 4e-4, h));
        // explicit Td1 = 0 stays 0; zero Tau1/Td2/Tau2 take the defaults
        assert_eq!(e(&[0.0, 1.0, 0.0]), (0.0, h, h, h));
        assert_eq!(e(&[0.0, 1.0, 1e-4, 0.0, 0.0, 0.0]), (1e-4, h, 1e-4 + h, h));
        assert!(Waveform::exp(&[0.0], h).is_err());
        assert!(Waveform::exp(&[0.0; 8], h).is_err());
        // 7th coefficient: repetition period; 0 = none, negative or too short = declined
        let per = |a: &[f64]| match Waveform::exp(a, h) {
            Ok(Waveform::Exp(e)) => Ok(e.period),
            Ok(_) => unreachable!(),
            Err(e) => Err(e.key),
        };
        assert_eq!(per(&[0.0, 1.0, 0.0, 1e-6, 1e-6, 1e-6, 0.0]), Ok(None));
        assert_eq!(
            per(&[0.0, 1.0, 0.0, 1e-6, 1e-6, 1e-6, 2e-6]),
            Ok(Some(2e-6))
        );
        assert!(per(&[0.0, 1.0, 0.0, 1e-6, 1e-6, 1e-6, -2e-6]).is_err());
        assert!(per(&[0.0, 1.0, 0.0, 1e-3, 1e-3, 1e-3, 1e-9]).is_err());
        assert!(Waveform::exp(&[0.0, 1.0], 0.0).is_err());
    }

    #[test]
    fn exp_period_superposes() {
        let Waveform::Exp(one) = Waveform::exp(&[1.0, 3.0, 1e-6, 1e-6, 2e-6, 1e-6], 1e-9).unwrap()
        else {
            unreachable!()
        };
        let Waveform::Exp(rep) =
            Waveform::exp(&[1.0, 3.0, 1e-6, 1e-6, 2e-6, 1e-6, 4e-6], 1e-9).unwrap()
        else {
            unreachable!()
        };
        for t in [0.0, 1.5e-6, 3.9e-6, 4e-6, 5.5e-6, 9.1e-6, 2e-5] {
            let mut want = one.value(t);
            let mut k = 1.0;
            while k * 4e-6 <= t {
                want += one.value(t - k * 4e-6) - 1.0;
                k += 1.0;
            }
            assert_eq!(rep.value(t), want, "{t}");
        }
        assert_eq!(rep.value(3.9e-6), one.value(3.9e-6));
        let mut bps = Vec::new();
        Waveform::Exp(rep).breakpoints(0.0, 1e-5, &mut |b| bps.push(b));
        for b in [1e-6, 2e-6, 5e-6, 6e-6, 9e-6, 1e-5] {
            assert!(bps.iter().any(|&x| (x - b).abs() < 1e-18), "{b} {bps:?}");
        }
    }

    #[test]
    fn exp_second_edge_start() {
        let w =
            |td1: f64, td2: f64| Waveform::exp(&[0.0, 1.0, td1, 50e-6, td2, 100e-6], 1e-9).unwrap();
        // Td2 < Td1: the second edge acts from Td2 on (probe wave_exp_ord B)
        let b = w(400e-6, 100e-6);
        assert!(b.value(200e-6) < -0.6);
        // negative Td2: only from Td1 on, with Td2 in the exponent (wave_exp_ord A)
        let a = w(100e-6, -400e-6);
        assert_eq!(a.value(50e-6), 0.0);
        let x: f64 = 10e-6;
        let want = (1.0 - fs_libm::exp(-x / 50e-6)) - (1.0 - fs_libm::exp(-(x + 500e-6) / 100e-6));
        assert!((a.value(100e-6 + x) - want).abs() < 1e-15);
        let mut bk = Vec::new();
        a.breakpoints(0.0, 1e-3, &mut |t| bk.push(t));
        assert_eq!(bk, vec![100e-6]);
        let mut bk = Vec::new();
        b.breakpoints(0.0, 1e-3, &mut |t| bk.push(t));
        assert_eq!(bk, vec![400e-6, 100e-6]);
    }

    #[test]
    fn pulse_ncycles_and_breakpoints() {
        let w =
            Waveform::pulse(&[0.0, 1.0, 100e-6, 10e-6, 20e-6, 50e-6, 300e-6, 2.0], None).unwrap();
        assert_eq!(w.value(420e-6), 1.0);
        assert_eq!(w.value(720e-6), 0.0);
        let mut b = Vec::new();
        w.breakpoints(0.0, 1e-3, &mut |t| b.push(t));
        assert_eq!(b.len(), 8);
    }

    /// The lazy cursor posts exactly the times the eager call posts for the first time, in
    /// the same order, at the same calls (re-posts of known times are skipped), over random
    /// waveforms and non-decreasing time sequences with repeats and long jumps.
    #[test]
    fn lazy_breakpoints_equal_first_eager_posts() {
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        let mut r = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 11) as f64 / (1u64 << 53) as f64
        };
        for case in 0..400 {
            let w = match case % 5 {
                0 | 1 => {
                    let mut a = vec![0.0, 1.0, r() * 3e-6, r() * 2e-7, r() * 2e-7, r() * 4e-6];
                    if case % 5 == 0 {
                        a.push(4e-6 + r() * 1e-5);
                    }
                    let nc = if r() < 0.3 {
                        Some((r() * 6.0).floor())
                    } else {
                        None
                    };
                    Waveform::pulse(&a, nc).unwrap()
                }
                2 => {
                    let mut pts = vec![];
                    let mut tt = 0.0;
                    for _ in 0..(2 + (r() * 30.0) as usize) {
                        if r() > 0.2 {
                            tt += r() * 2e-6;
                        }
                        pts.push((tt, r()));
                    }
                    Waveform::pwl(&pts).unwrap()
                }
                3 => Waveform::sin(&[0.0, 1.0, 1e5, r() * 1e-5, 0.0, 0.0], Some(3.0)).unwrap(),
                _ => Waveform::exp(&[0.0, 1.0, r() * 1e-5, 1e-6, 2e-5, 1e-6], 1e-7).unwrap(),
            };
            // PULSE and periodic EXP ignore `near` (they post whole periods)
            let near = match &w {
                Waveform::Pwl(_) => [0.0, 1e-7, 3e-6][case / 8 % 3],
                _ => 0.0,
            };
            let mut cur = BreakCursor::default();
            let (mut seen_e, mut seen_l) = (Vec::<u64>::new(), Vec::<u64>::new());
            let mut tt = 0.0;
            for _ in 0..200 {
                let mut e = vec![];
                w.breakpoints(tt, near, &mut |b| e.push(b));
                let mut l = vec![];
                w.breakpoints_lazy(&mut cur, tt, near, &mut |b| l.push(b));
                let first = |v: Vec<f64>, seen: &mut Vec<u64>| -> Vec<u64> {
                    let mut o = vec![];
                    for b in v {
                        if !seen.contains(&b.to_bits()) {
                            seen.push(b.to_bits());
                            o.push(b.to_bits());
                        }
                    }
                    o
                };
                assert_eq!(
                    first(e, &mut seen_e),
                    first(l, &mut seen_l),
                    "case {case} t {tt}"
                );
                let u = r();
                tt += if u < 0.2 {
                    0.0
                } else if u < 0.9 {
                    r() * 3e-7
                } else {
                    r() * 3e-5
                };
            }
        }
    }
}
