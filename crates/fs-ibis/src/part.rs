//! One buffer in one corner, ready for a simulation: the interface between this crate and the
//! X part of a deck that stands for an IBIS pin.

use crate::data::*;
use crate::edges::{self, Drive, Guard};
use crate::index::Kind;
use crate::ktab::{self, Method, Wave};
use crate::pwl::Pwl;
use crate::replay::{Fit, replay};
use crate::supply::SupplyCurrent;
use crate::{Error, Ibis, Level, Note, fmax, fmin};

/// Everything the X part of an `.ibis` line needs to act as the buffer `name` in `corner`.
///
/// **The six nodes of the part** and what belongs to them:
///
/// | node | here |
/// |---|---|
/// | `pad` | all currents and capacitances of this struct (the package lies outside) |
/// | `in` | starts an edge of [`IbisPart::drive`]; [`IbisPart::polarity`] |
/// | `en` | switches the driver; [`IbisPart::enable_active_low`], [`ModelType::can_disable`] |
/// | `rx` | output of the receiver: [`IbisPart::thresholds`] |
/// | `supply` | pull-up and power clamp: [`Supplies::pullup`], [`Supplies::power_clamp`] |
/// | `ground` | pull-down and ground clamp: [`Supplies::pulldown`], [`Supplies::gnd_clamp`] |
///
/// Where the file has different voltages for the two supplies of one node, the difference is a
/// constant offset from that node.
///
/// **Currents** are counted from the pad into the buffer. **All I/V tables are functions of the pad
/// voltage minus the voltage of their supply node** (the file has them the other way round for the
/// pull-up side), so a passive table has a slope >= 0 everywhere. The buffer is
///
/// ```text
/// I = ku Fpu Ipu(v - pu) + kd Fpd Ipd(v - pd) + Ipc(v - pc) + Igc(v - gc)
///     + (v - pc)/rpower + (v - gc)/rgnd + active static clamps + d/dt Q(v)
/// ```
///
/// with `pu, pd, pc, gc` the voltages of the four supply nodes (ECL types: the pull-down is
/// relative to `pu` too), `ku, kd` from [`IbisPart::drive`] (0 when the driver is off), `Fpu, Fpd`
/// the supply droop factors ([`IbisPart::isso_pu`]) and the terms added in this order.
///
/// An element must refuse the buffer when [`IbisPart::declined`] is not empty, when a note has
/// [`Level::Error`], or when [`IbisPart::triggered`] holds something it does not simulate; the
/// remaining notes go into the log.
#[derive(Clone, Debug)]
pub struct IbisPart {
    pub name: String,
    pub line: usize,
    pub corner: Corner,
    pub model_type: ModelType,
    pub polarity: Polarity,
    /// The driver is on while the enable input is low.
    pub enable_active_low: bool,
    /// Nominal supplies of this corner.
    pub supplies: Supplies,
    pub pullup: Option<Pwl>,
    pub pulldown: Option<Pwl>,
    pub power_clamp: Option<Pwl>,
    pub gnd_clamp: Option<Pwl>,
    pub c_comp: CComp,
    pub terminator: Terminator,
    /// `Fpu(x)`: factor of the pull-up current when its supply is `x` volts below nominal.
    pub isso_pu: Option<Pwl>,
    /// `Fpd(x)`: factor of the pull-down current when its supply is `x` volts above nominal.
    pub isso_pd: Option<Pwl>,
    /// Switching tables of both edges with their step limits; `None` for receivers (and for a
    /// driver whose tables could not be made: then a note of level error says why).
    pub drive: Option<Drive>,
    /// Supply current of the driver that the tables do not explain, from `[Composite Current]`.
    pub supply_current: Option<SupplyCurrent>,
    pub thresholds: Option<Thresholds>,
    /// On-die termination and other clamps from submodels, in file order.
    pub static_clamps: Vec<StaticClamp>,
    /// Bus holds and pulsed clamps, in file order.
    pub holds: Vec<BusHold>,
    pub pulsed: Vec<PulsedClamp>,
    /// Fall-back submodels: not simulated.
    pub triggered: Vec<Triggered>,
    /// `[Composite Current]`, in file order.
    pub composite: Vec<Composite>,
    /// `[Initial Delay]` V-T and I-T of this corner. Nothing to do for the pad: the format removes
    /// the delay from the tables and adds it to the trigger, which cancels when the changes of
    /// overlapping edges are added ([`crate::edges`]).
    pub initial_delay: [f64; 2],
    /// Keywords of the model that this crate does not read.
    pub declined: Vec<Unsupported>,
    /// Notes of the model, of the extraction and of this corner.
    pub notes: Vec<Note>,
    /// The waveforms of the file in this corner.
    pub waves: Vec<Wave>,
    /// Replay of every waveform of the file, filled by [`IbisPart::replay`].
    pub fits: Vec<Fit>,
    pub(crate) ramp: Option<Ramp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Polarity {
    NonInverting,
    Inverting,
}

/// Supply voltages.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Supplies {
    pub pullup: f64,
    pub pulldown: f64,
    pub power_clamp: f64,
    pub gnd_clamp: f64,
    /// `[External Reference]`.
    pub external: Option<f64>,
}

