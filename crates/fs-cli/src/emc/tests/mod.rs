//! The kinds of tests. Each is one file here and one line in [`ALL`]; it says which circuits a
//! test at a port needs ([`Setup`]), and the runner does everything else.

use std::fmt::Debug;
use std::sync::Arc;

use fs_front::typed::rewire::Top;

use super::measured::Level;
use super::plan::{Plan, Port, Test};
use super::report::{Changes, Row};
use super::spectrum::Spectrum;
use super::tone::Tone;
use crate::cli;
use crate::emcnet::Net;

pub mod burst;
mod cable;
pub mod curves;
mod dips;
pub mod emission;
mod esd;
mod flicker;
mod harmonics;
pub mod hfield;
mod keys;
mod loops;
mod lowfreq;
mod own;
mod power;
mod radiated;
mod radiated_rf;
pub mod rf;
pub mod scan;
mod settled;
mod surge;
pub mod touch;
pub mod turn;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Emission,
    Immunity,
}

/// What a result of this kind can claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// For the circuit as modelled.
    Circuit,
    /// For the coupling the user gave.
    Coupling,
    /// Never PASS or FAIL.
    Estimate,
}

impl Verdict {
    pub fn name(self) -> &'static str {
        match self {
            Verdict::Circuit => "circuit",
            Verdict::Coupling => "coupling",
            Verdict::Estimate => "estimate",
        }
    }
}

#[derive(Debug)]
pub struct Info {
    /// `type` in the plan.
    pub name: &'static str,
    pub group: Group,
    pub verdict: Verdict,
    /// Of the level.
    pub unit: &'static str,
    /// With its edition; empty: none.
    pub standard: &'static str,
    pub summary: &'static str,
    /// Keys of `[test.NAME]` that only this kind has.
    pub keys: &'static [&'static str],
}

/// What a kind of test sees.
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    pub plan: &'a Plan,
    pub port: &'a Port,
    pub test: &'a Test,
    /// The deck of the board.
    pub top: &'a Top,
    /// What repeats on it.
    pub clocks: &'a [turn::Clock],
}

/// Why there are no circuits.
#[derive(Clone, Debug, PartialEq)]
pub enum Refuse {
    /// The plan is wrong or lacks something: nothing runs.
    Plan(String),
    /// This version cannot do it: NOT RUN.
    NotYet(String),
}

/// One circuit of a test at a port, for all its levels, polarities, phases and frequencies.
#[derive(Clone, Debug)]
pub struct Setup {
    /// What differs from the other circuits of the test; empty when it is the only one.
    pub name: String,
    /// Cards to add. They may use the parameters `emc_level` (0: no disturbance), `emc_sign`,
    /// `emc_t0` and with [`Setup::freqs`] `emc_freq`.
    pub cards: Vec<String>,
    /// The parts outside the board move to the nodes `WIRE_emc`; the cards connect the two sides.
    pub split: bool,
    /// The return passes the network too: its outer side is `emc_ret`.
    pub split_return: bool,
    /// The ground plane `emc_ref` is used.
    pub plane: bool,
    /// From `emc_t0` to the end of the disturbance, s.
    pub length: f64,
    /// It goes on to the end of the run, as in the laboratory for much longer than that.
    pub lasts: bool,
    /// Without a wish of the plan. Empty: one run without that axis.
    pub signs: Vec<f64>,
    pub phases: Vec<f64>,
    /// The phases against what repeats on the board, where a run does not have them all.
    pub turns: Vec<turn::Turn>,
    /// They are those of a clock: the runs have the time before the disturbance in common
    /// ([`crate::study::Settled`]).
    pub clocked: bool,
    pub freqs: Vec<f64>,
    /// Those of them that are resonances and no choice of the plan or the standard.
    pub added: Vec<f64>,
    pub max_step: Option<f64>,
    /// The same for the finer run of a pulse ([`super::finer`]) only.
    pub fine_step: Option<f64>,
    pub reader: Reader,
    /// Parts that get another node, so that a card can stand in series with them.
    pub series: Vec<Series>,
    /// Printed with the result.
    pub notes: Vec<String>,
    /// Where the disturbance enters the board, to see whether it does.
    pub arrives: Option<Arrives>,
    /// The nodes that the disturbance acts on; empty: all lines of the port.
    pub into: Vec<String>,
}

/// The lines between the network of a common-mode test and the board. When neither the voltage
/// against the ground plane nor the current into the board reaches [`ARRIVES`] of what the
/// calibration has, something beside the board has taken the disturbance, and a pass would say
/// nothing.
#[derive(Clone, Debug, PartialEq)]
pub struct Arrives {
    /// The nodes at the network.
    pub nodes: Vec<String>,
    /// The 0 V sources from there to the board.
    pub amps: Vec<String>,
    /// Voltage (V) and current (A), peak to peak, of the calibration for a level of 1.
    pub volts: f64,
    pub ampere: f64,
}

/// See [`Arrives`].
pub const ARRIVES: f64 = 0.01;

