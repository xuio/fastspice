//! Voltage changes and flicker, IEC 61000-3-3: the board behind the reference impedance. One run
//! shows every state of the load (the deck switches it); the plan says how long each state lasts
//! and in what order they follow, and [`fs_analysis::flicker`] reads two hours of that.

use std::sync::Arc;

use fs_analysis::cycles::value_at;
use fs_analysis::flicker::{self, Changes, Observe, Report, Sequence, State, Switching};
use fs_emi::standards::iec61000_3_3 as s33;
use fs_libm::log10;

use super::emission::Keys;
use super::{Ctx, Group, Info, OwnReader, Reader, Refuse, Setup, TestType, Verdict, place};
use crate::emc::deck::{RET, outer};
use crate::emc::report::{Row, Word};
use crate::emcnet;
use crate::study_file::{Data, Node, number};

pub struct Flicker;

static INFO: Info = Info {
    name: "flicker",
    group: Group::Emission,
    verdict: Verdict::Circuit,
    unit: "",
    standard: s33::STANDARD,
    summary: "voltage changes and flicker of a load that switches: dc, dmax, d(t), Pst, Plt",
    keys: &["states", "sequence", "repeat", "nominal", "switching"],
};

/// The reference impedance is that of a mains with this frequency.
const MAINS: f64 = 50.0;
/// A state has to stand still at the end of its time window: change of the voltage from one mains
/// period to the next, as a part of the nominal voltage. 0.2 % ten times a second is already
/// visible flicker.
const STILL: f64 = 2e-4;
/// The voltage at the port is this near to `nominal`, else one of the two is wrong.
const NEAR: f64 = 0.2;
/// The margin of something that does not happen at all (dB).
const MOST: f64 = 100.0;

#[derive(Clone, Debug)]
struct Read {
    /// Name of a line and its voltage.
    lines: Vec<(String, String)>,
    /// Name, from, to (s of the run).
    states: Vec<(String, f64, f64)>,
    steps: Vec<(usize, f64)>,
    repeat: bool,
    nominal: f64,
    switching: Switching,
}

fn plan<T>(m: impl Into<String>) -> Result<T, Refuse> {
    Err(Refuse::Plan(m.into()))
}

/// `states = { on = ["0.3", "0.6"] }`
fn states(k: &Keys<'_>) -> Result<Vec<(String, f64, f64)>, Refuse> {
    let Some(e) = k.get("states") else {
        return plan(
            "states is missing: where in the run the board is in which state, as { on = [\"0.3\", \
             \"0.6\"], off = [\"0.8\", \"1\"] } (s)",
        );
    };
    let Data::Table(t) = &e.value.data else {
        return plan("states: need { NAME = [from, to], ... }");
    };
    let mut out = Vec::new();
    for s in &t.0 {
        let times = match &s.value.data {
            Data::List(l) if l.len() == 2 => number(&l[0]).zip(number(&l[1])),
            _ => None,
        };
        let Some((a, b)) = times.filter(|(a, b)| *a >= 0.0 && *b >= a + 3.0 / MAINS * 0.999) else {
            return plan(format!(
                "states: {}: need [from, to] in seconds of the run, at least three mains periods",
                s.key
            ));
        };
        out.push((s.key.clone(), a, b));
    }
    Ok(out)
}

/// `sequence = [["on", 2], ["off", 10]]`
fn sequence(k: &Keys<'_>, states: &[(String, f64, f64)]) -> Result<Vec<(usize, f64)>, Refuse> {
    let Some(e) = k.get("sequence") else {
        return plan(
            "sequence is missing: which state follows which and for how long, as [[\"on\", 2], \
             [\"off\", 10]] (s)",
        );
    };
    let step = |n: &Node| -> Option<(String, f64)> {
        match &n.data {
            Data::List(l) if l.len() == 2 => match (&l[0].data, number(&l[1])) {
                (Data::Text(s), Some(t)) if t > 0.0 => Some((s.clone(), t)),
                _ => None,
            },
            _ => None,
        }
    };
    let steps = match &e.value.data {
        Data::List(l) if !l.is_empty() => l.iter().map(step).collect::<Option<Vec<_>>>(),
        _ => None,
    };
    let Some(steps) = steps else {
        return plan("sequence: need [[\"STATE\", seconds], ...]");
    };
    steps
        .into_iter()
        .map(|(name, time)| {
            let i = states.iter().position(|s| s.0 == name);
            let i = i.ok_or_else(|| {
                Refuse::Plan(format!("sequence: there is no state {name} in states"))
            })?;
            Ok((i, time))
        })
        .collect()
}

