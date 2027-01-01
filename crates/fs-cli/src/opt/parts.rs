//! `[parts]`: lists of real parts, and the places of the board that take one of them. In the search,
//! the journal and the tolerance check a place is a number, the position of its part in the list.

use std::path::PathBuf;
use std::rc::Rc;

use fs_analysis::opt::{Param, Sum};
use fs_front::vary::{Op, Override, glob};
use fs_front::{Source, Swaps};

use super::Request;
use crate::job;
use crate::study_file::{Data, Entry, Goal, Problems, StudyFile, Want, fields, named, need_number};
use crate::tol::alt::model_file;

const OPEN: &str = "open";

pub struct Part {
    /// What stands behind the nodes on the X line, or `open`.
    pub text: String,
    area: Option<f64>,
    cost: Option<f64>,
}

impl Part {
    /// What it adds to the goal `total`.
    fn adds(&self, total: &str) -> Option<f64> {
        match total {
            "total.area" => self.area,
            "total.cost" => self.cost,
            _ => Some(f64::from(u8::from(self.text != OPEN))),
        }
    }
}

pub struct Place {
    pub name: String,
    line: usize,
    pub list: Rc<Vec<Part>>,
    /// `start` of the study file.
    pub start: Option<usize>,
}

#[derive(Default)]
pub struct Parts {
    pub places: Vec<Place>,
    files: Vec<PathBuf>,
}

impl Parts {
    /// Reads the lists, the places in `[param]` and what the totals need of them.
    pub fn read(f: &StudyFile) -> Result<Parts, Problems> {
        let mut p = Problems::new(&f.name);
        let mut out = Parts::default();
        let mut lists = vec![];
        for e in f.table("parts").map_or(&[][..], |e| named(e, &mut p)) {
            let list = list(e, f, &mut out.files, &mut p);
            lists.push((e.key.trim(), Rc::new(list)));
        }
        let params = match f.table("param").map(|e| &e.value.data) {
            Some(Data::Table(t)) => &t.0[..],
            _ => &[],
        };
        for e in params {
            let what = format!("[param] {}", e.key.trim());
            let Data::Table(t) = &e.value.data else {
                continue;
            };
            let Some(l) = t.0.iter().find(|x| x.key == "parts") else {
                continue;
            };
            fields(&what, &e.value, &["parts", "start"], &mut p);
            let Some((_, list)) = lists.iter().find(|x| x.0 == word(l)) else {
                let m = format!("{what} parts: [parts] has no list {:?}", word(l));
                p.at(l.line, m);
                continue;
            };
            let start = t.0.iter().find(|x| x.key == "start");
            let at = |s: &Entry| (list.iter()).position(|x| x.text.eq_ignore_ascii_case(word(s)));
            if let Some(s) = start.filter(|s| at(s).is_none()) {
                p.at(s.line, format!("{what} start: not in the list {}", word(l)));
            }
            out.places.push(Place {
                name: e.key.trim().into(),
                line: e.line,
                list: list.clone(),
                start: start.and_then(at),
            });
        }
        p.check()?;
        for g in &f.totals {
            out.total(g, &mut p);
        }
        if let ([], [g, ..]) = (&f.goals[..], &f.totals[..]) {
            let m = "[goal]: a total needs a second goal, a .meas of the deck";
            p.at(g.line, m);
        }
        p.check()?;
        Ok(out)
    }

    /// Whether the parts have what the goal `g` adds up, and can meet it.
    fn total(&self, g: &Goal, p: &mut Problems) {
        let mut bad = |m: String| p.at(g.line, format!("[goal] {}: {m}", g.name));
        if self.places.is_empty() {
            return bad("no [param] has parts to add up".into());
        }
        let (mut least, mut most) = (0.0, 0.0);
        for x in &self.places {
            let mut all = vec![];
            for part in x.list.iter() {
                match part.adds(&g.name) {
                    Some(v) => all.push(v),
                    None => return bad(format!("{} in [parts] has no such value", part.text)),
                }
            }
            all.sort_by(f64::total_cmp);
            least += all.first().copied().unwrap_or(0.0);
            most += all.last().copied().unwrap_or(0.0);
        }
        if let Want::Limits { min, max } = g.want
            && (max.is_some_and(|m| least > m * (1.0 + 1e-12)) || min.is_some_and(|m| most < m))
        {
            bad(format!(
                "no choice can meet it, the total is {least} to {most}"
            ));
        }
    }

    /// Puts the places and the files of the parts into the deck options.
    pub fn into_swaps(self, s: &mut Swaps) {
        let place = |x: &Place| fs_front::Place {
            elem: x.name.clone(),
            choices: x.list.iter().map(|c| c.text.clone()).collect(),
        };
        s.places = self.places.iter().map(place).collect();
        for f in self.files {
            if !s.files.contains(&f) {
                s.files.push(f);
            }
        }
    }

    pub fn place(&self, name: &str) -> Option<&Place> {
        (self.places.iter()).find(|x| x.name.eq_ignore_ascii_case(name.trim()))
    }

