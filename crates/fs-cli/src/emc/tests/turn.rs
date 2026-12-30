//! The phase between a disturbance and what repeats on the board.
//!
//! In a laboratory nothing ties the two together: the field of a coil beside the mains, or a generator
//! beside the clock of a converter, meets every phase sooner or later. In a run both start at a time
//! somebody chose. When their frequencies are equal, or in the ratio of small whole numbers, they
//! keep the phase of that time for good, and the worst one is missed without a word. So the
//! disturbance starts at several phases, [`STEP`] apart, where the run itself does not have them
//! all. A disturbance that is short against the mains starts at four phases ([`SHOT`]), one on a
//! board with a clock and no mains at eight phases of the clock ([`CLOCK`]).

use super::{Ctx, Reader, Setup};
use crate::emc::report::eng;
use fs_ir::expr::{ExprNode, ExprPool, Leaf};
use fs_ir::{Circuit, Value, WaveKind};
use fs_libm::cos;
use fs_spec::wave::Waveform;

/// Largest step between two phases (degrees); our own choice. The highest value of two sines on each
/// other is then found up to 1 - cos(15 deg) = 3.4 % of the smaller one.
pub const STEP: f64 = 30.0;

/// Phases of the mains at which a short disturbance on an AC port starts (degrees).
pub const SHOT: [f64; 4] = [0.0, 90.0, 180.0, 270.0];

/// Phases of a clock on the board at which a short disturbance starts, where no mains has any
/// (degrees after its rising edge).
pub const CLOCK: [f64; 8] = [0.0, 45.0, 90.0, 135.0, 180.0, 225.0, 270.0, 315.0];

/// A tone goes on for ever: so many periods of the slower one count.
const LONG: f64 = 64.0;

/// More positions than this are not looked at.
const MOST: f64 = 4096.0;

/// The phases of a disturbance of one frequency.
#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    /// Of the disturbance; one without a frequency: that of the mains.
    pub freq: f64,
    /// The source on the board crosses zero upwards at this time and again after every `every` (s).
    pub zero: f64,
    pub every: f64,
    /// Degrees at `freq` from there to the start of the disturbance.
    pub phases: Vec<f64>,
}

impl Turn {
    /// The first starts after `quiet`, in whole periods of the board.
    pub fn starts(&self, quiet: f64) -> Vec<f64> {
        let whole = ((quiet - self.zero) / self.every - 1e-9).ceil();
        let zero = self.zero + whole * self.every;
        (self.phases.iter())
            .map(|d| zero + d / 360.0 / self.freq)
            .collect()
    }
}

/// Something on the board that repeats.
#[derive(Clone, Debug, PartialEq)]
pub struct Clock {
    name: String,
    /// `None`: nobody can say.
    freq: Option<f64>,
    zero: f64,
    sine: bool,
}

impl Clock {
    /// The frequency of a sine.
    pub fn sine(&self) -> Option<f64> {
        self.freq.filter(|_| self.sine)
    }
}

/// What repeats among the sources of a board, also of those in subcircuits: every line of a `TONE` with
/// its modulation, `SIN`, `PULSE`, `SFFM` and a repeating `PWL`. Without a rate, but with its name: a part
/// whose value is an expression of the time, and a `PWL` that goes up and down again and again.
pub fn board(c: &Circuit) -> Vec<Clock> {
    let of_time = of_time(&c.exprs);
    let mut all = Vec::new();
    for x in &c.instances {
        let mut add = |freq: Option<f64>, zero: f64, sine| {
            if freq.is_none_or(|f| f > 0.0 && f.is_finite() && zero.is_finite()) {
                all.push(Clock {
                    name: x.name.to_uppercase(),
                    freq,
                    zero,
                    sine,
                });
            }
        };
        let timed = |v: &Value| matches!(v, Value::Expr(e) if of_time[*e as usize]);
        if x.params.iter().any(|p| timed(&p.value)) {
            add(None, 0.0, true);
        }
        let Some(w) = x.source.as_ref().and_then(|s| s.wave.as_ref()) else {
            continue;
        };
        let wave = match w.kind {
            WaveKind::Sin => Waveform::sin(&w.args, w.ncycles),
            WaveKind::Pulse => Waveform::pulse(&w.args, w.ncycles),
            WaveKind::Sffm => Waveform::sffm(&w.args),
            WaveKind::Tones => Waveform::tones(&w.args),
            WaveKind::Pwl => {
                match (w.pwl_repeat, &w.pwl[..]) {
                    (Some(_), [a, .., b]) => add(Some(1.0 / (b.0 - a.0)), a.0, false),
                    (None, v) if turns(v) >= 3 => add(None, 0.0, true),
                    _ => {}
                }
                continue;
            }
            WaveKind::Exp => Waveform::exp(&w.args, 1e-9),
            WaveKind::File => {
                add(None, 0.0, true);
                continue;
            }
            // the stimulus of an .fra
            WaveKind::Fra => continue,
        };
        match wave {
            Ok(Waveform::Sin(s)) if s.va != 0.0 => {
                add(Some(s.freq), s.td - s.phi / 360.0 / s.freq, true);
            }
            Ok(Waveform::Pulse(s)) => {
                if let Some(t) = s.per {
                    add(Some(1.0 / t), s.td, false);
                }
            }
            // without a period one flank up and one down
            Ok(Waveform::Exp(s)) => {
                if let Some(t) = s.period {
                    add(Some(1.0 / t), s.td1, false);
                }
            }
            Ok(Waveform::Sffm(s)) => {
                add(Some(s.fc), 0.0, true);
                add(Some(s.fs), 0.0, true);
            }
            Ok(Waveform::Tones(s)) => (s.tones.iter())
                .filter(|t| t.va != 0.0)
                .for_each(|t| add(Some(t.freq), -t.phi / 360.0 / t.freq, true)),
            Ok(_) => {}
            Err(_) => add(None, 0.0, true),
        }
    }
    all
}

