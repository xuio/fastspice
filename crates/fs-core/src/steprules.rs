//! Source-driven step rules of the transient controller (.15). Shared code:
//! the rules read only the IR and the time, so every tier steps identically.
//!
//! **SIN step cap** (probes `tests/decks/step/sin_*`,
//! fixtures `tests/fixtures/ltspice/step/`): LTspice limits the step while a SIN source runs.
//! Measured: the limit depends only on the source's frequency and phase (amplitude 0, damping
//! and current vs voltage source give identical point sequences), it applies from `Td` to the
//! end of the last cycle (`Ncycles`) only, several sources combine by the smallest limit, a
//! B-source `sin(time)` has none, and it holds above `Tmax`/maxstep's default. The exact rule
//! is not identified (it has a history: the step at a given phase differs by up to 20 %
//! between approach and departure of a peak). Implemented here: a cap at the start of each
//! step, `T * min(SIN_CAP_MAX, SIN_CAP_MIN + SIN_CAP_SLOPE * (1 - |sin(phase(t))|))`, fitted
//! so that a SIN into a resistor takes LTspice's 24.2 points per period (2418 vs 2418 points
//! on `sin_r`, 2414 vs 2418 on `sin_r_tmax_big`) with LTspice's step range.
//!
//! **SFFM step cap** (probes `devprobe/rs1_sffm_*`): like SIN, LTspice
//! limits the step by the phase of an SFFM source alone (amplitude 0 and an I source step
//! identically); the steps shrink linearly towards each peak of `|sin(phase)|` and grow after
//! it (fs-spec `SFFM_CAP_*`, a fitted rule: 3861 vs LTspice's 3818 points on rs1_sffm_slow in
//! the offline model).
//!
//! **PWL step cap** (probes `step/pwl_*`): while `t` is before the last
//! time point `T_last` of a PWL V/I source, `h <= PWL_CAP_FRACTION * T_last` (LTspice 0.03).
//!
//! **PWL vertical edge**: two or more points of a PWL V/I source at one time are a
//! jump; the source has the value before it at that time (`fs_spec::wave`). The step that starts
//! at the edge carries the jump, so an integral over it is off by at most half the jump times the
//! step: it is at most `min(floor, EDGE_GAP_REL * distance to the next point)`, and long enough
//! to leave the edge. Only decks with such an edge have the rule.
//!
//! **PULSE corner rule** (probes `step/pulse_*`):
//! for every PULSE V/I source, with `c` its first corner after `t + tol` and `E` the distance
//! from `c` to the following corner of the same source: a step that would reach `c`
//! (`t + h >= c`) becomes `min(c - t, max(E, tol))`, i.e. LTspice restarts at the coming
//! edge's duration instead of landing with a long step; then, if that step `h < c - t` and
//! `t + 2h > c`, the remainder `c - t - h` is taken first when it is at least `tol` (LTspice
//! "remainder first"; SPICE halves instead). The minimum over sources.

use fs_ir::{InstKind, WaveKind};
use fs_spec::defaults::{
    PULSE_SPLIT, PWL_CAP_FRACTION, SFFM_CAP_APPROACH_MIN, SFFM_CAP_APPROACH_SLOPE,
    SFFM_CAP_DEPART_MIN, SFFM_CAP_DEPART_SLOPE, SFFM_CAP_MAX, SIN_CAP_MAX, SIN_CAP_MIN,
    SIN_CAP_SLOPE,
};
use fs_spec::fmin;
use fs_spec::wave::{Pulse, Sffm, Waveform};

use crate::plan::Plan;

/// One active-range SIN source: frequency, start (Td), end of the last cycle, phase (rad).
#[derive(Clone, Copy, Debug)]
struct SinCap {
    freq: f64,
    period: f64,
    td: f64,
    end: f64,
    phi: f64,
}

/// The step from a vertical PWL edge relative to the distance to the source's next point
/// (module docs): half a jump over it is 5e-4 of the area up to that point.
const EDGE_GAP_REL: f64 = 1e-3;

/// One PWL source: the cap holds while `t < until`.
#[derive(Clone, Copy, Debug)]
struct PwlCap {
    until: f64,
    cap: f64,
}

