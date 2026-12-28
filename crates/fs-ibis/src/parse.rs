//! Pass 2: one block into typed data. Nothing is repaired: what cannot be read becomes a note of
//! level error, and [`Ibis::part`] refuses a model that has one.

use crate::data::*;
use crate::index::{Item, Kind, Named, text};
use crate::keyword::{Class, class};
use crate::num::number;
use crate::{Error, Ibis, Level, Limits, Note, fmax};
use std::collections::{BTreeMap, BTreeSet};

const NA: f64 = f64::NAN;
const NAS: Tri = [NA; 3];
/// Code of the notice about a part of a model that is not needed for a simulation.
pub(crate) const UNUSED: &str = "not-used";
/// Two rows at the same place are one row when they differ by at most this part of the largest
/// value of their column: the last digit of a table with four digits.
const SAME_ROW: f64 = 1e-4;
/// Rows of an I/V table closer than this (V) are at the same place, unless the current makes a real
/// step there: more than this part of the largest one.
const SAME_VOLT: f64 = 1e-9;
const SMALL_STEP: f64 = 1e-2;
/// Notes per block; the last one says that there are more.
const MAX_NOTES: usize = 100;

fn tokens(t: &[u8]) -> Vec<&[u8]> {
    t.split(|&c| c == b' ' || c == b'\t' || c == b'=')
        .filter(|s| !s.is_empty())
        .collect()
}

/// Blank-separated words, `=` is an ordinary character (names of pins, signals, models).
fn words(t: &[u8]) -> Vec<&[u8]> {
    t.split(u8::is_ascii_whitespace)
        .filter(|s| !s.is_empty())
        .collect()
}

/// Splits `first rest of the line`.
fn first_word(t: &[u8]) -> (String, String) {
    let n = t
        .iter()
        .position(u8::is_ascii_whitespace)
        .unwrap_or(t.len());
    (text(&t[..n]), text(t[n..].trim_ascii()))
}

struct Notes {
    subject: String,
    list: Vec<Note>,
}

impl Notes {
    fn new(subject: String) -> Notes {
        Notes {
            subject,
            list: vec![],
        }
    }
    fn add(&mut self, level: Level, code: &'static str, line: usize, msg: impl Into<String>) {
        if self.list.len() > MAX_NOTES {
            // an error must stay one, whatever came before it
            let last = &mut self.list[MAX_NOTES];
            last.level = last.level.max(level);
            return;
        }
        let full = self.list.len() == MAX_NOTES;
        self.list.push(Note {
            level,
            code: if full { "more-notes" } else { code },
            line,
            subject: self.subject.clone(),
            msg: if full {
                "more findings of this kind are not listed".into()
            } else {
                msg.into()
            },
        });
    }
    fn error(&mut self, code: &'static str, line: usize, msg: impl Into<String>) {
        self.add(Level::Error, code, line, msg);
    }
    fn warn(&mut self, code: &'static str, line: usize, msg: impl Into<String>) {
        self.add(Level::Warning, code, line, msg);
    }

    /// A number or NaN with an error note.
    fn num(&mut self, line: usize, what: &str, s: Option<&&[u8]>) -> f64 {
        let Some(s) = s else {
            self.error("bad-number", line, format!("{what}: the value is missing"));
            return NA;
        };
        match number(s) {
            Some(n) => {
                if let Some(c) = n.odd_unit {
                    self.warn(
                        "odd-unit",
                        line,
                        format!(
                            "{what}: '{}' is read as {} ('{c}' is no scaling factor of the format; \
                             they are case-sensitive)",
                            text(s),
                            n.value
                        ),
                    );
                }
                n.value
            }
            None => {
                self.error(
                    "bad-number",
                    line,
                    format!("{what}: '{}' is not a number", text(&s[..s.len().min(40)])),
                );
                NA
            }
        }
    }

    /// typ, min, max; missing columns are `NA`.
    fn tri(&mut self, line: usize, what: &str, t: &[&[u8]]) -> Tri {
        let mut v = NAS;
        v[0] = self.num(line, what, t.first());
        for (v, x) in v.iter_mut().zip(t).skip(1) {
            *v = self.num(line, what, Some(x));
        }
        if t.len() == 1 || t.len() == 2 {
            self.add(
                Level::Notice,
                "columns",
                line,
                format!(
                    "{what}: {} of 3 columns; the others are read as NA",
                    t.len()
                ),
            );
        }
        if t.first().is_some_and(|s| s.eq_ignore_ascii_case(b"NA")) {
            self.error("typ-na", line, format!("{what}: the typ column is NA"));
        }
        v
    }
}

/// A table while it is read.
struct Rows {
    what: &'static str,
    table: Table,
    /// Rows of the format and of this reader.
    normal: usize,
    limit: usize,
    /// Time axis: must rise.
    time: bool,
    /// Largest difference between two rows at the same place, per column, with line and place.
    double: [(f64, usize, f64); 3],
}

impl Rows {
    fn new(what: &'static str, line: usize, normal: usize, limit: usize, time: bool) -> Rows {
        Rows {
            what,
            table: Table {
                line,
                ..Table::default()
            },
            normal,
            limit,
            time,
            double: [(0.0, 0, 0.0); 3],
        }
    }