/// The longest period on the board (s); infinite when one cannot be read.
pub fn slowest(board: &[Clock], mains: impl Iterator<Item = f64>) -> f64 {
    let period = |f: f64| 1.0 / f;
    (board.iter().map(|x| x.freq.map_or(f64::INFINITY, period)))
        .chain(mains.map(period))
        .fold(0.0, fs_spec::fmax)
}

/// Which of the expressions have the time in them; the parts of one stand in front of it.
fn of_time(pool: &ExprPool) -> Vec<bool> {
    let mut v = Vec::with_capacity(pool.nodes.len());
    for n in &pool.nodes {
        v.push(match n {
            ExprNode::Leaf(l) => *l == Leaf::Time,
            ExprNode::Op(_, a) => a.iter().any(|&a| v[a as usize]),
            ExprNode::Const(_) => false,
        });
    }
    v
}

/// How often a line through these points changes between up and down.
fn turns(v: &[(f64, f64)]) -> usize {
    let up: Vec<bool> = (v.windows(2))
        .filter(|w| w[0].1 != w[1].1)
        .map(|w| w[1].1 > w[0].1)
        .collect();
    up.windows(2).filter(|w| w[0] != w[1]).count()
}

/// What repeats: the board, `mains` of the ports and `clock`.
fn clocks(c: &Ctx<'_>) -> Vec<Clock> {
    let mut all = c.clocks.to_vec();
    let near = |a: f64, b: f64| (a - b).abs() <= 1e-3 * b;
    let ports = c.plan.ports.iter().filter_map(|p| {
        let name = format!("the mains of port {}", p.name);
        Some((name, p.mains?, true))
    });
    let own = super::keys::Keys(c.test).num("clock", |f| f > 0.0, "");
    let own = own.ok().flatten();
    let own = own.map(|f| ("the clock of the board".to_string(), f, false));
    for (name, f, sine) in ports.chain(own).collect::<Vec<_>>() {
        if !all.iter().any(|x| x.freq.is_some_and(|x| near(x, f))) {
            all.push(Clock {
                name,
                freq: Some(f),
                zero: 0.0,
                sine,
            });
        }
    }
    all
}

/// The widest gap (degrees) between the places `k r` on a circle, for `n` whole numbers `k`; with
/// `other` also the places that far from them.
fn gap(r: f64, n: f64, other: Option<f64>) -> f64 {
    // small steps all the way around
    if r <= STEP / 360.0 && n * r >= 1.0 {
        return 360.0 * r;
    }
    let n = fs_spec::fmin(n + 1e-6, MOST).floor() as usize;
    let turn = |x: f64| x - x.floor();
    let mut v: Vec<f64> = (0..n.max(1))
        .flat_map(|k| {
            let x = k as f64 * r;
            [Some(turn(x)), other.map(|o| turn(x + o))]
        })
        .flatten()
        .collect();
    v.sort_by(f64::total_cmp);
    let around = v[0] + 1.0 - v[v.len() - 1];
    let widest = v
        .windows(2)
        .map(|w| w[1] - w[0])
        .fold(around, fs_spec::fmax);
    360.0 * widest
}

/// The phases a disturbance of `f` needs against a board that repeats at `board`, when both are there
/// for `time`; `both`: it has both polarities. One phase: the run has them all.
///
/// What counts is where the disturbance is when the board comes to the same place again. One that is
/// many times faster than the board, by a whole number, is always at the same one.
fn phases(f: f64, board: f64, time: f64, both: bool) -> (f64, Vec<f64>) {
    let gap = gap(f / board, time * board, both.then_some(0.5));
    let n = fs_spec::fmax((gap / STEP - 1e-6).ceil(), 1.0);
    let at = |i: usize| (i as f64 * gap / n * 1e6).round() / 1e6;
    (gap, (0..n as usize).map(at).collect())
}

