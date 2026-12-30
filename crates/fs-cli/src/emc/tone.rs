//! A continuous tone as the disturbance (conducted and radiated RF, IEC 61000-4-16 and -19): what
//! counts is the settled state while it is there, so the deck has no `.tran` over a pulse but
//! `.hb` or `.tran ... steady`.
//!
//! **Level and modulation.** A level is the rms value of the unmodulated tone. With 80 % AM the
//! run has the amplitude at the peak of the modulation (1.8 times), held for good: right for a
//! board that follows 1 kHz, on the safe side for one that smooths it. Whether that holds is
//! checked at the worst frequency by a `.hb` with the three real tones of the modulation
//! ([`Way::HbAm`]).
//!
//! **Numbers of a run.** The mean, the extremes and the share of the time outside the limits over
//! whole periods. A settled state has no end, so the time outside is that share of the dwell time.
//!
//! **Doubt.** What a run is judged by decides, not every node of the circuit. A `.hb` with a
//! WARNING ([`doubt`]) is repeated with more harmonics ([`ORDERS`]) until the numbers of the
//! criteria no longer change ([`SAME`]), then by `.tran ... steady`. A run of that kind that did
//! not stop by itself counts when what still can come does not change the verdict ([`settled`]) and
//! no voltage of the board drifts so far that it could switch something later;
//! what still moves in the test's own network is a note.

use fs_analysis::criteria::{self, Criterion, Kind, Window};
use fs_front::vary::Applied;
use fs_out::meas::eval::Num;
use fs_spec::steady::{Ahead, DELAYED, Faster, MIN_BLOCKS, SLOWEST, SOON, to_go};

use super::deck::REF;
use super::judge::{NO_COLUMN, Pass, Signal};
use super::sample;
use super::tests::Arrives;
use crate::study::{Columns, Lines, Value, WaveReader};
use crate::study_file::{Data, Entry, number, number_text};
use crate::study_journal::Entry as Record;

/// Modulation depth and frequency of RF immunity tests.
pub const DEPTH: f64 = fs_emi::standards::iec61000_4_6::AM_DEPTH;
pub const AM_FREQ: f64 = fs_emi::standards::iec61000_4_6::AM_FREQ;

/// Harmonics of a `.hb`; the next one while it warns.
pub const ORDERS: [u32; 3] = [15, 63, 255];

/// Harmonics of the tone in [`Way::HbAm`], with half as many of the modulation; the second one
/// when the first warns. A third takes minutes: when the second warns too, the two have to agree.
pub const AM_ORDERS: [u32; 2] = [15, 31];

/// Up to this frequency [`Way::HbAm`] does not run: the 15 side lines of 1 kHz of two harmonics meet
/// in the middle, and a line can no longer be told by its frequency.
pub const AM_LOWEST: f64 = 2.0 * ((AM_ORDERS[1] - 1) / 2) as f64 * AM_FREQ;

/// Periods a `.tran ... steady` may take at least: 30 to judge, 10 to keep, and some to settle.
const PERIODS: f64 = 100.0;

/// Time steps times unknowns of the circuit that a `.tran ... steady` or one more `.hb` may take: half a
/// minute with some 2000 unknowns. Counted, not timed: the same on every machine.
const WORK: f64 = 5e7;

/// Time steps per period of a `.tran ... steady`.
const STEPS: f64 = 200.0;

/// ... and at most: 20 million time steps. A board that has not settled by then has no result.
const MOST: f64 = 2e5;

/// A result that more harmonics change by less than this is one.
pub const SAME: f64 = 0.02;

/// A board without the disturbance rests when it moves by less than this part of the way to the limit.
const REST: f64 = 0.01;
/// A voltage of the board that no criterion reads can switch something when it drifts on by more than
/// this part of its value, which is beyond the tolerance of a supply ...
const SWITCHES: f64 = 0.1;
/// ... and by more than this part of the largest voltage of the board. From this part of its value on
/// the report says so.
const REST_BOARD: f64 = 0.01;
/// The time outside the limits of such a run decides nothing when it is this close to what is allowed.
const REST_OUTSIDE: f64 = 0.05;

/// The state is steady within 1e-4: that takes longer than the time after which the board looks
/// settled.
const SETTLE: f64 = 3.0;

/// The tone of a set-up. Its source is written by [`Tone::cards`].
#[derive(Clone, Debug, PartialEq)]
pub struct Tone {
    /// Amplitude (V, peak) of the unmodulated tone: an expression of `emc_level` and `emc_freq`.
    pub amplitude: String,
    /// [`Tone::share`].
    pub profile: &'static [(f64, f64)],
    /// The nodes of the source.
    pub nodes: [String; 2],
    /// 80 % AM with 1 kHz.
    pub am: bool,
    /// `method = "hb"` or `"tran"`; `None`: `.hb` when it takes the circuit.
    pub want: Option<Way>,
    /// Longest time for the board to settle under the tone; `None`: [`SETTLE`] times as
    /// long as before it, at least `network`.
    pub longest: Option<f64>,
    /// `budget`: so many times the usual length of a `.tran`.
    pub budget: f64,
    /// Time after which the coupling network has settled (s). A run that is settled ends earlier.
    pub network: f64,
    /// How long the tone stays at one frequency, s.
    pub dwell: f64,
    /// The plan names no frequencies: all those of the standard.
    pub all: bool,
    /// What the frequencies are moved to parts of ([`on_clock`]).
    pub clock: Option<f64>,
}

/// How a tone is computed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// `.hb` at the tone, constant amplitude.
    Hb,
    /// `.hb` at the tone and the modulation: the check of [`Way::Hb`].
    HbAm,
    /// `.tran ... steady`.
    Steady,
}

impl Way {
    pub fn name(self) -> &'static str {
        match self {
            Way::Hb => ".hb",
            Way::HbAm => ".hb with the modulation",
            Way::Steady => ".tran steady",
        }
    }
    pub fn is_hb(self) -> bool {
        self != Way::Steady
    }
}

/// From, to, exponent of the lines of a profile that are not level.
fn slopes(profile: &[(f64, f64)]) -> impl Iterator<Item = (f64, f64, f64)> + '_ {
    (profile.windows(2).filter(|w| w[0].1 != w[1].1)).map(|w| {
        let k = fs_libm::log(w[1].1 / w[0].1) / fs_libm::log(w[1].0 / w[0].0);
        (w[0].0, w[1].0, k)
    })
}

impl Tone {
    /// The part of the level that is there at the frequency `f`: the profile has corners (Hz, share), the
    /// first with the share 1, with straight lines in log-log between them.
    pub fn share(&self, f: f64) -> f64 {
        slopes(self.profile).fold(1.0, |s, (a, b, k)| {
            s * fs_libm::pow(fs_spec::fmin(b, fs_spec::fmax(a, f)) / a, k)
        })
    }

    /// The same as a factor of an expression of `emc_freq`.
    pub fn share_text(profile: &[(f64, f64)]) -> String {
        slopes(profile)
            .map(|(a, b, k)| format!("*(min({b},max({a},emc_freq))/{a})**({k})"))
            .collect()
    }

    /// The time the board gets to settle, when `quiet` is what it needs by itself.
    fn longest(&self, quiet: f64) -> f64 {
        (self.longest).unwrap_or(self.budget * fs_spec::fmax(SETTLE * quiet, self.network))
    }

    /// Time steps of the longest run at `f`, and of the shortest: 40 periods.
    pub fn steps(&self, f: f64, longest: f64) -> (f64, f64) {
        let all = longest * f;
        let all = match self.longest {
            Some(_) => all,
            None => fs_spec::fmin(all, self.budget * MOST),
        };
        (STEPS * fs_spec::fmax(all, self.budget * PERIODS), 8000.0)
    }

    /// The longest time of a `.tran ... steady`, by [`WORK`]; `None`: the plan names one.
    pub fn most(&self, f: f64, unknowns: usize) -> Option<f64> {
        (self.longest.is_none()).then(|| self.budget * WORK / (STEPS * f * unknowns.max(1) as f64))
    }

    /// What the user can do about a run that did not settle.
    pub fn remedy(&self) -> String {
        match self.longest {
            Some(_) => "; a longer tail in the test gives the board more time to settle".into(),
            None => format!(
                "; budget = {} in the test runs it 4 times as long",
                4.0 * self.budget
            ),
        }
    }