    fn row(&mut self, n: &mut Notes, line: usize, t: &[&[u8]]) {
        let w = self.what;
        if self.table.x.len() == self.limit {
            // reported once, by the first row too many
            if self.normal > 0 {
                n.error(
                    "rows",
                    line,
                    format!("[{w}] has more than {} rows", self.limit),
                );
                self.normal = 0;
            }
            return;
        }
        if t.len() != 4 {
            let what = if t.len() < 4 { "read as NA" } else { "ignored" };
            n.warn(
                "columns",
                line,
                format!(
                    "[{w}] row with {} of 4 columns; the others are {what}",
                    t.len()
                ),
            );
        }
        let x = n.num(line, w, t.first());
        if x.is_nan() {
            if number(t[0]).is_some() {
                n.error("bad-number", line, format!("[{w}]: NA on the first axis"));
            }
            return;
        }
        let mut y = NAS;
        for (y, x) in y.iter_mut().zip(&t[1..]) {
            *y = n.num(line, w, Some(x));
        }
        let (tx, ty) = (&mut self.table.x, &mut self.table.y);
        if let Some(&last) = tx.last() {
            let m = tx.len() - 1;
            if x == last {
                let same = (0..3).all(|k| ty[k][m].to_bits() == y[k].to_bits());
                if same {
                    let msg = format!("[{w}]: two rows at {x:e} with the same values; one is used");
                    n.warn("double-row", line, msg);
                } else {
                    // the size of the column is known at the end
                    for k in 0..3 {
                        let d = match (ty[k][m].is_nan(), y[k].is_nan()) {
                            (true, true) => 0.0,
                            (false, false) => (y[k] - ty[k][m]).abs(),
                            _ => f64::INFINITY,
                        };
                        if d > self.double[k].0 {
                            self.double[k] = (d, line, x);
                        }
                    }
                }
                return;
            }
            let up = if m == 0 || self.time {
                true
            } else {
                tx[1] > tx[0]
            };
            if (x > last) != up && (m > 0 || self.time) {
                n.error(
                    "axis",
                    line,
                    format!("[{w}]: the first column is not monotone ({last:e}, then {x:e})"),
                );
                return;
            }
        }
        tx.push(x);
        for k in 0..3 {
            ty[k].push(y[k]);
        }
    }

    fn finish(self, n: &mut Notes) -> Table {
        let (w, mut t) = (self.what, self.table);
        let top = [0, 1, 2].map(|k| t.y[k].iter().fold(0.0, |m, y| fmax(m, y.abs())));
        let same = if self.time { SAME_ROW } else { SMALL_STEP };
        let apart = |k: usize| self.double[k].0 > same * top[k];
        let differ = |d: f64| {
            if d <= SAME_ROW {
                "differ by rounding only".into()
            } else {
                format!("differ by {:.2} % of the largest value", 100.0 * d)
            }
        };
        if !self.time {
            // between such rows noise would be a slope of a million siemens
            let near = |t: &Table, i: usize| {
                if (t.x[i] - t.x[i - 1]).abs() > SAME_VOLT {
                    return None;
                }
                let mut step = 0.0;
                for (y, top) in t.y.iter().zip(top) {
                    let (a, b) = (y[i - 1], y[i]);
                    if a.is_nan() != b.is_nan() {
                        return None;
                    }
                    if a != b && !a.is_nan() {
                        step = fmax(step, (a - b).abs() / top);
                    }
                }
                (step <= SMALL_STEP).then_some(step)
            };
            let mut i = 1;
            while i < t.x.len() {
                if let Some(d) = near(&t, i) {
                    let x = t.x.remove(i);
                    for y in &mut t.y {
                        y.remove(i);
                    }
                    let msg = format!("[{w}]: two rows at {x:e} {}; the first is used", differ(d));
                    n.warn("double-row", t.line, msg);
                } else {
                    i += 1;
                }
            }
        }
        let rows = t.x.len();
        let double = |k: &usize| self.double[*k].1 > 0;
        if let Some(k) = (0..3).filter(double).find(|k| apart(*k)) {
            let (_, line, x) = self.double[k];
            let msg = format!("[{w}]: two rows at {x:e} with different values");
            n.error("double-row", line, msg);
        } else if let Some(k) = (0..3).find(double) {
            let (d, line, x) = self.double[k];
            let d = if d > 0.0 { d / top[k] } else { 0.0 };
            let msg = format!("[{w}]: two rows at {x:e} {}; the first is used", differ(d));
            n.warn("double-row", line, msg);
        }
        if rows < 2 {
            n.error(
                "rows",
                t.line,
                format!("[{w}] needs at least 2 rows, it has {rows}"),
            );
        } else if self.normal > 0 && rows > self.normal {
            n.add(
                Level::Notice,
                "rows",
                t.line,
                format!(
                    "[{w}] has {rows} rows (the format allows {}); all are used",
                    self.normal
                ),
            );
        }
        for c in Corner::ALL {
            let y = &t.y[c as usize];
            if rows < 2 {
                break;
            }
            if t.missing(c) {
                if c == Corner::Typ {
                    n.error("typ-na", t.line, format!("[{w}]: the typ column is NA"));
                }
            } else if y[0].is_nan() || y[rows - 1].is_nan() {
                n.error(
                    "table-end",
                    t.line,
                    format!("[{w}]: the {} column starts or ends with NA", c.name()),
                );
            }
        }
        t
    }
}

/// Where the rows that follow belong.
#[derive(Clone, Copy, PartialEq)]
enum To {
    Nothing,
    Setting,
    Iv(usize),
    Wave,
    Composite,
    Pulse(usize),
    Ramp,
    Spec,
    Thresholds,
    AddSubmodel,
    CornerC,
    Delay,
    Trigger,
    /// A keyword whose three values may stand on the next line.
    Tri(usize),
}

const IV: [&str; 6] = [
    "pullup",
    "pulldown",
    "power clamp",
    "gnd clamp",
    "isso pu",
    "isso pd",
];
const TRI: [&str; 13] = [
    "temperature range",
    "voltage range",
    "pullup reference",
    "pulldown reference",
    "power clamp reference",
    "gnd clamp reference",
    "external reference",
    "rgnd",
    "rpower",
    "rac",
    "cac",
    "ttgnd",
    "ttpower",
];
const C_COMP: [&str; 5] = [
    "c_comp",
    "c_comp_pullup",
    "c_comp_pulldown",
    "c_comp_power_clamp",
    "c_comp_gnd_clamp",
];

