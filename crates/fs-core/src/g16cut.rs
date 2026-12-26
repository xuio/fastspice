//! G16 step cut (`.options fs_g16cut=N`, opt-in): a candidate step
//! across which a discrete-state decision changed and whose Newton needed at least `N` loads is
//! retried at `h/4`, order 1.
//!
//! One Newton load settles about one level of a chain of discrete elements (gates, comparators,
//! latches), so many loads across a flip mean that a chain of events ran through inside one
//! step. A pulse shorter than the step (the edge detector of a flip-flop) then never appears at
//! a solution point and the latch behind it misses its clock. The charge LTE cannot see it: a
//! capacitor that jumps between two levels gives the same `estimate / h` at every step length.
//!
//! Bounds. The first cut opens a window of the length of the step it cuts; inside it no step at
//! or below `h0 / 4^G16CUT_LEVELS` is cut, so one point is cut at most `G16CUT_LEVELS + 1` times
//! (a step regrown inside the window can start above `h0`) and homing in on one instant ends. A
//! step that still fires at that floor is accepted as without the option (a bound hit) and holds
//! the rule for the next 1, 2, 4, .. `G16CUT_HOLD_MAX` accepted points (a circuit whose flips
//! never resolve costs a bounded share). The hold starts again at 1 once no candidate fired for
//! `G16CUT_QUIET` times the longest step that opened a window since the last reset: separate
//! events (clock edges) do not add up, and a circuit that fires now and then at every step
//! length does not reset it by opening ever shorter windows (the run would stall).

use fs_spec::guards::{G16CUT_HOLD_MAX, G16CUT_LEVELS, G16CUT_QUIET};

pub(crate) struct G16Cut {
    /// Loads from which a flip is cut (0: the option is off).
    pub min_loads: u64,
    /// Open window: end time and step floor.
    win: Option<(f64, f64)>,
    /// Points the last bound hit holds the rule for, and the accepted-point count from which
    /// it is in force again.
    back: u64,
    hold: u64,
    /// The start of the last candidate that fired (held or not), and the longest step that
    /// opened a window since the last reset of `back`.
    fired: f64,
    h0: f64,
}

#[derive(Debug, PartialEq)]
pub(crate) enum G16Act {
    /// Accept (no firing, or held).
    Pass,
    /// Retry with this step.
    Cut(f64),
    /// Fires at the floor: accept, and call [`G16Cut::bound_hit`] once the point is accepted.
    Bound,
}

impl G16Cut {
    pub fn new(min_loads: u64) -> Self {
        G16Cut {
            min_loads,
            win: None,
            back: 0,
            hold: 0,
            fired: f64::NEG_INFINITY,
            h0: 0.0,
        }
    }

    /// Whether a candidate needs [`G16Cut::act`] at all (one compare when the option is off).
    #[inline]
    pub fn asks(&self, loads: u64) -> bool {
        self.min_loads != 0 && (loads >= self.min_loads || self.win.is_some())
    }

    /// The verdict on an otherwise accepted candidate from `t0` with step `h`; `changed`: a
    /// discrete-state decision differs from the last accepted point; `points`: accepted points
    /// so far; `hmin`: the minimum step at `t0`.
    pub fn act(
        &mut self,
        t0: f64,
        h: f64,
        loads: u64,
        changed: bool,
        points: u64,
        hmin: f64,
    ) -> G16Act {
        if self.win.is_some_and(|(end, _)| t0 >= end) {
            self.win = None;
        }
        if !changed || loads < self.min_loads {
            return G16Act::Pass;
        }
        if t0 - self.fired > G16CUT_QUIET * self.h0 {
            (self.back, self.h0) = (0, 0.0);
        }
        self.fired = t0;
        if points < self.hold {
            return G16Act::Pass;
        }
        let k = (0..G16CUT_LEVELS).fold(1.0f64, |k, _| k * 4.0);
        if self.win.is_none() {
            self.h0 = fs_spec::fmax(self.h0, h);
        }
        let (_, floor) = *self.win.get_or_insert((t0 + h, h / k));
        if h <= floor * (1.0 + 1e-9) || h / 4.0 < hmin {
            return G16Act::Bound;
        }
        G16Act::Cut(fs_spec::fmax(h / 4.0, floor))
    }