    /// Factor from the amplitude to the one that is held.
    pub fn held(&self) -> f64 {
        if self.am { 1.0 + DEPTH } else { 1.0 }
    }

    /// The source and the analysis. `quiet`: the time the board needs by itself; `words`: `uic`,
    /// `startup` of the deck; `start`: of the tone, and whether its phase counts ([`super::tests::turn`]).
    /// Also the last moment of the slowest run (0: `.hb`).
    pub fn cards(
        &self,
        way: Way,
        (start, turned): (f64, bool),
        quiet: f64,
        max_step: Option<f64>,
        lowest: f64,
        words: &str,
    ) -> (Vec<String>, f64) {
        let [p, n] = &self.nodes;
        let a = &self.amplitude;
        let mut v = vec![format!(".param emc_amp={{{a}}}")];
        let held = self.held();
        // a tone that is there from the start has the phase of one that began at `emc_t0`
        let phase = |more: f64| match turned {
            true => format!(" 0 0 {{{more}-360*emc_freq*emc_t0}}"),
            false if more == 0.0 => String::new(),
            false => format!(" 0 0 {more}"),
        };
        match way {
            Way::Hb => {
                v.push(format!(".param emc_order={}", ORDERS[0]));
                v.push(format!(
                    "Vemc_tone {p} {n} SIN(0 {{{held}*emc_amp}} {{emc_freq}}{})",
                    phase(0.0)
                ));
                v.push(".hb {emc_freq} order={emc_order}".into());
                (v, 0.0)
            }
            // (1 + m sin wm t) sin wc t = sin wc t + m/2 cos (wc - wm) t - m/2 cos (wc + wm) t
            Way::HbAm => {
                let half = 0.5 * DEPTH;
                v.push(format!(".param emc_order={}", ORDERS[0]));
                v.push(format!(
                    "Vemc_tone {p} emc_am1 SIN(0 {{emc_amp}} {{emc_freq}}{})",
                    phase(0.0)
                ));
                v.push(format!(
                    "Vemc_low emc_am1 emc_am2 SIN(0 {{{half}*emc_amp}} {{emc_freq-{AM_FREQ}}}{})",
                    phase(90.0)
                ));
                v.push(format!(
                    "Vemc_high emc_am2 {n} SIN(0 {{-{half}*emc_amp}} {{emc_freq+{AM_FREQ}}}{})",
                    phase(90.0)
                ));
                v.push(format!(
                    ".hb {{emc_freq}} {AM_FREQ} order={{emc_order}},{{(emc_order-1)/2}}"
                ));
                (v, 0.0)
            }
            Way::Steady => {
                let longest = self.longest(quiet);
                // at most so many periods, unless the plan names the time
                let time = match self.longest {
                    Some(t) => format!("{t:e}"),
                    None => {
                        let most = self.budget * MOST;
                        format!("min(min({longest:e},{most:e}/emc_freq),emc_most)")
                    }
                };
                v.push(".param emc_most=1e9".into());
                v.push(format!(
                    "Vemc_tone {p} {n} SIN(0 {{{held}*emc_amp}} {{emc_freq}} {{emc_t0}})"
                ));
                // a source of amplitude 0 limits the time step to a part of its period, and only
                // while the tone is there: about 200 points per period of the tone. With 4 in
                // place of 8 the peaks of a ripple read up to 0.8 % of its swing too small, here
                // 0.15 %; with 4 and with 6, 2 of 12 runs on two boards did not settle in time
                v.push("Vemc_step emc_step 0 SIN(0 0 {8*emc_freq} {emc_t0})".into());
                v.push("Remc_step emc_step 0 1k".into());
                // a shift of a few mV on a signal of some V has to be settled too
                v.push(".options sstol=1e-4".into());
                let least = self.budget * PERIODS;
                let stop = format!("{{emc_t0+max({time},{least}/emc_freq)}}");
                let step = max_step.map_or(String::new(), |s| format!(" 0 {s:e}"));
                v.push(format!(".tran 0 {stop}{step}{words} steady"));
                (v, start + fs_spec::fmax(longest, least / lowest))
            }
        }
    }
}

/// Whether a `.hb` of this order takes more than [`WORK`]: its start alone is a `.tran` over 48 periods
/// with 4 steps per period and harmonic, and the solution takes about three times as long.
pub fn too_much(order: u32, unknowns: usize) -> bool {
    4.0 * 48.0 * 4.0 * f64::from(order) * unknowns as f64 > WORK
}

/// Why a run cannot be trusted, from its notices.
pub fn doubt(notices: &[String]) -> Option<&str> {
    let bad = |n: &&String| n.contains("WARNING: .hb") || n.contains("no early stop");
    notices.iter().find(bad).map(String::as_str)
}

/// The doubt is about time: the run went to its end.
pub fn endless(doubt: &str) -> bool {
    doubt.contains("no early stop")
}

/// The doubt is about the number of harmonics only, so that a run with more of them can answer it.
pub fn about_order(notices: &[String]) -> bool {
    (notices.iter().filter(|n| n.contains("WARNING: .hb")))
        .all(|n| n.contains("too few") || n.contains("whether the harmonics are enough"))
}

/// The room between the board without the disturbance and the closest limit of `l`.
fn room(l: &Criterion, quiet: f64) -> Option<f64> {
    let all = [
        l.shift,
        l.max.map(|m| (m - quiet).abs()),
        l.min.map(|m| (quiet - m).abs()),
        l.peak.map(|p| (p - quiet.abs()).abs()),
    ];
    all.into_iter().flatten().reduce(fs_spec::fmin)
}

/// Whether a run that did not stop by itself counts for `p`: how far what `p` reads can still move
/// ([`SLOWEST`]) does not carry it over its limit, from either side. That holds while the board stays
/// in its state; so a run that `passes` has no voltage that drifts far enough to switch something
/// soon ([`SWITCHES`], [`SOON`]). What broke a limit did break it. `Err`: the best value there is, and why it
/// is no result; `more`: [`Tone::remedy`].
pub fn settled(
    p: &Pass,
    e: &Outcome<'_>,
    get: Get<'_>,
    quiet: f64,
    passes: bool,
    more: &str,
) -> Result<(), String> {
    let l = &p.limits;
    let text = &p.signal.text;
    let unit = p.signal.unit();
    let say = |v: f64| fs_emi::analyze::eng_fmt(v, unit).trim().to_string();
    let moves = match e.value(&format!("pass.{}.moves", p.name)) {
        Some(Ok(v)) => v.re(),
        Some(Err(m)) => return Err(format!("{m}{more}")),
        None => {
            let n = doubt(&e.0.notices).unwrap_or("the run did not settle");
            return Err(format!("{n}{more}"));
        }
    };
    // (before the first wave has come through, all signals look at rest)
    if let Some(n) = e.0.notices.iter().find(|n| n.contains(DELAYED)) {
        return Err(format!("{n}{more}"));
    }
    let mean = get("mean").unwrap_or(f64::NAN);
    // the value closest to its limit so far
    let seen = [
        ("shift", Some((mean - quiet).abs()), l.shift),
        ("highest value", get("high"), l.max),
        ("lowest value", get("low"), l.min),
        ("peak", get("peak"), l.peak),
        ("mean", l.energy.map(|_| mean.abs()), None),
    ];
    let seen = (seen.iter())
        .filter_map(|&(k, v, l)| {
            let v = v?;
            Some((k, v, l.map_or(f64::INFINITY, |l| (v - l).abs())))
        })
        .reduce(|a, b| if b.2 < a.2 { b } else { a })
        .map_or(String::new(), |(k, v, _)| {
            format!(" ({k} so far {}{})", say(v), e.after())
        });
    // a number that is missing settles nothing
    let missing = quiet.is_nan() || (mean.is_nan() && (l.energy.or(l.shift)).is_some());
    if missing || !moves.is_finite() {
        return Err(format!(
            "{text}{seen} has not settled: it moves faster and faster until the end of the \
             run{more}"
        ));
    }
    let to = |x: Option<f64>, limit: Option<f64>| match (x, limit) {
        (Some(x), Some(l)) => (x - l).abs(),
        _ => f64::INFINITY,
    };
    let peak = get("peak");
    let off = match p.sample {
        Some(_) => sample::error(p, get, quiet).unwrap_or(f64::NAN),
        None => (mean - quiet).abs(),
    };
    let share = match (get("energy"), l.energy) {
        // the limit as a power: energy over the dwell time
        (Some(e), Some(l)) if e > 0.0 => (mean.abs() * (1.0 - l / e)).abs(),
        _ => f64::INFINITY,
    };
    let left = [
        to(Some(off), l.shift),
        to(get("high"), l.max),
        to(get("low"), l.min),
        to(peak, l.peak),
        share,
    ];
    if left.iter().any(|d| d.is_nan() || *d <= moves) {
        return Err(format!(
            "{text}{seen} is so close to its limit that the up to {} it can still move decide{more}",
            say(moves)
        ));
    }
    // the time outside moves more than the signal does when the signal just touches its limit
    if let (Some(t), true) = (get("outside"), l.outside_for > 0.0) {
        let edge = fs_spec::fmin(left[1], left[2]);
        let unsure = REST_OUTSIDE + moves / edge;
        if t.is_nan() || (t - l.outside_for).abs() <= unsure * fs_spec::fmax(t, l.outside_for) {
            return Err(format!(
                "{text}{seen} is outside its limits for so nearly the allowed time that the up to {} \
                 it can still move decide{more}",
                say(moves)
            ));
        }
    }
    if let Some((n, a)) = e.most("drifts.board.").filter(|_| passes) {
        let far = match a.is_finite() {
            true => format!(
                "it drifts and can move on by {} of its value within {SOON} times the run",
                percent_text(a)
            ),
            false => "it drifts faster and faster".into(),
        };
        return Err(format!(
            "{n} of the board has not settled: {far}, enough to switch something later; so {text}{seen} \
             is no pass yet{more}"
        ));
    }
    Ok(())
}

