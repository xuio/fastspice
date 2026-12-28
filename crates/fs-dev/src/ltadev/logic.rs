//! Pure A-device logic: input words, the output function
//! `f` per type, the OP state, and the inertial output machine. No analog, no allocation; every
//! function is a pure function of its arguments so T0/T1 share it bit for bit.
//!
//! Input words: bit `k` is the logic value of pin `n(k+1)` (single-ended types) or, for SCHMITT,
//! bit 0 = `u > Vt+Vh` and bit 1 = `u < Vt-Vh`. Pins that are not part of the device (tied to
//! com) are always 0.

/// Device type (spec 1, 4). INV and the analog special functions are refused at plan time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Buf,
    And,
    Or,
    Xor,
    Schmitt,
    DFlop,
    SrFlop,
    Counter,
    /// Experimental: only the measured UP output (spec 4.8).
    PhaseDet,
    /// The masked type of the plain model copies: a PWM latch (spec 15).
    PwmLatch,
    /// The relaxation oscillator of the plain model copies (spec 16): the ramp state on n1 with
    /// its run (n4) and go (n5) latches; the n1 and n2 currents are stamped by the group.
    ExtOsc,
    /// The one-shot timer of the plain model copies (spec 17): go (n1) and run (n4) latches, an
    /// on-phase of `maxon` and an off-phase of at least `minoff`; the phase start is `tset`.
    Timer,
}

/// Bit positions of named pins in the input word.
pub mod pin {
    pub const D: u8 = 1 << 0;
    pub const CLK: u8 = 1 << 2;
    pub const PRE: u8 = 1 << 3;
    pub const CLR: u8 = 1 << 4;
    pub const S: u8 = 1 << 0;
    pub const R: u8 = 1 << 1;
    pub const COUNT_CLK: u8 = 1 << 0;
    /// COUNTER n2: asynchronous level reset at the input threshold Ref (spec 4.5)
    pub const COUNT_RST: u8 = 1 << 1;
    pub const PD_A: u8 = 1 << 0;
    pub const PD_B: u8 = 1 << 1;
    /// PHASEDET enable (n3).
    pub const PD_EN: u8 = 1 << 2;
    /// SCHMITT: u above the upper trip point / below the lower trip point.
    pub const SCH_HI: u8 = 1 << 0;
    pub const SCH_LO: u8 = 1 << 1;
    /// PWMLATCH (spec 15): the set input n1 at or above its threshold.
    pub const PWM_SET: u8 = 1 << 0;
    /// PWMLATCH: the reset comparator `V(n2) - V(n3) + V(n4) - V(n5) >= Vt`.
    pub const PWM_CMP: u8 = 1 << 1;
    /// EXTOSC (spec 16): the ramp `V(n1)` at or above `Vtcap+Vhcap` / at or below
    /// `Vtcap-Vhcap`; the run input n4 on (at or beyond its upper trip point, the lower one with
    /// `invburst`) / off; the go input n5 at or above `Vtgo+Vhgo` / at or below `Vtgo-Vhgo`.
    pub const OSC_HI: u8 = 1 << 0;
    pub const OSC_LO: u8 = 1 << 1;
    pub const OSC_RUN_ON: u8 = 1 << 2;
    pub const OSC_RUN_OFF: u8 = 1 << 3;
    pub const OSC_GO_ON: u8 = 1 << 4;
    pub const OSC_GO_OFF: u8 = 1 << 5;
    /// TIMER (spec 17): go n1 at or above `Vtgo+Vhgo` / at or below `Vtgo-Vhgo`; run n4 at or
    /// above `Vt+Vh` / at or below `Vt-Vh`.
    pub const TMR_GO_ON: u8 = 1 << 0;
    pub const TMR_GO_OFF: u8 = 1 << 1;
    pub const TMR_RUN_ON: u8 = 1 << 2;
    pub const TMR_RUN_OFF: u8 = 1 << 3;
    /// TIMER n3 at or above [`TMR_TRIP_V`]: the on-phase ends (spec 17.2).
    pub const TMR_TRIP: u8 = 1 << 4;
    /// TIMER n3 trip level against com (spec 17.2): the sign of V(n3). Chip U (n3 = a 1e6-gain
    /// current comparator, slope ~0.024 V/ns at a 1.9 us on-phase; probe p3/up*):
    /// LT ends the on-phase 23.6 ns before a 0.5 V level would, i.e. at 0 V within ~3 ns
    /// (~0.07 V). Chip R (n3 = a 1 kOhm current-sense node that crawls through 0 at ~1e-5 V per
    /// mA of switch current; probe q4): LT's switch-off current matches the
    /// 0 V crossing within 5 mA, a 1 mV level tripped 90 mA (6 %) late. Placed 1 uV above 0 so a
    /// driver resting at exactly 0 V (a SCHMITT low output) does not trip on rounding [I].
    pub const TMR_TRIP_V: f64 = 1e-6;
}

/// TIMER type-state bits (spec 17): Q, the go and run latches, and the minoff wait.
pub mod tmr {
    pub const Q: u32 = 1;
    pub const GO: u32 = 2;
    pub const RUN: u32 = 4;
    pub const WAIT: u32 = 8;
}

/// EXTOSC type-state bits (spec 16): discharging, the run latch, the go latch, and the clock
/// hold after a discharging OP (until the next upper turn, spec 16.4).
pub mod osc {
    pub const DIS: u32 = 1;
    pub const RUN: u32 = 2;
    pub const GO: u32 = 4;
    pub const ARM: u32 = 8;

    /// Running: both latches on.
    #[inline]
    pub fn enabled(s: u32) -> bool {
        s & (RUN | GO) == RUN | GO
    }
}

/// PWMLATCH `Logic::width` with `fullduty` (spec 15.2 item 4): a falling set input never resets
/// the latch (100 % duty), with or without `nobreak`, also when the set input is a clock.
pub const PWM_FULLDUTY: u32 = 2;

/// PWMLATCH `Logic::off` bit for `forceon` (spec 15.2 item 1): a rising set input sets the latch
/// also while the comparator trips; the blanking `minon` then runs as after any set.
pub const PWM_FORCEON: u32 = 1;

/// Per-instance logic constants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Logic {
    pub kind: Kind,
    /// Connected single-ended inputs (gates: the AND/OR/XOR operand set).
    pub mask: u8,
    /// COUNTER `cycles` (>= 1). PWMLATCH: `cycles` (breaks skipped in a row under `nobreak`, spec
    /// 15; 0 = no limit). 0 for other types.
    pub cycles: u32,
    /// COUNTER: clocks per period both phases are high (`floor(N/2)`, or `round(duty·N)`
    /// clamped to [0, N]). PWMLATCH: 1 with `cycles=N` (implies `nobreak`; `nobreak` alone has
    /// no effect),
    /// [`PWM_FULLDUTY`] with `fullduty` (spec 15). 0 for other types.
    pub width: u32,
    /// COUNTER: count at which Phi2 starts (`floor(N/2)`, or `round(offset) mod N`). PWMLATCH:
    /// [`PWM_FORCEON`] with `forceon`, else 0.
    pub off: u32,
    /// DFLOP toggle (spec 4.3): D is the node of the device's own n6, Td = 0, step stage. A
    /// rising CLK samples D as the pre-edge `¬s`, not the node voltage (D is then not read).
    /// COUNTER: `div1clk` (spec 4.5): n7 is the CLK level while N = 1.
    pub toggle: bool,
}

impl Logic {
    /// A COUNTER with the default phases (`width = off = floor(N/2)`).
    pub fn counter(mask: u8, cycles: u32) -> Logic {
        Logic {
            kind: Kind::Counter,
            mask,
            cycles,
            width: cycles / 2,
            off: cycles / 2,
            toggle: false,
        }
    }
}

#[inline]
fn rose(prev: u8, bits: u8, m: u8) -> bool {
    bits & m != 0 && prev & m == 0
}

