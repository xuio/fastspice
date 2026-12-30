//! Harmonic currents of the mains, IEC 61000-3-2: the board at a clean supply, whole mains periods
//! of the settled run, and the limits of [`fs_analysis::iec61000_3_2`].

use std::sync::Arc;

use fs_analysis::cycles::PeriodSource;
use fs_analysis::iec61000_3_2::{
    self as iec, HarmonicVerdict, IecClass, IecInput, IecReport, MAX_ORDER, Status, WaveformCheck,
};
use fs_analysis::input::{Run, RunSet, Signal};
use fs_analysis::power::{self, PairSpec, PowerOptions};
use fs_libm::log10;

use super::emission::Keys;
use super::settled;
use super::{Ctx, Group, Info, OwnReader, Reader, Refuse, Setup, TestType, Verdict};
use crate::emc::deck::outer;
use crate::emc::report::{Row, Word};

pub struct Harmonics;

static INFO: Info = Info {
    name: "harmonics",
    group: Group::Emission,
    verdict: Verdict::Circuit,
    unit: "",
    standard: "IEC 61000-3-2:2018+AMD1:2020+AMD2:2024",
    summary: "harmonic currents 2 to 40 of a mains port against the limits of 'class'",
    keys: &["class", "power", "fundamental", "length", "rows"],
};

/// Mains periods that are read without the key `length`.
const PERIODS: f64 = 2.0;
/// Points per mains period: 20 in one of the 40th harmonic.
const POINTS: f64 = 800.0;

#[derive(Clone, Debug)]
struct Read {
    /// Name of a line, its voltage and its current.
    lines: Vec<(String, String, String)>,
    class: IecClass,
    power: Option<f64>,
    /// Fundamental current the manufacturer states.
    fundamental: Option<f64>,
    mains: f64,
    rows: usize,
}

impl TestType for Harmonics {
    fn info(&self) -> &'static Info {
        &INFO
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        let k = Keys(c);
        let mains = c.port.mains.ok_or(Refuse::Plan(format!(
            "harmonics are read at a mains port: give [port.{}] mains = 50",
            c.port.name
        )))?;
        let class = k.text("class")?.ok_or(Refuse::Plan(
            "class is missing: \"A\", \"B\" (portable tools), \"C\" (lighting) or \"D\" (computers, \
             monitors, television sets, some refrigerators)"
                .into(),
        ))?;
        let class = IecClass::parse(class)
            .ok_or_else(|| Refuse::Plan(format!("class: need A, B, C or D, not {class}")))?;
        let power = k.number("power")?;
        let wires = &c.port.wires;
        if wires.len() > 1 && power.is_none() {
            return Err(Refuse::Plan(
                "power is missing: with more than one phase the rated power (W) of the equipment \
                 decides the limits"
                    .into(),
            ));
        }
        let mut cards = Vec::new();
        let mut lines = Vec::new();
        for (i, w) in wires.iter().enumerate() {
            let a = format!("Vemc_a{}", i + 1);
            cards.push(format!("{a} {} {w} 0", outer(w)));
            let v = match c.port.ret.as_str() {
                "0" => format!("V({w})"),
                r => format!("V({w},{r})"),
            };
            lines.push((w.clone(), v, format!("I({a})")));
        }
        Ok(vec![Setup {
            cards,
            split: true,
            length: k.number("length")?.unwrap_or(PERIODS / mains),
            max_step: Some(1.0 / (POINTS * mains)),
            reader: Reader::Own(Arc::new(Read {
                lines,
                class,
                power,
                fundamental: k.number("fundamental")?,
                mains,
                rows: k.rows()?,
            })),
            notes: vec![
                "whole mains periods of the settled run stand for the 200 ms windows of IEC \
                 61000-4-7: a load that changes, and what lies between the harmonics, is not \
                 covered"
                    .into(),
            ],
            ..Setup::default()
        }])
    }
}

/// The notices of the evaluation speak of the options of `fastspice analyze power`.
fn words(s: &str) -> String {
    s.replace("--power", "the key power")
        .replace("--fundamental-current", "the key fundamental")
}

