//! Reads the table of an EMI receiver or a spectrum analyzer: any text with a column of frequencies
//! and a column of levels, whatever stands before, between and after it.
//!
//! Layouts from the manuals of the makers: the ASCII export of Rohde & Schwarz receivers (`name;
//! value;unit`, sections `Trace 1:`, final results with the number of the trace in front) and the
//! trace files of Keysight analyzers (metadata, `DATA`, pairs).
//!
//! The file is not trusted: it is only text here, and what it does not say (unit, detector, decimal
//! sign, which column) is asked for with the key of the plan, never guessed.

use fs_emi::analyze::eng_fmt;
use fs_libm::log10;
use std::ops::Range;

/// Larger files are refused: a trace of a receiver has some 10,000 lines.
pub const MOST_BYTES: usize = 32 << 20;
/// A table has at least so many rows.
const ROWS: usize = 3;
/// No level in dB is larger.
const MOST_DB: f64 = 400.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detector {
    Peak,
    Quasi,
    Average,
}

impl Detector {
    pub fn name(self) -> &'static str {
        match self {
            Detector::Peak => "peak",
            Detector::Quasi => "quasi-peak",
            Detector::Average => "average",
        }
    }
    /// The detector a text names; `Err`: one that the simulated receiver does not have.
    pub fn of(text: &str) -> Option<Result<Detector, String>> {
        let l = text.to_lowercase();
        let has = |w: &[&str]| {
            (l.split(|c: char| !c.is_alphanumeric())).any(|t| w.contains(&t.trim_end_matches('s')))
        };
        if l.contains("quasi") || has(&["qp", "qpk", "qpeak"]) {
            Some(Ok(Detector::Quasi))
        } else if ["average", "avg", "mittelw"].iter().any(|w| l.contains(w))
            || has(&["av", "ave", "cav"])
        {
            Some(Ok(Detector::Average))
        } else if l.contains("min peak") || l.contains("minpeak") || has(&["rm", "sample"]) {
            Some(Err(format!(
                "the detector {}: only peak, quasi-peak and average can be compared",
                text.trim()
            )))
        } else if l.contains("peak") || l.contains("spitze") || has(&["pk", "pk+"]) {
            Some(Ok(Detector::Peak))
        } else {
            None
        }
    }
}

/// What the plan says of the file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hints {
    pub unit: Option<String>,
    pub detector: Option<Detector>,
    /// `.` or `,`.
    pub decimal: Option<char>,
    /// Name or number (from 1) of the column with the levels.
    pub column: Option<String>,
    /// Number (from 1) of the table in the file.
    pub trace: Option<usize>,
    /// Unit of the frequencies.
    pub frequency: Option<String>,
    /// Ohm, for levels in dBm.
    pub impedance: Option<f64>,
    /// The curve of a field solver instead of a scan, with the units of [`field_unit`]. It has no
    /// detector: name any.
    pub field: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LabTable {
    /// Hz and dB of `unit`, rising frequencies.
    pub points: Vec<(f64, f64)>,
    pub unit: &'static str,
    pub detector: Detector,
    /// The bandwidth the file names, Hz.
    pub rbw: Option<f64>,
    /// How the file was understood.
    pub said: Vec<String>,
}

