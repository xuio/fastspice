//! The settled spectra that `.hb ... save` writes (`<deck>.hbs`) and `.hb ... start=<file>`
//! starts from: plain text, one solution per `.step` point and per driven port of `.net ... hb`.
//!
//! ```text
//! * fastspice .hb spectra 1
//! .solution pin=-20 r=50
//! .port v1
//! .tones 1e9 1.01e9
//! .line 0 0 0
//! .line 1000000000 1 0
//! V(out)<tab>0.5 0 0.1 -0.2
//! .end
//! ```
//! A `.line` has its frequency and the harmonic of every tone; a row has a name and, per line,
//! the real and the imaginary part of the peak phasor. The numbers are the shortest ones that
//! read back as the same bits.

use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

const HEAD: &str = "* fastspice .hb spectra 1";

/// One settled state.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HbSolution {
    /// The values of `.step`.
    pub step: Vec<(String, f64)>,
    /// The driven port of a `.net ... hb` run.
    pub port: Option<String>,
    pub tones: Vec<f64>,
    /// Frequency and harmonic per tone, from 0 Hz.
    pub lines: Vec<(f64, Vec<i32>)>,
    /// Name and phasors (re, im) per line.
    pub rows: Vec<(String, Vec<[f64; 2]>)>,
}

/// The solutions of a file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HbFile {
    /// Its name as written in the card, for messages.
    pub name: String,
    pub solutions: Vec<HbSolution>,
}

/// The first line of a file.
pub fn head() -> String {
    format!("{HEAD}\n")
}

impl HbSolution {
    /// Its part of a file.
    pub fn text(&self) -> String {
        let mut t = String::from(".solution");
        for (name, x) in &self.step {
            let _ = write!(t, " {name}={x:e}");
        }
        if let Some(p) = &self.port {
            let _ = write!(t, "\n.port {p}");
        }
        t.push_str("\n.tones");
        for f in &self.tones {
            let _ = write!(t, " {f:e}");
        }
        t.push('\n');
        for (f, k) in &self.lines {
            let _ = write!(t, ".line {f:e}");
            for k in k {
                let _ = write!(t, " {k}");
            }
            t.push('\n');
        }
        for (name, v) in &self.rows {
            t.push_str(name);
            for (l, [re, im]) in v.iter().enumerate() {
                let _ = write!(t, "{}{re:e} {im:e}", if l == 0 { '\t' } else { ' ' });
            }
            t.push('\n');
        }
        t.push_str(".end\n");
        t
    }
}

/// The solution of a file that a run starts from ([`HbFile::pick`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Picked<'a> {
    pub solution: &'a HbSolution,
    /// It has the `.step` values of the run.
    pub same: bool,
    /// None has them exactly, and more than one nearly.
    pub doubt: bool,
}

/// Two `.step` values within this share of each other are one value.
const NEAR: f64 = 1e-9;

impl HbFile {
    /// Reads a file; `Err` names the line that is wrong.
    pub fn parse(name: &str, text: &str) -> Result<HbFile, String> {
        let mut lines = text.lines().enumerate();
        match lines.next() {
            Some((_, l)) if l.trim_end() == HEAD => {}
            _ => return Err("it was not written by .hb ... save".into()),
        }
        let mut solutions = Vec::new();
        let mut open: Option<HbSolution> = None;
        for (i, l) in lines {
            let l = l.trim_end();
            if l.is_empty() {
                continue;
            }
            row(l, &mut open, &mut solutions)
                .ok_or_else(|| format!("line {} is damaged", i + 1))?;
        }
        if open.is_some() {
            return Err("its end is missing".into());
        }
        if solutions.is_empty() {
            return Err("it has no solution".into());
        }
        Ok(HbFile {
            name: name.into(),
            solutions,
        })
    }

    /// The solution of the same `.step` point and port (`true`), else the first one of the port, else
    /// the first one.
    /// The exact values win over near ones (a list and a range write the same value with other last
    /// digits), and of near ones the nearest.
    pub fn pick(&self, step: &[(String, f64)], port: Option<&str>) -> Option<Picked<'_>> {
        let of = (self.solutions.iter()).filter(|s| s.port.as_deref() == port);
        // the largest relative distance of a value, if the names are the same and all are near
        let far = |s: &HbSolution| -> Option<f64> {
            if s.step.len() != step.len() {
                return None;
            }
            (s.step.iter().zip(step)).try_fold(0.0, |far, (a, b)| {
                let d = (a.1 - b.1).abs();
                (a.0 == b.0 && d <= NEAR * a.1.abs()).then(|| {
                    let d = if d == 0.0 { 0.0 } else { d / a.1.abs() };
                    if d > far { d } else { far }
                })
            })
        };
        let mut near: Vec<(f64, &HbSolution)> =
            of.clone().filter_map(|s| Some((far(s)?, s))).collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        Some(match near[..] {
            [(d, solution), ..] => Picked {
                solution,
                same: true,
                doubt: d > 0.0 && near.len() > 1,
            },
            [] => Picked {
                solution: of.clone().next().or(self.solutions.first())?,
                same: false,
                doubt: false,
            },
        })
    }
}

fn number(t: &str) -> Option<f64> {
    t.parse().ok().filter(|x: &f64| x.is_finite())
}