fn empty_model(name: &str, line: usize) -> Model {
    Model {
        name: name.into(),
        line,
        model_type: None,
        submodel_type: None,
        inverting: false,
        enable_active_low: false,
        vinl: NA,
        vinh: NA,
        vmeas: NA,
        vref: NA,
        cref: NA,
        rref: NA,
        c_comp: [None; 5],
        c_comp_corner: [None; 5],
        temperature: None,
        voltage_range: None,
        pullup_reference: None,
        pulldown_reference: None,
        power_clamp_reference: None,
        gnd_clamp_reference: None,
        external_reference: None,
        rgnd: None,
        rpower: None,
        rac: None,
        cac: None,
        ttgnd: None,
        ttpower: None,
        pullup: None,
        pulldown: None,
        power_clamp: None,
        gnd_clamp: None,
        isso_pu: None,
        isso_pd: None,
        ramp: None,
        waveforms: vec![],
        spec: vec![],
        thresholds: None,
        submodels: vec![],
        initial_delay: [None; 2],
        trigger: [None; 3],
        power_pulse: None,
        gnd_pulse: None,
        unsupported: vec![],
        notes: vec![],
    }
}

struct ModelReader<'a> {
    m: Model,
    n: Notes,
    lim: &'a Limits,
    submodel: bool,
    rows: Option<(To, Rows)>,
    /// Settings already given in the open waveform.
    fixture: bool,
}