/// Name, and the factor or the dB to come to it.
type Unit = (&'static str, f64);

fn frequency_unit(s: &str) -> Option<Unit> {
    match s.trim().to_lowercase().as_str() {
        "hz" => Some(("Hz", 1.0)),
        "khz" => Some(("kHz", 1e3)),
        "mhz" => Some(("MHz", 1e6)),
        "ghz" => Some(("GHz", 1e9)),
        _ => None,
    }
}

/// Small letters, `u` for micro, `dB(uV)` as `dbuv`.
fn plain(s: &str) -> String {
    let s = s.to_lowercase().replace(['\u{b5}', '\u{3bc}'], "u");
    match s.split_once("db(") {
        Some((a, b)) => format!("{a}db{}", b.replacen(')', "", 1)),
        None => s,
    }
}

/// dBm stays: that needs a resistance.
fn level_unit(s: &str) -> Option<Unit> {
    match plain(s).replace(' ', "").as_str() {
        "dbuv" => Some(("dBuV", 0.0)),
        "dbmv" => Some(("dBuV", 60.0)),
        "dbuv/m" => Some(("dBuV/m", 0.0)),
        "dbua" => Some(("dBuA", 0.0)),
        "dbpw" => Some(("dBpW", 0.0)),
        "dbm" => Some(("dBm", 0.0)),
        "db" => Some(("dB", 0.0)),
        _ => None,
    }
}

/// The same for a curve of a field solver. Without `dB` in the name it is linear, and the dB of the
/// number are meant.
fn field_unit(s: &str) -> Option<Unit> {
    match plain(s).replace(' ', "").as_str() {
        "v/m" => Some(("V/m", 120.0)),
        "mv/m" => Some(("mV/m", 60.0)),
        "uv/m" => Some(("uV/m", 0.0)),
        "dbuv/m" => Some(("dBuV/m", 0.0)),
        "dbv/m" => Some(("dBV/m", 120.0)),
        "db1/m" => Some(("dB(1/m)", 0.0)),
        "dbohm/m" => Some(("dB(ohm/m)", 0.0)),
        _ => None,
    }
}

/// The units inside a title such as `Level (dBuV)` or `Frequency/MHz`.
fn units_in(s: &str) -> (Option<Unit>, Option<Unit>) {
    units(s, level_unit)
}

fn units(s: &str, level_unit: fn(&str) -> Option<Unit>) -> (Option<Unit>, Option<Unit>) {
    let s = plain(s);
    let words = || s.split(|c: char| !(c.is_alphanumeric() || c == '/'));
    let parts = || words().flat_map(|w| w.split('/'));
    (
        parts().find_map(frequency_unit),
        words().chain(parts()).find_map(level_unit),
    )
}

/// A number with a decimal point or comma; the other sign, or a blank, may part thousands.
fn number(s: &str, comma: bool) -> Option<f64> {
    let s = s.trim().replace('\u{2212}', "-");
    let (sign, other) = if comma { (',', '.') } else { ('.', ',') };
    let (whole, rest) = match s.split_once(sign) {
        Some((w, r)) => (w, Some(r)),
        None => match s.find(['e', 'E']) {
            Some(i) => (&s[..i], None),
            None => (&*s, None),
        },
    };
    let tail = &s[whole.len()..];
    let bare = whole.trim_start_matches(['+', '-']);
    let mut groups = bare.split([other, ' ', '\u{a0}', '\u{202f}']);
    let first = groups.next()?;
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let mut more = 0;
    for g in groups {
        if g.len() != 3 || !digits(g) {
            return None;
        }
        more += 1;
    }
    let short = more == 0 || (1..=3).contains(&first.len());
    let after = rest.is_none_or(|r| r.starts_with(|c: char| c.is_ascii_digit()));
    if !digits(first) || first.is_empty() || !short || !after || whole.len() - bare.len() > 1 {
        return None;
    }
    let mut t: String = (whole.chars())
        .filter(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    t.push_str(&tail.replacen(sign, ".", 1));
    t.parse().ok().filter(|v: &f64| v.is_finite())
}

/// A cell: a number, and a unit when one follows it.
fn cell(s: &str, comma: bool) -> Option<(f64, &str)> {
    if let Some(v) = number(s, comma) {
        return Some((v, ""));
    }
    (s.char_indices().filter(|c| c.1.is_alphabetic())).find_map(|(i, _)| {
        let unit = s[i..].trim();
        (frequency_unit(unit).is_some() || level_unit(unit).is_some())
            .then(|| Some((number(&s[..i], comma)?, unit)))?
    })
}

/// No value here.
fn gap(s: &str) -> bool {
    let s = s.trim();
    matches!(s.to_lowercase().as_str(), "n/a" | "nan") || s.chars().all(|c| matches!(c, '-' | '*'))
}

/// How the cells of a line are parted; the separator `' '` is any number of blanks.
#[derive(Clone, Copy)]
struct Form {
    sep: char,
    comma: bool,
    /// [`Hints::field`].
    field: bool,
}

impl Form {
    fn unit(self) -> fn(&str) -> Option<Unit> {
        if self.field { field_unit } else { level_unit }
    }
    /// The unit of the levels in a title.
    fn level(self, title: &str) -> Option<Unit> {
        units(title, self.unit()).1
    }
    fn split(self, line: &str) -> Vec<&str> {
        let mut v: Vec<&str> = match self.sep {
            ' ' => line.split_whitespace().collect(),
            c => (line.split(c).map(|s| s.trim().trim_matches('"'))).collect(),
        };
        while v.last().is_some_and(|c| c.is_empty()) {
            v.pop();
        }
        v
    }
    /// The numbers of a row: a frequency and something that can be a level, or a gap in its place.
    fn row(self, line: &str) -> Option<Vec<f64>> {
        let cells = self.split(line);
        let v: Vec<f64> = (cells.iter().filter_map(|c| Some(cell(c, self.comma)?.0))).collect();
        let gaps = cells.iter().filter(|c| !c.is_empty() && gap(c)).count();
        let level = |v: &&f64| self.field || v.abs() <= MOST_DB;
        let levels = v.iter().filter(level).count();
        (!v.is_empty() && v.len() + gaps >= 2 && levels + gaps >= 1).then_some(v)
    }
}

fn decode(bytes: &[u8]) -> Result<String, String> {
    const HOW: &str = "export as CSV with a frequency and a level column";
    if bytes.len() > MOST_BYTES {
        return Err(format!(
            "larger than {} MB: export one trace",
            MOST_BYTES >> 20
        ));
    }
    if bytes.starts_with(b"%PDF") {
        return Err(format!("this is a PDF report; {HOW}"));
    }
    if bytes.starts_with(b"PK\x03\x04") {
        return Err(format!("this is a spreadsheet or an archive; {HOW}"));
    }
    let wide = |of: fn([u8; 2]) -> u16| {
        let u: Vec<u16> = (bytes[2..].chunks_exact(2))
            .map(|c| of([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u)
    };
    let text = match bytes {
        [0xff, 0xfe, ..] => wide(u16::from_le_bytes),
        [0xfe, 0xff, ..] => wide(u16::from_be_bytes),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        // older instruments write one byte for each sign
        _ => std::str::from_utf8(bytes).map_or_else(
            |_| bytes.iter().map(|b| char::from(*b)).collect(),
            str::to_string,
        ),
    };
    if text.contains('\0') {
        return Err(format!("this is a binary file; {HOW}"));
    }
    Ok(text)
}

/// The lines that are not empty, with their numbers.
type Lines<'a> = [(usize, &'a str)];

/// Separator and decimal sign: those that give the most rows, then the most numbers.
fn form(lines: &Lines, hint: Option<char>, field: bool) -> Result<Form, String> {
    let score = |f: Form| {
        let rows = lines.iter().filter_map(|l| f.row(l.1));
        rows.fold((0, 0), |n, r| (n.0 + 1, n.1 + r.len()))
    };
    let mut best: ((usize, usize), Option<Form>) = ((ROWS - 1, 0), None);
    for sep in [';', '\t', ' ', ','] {
        for comma in [false, true] {
            let f = Form { sep, comma, field };
            if (sep == ',' && comma) || hint.is_some_and(|h| (h == ',') != comma) {
                continue;
            }
            let n = score(f);
            let same = best.1.is_some_and(|b| b.sep == sep) && n > best.0;
            if n.0 > best.0.0 || same {
                best = (n, Some(f));
            }
        }
    }
    let f = best
        .1
        .ok_or("no table found: export as CSV with a frequency and a level column")?;
    let other = Form { comma: true, ..f };
    if hint.is_none()
        && f.sep != ','
        && score(other) == best.0
        && let Some((n, l)) = lines.iter().find(|l| f.row(l.1) != other.row(l.1))
    {
        return Err(format!(
            "line {n}: \"{}\": is the comma the decimal sign, or does it part thousands? Give \
             decimal = \",\" or \".\"",
            l.trim()
        ));
    }
    Ok(f)
}

/// Where the tables are.
fn tables(lines: &Lines, form: Form) -> Result<Vec<Range<usize>>, String> {
    let row = |i: usize| lines.get(i).is_some_and(|l| form.row(l.1).is_some());
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let from = i;
        while row(i) {
            i += 1;
        }
        if i - from >= ROWS {
            out.push(from..i);
            // a broken row: it starts with a number, or the table goes on behind it
            if let Some((n, l)) = lines.get(i) {
                let cells = form.split(l);
                let digit = l.contains(|c: char| c.is_ascii_digit());
                if cells.first().is_some_and(|c| cell(c, form.comma).is_some())
                    || cells.len() > 1 && digit && row(i + 1)
                {
                    let l: String = l.trim().chars().take(60).collect();
                    return Err(format!(
                        "line {n}: not a row of the table above it: \"{l}\""
                    ));
                }
            }
        }
        i += 1;
    }
    Ok(out)
}

/// Value and unit of the last line `name;value;unit` with one of the names.
fn said<'a>(lines: &Lines<'a>, names: &[&str]) -> Option<(&'a str, &'a str)> {
    lines.iter().rev().find_map(|(_, l)| {
        [';', ',', '\t', '=', ':'].into_iter().find_map(|c| {
            let mut p = l.split(c).map(|s| s.trim().trim_matches('"'));
            let key = p.next()?.to_lowercase().replace([' ', '-', '_'], "");
            let value = p.next().filter(|v| !v.is_empty())?;
            (names.contains(&&*key)).then(|| (value, p.next().unwrap_or("")))
        })
    })
}