/// The die capacitance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CComp {
    /// From the pad to ground.
    Lumped(f64),
    /// From the pad to the supply nodes of pull-up, pull-down, power clamp and ground clamp.
    Split([f64; 4]),
}

impl CComp {
    pub fn total(&self) -> f64 {
        match self {
            CComp::Lumped(c) => *c,
            CComp::Split(c) => ((c[0] + c[1]) + c[2]) + c[3],
        }
    }
}

/// `[Rgnd]`, `[Rpower]` (to the clamp supplies), `[Rac]` + `[Cac]` in series (to the ground clamp
/// supply), and the transit times that give the clamps the charge `tt * I`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Terminator {
    pub rgnd: Option<f64>,
    pub rpower: Option<f64>,
    pub rac_cac: Option<(f64, f64)>,
    pub ttgnd: f64,
    pub ttpower: f64,
}

/// Input levels in volts for this corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thresholds {
    /// Below `vinl` the input is low, above `vinh` high (AC levels of `[Receiver Thresholds]`).
    pub vinl: f64,
    pub vinh: f64,
    /// The input is guaranteed to stay low below / high above these (DC levels).
    pub hold: Option<(f64, f64)>,
    pub vth: Option<f64>,
    pub hysteresis: Option<Hysteresis>,
    /// `Vdiff_ac`, `Vdiff_dc` of a differential receiver.
    pub vdiff: Option<(f64, f64)>,
    /// `vth` follows this supply by this factor.
    pub tracks: Option<(Supply, f64)>,
    /// The file gives no levels: the defaults 0.8 V and 2.0 V of the format.
    pub assumed: bool,
}

/// Schmitt-trigger levels: latest and earliest voltage of a rising and a falling switching.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hysteresis {
    pub rise_max: f64,
    pub rise_min: f64,
    pub fall_max: f64,
    pub fall_min: f64,
}

/// A clamp from a submodel that is always there while its mode applies.
#[derive(Clone, Debug, PartialEq)]
pub struct StaticClamp {
    pub name: String,
    /// Line of `[Submodel]`.
    pub line: usize,
    pub mode: SubmodelMode,
    pub power_clamp: Option<Pwl>,
    pub gnd_clamp: Option<Pwl>,
}

impl StaticClamp {
    pub fn active(&self, driving: bool) -> bool {
        self.mode.active(driving)
    }
}

/// A `Bus_hold` submodel: a small driver that the pad voltage itself switches. It goes high
/// (pull-up on) when the pad rises through `rise` and low when it falls through `fall`.
#[derive(Clone, Debug, PartialEq)]
pub struct BusHold {
    pub name: String,
    /// Line of `[Submodel]`.
    pub line: usize,
    pub mode: SubmodelMode,
    pub pullup: Option<Pwl>,
    pub pulldown: Option<Pwl>,
    /// Edges after a trigger.
    pub drive: Drive,
    pub rise: f64,
    pub fall: f64,
    /// It has one side only and turns it off this long after it was turned on.
    pub off_delay: Option<f64>,
}

/// One clamp table of a `Dynamic_clamp` submodel whose supply is offset for a while after the pad
/// passes the trigger voltage.
#[derive(Clone, Debug, PartialEq)]
pub struct PulsedClamp {
    pub name: String,
    /// Line of `[Submodel]`.
    pub line: usize,
    pub mode: SubmodelMode,
    /// The power clamp, started by a rising pad; else the ground clamp, started by a falling one.
    pub power: bool,
    pub clamp: Pwl,
    pub trigger: f64,
    /// Offset of the clamp's supply over the time after the trigger; it ends as it begins.
    pub offset: Pwl,
}

/// A submodel with a trigger or a state, as read.
#[derive(Clone, Debug)]
pub struct Triggered {
    pub mode: SubmodelMode,
    pub submodel: Model,
}

/// `[Composite Current]`: current into the pull-up supply terminal during a waveform.
#[derive(Clone, Debug, PartialEq)]
pub struct Composite {
    pub line: usize,
    /// Line of the waveform it belongs to.
    pub wave: usize,
    pub rising: bool,
    pub r_fixture: f64,
    pub v_fixture: f64,
    /// Times count from the switching of the input, like those of the switching tables.
    pub t: Vec<f64>,
    pub i: Vec<f64>,
}

/// What the user can set.
#[derive(Clone, Copy, Debug, Default)]
pub struct PartOptions {
    /// Replaces the die capacitance, in the extraction and in the run.
    pub c_comp: Option<f64>,
}

impl Ibis {
    /// The model `name` in `corner`. An error when the model does not exist, has unreadable data or
    /// no supply; what else is wrong is in the notes.
    pub fn part(&self, name: &str, corner: Corner, o: &PartOptions) -> Result<IbisPart, Error> {
        self.part_of(&self.model(name)?, corner, o)
    }

