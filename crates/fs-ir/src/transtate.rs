//! The complete state of a circuit at one time point of a `.tran`: what `.tran ... save`
//! keeps and `.tran ... start=` goes on from. Everything goes by name, so that it fits a circuit
//! with other values. fs-core takes it from an engine and puts it into another one.
//!
//! The file (`<deck>.fst`) is text, one block per `.step` point; its numbers read back as the same
//! bits. What a part writes as its memory may change with every version of the program, so a file
//! is read by the version that wrote it only.
//!
//! ```text
//! * fastspice .tran state 1
//! .version 1.2.0
//! .state r=50
//! .time 0.012 1e-8 0.05 1e-8
//! V<tab>out<tab>4.98
//! P<tab>L1<tab>lt:elem:L<tab>sw out<tab>8f0c...<tab>1<tab>slots<tab>flows<tab>decisions<tab>words
//! .end
//! .sum 0123456789abcdef
//! ```

use std::fmt::Write as _;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

const HEAD: &str = "* fastspice .tran state 1";

/// Extension of the file, `<deck>.fst`.
pub const EXT: &str = "fst";

/// The file with these states ([`TranState::block`]).
pub fn file(blocks: &str, version: &str) -> String {
    let t = format!("{HEAD}\n.version {version}\n{blocks}");
    let sum = crate::hash::fnv1a(t.as_bytes());
    format!("{t}.sum {sum:016x}\n")
}

/// `.tran ... save` and `then=`: when a state is kept and what goes on from it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TranSave {
    /// On the time axis of the card; `None`: at the end of the run (with `steady` the settled
    /// point). 0: the state the run starts from (`tran_start`, a point of `then=`).
    pub at: Option<f64>,
    /// `save`: it is written to a file.
    pub file: bool,
    /// `then=`: every `.step` point goes on from the state for this time. The caller of the engine
    /// makes these runs of it (fs-cli `points`); the engine refuses a circuit that still has it.
    pub then: Option<f64>,
    /// `phases=`: ... from so many states that are spread over the clock period.
    pub phases: u32,
}

/// A state with the `.step` values it belongs to.
pub type SteppedState = (Vec<(String, f64)>, Arc<TranState>);

/// The states of a file, each with its `.step` values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TranFile {
    pub states: Vec<SteppedState>,
}

/// One instance of the circuit.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PartState {
    pub name: String,
    /// Key of its device kind and, with a model, the model's type.
    pub kind: String,
    /// Names of its nodes.
    pub nodes: Vec<String>,
    /// Hash of its values and its model's: another one means that the part was changed.
    pub values: u64,
    /// It remembers something: then it must be in both circuits.
    pub keeps: bool,
    /// Its state slots.
    pub slots: Vec<f64>,
    /// Currents of its linear capacitances, then the voltages of its inductances.
    pub flows: Vec<f64>,
    /// Bit and crossing value of its decisions.
    pub decisions: Vec<(bool, f64)>,
    /// Memory outside the slots (`Group::memory_save` in fs-dev).
    pub words: Vec<u64>,
}

/// The state at one time point.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TranState {
    /// Time of the point; the sources go on from here.
    pub time: f64,
    /// Length of the last time step before it (models that keep two points need it).
    pub step: f64,
    /// `tstop` and maximum time step of the run that found it. Models that are fitted for a run
    /// (S-parameter files, lossy lines) are built with these again.
    pub scale: (f64, Option<f64>),
    /// Every unknown with its value, ground first.
    pub unknowns: Vec<(String, f64)>,
    pub parts: Vec<PartState>,
}

impl TranFile {
    pub fn text(&self, version: &str) -> String {
        let blocks: String = self.states.iter().map(|(v, s)| s.block(v)).collect();
        file(&blocks, version)
    }

    /// Reads a file that the program of this `version` wrote.
    pub fn parse(text: &str, version: &str) -> Result<TranFile, String> {
        // (a file that went through an editor or a mail program)
        let text = text.replace("\r\n", "\n");
        if !text.starts_with(HEAD) {
            return Err("it was not written by .tran ... save".into());
        }
        let cut = text.rfind(".sum ").ok_or("its end is missing")?;
        let sum = u64::from_str_radix(text[cut + 5..].trim(), 16).ok();
        if sum != Some(crate::hash::fnv1a(&text.as_bytes()[..cut])) {
            return Err("it is damaged or was changed (wrong checksum)".into());
        }
        let mut lines = text[..cut].lines().enumerate().skip(1);
        let by = lines.next().and_then(|(_, l)| l.strip_prefix(".version "));
        if by != Some(version) {
            return Err(format!(
                "fastspice {} wrote it and this is {version}: a saved state is for the version \
                 that wrote it, run the settling again",
                by.unwrap_or("?")
            ));
        }
        let mut f = TranFile::default();
        let mut open: Option<(Vec<(String, f64)>, TranState)> = None;
        for (i, l) in lines {
            row(l, &mut open, &mut f).ok_or_else(|| format!("line {} is damaged", i + 1))?;
        }
        if open.is_some() || f.states.is_empty() {
            return Err("its end is missing".into());
        }
        Ok(f)
    }

