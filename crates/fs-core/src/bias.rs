//! The points that `.savebias` cards keep: copies of the unknowns; nothing of the run
//! changes.

use fs_ir::files::{Bias, dc_index};

use crate::plan::Plan;
use crate::sim::RunStats;

/// Card `card` keeps this point, in place of an earlier one.
fn keep(stats: &mut RunStats, card: usize, time: Option<f64>, x: &[f64]) {
    stats.bias.retain(|b| b.card != card);
    let x = x.to_vec();
    stats.bias.push(Bias { card, time, x });
}

/// The operating point is found (`.op`, `.ac`, `.noise`, `.tf`, before a `.tran`).
pub(crate) fn at_op(p: &Plan, x: &[f64], stats: &mut RunStats) {
    let far = crate::op::beyond(p, x);
    stats.guards.op_beyond = far.map(|u| (x[u], p.unknown_names()[u].to_string()));
    for (k, s) in p.circuit.savebias.iter().enumerate() {
        if s.now && s.time.is_none_or(|t| t == 0.0) {
            keep(stats, k, None, x);
        }
    }
}

/// Point `k` of a `.dc` sweep over `values`.
pub(crate) fn at_dc(p: &Plan, values: &[f64], k: usize, x: &[f64], stats: &mut RunStats) {
    for (i, s) in p.circuit.savebias.iter().enumerate() {
        if s.now && dc_index(values, s.dc[0]) == Some(k) {
            keep(stats, i, None, x);
        }
    }
}

/// A `time=` that is still to come: the card, its time and the next one of `repeat` on the axis of
/// the run.
pub(crate) struct Due {
    card: usize,
    from: f64,
    every: f64,
    repeat: bool,
    next: f64,
}

/// The `time=` cards of a part of a run that starts at `t`; `t0`: where the times of the card count
/// from.
pub(crate) fn due(p: &Plan, t0: f64, t: f64) -> Vec<Due> {
    (p.circuit.savebias.iter().enumerate())
        .filter_map(|(card, s)| {
            let every = s.time.filter(|&v| s.now && v > 0.0)?;
            let mut d = Due {
                card,
                from: t0,
                every,
                repeat: s.repeat,
                next: t0 + every,
            };
            (t == t0 || d.pass(t)).then_some(d)
        })
        .collect()
}

impl Due {
    /// `t` lies behind the next time: the one after it, if there is one.
    fn pass(&mut self, t: f64) -> bool {
        if t >= self.next {
            let n = ((t - self.from) / self.every).floor() + 1.0;
            self.next = self.from + n * self.every;
            return self.repeat;
        }
        true
    }
}

/// An accepted time point.
pub(crate) fn at_time(due: &mut Vec<Due>, t: f64, x: &[f64], stats: &mut RunStats) {
    due.retain_mut(|d| {
        // (a landing may miss the time by its last digits)
        let t = if (d.next - t).abs() <= 1e-12 * t {
            d.next
        } else {
            t
        };
        if t < d.next {
            return true;
        }
        keep(stats, d.card, Some(t - d.from), x);
        d.pass(t)
    });
}