fn milli(name: String, value: f64, limit: f64, passes: bool) -> Row {
    let mut r = Row::new(&name);
    r.word = if passes { Word::Pass } else { Word::Fail };
    r.reading = Some(1e3 * value);
    r.limit = Some(1e3 * limit);
    r.unit = "mA".into();
    r.margin_db = Some(20.0 * log10(limit / value));
    r
}

/// The rows of one line, without its name.
fn judged(e: &IecReport, irms: f64, rows: usize) -> Vec<Row> {
    let whole = |word: Word, why: String| {
        let mut r = Row::new("harmonics");
        r.word = word;
        r.reason = why;
        vec![r]
    };
    let all = |sep: &str| (e.notices.iter().map(|n| words(n)).collect::<Vec<_>>()).join(sep);
    if irms > 16.0 {
        return whole(Word::Incomplete, all("; "));
    }
    if e.no_limits {
        return whole(Word::Pass, all("; "));
    }
    let Some(set) = e.chosen.map(|c| &e.alternatives[c]) else {
        return whole(Word::Incomplete, all("; "));
    };
    let counts = |h: &&HarmonicVerdict| {
        h.current > 0.0 && !matches!(h.status, Status::NoLimit | Status::Ignored)
    };
    let mut l: Vec<&HarmonicVerdict> = set.harmonics.iter().filter(counts).collect();
    let part = |h: &HarmonicVerdict| h.ratio.unwrap_or(0.0);
    l.sort_by(|a, b| part(b).total_cmp(&part(a)));
    l.sort_by_key(|h| h.status != Status::Fail);
    let mut out: Vec<Row> = (l.iter().take(rows))
        .map(|h| {
            let limit = h.limit.unwrap_or(0.0);
            let name = format!("harmonic {}", h.order);
            match h.status {
                Status::PohcExempt => {
                    let mut r = milli(name, h.current, 1.5 * limit, true);
                    r.at.push((
                        "150 % of the limit,".into(),
                        "allowed because the partial odd harmonic current is low (6.3.3.4)".into(),
                    ));
                    r
                }
                s => milli(name, h.current, limit, s != Status::Fail),
            }
        })
        .collect();
    for (what, ok) in &set.conditions {
        let mut r = Row::new("condition");
        r.word = if *ok { Word::Pass } else { Word::Fail };
        r.reason = what.clone();
        out.push(r);
    }
    if out.is_empty() {
        out = whole(
            Word::Pass,
            "every harmonic with a limit is below 5 mA or 0.6 % of the current, which does not \
             count (6.3.3.4)"
                .into(),
        );
    }
    let first = &mut out[0];
    first.at.push(("limits of".into(), set.rule.clone()));
    first
        .at
        .extend((e.notices.iter()).map(|n| ("note:".to_string(), words(n))));
    out
}

impl OwnReader for Read {
    fn signals(&self) -> Vec<String> {
        let l = self.lines.iter();
        l.flat_map(|l| [l.1.clone(), l.2.clone()]).collect()
    }