impl ModelReader<'_> {
    fn close(&mut self) {
        let Some((to, rows)) = self.rows.take() else {
            return;
        };
        let line = rows.table.line;
        let t = rows.finish(&mut self.n);
        let m = &mut self.m;
        let slot = match to {
            To::Iv(0) => &mut m.pullup,
            To::Iv(1) => &mut m.pulldown,
            To::Iv(2) => &mut m.power_clamp,
            To::Iv(3) => &mut m.gnd_clamp,
            To::Iv(4) => &mut m.isso_pu,
            To::Iv(_) => &mut m.isso_pd,
            To::Pulse(0) => &mut m.power_pulse,
            To::Pulse(_) => &mut m.gnd_pulse,
            To::Wave => {
                m.waveforms.last_mut().expect("opened with the table").table = t;
                return;
            }
            _ => {
                &mut m
                    .waveforms
                    .last_mut()
                    .expect("checked at the keyword")
                    .composite
            }
        };
        if slot.is_some() {
            self.n.error("twice", line, "the same table is given twice");
        } else {
            *slot = Some(t);
        }
    }

    fn keyword(&mut self, k: &str, arg: &[u8], line: usize) -> To {
        self.close();
        if let Some(i) = IV.iter().position(|x| *x == k) {
            self.rows = Some((
                To::Iv(i),
                Rows::new(IV[i], line, 100, self.lim.iv_rows, false),
            ));
            return To::Iv(i);
        }
        if let Some(i) = TRI.iter().position(|x| *x == k) {
            let t = tokens(arg);
            if !t.is_empty() {
                self.tri(i, line, &t);
                return To::Nothing;
            }
            return To::Tri(i);
        }
        let lim = self.lim.waveform_rows;
        match k {
            "rising waveform" | "falling waveform" => {
                if self.m.waveforms.len() >= self.lim.waveforms {
                    let m = format!("more than {} waveform tables", self.lim.waveforms);
                    self.n.error("waveforms", line, m);
                    return To::Nothing;
                }
                let rising = k == "rising waveform";
                self.m.waveforms.push(Waveform {
                    line,
                    rising,
                    r_fixture: NA,
                    v_fixture: NAS,
                    c_fixture: 0.0,
                    l_fixture: 0.0,
                    r_dut: 0.0,
                    l_dut: 0.0,
                    c_dut: 0.0,
                    table: Table::default(),
                    composite: None,
                });
                let w = if rising {
                    "Rising Waveform"
                } else {
                    "Falling Waveform"
                };
                self.rows = Some((To::Wave, Rows::new(w, line, 1000, lim, true)));
                self.fixture = true;
                To::Wave
            }
            "composite current" => match self.m.waveforms.last() {
                Some(w) if w.composite.is_none() => {
                    let r = Rows::new("Composite Current", line, 1000, lim, true);
                    self.rows = Some((To::Composite, r));
                    To::Composite
                }
                _ => {
                    let m = "[Composite Current] does not follow a waveform table";
                    self.n.error("composite", line, m);
                    To::Nothing
                }
            },
            "power pulse table" | "gnd pulse table" => {
                let i = usize::from(k == "gnd pulse table");
                let w = ["POWER Pulse Table", "GND Pulse Table"][i];
                self.rows = Some((
                    To::Pulse(i),
                    Rows::new(w, line, 100, self.lim.iv_rows, true),
                ));
                To::Pulse(i)
            }
            "ramp" => {
                if self.m.ramp.is_some() {
                    self.n.error("twice", line, "[Ramp] is given twice");
                }
                self.m.ramp = Some(Ramp {
                    line,
                    r_load: 50.0,
                    rise: [(NA, NA); 3],
                    fall: [(NA, NA); 3],
                });
                To::Ramp
            }
            "model spec" => To::Spec,
            "receiver thresholds" => {
                self.m.thresholds = Some(ReceiverThresholds {
                    line,
                    vth: NA,
                    vth_min: NA,
                    vth_max: NA,
                    vinh_ac: NA,
                    vinh_dc: NA,
                    vinl_ac: NA,
                    vinl_dc: NA,
                    threshold_sensitivity: NA,
                    reference_supply: None,
                    vcross_low: NA,
                    vcross_high: NA,
                    vdiff_ac: NA,
                    vdiff_dc: NA,
                    tslew_ac: NA,
                    tdiffslew_ac: NA,
                });
                To::Thresholds
            }
            "add submodel" => To::AddSubmodel,
            "c comp corner" => To::CornerC,
            "initial delay" => To::Delay,
            "submodel spec" => To::Trigger,
            _ => {
                match class(k) {
                    Class::Text => {}
                    _ if k.starts_with("end ") => {}
                    Class::Unused => self.n.add(
                        Level::Notice,
                        UNUSED,
                        line,
                        format!(
                            "[{k}] is not used: the model is its tables, without the equalisation \
                             that program would add"
                        ),
                    ),
                    c => self.unsupported(k, line, c),
                }
                To::Nothing
            }
        }
    }

    fn unsupported(&mut self, what: &str, line: usize, class: Class) {
        // a keyword of the format in the wrong place is as unusable as an unknown one
        let class = if class == Class::Read {
            Class::Unknown
        } else {
            class
        };
        if self.m.unsupported.len() < 1000 {
            self.m.unsupported.push(Unsupported {
                what: what.into(),
                line,
                class,
            });
        }
    }

    fn tri(&mut self, i: usize, line: usize, t: &[&[u8]]) {
        let v = self.n.tri(line, &format!("[{}]", TRI[i]), t);
        let m = &mut self.m;
        let slot = [
            &mut m.temperature,
            &mut m.voltage_range,
            &mut m.pullup_reference,
            &mut m.pulldown_reference,
            &mut m.power_clamp_reference,
            &mut m.gnd_clamp_reference,
            &mut m.external_reference,
            &mut m.rgnd,
            &mut m.rpower,
            &mut m.rac,
            &mut m.cac,
            &mut m.ttgnd,
            &mut m.ttpower,
        ]
        .into_iter()
        .nth(i)
        .expect("13 slots");
        if slot.is_some() {
            self.n
                .error("twice", line, format!("[{}] is given twice", TRI[i]));
        } else {
            *slot = Some(v);
        }
    }

    fn data(&mut self, to: To, raw: &[u8], line: usize) {
        let t = tokens(raw);
        let Some(first) = t.first() else {
            return;
        };
        let k = text(first).to_ascii_lowercase();
        let one = |n: &mut Notes| n.num(line, &k, t.get(1));
        match to {
            To::Nothing => {}
            To::Tri(i) => self.tri(i, line, &t),
            To::Setting => self.setting(&k, &t, line),
            To::Iv(_) | To::Wave | To::Composite | To::Pulse(_) => {
                let numeric = matches!(first[0], b'0'..=b'9' | b'+' | b'-' | b'.')
                    || first.eq_ignore_ascii_case(b"na");
                if numeric {
                    self.fixture = false;
                    let (_, r) = self.rows.as_mut().expect("table is open");
                    r.row(&mut self.n, line, &t);
                    return;
                }
                if to != To::Wave || !self.fixture {
                    let m = format!("unexpected text in a table: '{k}'");
                    self.n.error("table-text", line, m);
                    return;
                }
                let v = one(&mut self.n);
                let w = self.m.waveforms.last_mut().expect("table is open");
                match k.as_str() {
                    "r_fixture" => w.r_fixture = v,
                    "v_fixture" => w.v_fixture[0] = v,
                    "v_fixture_min" => w.v_fixture[1] = v,
                    "v_fixture_max" => w.v_fixture[2] = v,
                    "c_fixture" => w.c_fixture = v,
                    "l_fixture" => w.l_fixture = v,
                    "r_dut" => w.r_dut = v,
                    "l_dut" => w.l_dut = v,
                    "c_dut" => w.c_dut = v,
                    _ => self.unsupported(&k, line, Class::Unknown),
                }
            }
            To::Ramp => self.ramp(&k, &t, line),
            To::Spec => {
                let value = self.n.tri(line, &k, &t[1..]);
                if self.m.spec.len() < 1000 {
                    self.m.spec.push(SpecRow {
                        name: k,
                        line,
                        value,
                    });
                }
            }
            To::Thresholds => {
                let r = self.m.thresholds.as_mut().expect("opened by the keyword");
                if k == "reference_supply" {
                    let v = t.get(1).map(|s| text(s).to_ascii_lowercase());
                    r.reference_supply = match v.as_deref() {
                        Some("power_clamp_ref") => Some(Supply::PowerClamp),
                        Some("gnd_clamp_ref") => Some(Supply::GndClamp),
                        Some("pullup_ref") => Some(Supply::Pullup),
                        Some("pulldown_ref") => Some(Supply::Pulldown),
                        Some("ext_ref") => Some(Supply::External),
                        _ => {
                            self.n.error("setting", line, "unknown Reference_supply");
                            None
                        }
                    };
                    return;
                }
                let v = one(&mut self.n);
                let slot = match k.as_str() {
                    "vth" => &mut r.vth,
                    "vth_min" => &mut r.vth_min,
                    "vth_max" => &mut r.vth_max,
                    "vinh_ac" => &mut r.vinh_ac,
                    "vinh_dc" => &mut r.vinh_dc,
                    "vinl_ac" => &mut r.vinl_ac,
                    "vinl_dc" => &mut r.vinl_dc,
                    "threshold_sensitivity" => &mut r.threshold_sensitivity,
                    "vcross_low" => &mut r.vcross_low,
                    "vcross_high" => &mut r.vcross_high,
                    "vdiff_ac" => &mut r.vdiff_ac,
                    "vdiff_dc" => &mut r.vdiff_dc,
                    "tslew_ac" => &mut r.tslew_ac,
                    "tdiffslew_ac" => &mut r.tdiffslew_ac,
                    _ => return self.unsupported(&k, line, Class::Unknown),
                };
                *slot = v;
            }
            To::AddSubmodel => {
                let (name, mode) = first_word(raw);
                let mode = match crate::keyword::normal(mode.replace('-', " ").as_bytes()).as_str()
                {
                    "driving" => SubmodelMode::Driving,
                    "non driving" => SubmodelMode::NonDriving,
                    "all" => SubmodelMode::All,
                    _ => {
                        let m = format!(
                            "[Add Submodel] {name}: the mode must be Driving, Non-Driving or All"
                        );
                        self.n.error("submodel-mode", line, m);
                        return;
                    }
                };
                if self.m.submodels.len() < 100 {
                    self.m.submodels.push(AddSubmodel { name, mode, line });
                } else {
                    self.n.error("submodels", line, "more than 100 submodels");
                }
            }
            To::CornerC => match C_COMP.iter().position(|c| *c == k) {
                Some(i) => self.m.c_comp_corner[i] = Some(self.n.tri(line, &k, &t[1..])),
                None => self.unsupported(&k, line, Class::Unknown),
            },
            To::Delay => match k.as_str() {
                "v-t" => self.m.initial_delay[0] = Some(self.n.tri(line, "V-T", &t[1..])),
                "i-t" => self.m.initial_delay[1] = Some(self.n.tri(line, "I-T", &t[1..])),
                _ => self.unsupported(&k, line, Class::Unknown),
            },
            To::Trigger => {
                let i = ["v_trigger_r", "v_trigger_f", "off_delay"]
                    .iter()
                    .position(|c| *c == k);
                match i {
                    Some(i) => self.m.trigger[i] = Some(self.n.tri(line, &k, &t[1..])),
                    None => self.unsupported(&k, line, Class::Unknown),
                }
            }
        }
    }

    fn ramp(&mut self, k: &str, t: &[&[u8]], line: usize) {
        let r = self.m.ramp.as_mut().expect("opened by the keyword");
        match k {
            "r_load" => r.r_load = self.n.num(line, "R_load", t.get(1)),
            "dv/dt_r" | "dv/dt_f" => {
                // blanks around the slash occur
                let s = t[1..].join(&b' ');
                let parts: Vec<&[u8]> = s.split(|&c| c == b'/').collect();
                let mut flat: Vec<&[u8]> = vec![];
                for (i, p) in parts.iter().enumerate() {
                    let w = words(p);
                    // "NA" for a whole column has no slash
                    flat.extend(w.iter());
                    if i + 1 < parts.len() {
                        flat.push(b"/");
                    }
                }
                let (mut v, mut i, mut c) = ([(NA, NA); 3], 0, 0);
                while i < flat.len() && c < 3 {
                    if flat.get(i + 1) == Some(&&b"/"[..]) {
                        v[c] = (
                            self.n.num(line, k, flat.get(i)),
                            self.n.num(line, k, flat.get(i + 2)),
                        );
                        i += 3;
                    } else {
                        if !flat[i].eq_ignore_ascii_case(b"na") {
                            let m = format!("{k}: a ramp is written as dV/dt");
                            self.n.error("ramp", line, m);
                        }
                        i += 1;
                    }
                    c += 1;
                }
                if c == 0 || v[0].0.is_nan() {
                    self.n
                        .error("ramp", line, format!("{k}: the typ column has no value"));
                }
                if v.iter().any(|(a, b)| *a <= 0.0 || *b <= 0.0) {
                    let m = format!("{k}: dV and dt must be positive");
                    self.n.error("ramp", line, m);
                }
                *(if k == "dv/dt_r" {
                    &mut r.rise
                } else {
                    &mut r.fall
                }) = v;
            }
            _ => self.unsupported(k, line, Class::Unknown),
        }
    }

    fn setting(&mut self, k: &str, t: &[&[u8]], line: usize) {
        if let Some(i) = C_COMP.iter().position(|c| *c == k) {
            self.m.c_comp[i] = Some(self.n.tri(line, k, &t[1..]));
            return;
        }
        let word = t.get(1).map(|s| text(s)).unwrap_or_default();
        let low = word.to_ascii_lowercase();
        let bad = |n: &mut Notes| n.error("setting", line, format!("unknown {k} '{word}'"));
        match k {
            "model_type" if !self.submodel => {
                self.m.model_type = ModelType::parse(&word);
                if self.m.model_type.is_none() {
                    bad(&mut self.n);
                }
            }
            "submodel_type" if self.submodel => {
                self.m.submodel_type = match low.as_str() {
                    "dynamic_clamp" => Some(SubmodelType::DynamicClamp),
                    "bus_hold" => Some(SubmodelType::BusHold),
                    "fall_back" => Some(SubmodelType::FallBack),
                    _ => {
                        bad(&mut self.n);
                        None
                    }
                };
            }
            "polarity" => match low.as_str() {
                "inverting" => self.m.inverting = true,
                "non-inverting" => self.m.inverting = false,
                _ => bad(&mut self.n),
            },
            "enable" => match low.as_str() {
                "active-low" => self.m.enable_active_low = true,
                "active-high" => self.m.enable_active_low = false,
                _ => bad(&mut self.n),
            },
            "vinl" => self.m.vinl = self.n.num(line, k, t.get(1)),
            "vinh" => self.m.vinh = self.n.num(line, k, t.get(1)),
            "vmeas" => self.m.vmeas = self.n.num(line, k, t.get(1)),
            "vref" => self.m.vref = self.n.num(line, k, t.get(1)),
            "cref" => self.m.cref = self.n.num(line, k, t.get(1)),
            "rref" => self.m.rref = self.n.num(line, k, t.get(1)),
            // test loads of a data sheet and a list of signals: no effect on a buffer
            "rref_diff" | "cref_diff" | "signals" | "signal" => {}
            _ => self.unsupported(k, line, Class::Unknown),
        }
    }
}