fn percent_text(a: f64) -> String {
    match a.is_finite() {
        true => format!("{} %", crate::tol::report::short(100.0 * a)),
        false => "an unknown part".into(),
    }
}

/// How far a voltage of this size can still move, in volts, when that is the part `go` of it. A drift that
/// gets faster has no end that can be told: it counts with the size of the voltage.
fn reach(size: f64, go: f64) -> f64 {
    size * if go.is_finite() { go } else { 1.0 }
}

/// A voltage that would have to move for longer than [`SOON`] runs to switch something: it leaves a
/// pass one, and the row of the pass names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Later {
    /// The part of its value it can still move by ([`SLOWEST`]).
    pub go: f64,
    pub text: String,
}

/// The run as the reader left it.
pub struct Outcome<'a>(pub &'a Record);

impl Outcome<'_> {
    fn value(&self, name: &str) -> Option<&Value> {
        super::run::value(self.0, name)
    }
    /// The value whose name begins with `key`, and the rest of that name.
    fn most(&self, key: &str) -> Option<(&str, f64)> {
        (self.0.points.first()?.values.iter())
            .find_map(|(n, v)| Some((n.strip_prefix(key)?, v.as_ref().ok()?.re())))
    }
    /// What still moves in the test's own network, in words.
    pub fn own(&self) -> Option<String> {
        let (n, a) = self.most("ahead.own.").filter(|a| a.1 > 0.0)?;
        Some(match a < 1.0 {
            true => format!("{n} can still move by {} of its value", percent_text(a)),
            false => format!("{n} is still far from its steady state"),
        })
    }
    /// The voltage of the board that would have most to go if it was slow ([`SLOWEST`]), from
    /// [`REST_BOARD`] on.
    pub fn slow(&self) -> Option<String> {
        let (n, a) = self.most("slow.board.")?;
        let moved = self.most("moved.board.").map_or(f64::NAN, |m| m.1);
        if !a.is_finite() {
            return Some(format!(
                "{n} has moved by {} of its value{}, faster and faster: a longer run would show where \
                 it ends (budget, or tail)",
                percent_text(moved),
                self.after()
            ));
        }
        Some(format!(
            "{n} has moved by {} of its value{}; if it is up to {SLOWEST} times slower than the run it can \
             still move by {}: a longer run would show it (budget, or tail)",
            percent_text(moved),
            self.after(),
            percent_text(a)
        ))
    }
    /// The voltage that drifts and could switch something, but not soon ([`Later`]). `tone`: of the
    /// run, for what shows more.
    pub fn later(&self, tone: &Tone) -> Option<Later> {
        let (n, go) = self.most("later.board.")?;
        let moved = self.most("later.moved.").map_or(f64::NAN, |m| m.1);
        let more = match self.most("later.count").map_or(1.0, |n| n.1) {
            n if n > 1.0 => format!(" (and {} more)", n - 1.0),
            _ => String::new(),
        };
        let far = match go.is_finite() {
            true => format!(
                "could move on by up to {} if it is up to {SLOWEST} times slower than the run",
                percent_text(go)
            ),
            false => "it gets faster".into(),
        };
        let longer = match tone.longest {
            Some(_) => "a longer tail".into(),
            None => format!("budget = {}", 4.0 * tone.budget),
        };
        Some(Later {
            go,
            text: format!(
                "{n}{more} of the board drifts: moved by {} of its value so far, {far}; {longer} shows it",
                percent_text(moved)
            ),
        })
    }
    fn after(&self) -> String {
        (self.most("tone.periods")).map_or(String::new(), |n| format!(" after {:.0} periods", n.1))
    }
    /// The way that gave the numbers of `p`, and for a `.tran` how long it ran and what is still
    /// to come at most.
    pub fn by(&self, p: &Pass) -> Option<String> {
        let Some((_, n)) = self.most("tone.periods") else {
            let order = self.0.set.iter().find(|s| s.0 == "emc_order")?;
            return Some(format!(".hb order {}", order.1));
        };
        Some(match self.value(&format!("pass.{}.moves", p.name)) {
            Some(Ok(v)) => format!(
                ".tran over {n:.0} periods, it can still move by up to {}",
                fs_emi::analyze::eng_fmt(v.re(), p.signal.unit()).trim()
            ),
            _ => format!(".tran, steady after {n:.0} periods"),
        })
    }
}

/// More harmonics would change what is read from the run.
pub fn coarse(notices: &[String]) -> bool {
    doubt(notices).is_some()
        || notices
            .iter()
            .any(|n| n.contains(".hb: lines above the order"))
}

// ---------------------------------------------------------------------------------------------
// frequencies

/// `freq = [...]`, one number, or `{ from, to, step = "1%" }`; without it `default` (from, to,
/// step as a ratio). Rising.
pub fn frequencies(e: Option<&Entry>, default: (f64, f64, f64)) -> Result<Vec<f64>, String> {
    let form = "freq: need { from = \"150k\", to = \"80meg\", step = \"1%\" } or a list of \
                frequencies";
    let (mut from, mut to, mut step) = default;
    if let Some(e) = e {
        match &e.value.data {
            Data::Table(t) => {
                for x in &t.0 {
                    match x.key.as_str() {
                        "from" => from = number(&x.value).ok_or(form)?,
                        "to" => to = number(&x.value).ok_or(form)?,
                        "step" => step = percent(&x.value.data).ok_or(form)?,
                        k => {
                            return Err(crate::study_file::unknown(k, ["from", "to", "step"]));
                        }
                    }
                }
            }
            d => {
                let mut v = match d {
                    Data::List(l) => l.iter().map(number).collect::<Option<Vec<f64>>>(),
                    _ => number(&e.value).map(|v| vec![v]),
                }
                .filter(|v| !v.is_empty() && v.iter().all(|f| *f > 0.0))
                .ok_or(form)?;
                v.sort_by(f64::total_cmp);
                v.dedup();
                return Ok(v);
            }
        }
    }
    if !(from > 0.0 && to >= from && (1e-4..=1.0).contains(&step)) {
        return Err(format!(
            "{form}; here from {from:e} to {to:e} Hz in steps of {} %",
            100.0 * step
        ));
    }
    let mut v = Vec::new();
    let mut k = 0;
    loop {
        // six digits, so that a list and a deck can be read
        let f = from * fs_libm::pow(1.0 + step, f64::from(k));
        let f: f64 = format!("{f:.5e}").parse().unwrap_or(f);
        if f >= to {
            break;
        }
        v.push(f);
        k += 1;
    }
    v.push(to);
    if v.len() > 20_000 {
        return Err(format!("freq: {} frequencies are too many", v.len()));
    }
    Ok(v)
}