    /// The same from a model that is already read.
    pub fn part_of(&self, m: &Model, corner: Corner, o: &PartOptions) -> Result<IbisPart, Error> {
        if let Some(n) = m.notes.iter().find(|n| n.level == Level::Error) {
            return Err(Error::at(n.line, format!("{}: {}", n.subject, n.msg)));
        }
        let ty = m
            .model_type
            .ok_or_else(|| Error::at(m.line, "not a top-level model"))?;
        let mut b = IbisPart {
            name: m.name.clone(),
            line: m.line,
            corner,
            model_type: ty,
            polarity: if m.inverting {
                Polarity::Inverting
            } else {
                Polarity::NonInverting
            },
            enable_active_low: m.enable_active_low,
            supplies: supplies(m, corner)?,
            pullup: None,
            pulldown: None,
            power_clamp: None,
            gnd_clamp: None,
            c_comp: CComp::Lumped(0.0),
            terminator: Terminator::default(),
            isso_pu: None,
            isso_pd: None,
            drive: None,
            supply_current: None,
            thresholds: None,
            static_clamps: vec![],
            holds: vec![],
            pulsed: vec![],
            triggered: vec![],
            composite: vec![],
            initial_delay: [0.0; 2],
            declined: m.unsupported.clone(),
            notes: m.notes.clone(),
            waves: vec![],
            fits: vec![],
            ramp: m.ramp.clone(),
        };
        b.pullup = b.current(&m.pullup, "Pullup", true);
        b.pulldown = b.current(&m.pulldown, "Pulldown", ty.ecl());
        b.power_clamp = b.current(&m.power_clamp, "POWER Clamp", true);
        b.gnd_clamp = b.current(&m.gnd_clamp, "GND Clamp", false);
        b.capacitance(m, o);
        b.terminators(m);
        b.isso(m);
        if ty.receives() {
            b.receiver(m);
        }
        for (k, d) in m.initial_delay.iter().enumerate() {
            b.initial_delay[k] = d.as_ref().map_or(0.0, |d| corner.of(d));
        }
        self.submodels_of(m, &mut b);
        // one origin for all tables: their rows are correlated in time
        let first = |t: &Table| t.x.first().copied().unwrap_or(0.0);
        let origin = m
            .waveforms
            .iter()
            .flat_map(|w| [Some(&w.table), w.composite.as_ref()])
            .flatten()
            .map(first)
            .reduce(fmin)
            .unwrap_or(0.0);
        b.waves = m
            .waveforms
            .iter()
            .map(|w| Wave::new(w, corner, origin))
            .collect();
        for w in &m.waveforms {
            if let Some(t) = &w.composite {
                let (x, i) = t.column(corner);
                b.composite.push(Composite {
                    line: t.line,
                    wave: w.line,
                    rising: w.rising,
                    r_fixture: w.r_fixture,
                    v_fixture: corner.of(&w.v_fixture),
                    t: x.iter().map(|x| x - origin).collect(),
                    i,
                });
            }
        }
        if ty.drives() {
            b.driver();
        }
        b.held(m);
        Ok(b)
    }

    fn submodels_of(&self, m: &Model, b: &mut IbisPart) {
        for a in &m.submodels {
            let s = match self.find(Kind::Submodel, &a.name) {
                Ok(n) => self.read_model(n, true),
                Err(e) => {
                    b.note(Level::Error, "submodel", a.line, e.msg);
                    continue;
                }
            };
            b.declined.extend(s.unsupported.iter().cloned());
            let bad = s.notes.iter().any(|n| n.level == Level::Error);
            b.notes.extend(s.notes.iter().cloned());
            if bad {
                continue;
            }
            match s.submodel_type {
                Some(SubmodelType::DynamicClamp) => b.dynamic_clamp(a.mode, &s),
                Some(SubmodelType::BusHold) => b.bus_hold(a.mode, &s),
                _ => b.triggered.push(Triggered {
                    mode: a.mode,
                    submodel: s,
                }),
            }
        }
    }
}

/// The supplies: each reference keyword, else `[Voltage Range]` or 0.
fn supplies(m: &Model, c: Corner) -> Result<Supplies, Error> {
    let vr = m.voltage_range.as_ref();
    let high = |r: &Option<Tri>, k: &str| match r.as_ref().or(vr) {
        Some(v) => Ok(c.of(v)),
        None => Err(Error::at(
            m.line,
            format!("model {}: neither [Voltage Range] nor [{k}]", m.name),
        )),
    };
    let low = |r: &Option<Tri>| r.as_ref().map_or(0.0, |v| c.of(v));
    Ok(Supplies {
        pullup: high(&m.pullup_reference, "Pullup Reference")?,
        pulldown: low(&m.pulldown_reference),
        power_clamp: high(&m.power_clamp_reference, "POWER Clamp Reference")?,
        gnd_clamp: low(&m.gnd_clamp_reference),
        external: m.external_reference.as_ref().map(|v| c.of(v)),
    })
}

/// Current (A) that may push the pad further away far outside of its supplies: leakage of a table.
const PUSH: f64 = 1e-3;

impl IbisPart {
    pub(crate) fn note(
        &mut self,
        level: Level,
        code: &'static str,
        line: usize,
        msg: impl Into<String>,
    ) {
        self.notes.push(Note {
            level,
            code,
            line,
            subject: format!("model {}", self.name),
            msg: msg.into(),
        });
    }

    /// Value of the file's typ column used because this one is `NA`.
    fn fallback(&mut self, line: usize, what: &str) {
        if self.corner != Corner::Typ {
            let c = self.corner.name();
            self.note(
                Level::Notice,
                "corner-na",
                line,
                format!("[{what}] has no {c} column: typ is used"),
            );
        }
    }

