//! `fastspice analyze sparam --parts FOLDER|FILE...`: a table of part files, one line per file
//! ([`fs_sparam::part`]). A file that cannot be read is a line with the reason.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use fs_analysis::json::{Obj, arr, opt as jopt, str as js};
use fs_sparam::check::{Limits, Verdict, check};
use fs_sparam::impedance::PartKind;
use fs_sparam::part::{Kind, Part, part};
use fs_sparam::touchstone::{ReadOptions, ports_from_name, read_with};
use fs_spec::fmax;

use super::sparam::{Fail, is_touchstone};
use crate::emc::report::eng;

/// A value this factor away from the one in the comments of the file stands out.
const FACTOR: f64 = 1.5;

struct Row {
    name: String,
    part: Part,
    range: Option<(f64, f64)>,
    /// From the comments of the file, F or H.
    said: Option<f64>,
    stands_out: bool,
    problems: Vec<String>,
}

/// The files of the list; of a folder those with the name of an S-parameter file.
fn files(from: &[String]) -> Result<Vec<PathBuf>, Fail> {
    let mut out = Vec::new();
    for s in from {
        let p = PathBuf::from(s);
        if !p.is_dir() {
            out.push(p);
            continue;
        }
        let e = |e: std::io::Error| (4, format!("{s}: {e}"));
        for f in std::fs::read_dir(&p).map_err(e)? {
            let f = f.map_err(e)?.path();
            if is_touchstone(&f) && f.is_file() {
                out.push(f);
            }
        }
    }
    match out.is_empty() {
        true => Err((4, "--parts: no S-parameter files there".into())),
        false => Ok(out),
    }
}

/// The first value with the unit `F` or `H` in the comments before the data: `100 nF`, `0.1uF`,
/// `1e-7 F`.
fn said(raw: &[u8], unit: char) -> Option<f64> {
    for l in raw.split(|c| matches!(c, b'\n' | b'\r')) {
        let l = l.trim_ascii();
        match l.first() {
            Some(b'!') => {}
            Some(b'0'..=b'9' | b'+' | b'-' | b'.') => return None,
            _ => continue,
        }
        let l = String::from_utf8_lossy(l).into_owned();
        let v = l.match_indices(unit).find_map(|(i, _)| {
            let after = l[i + 1..].chars().next();
            if after.is_some_and(|c| c.is_alphanumeric()) {
                return None;
            }
            let head = l[..i].trim_end();
            let prefix = head.chars().next_back()?;
            let scale = match prefix {
                'p' | 'P' => 1e-12,
                'n' | 'N' => 1e-9,
                'u' | 'U' | '\u{b5}' | '\u{3bc}' => 1e-6,
                _ => 1.0,
            };
            let head = match scale == 1.0 {
                true => head,
                false => head[..head.len() - prefix.len_utf8()].trim_end(),
            };
            let digit = |c: char| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '-' | '+');
            let word = head.rsplit(|c| !digit(c)).next()?;
            // `1 F` may be anything, `1e-7 F` not
            let v: f64 = word.parse().ok()?;
            (v > 0.0 && (scale < 1.0 || v < 1e-3)).then_some(v * scale)
        });
        if v.is_some() {
            return v;
        }
    }
    None
}

fn row(p: &Path, how: Option<PartKind>) -> Row {
    let mut r = Row {
        name: p.to_string_lossy().into_owned(),
        part: Part::default(),
        range: None,
        said: None,
        stands_out: false,
        problems: vec![],
    };
    let read = || -> Result<_, String> {
        let raw = std::fs::read(p).map_err(|e| e.to_string())?;
        let o = ReadOptions {
            ports: ports_from_name(&r.name),
            ..ReadOptions::default()
        };
        let t = read_with(&raw, &o).map_err(|e| e.to_string())?;
        let part = part(&t.net, how).map_err(|e| e.to_string())?;
        Ok((raw, t, part))
    };
    let (raw, t, part) = match read() {
        Ok(x) => x,
        Err(e) => {
            r.problems.push(format!("not read: {e}"));
            return r;
        }
    };
    let f = t.net.f();
    r.range = f.first().copied().zip(f.last().copied());
    r.problems
        .extend(part.remarks.iter().map(|s| s.to_string()));
    let unit = match part.kind {
        Some(Kind::Capacitor) => Some('F'),
        Some(Kind::Coil) => Some('H'),
        _ => None,
    };
    r.said = unit.and_then(|u| said(&raw, u));
    if let (Some(said), Some(v), Some(u)) = (r.said, part.value, unit)
        && fmax(v / said, said / v) > FACTOR
    {
        r.stands_out = true;
        r.problems
            .push(format!("its comments say {}", eng(said, &u.to_string())));
    }
    r.part = part;
    let warnings = t.notices.iter().filter(|n| n.warning).map(|n| &n.msg);
    // the first sentence is enough here, `analyze sparam FILE` has all of it
    r.problems
        .extend(warnings.map(|m| m.split([':', ';']).next().unwrap_or(m).to_string()));
    if fs_dev::snptran::wrong_unit(f.last().copied().unwrap_or(0.0)).is_some() {
        r.problems.push("frequencies no part has".into());
    }
    let c = check(&t.net, &Limits::default());
    if c.passivity.verdict == Verdict::Fail {
        r.problems
            .push(format!("gives power (S {:.1e} above 1)", c.passivity.value));
    }
    if c.causality.verdict == Verdict::Fail {
        r.problems.push("looks not causal".into());
    }
    r
}