/// `"1%"` or `0.01`.
fn percent(d: &Data) -> Option<f64> {
    match d {
        Data::Text(s) => Some(number_text(s.trim().strip_suffix('%')?)? / 100.0),
        Data::Num(v) => Some(*v),
        _ => None,
    }
}

/// `f` moved to a close n/4, n/8 or n/16 (or 1/n) of the clock of the board: only then do the tone and
/// the clock have a common period that a run can reach.
pub fn on_clock(f: f64, clock: f64) -> f64 {
    if f < clock / 16.0 {
        return clock / (clock / f).round();
    }
    // at least 4 positions of the tone against the clock, and no more than needed for 0.5 %
    let at = |q: f64| (q * f / clock).round() * clock / q;
    [4.0, 8.0]
        .map(at)
        .into_iter()
        .find(|x| (x - f).abs() <= 0.005 * f)
        .unwrap_or(at(16.0))
}

// ---------------------------------------------------------------------------------------------
// reading

/// Reads the criteria and the stress of the parts from a settled state.
#[derive(Debug)]
pub struct ToneWaves {
    pub passes: Vec<Pass>,
    /// Part, its current, its power.
    pub parts: Vec<(String, Signal, Signal)>,
    pub way: Way,
    pub dwell: f64,
    /// [`Tone::am`], [`Tone::clock`].
    pub am: bool,
    pub clock: Option<f64>,
    pub arrives: Arriving,
}

/// The signals of [`Arrives`].
#[derive(Debug, Default)]
pub struct Arriving {
    volts: Vec<Signal>,
    ampere: Vec<Signal>,
}

impl Arriving {
    pub fn new(a: Option<&Arrives>) -> Arriving {
        let Some(a) = a else {
            return Arriving::default();
        };
        let all = |l: &[String], f: &dyn Fn(&String) -> String| {
            l.iter().filter_map(|n| Signal::parse(&f(n)).ok()).collect()
        };
        Arriving {
            volts: all(&a.nodes, &|n| format!("V({n},{REF})")),
            ampere: all(&a.amps, &|n| format!("I({n})")),
        }
    }
    pub fn columns(&self) -> impl Iterator<Item = String> + '_ {
        (self.volts.iter().chain(&self.ampere)).flat_map(Signal::columns)
    }
    /// All lines together, for [`Arrives::check`]; nothing when one of them is not recorded. `of`:
    /// peak to peak, and the way up and down that a signal travels.
    pub fn values(&self, of: &dyn Fn(&Signal) -> Option<(f64, f64)>) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        for (l, name) in [(&self.volts, "volts"), (&self.ampere, "ampere")] {
            let Some(v) = l.iter().map(of).collect::<Option<Vec<_>>>() else {
                return Vec::new();
            };
            let (swing, way) = v.iter().fold((0.0, 0.0), |s, x| (s.0 + x.0, s.1 + x.1));
            if !v.is_empty() {
                out.push((format!("arrives.{name}"), Ok(Num::R(swing))));
                out.push((format!("arrives.{name}_way"), Ok(Num::R(way))));
            }
        }
        out
    }
}

/// A signal over whole periods.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stats {
    /// Share of the time outside the limits.
    share: f64,
    mean: f64,
    low: f64,
    high: f64,
}

/// `y` from `t[0]` to the end, against the `min` and `max` of `l`.
fn stats(t: &[f64], y: &[f64], l: &Criterion) -> Result<Stats, String> {
    let (Some(&a), Some(&b)) = (t.first(), t.last()) else {
        return Err("the run has no points".into());
    };
    stats_in(t, y, (a, b), l)
}

/// The curve from `a` to `b` alone, with a point at either end: a mean goes to the end of the curve,
/// and three windows that overlap say nothing about how it moves.
fn part(t: &[f64], y: &[f64], (a, b): Span) -> (Vec<f64>, Vec<f64>) {
    let at = |x: f64| {
        let n = t.partition_point(|t| *t < x).clamp(1, t.len() - 1);
        let (t0, t1) = (t[n - 1], t[n]);
        match (x - t0) / (t1 - t0) {
            u if u <= 0.0 => (t0, y[n - 1]),
            u if u >= 1.0 => (t1, y[n]),
            u => (x, y[n - 1] + u * (y[n] - y[n - 1])),
        }
    };
    let (first, last) = (at(a), at(b));
    let inner =
        (t.iter().copied().zip(y.iter().copied())).filter(|p| p.0 > first.0 && p.0 < last.0);
    std::iter::once(first).chain(inner).chain([last]).unzip()
}

/// `y` from `a` to `b`.
fn stats_in(t: &[f64], y: &[f64], (a, b): Span, l: &Criterion) -> Result<Stats, String> {
    if t.len() < 2 || y.len() != t.len() {
        return Err("the run has no points".into());
    }
    let (t, y) = part(t, y, (a, b));
    let any = l.min.is_none() && l.max.is_none();
    let c = Criterion {
        min: if any { Some(f64::MIN) } else { l.min },
        max: l.max,
        shift: Some(f64::MAX),
        ..Criterion::default()
    };
    let (a, b) = (t[0], t[t.len() - 1]);
    let r = criteria::read(&t, &y, Window { start: a, end: b }, &c)?;
    let of = |k: Kind| r.iter().find(|r| r.kind == k).map_or(f64::NAN, |r| r.value);
    let (low, high) = y.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |s, &y| {
        (fs_spec::fmin(s.0, y), fs_spec::fmax(s.1, y))
    });
    Ok(Stats {
        share: of(Kind::Outside) / (b - a),
        mean: of(Kind::Mean),
        low,
        high,
    })
}

/// The states of a signal over the modulation (one without).
struct Reading(Vec<Stats>);

impl Reading {
    fn average(&self, f: fn(&Stats) -> f64) -> f64 {
        self.0.iter().map(f).sum::<f64>() / self.0.len() as f64
    }
    fn low(&self, f: fn(&Stats) -> f64) -> f64 {
        self.0.iter().map(f).fold(f64::INFINITY, fs_spec::fmin)
    }
    fn high(&self, f: fn(&Stats) -> f64) -> f64 {
        self.0.iter().map(f).fold(f64::NEG_INFINITY, fs_spec::fmax)
    }
    fn peak(&self) -> f64 {
        fs_spec::fmax(self.high(|s| s.high).abs(), self.low(|s| s.low).abs())
    }
}

/// Gives the states of a signal with these limits.
type Read<'a> = &'a dyn Fn(&Signal, &Criterion) -> Result<Reading, String>;

/// A signal in every state of the modulation.
type Curves<'a> = &'a dyn Fn(&Signal) -> Result<Vec<Vec<f64>>, String>;

impl ToneWaves {
    /// `pass.NAME.alias` of the criteria that are sampled ([`sample::Sample::alias`]). `curves`: a signal over
    /// `t`, in every state of the modulation.
    fn alias(&self, set: &[Applied], t: &[f64], curves: Curves<'_>) -> Vec<(String, Value)> {
        let of = |p: &Pass, s: &sample::Sample| {
            let f = param(set, "emc_freq").ok_or("the run has no frequency")?;
            let end = t.last().copied().ok_or("the run has no points")?;
            let period = sample::period(f, self.clock);
            if end - t[0] < period * (1.0 - 1e-6) {
                return Err("the run is shorter than a common period of tone and clock".into());
            }
            let all = curves(&p.signal)?;
            if all.iter().flatten().any(|y| !y.is_finite()) {
                return Err(format!("{} is not a number", p.signal.text));
            }
            let all = all.into_iter().map(|y| {
                let (t, y) = part(t, &y, (end - period, end));
                s.alias(&t, &y, (f, period), self.am)
            });
            Ok(Num::R(all.fold(0.0, fs_spec::fmax)))
        };
        (self.passes.iter())
            .filter_map(|p| Some((format!("pass.{}.alias", p.name), of(p, p.sample.as_ref()?))))
            .collect()
    }