fn list(f: &[f64]) -> String {
    let mut v: Vec<String> = f.iter().take(6).map(|f| eng(*f, "Hz")).collect();
    if f.len() > 6 {
        v.push(format!("{} more", f.len() - 6));
    }
    v.join(", ")
}

/// Gives a set-up the phases it needs, unless it has some. The plan's own `phases` replace them.
pub fn step(c: &Ctx<'_>, s: &mut Setup) {
    let tone = matches!(s.reader, Reader::Tone(_));
    if matches!(s.reader, Reader::Own(_)) || !s.phases.is_empty() {
        return;
    }
    let all = clocks(c);
    match s.freqs.is_empty() {
        true => shot(c, s, &all),
        false => long(c, s, &all, tone),
    }
}

/// A disturbance with a frequency, for as long as the set-up lasts.
fn long(c: &Ctx<'_>, s: &mut Setup, all: &[Clock], tone: bool) {
    let signs = c.test.signs.as_ref().unwrap_or(&s.signs);
    let both = signs.len() > 1;
    // a tone at frequencies of the standard cannot be stepped for a source nobody can read
    let blind = all.iter().find(|x| x.freq.is_none());
    if let Some(x) = blind.filter(|_| tone) {
        s.notes.push(format!(
            "nobody can read the rate of {}: when the tone has the same frequency \
             or a small multiple of it, only one phase between the two is simulated; clock = \"...\" \
             names the rate",
            x.name
        ));
    }
    // by source: where the phases are stepped, and how far
    let mut held: Vec<(String, Vec<f64>, f64)> = Vec::new();
    let mut free: Vec<(String, Vec<f64>)> = Vec::new();
    for &f in &s.freqs {
        let mut worst: Option<(&Clock, f64, Vec<f64>)> = None;
        for x in all.iter().filter(|x| x.freq.is_some() || !tone) {
            let rate = x.freq.unwrap_or(f);
            let time = match tone {
                true => LONG / fs_spec::fmin(f, rate),
                false => s.length,
            };
            let (gap, p) = phases(f, rate, time, both);
            if worst.as_ref().is_none_or(|w| gap > w.1 + 1e-6) {
                worst = Some((x, gap, p));
            }
        }
        let Some((x, _, p)) = worst else { continue };
        let name = match x.freq {
            Some(rate) => format!("{} ({})", x.name, eng(rate, "Hz")),
            None => format!(
                "{} (its frequency cannot be read: taken as the same)",
                x.name
            ),
        };
        if p.len() < 2 && c.test.phases.is_none() {
            match free.iter_mut().find(|h| h.0 == name) {
                Some(h) => h.1.push(f),
                None => free.push((name, vec![f])),
            }
            continue;
        }
        let step = p.get(1).copied().unwrap_or(0.0);
        match held.iter_mut().find(|h| h.0 == name) {
            Some(h) => h.1.push(f),
            None => held.push((name, vec![f], step)),
        }
        s.turns.push(Turn {
            freq: f,
            zero: x.zero,
            every: 1.0 / x.freq.unwrap_or(f),
            phases: c.test.phases.clone().unwrap_or(p),
        });
    }
    let what = if tone { "the tone" } else { "the field" };
    for (name, f, _) in &held {
        let how = match &c.test.phases {
            Some(_) => "the plan names the phases".to_string(),
            None => format!(
                "it starts at phases up to {STEP} degrees apart; between two of them the share of \
                 {what} in a peak can be {:.1} % larger",
                100.0 * (1.0 - cos((0.5 * STEP).to_radians()))
            ),
        };
        s.notes.push(format!(
            "at {} {what} meets {name} at one phase or a few, the same again and again, and nothing \
             says which: {how}. Phases are degrees of {what} after the zero crossing of that source, upwards",
            list(f)
        ));
    }
    for (name, f) in free.iter().filter(|_| !tone) {
        s.notes.push(format!(
            "at {} the field has another frequency than {name}: all phases between the two come up \
             in the run, none is stepped",
            list(f)
        ));
    }
}