/// The source step rules of one plan (built once per analysis, before the time loop).
#[derive(Clone, Debug, Default)]
pub(crate) struct StepRules {
    sins: Vec<SinCap>,
    /// SFFM sources with a non-zero finite carrier (fs-spec `SFFM_CAP_*`).
    sffms: Vec<Sffm>,
    pwls: Vec<PwlCap>,
    pulses: Vec<Pulse>,
    /// Vertical PWL edges, by time: (time, largest step from it).
    edges: Vec<(f64, f64)>,
    /// `@` FRA stimuli: inside a segment the step is at most `T_hi / 100`.
    fras: Vec<fs_spec::fra::Schedule>,
}

/// The SFFM step cap at `t` (fs-spec `SFFM_CAP_*`): finite and > 0 for a finite non-zero
/// carrier (every term is at least its `*_MIN` > 0 over `|Fcar|`).
fn sffm_cap(s: &Sffm, t: f64) -> f64 {
    let cyc = s.phase(t) / (2.0 * std::f64::consts::PI);
    // cycles since the last peak of |sin| (at 1/4 + k/2) for an increasing phase
    let f = (cyc - 0.25).rem_euclid(0.5);
    let (mut ahead, mut behind) = (0.5 - f, f);
    // d phase / dt has the sign of Fcar + MDI Fsig cos(2 pi Fsig t)
    let rate = s.fc + s.mdi * s.fs * fs_libm::cos(2.0 * std::f64::consts::PI * s.fs * t);
    if rate < 0.0 {
        std::mem::swap(&mut ahead, &mut behind);
    }
    let r = fmin(
        SFFM_CAP_MAX.value,
        fmin(
            SFFM_CAP_APPROACH_SLOPE.value * ahead + SFFM_CAP_APPROACH_MIN.value,
            SFFM_CAP_DEPART_SLOPE.value * behind + SFFM_CAP_DEPART_MIN.value,
        ),
    );
    r / s.fc.abs()
}

impl StepRules {
    /// `floor`: the controller's step floor.
    pub(crate) fn new(p: &Plan, floor: f64) -> Self {
        let mut r = StepRules::default();
        for inst in &p.circuit.instances {
            if !matches!(inst.kind, InstKind::Vsource | InstKind::Isource) {
                continue;
            }
            let Some(w) = inst.source.as_ref().and_then(|s| s.wave.as_ref()) else {
                continue;
            };
            match w.kind {
                WaveKind::Sin => {
                    let Ok(Waveform::Sin(s)) = Waveform::sin(&w.args, w.ncycles) else {
                        continue;
                    };
                    // a constant (freq <= 0) SIN has no cap (probe sin_r_freq0); non-finite
                    // parameters get none either (a NaN phase must never reach h)
                    if !(s.freq > 0.0
                        && s.freq.is_finite()
                        && s.td.is_finite()
                        && s.phi.is_finite())
                    {
                        continue;
                    }
                    r.sins.push(SinCap {
                        freq: s.freq,
                        period: 1.0 / s.freq,
                        td: s.td,
                        end: s.end().unwrap_or(f64::INFINITY),
                        phi: s.phi * (std::f64::consts::PI / 180.0),
                    });
                }
                WaveKind::Pwl => {
                    if let Ok(Waveform::Pwl(q)) = Waveform::pwl(&w.pwl) {
                        r.edges.extend(
                            q.vertical_edges()
                                .into_iter()
                                .map(|(t, gap)| (t, fmin(floor, EDGE_GAP_REL * gap))),
                        );
                    }
                    // a repeating PWL has no cap (probe pwl_repeat; repeat is declined today)
                    if w.pwl_repeat.is_some() {
                        continue;
                    }
                    let Some(&(last, _)) = w.pwl.last() else {
                        continue;
                    };
                    // a PWL ending at t <= 0 (or non-finite) never caps: the cap must stay > 0
                    if last > 0.0 && last.is_finite() {
                        r.pwls.push(PwlCap {
                            until: last,
                            cap: PWL_CAP_FRACTION.value * last,
                        });
                    }
                }
                WaveKind::Pulse => {
                    let Ok(Waveform::Pulse(pu)) = Waveform::pulse(&w.args, w.ncycles) else {
                        continue;
                    };
                    // corners must be finite and ordered; a non-positive period never occurs
                    // (Waveform::pulse lifts it to Tr + Ton + Tf > 0), but a non-finite
                    // coefficient would make the corner search meaningless: no rule then
                    let fin = pu.td.is_finite()
                        && pu.tr.is_finite()
                        && pu.tf.is_finite()
                        && pu.ton.is_finite()
                        && pu.per.is_none_or(|x| x.is_finite() && x > 0.0);
                    if fin {
                        r.pulses.push(pu);
                    }
                }
                // each tone caps the step like a SINE of its own
                WaveKind::Tones => {
                    let Ok(Waveform::Tones(s)) = Waveform::tones(&w.args) else {
                        continue;
                    };
                    r.sins.extend(s.tones.iter().map(|t| SinCap {
                        freq: t.freq,
                        period: 1.0 / t.freq,
                        td: 0.0,
                        end: f64::INFINITY,
                        phi: t.phi * (std::f64::consts::PI / 180.0),
                    }));
                }
                WaveKind::Fra => {
                    if let Ok(s) = fs_spec::fra::Schedule::decode(&w.args) {
                        r.fras.push(s);
                    }
                }
                WaveKind::Sffm => {
                    let Ok(Waveform::Sffm(s)) = Waveform::sffm(&w.args) else {
                        continue;
                    };
                    // Fcar = 0 has no cap (probe rs1_sffm_fc0); non-finite values get none
                    // either (a NaN phase must never reach h)
                    if s.fc != 0.0 && s.fc.is_finite() && s.mdi.is_finite() && s.fs.is_finite() {
                        r.sffms.push(s);
                    }
                }
                _ => {}
            }
        }
        r.edges.sort_by(|a, b| a.0.total_cmp(&b.0));
        r
    }