/// The titles of `n` columns, with the units of a line of units below them.
fn titles(above: &Lines, form: Form, n: usize) -> Vec<String> {
    let split = |l: &str| -> Vec<String> {
        let l = l.trim_start_matches(['#', '%', '!', '*', ' ']);
        let own = |v: Vec<&str>| v.into_iter().map(|s| s.trim().to_string()).collect();
        if form.sep != ' ' {
            return own(form.split(l));
        }
        if l.contains("  ") {
            return own(l.split("  ").filter(|s| !s.trim().is_empty()).collect());
        }
        // "Level (dBuV)" is one title
        own(l
            .replace(" (", "\0(")
            .replace(" [", "\0[")
            .split(' ')
            .collect())
    };
    let near: Vec<Vec<String>> = (above.iter().rev().take(4).map(|l| split(l.1))).collect();
    let is = |c: &Vec<String>| {
        let freq = |c: &String| is_frequency(c);
        let level = |c: &String| {
            let word = ["level", "pegel", "ampl"]
                .iter()
                .any(|w| c.to_lowercase().contains(w));
            // a solver may call it only E
            form.field || word || form.level(c).is_some() || Detector::of(c).is_some()
        };
        c.len() >= n
            && c.iter().all(|c| cell(c, form.comma).is_none())
            && (0..c.len()).any(|i| freq(&c[i]) && (0..c.len()).any(|k| k != i && level(&c[k])))
    };
    let Some(i) = near.iter().position(is) else {
        return vec![String::new(); n];
    };
    let units = i.checked_sub(1).map(|k| &near[k]);
    let units = units.filter(|u| {
        u.iter()
            .all(|c| c.is_empty() || units_in(c).0.or(form.level(c)).is_some())
    });
    (near[i].iter().enumerate())
        .map(|(c, t)| match units.and_then(|u| u.get(c)) {
            Some(u) => format!("{t} {u}"),
            None => t.replace('\0', " "),
        })
        .collect()
}