    /// An I/V table over pad minus supply; `None` for a missing table and for one that is 0
    /// everywhere (the format's way to say that this side does not exist).
    fn current(&mut self, t: &Option<Table>, what: &str, supply_minus_pad: bool) -> Option<Pwl> {
        let t = t.as_ref()?;
        if t.missing(self.corner) {
            self.fallback(t.line, what);
        }
        let (mut x, mut y) = t.column(self.corner);
        if y.iter().all(|y| *y == 0.0) {
            return None;
        }
        if supply_minus_pad {
            (x, y) = Pwl::mirror(x, y);
        }
        let ends = [x[0], x[x.len() - 1]];
        let (p, active) = Pwl::current(x, y);
        for (k, g) in active.iter().enumerate() {
            if *g != 0.0 {
                let v = if supply_minus_pad { -ends[k] } else { ends[k] };
                self.note(
                    Level::Notice,
                    "iv-end-slope",
                    t.line,
                    format!(
                        "[{what}] ends at {v} V with a current that falls with the pad voltage \
                         ({g:.3e} A/V): it is continued as a constant"
                    ),
                );
            }
        }
        Some(p)
    }

    /// A `[Submodel Spec]` voltage or time of this corner.
    fn trigger(&self, s: &Model, k: usize) -> Option<f64> {
        s.trigger[k].as_ref().map(|t| self.corner.of(t))
    }

    fn submodel_error(&mut self, s: &Model, msg: &str) {
        let msg = format!("submodel {}: {msg}", s.name);
        self.note(Level::Error, "submodel", s.line, msg);
    }

    /// Each of the two tables is a static clamp, or a pulsed one when it has a pulse table
    /// ("Dynamic Clamp", triggered and static mode).
    fn dynamic_clamp(&mut self, mode: SubmodelMode, s: &Model) {
        if s.power_clamp.is_none() && s.gnd_clamp.is_none() {
            let msg = format!("submodel {}: a clamp without a table", s.name);
            self.note(Level::Warning, "submodel", s.line, msg);
        }
        let mut fixed = [
            self.current(&s.power_clamp, "POWER Clamp", true),
            self.current(&s.gnd_clamp, "GND Clamp", false),
        ];
        for (k, power) in [true, false].into_iter().enumerate() {
            let (t, clamp, pulse) = if power {
                (&s.power_pulse, "[POWER Clamp]", "[POWER Pulse Table]")
            } else {
                (&s.gnd_pulse, "[GND Clamp]", "[GND Pulse Table]")
            };
            let Some(t) = t else { continue };
            let Some(f) = fixed[k].take() else {
                let msg = format!("submodel {}: {pulse} without {clamp} does nothing", s.name);
                self.note(Level::Warning, "submodel", t.line, msg);
                continue;
            };
            if t.missing(self.corner) {
                self.fallback(t.line, &pulse[1..pulse.len() - 1]);
            }
            let (mut x, y) = t.column(self.corner);
            let start = x[0];
            if start != 0.0 {
                let msg = format!(
                    "submodel {}: {pulse} begins at {start:.3e} s: its first row counts as the \
                     moment of the trigger",
                    s.name
                );
                self.note(Level::Notice, "submodel", t.line, msg);
                x.iter_mut().for_each(|x| *x -= start);
            }
            let Some(trigger) = self.trigger(s, usize::from(!power)) else {
                let which = if power { "V_trigger_r" } else { "V_trigger_f" };
                self.submodel_error(s, &format!("{pulse} needs {which}"));
                continue;
            };
            if y.len() < 2 || y[0] != y[y.len() - 1] {
                self.submodel_error(
                    s,
                    &format!("{pulse} must end with the value it begins with"),
                );
                continue;
            }
            self.pulsed.push(PulsedClamp {
                name: s.name.clone(),
                line: s.line,
                mode,
                power,
                clamp: f,
                trigger,
                offset: Pwl::held(x, y),
            });
        }
        let [power_clamp, gnd_clamp] = fixed;
        if power_clamp.is_some() || gnd_clamp.is_some() {
            self.static_clamps.push(StaticClamp {
                name: s.name.clone(),
                line: s.line,
                mode,
                power_clamp,
                gnd_clamp,
            });
        }
    }