impl Ibis {
    /// The model with exactly this name.
    pub fn model(&self, name: &str) -> Result<Model, Error> {
        Ok(self.read_model(self.find(Kind::Model, name)?, false))
    }

    pub fn submodel(&self, name: &str) -> Result<Model, Error> {
        Ok(self.read_model(self.find(Kind::Submodel, name)?, true))
    }

    /// Reads the block `self.models[i]` (or `self.submodels[i]`).
    pub(crate) fn read_model(&self, b: &Named, submodel: bool) -> Model {
        let what = if submodel { "submodel" } else { "model" };
        let mut r = ModelReader {
            m: empty_model(&b.name, b.line),
            n: Notes::new(format!("{what} {}", b.name)),
            lim: &self.limits,
            submodel,
            rows: None,
            fixture: false,
        };
        let mut it = self.lines(b);
        it.next();
        let mut to = To::Setting;
        while let Some((l, item)) = it.next() {
            match item {
                Item::Keyword(k, a) if k == "comment char" => _ = a,
                Item::Keyword(k, a) => to = r.keyword(&k, a, l.no),
                Item::Data(t) => r.data(to, t, l.no),
            }
        }
        r.close();
        let (mut m, mut n) = (r.m, r.n);
        if !submodel && m.model_type.is_none() && n.list.iter().all(|x| x.code != "setting") {
            n.error("setting", m.line, "Model_type is missing");
        }
        if submodel && m.submodel_type.is_none() && n.list.iter().all(|x| x.code != "setting") {
            n.error("setting", m.line, "Submodel_type is missing");
        }
        m.notes = n.list;
        m
    }