impl Arrives {
    /// `Err`: next to nothing arrives. `with`, `quiet`: what [`super::tone::Arriving`] reads with and
    /// without the disturbance, by its name. The board's own voltages (the mains) are in both, and a
    /// pulse can hide below their peak, but not in the way they travel.
    pub fn check(
        &self,
        level: f64,
        with: &dyn Fn(&str) -> Option<f64>,
        quiet: &dyn Fn(&str) -> Option<f64>,
    ) -> Result<(), String> {
        let moved = |k: &str| with(k).map(|x| (x - quiet(k).unwrap_or(0.0)).abs());
        let [Some(v), Some(i), Some(vt), Some(it)] =
            ["volts", "ampere", "volts_way", "ampere_way"].map(moved)
        else {
            return Ok(());
        };
        let least = ARRIVES * level;
        if fs_spec::fmax(v, vt) < least * self.volts && fs_spec::fmax(i, it) < least * self.ampere {
            let eng = |v, u| fs_emi::analyze::eng_fmt(v, u).trim().to_string();
            return Err(format!(
                "next to nothing of the disturbance arrives at the board ({} and {} on its lines, \
                 the calibration has {} and {}): something outside or the ground plane takes it",
                eng(v, "V"),
                eng(i, "A"),
                eng(level * self.volts, "V"),
                eng(level * self.ampere, "A")
            ));
        }
        Ok(())
    }
}

/// One end of a part of the board moves from `node` to the new node `to`.
#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub part: String,
    pub node: String,
    pub to: String,
}

impl Default for Setup {
    /// No cards, nothing moved, judged by the plan's criteria.
    fn default() -> Setup {
        Setup {
            name: String::new(),
            cards: Vec::new(),
            split: false,
            split_return: false,
            plane: false,
            length: 0.0,
            lasts: false,
            signs: Vec::new(),
            phases: Vec::new(),
            turns: Vec::new(),
            clocked: false,
            freqs: Vec::new(),
            added: Vec::new(),
            max_step: None,
            fine_step: None,
            reader: Reader::Pass,
            series: Vec::new(),
            notes: Vec::new(),
            arrives: None,
            into: Vec::new(),
        }
    }
}

/// Who reads the waveforms.
#[derive(Clone, Debug)]
pub enum Reader {
    /// The criteria of the plan.
    Pass,
    Own(Arc<dyn OwnReader>),
    /// The criteria of the plan, in the settled state under a continuous tone: its source and
    /// analysis are written by the runner ([`Setup::length`] does not count).
    Tone(Tone),
}

/// The reading of a test that is not judged by the plan's criteria (emission, estimates).
pub trait OwnReader: Send + Sync + Debug {
    /// Signals as in `[pass.NAME]`, `V(emc_rx)`.
    fn signals(&self) -> Vec<String>;
    /// Numbers of a run, with their names: they go to the journal.
    fn read(&self, t: &[f64], y: &[Vec<f64>]) -> Result<Vec<(String, f64)>, String>;
    /// The rows of the report from these numbers.
    fn rows(&self, values: &[(String, f64)]) -> Vec<Row>;
    /// Only the worst row of every quantity over all the runs is shown.
    fn worst_only(&self) -> bool {
        false
    }
    /// What a variant changes, from the numbers of the run without and with it.
    fn changes(&self, _base: &[(String, f64)], _with: &[(String, f64)]) -> Changes {
        Changes::default()
    }
    /// For `--explain`: the highest reading within one receiver bandwidth of a frequency, or the
    /// one with the smallest margin. `line`: only this one.
    fn spot(
        &self,
        _t: &[f64],
        _y: &[Vec<f64>],
        _near: Option<f64>,
        _line: Option<&str>,
    ) -> Result<Spot, String> {
        Err("--explain is for conducted-emission".into())
    }
    /// For `--check-parts`: what is read, against which limits.
    fn as_scan(&self) -> Option<&scan::Scan> {
        None
    }
    /// For a measurement: the unit of [`OwnReader::levels`].
    fn levels_unit(&self) -> Option<&'static str> {
        None
    }
    fn levels(&self, _t: &[f64], _y: &[Vec<f64>]) -> Result<Vec<Level>, String> {
        Ok(Vec::new())
    }
    /// For the page: spectra of the same waveforms.
    fn spectra(&self, _t: &[f64], _y: &[Vec<f64>]) -> Vec<Spectrum> {
        Vec::new()
    }
}

/// One reading of an emission test ([`OwnReader::spot`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    /// The line of the port, and what is read there.
    pub line: String,
    pub signal: String,
    /// Added to the level of the signal (dB).
    pub add: f64,
    /// The signals of the two lines with a common and a differential mode.
    pub pair: Option<[String; 2]>,
    /// A multiple of the repeat rate (Hz), or the peak when `several`.
    pub freq: f64,
    /// Quasi-peak, its limit and that of the average (`unit`).
    pub reading: f64,
    pub limit: f64,
    pub average_limit: Option<f64>,
    pub unit: &'static str,
    /// Seconds after which the disturbance repeats.
    pub period: f64,
    /// The bandwidth of the receiver, when it takes in more than one line of the spectrum.
    pub several: Option<f64>,
}

