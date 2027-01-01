//! Curves of the user in a `radiated-emission` test, `curves = [{ ... }]`: the field over what
//! drives it in the run. From a field solver, or from two scans of the laboratory: the field, and the
//! current that made it.
//!
//! The reading of the run plus the curve is what the antenna reads. Whatever the files do not say
//! (unit, excitation) is asked for, never guessed; a curve is never converted to another distance or
//! another cable.

use std::path::Path;

use fs_emi::analyze::eng_fmt;
use fs_emi::radiate::Curve;
use fs_libm::{hypot, log10, sqrt};
use fs_sparam::touchstone::{ReadOptions, ports_from_name, read_with};

use super::keys::Keys;
use super::scan::Line;
use super::{Ctx, Refuse};
use crate::emc::labfile::{self, Detector, Hints, LabTable};
use crate::emc::measured::{bytes_of, quantile, scan_keys};
use crate::study_file::{Data, Node, Problems, Table, fields, number, number_text};

const FORM: &str = "curves = [{ name = \"heat sink\", per = \"V(sw,0)\", file = \"field.csv\", \
                    excited = \"1 V\" }], or field = { file = \"field.csv\" } and current = { file = \
                    \"probe.csv\" } instead of file";
const KEYS: &str = "name per accuracy distance file unit decimal column trace frequency add excited \
                    s1p field current";
const SCAN: &str = "file noise unit detector decimal column trace frequency impedance add";
const DRIVE: &str = "excited: say what the solver drove, \"1 A\" or \"1 V\" at the place of per, or \
                     { wave = \"1 V\" } or { power = \"1 W\", field = \"peak\" } (or \"rms\") into a \
                     port with s1p = \"port.s1p\"";
/// Both levels of two scans are so far above their noise (dB): it adds at most 0.42 dB to each.
const ABOVE: f64 = 10.0;

type Points = Vec<(f64, f64)>;
/// What the solver drove at a frequency, in dB of 1 uV or 1 uA.
type Drive = Box<dyn Fn(f64) -> Option<f64>>;

/// The curves of the test and what the report says of them.
pub(super) fn of(c: &Ctx<'_>, distance: f64) -> Result<(Vec<Line>, Vec<String>), Refuse> {
    let (mut lines, mut notes) = (Vec::<Line>::new(), Vec::new());
    let Some(e) = Keys(c.test).get("curves") else {
        return Ok((lines, notes));
    };
    let list: Vec<&Node> = match &e.value.data {
        Data::List(l) if !l.is_empty() => l.iter().collect(),
        _ => vec![&e.value],
    };
    for (i, n) in list.into_iter().enumerate() {
        let what = format!("curves, number {}", i + 1);
        let wrong = |m: String| Refuse::Plan(format!("{what}: {m}"));
        let (l, said) = one(&c.plan.dir, n, distance).map_err(wrong)?;
        if lines.iter().any(|x| x.name == l.name) {
            return Err(wrong(format!("{} is there twice", l.name)));
        }
        lines.push(l);
        notes.extend(said);
    }
    notes.push(format!(
        "every curve is taken to be the highest field at {distance} m over height, direction and \
         polarisation of the antenna, with the reflecting floor; no file says that (free space: add \
         = 6), and the deck has to load the source as the real cable does"
    ));
    Ok((lines, notes))
}

/// The files that `n` names.
pub fn files<'a>(n: &'a Node, out: &mut Vec<&'a str>) {
    match &n.data {
        Data::List(l) => l.iter().for_each(|n| files(n, out)),
        Data::Table(t) => t.0.iter().for_each(|e| match &e.value.data {
            Data::Text(s) if ["file", "noise", "s1p"].contains(&&*e.key) => out.push(s.trim()),
            _ => files(&e.value, out),
        }),
        _ => {}
    }
}

fn table_of(dir: &Path, file: &str, h: &Hints) -> Result<LabTable, String> {
    labfile::read(&bytes_of(&dir.join(file))?, file, h)
}

fn curve(points: Points) -> Curve {
    let (f, db) = points.into_iter().unzip();
    Curve { f, db }
}

fn word<'a>(t: &'a Table, k: &str) -> Result<Option<&'a str>, String> {
    match t.get(k).map(|n| &n.data) {
        None => Ok(None),
        Some(Data::Text(s)) if !s.trim().is_empty() => Ok(Some(s.trim())),
        Some(_) => Err(format!("{k}: need a text in quotes")),
    }
}

fn checked(p: &Problems) -> Result<(), String> {
    let text = |p: Problems| p.to_string().trim_start_matches([':', ' ']).to_string();
    p.check().map_err(text)
}