impl TestType for Flicker {
    fn info(&self) -> &'static Info {
        &INFO
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        let k = Keys(c);
        match c.port.mains {
            Some(f) if f == MAINS => {}
            Some(f) => {
                return Err(Refuse::NotYet(format!(
                    "the reference impedance of IEC 61000-3-3 is that of a 230 V / 50 Hz mains, not \
                     of {f} Hz"
                )));
            }
            None => {
                return plan(format!(
                    "flicker is read at a mains port: give [port.{}] mains = 50",
                    c.port.name
                ));
            }
        }
        let n = c.port.wires.len() + 1;
        let net = emcnet::find(&format!("zref_{n}")).ok_or_else(|| {
            Refuse::NotYet(
                "the reference impedance is for one or three phases and a neutral".into(),
            )
        })?;
        let Some(nominal) = k.number("nominal")? else {
            return plan(
                "nominal is missing: the rated voltage from phase to neutral, as 230 (V rms)",
            );
        };
        let switching = match k.text("switching")? {
            None | Some("any") => Switching::Any,
            Some("manual") => Switching::Manual,
            Some("attended") => Switching::Attended,
            Some(s) => {
                return plan(format!(
                    "switching: need \"any\", \"manual\" (by hand, or more than twice a day with a \
                     delayed restart) or \"attended\" (at most twice a day), not {s}"
                ));
            }
        };
        let repeat = match k.get("repeat").map(|e| &e.value.data) {
            None => true,
            Some(Data::Bool(b)) => *b,
            Some(_) => return plan("repeat: need true or false"),
        };
        let states = states(&k)?;
        let steps = sequence(&k, &states)?;
        let (mut cards, mut notes) = (Vec::new(), Vec::new());
        let lines: Vec<(String, String)> = (c.port.wires.iter())
            .map(|w| (w.clone(), outer(w)))
            .chain([(c.port.ret.clone(), RET.to_string())])
            .collect();
        let nodes: Vec<String> = (lines.iter().map(|l| l.0.clone()))
            .chain(lines.iter().map(|l| l.1.clone()))
            .collect();
        place(net, "zref", &nodes, "", &mut cards, &mut notes);
        let text: Vec<String> = (steps.iter())
            .map(|(i, t)| format!("{} {t} s", states[*i].0))
            .collect();
        notes.push(format!(
            "two hours of: {}{}",
            text.join(", "),
            if repeat {
                ", again and again"
            } else {
                ", once"
            }
        ));
        Ok(vec![Setup {
            cards,
            split: true,
            split_return: true,
            // the states are in the run up to `settle`
            length: 0.0,
            max_step: Some(1.0 / (200.0 * MAINS)),
            reader: Reader::Own(Arc::new(Read {
                lines: (c.port.wires.iter())
                    .map(|w| {
                        let v = match c.port.ret.as_str() {
                            "0" => format!("V({w})"),
                            r => format!("V({w},{r})"),
                        };
                        (w.clone(), v)
                    })
                    .collect(),
                states,
                steps,
                repeat,
                nominal,
                switching,
            })),
            notes,
            ..Setup::default()
        }])
    }
}