    /// The state of the `.step` values of a run, or the only one.
    pub fn pick(&self, step: &[(String, f64)]) -> Result<&Arc<TranState>, String> {
        let same = self.states.iter().find(|s| s.0 == step);
        match (same, &self.states[..]) {
            (Some(s), _) | (None, [s]) => Ok(&s.1),
            (None, all) => Err(format!(
                "it holds the states of {} .step points, none of them with the values of this run",
                all.len()
            )),
        }
    }
}

fn row(
    l: &str,
    open: &mut Option<(Vec<(String, f64)>, TranState)>,
    f: &mut TranFile,
) -> Option<()> {
    if let Some(v) = l.strip_prefix(".state") {
        let step = v.split_ascii_whitespace().map(|w| {
            let (n, x) = w.rsplit_once('=')?;
            Some((n.to_string(), x.parse().ok()?))
        });
        let step = step.collect::<Option<_>>()?;
        return open
            .replace((step, TranState::default()))
            .is_none()
            .then_some(());
    }
    if l == ".end" {
        let (step, s) = open.take()?;
        f.states.push((step, Arc::new(s)));
        return Some(());
    }
    let s = &mut open.as_mut()?.1;
    if let Some(v) = l.strip_prefix(".time ") {
        let v: Vec<f64> = numbers(v)?;
        (s.time, s.step, s.scale) = match v[..] {
            [t, h, stop] => (t, h, (stop, None)),
            [t, h, stop, max] => (t, h, (stop, Some(max))),
            _ => return None,
        };
        return Some(());
    }
    let w: Vec<&str> = l.split('\t').collect();
    match w[..] {
        ["V", name, x] => s.unknowns.push((name.into(), x.parse().ok()?)),
        [
            "P",
            name,
            kind,
            nodes,
            values,
            keeps,
            slots,
            flows,
            dec,
            words,
        ] => {
            let dec = dec.split_ascii_whitespace().map(|d| {
                let (b, x) = d.split_at_checked(1)?;
                Some((b == "+", x.parse().ok()?))
            });
            let hex = |w: &str| u64::from_str_radix(w, 16).ok();
            s.parts.push(PartState {
                name: name.into(),
                kind: kind.into(),
                nodes: nodes.split_ascii_whitespace().map(String::from).collect(),
                values: hex(values)?,
                keeps: keeps == "1",
                slots: numbers(slots)?,
                flows: numbers(flows)?,
                decisions: dec.collect::<Option<_>>()?,
                words: (words.split_ascii_whitespace().map(hex)).collect::<Option<_>>()?,
            });
        }
        _ => return None,
    }
    Some(())
}

fn numbers(t: &str) -> Option<Vec<f64>> {
    (t.split_ascii_whitespace().map(|x| x.parse().ok())).collect()
}

fn list<T>(t: &mut String, v: &[T], put: impl Fn(&mut String, &T)) {
    t.push('\t');
    for (k, x) in v.iter().enumerate() {
        if k > 0 {
            t.push(' ');
        }
        put(t, x);
    }
}

impl TranState {
    /// Its part of a file, with the `.step` values it was made with.
    pub fn block(&self, step: &[(String, f64)]) -> String {
        let mut t = String::from(".state");
        for (n, x) in step {
            let _ = write!(t, " {n}={x:e}");
        }
        let (at, h) = (self.time, self.step);
        let _ = write!(t, "\n.time {at:e} {h:e} {:e}", self.scale.0);
        if let Some(m) = self.scale.1 {
            let _ = write!(t, " {m:e}");
        }
        t.push('\n');
        for (n, x) in &self.unknowns {
            let _ = writeln!(t, "V\t{n}\t{x:e}");
        }
        let num = |t: &mut String, x: &f64| {
            let _ = write!(t, "{x:e}");
        };
        for p in &self.parts {
            let _ = write!(t, "P\t{}\t{}", p.name, p.kind);
            list(&mut t, &p.nodes, |t, n| t.push_str(n));
            let _ = write!(t, "\t{:x}\t{}", p.values, u8::from(p.keeps));
            list(&mut t, &p.slots, num);
            list(&mut t, &p.flows, num);
            list(&mut t, &p.decisions, |t, d| {
                t.push(if d.0 { '+' } else { '-' });
                num(t, &d.1);
            });
            list(&mut t, &p.words, |t, w| {
                let _ = write!(t, "{w:x}");
            });
            t.push('\n');
        }
        t.push_str(".end\n");
        t
    }

    /// `V(out)` or `out`: the voltage of a node; `I(L1)`: the current of a coil or voltage source.
    pub fn get(&self, name: &str) -> Option<f64> {
        let inner = |n: &str| {
            let n = n.to_ascii_lowercase();
            n.strip_prefix("v(")
                .and_then(|n| n.strip_suffix(')').map(String::from))
                .unwrap_or(n)
        };
        let name = inner(name);
        self.unknowns
            .iter()
            .find(|u| inner(&u.0) == name)
            .map(|u| u.1)
    }
}