    /// The model selector with exactly this name.
    pub fn selector(&self, name: &str) -> Result<Selector, Error> {
        Ok(self.read_selector(self.find(Kind::Selector, name)?))
    }

    pub(crate) fn read_selector(&self, b: &Named) -> Selector {
        let mut s = Selector {
            name: b.name.clone(),
            line: b.line,
            choices: vec![],
        };
        let mut it = self.lines(b);
        it.next();
        while let Some((l, item)) = it.next() {
            // a keyword that does not belong here ends the list
            let Item::Data(t) = item else { break };
            if s.choices.len() < self.limits.models {
                let (model, description) = first_word(t);
                s.choices.push(Choice {
                    model,
                    description,
                    line: l.no,
                });
            }
        }
        s
    }

    /// The component with exactly this name.
    pub fn component(&self, name: &str) -> Result<Component, Error> {
        Ok(self.read_component(self.find(Kind::Component, name)?))
    }

    pub(crate) fn read_component(&self, b: &Named) -> Component {
        let mut c = Component {
            name: b.name.clone(),
            line: b.line,
            manufacturer: String::new(),
            package: [None; 3],
            package_model: None,
            pins: vec![],
            diff: vec![],
            mapping: vec![],
            series: vec![],
            unsupported: vec![],
            notes: vec![],
        };
        let mut n = Notes::new(format!("component {}", b.name));
        let mut names = BTreeSet::new();
        let mut key = String::new();
        // columns 4 to 6 of [Pin] as indices of r, l, c
        let mut order: Option<[usize; 3]> = None;
        let mut it = self.lines(b);
        it.next();
        while let Some((l, item)) = it.next() {
            let line = l.no;
            match item {
                Item::Keyword(k, a) => {
                    match k.as_str() {
                        "manufacturer" => c.manufacturer = text(a),
                        "package model" => c.package_model = Some((text(a), line)),
                        "pin" => order = pin_columns(a),
                        _ if matches!(class(&k), Class::Declined | Class::Unknown)
                            && !k.starts_with("end ") =>
                        {
                            c.unsupported.push(Unsupported {
                                what: k.clone(),
                                line,
                                class: class(&k),
                            });
                        }
                        _ => {}
                    }
                    key = k;
                }
                Item::Data(t) => {
                    let w = words(t);
                    let s = |k: usize| w.get(k).map(|x| text(x)).unwrap_or_default();
                    match key.as_str() {
                        "package" => {
                            let t = tokens(t);
                            let k = text(t[0]).to_ascii_lowercase();
                            match ["r_pkg", "l_pkg", "c_pkg"].iter().position(|x| *x == k) {
                                Some(i) => c.package[i] = Some(n.tri(line, &k, &t[1..])),
                                None => {
                                    n.warn("setting", line, format!("[Package]: unknown '{k}'"))
                                }
                            }
                        }
                        "pin" => {
                            if w.len() > 1 && w[0].eq_ignore_ascii_case(b"signal_name") {
                                order = pin_columns(t);
                                continue;
                            }
                            if w.len() < 3 {
                                n.error("pin", line, format!("[Pin] {}: no model name", s(0)));
                                continue;
                            }
                            if c.pins.len() >= self.limits.pins {
                                n.error(
                                    "pins",
                                    line,
                                    format!("more than {} pins", self.limits.pins),
                                );
                                break;
                            }
                            let mut v = [NA; 3];
                            if w.len() > 3 {
                                let o = order.unwrap_or_else(|| {
                                    n.add(
                                        Level::Notice,
                                        "pin-columns",
                                        line,
                                        "[Pin] has no headers R_pin, L_pin, C_pin: columns 4 to 6 \
                                         are read in this order",
                                    );
                                    [0, 1, 2]
                                });
                                order = Some(o);
                                for (i, x) in w[3..].iter().take(3).enumerate() {
                                    v[o[i]] = n.num(line, "[Pin]", Some(x));
                                }
                            }
                            let model = s(2);
                            let kind = match model.to_ascii_uppercase().as_str() {
                                "POWER" => PinKind::Power,
                                "GND" => PinKind::Gnd,
                                "NC" => PinKind::Nc,
                                "CIRCUITCALL" => PinKind::CircuitCall,
                                _ => PinKind::Signal,
                            };
                            if !names.insert(s(0)) {
                                n.error("pin", line, format!("pin {} is listed twice", s(0)));
                                continue;
                            }
                            c.pins.push(Pin {
                                name: s(0),
                                signal: s(1),
                                model,
                                kind,
                                r: v[0],
                                l: v[1],
                                c: v[2],
                                line,
                            });
                        }
                        "diff pin" => {
                            if w.len() < 2 {
                                n.error("diff-pin", line, "[Diff Pin] needs two pins");
                                continue;
                            }
                            if w[1].eq_ignore_ascii_case(b"vdiff") {
                                continue;
                            }
                            let mut v = [NA; 4];
                            for (i, x) in w[2..].iter().take(4).enumerate() {
                                v[i] = n.num(line, "[Diff Pin]", Some(x));
                            }
                            let or = |x: f64, d: f64| if x.is_nan() { d } else { x };
                            let typ = or(v[1], 0.0);
                            if c.diff.len() < self.limits.pins {
                                c.diff.push(DiffPin {
                                    pin: s(0),
                                    inv_pin: s(1),
                                    vdiff: or(v[0], 0.2),
                                    tdelay: [typ, or(v[2], 0.0), or(v[3], typ)],
                                    line,
                                });
                            }
                        }
                        "pin mapping" => {
                            if w.len() < 3 {
                                let m = format!("[Pin Mapping] {}: {} of 3 columns", s(0), w.len());
                                n.error("pin-mapping", line, m);
                                continue;
                            }
                            if w[1].eq_ignore_ascii_case(b"pullup_ref") {
                                continue;
                            }
                            let bus = |k: usize| Some(s(k)).filter(|b| b != "NC" && !b.is_empty());
                            if c.mapping.len() < self.limits.pins {
                                c.mapping.push(PinMap {
                                    pin: s(0),
                                    pulldown: bus(1),
                                    pullup: bus(2),
                                    gnd_clamp: if w.len() > 3 { bus(3) } else { bus(1) },
                                    power_clamp: if w.len() > 4 { bus(4) } else { bus(2) },
                                    external: bus(5),
                                    line,
                                });
                            }
                        }
                        "series pin mapping"
                            if w.len() >= 3
                                && !w[1].eq_ignore_ascii_case(b"model_name")
                                && c.series.len() < self.limits.pins =>
                        {
                            c.series.push(SeriesPin {
                                pin: s(0),
                                pin2: s(1),
                                model: s(2),
                                line,
                            });
                        }
                        // Si_location, Timing_location: where a data sheet measures
                        _ => {}
                    }
                }
            }
        }
        for (i, k) in ["R_pkg", "L_pkg", "C_pkg"].iter().enumerate() {
            if c.package[i].is_none() {
                n.warn("package", c.line, format!("[Package]: {k} is missing"));
            }
        }
        c.notes = n.list;
        c
    }