    /// "Bus Hold": tables and edges as in a model, supplies from the model.
    fn bus_hold(&mut self, mode: SubmodelMode, s: &Model) {
        let (Some(rise), Some(fall)) = (self.trigger(s, 0), self.trigger(s, 1)) else {
            self.submodel_error(s, "a bus hold needs V_trigger_r and V_trigger_f");
            return;
        };
        if s.initial_delay.iter().any(Option::is_some) {
            self.submodel_error(s, "[Initial Delay] of a bus hold is not supported");
            return;
        }
        if s.power_clamp.is_some() || s.gnd_clamp.is_some() {
            let msg = format!("submodel {}: a bus hold has no clamps: ignored", s.name);
            self.note(Level::Notice, "submodel", s.line, msg);
        }
        let mut h = IbisPart {
            name: format!("{}, submodel {}", self.name, s.name),
            line: s.line,
            corner: self.corner,
            model_type: self.model_type,
            polarity: Polarity::NonInverting,
            enable_active_low: false,
            supplies: self.supplies,
            pullup: None,
            pulldown: None,
            power_clamp: None,
            gnd_clamp: None,
            c_comp: CComp::Lumped(0.0),
            terminator: Terminator::default(),
            isso_pu: None,
            isso_pd: None,
            drive: None,
            supply_current: None,
            thresholds: None,
            static_clamps: vec![],
            holds: vec![],
            pulsed: vec![],
            triggered: vec![],
            composite: vec![],
            initial_delay: [0.0; 2],
            declined: vec![],
            notes: vec![],
            waves: vec![],
            fits: vec![],
            ramp: s.ramp.clone(),
        };
        h.pullup = h.current(&s.pullup, "Pullup", true);
        h.pulldown = h.current(&s.pulldown, "Pulldown", h.model_type.ecl());
        let first = s.waveforms.iter().filter_map(|w| w.table.x.first());
        let origin = first.copied().reduce(fmin).unwrap_or(0.0);
        let waves = s.waveforms.iter();
        h.waves = waves.map(|w| Wave::new(w, self.corner, origin)).collect();
        if !h.waves.is_empty() {
            h.note(
                Level::Notice,
                "submodel",
                s.line,
                "its waveforms are read without a die capacitance: that of the model holds the \
                 capacitance of all submodels",
            );
        }
        h.driver();
        let off_delay = self.trigger(s, 2);
        if off_delay.is_some() && h.pullup.is_some() && h.pulldown.is_some() {
            self.submodel_error(s, "Off_delay needs [Pullup] or [Pulldown] alone, not both");
        }
        if off_delay.is_some_and(|d| !(d > 0.0)) {
            self.submodel_error(s, "Off_delay must be positive");
        }
        self.notes.append(&mut h.notes);
        if let Some(drive) = h.drive {
            self.holds.push(BusHold {
                name: s.name.clone(),
                line: s.line,
                mode,
                pullup: h.pullup,
                pulldown: h.pulldown,
                drive,
                rise,
                fall,
                off_delay,
            });
        }
    }

    fn capacitance(&mut self, m: &Model, o: &PartOptions) {
        if let Some(c) = o.c_comp {
            self.c_comp = CComp::Lumped(c);
            return;
        }
        let corner = m.c_comp_corner.iter().any(Option::is_some);
        let set = if corner { &m.c_comp_corner } else { &m.c_comp };
        let v: Vec<Option<f64>> = set
            .iter()
            .map(|c| c.as_ref().map(|c| self.corner.of(c)))
            .collect();
        let split = v[1..].iter().any(Option::is_some);
        let part = |k: usize| v[k].unwrap_or(0.0);
        self.c_comp = if split {
            CComp::Split([part(1), part(2), part(3), part(4)])
        } else {
            CComp::Lumped(part(0))
        };
        let total = self.c_comp.total();
        if let (true, Some(c)) = (split, v[0])
            && (total - c).abs() > 0.1 * c.abs()
        {
            self.note(
                Level::Warning,
                "c-comp",
                m.line,
                format!("C_comp is {c:.3e} F, the sum of the C_comp_* values {total:.3e} F; these are used"),
            );
        }
        if v.iter().all(Option::is_none) && !self.model_type.series() {
            self.note(
                Level::Warning,
                "c-comp",
                m.line,
                "C_comp is missing: 0 is used",
            );
        } else if !(total >= 0.0) || v.iter().flatten().any(|c| *c < 0.0) {
            self.note(Level::Error, "c-comp", m.line, "C_comp is negative");
        }
    }

    fn terminators(&mut self, m: &Model) {
        let c = self.corner;
        let mut r = |v: &Option<Tri>, what: &str| {
            let v = v.as_ref().map(|v| c.of(v));
            if v.is_some_and(|v| !(v > 0.0)) {
                self.note(
                    Level::Error,
                    "terminator",
                    m.line,
                    format!("[{what}] must be positive"),
                );
            }
            v
        };
        let (rgnd, rpower) = (r(&m.rgnd, "Rgnd"), r(&m.rpower, "Rpower"));
        let (mut rac, mut cac) = (r(&m.rac, "Rac"), r(&m.cac, "Cac"));
        if self.model_type.drives() && (rac.is_some() || cac.is_some()) {
            self.note(
                Level::Warning,
                "terminator",
                m.line,
                "[Rac] and [Cac] belong to a Terminator only: they are not used, what they do to \
                 the edges of this driver is in its waveforms already",
            );
            (rac, cac) = (None, None);
        }
        if rac.is_some() != cac.is_some() {
            self.note(
                Level::Error,
                "terminator",
                m.line,
                "[Rac] and [Cac] need each other",
            );
        }
        let tt = |v: &Option<Tri>| v.as_ref().map_or(0.0, |v| c.of(v));
        self.terminator = Terminator {
            rgnd,
            rpower,
            rac_cac: rac.zip(cac),
            ttgnd: tt(&m.ttgnd),
            ttpower: tt(&m.ttpower),
        };
        if self.terminator.ttgnd < 0.0 || self.terminator.ttpower < 0.0 {
            self.note(
                Level::Error,
                "terminator",
                m.line,
                "a transit time is negative",
            );
        }
    }