    fn values(&self, read: Read<'_>) -> Vec<(String, Value)> {
        let mut out: Vec<(String, Value)> = Vec::new();
        for p in &self.passes {
            let l = &p.limits;
            let mut put = |k: &str, v: Value| out.push((format!("pass.{}.{k}", p.name), v));
            let r = match read(&p.signal, l) {
                Ok(r) => r,
                Err(m) => {
                    put("error", Err(m));
                    continue;
                }
            };
            let mut num = |k: &str, v: f64| put(k, Ok(Num::R(v)));
            if l.min.is_some() || l.max.is_some() {
                num("outside", r.average(|s| s.share) * self.dwell);
            }
            num("mean", r.average(|s| s.mean));
            if r.0.len() > 1 {
                num("mean_low", r.low(|s| s.mean));
                num("mean_high", r.high(|s| s.mean));
            }
            if l.peak.is_some() {
                num("peak", r.peak());
            }
            if l.energy.is_some() {
                num("energy", r.average(|s| s.mean).abs() * self.dwell);
            }
            num("low", r.low(|s| s.low));
            num("high", r.high(|s| s.high));
        }
        let any = Criterion::default();
        for (n, i, p) in &self.parts {
            // a part whose current is not there is left out
            let (Ok(i), Ok(p)) = (read(i, &any), read(p, &any)) else {
                continue;
            };
            let mut num = |k: &str, v: f64| out.push((format!("stress.{n}.{k}"), Ok(Num::R(v))));
            num("peak", i.peak());
            // what a coil or a capacitor takes it gives back
            if n.starts_with(['r', 'd']) {
                num("energy", p.average(|s| s.mean).abs() * self.dwell);
            }
        }
        out.extend(self.arrives.values(&|s| {
            let r = read(s, &any).ok()?;
            let swing = r.high(|s| s.high) - r.low(|s| s.low);
            Some((swing, swing))
        }));
        out
    }
}

/// One number of a stretch.
type Pick = fn(&Stats) -> f64;

/// A stretch of time.
type Span = (f64, f64);

/// The time with the tone (from, to) and its frequency.
fn with_tone(set: &[Applied], t: &[f64]) -> Result<(f64, f64, f64), String> {
    let (Some(f), Some(&first), Some(&end)) = (param(set, "emc_freq"), t.first(), t.last()) else {
        return Err("the run has no frequency or no points".into());
    };
    let from = fs_spec::fmax(first, param(set, "emc_t0").unwrap_or(0.0));
    Ok((from, end, f))
}

/// The last quarter of the time with the tone, of whole periods.
fn quarter(set: &[Applied], t: &[f64]) -> Result<Span, String> {
    let (from, end, f) = with_tone(set, t)?;
    let n = ((end - from) * f / 4.0).floor();
    if n < 2.0 {
        return Err("the run ends before 8 periods of the tone".into());
    }
    Ok((end - n / f, end))
}

/// How far what `p` reads can still move ([`to_go`]), from its value in every period of the tone.
fn moves(
    p: &Pass,
    (set, clock): (&[Applied], Option<f64>),
    t: &[f64],
    col: Columns<'_>,
) -> Result<f64, String> {
    let y = p.signal.values(t.len(), col)?;
    let l = &p.limits;
    let (from, end, f) = with_tone(set, t)?;
    // the beat of the tone with the clock is no motion; a run too short to tell counts it as one
    let blocks =
        [1.0 / sample::period(f, clock), f].map(|f| (f, ((end - from) * f + 1e-6).floor()));
    let Some((f, n)) = blocks.into_iter().find(|x| x.1 >= MIN_BLOCKS as f64) else {
        return Err(format!(
            "the run ends before {MIN_BLOCKS} periods of the tone"
        ));
    };
    let any = Criterion::default();
    let all = (1..=n as usize).rev().map(|k| {
        let a = end - k as f64 / f;
        stats_in(t, &y, (fs_spec::fmax(a, t[0]), a + 1.0 / f), &any)
    });
    let all = all.collect::<Result<Vec<Stats>, String>>()?;
    let kinds: [(bool, Pick); 3] = [
        (l.shift.is_some() || l.energy.is_some(), |s| s.mean),
        (l.max.or(l.peak).is_some() || p.sample.is_some(), |s| s.high),
        (l.min.or(l.peak).is_some() || p.sample.is_some(), |s| s.low),
    ];
    let go = kinds.iter().filter(|k| k.0).map(|k| {
        let v: Vec<f64> = all.iter().map(k.1).collect();
        to_go(&v, v[v.len() - 1].abs(), SLOWEST, Faster::Unopposed).0
    });
    Ok(go.fold(0.0, fs_spec::fmax))
}

pub fn param(set: &[Applied], name: &str) -> Option<f64> {
    (set.iter().find(|a| a.slot.to_string() == name)).map(|a| a.value)
}

impl WaveReader for ToneWaves {
    fn columns(&self) -> Vec<String> {
        let own = self.passes.iter().flat_map(|p| p.signal.columns());
        let parts = self.parts.iter().flat_map(|p| p.2.columns());
        let mut v: Vec<String> = own.chain(parts).chain(self.arrives.columns()).collect();
        v.sort();
        v.dedup();
        v
    }

    fn lines(&self) -> bool {
        self.way.is_hb()
    }

    /// A run that stopped at its steady state has the periods that were kept. One that went
    /// to its end is read from its last quarter, over whole periods of the tone. The board without
    /// a disturbance may have no period at all: then the last half must not move.
    fn read(
        &self,
        set: &[Applied],
        t: &[f64],
        col: Columns<'_>,
        settled: bool,
    ) -> Vec<(String, Value)> {
        let one = |s: &Signal| Ok(vec![s.values(t.len(), col)?]);
        let end = t.last().copied().unwrap_or(0.0);
        let whole = !settled;
        let tone = param(set, "emc_level").is_some_and(|l| l > 0.0);
        let periods = (param(set, "emc_freq").filter(|_| tone))
            .map(|f| ((end - param(set, "emc_t0").unwrap_or(0.0)) * f).round())
            .map(|n| ("tone.periods".to_string(), Ok(Num::R(n))));
        if whole && tone {
            let mut v = self.values(&|s, l| {
                let y = s.values(t.len(), col)?;
                let w = quarter(set, t)?;
                Ok(Reading(vec![stats_in(t, &y, w, l)?]))
            });
            v.extend(periods);
            v.extend(self.alias(set, t, &one));
            return v;
        }
        let half = t.partition_point(|x| *x < 0.5 * end);
        let from = if whole { half } else { 0 };
        let mut v = self.values(&|s, l| {
            let y = s.values(t.len(), col)?;
            let (t, y) = (&t[from..], &y[from..]);
            let all = stats(t, y, l)?;
            if whole {
                let mid = t
                    .partition_point(|x| *x < 0.75 * end)
                    .max(1)
                    .min(t.len() - 1);
                let any = Criterion::default();
                let (a, b) = (
                    stats(&t[..=mid], &y[..=mid], &any)?,
                    stats(&t[mid - 1..], &y[mid - 1..], &any)?,
                );
                let most = fs_spec::fmax(all.low.abs(), all.high.abs());
                let of_value = 1e-3 * most + 1e-9;
                // what does not matter for the limit is no motion, what is a part of it is
                let allowed = room(l, all.mean).map_or(of_value, |r| {
                    fs_spec::fmax(REST * r, fs_spec::fmin(of_value, 0.1 * r))
                });
                if (a.mean - b.mean).abs() > allowed {
                    return Err(format!(
                        "{} still moves at the end of the run ({} to {}): a longer settle",
                        s.text,
                        crate::tol::report::short(a.mean),
                        crate::tol::report::short(b.mean)
                    ));
                }
            }
            Ok(Reading(vec![all]))
        });
        v.extend(periods);
        v.extend(self.alias(set, t, &one));
        v
    }