/// The table `n` with these keys.
fn table<'a>(n: &'a Node, known: &str, form: &str) -> Result<&'a Table, String> {
    let mut p = Problems::new("");
    let t = fields("", n, &known.split(' ').collect::<Vec<_>>(), &mut p);
    checked(&p)?;
    t.ok_or(format!("need {form}"))
}

fn one(dir: &Path, n: &Node, distance: f64) -> Result<(Line, Vec<String>), String> {
    let t = table(n, KEYS, FORM)?;
    let above_0 = |k: &str| {
        let v = t.get(k).map(|n| number(n).filter(|x| *x > 0.0));
        v.map(|v| v.ok_or(format!("{k}: need a number above 0")))
            .transpose()
    };
    let name = word(t, "name")?.ok_or("name is missing")?;
    let per = word(t, "per")?.unwrap_or("");
    let volt = match per.get(..2) {
        Some("V(" | "v(") => true,
        Some("I(" | "i(") => false,
        _ => {
            return Err(
                "per: need what drives the field in the run, \"I(L1)\" or \"V(a,b)\"".into(),
            );
        }
    };
    if let Some(d) = above_0("distance")?.filter(|d| *d != distance) {
        return Err(format!(
            "distance: the curve is for {d} m, the test for {distance} m; no curve is converted"
        ));
    }
    let (mut points, mut said) = match (t.get("file"), t.get("field"), t.get("current")) {
        (Some(_), None, None) => solver(dir, t, volt, distance)?,
        (None, Some(e), Some(i)) if !volt => scans(dir, e, i)?,
        (None, Some(_), Some(_)) => return Err("field and current go with per = \"I(...)\"".into()),
        _ => return Err(format!("need {FORM}")),
    };
    // of two values at the same frequency the higher one
    points.sort_by(|a, b| a.0.total_cmp(&b.0).then(b.1.total_cmp(&a.1)));
    points.dedup_by_key(|x| x.0);
    let [first, .., last] = points[..] else {
        return Err("fewer than two frequencies have a value".into());
    };
    let accuracy = match above_0("accuracy")? {
        Some(a) => format!("+-{a} dB"),
        None => "accuracy not known".into(),
    };
    said.push(format!(
        "curve {name}: field per {per}, {} points from {} to {}, {accuracy}",
        points.len(),
        eng_fmt(first.0, "Hz"),
        eng_fmt(last.0, "Hz")
    ));
    let line = Line {
        name: format!("curve {name}, {accuracy}"),
        signal: per.into(),
        factor: Some(curve(points)),
        silent: Some("nothing in the run drives this field"),
    };
    Ok((line, said))
}

/// The curve of a field solver over the voltage or the current that it drove.
fn solver(
    dir: &Path,
    t: &Table,
    volt: bool,
    distance: f64,
) -> Result<(Points, Vec<String>), String> {
    let mut p = Problems::new("");
    let (file, mut h, mut add) = scan_keys("", 0, t, &mut p);
    checked(&p)?;
    (h.field, h.detector) = (true, Some(Detector::Peak));
    // field times distance, in V
    let volts = |u: &&mut String| ["v", "mv", "uv"].contains(&&*u.to_lowercase());
    if let Some(u) = h.unit.as_mut().filter(volts) {
        u.push_str("/m");
        add -= 20.0 * log10(distance);
    }
    let x = table_of(dir, &file, &h)?;
    let drive: Drive = match (x.unit, t.get("excited")) {
        ("dBuV/m", Some(n)) => excitation(dir, n, word(t, "s1p")?, volt)?,
        ("dBuV/m", None) => return Err(DRIVE.into()),
        ("dB(1/m)", None) if volt => Box::new(|_| Some(0.0)),
        ("dB(ohm/m)", None) if !volt => Box::new(|_| Some(0.0)),
        (u, _) => {
            return Err(format!(
                "a curve in {u} is per volt (dB(1/m), per = \"V(...)\") or per ampere (dB(ohm/m), per \
                 = \"I(...)\") already, without excited"
            ));
        }
    };
    let points = (x.points.iter()).filter_map(|(f, l)| Some((*f, l + add - drive(*f)?)));
    Ok((points.filter(|p| p.1.is_finite()).collect(), x.said))
}