impl Read {
    /// The voltage of a state, from its beginning on.
    fn state(&self, t: &[f64], v: &[f64], k: usize) -> Result<State, String> {
        let (name, a, b) = &self.states[k];
        let end = t.last().copied().unwrap_or(0.0);
        if *b > end * (1.0 + 1e-9) {
            return Err(format!(
                "state {name} ends at {b} s and the run at {end} s; make settle longer"
            ));
        }
        let n = t.partition_point(|x| x < b);
        let (mut time, mut volt) = (t[..n].to_vec(), v[..n].to_vec());
        time.push(*b);
        volt.push(value_at(t, v, *b));
        let shape = flicker::half_cycle_rms(&time, &volt, MAINS, self.nominal, *a)?;
        let u: Vec<f64> = shape.iter().step_by(2).map(|p| p.1).collect();
        let [.., p, q, r, s] = u[..] else {
            return Err(format!("state {name} is too short"));
        };
        let last = 0.5 * (r + s);
        if (last - 1.0).abs() > NEAR {
            return Err(format!(
                "state {name}: the voltage at the port is {:.1} V and nominal is {} V",
                last * self.nominal,
                self.nominal
            ));
        }
        let moves = (last - 0.5 * (p + q)).abs();
        if moves > STILL {
            return Err(format!(
                "state {name}: the voltage still changes by {:.2} % per mains period at the end of \
                 its time; make it longer",
                100.0 * moves
            ));
        }
        Ok(State {
            name: name.clone(),
            shape,
        })
    }
}

impl OwnReader for Read {
    fn signals(&self) -> Vec<String> {
        self.lines.iter().map(|l| l.1.clone()).collect()
    }

    fn read(&self, t: &[f64], y: &[Vec<f64>]) -> Result<Vec<(String, f64)>, String> {
        let lamp = flicker::lamp(MAINS)?;
        let mut out = Vec::new();
        for (k, v) in y.iter().enumerate() {
            let states = (0..self.states.len()).map(|i| self.state(t, v, i));
            let r = flicker::analyze(
                &Sequence {
                    states: states.collect::<Result<_, _>>()?,
                    steps: self.steps.clone(),
                    repeat: self.repeat,
                },
                lamp,
                Observe::Long,
            )?;
            let c = &r.changes;
            let mut put = |n: &str, x: f64| out.push((format!("{k}.{n}"), x));
            put("dc", c.dc);
            put("dmax", c.dmax);
            put("over", c.over);
            put("steady", f64::from(u8::from(c.steady)));
            put("pst", r.worst_pst());
            put("plt", r.plt.ok_or("no Plt")?);
        }
        Ok(out)
    }

    fn rows(&self, values: &[(String, f64)]) -> Vec<Row> {
        let mut out = Vec::new();
        for (k, line) in self.lines.iter().enumerate() {
            let get = |n: &str| {
                let name = format!("{k}.{n}");
                (values.iter().find(|v| v.0 == name)).map(|v| v.1)
            };
            let all = ["dc", "dmax", "over", "steady", "pst", "plt"].map(get);
            let [
                Some(dc),
                Some(dmax),
                Some(over),
                Some(steady),
                Some(pst),
                plt,
            ] = all
            else {
                continue;
            };
            let steady = steady == 1.0;
            let report = Report {
                changes: Changes {
                    dc,
                    dmax,
                    over,
                    steady,
                },
                pst: vec![pst],
                plt,
                notes: Vec::new(),
            };
            for l in flicker::judge(&report, self.switching) {
                let mut r = Row::new(l.name);
                r.word = match l.value.is_finite() {
                    true if l.ok() => Word::Pass,
                    true => Word::Fail,
                    false => Word::Incomplete,
                };
                r.reading = Some(l.value);
                r.limit = Some(l.limit);
                r.unit = l.unit.into();
                r.margin_db = Some(match l.value > 0.0 {
                    true => fs_spec::fmin(20.0 * log10(l.limit / l.value), MOST),
                    false => MOST,
                });
                if self.lines.len() > 1 {
                    r.at.push(("line".into(), line.0.clone()));
                }
                r.at.push((
                    "reading".into(),
                    format!("{:.3} {}", l.value, l.unit).trim_end().into(),
                ));
                if l.name == "dmax" && !steady {
                    r.at.push((
                        "note:".into(),
                        "the voltage never stands still for a second: dmax is its whole range, dc is \
                         not defined"
                            .into(),
                    ));
                }
                out.push(r);
            }
        }
        out
    }
}