    /// The package model with exactly this name.
    pub fn package_model(&self, name: &str) -> Result<PackageModel, Error> {
        Ok(self.read_package(self.find(Kind::Package, name)?))
    }

    pub(crate) fn read_package(&self, b: &Named) -> PackageModel {
        let mut p = PackageModel {
            name: b.name.clone(),
            line: b.line,
            description: String::new(),
            pins: vec![],
            merged: vec![],
            r: None,
            l: None,
            c: None,
            unsupported: vec![],
            notes: vec![],
        };
        let mut n = Notes::new(format!("package model {}", b.name));
        let mut index: BTreeMap<String, usize> = BTreeMap::new();
        let mut count: Option<(usize, usize)> = None;
        let mut mat: Option<MatrixReader> = None;
        let mut key = String::new();
        let mut it = self.lines(b);
        it.next();
        while let Some((l, item)) = it.next() {
            let line = l.no;
            match item {
                Item::Keyword(k, a) => {
                    if !matches!(k.as_str(), "row" | "bandwidth")
                        && let Some(m) = mat.take()
                    {
                        m.finish(&mut n, &mut p);
                    }
                    match k.as_str() {
                        "description" => p.description = text(a),
                        "number of pins" => match text(a).parse::<usize>() {
                            Ok(v) => count = Some((v, line)),
                            Err(_) => n.error("package", line, "[Number Of Pins] is not a number"),
                        },
                        "merged pins" => p.merged.push((text(a), vec![])),
                        "resistance matrix" | "inductance matrix" | "capacitance matrix" => {
                            let form = match text(a).to_ascii_lowercase().as_str() {
                                "full_matrix" => Some(Form::Full),
                                "banded_matrix" => Some(Form::Banded),
                                "sparse_matrix" => Some(Form::Sparse),
                                _ => {
                                    n.error("matrix", line, format!("[{k}]: unknown format"));
                                    None
                                }
                            };
                            mat = form.map(|form| MatrixReader {
                                which: k.as_bytes()[0],
                                form,
                                band: None,
                                row: None,
                                got: vec![],
                                rows: BTreeSet::new(),
                                m: Matrix {
                                    line,
                                    entries: vec![],
                                },
                                pins: p.pins.len(),
                                broken: false,
                            });
                        }
                        "bandwidth" => {
                            let v = text(a).parse::<usize>().ok();
                            match (v, &mut mat) {
                                (Some(v), Some(m)) if v < m.pins.max(1) => m.band = Some(v),
                                _ => n.error("matrix", line, "[Bandwidth] is out of range"),
                            }
                        }
                        "row" => {
                            if let Some(m) = &mut mat {
                                m.next_row(&mut n, line, index.get(&text(a)).copied(), &text(a));
                            }
                        }
                        _ if matches!(class(&k), Class::Declined | Class::Unknown) => {
                            p.unsupported.push(Unsupported {
                                what: k.clone(),
                                line,
                                class: class(&k),
                            });
                        }
                        _ => {}
                    }
                    key = k;
                }
                Item::Data(t) => match key.as_str() {
                    "pin numbers" => {
                        let (pin, rest) = first_word(t);
                        if !rest.is_empty()
                            && !p.unsupported.iter().any(|u| u.what == "pin sections")
                        {
                            p.unsupported.push(Unsupported {
                                what: "pin sections".into(),
                                line,
                                class: Class::Declined,
                            });
                        }
                        // lines of a stub description go on for the same pin
                        if pin.contains('=') || pin == "/" {
                            continue;
                        }
                        if p.pins.len() >= self.limits.package_pins {
                            let m = format!("more than {} pins", self.limits.package_pins);
                            n.error("package", line, m);
                            break;
                        }
                        if index.insert(pin.clone(), p.pins.len()).is_some() {
                            n.error("package", line, format!("pin {pin} is listed twice"));
                        }
                        p.pins.push(pin);
                    }
                    "merged pins" => {
                        if let Some(m) = p.merged.last_mut() {
                            m.1.extend(words(t).iter().map(|w| text(w)));
                        }
                    }
                    "row" => {
                        if let Some(m) = &mut mat {
                            m.values(&mut n, line, &words(t), &index);
                        }
                    }
                    _ => {}
                },
            }
        }
        if let Some(m) = mat.take() {
            m.finish(&mut n, &mut p);
        }
        if let Some((v, line)) = count
            && v != p.pins.len()
        {
            let m = format!("[Number Of Pins] {v}, but {} pins are listed", p.pins.len());
            n.error("package", line, m);
        }
        for (m, k) in [(&p.l, "Inductance"), (&p.c, "Capacitance")] {
            if m.is_none() && p.unsupported.is_empty() {
                n.error(
                    "package",
                    p.line,
                    format!("[{k} Matrix] is missing or unreadable"),
                );
            }
        }
        p.notes = n.list;
        p
    }
}