fn is_frequency(title: &str) -> bool {
    let (f, level) = units_in(title);
    title.to_lowercase().contains("freq") || (f.is_some() && level.is_none())
}

/// Titles of columns that are no level.
const NO_LEVEL: [&str; 24] = [
    "limit", "grenz", "margin", "delta", "abstand", "over", "corr", "korr", "factor", "transd",
    "time", "zeit", "bandw", "bandb", "rbw", "height", "azimuth", "angle", "phase", "trace",
    "uncert", "atten", "filter", "no.",
];

/// The table of the file `name` (for messages).
pub fn read(bytes: &[u8], name: &str, h: &Hints) -> Result<LabTable, String> {
    let mut t = table(bytes, h).map_err(|m| format!("{name}: {m}"))?;
    t.said[0] = format!("{name}: {}", t.said[0]);
    Ok(t)
}

/// The columns with the frequencies and with the levels, from 0.
fn columns(
    rows: &[(usize, Vec<&str>)],
    titles: &[String],
    form: Form,
    h: &Hints,
    first_only: bool,
) -> Result<(usize, usize), String> {
    let named = titles.iter().any(|t| !t.is_empty());
    let of = |c: usize| (rows.iter()).filter_map(move |r| Some(cell(r.1.get(c)?, form.comma)?.0));
    let numeric: Vec<usize> = (0..titles.len())
        .filter(|c| of(*c).next().is_some())
        .collect();
    let freq = match (
        numeric.iter().find(|c| is_frequency(&titles[**c])),
        &numeric[..],
    ) {
        (Some(c), _) => *c,
        // "1;158000.0;86.5": the number of the trace stands in front
        (_, [a, b, _, ..])
            if of(*a).all(|v| (1.0..=20.0).contains(&v) && v.fract() == 0.0)
                && of(*b).any(|v| v > 1000.0) =>
        {
            *b
        }
        (_, [a, ..]) => *a,
        _ => return Err("no column of frequencies".into()),
    };
    let label = |c: &[usize]| -> String {
        let l: Vec<String> = c.iter().map(|c| label(titles, *c)).collect();
        l.join(", ")
    };
    let others: Vec<usize> = (numeric.iter().copied())
        .filter(|c| *c != freq && !is_frequency(&titles[*c]) && (named || *c > freq))
        .collect();
    let keep = |from: &[usize], f: &dyn Fn(&str) -> bool| -> Vec<usize> {
        let v: Vec<usize> = from.iter().copied().filter(|c| f(&titles[*c])).collect();
        if v.is_empty() { from.to_vec() } else { v }
    };
    if let Some(want) = &h.column {
        let w = want.trim().to_lowercase();
        let l = match w.parse::<usize>() {
            Ok(k) => others.iter().copied().filter(|c| c + 1 == k).collect(),
            Err(_) => {
                let has = |c: &usize| titles[*c].to_lowercase().contains(&w);
                let l: Vec<usize> = others.iter().copied().filter(has).collect();
                keep(&l, &|t| t.to_lowercase() == w)
            }
        };
        return match l[..] {
            [one] => Ok((freq, one)),
            _ => Err(format!(
                "column = \"{want}\" fits {} columns; there are {}",
                l.len(),
                label(&others)
            )),
        };
    }
    let mut l = keep(&others, &|t| !NO_LEVEL.iter().any(|w| plain(t).contains(w)));
    l = keep(&l, &|t| {
        Detector::of(t).is_some() || form.level(t).is_some_and(|u| u.0 != "dB")
    });
    if let Some(d) = h.detector {
        l = keep(&l, &|t| Detector::of(t) == Some(Ok(d)));
    }
    match l[..] {
        [] => Err("no column of levels".into()),
        [one, ref more @ ..] if more.is_empty() || (first_only && !named) => Ok((freq, one)),
        _ => Err(format!(
            "several columns can be the level: {}. Give column = NUMBER or detector",
            label(&l)
        )),
    }
}