impl Logic {
    /// Spec 4: from the committed type state `s` and the last accepted input word `prev`, and
    /// the current input word `bits`: the new type state and the output function `f`.
    #[inline]
    pub fn next(&self, s: u32, prev: u8, bits: u8) -> (u32, bool) {
        let b = bits & self.mask;
        match self.kind {
            Kind::Buf | Kind::Or => (0, b != 0),
            Kind::And => (0, b == self.mask),
            Kind::Xor => (0, b.count_ones() == 1),
            Kind::Schmitt => {
                let s = if bits & pin::SCH_HI != 0 {
                    1
                } else if bits & pin::SCH_LO != 0 {
                    0
                } else {
                    s
                };
                (s, s != 0)
            }
            Kind::DFlop => {
                let (pre, clr) = (b & pin::PRE != 0, b & pin::CLR != 0);
                let s = match (pre, clr) {
                    (true, true) => s, // both: hold, clock ignored (spec 4.5)
                    (true, false) => 1,
                    (false, true) => 0,
                    (false, false) if rose(prev, b, pin::CLK) => {
                        u32::from(if self.toggle { s == 0 } else { b & pin::D != 0 })
                    }
                    _ => s,
                };
                (s, s != 0)
            }
            Kind::SrFlop => {
                // reset dominant (spec 4.6)
                let s = if b & pin::R != 0 {
                    0
                } else if b & pin::S != 0 {
                    1
                } else {
                    s
                };
                (s, s != 0)
            }
            Kind::Counter => {
                // n2 high: the count is 0 at once and rising CLK edges are ignored; after the
                // release the next rising CLK counts 1 (spec 4.5; probes k01-k07, q01)
                let n = if b & pin::COUNT_RST != 0 {
                    0
                } else if rose(prev, b, pin::COUNT_CLK) {
                    // the N current at this clock (spec 4.5, after a run-time N step the
                    // count may lie at or above N until its next clock wraps it)
                    if s + 1 >= self.cycles { 0 } else { s + 1 }
                } else {
                    s
                };
                // `n mod N` under the current N (spec 4.5; n < N unless N stepped down)
                if self.toggle && self.cycles == 1 {
                    return (n, b & pin::COUNT_CLK != 0);
                }
                (n, n % self.cycles.max(1) < self.width)
            }
            Kind::PhaseDet => {
                // type-4 PFD: bit 0 = UP, bit 1 = DN; both set -> reset (spec 4.8, UP only)
                let mut st = s;
                if rose(prev, b, pin::PD_A) {
                    st |= 1;
                }
                if rose(prev, b, pin::PD_B) {
                    st |= 2;
                }
                if st == 3 {
                    st = 0;
                }
                (st, st & 1 != 0)
            }
            Kind::PwmLatch => {
                // without time (the minon blanking is applied by the caller of `pwmlatch_next`): only
                // used to ask whether a crossing would switch the output (tripdt, spec 5.4/15)
                let s = pwmlatch_next(self, s, 0.0, prev, bits, f64::INFINITY, 0.0, 0.0).0;
                (s, s & 1 != 0)
            }
            Kind::ExtOsc => {
                let s = extosc_next(s, bits);
                (s, extosc_clk(s))
            }
            Kind::Timer => {
                // without time (the phase ends are applied by the caller of `timer_next`): only
                // used to ask whether a crossing changes the state (tripdt, spec 5.4/17)
                let s = timer_next(s, 0.0, bits, 0.0, f64::INFINITY, f64::INFINITY, 0.0).0;
                (s, s & tmr::Q != 0)
            }
        }
    }

    /// The n6 output function: the complement of `q`, except COUNTER, whose n6 is the second
    /// phase Phi2 = `(n - off) mod N < width` (default `off = width = m = floor(N/2)`, i.e.
    /// `m <= n < 2m`: probes s3, l3, o21: for odd N both phases are low for one clock; N = 1
    /// keeps both low; `duty`/`offset`: adev2 co_duty, co_offset).
    #[inline]
    pub fn n6(&self, s: u32, q: bool) -> bool {
        self.n6_off(s, q, self.off)
    }

    /// [`Logic::n6`] with the COUNTER Phi2 start `off` (< N) given (a run-time `offset`, spec
    /// 4.5); other types ignore it.
    #[inline]
    pub fn n6_off(&self, s: u32, q: bool, off: u32) -> bool {
        match self.kind {
            Kind::Counter => (s + self.cycles - off) % self.cycles < self.width,
            _ => !q,
        }
    }

    /// COUNTER n4, the third phase (current output, spec 4.5): on while
    /// `(n − 2o) mod N < w`, with the Phi2 start `off` (< N).
    #[inline]
    pub fn n4_off(&self, s: u32, off: u32) -> bool {
        let n = u64::from(self.cycles.max(1));
        (u64::from(s) + 2 * n - (2 * u64::from(off)) % n) % n < u64::from(self.width)
    }

    /// COUNTER n5 (current output, spec 4.5): on while `n < floor(N/2)`; `duty` and
    /// `offset` do not move it.
    #[inline]
    pub fn n5(&self, s: u32) -> bool {
        s % self.cycles.max(1) < self.cycles / 2
    }

    /// COUNTER n5 with the run-time `clkoffset` shift `clk` (< N; spec 4.5): on while
    /// `(n − clk) mod N < floor(N/2)` (`clk = 0`: [`Logic::n5`]).
    #[inline]
    pub fn n5_clk(&self, s: u32, clk: u32) -> bool {
        let n = u64::from(self.cycles.max(1));
        (u64::from(s) + n - u64::from(clk) % n) % n < u64::from(self.cycles / 2)
    }

    /// Spec 7: the operating-point type state and output from the OP input word.
    #[inline]
    pub fn op(&self, bits: u8) -> (u32, bool) {
        match self.kind {
            Kind::Buf | Kind::Or | Kind::And | Kind::Xor => self.next(0, bits, bits),
            Kind::Schmitt => {
                let s = u32::from(bits & pin::SCH_HI != 0);
                (s, s != 0)
            }
            Kind::DFlop | Kind::SrFlop | Kind::PhaseDet | Kind::PwmLatch => (0, false),
            Kind::Counter if self.toggle && self.cycles == 1 => (0, bits & pin::COUNT_CLK != 0),
            Kind::Counter => (0, 0 < self.width),
            // spec 16.4: the latches from their on bits (inside a hysteresis band: off), the
            // ramp discharging when at or above its upper trip point, then with the clock held low
            // until the next upper turn (a charging OP clocks at once)
            Kind::ExtOsc => {
                let s = extosc_next(0, bits & !(pin::OSC_RUN_OFF | pin::OSC_GO_OFF));
                let s = if s & osc::DIS != 0 { s | osc::ARM } else { s };
                (s, extosc_clk(s))
            }
            // spec 17.5: Q low, the latches from their on bits; the first on-phase starts at the
            // first time point with go and run on
            Kind::Timer => (timer_latches(0, bits), false),
        }
    }
}

/// EXTOSC (spec 16) from the type state `s` and the input word `w`: the run and go latches
/// follow their on/off bits (hold inside the hysteresis band); while both are on, the ramp turns
/// to discharge at the upper and to charge at the lower trip point; stopped, it is reset to
/// charge (a restart begins with a charge phase, chip Z probe x1f) and the clock hold is dropped,
/// so a run or go enable clocks at once (chip AE family, chip E dimming). Only an OP that
/// discharges (`Logic::op`) arms the hold: the clock stays low until the ramp next turns at its
/// upper trip point, so the first clock edge comes at the lower turn after it (spec 16.4).
#[inline]
pub fn extosc_next(s: u32, w: u8) -> u32 {
    let latch = |s: u32, bit: u32, on: u8, off: u8| {
        if w & on != 0 {
            s | bit
        } else if w & off != 0 {
            s & !bit
        } else {
            s
        }
    };
    let r = latch(s, osc::RUN, pin::OSC_RUN_ON, pin::OSC_RUN_OFF);
    let r = latch(r, osc::GO, pin::OSC_GO_ON, pin::OSC_GO_OFF);
    if !osc::enabled(r) {
        return r & !(osc::DIS | osc::ARM);
    }
    let r = latch(r, osc::DIS, pin::OSC_HI, pin::OSC_LO);
    if r & !s & osc::DIS != 0 {
        r & !osc::ARM
    } else {
        r
    }
}

/// EXTOSC clock (n7, spec 16): high while the running ramp charges, except before the first
/// upper turn after a discharging OP.
#[inline]
pub fn extosc_clk(s: u32) -> bool {
    osc::enabled(s) && s & (osc::DIS | osc::ARM) == 0
}