    /// `F(x) = Isso(x) / Isso(0)` ("ISSO PD, ISSO PU"), not below 0, constant beyond the table.
    fn isso(&mut self, m: &Model) {
        for pu in [true, false] {
            let (t, what) = if pu {
                (&m.isso_pu, "ISSO PU")
            } else {
                (&m.isso_pd, "ISSO PD")
            };
            let Some(t) = t else { continue };
            if t.missing(self.corner) {
                self.fallback(t.line, what);
            }
            let (x, y) = t.column(self.corner);
            let inside = x[0] <= 0.0 && x[x.len() - 1] >= 0.0;
            let p = Pwl::held(x, y);
            let i0 = p.at(0.0).0;
            if !inside || i0 == 0.0 {
                self.note(
                    Level::Warning,
                    "isso",
                    t.line,
                    format!("[{what}] gives no current at the nominal supply: it is not used"),
                );
                continue;
            }
            // the table against the I/V table at full supply voltage
            let s = self.supplies;
            let span = s.pullup - s.pulldown;
            let iv = match (pu, &self.pullup, &self.pulldown) {
                (true, Some(t), _) => t.at(-span).0,
                (false, _, Some(t)) if !self.model_type.ecl() => t.at(span).0,
                _ => i0,
            };
            if (i0 - iv).abs() > 0.05 * iv.abs() {
                self.note(
                    Level::Warning,
                    "isso",
                    t.line,
                    format!(
                        "[{what}] is {i0:.4e} A at the nominal supply, the I/V table {iv:.4e} A; \
                         only the ratio to its own value is used"
                    ),
                );
            }
            let y =
                p.y.iter()
                    .map(|y| y / i0)
                    .map(|f| if f > 0.0 { f } else { 0.0 });
            let f = Pwl::held(p.x.clone(), y.collect());
            *(if pu {
                &mut self.isso_pu
            } else {
                &mut self.isso_pd
            }) = Some(f);
        }
    }

    fn receiver(&mut self, m: &Model) {
        let c = self.corner;
        let spec = |k: &str| m.spec(k).map(|v| c.of(v));
        let get = |k: &str, v: f64| spec(k).or(Some(v).filter(|v| !v.is_nan()));
        let (l, h) = (get("vinl", m.vinl), get("vinh", m.vinh));
        let mut t = Thresholds {
            vinl: l.unwrap_or(0.8),
            vinh: h.unwrap_or(2.0),
            hold: None,
            vth: None,
            hysteresis: None,
            vdiff: None,
            tracks: None,
            assumed: l.is_none() || h.is_none(),
        };
        if let (Some(a), Some(b), Some(d), Some(e)) =
            (spec("vinh+"), spec("vinh-"), spec("vinl+"), spec("vinl-"))
        {
            t.hysteresis = Some(Hysteresis {
                rise_max: a,
                rise_min: b,
                fall_max: d,
                fall_min: e,
            });
        }
        let mut line = m.line;
        if let Some(r) = &m.thresholds {
            line = r.line;
            if !r.vdiff_ac.is_nan() {
                let dc = if r.vdiff_dc.is_nan() {
                    r.vdiff_ac
                } else {
                    r.vdiff_dc
                };
                t.vdiff = Some((r.vdiff_ac, dc));
            }
            if !r.vth.is_nan() {
                let mut vth = r.vth;
                let k = r.threshold_sensitivity;
                match r.reference_supply {
                    Some(s) if !k.is_nan() => {
                        // Vth(corner) = Vth + sensitivity * change of the supply
                        let at = |c: Corner| {
                            let v = supplies(m, c).ok()?;
                            Some(match s {
                                Supply::Pullup => v.pullup,
                                Supply::Pulldown => v.pulldown,
                                Supply::PowerClamp => v.power_clamp,
                                Supply::GndClamp => v.gnd_clamp,
                                Supply::External => v.external?,
                            })
                        };
                        match (at(c), at(Corner::Typ)) {
                            (Some(a), Some(b)) => vth += k * (a - b),
                            _ => self.note(
                                Level::Warning,
                                "thresholds",
                                line,
                                "Vth follows [External Reference], which the model does not give",
                            ),
                        }
                        t.tracks = Some((s, k));
                    }
                    None if !k.is_nan() => self.note(
                        Level::Warning,
                        "thresholds",
                        line,
                        "Threshold_sensitivity without Reference_supply is ignored",
                    ),
                    _ => {}
                }
                t.vth = Some(vth);
                if !r.vinl_ac.is_nan() && !r.vinh_ac.is_nan() {
                    (t.vinl, t.vinh) = (vth + r.vinl_ac, vth + r.vinh_ac);
                    t.assumed = false;
                    t.hysteresis = None;
                    if !r.vinl_dc.is_nan() && !r.vinh_dc.is_nan() {
                        t.hold = Some((vth + r.vinl_dc, vth + r.vinh_dc));
                    }
                }
            }
        }
        if t.assumed {
            let msg = if t.vdiff.is_some() {
                "only thresholds of a differential pair (Vdiff_ac): rx of a single pin is not available"
            } else {
                "Vinl or Vinh is missing: the format's defaults 0.8 V and 2.0 V are used"
            };
            self.note(Level::Notice, "thresholds", line, msg);
        }
        if t.vinl > t.vinh {
            let msg = format!("Vinl {} V is above Vinh {} V", t.vinl, t.vinh);
            self.note(Level::Warning, "thresholds", line, msg);
        }
        self.thresholds = Some(t);
    }