/// Kinds that need a voltage between the wires of the port and their return.
pub const BETWEEN: [&str; 5] = [
    "dips",
    "dc-dips",
    "flicker",
    "harmonics",
    "differential-mode",
];

pub trait TestType: Sync {
    fn info(&self) -> &'static Info;
    /// The levels of the standard for this kind of port, as (number, level).
    fn levels(&self, _port: &Port) -> &'static [(u64, f64)] {
        &[]
    }
    /// The same when it depends on the keys of the test too.
    fn levels_of(&self, port: &Port, _test: &Test) -> Vec<(u64, f64)> {
        self.levels(port).to_vec()
    }
    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse>;
}

/// Every kind there is.
pub const ALL: &[&dyn TestType] = &[
    &burst::Burst,
    &esd::Esd,
    &esd::EsdAir,
    &esd::EsdPlane,
    &surge::Surge,
    &surge::RingWave,
    &surge::DampedOscillation,
    &dips::Dips,
    &dips::DcDips,
    &hfield::MagneticField,
    &hfield::ImpulseField,
    &emission::Emission,
    &power::Power,
    &radiated::Radiated,
    &harmonics::Harmonics,
    &flicker::Flicker,
    &touch::Touch,
    &rf::ConductedRf,
    &radiated_rf::RadiatedRf,
    &lowfreq::CommonMode,
    &lowfreq::DifferentialMode,
    &own::Own,
];

/// Kinds that are planned: a plan may name them, they are NOT RUN.
pub const PLANNED: &[&str] = &[
    "vehicle-emission",
    "vehicle-pulses",
    "vehicle-bci",
    "vehicle-antenna",
];

/// Standards that are not covered, and why.
const REFUSED: &[(&str, &str)] = &[
    ("3-11", "flicker of equipment above 16 A"),
    ("3-12", "harmonics of equipment above 16 A"),
    ("4-10", "damped oscillatory magnetic field"),
    ("4-13", "harmonics on the mains"),
    ("4-14", "voltage fluctuations"),
    ("4-17", "ripple on a DC supply"),
    ("4-27", "unbalance of three phases"),
    ("4-28", "changes of the mains frequency"),
    ("4-34", "dips of equipment above 16 A"),
    ("4-39", "fields close to the equipment"),
];

/// The cards of a network or generator of [`crate::emcnet`]: its subcircuit, under a name of its
/// own (the deck may have the library's file already), and `Xemc_{inst}`. A number in it that
/// nobody has compared with the standard yet goes to the notes of the result.
fn place(
    net: &Net,
    inst: &str,
    nodes: &[String],
    args: &str,
    cards: &mut Vec<String>,
    notes: &mut Vec<String>,
) {
    assert_eq!(nodes.len(), net.pins.len(), "{}", net.name);
    let own = |s: String, w: &str| {
        s.replacen(
            &format!("{w} {}", net.name),
            &format!("{w} emc_{}", net.name),
            1,
        )
    };
    let text = own(own(net.subckt(), ".subckt"), ".ends");
    // several of one kind share the subcircuit
    let text = text.trim_end().to_string();
    if !cards.contains(&text) {
        cards.push(text);
    }
    let x = format!("Xemc_{inst} {} emc_{} {args}", nodes.join(" "), net.name);
    cards.push(x.trim_end().into());
    for u in net.open() {
        let n = u.say();
        if !notes.contains(&n) {
            notes.push(n);
        }
    }
}

/// The largest time step while the pulse of `source` lasts: a twelfth of its front. The steps of a run grow
/// with its length, and the peak would fall between two of them. A sine of no volts, half a
/// period as long as the front, does it, and the rest of the run keeps its own steps.
fn steps(source: &Net, cards: &mut Vec<String>) {
    let front = source.front();
    if front > 0.0 {
        let rate = 0.5 / front;
        cards.push(format!(
            "Vemc_steps emc_steps 0 SIN(0 0 {rate:e} {{emc_t0}} 0 0 {:e})",
            (source.duration() * rate).ceil()
        ));
        cards.push("Remc_steps emc_steps 0 1k".into());
    }
}

pub fn find(name: &str) -> Option<&'static dyn TestType> {
    ALL.iter().copied().find(|t| t.info().name == name)
}

/// `Err`: the name says nothing, or a test that is not covered, in words.
pub fn known(name: &str) -> Result<(), String> {
    if find(name).is_some() || PLANNED.contains(&name) {
        return Ok(());
    }
    let short = name.strip_prefix("61000-").unwrap_or(name);
    if let Some((n, what)) = REFUSED.iter().find(|r| r.0 == short) {
        return Err(format!(
            "IEC 61000-{n} ({what}) is not supported: its numbers are not in fastspice yet"
        ));
    }
    let all = || {
        ALL.iter()
            .map(|t| t.info().name)
            .chain(PLANNED.iter().copied())
    };
    Err(match cli::suggest(name, all()) {
        Some(s) => format!("unknown test {name}; did you mean {s}?"),
        None => format!("unknown test {name}; 'fastspice emc --tests' lists them"),
    })
}