    /// The largest step from `t` if `t` is at a vertical PWL edge, within the breakpoint
    /// tolerance `tol` short of it or the rounding of a landing past it (module docs); else
    /// +inf. At least `2 tol`: the step ends past the edge.
    pub(crate) fn edge_cap(&self, t: f64, tol: f64) -> f64 {
        if self.edges.is_empty() {
            return f64::INFINITY;
        }
        let i = self.edges.partition_point(|e| e.0 < t - tol);
        let mut h = f64::INFINITY;
        for &(te, cap) in self.edges[i..].iter().take_while(|e| e.0 <= t + tol) {
            if t - te <= fs_spec::wave::PWL_EDGE_ULPS * f64::EPSILON * te {
                h = fmin(h, fs_spec::fmax(cap, 2.0 * tol));
            }
        }
        h
    }

    /// The largest step allowed from `t` by the source caps (+inf when none applies).
    pub(crate) fn cap(&self, t: f64) -> f64 {
        let mut h = f64::INFINITY;
        for s in &self.sins {
            if t >= s.td && t < s.end {
                let ph = 2.0 * std::f64::consts::PI * s.freq * (t - s.td) + s.phi;
                let a = fs_libm::sin(ph).abs();
                let r = SIN_CAP_MIN.value + SIN_CAP_SLOPE.value * (1.0 - a);
                h = fmin(h, s.period * fmin(SIN_CAP_MAX.value, r));
            }
        }
        for s in &self.sffms {
            h = fmin(h, sffm_cap(s, t));
        }
        for w in &self.pwls {
            if t < w.until {
                h = fmin(h, w.cap);
            }
        }
        for f in &self.fras {
            if let Some(i) = f.segment_at(t) {
                h = fmin(h, f.cap(i));
            }
        }
        h
    }

    /// Whether a FRA stimulus limits the step to a part of the clock period.
    pub(crate) fn clocked(&self) -> bool {
        self.fras.iter().any(|f| f.tsw > 0.0)
    }

    /// Without that limit: a repeated run.
    pub(crate) fn forget_clock(&mut self) {
        self.fras.iter_mut().for_each(|f| f.tsw = 0.0);
    }

    /// Whether any PULSE source exists (the corner rule is a no-op otherwise).
    pub(crate) fn has_pulses(&self) -> bool {
        !self.pulses.is_empty()
    }