    /// The place that `name`, a name or a pattern of the study file, or a part of it stands for:
    /// what is there is not known before the search.
    pub fn holds(&self, name: &str) -> Option<&str> {
        let low = name.trim().to_lowercase();
        let head = low.split(['.', '(']).next().unwrap_or_default();
        let all = head.len() == low.len() && head.contains('*');
        let hit = |x: &&Place| glob(head, &x.name.to_lowercase());
        let found = self.places.iter().find(hit).filter(|_| !all);
        found.map(|x| x.name.as_str())
    }

    /// The totals of `f` for the search with the parameters `params`.
    pub fn sums(&self, f: &StudyFile, params: &[Param]) -> Vec<Sum> {
        let of = |g: &Goal, x: &Param| {
            let list = self.place(&x.name).map(|x| x.list.iter());
            let adds = |c: &Part| c.adds(&g.name).unwrap_or(0.0);
            list.map_or(vec![], |l| l.map(adds).collect())
        };
        (f.totals.iter().enumerate())
            .map(|(i, g)| Sum {
                goal: f.goals.len() + i,
                of: params.iter().map(|x| of(g, x)).collect(),
            })
            .collect()
    }

    /// Builds the circuit once with every part, without a simulation: a missing subcircuit, a
    /// wrong number of nodes or a wrong parameter is found before the first run.
    pub fn check(&self, r: &Request, src: &mut Source) -> Result<(), Problems> {
        let mut p = Problems::new(&r.file.name);
        let cat = src.catalog();
        let mut try_with = |set: &[(&Place, usize)]| {
            let one = |(x, k): &(&Place, usize)| Override {
                target: x.name.clone(),
                op: Op::Set(*k as f64),
            };
            let set = cat.resolve(&set.iter().map(one).collect::<Vec<_>>());
            let set = set.map_err(|e| e.to_string())?;
            let done = job::source_run(src, &set, Some(0), &r.opts);
            done.map(|_| ()).map_err(|e| e.message())
        };
        let most = self.places.iter().map(|x| x.list.len()).max();
        for k in 0..most.unwrap_or(0) {
            let all: Vec<_> = (self.places.iter())
                .map(|x| (x, k % x.list.len()))
                .collect();
            let Err(why) = try_with(&all) else { continue };
            let before = p.list.len();
            for (x, k) in all.into_iter().filter(|(x, _)| k < x.list.len()) {
                if let Err(m) = try_with(&[(x, k)]) {
                    p.at(x.line, format!("{} = {}: {m}", x.name, x.list[k].text));
                }
            }
            if p.list.len() == before {
                p.at(0, why);
            }
        }
        p.check()
    }
}

fn word(e: &Entry) -> &str {
    match &e.value.data {
        Data::Text(s) => s.trim(),
        _ => "",
    }
}

/// One list of `[parts]`.
fn list(e: &Entry, f: &StudyFile, files: &mut Vec<PathBuf>, p: &mut Problems) -> Vec<Part> {
    let what = format!("[parts] {}", e.key.trim());
    let form = "need a list of at least two of { part = \"NAME\", file = \"X.lib\", area = 0.5, \
                cost = 0.01 }, \"NAME\" and \"open\"";
    let nodes = match &e.value.data {
        Data::List(l) if l.len() > 1 => &l[..],
        _ => {
            p.at(e.line, format!("{what}: {form}"));
            return vec![];
        }
    };
    let mut out: Vec<Part> = vec![];
    for n in nodes {
        let (mut text, mut area, mut cost) = (String::new(), None, None);
        match &n.data {
            Data::Text(s) => text = s.trim().into(),
            _ => {
                let t = fields(&what, n, &["part", "file", "area", "cost"], p);
                for x in t.iter().flat_map(|t| &t.0) {
                    let of = format!("{what} {}", x.key);
                    match x.key.as_str() {
                        "part" => text = word(x).into(),
                        "file" if word(x).is_empty() => {
                            p.at(x.line, format!("{of}: need a name in quotes"));
                        }
                        "file" => files.push(model_file(&f.dir, word(x))),
                        k @ ("area" | "cost") => {
                            let v = need_number(x, &of, p);
                            if v.is_some_and(|v| v < 0.0) {
                                p.at(x.line, format!("{of}: must not be negative"));
                            }
                            *(if k == "area" { &mut area } else { &mut cost }) = v;
                        }
                        _ => {}
                    }
                }
            }
        }
        if text.eq_ignore_ascii_case(OPEN) {
            text = OPEN.into();
            (area, cost) = (area.or(Some(0.0)), cost.or(Some(0.0)));
        }
        if text.is_empty() {
            p.at(n.line, format!("{what}: {form}"));
        } else if out.iter().any(|x| x.text.eq_ignore_ascii_case(&text)) {
            p.at(n.line, format!("{what}: {text} is in the list twice"));
        }
        out.push(Part { text, area, cost });
    }
    out
}