fn label(titles: &[String], c: usize) -> String {
    match &*titles[c] {
        "" => format!("column {}", c + 1),
        t => format!("column {} \"{t}\"", c + 1),
    }
}

fn table(bytes: &[u8], h: &Hints) -> Result<LabTable, String> {
    const FILE: &str = "from the file";
    const PLAN: &str = "from the plan";
    const DETECTOR: [&str; 3] = ["detector", "finaldetector", "detectortype"];
    let text = decode(bytes)?;
    let lines: Vec<(usize, &str)> = (text.lines().enumerate())
        .filter(|l| !l.1.trim().is_empty())
        .map(|(i, l)| (i + 1, l))
        .collect();
    let form = form(&lines, h.decimal, h.field)?;
    let level_unit = form.unit();
    let all = tables(&lines, form)?;
    let above = |k: usize| &lines[if k == 0 { 0 } else { all[k - 1].end }..all[k].start];
    let detector_of = |k: usize| said(above(k), &DETECTOR);
    let fits: Vec<usize> = (0..all.len())
        .filter(|k| match (h.trace, h.detector) {
            (Some(n), _) => *k + 1 == n,
            (None, Some(d)) if all.len() > 1 => {
                detector_of(*k).and_then(|t| Detector::of(t.0)) == Some(Ok(d))
            }
            _ => true,
        })
        .collect();
    let &[this] = &fits[..] else {
        let list: Vec<String> = (all.iter().enumerate().take(8))
            .map(|(k, b)| {
                let d = detector_of(k).map_or(String::new(), |d| format!(", {}", d.0));
                format!("{} (from line {}{d})", k + 1, lines[b.start].0)
            })
            .collect();
        return Err(match &list[..] {
            [] => format!("no table with {ROWS} rows or more"),
            l => format!(
                "{} tables: {}. Give trace = NUMBER",
                all.len(),
                l.join(", ")
            ),
        });
    };
    let around = [above(this), above(0), &lines[all[all.len() - 1].end..]];
    let meta = |names: &[&str]| around.iter().find_map(|l| said(l, names));

    let rows: Vec<(usize, Vec<&str>)> = (lines[all[this].clone()].iter())
        .map(|(n, l)| (*n, form.split(l)))
        .collect();
    let n = rows.iter().map(|r| r.1.len()).max().unwrap_or(0);
    let titles = titles(above(this), form, n);
    let whole = !rows.iter().any(|r| r.1.iter().any(|c| c.contains('.')));
    if form.sep == ',' && whole && n >= 4 && titles[0].is_empty() && h.decimal.is_none() {
        return Err(
            "the comma seems to part the columns and to be the decimal sign too: export with a \
             semicolon, or give decimal = \".\" if the numbers are whole"
                .into(),
        );
    }
    // final results: level, margin; auto peak: highest, lowest
    let first_only = (above(this)
        .iter()
        .any(|l| l.1.trim_end().ends_with("FINAL:")))
        || meta(&DETECTOR).is_some_and(|d| d.0.eq_ignore_ascii_case("autopeak"));
    let (freq, level) = columns(&rows, &titles, form, h, first_only)?;

    // units: the plan, the cell, the cell behind it, the title, the lines around the table
    let at = |r: &[&str], c: usize, unit: fn(&str) -> Option<Unit>| {
        let own = r
            .get(c)
            .and_then(|s| cell(s, form.comma))
            .and_then(|v| unit(v.1));
        own.or_else(|| r.get(c + 1).and_then(|s| unit(s)))
    };
    let asked = |key: &str, u: &Option<String>, unit: fn(&str) -> Option<Unit>| match u {
        Some(u) => match unit(u) {
            None => Err(format!("{key} = \"{u}\" is not known here")),
            known => Ok(known),
        },
        None => Ok(None),
    };
    let plan_hz = asked("frequency", &h.frequency, frequency_unit)?;
    let common = plan_hz.or(units_in(&titles[freq]).0).or_else(|| {
        let x = meta(&[
            "xunit",
            "xunits",
            "xaxisunit",
            "xaxisunits",
            "frequencyunit",
        ])?;
        frequency_unit(x.0)
    });
    let plan_db = asked("unit", &h.unit, level_unit)?;
    let known = plan_db
        .or_else(|| rows.iter().find_map(|r| at(&r.1, level, level_unit)))
        .or(form.level(&titles[level]))
        .or_else(|| {
            let y = meta(&[
                "yunit",
                "yunits",
                "yaxisunit",
                "yaxisunits",
                "unit",
                "levelunit",
            ])?;
            level_unit(y.0)
        })
        .filter(|u| u.0 != "dB");
    let detector = (h.detector.map(Ok))
        .or_else(|| Detector::of(&titles[level]))
        .or_else(|| meta(&DETECTOR).and_then(|t| Detector::of(t.0)))
        .transpose()?;
    let hz_of = |r: &[&str]| plan_hz.or_else(|| at(r, freq, frequency_unit)).or(common);
    let ask = [
        (hz_of(&rows[0].1).is_none(), "frequency = \"MHz\""),
        (known.is_none() && !h.field, "unit = \"dBuV\""),
        (known.is_none() && h.field, "unit = \"V/m\""),
        (
            detector.is_none(),
            "detector = \"peak\", \"quasi-peak\" or \"average\"",
        ),
    ];
    let ask: Vec<&str> = ask.iter().filter(|a| a.0).map(|a| a.1).collect();
    let (Some((mut unit, mut add)), Some(detector), true) = (known, detector, ask.is_empty())
    else {
        return Err(format!(
            "the file does not say it: give {}",
            ask.join(" and ")
        ));
    };

    let mut points = Vec::with_capacity(rows.len());
    let mut hz = "";
    for (n, r) in &rows {
        let bad = |what: &str| format!("line {n}: {what}: \"{}\"", r.join(" | "));
        let value = |c: usize| r.get(c).and_then(|s| cell(s, form.comma)).map(|v| v.0);
        let u = hz_of(r).ok_or_else(|| bad("no unit of the frequency"))?;
        hz = u.0;
        let f = value(freq).ok_or_else(|| bad("no frequency"))? * u.1;
        let v = match (value(level), r.get(level)) {
            (Some(v), _) => v,
            (None, c) if c.is_none_or(|s| gap(s)) => continue,
            _ => return Err(bad("no level")),
        };
        let v = match unit.starts_with("dB") {
            false if v > 0.0 => 20.0 * log10(v),
            false if v == 0.0 => continue,
            true => v,
            false => return Err(bad("a field below 0")),
        };
        if v.abs() > MOST_DB || !(0.0..=1e13).contains(&f) {
            return Err(bad("this cannot be a frequency and a level in dB"));
        }
        // an analyzer starts at 0 Hz
        if f > 0.0 {
            points.push((f, v));
        }
    }
    if points.len() < ROWS {
        return Err(format!(
            "{} has fewer than {ROWS} levels",
            label(&titles, level)
        ));
    }
    points.sort_by(|a, b| a.0.total_cmp(&b.0));

    let from = |plan: bool| if plan { PLAN } else { FILE };
    let mut out = vec![format!(
        "{} levels from {} to {}; decimal {}; {} = frequency in {hz} ({}); {} = level in {unit} \
         ({}); detector {} ({})",
        points.len(),
        eng_fmt(points[0].0, "Hz"),
        eng_fmt(points[points.len() - 1].0, "Hz"),
        if form.comma { "comma" } else { "point" },
        label(&titles, freq),
        from(plan_hz.is_some()),
        label(&titles, level),
        from(plan_db.is_some()),
        detector.name(),
        from(h.detector.is_some())
    )];
    if all.len() > 1 {
        out.push(format!("table {} of {} in the file", this + 1, all.len()));
    }
    if points.len() < rows.len() {
        out.push(format!(
            "{} rows without a level left out",
            rows.len() - points.len()
        ));
    }
    if unit == "dBm" {
        let file = || {
            number(
                meta(&["impedance", "inputimpedance"])?
                    .0
                    .split(' ')
                    .next()?,
                false,
            )
        };
        let z = h
            .impedance
            .or_else(file)
            .filter(|z| *z > 0.0 && z.is_finite());
        let z = z.ok_or(
            "levels in dBm: give impedance = 50 if the input of the receiver has 50 ohm, for the \
             voltage in dBuV",
        )?;
        (unit, add) = ("dBuV", 90.0 + 10.0 * log10(z));
        out.push(format!(
            "dBm at {z} ohm ({}): {add:.2} dB added for dBuV",
            from(h.impedance.is_some())
        ));
    }
    for p in &mut points {
        p.1 += add;
    }
    if h.field {
        let end = out[0].rfind("; detector").unwrap_or(out[0].len());
        out[0].truncate(end);
        return Ok(LabTable {
            points,
            unit: if unit.ends_with("V/m") {
                "dBuV/m"
            } else {
                unit
            },
            detector,
            rbw: None,
            said: out,
        });
    }
    let corr = (titles.iter()).find(|t| {
        ["corr", "korr", "transd"]
            .iter()
            .any(|w| plain(t).contains(w))
    });
    let named = meta(&["transducer", "transducerfactor"])
        .map(|t| t.0)
        .or(corr.map(|t| &**t));
    out.push(match named {
        Some(t) => format!("the file names a correction, \"{t}\": it counts as included"),
        None => {
            "the file does not say whether the factors of the network, the cable and a limiter \
                 are in the levels: they count as included (if not: add)"
                .into()
        }
    });
    let rbw = meta(&["rbw", "resolutionbandwidth", "resbw"]).and_then(|(v, u)| {
        let (v, own) = cell(v, form.comma)?;
        Some(v * frequency_unit(if own.is_empty() { u } else { own }).map_or(1.0, |u| u.1))
    });
    Ok(LabTable {
        points,
        unit,
        detector,
        rbw,
        said: out,
    })
}

#[cfg(test)]
#[path = "labfile_tests.rs"]
mod tests;