    pub(crate) fn driver(&mut self) {
        self.drive = None;
        if self.pullup.is_none() && self.pulldown.is_none() {
            // its currents are in the models of the schedule: that is what must be named
            if self.declined.iter().any(|d| d.what == "driver schedule") {
                return;
            }
            let msg = "a driver without [Pullup] and [Pulldown]";
            self.note(Level::Error, "no-edge-data", self.line, msg);
            return;
        }
        let (Some(rise), Some(fall)) = (ktab::extract(self, true), ktab::extract(self, false))
        else {
            return;
        };
        for (q, edge) in [(&rise, "rising"), (&fall, "falling")] {
            let msg = match q.method {
                Method::Ramp => format!(
                    "{edge} edge from [Ramp] only: straight, no pre-driver shape (errors of 10 to \
                     40 % of the swing during the edge are normal)"
                ),
                Method::OneWaveform => {
                    format!("{edge} edge from one waveform, with the assumption ku + kd = 1")
                }
                _ => String::new(),
            };
            if !msg.is_empty() {
                self.note(Level::Notice, "one-source", q.lines[0], msg);
            }
            if q.singular > 0 {
                let msg = format!(
                    "{edge} edge: at {} of {} points the waveforms do not fix both switches; \
                     there the assumption ku + kd = 1 or the neighbouring points decide",
                    q.singular,
                    q.t.len()
                );
                self.note(Level::Notice, "singular", q.lines[0], msg);
            }
        }
        let guard = edges::cover([&rise, &fall], self.ends()).map(|cover| {
            let (low, high) = ktab::reach(self);
            Guard {
                cover,
                low,
                high,
                width: ktab::margin(self),
            }
        });
        let d = Drive::new(rise, fall, guard);
        self.supply_current = self.supply_current(&d);
        self.drive = Some(d);
    }

    /// The largest current of the pull-up and the pull-down tables.
    pub(crate) fn most(&self) -> f64 {
        let y = [&self.pullup, &self.pulldown].into_iter().flatten();
        y.flat_map(|p| &p.y).fold(0.0, |m, i| fmax(m, i.abs()))
    }

    /// Current and slope of the pull-up and the pull-down below both tables and above both.
    fn ends(&self) -> [[(f64, f64); 2]; 2] {
        let s = &self.supplies;
        let down = if self.model_type.ecl() {
            s.pullup
        } else {
            s.pulldown
        };
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for (p, rail) in [(&self.pullup, s.pullup), (&self.pulldown, down)] {
            for x in p.iter().flat_map(|p| &p.x) {
                (lo, hi) = (fmin(lo, x + rail), fmax(hi, x + rail));
            }
        }
        [lo, hi].map(|v| [self.pullup_at(v), self.pulldown_at(v)])
    }

    /// Replays every waveform of the file on its fixture and reports what does not fit.
    pub fn replay(&mut self) -> &[Fit] {
        if let Some(d) = &self.drive {
            let waves = self.waves.iter().filter(|w| w.usable());
            self.fits = waves.map(|w| replay(self, d, w)).collect();
        }
        &self.fits
    }

    /// Current of the pull-up (`ku = 1`) and its slope over the pad voltage `v`, nominal supplies.
    pub fn pullup_at(&self, v: f64) -> (f64, f64) {
        let p = self.pullup.as_ref();
        p.map_or((0.0, 0.0), |p| p.at(v - self.supplies.pullup))
    }

    /// The same of the pull-down.
    pub fn pulldown_at(&self, v: f64) -> (f64, f64) {
        let s = if self.model_type.ecl() {
            self.supplies.pullup
        } else {
            self.supplies.pulldown
        };
        self.pulldown.as_ref().map_or((0.0, 0.0), |p| p.at(v - s))
    }

    /// Outside of the supplies every settled output must be pulled back. A table with the wrong sign
    /// does the opposite: the pad leaves with any load that is weaker than the table.
    fn held(&mut self, m: &Model) {
        let states = match &self.drive {
            Some(d) => vec![(0.0, 0.0), d.settled(false), d.settled(true)],
            None => vec![(0.0, 0.0)],
        };
        let (lo, hi) = ktab::reach(self);
        let mut worst = (PUSH, 0.0, (0.0, 0.0));
        for k in states {
            for (v, sign) in [(lo, 1.0), (hi, -1.0)] {
                let i = sign * self.current_at(v, k.0, k.1).0;
                if i > worst.0 {
                    worst = (i, v, k);
                }
            }
        }
        let (i, v, (ku, kd)) = worst;
        if i == PUSH {
            return;
        }
        let s = &self.supplies;
        let clamp = |p: &Option<Pwl>, rail: f64| p.as_ref().map_or(0.0, |p| p.at(v - rail).0);
        let sign = if v == lo { 1.0 } else { -1.0 };
        let parts = [
            ("Pullup", &m.pullup, ku * self.pullup_at(v).0),
            ("Pulldown", &m.pulldown, kd * self.pulldown_at(v).0),
            (
                "POWER Clamp",
                &m.power_clamp,
                clamp(&self.power_clamp, s.power_clamp),
            ),
            (
                "GND Clamp",
                &m.gnd_clamp,
                clamp(&self.gnd_clamp, s.gnd_clamp),
            ),
        ];
        let most = |a: f64, b: f64| if sign * b > sign * a { b } else { a };
        let top = parts.iter().map(|p| p.2).reduce(most).unwrap_or(0.0);
        let Some((name, table, _)) = parts.iter().find(|p| p.2 == top) else {
            return;
        };
        let msg = format!(
            "[{name}] pushes the pad away from its supplies instead of holding it: {i:.3e} A in all at \
             {v:.3} V. With a weaker load it runs away there. Is the sign of its currents wrong?"
        );
        let line = table.as_ref().map_or(self.line, |t| t.line);
        self.note(Level::Warning, "pushes-away", line, msg);
    }