    /// A candidate with the verdict [`G16Act::Bound`] was accepted as point number `points + 1`:
    /// close the window and hold the rule for the next points. Not at the verdict: a later rule
    /// (switch-crossing location, large-step check) may still reject the candidate.
    pub fn bound_hit(&mut self, points: u64) {
        self.win = None;
        self.back = (2 * self.back).clamp(1, G16CUT_HOLD_MAX);
        self.hold = points + 1 + self.back;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_to_the_floor_then_accepts_and_backs_off() {
        let mut c = G16Cut::new(8);
        let (mut h, mut n) = (64.0, 0);
        while let G16Act::Cut(w) = c.act(0.0, h, 11, true, 0, 1e-9) {
            assert_eq!(w, h / 4.0);
            (h, n) = (w, n + 1);
        }
        assert_eq!((n, h), (G16CUT_LEVELS, 1.0));
        // a verdict alone changes nothing (the candidate may still be rejected)
        assert_eq!(c.act(0.0, h, 11, true, 0, 1e-9), G16Act::Bound);
        c.bound_hit(0);
        // a circuit that always fires: 1, 2, 4, .. held points up to the cap
        let mut p = 1u64;
        for want in [1, 2, 4, 8, 16, 32, 64, 64, 64] {
            let mut held = 0;
            while c.act(p as f64, 1.0, 11, true, p, 1.0) == G16Act::Pass {
                (p, held) = (p + 1, held + 1);
            }
            assert_eq!(held, want);
            c.bound_hit(p);
            p += 1;
        }
        // after a quiet stretch the hold starts again at one point
        let t = p as f64 + 1.0 + G16CUT_QUIET * 64.0;
        p += 100;
        assert_eq!(c.act(t, 1.0, 11, true, p, 1.0), G16Act::Bound);
        c.bound_hit(p);
        assert_eq!(c.act(t + 1.0, 1.0, 11, true, p + 1, 1.0), G16Act::Pass);
        assert_eq!(c.act(t + 2.0, 1.0, 11, true, p + 2, 1.0), G16Act::Bound);
    }

    #[test]
    fn needs_a_flip_and_the_loads() {
        let mut c = G16Cut::new(8);
        assert!(!G16Cut::new(0).asks(1000));
        assert!(!c.asks(7) && c.asks(8));
        assert_eq!(c.act(0.0, 1.0, 100, false, 0, 1e-9), G16Act::Pass);
        assert_eq!(c.act(0.0, 1.0, 7, true, 0, 1e-9), G16Act::Pass);
        assert_eq!(c.act(0.0, 1.0, 8, true, 0, 1e-9), G16Act::Cut(0.25));
        // the floor stays that of the window until its end
        assert_eq!(c.act(0.25, 1.0 / 64.0, 8, true, 1, 1e-9), G16Act::Bound);
        // never below the minimum step
        assert_eq!(c.act(9.0, 1.0, 8, true, 9, 0.5), G16Act::Bound);
    }

    /// Accepted points and attempts of a run of `t_end` steps of length 1 (doubling regrowth)
    /// in which every candidate flips and `fires()` says whether it needs many loads.
    fn drive(t_end: f64, mut fires: impl FnMut() -> bool) -> (u64, u64) {
        let mut c = G16Cut::new(8);
        let (mut t, mut h, mut points, mut attempts) = (0.0, 1.0, 0, 0);
        while t < t_end && attempts < 1_000_000 {
            attempts += 1;
            let loads = if fires() { 11 } else { 3 };
            match c.act(t, h, loads, true, points, 1e-11) {
                G16Act::Cut(w) => {
                    h = w;
                    continue;
                }
                G16Act::Bound => c.bound_hit(points),
                G16Act::Pass => {}
            }
            t += h;
            points += 1;
            h = fs_spec::fmin(1.0, 2.0 * h);
        }
        assert!(t >= t_end, "stalled at {t} of {t_end}");
        (points, attempts)
    }

    #[test]
    fn a_circuit_that_always_fires_costs_a_bounded_share() {
        let (points, attempts) = drive(20_000.0, || true);
        assert!(points < 22_000 && attempts < 23_000, "{points} {attempts}");
    }

    /// Firing at random at every step length: resetting the hold at each resolved flip stalled
    /// this run (windows inside windows down to the minimum step). Now at most 5 attempts per
    /// full step.
    #[test]
    fn a_circuit_that_fires_now_and_then_does_not_stall() {
        for pct in [10, 30, 40, 50, 60, 70, 90, 99] {
            let mut s = 1u64;
            let (_, attempts) = drive(20_000.0, || {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (s >> 33) % 100 < pct
            });
            assert!(attempts < 5 * 20_000, "{pct} %: {attempts}");
        }
    }
}