fn excitation(dir: &Path, n: &Node, s1p: Option<&str>, volt: bool) -> Result<Drive, String> {
    let amount = |s: &str, unit: char| {
        let s = s.trim().strip_suffix([unit, unit.to_ascii_lowercase()])?;
        number_text(s).filter(|x| *x > 0.0)
    };
    let db = |x: f64| 120.0 + 20.0 * log10(x);
    let (w, s1p) = match (&n.data, s1p) {
        (Data::Text(s), None) => {
            let a = amount(s, if volt { 'V' } else { 'A' }).ok_or(DRIVE)?;
            return Ok(Box::new(move |_| Some(db(a))));
        }
        (Data::Table(_), Some(s1p)) => (table(n, "wave power field", DRIVE)?, s1p),
        _ => return Err(DRIVE.into()),
    };
    let o = ReadOptions {
        ports: ports_from_name(s1p),
        ..ReadOptions::default()
    };
    let net = read_with(&bytes_of(&dir.join(s1p))?, &o)
        .map_err(|e| format!("{s1p}: {e}"))?
        .net;
    if net.n() != 1 || net.f().len() < 2 {
        return Err(format!("{s1p}: need one port and two frequencies or more"));
    }
    let of = |k: &str, unit: char| word(w, k).map(|s| s.and_then(|s| amount(s, unit)));
    let z0 = net.z0()[0];
    let wave = match (of("wave", 'V')?, of("power", 'W')?, word(w, "field")?) {
        (Some(v), None, None) => v,
        (None, Some(p), Some("peak")) => sqrt(2.0 * p * z0),
        (None, Some(p), Some("rms")) => sqrt(p * z0),
        _ => return Err(DRIVE.into()),
    };
    // the wave and what comes back add up to the voltage; the current is their difference
    let part = |of: fn(&fs_sparam::C64) -> f64| Curve {
        f: net.f().to_vec(),
        db: net.s().iter().map(of).collect(),
    };
    let (re, im) = (part(|s| s.re), part(|s| s.im));
    Ok(Box::new(move |f| {
        let (re, im) = (re.near(f)?, im.near(f)?);
        Some(db(match volt {
            true => wave * hypot(1.0 + re, im),
            false => wave * hypot(1.0 - re, im) / z0,
        }))
    }))
}

/// The field over the current, both measured with the same receiver.
fn scans(dir: &Path, field: &Node, current: &Node) -> Result<(Points, Vec<String>), String> {
    let (e, field) = scan(dir, field, "dBuV/m").map_err(|m| format!("field: {m}"))?;
    let (i, current) = scan(dir, current, "dBuA").map_err(|m| format!("current: {m}"))?;
    if e.detector != i.detector || e.rbw.zip(i.rbw).is_some_and(|(a, b)| a != b) {
        return Err("field and current: both need the same detector and the same bandwidth".into());
    }
    let near = |f: f64| {
        let i = current.partition_point(|x| x.0 < f * (1.0 - 1e-6));
        current.get(i).filter(|x| x.0 < f * (1.0 + 1e-6))
    };
    let points: Points = (field.iter())
        .filter_map(|(f, e)| Some((*f, e - near(*f)?.1)))
        .collect();
    let mut said = [e.said, i.said].concat();
    said.push(format!(
        "{} frequencies are in both files with levels {ABOVE} dB or more above their noise",
        points.len()
    ));
    if points.len() < 2 {
        return Err(format!(
            "{}; both scans need the same steps, and noise = \"off.csv\" (a scan with the device off) \
             in field and in current",
            said[said.len() - 1]
        ));
    }
    Ok((points, said))
}

/// One scan, and its levels above the noise.
fn scan(dir: &Path, n: &Node, unit: &str) -> Result<(LabTable, Points), String> {
    let t = table(n, SCAN, "{ file = \"scan.csv\" }")?;
    let mut p = Problems::new("");
    let (file, h, add) = scan_keys("", 0, t, &mut p);
    checked(&p)?;
    let x = table_of(dir, &file, &h)?;
    let off = match word(t, "noise")? {
        Some(f) => Some(table_of(dir, f, &h)?),
        None => None,
    };
    let same = |o: &LabTable| o.unit == x.unit && o.detector == x.detector;
    if x.unit != unit || !off.as_ref().is_none_or(same) {
        return Err(format!("need {unit}, and noise with the same detector"));
    }
    let off = off.map(|o| curve(o.points));
    let level: Vec<f64> = x.points.iter().map(|p| p.1).collect();
    let good = |(i, (f, l)): (usize, &(f64, f64))| {
        let noise = match &off {
            Some(o) => o.at(*f)?,
            // the levels around it
            None => {
                let part = i.saturating_sub(60)..(i + 61).min(level.len());
                quantile(level[part].to_vec(), 0.5)?
            }
        };
        (l - noise >= ABOVE).then_some((*f, l + add))
    };
    let points = x.points.iter().enumerate().filter_map(good).collect();
    Ok((x, points))
}