impl crate::Wave {
    /// Its own time starts at `t0` of the run. `goes_on`: the run starts there or later.
    pub fn start_at(&mut self, t0: f64, goes_on: bool) -> Result<(), &'static str> {
        use crate::WaveKind;
        let shift = |a: &mut Vec<f64>, k: usize| {
            if a.len() <= k {
                a.resize(k + 1, 0.0);
            }
            a[k] = if a[k] > 0.0 { a[k] + t0 } else { t0 };
        };
        match self.kind {
            WaveKind::Pulse if self.args.len() >= 3 => shift(&mut self.args, 2),
            WaveKind::Sin if self.args.len() >= 2 => shift(&mut self.args, 3),
            WaveKind::Exp if self.args.len() < 6 => {
                return Err("needs EXP(V1 V2 Td1 Tau1 Td2 Tau2) with all six values");
            }
            WaveKind::Exp => {
                shift(&mut self.args, 2);
                shift(&mut self.args, 4);
            }
            WaveKind::Pwl => self.pwl.iter_mut().for_each(|p| p.0 += t0),
            // from a saved state on there is no time before it: the phases at its start
            WaveKind::Tones if goes_on => {
                for a in (self.args.get_mut(1..).unwrap_or(&mut [])).chunks_exact_mut(3) {
                    let turns = a[1] * t0;
                    a[2] -= 360.0 * (turns - turns.floor());
                }
            }
            WaveKind::Tones | WaveKind::Sffm | WaveKind::File => {
                return Err(
                    "works with PULSE, SIN, EXP and PWL here (TONE also with start= and then=)",
                );
            }
            WaveKind::Fra => return Err("is not for the source of .fra"),
            // (the source itself says what is missing)
            WaveKind::Pulse | WaveKind::Sin => {}
        }
        Ok(())
    }
}

impl crate::Circuit {
    /// `tstop` and maximum time step (the smaller one of `.tran` and `.options maxstep`) for models
    /// that are fitted for a run and for the defaults of EXP. A run that goes on from a saved state
    /// takes those of the run before: another fit would have other states.
    pub fn tran_scale(&self) -> Option<(f64, Option<f64>)> {
        if let Some(s) = &self.tran_start {
            return Some(s.scale);
        }
        let (tstop, tmax) = self.analyses.iter().find_map(|a| match a {
            crate::Analysis::Tran { tstop, tmax, .. } => Some((*tstop, *tmax)),
            _ => None,
        })?;
        let given = [tmax, self.options.maxstep];
        let max = given.into_iter().flatten().filter(|m| *m > 0.0);
        Some((tstop, max.reduce(|a, b| if b < a { b } else { a })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_reads_back_as_the_same_bits() {
        let s = TranState {
            time: 0.1 + 0.2,
            step: 1e-9 / 3.0,
            scale: (1.0 / 3.0, Some(1e-9)),
            unknowns: vec![
                ("0".into(), 0.0),
                ("out".into(), -0.0),
                ("i(L1)".into(), 5e-324),
            ],
            parts: vec![
                PartState {
                    name: "L1".into(),
                    kind: "lt:elem:L".into(),
                    nodes: vec!["sw".into(), "out".into()],
                    values: u64::MAX,
                    keeps: true,
                    slots: vec![f64::INFINITY, 1.0 / 3.0],
                    flows: vec![-1e300],
                    decisions: vec![(true, -0.5), (false, 2.5)],
                    words: vec![0, u64::MAX, 7],
                },
                PartState::default(),
            ],
        };
        let steps = [vec![("r".to_string(), 0.1)], vec![]];
        let f = TranFile {
            states: steps
                .iter()
                .map(|v| (v.clone(), Arc::new(s.clone())))
                .collect(),
        };
        let t = f.text("1.2");
        let back = TranFile::parse(&t, "1.2").unwrap();
        assert_eq!(back, f);
        // (-0 == 0)
        assert!(back.states[0].1.get("V(OUT)").unwrap().is_sign_negative());
        assert_eq!(TranFile::parse(&t.replace('\n', "\r\n"), "1.2").unwrap(), f);
        assert!(f.pick(&steps[0]).is_ok());
        assert!(
            f.pick(&[("r".into(), 0.2)])
                .unwrap_err()
                .contains("2 .step points")
        );
        for (bad, why) in [
            (t.replace("1e300", "2e300"), "checksum"),
            (t[..t.len() / 2].to_string(), "end is missing"),
            ("* x".into(), "not written by"),
        ] {
            assert!(
                TranFile::parse(&bad, "1.2").unwrap_err().contains(why),
                "{why}"
            );
        }
        let e = TranFile::parse(&t, "1.3").unwrap_err();
        assert!(e.contains("fastspice 1.2 wrote it"), "{e}");
    }
}