    /// `pass.NAME.moves`: how far what the criterion reads can still move, in the unit of its signal;
    /// `slow.board.SIGNAL` and `moved.board.SIGNAL`: the voltage of the board that can still move most and its
    /// motion so far, `drifts.board.SIGNAL`: one that can switch something soon ([`SWITCHES`], [`SOON`]);
    /// without such a one `later.board.SIGNAL`, `later.moved.SIGNAL` and `later.count`: of those that take longer
    /// the one that has moved most, its motion so far, and how many there are;
    /// `ahead.own.SIGNAL`: the node or coil current of the test's own network with most to go; all as a
    /// share of the value.
    fn unsettled(
        &self,
        set: &[Applied],
        ahead: &[(String, Ahead)],
        t: &[f64],
        col: Columns<'_>,
    ) -> Vec<(String, Value)> {
        // without the disturbance [`ToneWaves::read`] looks itself
        if param(set, "emc_level").is_none_or(|l| l <= 0.0) {
            return Vec::new();
        }
        let mut out: Vec<(String, Value)> = (self.passes.iter())
            .map(|p| {
                let v = moves(p, (set, self.clock), t, col).map(Num::R);
                (format!("pass.{}.moves", p.name), v)
            })
            .collect();
        // the plan refuses a deck with such names
        let (own, board): (Vec<_>, Vec<_>) =
            (ahead.iter()).partition(|a| a.0.to_ascii_lowercase().contains("emc_"));
        let mut board: Vec<_> = (board.into_iter())
            .filter(|a| a.0.starts_with(['V', 'v']))
            .collect();
        let largest = board.iter().fold(0.0, |m, a| fs_spec::fmax(m, a.1.size));
        // (a voltage that is a criterion's signal has its own limits)
        let read: Vec<String> = (self.passes.iter())
            .filter_map(|p| p.signal.single())
            .collect();
        board.retain(|a| !read.iter().any(|r| r.eq_ignore_ascii_case(&a.0)));
        let most = |l: &[&(String, Ahead)], of: &dyn Fn(&Ahead) -> f64| {
            (l.iter().copied().cloned()).reduce(|a, b| if of(&b.1) > of(&a.1) { b } else { a })
        };
        let mut put = |k: &str, n: &str, v: f64| out.push((format!("{k}.{n}"), Ok(Num::R(v))));
        let shown: Vec<_> = (board.iter().copied())
            .filter(|a| a.1.slow > REST_BOARD)
            .collect();
        let slow = |a: &Ahead| reach(a.size, a.slow);
        let soon = |a: &Ahead| reach(a.size, a.soon);
        if let Some((n, a)) = most(&shown, &slow) {
            put("slow.board", &n, a.slow);
            put("moved.board", &n, a.moved);
        }
        let far = |go: &dyn Fn(&Ahead) -> f64| -> Vec<_> {
            let most = REST_BOARD * largest;
            (board.iter().copied())
                .filter(|(_, a)| a.drifts && go(a) > SWITCHES && reach(a.size, go(a)) > most)
                .collect()
        };
        let later = far(&|a| a.slow);
        if let Some((n, a)) = most(&far(&|a| a.soon), &soon) {
            put("drifts.board", &n, a.soon);
        } else if let Some((n, a)) = most(&later, &|a| reach(a.size, a.moved)) {
            put("later.board", &n, a.slow);
            put("later.moved", &n, a.moved);
            put("later", "count", later.len() as f64);
        }
        if let Some((n, a)) = most(&own, &|a| a.slow) {
            put("ahead.own", &n, a.slow);
        }
        out
    }

    fn read_lines(&self, set: &[Applied], f: &[f64], col: Lines<'_>) -> Vec<(String, Value)> {
        let Some(f0) = param(set, "emc_freq") else {
            return vec![("error".into(), Err("the run has no frequency".into()))];
        };
        let grid = Grid::new(f, f0, self.way == Way::HbAm);
        // one period, closed
        let curves = |s: &Signal| {
            let bad = std::cell::RefCell::new(None);
            let y = s.values(grid.n * grid.m, &|c| {
                let z = col(c)?;
                if z.iter().any(|z| !(z.0.is_finite() && z.1.is_finite())) {
                    *bad.borrow_mut() = Some(format!("{c} is not available in .hb"));
                    return None;
                }
                Some(grid.wave(&z))
            });
            if let Some(m) = bad.into_inner() {
                return Err(m);
            }
            let closed = |y: &[f64]| y.iter().chain(&y[..1]).copied().collect();
            Ok(y?.chunks(grid.n).map(closed).collect::<Vec<Vec<f64>>>())
        };
        let axis = |step: f64| -> Vec<f64> { (0..=grid.n).map(|j| j as f64 * step).collect() };
        let t = axis(1.0);
        let mut out = self.values(&|s, l| {
            let all = curves(s)?.into_iter().map(|y| stats(&t, &y, l));
            all.collect::<Result<Vec<_>, _>>().map(Reading)
        });
        out.extend(self.alias(set, &axis(1.0 / (grid.n as f64 * f0)), &curves));
        out
    }
}

/// Samples over the period of the tone (`n`) and of the modulation (`m`).
struct Grid {
    /// Of every line: harmonic of the tone and of the modulation.
    k: Vec<(usize, i64)>,
    n: usize,
    m: usize,
    /// cos and sin of j/n and j/m turns.
    tone: Vec<(f64, f64)>,
    am: Vec<(f64, f64)>,
}

impl Grid {
    fn new(f: &[f64], f0: f64, am: bool) -> Grid {
        let k: Vec<(usize, i64)> = (f.iter())
            .map(|f| {
                let a = (f / f0).round();
                let b = if am {
                    ((f - a * f0) / AM_FREQ).round()
                } else {
                    0.0
                };
                (a as usize, b as i64)
            })
            .collect();
        let top = k.iter().map(|k| k.0).max().unwrap_or(1);
        // 16 points per period of the highest harmonic
        let n = (16 * top).next_power_of_two().clamp(256, 8192);
        let m = if am { 32 } else { 1 };
        let circle = |n: usize| -> Vec<(f64, f64)> {
            (0..n)
                .map(|j| {
                    let a = 2.0 * std::f64::consts::PI * j as f64 / n as f64;
                    (fs_libm::cos(a), fs_libm::sin(a))
                })
                .collect()
        };
        Grid {
            tone: circle(n),
            am: circle(m),
            k,
            n,
            m,
        }
    }

    /// The signal with the lines `z`, all samples of the tone for every state of the modulation.
    fn wave(&self, z: &[(f64, f64)]) -> Vec<f64> {
        let mut y = vec![0.0; self.n * self.m];
        for (m, y) in y.chunks_mut(self.n).enumerate() {
            for (&(k, b), &(re, im)) in self.k.iter().zip(z) {
                let (c, s) = self.am[(b * m as i64).rem_euclid(self.m as i64) as usize];
                let (re, im) = (re * c - im * s, re * s + im * c);
                for (j, y) in y.iter_mut().enumerate() {
                    let (c, s) = self.tone[(k * j) % self.n];
                    *y += re * c - im * s;
                }
            }
        }
        y
    }
}

// ---------------------------------------------------------------------------------------------
// two ways compared

/// One number of a criterion by both ways.
#[derive(Clone, Debug, PartialEq)]
pub struct Pair {
    pub pass: String,
    /// `mean`, `highest`, `lowest`, `energy`, `time outside`.
    pub what: &'static str,
    pub unit: &'static str,
    /// Change against the board without the disturbance.
    pub first: f64,
    pub second: f64,
}

impl Pair {
    /// How far the second is from the first, as a share of the larger one.
    pub fn apart(&self) -> f64 {
        let off = (self.second - self.first).abs();
        // what is no number is not the same as anything
        match off == 0.0 {
            true => 0.0,
            false => off / fs_spec::fmax(self.first.abs(), self.second.abs()),
        }
    }

    /// The first way is on the safe side: it goes further towards the limit.
    pub fn first_is_worse(&self) -> bool {
        match self.what {
            "highest" => self.second < self.first,
            "lowest" => self.second > self.first,
            _ => self.second.abs() < self.first.abs(),
        }
    }
}

/// A number of a run by its name behind `pass.NAME.`.
pub type Get<'a> = &'a dyn Fn(&str) -> Option<f64>;

/// The change of the numbers `p` is about, by two ways. What moves by less than 1 % of the way to
/// the limit is left out: there is nothing to compare. `None`: a number that `p` is judged by is
/// missing, so the two cannot be compared at all.
pub fn pairs(p: &Pass, first: Get<'_>, second: Get<'_>, quiet: f64) -> Option<Vec<Pair>> {
    let l = &p.limits;
    let far = |get: Get<'_>| {
        if p.sample.is_some() {
            return Some(quiet + sample::error(p, get, quiet)?);
        }
        let (a, b) = (
            get("mean_low").or_else(|| get("mean"))?,
            get("mean_high").or_else(|| get("mean"))?,
        );
        Some(farther(a, b, quiet))
    };
    let mut out = Vec::new();
    let unit = p.signal.unit();
    let mut put = |what, (unit, base), a: Option<f64>, b: Option<f64>, room: Option<f64>| {
        let Some(room) = room else {
            return Some(());
        };
        let pair = Pair {
            pass: p.name.clone(),
            what,
            unit,
            first: a? - base,
            second: b? - base,
        };
        let small = |x: f64| x.abs() <= 0.01 * room.abs();
        if !(small(pair.first) && small(pair.second)) {
            out.push(pair);
        }
        Some(())
    };
    let own = (unit, quiet);
    put("mean", own, far(first), far(second), l.shift)?;
    let high = l.max.or(l.peak).map(|m| m - quiet);
    let low = l.min.or(l.peak.map(|p| -p)).map(|m| m - quiet);
    put("highest", own, first("high"), second("high"), high)?;
    put("lowest", own, first("low"), second("low"), low)?;
    // these two are sizes, not changes
    put(
        "energy",
        ("J", 0.0),
        first("energy"),
        second("energy"),
        l.energy,
    )?;
    let time = Some(l.outside_for).filter(|t| *t > 0.0);
    put(
        "time outside",
        ("s", 0.0),
        first("outside"),
        second("outside"),
        time,
    )?;
    Some(out)
}