    /// Clamps and terminator resistors, which are always there.
    pub fn clamps_at(&self, v: f64) -> (f64, f64) {
        let s = &self.supplies;
        let zero = (0.0, 0.0);
        let pc = self
            .power_clamp
            .as_ref()
            .map_or(zero, |p| p.at(v - s.power_clamp));
        let gc = self
            .gnd_clamp
            .as_ref()
            .map_or(zero, |p| p.at(v - s.gnd_clamp));
        let (mut i, mut g) = (pc.0 + gc.0, pc.1 + gc.1);
        if let Some(r) = self.terminator.rpower {
            i += (v - s.power_clamp) / r;
            g += 1.0 / r;
        }
        if let Some(r) = self.terminator.rgnd {
            i += (v - s.gnd_clamp) / r;
            g += 1.0 / r;
        }
        (i, g)
    }

    /// Clamps of the submodels that are active while driving or not driving.
    pub fn submodels_at(&self, v: f64, driving: bool) -> (f64, f64) {
        let (mut i, mut g) = (0.0, 0.0);
        for c in self.static_clamps.iter().filter(|c| c.active(driving)) {
            if let Some(p) = &c.power_clamp {
                let q = p.at(v - self.supplies.power_clamp);
                (i, g) = (i + q.0, g + q.1);
            }
            if let Some(p) = &c.gnd_clamp {
                let q = p.at(v - self.supplies.gnd_clamp);
                (i, g) = (i + q.0, g + q.1);
            }
        }
        (i, g)
    }

    /// The model without submodels, as its waveforms were taken ("Add Submodel"), with the guard of
    /// its driver.
    pub fn current_at(&self, v: f64, ku: f64, kd: f64) -> (f64, f64) {
        let (a, ga) = self.pullup_at(v);
        let (b, gb) = self.pulldown_at(v);
        let (c, gc) = self.clamps_at(v);
        let far = self.drive.as_ref().and_then(|d| d.at_pad((ku, kd), [v; 2]));
        if let Some(far) = far {
            let ([ku, kd], [du, dd]) = (far.k, far.slope);
            let g = (ku * ga + kd * gb) + (du * a + dd * b);
            return ((ku * a + kd * b) + c, g + gc);
        }
        ((ku * a + kd * b) + c, (ku * ga + kd * gb) + gc)
    }

    /// Charge of the pad at nominal supplies: die capacitance and transit times.
    pub fn charge_at(&self, v: f64) -> f64 {
        self.c_comp.total() * v + self.transit(v).0
    }

    /// Its derivative.
    pub fn capacitance_at(&self, v: f64) -> f64 {
        self.c_comp.total() + self.transit(v).1
    }

    fn transit(&self, v: f64) -> (f64, f64) {
        let t = &self.terminator;
        let (mut q, mut c) = (0.0, 0.0);
        for (p, tt, s) in [
            (&self.power_clamp, t.ttpower, self.supplies.power_clamp),
            (&self.gnd_clamp, t.ttgnd, self.supplies.gnd_clamp),
        ] {
            if let (Some(p), true) = (p, tt > 0.0) {
                let (i, g) = p.at(v - s);
                (q, c) = (q + tt * i, c + tt * g);
            }
        }
        (q, c)
    }

    /// The settled pad voltage into `r` to `vf`; NaN if there is none (cannot happen with `r > 0`
    /// and tables whose ends are continued passively).
    pub fn dc(&self, ku: f64, kd: f64, r: f64, vf: f64) -> f64 {
        let f = |v: f64| self.current_at(v, ku, kd).0 + (v - vf) / r;
        let mut step = 1.0;
        let (mut lo, mut hi) = (vf - step, vf + step);
        for _ in 0..200 {
            let (a, b) = (f(lo) <= 0.0, f(hi) >= 0.0);
            if a && b {
                break;
            }
            step *= 2.0;
            if !a {
                lo = vf - step;
            }
            if !b {
                hi = vf + step;
            }
        }
        if !(f(lo) <= 0.0 && f(hi) >= 0.0) {
            return f64::NAN;
        }
        loop {
            let mid = lo + 0.5 * (hi - lo);
            if !(mid > lo && mid < hi) {
                return mid;
            }
            if f(mid) > 0.0 {
                hi = mid;
            } else {
                lo = mid;
            }
        }
    }
}