/// TIMER (spec 17): the go and run latches from their on/off bits (hold inside the band).
#[inline]
pub fn timer_latches(s: u32, w: u8) -> u32 {
    let latch = |s: u32, bit: u32, on: u8, off: u8| {
        if w & on != 0 {
            s | bit
        } else if w & off != 0 {
            s & !bit
        } else {
            s
        }
    };
    let s = latch(s, tmr::GO, pin::TMR_GO_ON, pin::TMR_GO_OFF);
    latch(s, tmr::RUN, pin::TMR_RUN_ON, pin::TMR_RUN_OFF)
}

/// TIMER (spec 17) at a point `t` from the committed state `s`, the start `tset` of its phase and
/// the input word `w`. Returns the new state and phase start:
/// - go off: Q low at once, no minoff wait (chip AF probe x3b; the restart wait is [I]), except
///   inside the first `minon` of an on-phase: Q holds up to `tset + minon` (left limit, as maxon)
///   and drops at the first point after it (chip U probe mn2, a go cut 1..46 ns
///   into the on-phase gives one fixed on-time, a later cut ends it at the cut); an n3 trip is
///   not held;
/// - Q high: the on-phase ends at the first point strictly after `tset + maxon` (left limit: the
///   point at `tset + maxon` itself, a posted breakpoint, keeps Q, as PWMLATCH's blanking, so the
///   output stage slews in the step after the breakpoint, not in the step before it), or at a
///   point with n3 tripped (`TMR_TRIP` in `w`; no blanking by `minon`, chip U probe p3/mo*),
///   Q low and the minoff wait starts at `tset + maxon`, after a trip at `t`;
/// - Q low: the wait ends strictly after `tset + minoff`; then with go and run on a new on-phase starts
///   at `tset + minoff` if both were on before this point, else at `t`
///   (go rising: full maxon, chip AF x3c; run off: no new cycle, chip AG x5a; a run that
///   falls inside an on-phase keeps it [I]). `minoff` is the effective wait (spec 17.2: with n2
///   connected the caller passes `minoff / V(n2)`).
///
/// At most one flip of Q per point (an ended phase never restarts at the same point).
#[inline]
pub fn timer_next(
    s: u32,
    tset: f64,
    w: u8,
    t: f64,
    maxon: f64,
    minoff: f64,
    minon: f64,
) -> (u32, f64) {
    timer_next_blank(s, tset, w, f64::NEG_INFINITY, t, maxon, minoff, minon, 0.0)
}

/// The start of the phase that follows one ended by its time at `te`, seen at the first
/// point `t` after it. It is `te`, so a cycle's length does not depend on the steps after its
/// breakpoints, but not before the last accepted point `t0` (an n2 wait can end in the past when
/// V(n2) rises), and `t` when the new phase of length `d` would be over at `t` already.
#[inline]
fn phase_start(te: f64, t0: f64, t: f64, d: f64) -> f64 {
    let ts = fs_spec::fmax(te, t0);
    if ts < t && ts + d > t { ts } else { t }
}

/// [`timer_next`] with an n3 blanking window `blank` (spec 17.2): an n3 trip at a point
/// `t <= tset + blank` of an on-phase does not end it (Q holds to the first point after
/// `tset + blank`, as the go rule's `minon`). `blank` = `minon` for a TIMER without `nobreak`
/// (chip R closed loop: a CCM restart whose current is already above the limit keeps the switch
/// on ~120 ns), 0 with `nobreak` (chip U probes p3/mo*: no blanking). `t0`: the last accepted
/// point (`phase_start`).
#[allow(clippy::too_many_arguments)]
#[inline]
pub fn timer_next_blank(
    s: u32,
    tset: f64,
    w: u8,
    t0: f64,
    t: f64,
    maxon: f64,
    minoff: f64,
    minon: f64,
    blank: f64,
) -> (u32, f64) {
    let on = tmr::GO | tmr::RUN;
    let ready = s & on == on;
    let s = timer_latches(s, w);
    if s & tmr::GO == 0 {
        if s & tmr::Q != 0 && w & pin::TMR_TRIP == 0 && t <= tset + minon {
            return (s, tset);
        }
        return (s & !(tmr::Q | tmr::WAIT), tset);
    }
    if s & tmr::Q != 0 {
        // blank 0 (nobreak, or minon 0) never holds a trip, not even at t == tset
        let blanked = blank > 0.0 && t <= tset + blank;
        if t > tset + maxon {
            let ts = phase_start(tset + maxon, t0, t, minoff);
            return ((s & !tmr::Q) | tmr::WAIT, ts);
        }
        if w & pin::TMR_TRIP != 0 && !blanked {
            return ((s & !tmr::Q) | tmr::WAIT, t);
        }
        return (s, tset);
    }
    let ended = s & tmr::WAIT != 0 && t > tset + minoff;
    let s = if ended { s & !tmr::WAIT } else { s };
    if s & (tmr::WAIT | tmr::RUN) == tmr::RUN {
        let ts = if ended && ready {
            phase_start(tset + minoff, t0, t, maxon)
        } else {
            t
        };
        return (s | tmr::Q, ts);
    }
    (s, tset)
}

/// TIMER n6 inside an on-phase (spec 17.2): the ramp `-1 + 2·(t − tset)/maxon`, clamped to
/// `[-1, 1]` (it reaches +1, the n6 level outside the on-phase, at the phase end). Measured on
/// Chip AG (probe Vc sweep): the slope compensation fed by n6 starts from -1 at
/// the set and rises at 2/maxon.
#[inline]
pub fn timer_ramp(t: f64, tset: f64, maxon: f64) -> f64 {
    (-1.0 + 2.0 * (t - tset) / maxon).clamp(-1.0, 1.0)
}

/// TIMER minoff wait with n2 connected (spec 17.2): `minoff / V(n2)`, read continuously (chip U
/// probes p2/c_fb*, p3/up*: V(n2) 1 -> 0.40 us, 0.27 -> 1.48 us; a rise of n2 inside the wait ends
/// it as soon as the elapsed wait exceeds the new value). `V(n2) <= 0` (or NaN) never ends the
/// wait [I: the divisor's limit].
#[inline]
pub fn timer_wait(minoff: f64, v2: f64) -> f64 {
    if v2 > 0.0 { minoff / v2 } else { f64::INFINITY }
}

/// PWMLATCH state bit (spec 15.2 item 5): the latch is off after a reset while `minoff > 0`;
/// `tset` then holds the reset time (the window `(tset, tset + minoff]` is open).
pub const PWM_WAIT: u32 = 1 << 30;
/// PWMLATCH state bit, sticky (spec 15.2 item 5): the set input rose inside a `minoff` window,
/// where "no effect" is verified on few decks; the run logs the warning
/// `lt:adev:PWMLATCH:minoff_unverified` and its result stands.
pub const PWM_HIT: u32 = 1 << 31;
/// PWMLATCH: largest `cycles` (the count of skipped breaks lives in bits 1..30 of the state).
pub const PWM_N_MAX: u32 = (1 << 29) - 1;

/// PWMLATCH: the count of breaks skipped since the set (bits 1..30 of the state `s`).
pub fn pwm_skips(s: u32) -> u32 {
    (s & !(PWM_WAIT | PWM_HIT)) >> 1
}

