//! Next-state table of simple logic parts: gates, flip-flops, latch. Pure logic: input voltages
//! become bits by [`band`], a word holds one bit per input (bit k = input k in the order of the
//! part's inputs; the clock or enable is the last one). Negative logic, a falling clock edge and a
//! low-active enable are inverted bits: the caller's work. The second output of a flip-flop is `!q`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Func {
    Inv,
    Buf,
    And,
    Nand,
    Or,
    Nor,
    /// 1 with an odd number of ones.
    Xor,
    /// S, R. Both 1 keeps the state.
    Srff,
    /// S, R, clock.
    ClkSrff,
    /// J, K, clock. Both 1 toggles.
    ClkJkff,
    /// D, clock.
    ClkDff,
    /// T, clock. T = 1 toggles.
    ClkTff,
    /// D, enable.
    Latch,
}

/// The logic state of an input: 1 from `hi` on, 0 from `lo` down, between them as `before`.
#[inline]
pub fn band(v: f64, lo: f64, hi: f64, before: bool) -> bool {
    if v >= hi {
        true
    } else if v <= lo {
        false
    } else {
        before
    }
}

impl Func {
    const ALL: [Func; 13] = {
        use Func::*;
        [
            Inv, Buf, And, Nand, Or, Nor, Xor, Srff, ClkSrff, ClkJkff, ClkDff, ClkTff, Latch,
        ]
    };

    /// The function with this name in lower case (`and`, `clkdff`).
    pub fn by_name(name: &str) -> Option<Func> {
        let is = |f: &Func| format!("{f:?}").eq_ignore_ascii_case(name);
        Func::ALL.into_iter().find(is)
    }

    /// Acts at the rising edge of its last input only.
    pub fn clocked(self) -> bool {
        use Func::*;
        matches!(self, ClkSrff | ClkJkff | ClkDff | ClkTff)
    }
}

/// The output of a part with `n` inputs (1 to 32). `q`: its output before; `prev`: the input word
/// before (only its clock bit counts); `now`: the input word now. A clocked part reads its data
/// from `data`: the inputs after the sources of this instant have changed, before any logic
/// output has, so that a chain of flip-flops on one clock shifts by one place. Other parts do not
/// read `prev` and `data`.
pub fn next(f: Func, n: u32, q: bool, prev: u32, data: u32, now: u32) -> bool {
    let all = u32::MAX >> (32 - n);
    let clock = 1 << (n - 1);
    if f.clocked() && (prev & clock != 0 || now & clock == 0) {
        return q;
    }
    let w = if f.clocked() { data } else { now } & all;
    let (a, b) = (w & 1 != 0, w & 2 != 0);
    match f {
        Func::Inv => !a,
        Func::Buf | Func::ClkDff => a,
        Func::And => w == all,
        Func::Nand => w != all,
        Func::Or => w != 0,
        Func::Nor => w == 0,
        Func::Xor => w.count_ones() % 2 == 1,
        Func::Srff | Func::ClkSrff if a == b => q,
        Func::Srff | Func::ClkSrff => a,
        Func::ClkJkff if a && b => !q,
        Func::ClkJkff if a == b => q,
        Func::ClkJkff => a,
        Func::ClkTff => q != a,
        Func::Latch => {
            if b {
                a
            } else {
                q
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Func::*, *};

    /// Truth tables written out: the output for the input words 0, 1, 2, ...
    #[test]
    fn gates_follow_their_truth_tables() {
        for (f, n, want) in [
            (Inv, 1, "10"),
            (Buf, 1, "01"),
            (And, 2, "0001"),
            (Nand, 2, "1110"),
            (Or, 2, "0111"),
            (Nor, 2, "1000"),
            (Xor, 2, "0110"),
            (And, 3, "00000001"),
            (Nor, 3, "10000000"),
            (Xor, 3, "01101001"),
        ] {
            for (w, c) in want.chars().enumerate() {
                for old in [false, true] {
                    let y = next(f, n, old, 0, 0, w as u32);
                    assert_eq!(y, c == '1', "{f:?}{n} at {w:b}");
                }
            }
        }
        assert!(next(And, 9, false, 0, 0, 0x1ff) && !next(And, 9, true, 0, 0, 0xff));
        assert!(next(And, 32, false, 0, 0, u32::MAX));
    }

    /// `0`, `1`, `q` (keeps) or `n` (toggles) for the data words 0, 1, 2, 3.
    #[test]
    fn flip_flops_follow_their_tables() {
        let same = |c: char, q: bool| match c {
            'q' => q,
            'n' => !q,
            c => c == '1',
        };
        for (f, data, want) in [
            (ClkSrff, 2, "q10q"),
            (ClkJkff, 2, "q10n"),
            (ClkDff, 1, "01"),
            (ClkTff, 1, "qn"),
        ] {
            let clock = 1 << data;
            for (w, c) in want.chars().enumerate() {
                let w = w as u32;
                for q in [false, true] {
                    // the data now is never read, only that of `data`
                    for now in 0..clock {
                        let go = |prev, now| next(f, data + 1, q, prev, w, now);
                        assert_eq!(go(0, now | clock), same(c, q), "{f:?} {w:b}, edge");
                        assert_eq!(go(clock, now | clock), q, "{f:?}: clock stays 1");
                        assert_eq!(go(clock, now), q, "{f:?}: falling edge");
                        assert_eq!(go(0, now), q, "{f:?}: clock stays 0");
                    }
                }
            }
        }
        for (f, want) in [(Srff, "q10q"), (Latch, "qq01")] {
            for (w, c) in want.chars().enumerate() {
                for q in [false, true] {
                    assert_eq!(next(f, 2, q, 3, 3, w as u32), same(c, q), "{f:?} {w:b}");
                }
            }
        }
    }

    /// Two D flip-flops in a row on one clock: a one moves by one place per edge, although the
    /// first output has changed when the second part is computed.
    #[test]
    fn a_chain_on_one_clock_shifts_by_one_place() {
        let (mut a, mut b) = (false, false);
        let mut seen = Vec::new();
        for d in [true, false, false, true] {
            let bit = u32::from;
            let data = bit(a);
            let a1 = next(ClkDff, 2, a, 0, bit(d), bit(d) | 2);
            b = next(ClkDff, 2, b, 0, data, bit(a1) | 2);
            a = a1;
            seen.push((a, b));
        }
        let (o, l) = (false, true);
        assert_eq!(seen, [(l, o), (o, l), (o, o), (l, o)]);
    }

    #[test]
    fn an_input_keeps_its_state_inside_the_band() {
        for before in [false, true] {
            assert!(band(3.0, 2.0, 3.0, before) && band(9.0, 2.0, 3.0, before));
            assert!(!band(2.0, 2.0, 3.0, before) && !band(-9.0, 2.0, 3.0, before));
            assert_eq!(band(2.5, 2.0, 3.0, before), before);
        }
    }
}