/// The order of the columns R_pin, L_pin, C_pin from the header line.
fn pin_columns(a: &[u8]) -> Option<[usize; 3]> {
    let v: Vec<usize> = words(a)
        .iter()
        .filter_map(|w| {
            let w = text(w).to_ascii_lowercase();
            ["r_pin", "l_pin", "c_pin"].iter().position(|x| *x == w)
        })
        .collect();
    match v.as_slice() {
        [a, b, c] if a != b && b != c && a != c => Some([*a, *b, *c]),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Form {
    Full,
    Banded,
    Sparse,
}

struct MatrixReader {
    /// `r`, `i` or `c`.
    which: u8,
    form: Form,
    band: Option<usize>,
    row: Option<(usize, usize)>,
    got: Vec<(usize, f64)>,
    rows: BTreeSet<usize>,
    m: Matrix,
    pins: usize,
    broken: bool,
}

impl MatrixReader {
    fn next_row(&mut self, n: &mut Notes, line: usize, row: Option<usize>, name: &str) {
        self.end_row(n);
        self.row = row.map(|r| (r, line));
        let twice = row.is_some_and(|r| !self.rows.insert(r));
        if row.is_none() || twice {
            let what = if twice {
                "is given twice"
            } else {
                "is no pin of [Pin Numbers]"
            };
            n.error("matrix", line, format!("[Row] {name} {what}"));
            (self.row, self.broken) = (None, true);
        }
    }

    fn values(&mut self, n: &mut Notes, line: usize, w: &[&[u8]], index: &BTreeMap<String, usize>) {
        if self.row.is_none() || self.got.len() > self.pins {
            return;
        }
        if self.form == Form::Sparse {
            let j = w.first().and_then(|s| index.get(&text(s))).copied();
            let (Some(j), 2) = (j, w.len()) else {
                n.error("matrix", line, "a sparse entry is a pin name and a value");
                self.broken = true;
                return;
            };
            let v = n.num(line, "matrix", w.get(1));
            self.got.push((j, v));
        } else {
            for s in w.iter().take(self.pins + 1) {
                let v = n.num(line, "matrix", Some(s));
                self.got.push((0, v));
            }
        }
    }

    fn end_row(&mut self, n: &mut Notes) {
        let got = std::mem::take(&mut self.got);
        let Some((i, line)) = self.row.take() else {
            return;
        };
        let rest = self.pins - i;
        // a band may go on at the first pin ("circle back")
        let ok = match (self.form, self.band) {
            (Form::Full, _) => got.len() == rest,
            (Form::Banded, Some(b)) => got.len() == b + 1 || got.len() == rest.min(b + 1),
            (Form::Banded, None) => false,
            (Form::Sparse, _) => got.iter().all(|(j, _)| *j >= i),
        };
        if !ok || got.iter().any(|(_, v)| v.is_nan()) {
            let m = format!(
                "[Row]: {} values do not fit the format of the matrix",
                got.len()
            );
            n.error("matrix", line, m);
            self.broken = true;
            return;
        }
        for (k, (j, v)) in got.into_iter().enumerate() {
            let j = if self.form == Form::Sparse {
                j
            } else {
                (i + k) % self.pins
            };
            self.m
                .entries
                .push(if i <= j { (i, j, v) } else { (j, i, v) });
        }
    }

    fn finish(mut self, n: &mut Notes, p: &mut PackageModel) {
        self.end_row(n);
        let line = self.m.line;
        if self.rows.len() != self.pins && !self.broken {
            let m = format!(
                "{} of {} rows of the matrix are given",
                self.rows.len(),
                self.pins
            );
            n.error("matrix", line, m);
            self.broken = true;
        }
        self.m.entries.sort_by_key(|e| (e.0, e.1));
        if self
            .m
            .entries
            .windows(2)
            .any(|w| (w[0].0, w[0].1) == (w[1].0, w[1].1))
        {
            n.error("matrix", line, "an entry of the matrix is given twice");
            self.broken = true;
        }
        let slot = match self.which {
            b'r' => &mut p.r,
            b'i' => &mut p.l,
            _ => &mut p.c,
        };
        if slot.is_some() {
            n.error("matrix", line, "the same matrix is given twice");
        } else if !self.broken {
            *slot = Some(self.m);
        }
    }
}