/// A disturbance that is short against the mains.
fn shot(c: &Ctx<'_>, s: &mut Setup, all: &[Clock]) {
    let slow = |x: &&Clock| x.sine && x.freq.is_some_and(|f| s.length * f < 1.0);
    // a field or a plane acts on the board, whatever the port
    let board = ["impulse-field", "esd-plane"].contains(&c.test.kind.as_str());
    let of_port = |x: &&Clock| {
        let mut ports = (c.plan.ports.iter()).filter(|p| board || p.name == c.port.name);
        ports.any(|p| (p.mains.zip(x.freq)).is_some_and(|(m, f)| (f - m).abs() <= 1e-3 * m))
    };
    let own = all.iter().find(|x| slow(x) && of_port(x));
    let Some(x) = own.or_else(|| all.iter().find(slow)) else {
        return clock(c, s, all);
    };
    let f = x.freq.unwrap_or(50.0);
    let name = format!("{} ({})", x.name, eng(f, "Hz"));
    if own.is_none() && c.test.phases.is_none() {
        s.notes.push(format!(
            "it starts at one phase of {name} only, the one at the end of the settle time; phases = \
             [0, 90, 180, 270] steps it"
        ));
        return clock(c, s, all);
    }
    s.notes.push(format!(
        "phases count from the zero crossing of {name}, upwards"
    ));
    s.turns = vec![Turn {
        freq: f,
        zero: x.zero,
        every: 1.0 / f,
        phases: c.test.phases.clone().unwrap_or(SHOT.to_vec()),
    }];
}

/// A short disturbance and the slowest clock of the board that the settle time has periods of.
fn clock(c: &Ctx<'_>, s: &mut Setup, all: &[Clock]) {
    let settle = crate::emc::deck::settle(c.plan, c.top).unwrap_or(0.0);
    let rate = |x: &Clock| x.freq.filter(|f| !x.sine && f * settle >= 2.0);
    let slowest =
        (all.iter().filter_map(|x| Some((x, rate(x)?)))).min_by(|a, b| a.1.total_cmp(&b.1));
    let Some((x, f)) = slowest else {
        return;
    };
    s.notes.push(format!(
        "phases count from the rising edge of {} ({}), in degrees of its period",
        x.name,
        eng(f, "Hz")
    ));
    s.turns = vec![Turn {
        freq: f,
        zero: x.zero,
        every: 1.0 / f,
        phases: c.test.phases.clone().unwrap_or(CLOCK.to_vec()),
    }];
    s.clocked = true;
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn phases_that_a_run_does_not_have() {
        let n = |f, board, time, both| phases(f, board, time, both).1;
        // the same frequency: half a circle with both polarities, else all of it
        let six = [0.0, 30.0, 60.0, 90.0, 120.0, 150.0];
        assert_eq!(n(60.0, 60.0, 0.1, true), six);
        assert_eq!(n(60.0, 60.0, 0.1, false).len(), 12);
        // nearly the same: 0.01 of a period in the whole run
        assert_eq!(n(50.1, 50.0, 0.1, true).len(), 6);
        // 5 and 6 periods in the run: every 60 degrees
        assert_eq!(n(50.0, 60.0, 0.1, true), [0.0, 30.0]);
        // a whole multiple is at the same place in every period of the board, however fast it is
        for k in [2.0, 3.0, 6.0, 12.0, 100.0] {
            assert_eq!(n(k * 50.0, 50.0, 0.1, true), six, "{k}");
            assert_eq!(n(k * 500e3, 500e3, 1e-3, false).len(), 12, "{k}");
        }
        // six and a half times: two places, half a turn apart
        assert_eq!(n(325.0, 50.0, 0.1, true), six);
        assert_eq!(n(325.0, 50.0, 0.1, false), six);
        // the board is the faster one, by 6 and by 2000: every 60 degrees, and all of them
        assert_eq!(n(50.0, 300.0, 0.1, false), [0.0, 30.0]);
        assert_eq!(n(50.0, 100e3, 0.1, true), [0.0]);
        // another frequency: all of them
        assert_eq!(n(10.03e6, 500e3, 1e-3, false), [0.0]);
    }

    #[test]
    fn starts_are_after_the_quiet_time() {
        let t = Turn {
            freq: 60.0,
            zero: -1.0 / 240.0,
            every: 1.0 / 60.0,
            phases: vec![0.0, 90.0],
        };
        let v = t.starts(20e-3);
        // zero crossings at 12.5 and 29.17 ms
        assert!((v[0] - 7.0 / 240.0).abs() < 1e-12 && (v[1] - 8.0 / 240.0).abs() < 1e-12);
    }

    #[test]
    fn a_line_that_goes_up_and_down() {
        let v = |y: &[f64]| y.iter().map(|&y| (0.0, y)).collect::<Vec<_>>();
        // a supply that starts, a load for a while, and three pulses
        assert_eq!(turns(&v(&[0.0, 5.0, 5.0])), 0);
        assert_eq!(turns(&v(&[0.0, 1.0, 1.0, 0.0])), 1);
        assert_eq!(turns(&v(&[0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0])), 5);
    }
}