/// The table; `true` if there is nothing to say about any file.
pub(super) fn run(
    from: &[String],
    how: Option<PartKind>,
    by_value: bool,
    form: &str,
    out: &mut String,
) -> Result<bool, Fail> {
    let files = files(from)?;
    let workers = crate::pool::detect().perf.max(1);
    let mut rows = crate::emi::par_map(&files, workers, |p| row(p, how));
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    if by_value {
        // capacitors, coils, resistors, the rest; each from the smallest value on
        let key = |r: &Row| {
            (
                r.part.kind.map_or(3, |k| k as usize),
                r.part.value.unwrap_or(0.0),
            )
        };
        rows.sort_by(|a, b| {
            let ((k, v), (l, w)) = (key(a), key(b));
            k.cmp(&l).then(v.total_cmp(&w))
        });
    }
    match form {
        "json" => json(&rows, out),
        "csv" => csv(&rows, out),
        "list" => rows.iter().filter(|r| r.part.kind.is_some()).for_each(|r| {
            let dc = match (r.part.kind, r.part.how) {
                // (a one-port or a part to ground is open at 0 Hz between line and ground)
                (Some(Kind::Capacitor), Some(PartKind::Shunt)) => " dc=thru",
                (Some(Kind::Capacitor), _) => " dc=open",
                _ => "",
            };
            let name = format!("{}{dc}", r.name);
            let _ = writeln!(out, "{{ part = {}, area = , cost = }},", js(&name));
        }),
        _ => text(&rows, out),
    }
    Ok(rows.iter().all(|r| r.problems.is_empty()))
}

fn unit(k: Option<Kind>) -> &'static str {
    match k {
        Some(Kind::Capacitor) => "F",
        Some(Kind::Coil) => "H",
        _ => "ohm",
    }
}

fn how(r: &Row) -> &'static str {
    match (r.part.how, r.range) {
        (Some(h), _) => h.word(),
        (None, Some(_)) if ports_from_name(&r.name) == Some(1) => "one port",
        _ => "?",
    }
}

fn text(rows: &[Row], out: &mut String) {
    let short = |v: Option<f64>, u: &str| v.map_or("-".into(), |v| eng(v, u));
    let mut t = vec![
        [
            "  file",
            "kind",
            "measured",
            "value",
            "ESR",
            "ESL",
            "resonance",
            "from",
            "to",
            "problems",
        ]
        .map(String::from),
    ];
    t.extend(rows.iter().map(|r| {
        let mark = if r.stands_out { "* " } else { "  " };
        let p = &r.part;
        [
            format!("{mark}{}", r.name),
            p.kind.map_or("?", Kind::word).into(),
            how(r).into(),
            short(p.value, unit(p.kind)),
            short(p.esr, "ohm"),
            short(p.esl, "H"),
            short(p.f0, "Hz"),
            short(r.range.map(|x| x.0), "Hz"),
            short(r.range.map(|x| x.1), "Hz"),
            r.problems.join("; "),
        ]
    }));
    let wide = |i: usize| t.iter().map(|r| r[i].chars().count()).max().unwrap_or(0);
    let wide: Vec<usize> = (0..10).map(wide).collect();
    for r in &t {
        let l: Vec<String> = (r.iter().zip(&wide))
            .map(|(c, w)| format!("{c:<w$}"))
            .collect();
        let _ = writeln!(out, "{}", l.join("  ").trim_end());
    }
    let count = |g: fn(&Row) -> bool| rows.iter().filter(|r| g(r)).count();
    let _ = writeln!(
        out,
        "{} file(s), {} with a value, {} not read, {} far from the value in their comments (*)",
        rows.len(),
        count(|r| r.part.value.is_some()),
        count(|r| r.range.is_none()),
        count(|r| r.stands_out)
    );
}

fn csv(rows: &[Row], out: &mut String) {
    out.push_str(
        "file,kind,measured,value,unit,esr_ohm,esl_h,f_res_hz,f_min_hz,f_max_hz,value_in_comments,problems\n",
    );
    let cell = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    let num = |v: Option<f64>| v.map_or(String::new(), |v| format!("{v:?}"));
    for r in rows {
        let p = &r.part;
        let v = [
            cell(&r.name),
            p.kind.map_or("?", Kind::word).into(),
            how(r).into(),
            num(p.value),
            p.kind.map_or("", |_| unit(p.kind)).into(),
            num(p.esr),
            num(p.esl),
            num(p.f0),
            num(r.range.map(|x| x.0)),
            num(r.range.map(|x| x.1)),
            num(r.said),
            cell(&r.problems.join("; ")),
        ];
        let _ = writeln!(out, "{}", v.join(","));
    }
}

fn json(rows: &[Row], out: &mut String) {
    let one = |r: &Row| {
        let p = &r.part;
        Obj::new()
            .str("file", &r.name)
            .opt_str("kind", p.kind.map(Kind::word))
            .str("measured", how(r))
            .raw("value", jopt(p.value))
            .raw("esr", jopt(p.esr))
            .raw("esl", jopt(p.esl))
            .raw("f_res", jopt(p.f0))
            .raw("f_min", jopt(r.range.map(|x| x.0)))
            .raw("f_max", jopt(r.range.map(|x| x.1)))
            .raw("value_in_comments", jopt(r.said))
            .bool("stands_out", r.stands_out)
            .raw("problems", arr(r.problems.iter().map(|s| js(s))))
            .finish()
    };
    let doc = Obj::new()
        .str("format", fs_analysis::FORMAT)
        .str("kind", "sparam-parts")
        .raw("files", arr(rows.iter().map(one)))
        .finish();
    out.push_str(&doc);
    out.push('\n');
}