/// One line of the file. `None`: it is damaged.
fn row(l: &str, open: &mut Option<HbSolution>, done: &mut Vec<HbSolution>) -> Option<()> {
    if let Some((name, v)) = l.split_once('\t') {
        let s = open.as_mut()?;
        let v: Vec<f64> = v.split(' ').map(number).collect::<Option<_>>()?;
        if v.len() != 2 * s.lines.len() {
            return None;
        }
        let v = v.chunks_exact(2).map(|c| [c[0], c[1]]).collect();
        s.rows.push((name.into(), v));
        return Some(());
    }
    let mut words = l.split(' ');
    match words.next()? {
        ".solution" if open.is_none() => {
            let step = words.map(|w| {
                let (name, x) = w.split_once('=')?;
                Some((name.to_string(), number(x)?))
            });
            *open = Some(HbSolution {
                step: step.collect::<Option<_>>()?,
                ..HbSolution::default()
            });
        }
        ".port" => open.as_mut()?.port = Some(words.next()?.into()),
        ".tones" => {
            let s = open.as_mut().filter(|s| s.tones.is_empty())?;
            s.tones = words.map(number).collect::<Option<_>>()?;
            if s.tones.is_empty() || s.tones.iter().any(|f| *f <= 0.0) {
                return None;
            }
        }
        ".line" => {
            let s = open
                .as_mut()
                .filter(|s| s.rows.is_empty() && !s.tones.is_empty())?;
            let f = number(words.next()?)?;
            let k: Vec<i32> = words.map(|w| w.parse().ok()).collect::<Option<_>>()?;
            // (0 Hz comes first)
            if k.len() != s.tones.len() || (f == 0.0) != s.lines.is_empty() || f < 0.0 {
                return None;
            }
            s.lines.push((f, k));
        }
        // (a line for every tone, and a value for every line)
        ".end" => done.push(
            open.take()
                .filter(|s| s.lines.len() > 1 && !s.rows.is_empty())?,
        ),
        _ => return None,
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solution(pin: f64, port: Option<&str>) -> HbSolution {
        HbSolution {
            step: vec![("pin".into(), pin)],
            port: port.map(Into::into),
            tones: vec![1e9, 1.01e9],
            lines: vec![
                (0.0, vec![0, 0]),
                (1e9, vec![1, 0]),
                (0.1 + 0.2, vec![-1, 1]),
            ],
            rows: vec![
                (
                    "V(a)".into(),
                    vec![[1.0 / 3.0, 0.0], [-1e-300, 5e-324], [0.0, -0.0]],
                ),
                ("x1:d#i".into(), vec![[1.0, 0.0], [2.0, 3.0], [4.0, 5.0]]),
            ],
        }
    }

    #[test]
    fn the_same_bits_come_back() {
        let all = [
            solution(-20.0, None),
            solution(0.1, None),
            solution(0.1, Some("v1")),
        ];
        let text = all.iter().fold(head(), |t, s| t + &s.text());
        let f = HbFile::parse("a.hbs", &text).unwrap();
        assert_eq!(f.solutions, all);
        assert_eq!(
            f.solutions[0].rows[0].1[2][1].to_bits(),
            (-0.0f64).to_bits()
        );
        let at = |x: f64| vec![("pin".to_string(), x)];
        let pick = |x: &[(String, f64)], port| {
            let p = f.pick(x, port).unwrap();
            let k = all.iter().position(|s| s == p.solution).unwrap();
            (k, p.same, p.doubt)
        };
        assert_eq!(pick(&at(0.1), None), (1, true, false));
        assert_eq!(pick(&at(0.2), None), (0, false, false));
        assert_eq!(pick(&[], Some("v1")), (2, false, false));
        assert_eq!(pick(&at(0.1), Some("v2")), (0, false, false));
    }

    /// Two values nearer to each other than the last digits of a range.
    #[test]
    fn the_exact_step_value_wins() {
        let all = [solution(1e9, None), solution(1000000000.5, None)];
        let text = all.iter().fold(head(), |t, s| t + &s.text());
        let f = HbFile::parse("a.hbs", &text).unwrap();
        for (x, want, doubt) in [
            (1e9, 0, false),
            (1000000000.5, 1, false),
            (1000000000.4, 1, true),
            (1000000000.1, 0, true),
        ] {
            let p = f.pick(&[("pin".into(), x)], None).unwrap();
            assert!(p.same && p.doubt == doubt, "{x}");
            assert_eq!(p.solution, &all[want], "{x}");
        }
    }

    #[test]
    fn a_damaged_file_is_refused() {
        let text = head() + &solution(1.0, None).text();
        assert!(HbFile::parse("a", &text).is_ok());
        let why = |t: &str| HbFile::parse("a", t).unwrap_err();
        assert!(why("* something else\n").contains("not written by"));
        assert!(why("").contains("not written by"));
        assert!(why(&head()).contains("no solution"));
        assert!(why(text.trim_end().trim_end_matches(".end")).contains("end is missing"));
        assert!(why(&text.replace("4e0 5e0", "4e0")).contains("line 8 is damaged"));
        assert!(why(&text.replace("4e0", "nan")).contains("damaged"));
        assert!(why(&text.replace(".line 1e9", ".line -1e9")).contains("damaged"));
        // no tones, no line but 0 Hz, no value
        let bare = head() + ".solution\n.line 0\n.end\n";
        assert!(why(&bare).contains("line 3 is damaged"));
        let tones = |t: &str| why(&(head() + ".solution\n" + t + ".end\n"));
        assert!(tones(".tones\n.line 0\n").contains("line 3"));
        assert!(tones(".tones 1e3\n.line 0 0\nx\t1 0\n").contains("line 6"));
        assert!(tones(".tones 1e3\n.line 0 0\n.line 1e3 1\n").contains("line 6"));
    }
}