/// PWMLATCH (spec 15) at a point `t`. State `s` = latch bit | breaks skipped since the set << 1
/// | [`PWM_WAIT`] | [`PWM_HIT`]; `tset` the time of the last set (while waiting: of the last
/// reset), `prev` the input word at the last accepted point, `w` the word now. Returns the new
/// state and set time:
/// - a rising set input sets the latch unless the comparator trips at that point (the cycle is
///   skipped; chip G probe m3894); with `forceon` ([`PWM_FORCEON`] in `l.off`) it sets also
///   then (spec 15.2 item 1);
/// - once set, the comparator resets it at every point after the blanking `tset + minon` (left
///   limit: the point at `tset + minon` itself, a posted breakpoint, keeps the latch, as the
///   Exact placement of spec 5.3);
/// - a falling set input resets it ("break": chip G probe u3894_a), except with `nobreak`
///   (`l.width` = 1), where it is skipped, at most `l.cycles` times in a row when `cycles` is given
///   (chip H probe dd3822u: cycles = 10 gives one break every 11 clocks), and never with
///   `fullduty` (`l.width` = [`PWM_FULLDUTY`]; chip I/chip J/chip AH dropout probes, spec 15.2);
/// - `minoff > 0` (spec 15.2 item 5) has no effect on the latch; a rising set input inside
///   `(treset, treset + minoff]` marks [`PWM_HIT`].
#[inline]
#[allow(clippy::too_many_arguments)]
pub fn pwmlatch_next(
    l: &Logic,
    s: u32,
    tset: f64,
    prev: u8,
    w: u8,
    t: f64,
    minon: f64,
    minoff: f64,
) -> (u32, f64) {
    let cmp = w & pin::PWM_CMP != 0;
    let mut hit = s & PWM_HIT;
    // a reset: with `minoff` the window opens at this point
    let off = |hit: u32| {
        if minoff > 0.0 {
            (PWM_WAIT | hit, t)
        } else {
            (hit, tset)
        }
    };
    if s & 1 != 0 {
        if cmp && t > tset + minon {
            return off(hit);
        }
        if prev & pin::PWM_SET != 0 && w & pin::PWM_SET == 0 {
            if l.width == 0 {
                return off(hit);
            }
            if l.width != PWM_FULLDUTY && l.cycles > 0 {
                let n = pwm_skips(s);
                if n >= l.cycles {
                    return off(hit);
                }
                return (1 | ((n + 1) << 1) | hit, tset);
            }
        }
        return (s, tset);
    }
    let rise = rose(prev, w, pin::PWM_SET);
    let mut wait = s & PWM_WAIT;
    if wait != 0 {
        if t <= tset + minoff {
            if rise {
                hit = PWM_HIT;
            }
        } else {
            wait = 0;
        }
    }
    if rise && (!cmp || l.off & PWM_FORCEON != 0) {
        (1 | hit, t)
    } else {
        (wait | hit, tset)
    }
}

/// The `ic` parameter, resolved at plan time (spec 7.1; probes `front/fe2/adev2/ic_*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ic {
    /// Not given: the OP rules of spec 7.
    None,
    /// Gates and SCHMITT: the operating-point output (and the start of the delay line); the
    /// type state keeps its OP rule (a SCHMITT inside its band starts at 0 whatever `ic`).
    Out(bool),
    /// DFLOP/SRFLOP: the latch state and the operating-point output.
    State(bool),
    /// TIMER `ic=1` (spec 17.4): Q low at the OP with the minoff wait running from t = 0.
    TimerWait,
    /// EXTOSC `ic=1` (spec 16.6): no effect on the OP state (oscillator disabled
    /// or enabled at the OP); without an OP (uic) the run declines with `lt:adev:EXTOSC:ic`.
    /// Also PWMLATCH `ic=1` (spec 15.5; uic: `lt:adev:PWMLATCH:ic`).
    OscIc1,
}

impl Ic {
    /// Spec 7.1: the OP type state and output from the OP rule's `(s, q)`.
    #[inline]
    pub fn op(self, s: u32, q: bool) -> (u32, bool) {
        match self {
            Ic::None => (s, q),
            Ic::Out(b) => (s, b),
            Ic::State(b) => (u32::from(b), b),
            Ic::TimerWait => (s | tmr::WAIT, q),
            Ic::OscIc1 => (s, q),
        }
    }
}

/// Where a scheduled transition takes effect (spec 5.3, 8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    /// Default: at `t_e` exactly, posted as a breakpoint, with left-limit semantics: the solution
    /// at the `t_e` point still uses the old state (the step ending at `t_e` integrates the old
    /// drive), the new state applies from `t_e` on, i.e. at every point `t > t_e`. After the
    /// breakpoint the core restarts with order 1, so the first step after `t_e` sees only the new
    /// state.
    Exact,
    /// LTspice's placement: the first accepted point `t_n >= t_e - h_n/2`, no breakpoint.
    LtEvents,
}

/// The inertial output (spec 5.2): current state `q`, the value it is heading for, and the
/// pending transition time `te` (meaningful only when `heading != q`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Out {
    pub q: bool,
    pub heading: bool,
    pub te: f64,
}

/// What one evaluation of the output machine did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    /// `q` changed.
    pub fired: bool,
    /// A pending transition was cancelled (a pulse shorter than Td vanished).
    pub cancelled: bool,
    /// A new transition was scheduled (not fired at once).
    pub scheduled: bool,
}

impl Out {
    pub fn idle(q: bool) -> Out {
        Out {
            q,
            heading: q,
            te: 0.0,
        }
    }

    #[inline]
    pub fn pending(&self) -> bool {
        self.heading != self.q
    }

    /// True if the pending transition takes effect at a point `t` reached by a step `h`.
    #[inline]
    pub fn due(&self, t: f64, h: f64, placement: Placement) -> bool {
        self.pending()
            && match placement {
                Placement::Exact => t > self.te,
                Placement::LtEvents => t >= self.te - 0.5 * h,
            }
    }