    /// The PULSE corner rule (module docs) applied to the proposed step
    /// `h > 0` from `t`; `tol > 0` = `max(PULSE_CORNER_TOL, minbreak)`. The result is in
    /// `[min(h, tol), h]`: never larger than `h`, and never below `tol` unless `h` already is.
    /// `split = false` skips the remainder (ii) (after a rejected remainder attempt, step 17).
    /// Returns the step and, when the binding source took the remainder first, the step it was
    /// taken from (a rejected remainder retries that step).
    pub(crate) fn pulse_limit(&self, t: f64, h: f64, tol: f64, split: bool) -> (f64, Option<f64>) {
        let mut out = h;
        let mut from = None;
        for pu in &self.pulses {
            let Some((c, e)) = pu.corner_after(t + tol, tol) else {
                continue;
            };
            let d = c - t;
            let mut hs = h;
            if t + hs >= c {
                // reaching the corner: restart at the coming edge's duration (not below tol)
                let e = if e > tol { e } else { tol };
                hs = if e < d { e } else { d };
            }
            let mut took = None;
            if split && hs < d && t + PULSE_SPLIT.value * hs > c {
                // the next step would pass it (by more than ~0.1 hs): the remainder first,
                // when not negligible (also after a restart at E: probe pulse_r_fast, 1.125 Tr
                // before the corner LTspice takes 0.125 Tr)
                let r = d - hs;
                if r >= tol {
                    took = Some(hs);
                    hs = r;
                }
            }
            if hs < out {
                out = hs;
                from = took;
            }
        }
        (out, from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl StepRules {
        fn pl(&self, t: f64, h: f64, tol: f64) -> f64 {
            self.pulse_limit(t, h, tol, true).0
        }
    }

    fn rules(freq: f64, td: f64, end: f64, phi: f64) -> StepRules {
        StepRules {
            sins: vec![SinCap {
                freq,
                period: 1.0 / freq,
                td,
                end,
                phi,
            }],
            ..StepRules::default()
        }
    }

    #[test]
    fn sin_cap_range() {
        let r = rules(1e3, 0.0, f64::INFINITY, 0.0);
        // zero crossing: 0.1 T; peak: SIN_CAP_MIN T
        assert_eq!(r.cap(0.0), 1e-4);
        let peak = r.cap(0.25e-3);
        assert!((peak - 0.0154e-3).abs() < 1e-12, "{peak}");
        // before Td and after the last cycle: no cap
        let r = rules(1e3, 1e-3, 2e-3, 0.0);
        assert_eq!(r.cap(0.5e-3), f64::INFINITY);
        assert_eq!(r.cap(2e-3), f64::INFINITY);
        assert!(r.cap(1.25e-3) < 1e-4);
        assert_eq!(StepRules::default().cap(1.0), f64::INFINITY);
    }

    #[test]
    fn pwl_cap_until_last_point() {
        let r = StepRules {
            pwls: vec![
                PwlCap {
                    until: 20e-6,
                    cap: 0.03 * 20e-6,
                },
                PwlCap {
                    until: 2e-6,
                    cap: 0.03 * 2e-6,
                },
            ],
            ..StepRules::default()
        };
        assert_eq!(r.cap(0.0), 0.03 * 2e-6);
        assert_eq!(r.cap(2e-6), 0.03 * 20e-6);
        assert_eq!(r.cap(20e-6), f64::INFINITY);
    }

    #[test]
    fn edge_cap_only_at_the_edge() {
        let r = StepRules {
            edges: vec![(1e-3, 1e-10), (2e-3, 1e-20)],
            ..StepRules::default()
        };
        let tol = 1e-15;
        assert_eq!(r.edge_cap(1e-3, tol), 1e-10);
        assert_eq!(r.edge_cap(1e-3 - 0.5e-15, tol), 1e-10);
        assert_eq!(r.edge_cap(1e-3 - 2e-15, tol), f64::INFINITY);
        assert_eq!(r.edge_cap(1e-3 + 1e-10, tol), f64::INFINITY);
        assert_eq!(
            r.edge_cap(2e-3, tol),
            2.0 * tol,
            "never too short to leave the edge"
        );
        assert_eq!(StepRules::default().edge_cap(1e-3, tol), f64::INFINITY);
    }

    fn pulse(td: f64, tr: f64, tf: f64, ton: f64, per: Option<f64>) -> StepRules {
        StepRules {
            pulses: vec![Pulse {
                v1: 0.0,
                v2: 1.0,
                td,
                tr,
                tf,
                ton,
                per,
                ncycles: None,
            }],
            ..StepRules::default()
        }
    }

    /// The LTspice sequences of probe step/pulse_r_fast (PULSE(0 1 0 1n 1n 5u 10u)) before the
    /// 10 us corner, in units of Tr = 1 ns: restart at Tr on crossing, remainder first.
    #[test]
    fn pulse_corner_rule() {
        let r = pulse(0.0, 1e-9, 1e-9, 5e-6, Some(10e-6));
        let tol = 1e-12;
        let c = 10e-6;
        let ns = 1e-9;
        let close = |a: f64, b: f64| (a - b).abs() <= 1e-6 * b;
        // crossing from 97.66 Tr away with a maxstep step: Tr
        assert!(close(r.pl(c - 97.65625 * ns, 97.65625 * ns, tol), ns));
        // two steps of 16 Tr would pass the corner 19.66 Tr away: the remainder 3.66 Tr first
        assert!(close(r.pl(c - 19.65625 * ns, 16.0 * ns, tol), 3.65625 * ns));
        // two steps of 1.25 Tr do not reach a corner 3.375 Tr away: unchanged
        assert!(close(r.pl(c - 3.375 * ns, 1.25 * ns, tol), 1.25 * ns));
        // crossing with less than Tr left: land
        assert!(close(r.pl(c - 0.5 * ns, 0.6 * ns, tol), 0.5 * ns));
        // crossing 1.125 Tr before: restart at Tr, then its remainder 0.125 Tr first
        assert!(close(r.pl(c - 1.125 * ns, 2.0 * ns, tol), 0.125 * ns));
        // a negligible remainder (below tol) is not taken first
        assert_eq!(r.pl(c - 2.0 * ns - 5e-13, 2.0 * ns, tol), 2.0 * ns);
        // PULSE_SPLIT = 1.9: LTspice's maxstep-limited approaches
        // in the step fixtures split at (c - t)/h <= 1.898 and take the full step at >= 1.903
        // (pulse_rem_1m_3em10 1.852, pulse_r 1.889, pulse_rlc 1.923, pulse_r_fast 1.956)
        assert!(close(
            r.pl(c - 1.85 * 16.0 * ns, 16.0 * ns, tol),
            0.85 * 16.0 * ns
        ));
        assert!(close(
            r.pl(c - 1.898 * 16.0 * ns, 16.0 * ns, tol),
            0.898 * 16.0 * ns
        ));
        assert_eq!(r.pl(c - 1.903 * 16.0 * ns, 16.0 * ns, tol), 16.0 * ns);
        assert_eq!(r.pl(c - 1.95 * 16.0 * ns, 16.0 * ns, tol), 16.0 * ns);
        // the pre-split step is reported (4.2 step 17 retries it on a rejected remainder)
        let (h, from) = r.pulse_limit(c - 1.85 * 16.0 * ns, 16.0 * ns, tol, true);
        assert!(close(h, 0.85 * 16.0 * ns) && from == Some(16.0 * ns));
        // without splitting (after such a retry): the step itself
        assert_eq!(
            r.pulse_limit(c - 1.85 * 16.0 * ns, 16.0 * ns, tol, false),
            (16.0 * ns, None)
        );
        // after the rise start, the next corner is the rise end (E = Ton): land on it
        assert!(close(r.pl(c + 0.6 * ns, 1.0 * ns, tol), 0.4 * ns));
        // a corner within tol counts as passed: the next one (rise end) governs
        assert_eq!(r.pl(c - 1e-13, 1e-13, tol), 1e-13);
        // far from corners: unchanged
        assert_eq!(r.pl(2e-6, 1e-7, tol), 1e-7);
    }

    #[test]
    fn pulse_corner_rule_bounds() {
        // an edge shorter than tol merges with its corner: the crossing lands on it
        let tol = 1e-12;
        let r = pulse(1e-6, 1e-18, 1e-18, 1e-6, None);
        assert_eq!(r.pl(0.5e-6, 1e-6, tol), (1e-6 + 0.0) - 0.5e-6);
        // a short edge above tol: the restart is the edge
        let r = pulse(1e-6, 5e-12, 5e-12, 1e-6, None);
        let h = r.pl(0.5e-6, 1e-6, tol);
        assert!((h - 5e-12).abs() < 1e-18, "{h}");
        // single pulse: no corner after the last one
        assert_eq!(r.pl(3e-6, 1e-6, tol), 1e-6);
        assert!(!StepRules::default().has_pulses());
    }
}