/// Of two values the one farther from `from`.
pub fn farther(a: f64, b: f64, from: f64) -> f64 {
    if (a - from).abs() > (b - from).abs() {
        a
    } else {
        b
    }
}

/// The text of a `.hb` refusal without the parts everybody knows.
pub fn why_not(reason: &str) -> String {
    // a deck that is refused as a whole: one finding per line
    if let Some((_, l)) = (reason.split_once("declined:\n")).filter(|x| !x.1.contains("declined: "))
    {
        let l: Vec<&str> = l.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        return format!("it declines the deck: {}", l.join("; "));
    }
    let r = reason.rsplit("declined: ").next().unwrap_or(reason);
    let r = r.split("; use .tran").next().unwrap_or(r);
    let r = r.split(": use .tran").next().unwrap_or(r);
    if r.ends_with(NO_COLUMN) {
        return r.into();
    }
    r.trim().trim_end_matches('.').into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::study_file::Node;

    fn entry(data: Data) -> Entry {
        Entry {
            key: "freq".into(),
            line: 0,
            value: Node { line: 0, data },
        }
    }

    #[test]
    fn a_refusal_keeps_its_reason() {
        let one = ".hb declined: cannot take s1: a switch keeps its state; use .tran ... steady";
        assert_eq!(why_not(one), "cannot take s1: a switch keeps its state");
        let hb = "declined:\n  fs:hb:unsupported: run declined: .hb: cannot take i1; use .tran ... steady";
        assert_eq!(why_not(hb), ".hb: cannot take i1");
        let deck = "declined:\n  lt:ic:branch: only node voltages (i(l1))\n  b: c\n";
        assert_eq!(
            why_not(deck),
            "it declines the deck: lt:ic:branch: only node voltages (i(l1)); b: c"
        );
    }

    /// A run of `.tran ... steady` that went to its end, with these values.
    fn endless_run(values: &[(&str, f64)]) -> Record {
        let line = format!(
            "{{\"run\":1,\"kind\":\"x\",\"status\":\"ok\",\"set\":[],\"points\":[{{\"values\":[{}]}}],\"notices\":[\"no early stop\"]}}",
            (values
                .iter()
                .map(|(n, v)| match v.is_finite() {
                    true => format!("[\"{n}\",{v:e}]"),
                    false => format!("[\"{n}\",\"inf\"]"),
                })
                .collect::<Vec<_>>())
            .join(",")
        );
        Record::from_line(&line).unwrap()
    }

    /// What an exponential with a time constant of 1 still has to go, from a run that ends after 3 of
    /// them: the mean of the last window, from t1 to t2, is above rest by (e^-t1 - e^-t2) / (t2 - t1),
    /// its lowest value by e^-t2. Overlapping windows said 25 % less.
    #[test]
    fn what_a_slow_signal_still_has_to_go() {
        let exp = fs_libm::exp;
        let t: Vec<f64> = (0..=3001).map(|i| f64::from(i) * 3.0 / 3001.0).collect();
        let y: Vec<f64> = t.iter().map(|t| 2.0 + exp(-t)).collect();
        let set = |n: &str, value: f64| Applied {
            slot: fs_front::vary::Slot::Param(n.into()),
            value,
        };
        let set = [set("emc_freq", 8.0), set("emc_t0", 0.0)];
        let of = |limits: Criterion| {
            let p = Pass {
                name: "a".into(),
                signal: Signal::parse("V(a)").unwrap(),
                limits,
                sample: None,
            };
            moves(&p, (&set, None), &t, &|_| Some(y.clone())).unwrap()
        };
        // 24 periods, what is left after the last quarter: no less, and not much more
        let near = |go: f64, left: f64| go > 0.99 * left && go < 1.5 * left;
        let mean = |d: f64| (exp(-3.0 + d) - exp(-3.0)) / d;
        let shift = of(Criterion {
            shift: Some(1.0),
            ..Criterion::default()
        });
        assert!(near(shift, mean(0.75)), "{shift}");
        let min = of(Criterion {
            min: Some(1.0),
            ..Criterion::default()
        });
        assert!(near(min, mean(0.75)), "{min}");
        // a window has its own mean, also between two points
        let s = stats_in(
            &[0.0, 1.0, 3.0],
            &[0.0, 1.0, 3.0],
            (0.5, 2.0),
            &Criterion::default(),
        );
        let s = s.unwrap();
        assert!(
            (s.mean - 1.25).abs() < 1e-12 && (s.low, s.high) == (0.5, 2.0),
            "{s:?}"
        );
    }

    /// A run that jumped and did not stay begins after the jump, like a settled one: it is read
    /// from its last quarter all the same.
    #[test]
    fn rows_that_begin_late_are_not_settled() {
        let t: Vec<f64> = (0..=4000).map(|i| 1.0 + f64::from(i) * 1e-3).collect();
        let set = [("emc_level", 1.0), ("emc_freq", 8.0), ("emc_t0", 0.0)].map(|(n, value)| {
            let slot = fs_front::vary::Slot::Param(n.into());
            Applied { slot, value }
        });
        let r = ToneWaves {
            passes: vec![Pass {
                name: "a".into(),
                signal: Signal::parse("V(a)").unwrap(),
                limits: Criterion::default(),
                sample: None,
            }],
            parts: Vec::new(),
            way: Way::Steady,
            dwell: 1.0,
            am: false,
            clock: None,
            arrives: Arriving::default(),
        };
        let mean = |settled| {
            let v = r.read(&set, &t, &|_| Some(t.clone()), settled);
            let (_, m) = v.into_iter().find(|v| v.0 == "pass.a.mean").unwrap();
            m.unwrap().re()
        };
        assert!((mean(true) - 3.0).abs() < 1e-9 && (mean(false) - 4.5).abs() < 1e-9);
    }

    /// Two solutions agree only where every number that decides is compared, and the held
    /// peak is on the safe side only when it goes further towards the limit.
    #[test]
    fn two_ways_compared() {
        let pass = |limits: Criterion| Pass {
            name: "a".into(),
            signal: Signal::parse("V(a)*I(R1)").unwrap(),
            limits,
            sample: None,
        };
        let energy = pass(Criterion {
            energy: Some(1e-3),
            ..Criterion::default()
        });
        let one = |v: f64| move |k: &str| (k == "energy").then_some(v);
        let l = pairs(&energy, &one(0.9e-3), &one(0.6e-3), 0.0).unwrap();
        assert_eq!((l.len(), l[0].what, l[0].unit), (1, "energy", "J"));
        assert!((l[0].apart() - 1.0 / 3.0).abs() < 1e-12);
        assert_eq!(pairs(&energy, &one(1e-6), &one(2e-6), 0.0), Some(vec![]));
        assert_eq!(pairs(&energy, &one(1e-6), &|_| None, 0.0), None);
        let l = pairs(&energy, &one(1e-6), &one(f64::NAN), 0.0).unwrap();
        assert!(l.iter().any(|x| x.apart().is_nan()));
        let time = pass(Criterion {
            max: Some(1.0),
            outside_for: 1e-3,
            ..Criterion::default()
        });
        let one = |v: f64| {
            move |k: &str| match k {
                "outside" => Some(v),
                "high" => Some(2.0),
                _ => None,
            }
        };
        let l = pairs(&time, &one(0.9e-3), &one(1.1e-3), 0.0).unwrap();
        assert_eq!((l.len(), l[1].what, l[1].unit), (2, "time outside", "s"));
        let of = |what, first, second| {
            Pair {
                pass: "a".into(),
                what,
                unit: "V",
                first,
                second,
            }
            .first_is_worse()
        };
        assert!(!of("highest", -0.5, 0.4) && of("highest", 0.5, 0.4) && of("highest", 0.5, -3.0));
        assert!(!of("lowest", 0.5, -0.4) && of("lowest", -0.5, -0.4));
        assert!(of("mean", -0.5, 0.4) && !of("mean", 0.4, 0.5));
    }

    #[test]
    fn what_counts_without_an_early_stop() {
        let p = Pass {
            name: "a".into(),
            signal: Signal::parse("V(a)").unwrap(),
            limits: Criterion {
                max: Some(3.0),
                ..Criterion::default()
            },
            sample: None,
        };
        // at rest 2 V: 1 V to the limit
        let of = |moves: f64, high: f64, drifts: bool| {
            let mut v = vec![
                ("pass.a.moves", moves),
                ("ahead.own.i(xemc_rf.lk)", 9.0),
                ("tone.periods", 100.0),
            ];
            v.extend(drifts.then_some(("drifts.board.V(b)", 0.3)));
            let e = endless_run(&v);
            let get = |k: &str| (k == "high").then_some(high);
            settled(&p, &Outcome(&e), &get, 2.0, high < 3.0, "")
        };
        // what can still come does not reach the limit, from below and from above; then it does
        for (moves, high) in [(0.005, 2.5), (0.005, 3.5), (0.4, 2.5), (0.4, 3.5)] {
            assert_eq!(of(moves, high, false), Ok(()));
        }
        for high in [2.5, 3.5] {
            let why = of(0.6, high, false).unwrap_err();
            let seen = format!("V(a) (highest value so far {high} V after 100 periods)");
            assert!(why.contains(&seen) && why.contains("up to 600 mV"), "{why}");
        }
        let grows = of(f64::INFINITY, 2.5, false).unwrap_err();
        assert!(
            grows.contains("has not settled: it moves faster"),
            "{grows}"
        );
        // a voltage that can switch something later: no pass, but what failed did fail
        let why = of(0.0, 2.5, true).unwrap_err();
        assert!(
            why.contains("V(b) of the board") && why.contains("30 %"),
            "{why}"
        );
        assert_eq!(of(0.0, 3.5, true), Ok(()));
        // on both sides of the limit
        for high in [2.997, 3.003] {
            assert!(
                of(0.005, high, false)
                    .unwrap_err()
                    .contains("so close to its limit")
            );
        }
        // a drift that gets faster: with the voltage's own size, and said in words
        assert_eq!(reach(2.0, 0.5), 1.0);
        assert_eq!(reach(4e-5, f64::INFINITY), 4e-5);
        let e = endless_run(&[
            ("slow.board.V(b)", f64::INFINITY),
            ("moved.board.V(b)", 0.01),
        ]);
        let line = Outcome(&e).slow().unwrap();
        assert!(
            line.contains("moved by 1 % of its value, faster and faster"),
            "{line}"
        );
        // one that takes longer leaves the pass
        let e = endless_run(&[
            ("pass.a.moves", 0.0),
            ("later.board.V(b)", 0.25),
            ("later.moved.V(b)", 0.002),
        ]);
        let get = |k: &str| (k == "high").then_some(2.5);
        assert_eq!(settled(&p, &Outcome(&e), &get, 2.0, true, ""), Ok(()));
        // the time outside, 1 ms allowed; half a volt beyond the limit
        let mut q = p.clone();
        q.limits.outside_for = 1e-3;
        let e = endless_run(&[("pass.a.moves", 0.005)]);
        let of = |t: f64| {
            let get = |k: &str| match k {
                "high" => Some(3.5),
                "outside" => Some(t),
                _ => None,
            };
            settled(&q, &Outcome(&e), &get, 2.0, false, "")
        };
        assert!(of(0.0).is_ok() && of(0.9e-3).is_ok() && of(1.1e-3).is_ok());
        for t in [0.96e-3, 1.04e-3, f64::NAN] {
            assert!(
                of(t).unwrap_err().contains("nearly the allowed time"),
                "{t}"
            );
        }
        // a mean that is missing, or no quiet run to compare with
        q.limits = Criterion {
            shift: Some(1.0),
            ..Criterion::default()
        };
        assert!(settled(&q, &Outcome(&e), &|_| Some(2.1), 2.0, true, "").is_ok());
        assert!(settled(&q, &Outcome(&e), &|_| None, 2.0, true, "").is_err());
        assert!(settled(&q, &Outcome(&e), &|_| Some(2.1), f64::NAN, true, "").is_err());
        // an engine that says nothing about the motion
        let e = endless_run(&[]);
        let r = settled(&p, &Outcome(&e), &|_| None, 2.0, true, "");
        assert!(r.unwrap_err().contains("no early stop"));
    }

    #[test]
    fn lists_of_frequencies() {
        let all = frequencies(None, (150e3, 80e6, 0.01)).unwrap();
        assert_eq!((all[0], all[all.len() - 1]), (150e3, 80e6));
        // ln(80e6 / 150e3) / ln 1.01 = 631.1
        assert_eq!(all.len(), 633);
        assert!(
            all.windows(2)
                .all(|w| w[1] > w[0] && w[1] <= w[0] * 1.01002)
        );
        let one = entry(Data::Text("27meg".into()));
        assert_eq!(frequencies(Some(&one), (1.0, 2.0, 0.1)), Ok(vec![27e6]));
        for bad in [Data::Int(0), Data::Text("x".into()), Data::List(Vec::new())] {
            assert!(frequencies(Some(&entry(bad)), (1.0, 2.0, 0.1)).is_err());
        }
        assert!(frequencies(None, (2.0, 1.0, 0.1)).is_err());
    }

    #[test]
    fn frequencies_on_the_clock() {
        assert_eq!(on_clock(27.12e6, 500e3), 27.125e6);
        assert_eq!(on_clock(150e3, 500e3), 156.25e3);
        // 1/n below a sixteenth
        assert_eq!(on_clock(10e3, 500e3), 10e3);
        assert_eq!(on_clock(10.1e3, 500e3), 10e3);
    }

    #[test]
    fn a_wave_from_its_lines() {
        // 1 + 2 cos + 0.5 sin of the 2nd harmonic
        let g = Grid::new(&[0.0, 1e6, 2e6], 1e6, false);
        let y = g.wave(&[(1.0, 0.0), (2.0, 0.0), (0.0, -0.5)]);
        for (j, y) in y.iter().enumerate() {
            let a = 2.0 * std::f64::consts::PI * j as f64 / g.n as f64;
            let want = 1.0 + 2.0 * fs_libm::cos(a) + 0.5 * fs_libm::sin(2.0 * a);
            assert!((y - want).abs() < 1e-12, "{j}");
        }
        // 80 % AM: the envelope runs from 0.2 to 1.8
        let f = [1e6 - 1e3, 1e6, 1e6 + 1e3];
        let g = Grid::new(&f, 1e6, true);
        // sin wc t = -j, cos(wc - wm) t = 1, -cos(wc + wm) t = -1
        let y = g.wave(&[(0.4, 0.0), (0.0, -1.0), (-0.4, 0.0)]);
        let peaks: Vec<f64> = (y.chunks(g.n))
            .map(|y| y.iter().copied().fold(0.0, fs_spec::fmax))
            .collect();
        let (lo, hi) = (
            peaks.iter().copied().fold(9.0, fs_spec::fmin),
            peaks.iter().copied().fold(0.0, fs_spec::fmax),
        );
        assert!(
            (lo - 0.2).abs() < 1e-3 && (hi - 1.8).abs() < 1e-3,
            "{lo} {hi}"
        );
    }

    #[test]
    fn share_mean_and_extremes() {
        let t: Vec<f64> = (0..=4).map(f64::from).collect();
        let top = Criterion {
            max: Some(0.5),
            ..Criterion::default()
        };
        let s = stats(&t, &[0.0, 1.0, 0.0, -1.0, 0.0], &top).unwrap();
        assert_eq!((s.share, s.mean, s.low, s.high), (0.25, 0.0, -1.0, 1.0));
        assert!(stats(&t, &[0.0, f64::NAN, 0.0, 0.0, 0.0], &top).is_err());
    }
}