    /// Spec 5.2 at a point `t`: fire a due transition, then compare `f` with the heading
    /// (schedule `t + td` or cancel), then fire at once when `t_e <= t` (Td = 0: the implicit flip
    /// of spec 5.1). The result never holds a pending `te` before `t` (spec 11, "t_e never in
    /// the past").
    #[inline]
    pub fn step(self, f: bool, t: f64, h: f64, td: f64, placement: Placement) -> (Out, Activity) {
        let mut o = self;
        let mut a = Activity::default();
        if o.due(t, h, placement) {
            o.q = o.heading;
            a.fired = true;
        }
        if f != o.heading {
            if f == o.q {
                o.heading = o.q;
                a.cancelled = true;
            } else {
                o.heading = f;
                o.te = t + td;
                if o.te <= t {
                    o.q = f;
                    a.fired = true;
                } else {
                    a.scheduled = true;
                }
            }
        }
        if !o.pending() {
            o.te = 0.0;
        }
        (o, a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate(kind: Kind, mask: u8) -> Logic {
        Logic {
            kind,
            mask,
            cycles: 0,
            width: 0,
            off: 0,
            toggle: false,
        }
    }

    /// Exhaustive truth tables of the combinational types over every connected-pin mask and
    /// every input word (spec 4.1-4.3).
    #[test]
    fn gates_exhaustive() {
        for mask in 0u8..32 {
            for w in 0u8..32 {
                let b = w & mask;
                let n = b.count_ones();
                let and = gate(Kind::And, mask).next(0, 0, b).1;
                let or = gate(Kind::Or, mask).next(0, 0, b).1;
                let buf = gate(Kind::Buf, mask).next(0, 0, b).1;
                let xor = gate(Kind::Xor, mask).next(0, 0, b).1;
                assert_eq!(and, b == mask, "AND mask {mask:05b} w {w:05b}");
                assert_eq!(or, n >= 1);
                assert_eq!(buf, or, "BUF = OR of the connected inputs (p4)");
                assert_eq!(xor, n == 1, "XOR = exactly one high (p2: 3 high -> low)");
                // combinational: OP equals the transient function, state stays 0
                assert_eq!(gate(Kind::And, mask).op(b), (0, and));
                assert_eq!(gate(Kind::Xor, mask).next(5, 31, b).0, 0);
            }
        }
        // BUF with no connected input is low (g1 A2/A4/...: inputs tied to com)
        assert!(!gate(Kind::Buf, 0).next(0, 0, 0).1);
    }

    #[test]
    fn schmitt_hysteresis() {
        let l = gate(Kind::Schmitt, 1);
        use pin::{SCH_HI as H, SCH_LO as L};
        for s in 0..2u32 {
            assert_eq!(l.next(s, 0, H), (1, true));
            assert_eq!(l.next(s, 0, L), (0, false));
            assert_eq!(
                l.next(s, 0, 0),
                (s, s == 1),
                "inside the band the state holds"
            );
        }
        // OP: starts at 0, goes to 1 only above Vt+Vh (l2 A6 at Vt, A7 inside the band)
        assert_eq!(l.op(0), (0, false));
        assert_eq!(l.op(L), (0, false));
        assert_eq!(l.op(H), (1, true));
    }

    /// DFLOP over every (state, previous word, word) combination of D/CLK/PRE/CLR (spec 4.5).
    /// Spec 4.3 toggle: a rising CLK takes `¬s` whatever the D bit; no edge holds.
    #[test]
    fn dflop_toggle() {
        let l = Logic {
            toggle: true,
            ..gate(Kind::DFlop, pin::CLK)
        };
        for d in [0, pin::D] {
            assert_eq!(l.next(0, 0, pin::CLK | d), (1, true));
            assert_eq!(l.next(1, 0, pin::CLK | d), (0, false));
            assert_eq!(l.next(1, pin::CLK, pin::CLK | d), (1, true));
            assert_eq!(l.next(0, pin::CLK, d), (0, false));
        }
    }

    #[test]
    fn dflop_exhaustive() {
        let mask = pin::D | pin::CLK | pin::PRE | pin::CLR;
        let l = gate(Kind::DFlop, mask);
        for s in 0..2u32 {
            for prev in 0u8..32 {
                for w in 0u8..32 {
                    let (s2, f) = l.next(s, prev & mask, w & mask);
                    let (d, pre, clr) = (w & pin::D != 0, w & pin::PRE != 0, w & pin::CLR != 0);
                    let edge = w & pin::CLK != 0 && prev & pin::CLK == 0;
                    let want = match (pre, clr) {
                        (true, true) => s == 1,
                        (true, false) => true,
                        (false, true) => false,
                        _ if edge => d,
                        _ => s == 1,
                    };
                    assert_eq!(
                        (s2 == 1, f),
                        (want, want),
                        "s {s} prev {prev:05b} w {w:05b}"
                    );
                }
            }
        }
        // n2 is ignored: not in the mask, so a high n2 never matters
        assert_eq!(l.next(0, 0, 0b00010 & mask), (0, false));
        // OP: Q = 0 whatever the inputs (p3/p5)
        for w in 0u8..32 {
            assert_eq!(l.op(w & mask), (0, false));
        }
    }

    #[test]
    fn srflop_reset_dominant() {
        let l = gate(Kind::SrFlop, pin::S | pin::R);
        for s in 0..2u32 {
            assert_eq!(l.next(s, 0, pin::S), (1, true));
            assert_eq!(l.next(s, 0, pin::R), (0, false));
            assert_eq!(l.next(s, 0, pin::S | pin::R), (0, false), "l3 A1: S&R -> 0");
            assert_eq!(l.next(s, 3, 0), (s, s == 1));
        }
        assert_eq!(
            l.op(pin::S),
            (0, false),
            "l2 A8: OP Q = 0 even with S at Ref"
        );
        // R removed (tied to com): S still sets (l2 A8)
        assert_eq!(gate(Kind::SrFlop, pin::S).next(0, 0, pin::S), (1, true));
    }

    /// COUNTER: Q falls at edge k = floor(N/2) mod N and rises at k = 0 mod N (l2, l3).
    #[test]
    fn counter_sequences() {
        for n in 2..=8u32 {
            let l = Logic::counter(1, n);
            let (mut s, q0) = l.op(0);
            assert!(q0, "Q high at the OP");
            let mut q = q0;
            for k in 1..=3 * n {
                let (s1, _) = l.next(s, 1, 0); // falling clock: nothing
                assert_eq!(s1, s);
                let (s2, f) = l.next(s, 0, 1); // rising clock
                s = s2;
                if k % n == n / 2 {
                    assert!(q && !f, "N={n}: Q falls at edge {k}");
                } else if k % n == 0 {
                    assert!(!q && f, "N={n}: Q rises at edge {k}");
                } else {
                    assert_eq!(f, q, "N={n}: edge {k} keeps Q");
                }
                q = f;
            }
        }
        // N = 3: 1 clock high, 2 low (l3 A5)
        let l = Logic::counter(1, 3);
        let seq: Vec<bool> = (0..6)
            .scan(0u32, |s, _| {
                let (n, f) = l.next(*s, 0, 1);
                *s = n;
                Some(f)
            })
            .collect();
        assert_eq!(seq, [false, false, true, false, false, true]);
        // n6 = Phi2 = m <= n < 2m (s3, l3, o21); other types: the complement
        let phi2 = |n: u32| -> Vec<bool> {
            let l = Logic::counter(1, n);
            (0..n).map(|s| l.n6(s, s < n / 2)).collect()
        };
        assert_eq!(phi2(1), [false]);
        assert_eq!(phi2(2), [false, true]);
        assert_eq!(phi2(3), [false, true, false]);
        assert_eq!(phi2(5), [false, false, true, true, false]);
        assert_eq!(phi2(6), [false, false, false, true, true, true]);
        assert!(!gate(Kind::DFlop, 0).n6(1, true) && gate(Kind::Buf, 0).n6(0, false));
    }

    /// COUNTER `duty`/`offset` (spec 4.5): the measured Phi1/Phi2 sequences of probes adev2
    /// co_duty and co_offset, state n = 0, 1, ... (n after k clocks).
    #[test]
    fn counter_duty_offset() {
        let seq = |n: u32, width: u32, off: u32| -> (String, String) {
            let l = Logic {
                width,
                off,
                ..Logic::counter(1, n)
            };
            let bit = |b: bool| if b { '1' } else { '0' };
            let (mut s, q) = l.op(0);
            let (mut p1, mut p2) = (String::from(bit(q)), String::from(bit(l.n6(s, q))));
            for _ in 1..2 * n {
                let (s2, q) = l.next(s, 0, 1);
                s = s2;
                p1.push(bit(q));
                p2.push(bit(l.n6(s, q)));
            }
            (p1, p2)
        };
        // co_duty: N = 4, width 1 (duty .25/.3), 3 (.7/.75), 4 (1), 0 (0, .1)
        assert_eq!(seq(4, 1, 2), ("10001000".into(), "00100010".into()));
        assert_eq!(seq(4, 3, 2), ("11101110".into(), "10111011".into()));
        assert_eq!(seq(4, 4, 2), ("11111111".into(), "11111111".into()));
        assert_eq!(seq(4, 0, 2), ("00000000".into(), "00000000".into()));
        // N = 5: duty .5 -> width 3; default width 2
        assert_eq!(seq(5, 3, 2), ("1110011100".into(), "0011100111".into()));
        assert_eq!(seq(5, 2, 2), ("1100011000".into(), "0011000110".into()));
        // co_offset: N = 4, off 0, 1, 3 (also -1 and 2.6)
        assert_eq!(seq(4, 2, 0).1, "11001100");
        assert_eq!(seq(4, 2, 1).1, "01100110");
        assert_eq!(seq(4, 2, 3).1, "10011001");
        // N = 5, offset 3, duty .6
        assert_eq!(seq(5, 3, 3), ("1110011100".into(), "1001110011".into()));
    }

    /// Spec 7.1: `ic` replaces the OP output (gates, SCHMITT) or the latch (flops).
    #[test]
    fn ic_op_override() {
        for (s, q) in [(0, false), (1, true), (3, false)] {
            assert_eq!(Ic::None.op(s, q), (s, q));
            assert_eq!(Ic::OscIc1.op(s, q), (s, q), "EXTOSC ic=1: no effect");
            for b in [false, true] {
                assert_eq!(Ic::Out(b).op(s, q), (s, b), "type state kept");
                assert_eq!(Ic::State(b).op(s, q), (u32::from(b), b));
            }
        }
    }

    #[test]
    fn phasedet_up_only() {
        let l = gate(Kind::PhaseDet, pin::PD_A | pin::PD_B);
        // a leads: UP on a rise, cleared on b rise (l2 A5)
        let (s, f) = l.next(0, 0, pin::PD_A);
        assert_eq!((s, f), (1, true));
        let (s, f) = l.next(s, pin::PD_A, pin::PD_A | pin::PD_B);
        assert_eq!((s, f), (0, false));
        // b leads: DN set first, a's rise resets both, UP never shows (l3 A4)
        let (s, f) = l.next(0, 0, pin::PD_B);
        assert_eq!((s, f), (2, false));
        let (s, f) = l.next(s, pin::PD_B, pin::PD_A | pin::PD_B);
        assert_eq!((s, f), (0, false));
        // both rise in one step: reset
        assert_eq!(l.next(0, 0, 3), (0, false));
        assert_eq!(l.op(3), (0, false));
    }

    // ---- inertial output machine (spec 5.2), on a fixed grid of accepted points ----

    /// Drive the machine with `f(t)` on a grid of step `h` and return the times where q changed.
    fn run(f: impl Fn(f64) -> bool, td: f64, h: f64, tend: f64, pl: Placement) -> Vec<(f64, bool)> {
        let mut o = Out::idle(f(0.0));
        let mut ev = Vec::new();
        let n = (tend / h).round() as usize;
        for k in 1..=n {
            let t = k as f64 * h;
            let (o2, a) = o.step(f(t), t, h, td, pl);
            assert!(!o2.pending() || o2.te >= t, "t_e never in the past");
            if a.fired {
                ev.push((t, o2.q));
            }
            o = o2;
        }
        ev
    }

    fn pulse(t0: f64, t1: f64) -> impl Fn(f64) -> bool {
        move |t| (t0..t1).contains(&t)
    }

    #[test]
    fn inertial_pulse_width() {
        let h = 0.5e-9;
        // p3: 99 ns pulse into Td = 100 ns vanishes, 101 ns passes as a 101 ns pulse
        assert!(run(pulse(1e-6, 1.099e-6), 100e-9, h, 2e-6, Placement::Exact).is_empty());
        let ev = run(pulse(1e-6, 1.101e-6), 100e-9, h, 2e-6, Placement::Exact);
        assert_eq!(ev.len(), 2);
        assert!((ev[0].0 - 1.1e-6).abs() <= 2.0 * h && ev[0].1);
        assert!((ev[1].0 - 1.201e-6).abs() <= 2.0 * h && !ev[1].1);
        // Td = 0: the output follows the function at the same point (implicit, t01)
        let ev = run(pulse(1e-6, 1.05e-6), 0.0, h, 2e-6, Placement::Exact);
        assert_eq!(ev.len(), 2);
        assert!(f64::abs(ev[0].0 - 1e-6) <= h && ev[0].1);
        assert!(f64::abs(ev[1].0 - 1.05e-6) <= h && !ev[1].1);
        let g = pulse(1e-6, 1.05e-6);
        assert!(
            g(ev[0].0) && !g(ev[0].0 - h),
            "fires at the detecting point itself"
        );
    }

    /// l1 A1: AND of two overlapping 60 ns glitches -> one 110 ns low pulse survives Td=100n.
    /// l1 A2: XOR inputs toggling 30 ns apart -> nothing. l1 A3: 50 ns gap between 150 ns pulses
    /// is merged.
    #[test]
    fn inertia_on_the_output_function() {
        let h = 0.5e-9;
        let a = |t: f64| !pulse(1.00005e-6, 1.06015e-6)(t);
        let b = |t: f64| !pulse(1.05005e-6, 1.11015e-6)(t);
        let ev = run(|t| a(t) && b(t), 100e-9, h, 2e-6, Placement::Exact);
        assert_eq!(ev.len(), 2, "{ev:?}");
        assert!(!ev[0].1 && ev[1].1);
        let w = ev[1].0 - ev[0].0;
        assert!((w - 110e-9).abs() <= 2.0 * h, "output pulse {w}");

        let c = |t: f64| t >= 2.00005e-6;
        let d = |t: f64| t >= 2.03005e-6;
        assert!(run(|t| c(t) != d(t), 100e-9, h, 3e-6, Placement::Exact).is_empty());

        let e = |t: f64| pulse(3.00005e-6, 3.15005e-6)(t) || pulse(3.20005e-6, 3.35005e-6)(t);
        let ev = run(e, 100e-9, h, 4e-6, Placement::Exact);
        assert_eq!(ev.len(), 2, "gap shorter than Td merged: {ev:?}");
        assert!((ev[1].0 - ev[0].0 - 350e-9).abs() <= 2.0 * h);
    }

    /// t03: event placement on coarse steps. Exact: from t_e on (first point > t_e);
    /// LtEvents: the first point t_n >= t_e - h/2.
    #[test]
    fn placement_modes() {
        let td = 1.0371e-6;
        let h = 100e-9;
        let f = |t: f64| t >= 10.1e-6;
        // a grid that does not contain t_e: exact mode fires at the first point >= t_e
        let ev = run(f, td, h, 12e-6, Placement::Exact);
        assert!(ev[0].0 >= 10.1e-6 + td && ev[0].0 < 10.1e-6 + td + h);
        // LtEvents: t_e = 11.1371 us; first grid point >= t_e - 50 ns is 11.1 us
        let ev = run(f, td, h, 12e-6, Placement::LtEvents);
        assert!((ev[0].0 - 11.1e-6).abs() < 1e-12, "{ev:?}");
        // tie goes to the earlier point: t_n == t_e - h/2 fires
        let o = Out {
            q: false,
            heading: true,
            te: 1.0,
        };
        assert!(o.due(1.0 - 0.25, 0.5, Placement::LtEvents));
        assert!(!o.due(1.0 - 0.2500001, 0.5, Placement::LtEvents));
        // exact: left limit at t_e, the new state from the first point after it
        assert!(!o.due(1.0, 1e-3, Placement::Exact));
        assert!(o.due(f64::from_bits(1f64.to_bits() + 1), 1e-3, Placement::Exact));
    }

    /// Exhaustive check of `step` against a direct reading of spec 5.2 over all bit states.
    #[test]
    fn step_exhaustive() {
        for q in [false, true] {
            for heading in [false, true] {
                for f in [false, true] {
                    for due_now in [false, true] {
                        for td in [0.0, 1.0] {
                            let te = if heading != q { 5.0 } else { 0.0 };
                            let o = Out { q, heading, te };
                            let t = if due_now { 5.5 } else { 4.0 };
                            let (o2, a) = o.step(f, t, 0.1, td, Placement::Exact);
                            // reference
                            let mut q1 = q;
                            let mut fired = false;
                            if heading != q && t > te {
                                q1 = heading;
                                fired = true;
                            }
                            let h1 = if heading != q && t > te { q1 } else { heading };
                            let (q2, h2, te2) = if f == h1 {
                                (q1, h1, if h1 != q1 { te } else { 0.0 })
                            } else if f == q1 {
                                (q1, q1, 0.0)
                            } else if td == 0.0 {
                                fired = true;
                                (f, f, 0.0)
                            } else {
                                (q1, f, t + td)
                            };
                            assert_eq!((o2.q, o2.heading, o2.te), (q2, h2, te2));
                            assert_eq!(a.fired, fired);
                        }
                    }
                }
            }
        }
    }

    fn latch(nobreak: bool, cycles: u32) -> Logic {
        Logic {
            kind: Kind::PwmLatch,
            mask: 0,
            cycles,
            width: u32::from(nobreak),
            off: 0,
            toggle: false,
        }
    }

    const S: u8 = pin::PWM_SET;
    const C: u8 = pin::PWM_CMP;

    /// Drive `pwmlatch_next` through accepted points `(t, word)`; returns the latch bit after each.
    fn latch_run(l: &Logic, minon: f64, pts: &[(f64, u8)]) -> Vec<bool> {
        let (mut s, mut tset, mut prev) = (0u32, 0.0, 0u8);
        pts.iter()
            .map(|&(t, w)| {
                (s, tset) = pwmlatch_next(l, s, tset, prev, w, t, minon, 0.0);
                prev = w;
                s & 1 != 0
            })
            .collect()
    }

    /// `minoff` (spec 15.2 item 5): the latch bit never depends on it, and [`PWM_HIT`] marks
    /// exactly the runs where the set input rose inside `(treset, treset + minoff]` (a reference
    /// computed from the `minoff = 0` run), on
    /// pseudo-random word sequences for the plain, `nobreak cycles=2` and `forceon` latches.
    #[test]
    fn pwmlatch_minoff_no_effect_and_window_mark() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut rnd = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let mut forceon = latch(false, 0);
        forceon.off = PWM_FORCEON;
        let (mut hits, mut clean) = (0, 0);
        for l in [latch(false, 0), latch(true, 2), forceon] {
            for _ in 0..400 {
                let mut t = 0.0;
                let pts: Vec<(f64, u8)> = (0..40)
                    .map(|_| {
                        t += 0.25 * (1 + rnd(4)) as f64;
                        (t, rnd(4) as u8)
                    })
                    .collect();
                for minoff in [0.5, 1.5, 3.0] {
                    let (mut s0, mut ts0, mut s1, mut ts1, mut prev) = (0u32, 0.0, 0u32, 0.0, 0u8);
                    // reference: the reset time of the open window (None: no window open)
                    let (mut win, mut want) = (None::<f64>, false);
                    for &(t, w) in &pts {
                        let was = s0 & 1 != 0;
                        (s0, ts0) = pwmlatch_next(&l, s0, ts0, prev, w, t, 0.5, 0.0);
                        (s1, ts1) = pwmlatch_next(&l, s1, ts1, prev, w, t, 0.5, minoff);
                        assert_eq!(s0 & 1, s1 & 1, "latch bit depends on minoff");
                        assert_eq!(s0 & PWM_HIT, 0);
                        if let Some(tr) = win {
                            if t <= tr + minoff {
                                want |= rose(prev, w, S);
                            } else {
                                win = None;
                            }
                        }
                        if was && s0 & 1 == 0 {
                            win = Some(t);
                        } else if s0 & 1 != 0 {
                            win = None;
                        }
                        prev = w;
                    }
                    assert_eq!(s1 & PWM_HIT != 0, want, "{l:?} minoff {minoff} {pts:?}");
                    if want {
                        hits += 1;
                    } else {
                        clean += 1;
                    }
                }
            }
        }
        assert!(
            hits > 100 && clean > 100,
            "coverage: {hits} hits, {clean} clean"
        );
    }

    /// Set on a rising n1, reset by the comparator (spec 15).
    #[test]
    fn pwmlatch_set_and_comparator_reset() {
        let l = latch(true, 0);
        let q = latch_run(
            &l,
            0.0,
            &[
                (0.0, 0),
                (1.0, S),
                (2.0, S),
                (3.0, S | C),
                (4.0, S),
                (5.0, 0),
            ],
        );
        assert_eq!(q, [false, true, true, false, false, false]);
        // a held-high n1 does not set again after the reset: only edges set
        let q = latch_run(
            &l,
            0.0,
            &[(1.0, S), (2.0, S | C), (3.0, S), (4.0, 0), (5.0, S)],
        );
        assert_eq!(q, [true, false, false, false, true]);
    }

    /// The comparator is ignored up to and including `tset + minon` (left limit at the posted
    /// breakpoint), and resets at the first point after it.
    #[test]
    fn pwmlatch_minon_blanking() {
        let l = latch(true, 0);
        let q = latch_run(
            &l,
            1.0,
            &[
                (0.0, 0),
                (1.0, S),
                (1.5, S | C),
                (2.0, S | C),
                (2.25, S | C),
            ],
        );
        assert_eq!(q, [false, true, true, true, false]);
        // the set time is the point of the rising edge
        let (s, tset) = pwmlatch_next(&l, 0, 0.0, 0, S, 7.0, 1.0, 0.0);
        assert_eq!((s, tset), (1, 7.0));
    }

    /// A rising n1 while the comparator trips skips the cycle: no set, no min-on pulse.
    #[test]
    fn pwmlatch_skip_when_tripped_at_the_edge() {
        for minon in [0.0, 1.0] {
            let l = latch(true, 0);
            let q = latch_run(&l, minon, &[(0.0, C), (1.0, S | C), (2.0, S), (3.0, 0)]);
            assert_eq!(q, [false; 4], "minon {minon}");
        }
    }

    /// Without `nobreak` a falling n1 resets (also inside the blanking); with it, it never does
    /// unless `cycles` is given.
    #[test]
    fn pwmlatch_break_and_nobreak() {
        let pts = [(0.0, 0), (1.0, S), (2.0, 0), (3.0, S), (3.5, 0)];
        assert_eq!(
            latch_run(&latch(false, 0), 10.0, &pts),
            [false, true, false, true, false]
        );
        assert_eq!(
            latch_run(&latch(true, 0), 10.0, &pts),
            [false, true, true, true, true]
        );
    }

    /// `fullduty` (spec 15.2 item 4): a falling n1 never resets, also without `nobreak`; the
    /// comparator after the blanking still resets and a set edge with the comparator high is
    /// still skipped (chip I/chip J/chip AH dropout probes).
    #[test]
    fn pwmlatch_fullduty() {
        let fd = Logic {
            width: PWM_FULLDUTY,
            ..latch(false, 0)
        };
        let pts = [(0.0, 0), (1.0, S), (2.0, 0), (3.0, S), (3.5, 0)];
        assert_eq!(latch_run(&fd, 10.0, &pts), [false, true, true, true, true]);
        // comparator: inside the blanking (minon 0.6) it holds, after it it resets
        let pts = [(0.0, 0), (1.0, S), (1.5, S | C), (2.0, C), (3.0, 0)];
        assert_eq!(latch_run(&fd, 0.6, &pts), [false, true, true, false, false]);
        // set edge with the comparator high: skipped
        let pts = [(0.0, C), (1.0, S | C), (2.0, 0)];
        assert_eq!(latch_run(&fd, 0.0, &pts), [false, false, false]);
        // forceon: that edge sets; the comparator resets after the blanking (spec 15.2 item 1)
        let fo = Logic {
            off: PWM_FORCEON,
            ..fd
        };
        let pts = [(0.0, C), (1.0, S | C), (1.5, S | C), (2.0, S | C)];
        assert_eq!(latch_run(&fo, 0.6, &pts), [false, true, true, false]);
        // a set input staying high does not set again
        let pts = [(0.0, C), (1.0, S | C), (2.0, S | C), (3.0, S)];
        assert_eq!(latch_run(&fo, 0.6, &pts), [false, true, false, false]);
    }

    /// `nobreak` + `cycles` = N: N breaks are skipped in a row, the next applies; a new set
    /// restarts the count (chip H probe: cycles = 10 -> one off pulse every 11 clocks).
    #[test]
    fn pwmlatch_nobreak_cycles() {
        for n in 1u32..=4 {
            let l = latch(true, n);
            let mut pts = vec![(0.0, 0u8)];
            let mut t = 1.0;
            // three rounds of: n+1 clock periods, then a set edge again
            for _ in 0..3 {
                for _ in 0..=n {
                    pts.push((t, S));
                    pts.push((t + 0.5, 0));
                    t += 1.0;
                }
            }
            let q = latch_run(&l, 0.0, &pts);
            // q after each falling edge: the (n+1)-th falling edge since the set resets
            let falls: Vec<bool> = q.iter().skip(2).step_by(2).copied().collect();
            let want: Vec<bool> = (0..3 * (n + 1)).map(|i| i % (n + 1) != n).collect();
            assert_eq!(falls, want, "cycles {n}");
            // the state counts skipped breaks in bits 1..
            let (s, _) = pwmlatch_next(&l, 1, 0.0, S, 0, 1.0, 0.0, 0.0);
            assert_eq!(s, 1 | (1 << 1));
        }
    }

    /// Spec 15.2 item 3: a saturated `cycles` (= PWM_N_MAX) counts its skips up to
    /// PWM_N_MAX ([`pwm_skips`], where the group declines the run), then breaks; the WAIT/HIT
    /// bits stay out of the count.
    #[test]
    fn pwmlatch_cycles_cap_count() {
        let l = latch(true, PWM_N_MAX);
        let s0 = 1 | ((PWM_N_MAX - 1) << 1) | PWM_HIT;
        assert_eq!(pwm_skips(s0), PWM_N_MAX - 1);
        let (s1, _) = pwmlatch_next(&l, s0, 0.0, S, 0, 1.0, 0.0, 0.0);
        assert_eq!(s1 & 1, 1, "skipped");
        assert_eq!(pwm_skips(s1), PWM_N_MAX);
        let (s2, _) = pwmlatch_next(&l, s1, 0.0, S, 0, 2.0, 0.0, 0.0);
        assert_eq!((s2 & 1, pwm_skips(s2)), (0, 0), "breaks at the cap");
    }

    /// Spec 16: the ramp turns at its trip points while running; the run and go latches hold
    /// inside their bands; stopping resets the ramp to charge; the clock is high while charging.
    #[test]
    fn extosc_ramp_and_latches() {
        use pin::*;
        let on = OSC_RUN_ON | OSC_GO_ON;
        // a run enable clocks at once (spec 16.4: no hold in the transient)
        let s = extosc_next(0, on);
        assert_eq!(s, osc::RUN | osc::GO);
        assert!(extosc_clk(s));
        // a hold (armed by a discharging OP) is kept while charging, ends at the upper turn and
        // is dropped when the oscillator stops
        let a = osc::RUN | osc::GO | osc::ARM;
        assert!(!extosc_clk(a));
        assert_eq!(extosc_next(a, on), a, "armed: held while charging");
        assert_eq!(extosc_next(a, on | OSC_HI), osc::RUN | osc::GO | osc::DIS);
        assert_eq!(
            extosc_next(a, OSC_GO_OFF),
            osc::RUN,
            "stopped: hold dropped"
        );
        // the upper trip point: discharge (clock low), held inside the band
        let s = extosc_next(s, on | OSC_HI);
        assert!(s & osc::DIS != 0 && !extosc_clk(s));
        assert_eq!(extosc_next(s, 0), s, "band: hold everything");
        // the lower trip point: charge again
        assert_eq!(extosc_next(s, OSC_LO), osc::RUN | osc::GO);
        // run off while discharging: stopped, reset to charge, clock low
        let st = extosc_next(s, OSC_RUN_OFF);
        assert_eq!(st, osc::GO);
        assert!(!extosc_clk(st));
        // stopped ignores the ramp bits; run on restarts charging
        assert_eq!(extosc_next(st, OSC_HI), osc::GO);
        assert_eq!(
            extosc_next(st, OSC_RUN_ON | OSC_HI),
            osc::RUN | osc::GO | osc::DIS
        );
        assert_eq!(extosc_next(st, OSC_RUN_ON), osc::RUN | osc::GO);
        // go off stops too; go on again restarts without the hold
        assert_eq!(extosc_next(s, OSC_GO_OFF), osc::RUN);
        assert_eq!(extosc_next(osc::RUN, OSC_GO_ON), osc::RUN | osc::GO);
        // OP: on bits only, a ramp at or above Vhi discharges, inside a band the latches are off
        let l = Logic {
            kind: Kind::ExtOsc,
            mask: 0x3f,
            cycles: 0,
            width: 0,
            off: 0,
            toggle: false,
        };
        // a discharging OP arms the clock hold; a ramp starting at or above Vhi keeps it through its first
        // discharge and lower turn, until the next upper turn (chip Z x1a/x1b/x1g)
        let (h, _) = l.op(on | OSC_HI);
        assert_eq!(h, osc::RUN | osc::GO | osc::DIS | osc::ARM);
        let h = extosc_next(h, on | OSC_LO);
        assert_eq!(h, osc::RUN | osc::GO | osc::ARM);
        assert!(!extosc_clk(h));
        assert_eq!(extosc_next(h, on | OSC_HI), osc::RUN | osc::GO | osc::DIS);
        // a charging OP clocks at once (chip AI demo deck)
        assert_eq!(l.op(on | OSC_LO), (osc::RUN | osc::GO, true));
        assert_eq!(l.op(OSC_GO_ON), (osc::GO, false));
        assert_eq!(l.op(on | OSC_RUN_OFF | OSC_GO_OFF).0, osc::RUN | osc::GO);
    }

    /// Exhaustive over latch/count states, previous and current words, `nobreak`, `cycles`, the n3
    /// blanking window (0 or `minon`) and the time relative to the blanking end, against the rules of spec 15 written out:
    /// reset latch: set (tset = t) only on a rising n1 with the comparator low; set latch:
    /// comparator reset strictly after `tset + minon`, else a falling n1 breaks (no `nobreak`),
    /// or is skipped up to `cycles` times in a row (count in bits 1..), else nothing changes.
    #[test]
    fn timer_next_exhaustive() {
        let (maxon, minoff, tset) = (5.0, 3.0, 10.0);
        for minon in [0.0, 2.0] {
            for s in 0..16u32 {
                for w in 0..32u8 {
                    // contradictory on and off bits of one input cannot occur (Vh >= 0, on wins)
                    for (t, blank) in [10.0, 12.0, 13.0, 14.0, 15.0, 16.0]
                        .into_iter()
                        .flat_map(|t| [(t, 0.0), (t, minon)])
                    {
                        let (n, ts) = if blank == 0.0 {
                            timer_next(s, tset, w, t, maxon, minoff, minon)
                        } else {
                            timer_next_blank(s, tset, w, 10.0, t, maxon, minoff, minon, blank)
                        };
                        let go = w & pin::TMR_GO_ON != 0
                            || (w & pin::TMR_GO_OFF == 0 && s & tmr::GO != 0);
                        let run = w & pin::TMR_RUN_ON != 0
                            || (w & pin::TMR_RUN_OFF == 0 && s & tmr::RUN != 0);
                        assert_eq!(n & tmr::GO != 0, go, "{s} {w} {t}");
                        assert_eq!(n & tmr::RUN != 0, run, "{s} {w} {t}");
                        let (q0, wait0) = (s & tmr::Q != 0, s & tmr::WAIT != 0);
                        let (q, wait) = (n & tmr::Q != 0, n & tmr::WAIT != 0);
                        let held = q0 && w & pin::TMR_TRIP == 0 && t <= tset + minon;
                        if !go && held {
                            assert!(q && wait == wait0 && ts == tset, "minon hold {s} {w} {t}");
                        } else if !go {
                            assert!(!q && !wait && ts == tset);
                        } else if q0 {
                            // n3 blanking (spec 17.2): a trip at t <= tset + blank is held
                            let blanked = blank > 0.0 && t <= tset + blank;
                            let end = t > tset + maxon || (w & pin::TMR_TRIP != 0 && !blanked);
                            assert_eq!((q, wait), (!end, end || wait0));
                            // An expired phase ends at its time, not at this point
                            let te = if t > tset + maxon { tset + maxon } else { t };
                            assert_eq!(ts, if end { te } else { tset });
                        } else {
                            let ready = !wait0 || t > tset + minoff;
                            assert_eq!(q, ready && run);
                            assert_eq!(wait, !ready);
                            let both = tmr::GO | tmr::RUN;
                            let te = if wait0 && s & both == both {
                                tset + minoff
                            } else {
                                t
                            };
                            assert_eq!(ts, if q { te } else { tset });
                        }
                        // one flip per point: an ended on-phase is waiting, not on again
                        if q0 && !q && go {
                            assert!(wait);
                        }
                    }
                }
            }
        }
        // a free-running cycle: on at 0 for 5 (the breakpoint at 5 keeps Q: left limit), off at
        // the next point 5.5 for 3 from 5 on, on again at the first point after 8, timed from 8
        let w = pin::TMR_GO_ON | pin::TMR_RUN_ON;
        let mut at = (0, 0.0);
        for (t, on, start) in [
            (0.0, true, 0.0),
            (5.0, true, 0.0),
            (5.5, false, 5.0),
            (8.0, false, 5.0),
            (8.6, true, 8.0),
            (13.0, true, 8.0),
            (13.1, false, 13.0),
        ] {
            at = timer_next(at.0, at.1, w, t, maxon, minoff, 0.0);
            assert_eq!((at.0 & tmr::Q != 0, at.1), (on, start), "t = {t}");
        }
    }

    /// Bounds of the scheduled start: never before the last accepted point, and the point
    /// itself when the new phase would already be over there.
    #[test]
    fn timer_phase_start_bounds() {
        assert_eq!(phase_start(5.0, 4.0, 5.5, 3.0), 5.0);
        assert_eq!(phase_start(5.0, 5.2, 5.5, 3.0), 5.2);
        assert_eq!(phase_start(5.0, 5.0, 9.0, 3.0), 9.0);
        assert_eq!(phase_start(5.0, 5.0, 5.5, 0.0), 5.5);
        assert_eq!(phase_start(5.0, 4.0, 5.5, f64::INFINITY), 5.0);
        assert_eq!(phase_start(5.0, f64::NAN, 5.5, 3.0), 5.5);
    }

    #[test]
    fn pwmlatch_next_exhaustive() {
        let (tset, minon) = (5.0, 1.0);
        for width in [0u32, 1, PWM_FULLDUTY] {
            let (nobreak, fullduty) = (width != 0, width == PWM_FULLDUTY);
            for cycles in [0u32, 1, 2] {
                let l = Logic {
                    width,
                    ..latch(false, cycles)
                };
                for s in 0u32..8 {
                    for prev in 0u8..4 {
                        for w in 0u8..4 {
                            for t in [5.5, 6.0, 6.5] {
                                let got = pwmlatch_next(&l, s, tset, prev, w, t, minon, 0.0);
                                let (cmp, rose, fell) = (
                                    w & C != 0,
                                    w & S != 0 && prev & S == 0,
                                    w & S == 0 && prev & S != 0,
                                );
                                let want = if s & 1 == 0 {
                                    if rose && !cmp { (1, t) } else { (0, tset) }
                                } else if (cmp && t > tset + minon) || (fell && !nobreak) {
                                    // comparator after the blanking, or a break
                                    (0, tset)
                                } else if fell && cycles > 0 && !fullduty {
                                    let n = s >> 1;
                                    if n >= cycles {
                                        (0, tset)
                                    } else {
                                        (1 | ((n + 1) << 1), tset)
                                    }
                                } else {
                                    (s, tset)
                                };
                                assert_eq!(
                                    got, want,
                                    "width {width} cycles {cycles} s {s} prev {prev} w {w} t {t}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