    fn read(&self, t: &[f64], y: &[Vec<f64>]) -> Result<Vec<(String, f64)>, String> {
        let names: Vec<String> = self.lines.iter().map(|l| l.2.clone()).collect();
        let currents: Vec<Vec<f64>> = y.iter().skip(1).step_by(2).cloned().collect();
        let s = settled::find(t, &names, &currents, Some(1.0 / self.mains))?;
        let mut out = vec![("drift".to_string(), s.drift)];
        let eps = 1e-6 / self.mains;
        let w = (s.cycles.window(Some(s.from - eps), None, None)).ok_or("no whole mains period")?;
        for (k, p) in y.chunks(2).enumerate() {
            let [v, i] = p else {
                return Err("a line without a current".into());
            };
            let signal = |name: &str, unit: &str, y: &Vec<f64>| Signal {
                name: name.into(),
                unit: unit.into(),
                y: y.clone(),
            };
            let set = RunSet {
                source: String::new(),
                runs: vec![Run {
                    step: 1,
                    label: None,
                    x: t.to_vec(),
                    signals: vec![signal("V(l)", "V", v), signal("I(l)", "A", i)],
                }],
            };
            let o = PowerOptions {
                pairs: vec![PairSpec {
                    name: "in".into(),
                    v_plus: "V(l)".into(),
                    v_minus: None,
                    i: "I(l)".into(),
                    i_negate: false,
                }],
                period: PeriodSource::Freq(self.mains),
                from: Some(w.t0 - eps),
                // judged above
                settle: false,
                ..PowerOptions::default()
            };
            o.validate()?;
            let r = power::analyze(&set, &o);
            let r = r.runs.into_iter().next().ok_or("no run")?;
            if let Some(e) = r.error {
                return Err(e);
            }
            let p = r.pairs.first().ok_or("no pair")?;
            let line = &self.lines[k].0;
            let (Some(watt), Some(irms), false) = (p.p, p.irms, p.i_harmonics.is_empty()) else {
                return Err(format!("{line}: no harmonics: {}", r.notices.join("; ")));
            };
            if watt.is_nan() || watt <= 0.0 {
                return Err(format!(
                    "{line} takes no power from the supply ({watt:.3e} W): check wires, return \
                     and outside of the port"
                ));
            }
            let mut put = |n: &str, x: f64| out.push((format!("{k}.{n}"), x));
            put("power", watt);
            put("irms", irms);
            for (n, x) in [("pf", p.pf), ("v1", p.v1)] {
                if let Some(x) = x {
                    put(n, x);
                }
            }
            for (h, x) in p.i_harmonics.iter().enumerate() {
                put(&format!("h{h}"), *x);
            }
            let (hv, hi) = (
                power::harmonics(t, v, &w, 1)?,
                power::harmonics(t, i, &w, 1)?,
            );
            if let Ok(c) = iec::waveform_rule(&hi.samples, w.n_cycles, hv.phase[1]) {
                put("reach", c.threshold_angle);
                put("peak", c.peak_angle);
                put("fall", c.fall_angle);
                put("shape", f64::from(u8::from(c.pass)));
            }
        }
        Ok(out)
    }

    fn rows(&self, values: &[(String, f64)]) -> Vec<Row> {
        let all = |n: &str| values.iter().find(|v| v.0 == n).map(|v| v.1);
        let mut out = Vec::new();
        for (k, line) in self.lines.iter().enumerate() {
            let get = |n: &str| all(&format!("{k}.{n}"));
            let (Some(watt), Some(irms)) = (get("power"), get("irms")) else {
                continue;
            };
            let harmonics: Vec<f64> = (0..=MAX_ORDER)
                .map(|h| get(&format!("h{h}")).unwrap_or(f64::NAN))
                .collect();
            if harmonics.iter().any(|h| !h.is_finite()) {
                continue;
            }
            let shape = match (get("reach"), get("peak"), get("fall"), get("shape")) {
                (Some(threshold_angle), Some(peak_angle), Some(fall_angle), Some(ok)) => {
                    Ok(WaveformCheck {
                        threshold_angle,
                        peak_angle,
                        fall_angle,
                        pass: ok == 1.0,
                    })
                }
                _ => Err("the current has no shape to judge".into()),
            };
            let e = iec::evaluate(&IecInput {
                class: self.class,
                irms,
                power: self.power.unwrap_or(watt),
                power_given: self.power.is_some(),
                measured_power: watt,
                i1_ref: self.fundamental.unwrap_or(harmonics[1]),
                i1_given: self.fundamental.is_some(),
                pf: get("pf"),
                waveform: shape,
                freq: self.mains,
                v1: get("v1"),
                harmonics,
            });
            for mut r in judged(&e, irms, self.rows) {
                if self.lines.len() > 1 {
                    r.at.insert(0, ("line".into(), line.0.clone()));
                }
                settled::doubt(&mut r, all("drift").unwrap_or(0.0), 0.0);
                out.push(r);
            }
        }
        out
    }
}
