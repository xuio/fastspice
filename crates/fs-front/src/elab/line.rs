//! `W` with `N=`: a lossy coupled line from R, L, G, C per metre, as in the public
//! IBIS-ISS 1.0 specification (ibis.org, ratified 2011-10-07, sections 11.8 and 11.9):
//!
//! ```text
//! W<name> a1 .. aN aref b1 .. bN bref N=<n> L=<m> RLGCMODEL=<model> [temp=<C>]
//! W<name> a1 .. aN aref b1 .. bN bref N=<n> L=<m> FILE="<table>.rlgc" [causal=RG] [fmax=<Hz>] [temp=<C>]
//! .model <model> W MODELTYPE=RLGC N=<n> Lo=.. Co=.. [Ro=..] [Go=..] [Rs=..] [Gd=..]
//! ```
//!
//! A `W` without `N=` stays the current-controlled switch. `FILE=`, `causal=` and `fmax=` are ours; the
//! table format is [`parse_rlgc`]. Everything else of the published syntax (`TABLEMODEL=`, `FGD=`,
//! `Rognd=`, ...) declines with its key. The data are checked in fs-dev (`rlgc`).
//!
//! LTspice's two lossy lines are the same element (probes `devprobe/ol_*`, `pl_*`):
//!
//! ```text
//! O<name> p1 n1 p2 n2 <model> [fmax=<Hz>]
//! .model <model> LTRA(R=.. L=.. C=.. G=.. len=..)                    ; len: 1 when not given
//! P<name> a1 .. aN aref b1 .. bN bref <model> [length=<m>] [fmax=<Hz>]
//! .model <model> CPL R=.. L=.. G=.. C=.. [length=<m>]                ; upper triangles, row by row
//! ```

use fs_ir::fx::FxHashMap as HashMap;
use fs_ir::{InstKind, Model, ModelId, Param, SrcLoc, Value};

use super::{Elab, LErr, decline, err};
use crate::lex::{kv, split_tokens};

/// Most conductors: both ends have names for their currents.
const MAX_N: usize = fs_ir::MOST_CURRENTS / 2 - 1;
/// The `unit` line of a table file: the units are fixed, the line is there to be read by people
/// and to stop a file in other units.
const UNITS: &str = "unit f Hz R ohm/m L H/m G S/m C F/m";

/// A table file named by a `W` card: read with the deck (`library.rs`).
#[derive(Clone, Debug)]
pub struct LineFile {
    /// The file the card is in, and the name as written.
    pub from: u32,
    pub name: String,
    /// Resolved path and content, or why there is none.
    pub data: Result<(String, Vec<u8>), String>,
}

/// Keys and flags of an `LTRA` model that steer LTspice's own integration of the convolution; the
/// delay form has no use for them.
const LTRA_CONTROL: [&str; 12] = [
    "rel",
    "abs",
    "steplimit",
    "nosteplimit",
    "nocontrol",
    "lininterp",
    "quadinterp",
    "mixedinterp",
    "compactrel",
    "compactabs",
    "truncnr",
    "truncdontcut",
];

/// The table files already turned into a model, by path.
#[derive(Default)]
pub(super) struct LineState {
    files: HashMap<String, ModelId>,
}

/// The `FILE=` value of a `W` card with `N=`.
pub fn table_name(card: &str) -> Option<String> {
    if !card.starts_with(['w', 'W']) {
        return None;
    }
    let toks = split_tokens(card);
    let get = |key: &str| {
        toks.iter()
            .filter_map(|t| kv(t))
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.trim().trim_matches(['"', '\'']).to_string())
    };
    get("n").and(get("file"))
}

/// The table of an `.rlgc` file (version 1):
///
/// ```text
/// # rlgc 1
/// conductors 2
/// unit f Hz  R ohm/m  L H/m  G S/m  C F/m
/// # f   R11 R21 R22   L11 L21 L22   G11 G21 G22   C11 C21 C22
/// 0     5   .5  5     ...
/// ```
///
/// The first line names format and version; further `#` lines are comments. One row per frequency:
/// f, then the lower triangles of R, L, G, C row by row, plain numbers without suffixes. Returns
/// `(n, [f, r, l, g, c])`.
pub fn parse_rlgc(text: &str) -> Result<(usize, [Vec<f64>; 5]), String> {
    let mut lines = text
        .trim_start_matches('\u{feff}')
        .lines()
        .enumerate()
        .map(|(k, l)| (k + 1, l.trim()))
        .filter(|(_, l)| !l.is_empty());
    let words = |l: &str| l.split_whitespace().collect::<Vec<_>>().join(" ");
    match lines.next() {
        Some((_, l)) if words(l) == "# rlgc 1" => {}
        _ => return Err("the first line must be `# rlgc 1`".into()),
    }
    let mut lines = lines.filter(|(_, l)| !l.starts_with('#'));
    let n = lines
        .next()
        .and_then(|(_, l)| words(l).strip_prefix("conductors ")?.parse::<usize>().ok())
        .filter(|n| (1..=MAX_N).contains(n))
        .ok_or_else(|| format!("the second line must be `conductors <1 to {MAX_N}>`"))?;
    if lines.next().is_none_or(|(_, l)| words(l) != UNITS) {
        return Err(format!(
            "after `conductors` the line `{UNITS}` must follow (the units are fixed)"
        ));
    }
    let tri = n * (n + 1) / 2;
    let mut t: [Vec<f64>; 5] = Default::default();
    for (k, l) in lines {
        let l = l.split('#').next().unwrap_or("");
        let v: Vec<f64> = l
            .split_whitespace()
            .map(|w| match w.parse::<f64>() {
                Ok(v) if v.is_finite() => Ok(v),
                _ => Err(format!("line {k}: `{w}` is not a number")),
            })
            .collect::<Result<_, _>>()?;
        if v.len() != 1 + 4 * tri {
            return Err(format!(
                "line {k}: {} numbers, a row for {n} conductor(s) has {}",
                v.len(),
                1 + 4 * tri
            ));
        }
        t[0].push(v[0]);
        for (q, m) in v[1..].chunks(tri).enumerate() {
            t[q + 1].extend_from_slice(m);
        }
    }
    Ok((n, t))
}

fn num_param(key: &str, v: f64) -> Param {
    Param {
        key: key.into(),
        value: Value::Num(v),
    }
}

fn list_param(key: &str, v: &[f64]) -> Param {
    Param {
        key: key.into(),
        value: Value::List(v.iter().map(|&v| Value::Num(v)).collect()),
    }
}

impl Elab<'_> {
    /// The card is a line (`N=` given), not the switch.
    pub(super) fn is_line(toks: &[String]) -> bool {
        (toks.iter().skip(1).filter_map(|t| kv(t))).any(|(k, _)| k.eq_ignore_ascii_case("n"))
    }

    pub(super) fn elem_line(
        &mut self,
        toks: &[String],
        name: &str,
        env: usize,
        loc: SrcLoc,
        dp: &str,
    ) -> Result<(), LErr> {
        self.diags.feature(format!("{dp}:elem:W:line"));
        let nodes = toks.iter().skip(1).take_while(|t| kv(t).is_none()).count();
        let (mut n, mut len, mut model, mut file) = (None, None, None, None);
        let (mut causal, mut temp, mut fmax) = (false, None, None);
        for t in &toks[1 + nodes..] {
            let Some((k, v)) = kv(t) else {
                return Err(err(
                    "line:syntax",
                    format!("{name}: `{t}` after the first key=value"),
                ));
            };
            let plain = v.trim().trim_matches(['"', '\'']);
            match k.to_ascii_lowercase().as_str() {
                "n" => n = Some(self.eval_num(v, env)?),
                "l" => len = Some(self.eval_num(v, env)?),
                "rlgcmodel" => model = Some(plain.to_string()),
                "file" => file = Some(plain.to_string()),
                "temp" => temp = Some(self.eval_num(v, env)?),
                "fmax" => fmax = Some(self.eval_num(v, env)?),
                "causal" if plain.eq_ignore_ascii_case("rg") => causal = true,
                "causal" => {
                    return Err(err(
                        "line:param:causal",
                        format!("{name}: causal={plain}: only causal=RG exists"),
                    ));
                }
                key => {
                    return Err(decline(
                        format!("line:param:{key}"),
                        format!("{name}: {k}= is not supported on a lossy line"),
                    ));
                }
            }
        }
        let n = match n {
            Some(v) if v >= 1.0 && v <= MAX_N as f64 && v == v.floor() => v as usize,
            v => {
                return Err(err(
                    "line:n",
                    format!("{name}: N = {}: 1 to {MAX_N} conductors", v.unwrap_or(0.0)),
                ));
            }
        };
        if nodes != 2 * n + 2 {
            return Err(err(
                "line:nodes",
                format!(
                    "{name}: N={n} needs {} nodes (a1..aN aref b1..bN bref), the card has {nodes}",
                    2 * n + 2
                ),
            ));
        }
        let Some(len) = len else {
            return Err(err(
                "line:length",
                format!("{name}: the length L= is missing"),
            ));
        };
        let (id, what) = match (model, file) {
            (Some(m), None) => {
                let found = self.find_model(env, &m)?;
                let id = found.filter(|&id| self.models[id as usize].type_name == "w");
                let Some(id) = id else {
                    return Err(self.unresolved(
                        "line:model",
                        format!("{name}: no `.model {m} W MODELTYPE=RLGC ...`"),
                    ));
                };
                (id, m)
            }
            (None, Some(f)) => (self.line_file(name, &f, loc)?, f),
            _ => {
                return Err(err(
                    "line:data",
                    format!("{name}: give either RLGCMODEL=<model> or FILE=<table>"),
                ));
            }
        };
        let of = self.model_num(id, "n").unwrap_or(0.0);
        if of != n as f64 {
            return Err(err(
                "line:n",
                format!("{name}: N={n}, but {what} has {of} conductor(s)"),
            ));
        }
        let terms: Vec<u32> = toks[1..=nodes].iter().map(|t| self.term(env, t)).collect();
        let mut i = self.inst(name.to_string(), InstKind::LossyLine, terms, loc);
        i.model = Some(id);
        i.temp = temp;
        i.params.push(num_param("l", len));
        if let Some(f) = fmax {
            i.params.push(num_param("fmax", f));
        }
        if causal {
            i.params.push(Param {
                key: "causal".into(),
                value: Value::Str("rg".into()),
            });
        }
        self.push(i)?;
        Ok(())
    }

    /// The model of a table file, made at its first use.
    fn line_file(&mut self, name: &str, file: &str, loc: SrcLoc) -> Result<ModelId, LErr> {
        let lib = self.lib;
        let found = (lib.line_files.iter()).find(|l| l.from == loc.file && l.name == file);
        let (path, raw) = match found.map(|l| &l.data) {
            Some(Ok(d)) => d,
            Some(Err(e)) => {
                return Err(err("line:file-missing", format!("{name}: {file}: {e}")));
            }
            None => {
                return Err(decline(
                    "line:file-name",
                    format!("{name}: FILE= must be a plain file name"),
                ));
            }
        };
        if let Some(&id) = self.line.files.get(path) {
            return Ok(id);
        }
        let text = String::from_utf8_lossy(raw);
        let (n, [f, r, l, g, c]) =
            parse_rlgc(&text).map_err(|e| err("line:file", format!("{name}: {file}: {e}")))?;
        let id = self.models.len() as ModelId;
        self.models.push(Model {
            name: file.to_lowercase(),
            type_name: "w".into(),
            params: vec![
                num_param("n", n as f64),
                list_param("f", &f),
                list_param("r", &r),
                list_param("l", &l),
                list_param("g", &g),
                list_param("c", &c),
            ],
            loc: Some(loc),
        });
        self.line.files.insert(path.clone(), id);
        Ok(id)
    }

    /// `O<name> p1 n1 p2 n2 <LTRA model> [fmax=]`.
    pub(super) fn elem_ltra(
        &mut self,
        toks: &[String],
        name: &str,
        env: usize,
        loc: SrcLoc,
    ) -> Result<(), LErr> {
        let found = self.find_model(env, &toks[5])?;
        let Some(id) = found.filter(|&id| self.models[id as usize].type_name == "ltra") else {
            return Err(self.unresolved(
                "line:model",
                format!("{name}: no `.model {} LTRA(...)`", toks[5]),
            ));
        };
        // LTspice: 1 m when the model has none (probe: twice the delay of len=.5)
        let len = self.model_num(id, "len").unwrap_or(1.0);
        self.lt_line(toks, 4, name, env, loc, (InstKind::Ltra, id, Some(len)))
    }

    /// `P<name> a1 .. aN aref b1 .. bN bref <CPL model> [length=] [fmax=]`. `None`: the last word
    /// before the first `key=` names no CPL model.
    pub(super) fn elem_cpl(
        &mut self,
        toks: &[String],
        name: &str,
        env: usize,
        loc: SrcLoc,
    ) -> Option<Result<(), LErr>> {
        let words = toks.iter().skip(1).take_while(|t| kv(t).is_none()).count();
        if words < 2 {
            return None;
        }
        let id = match self.find_model(env, &toks[words]) {
            Ok(id) => id.filter(|&id| self.models[id as usize].type_name == "cpl")?,
            Err(e) => return Some(Err(e)),
        };
        let n = self.model_num(id, "n").unwrap_or(0.0) as usize;
        if words - 1 != 2 * n + 2 {
            return Some(Err(err(
                "line:nodes",
                format!(
                    "{name}: model {} has {n} conductor(s): {} nodes (a1..aN aref b1..bN bref) are \
                     needed, the card has {}",
                    toks[words],
                    2 * n + 2,
                    words - 1
                ),
            )));
        }
        let len = self.model_num(id, "len");
        Some(self.lt_line(
            toks,
            words - 1,
            name,
            env,
            loc,
            (InstKind::LossyLine, id, len),
        ))
    }

    /// The common part of `O` and `P`: `nodes` nodes, the model, then keys.
    fn lt_line(
        &mut self,
        toks: &[String],
        nodes: usize,
        name: &str,
        env: usize,
        loc: SrcLoc,
        (kind, model, mut len): (InstKind, ModelId, Option<f64>),
    ) -> Result<(), LErr> {
        let mut fmax = None;
        for t in &toks[nodes + 2..] {
            match kv(t).map(|(k, v)| (k.to_ascii_lowercase(), v)) {
                Some((k, v)) if k == "fmax" => fmax = Some(self.eval_num(v, env)?),
                Some((k, v)) if k == "length" && kind == InstKind::LossyLine => {
                    len = Some(self.eval_num(v, env)?);
                }
                // LTspice reports such a key as an error and runs without it
                other => {
                    let key = other.map_or_else(|| t.to_lowercase(), |o| o.0);
                    return Err(decline(
                        format!("line:param:{key}"),
                        format!("{name}: `{t}` is not supported on this line"),
                    ));
                }
            }
        }
        let Some(len) = len else {
            return Err(err(
                "line:length",
                format!("{name}: no length= on the card or its model"),
            ));
        };
        let terms: Vec<u32> = toks[1..=nodes].iter().map(|t| self.term(env, t)).collect();
        let mut i = self.inst(name.to_string(), kind, terms, loc);
        i.model = Some(model);
        i.params.push(num_param("l", len));
        if let Some(f) = fmax {
            i.params.push(num_param("fmax", f));
        }
        self.push(i)?;
        Ok(())
    }

    /// The parameters of a `.model ... W` card: each matrix is a list of blank-separated numbers
    /// (`Lo= 1u 0.2u 1u`), added to or replacing those of an AKO base in `params`. `CPL` is the
    /// same with other names, `length` and the upper triangles; `LTRA` has numbers and flags.
    pub(super) fn line_model(
        &mut self,
        kind: &str,
        name: &str,
        toks: &[String],
        env: usize,
        params: &mut Vec<Param>,
    ) -> Result<(), LErr> {
        let mut lists: Vec<(String, Vec<f64>)> = Vec::new();
        for t in toks {
            let (key, v) = match kv(t) {
                Some((k, v)) => (Some(k.to_ascii_lowercase()), v),
                None => (None, t.as_str()),
            };
            // the names of the W model; those of LTspice's own two models are one letter
            let key = match (kind, key.as_deref()) {
                ("w", _) | (_, None) => key,
                (_, Some(k @ ("r" | "l" | "g" | "c"))) => Some(format!("{k}o")),
                ("cpl", Some("length")) | ("ltra", Some("len")) => Some("len".into()),
                ("ltra", Some(k)) if LTRA_CONTROL.contains(&k) => continue,
                (_, Some(k)) => {
                    return Err(decline(
                        format!("line:model:{k}"),
                        format!("model {name}: {k}= is not supported on this line model"),
                    ));
                }
            };
            if kind == "ltra" && key.is_none() {
                if LTRA_CONTROL.contains(&v.to_ascii_lowercase().as_str()) {
                    continue;
                }
                return Err(decline(
                    format!("line:model:{}", v.to_ascii_lowercase()),
                    format!("model {name}: `{v}` is not supported on this line model"),
                ));
            }
            match key.as_deref() {
                Some("modeltype") => {
                    if !v.trim().eq_ignore_ascii_case("rlgc") {
                        return Err(decline(
                            "line:model:modeltype",
                            format!("model {name}: MODELTYPE={v} is not supported (only RLGC)"),
                        ));
                    }
                    continue;
                }
                Some("n" | "lo" | "co" | "ro" | "go" | "rs" | "gd") => {}
                Some("len") if kind != "w" => {}
                Some(k) => {
                    return Err(decline(
                        format!("line:model:{k}"),
                        format!("model {name}: {k}= is not supported on a line model"),
                    ));
                }
                None => {}
            }
            let x = self.eval_num(v, env)?;
            match (key, lists.last_mut()) {
                (Some(k), _) => {
                    lists.retain(|(o, _)| *o != k);
                    lists.push((k, vec![x]));
                }
                (None, Some((k, l))) if k != "n" && k != "len" => l.push(x),
                _ => {
                    return Err(err(
                        "line:model",
                        format!("model {name}: the number `{t}` belongs to no matrix"),
                    ));
                }
            }
        }
        if kind == "ltra" {
            lists.push(("n".into(), vec![1.0]));
        }
        if kind == "cpl" {
            // N from the number of entries, then the lower triangle row by row
            let n = |v: &[f64]| (1..=MAX_N).find(|n| n * (n + 1) / 2 == v.len());
            let mut size = None;
            for (k, v) in lists.iter_mut().filter(|(k, _)| k != "len") {
                let Some(n) = n(v) else {
                    return Err(err(
                        "line:entries",
                        format!(
                            "model {name}: {k} has {} values, no triangle of a matrix",
                            v.len()
                        ),
                    ));
                };
                size = size.max(Some(n));
                let at = |i: usize, j: usize| i * n - i * (i + 1) / 2 + j;
                let lower = (0..n).flat_map(|i| (0..=i).map(move |j| (j, i)));
                *v = lower.map(|(i, j)| v[at(i, j)]).collect();
            }
            if let Some(n) = size {
                lists.push(("n".into(), vec![n as f64]));
            }
        }
        for (k, l) in lists {
            params.retain(|p| p.key != k);
            params.push(if k == "n" || k == "len" {
                num_param(&k, l[0])
            } else {
                list_param(&k, &l)
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "# rlgc 1\nconductors 2\nunit f Hz  R ohm/m  L H/m  G S/m  C F/m\n";

    #[test]
    fn reads_a_table() {
        let t = format!(
            "{HEAD}# f ...\r\n0 1 2 3 4 5 6 7 8 9 10 11 12\n1e6 1 2 3 4 5 6 7 8 9 10 11 -12 # x\n"
        );
        let (n, [f, r, l, g, c]) = parse_rlgc(&t).unwrap();
        assert_eq!((n, f), (2, vec![0.0, 1e6]));
        assert_eq!(r, [1.0, 2.0, 3.0, 1.0, 2.0, 3.0]);
        assert_eq!((l[2], g[0]), (6.0, 7.0));
        assert_eq!(c[5], -12.0);
    }

    #[test]
    fn says_what_is_wrong_with_a_table() {
        let e = |t: &str| parse_rlgc(t).unwrap_err();
        assert!(e("conductors 1").contains("# rlgc 1"));
        assert!(e("# rlgc 1\nconductors 0").contains("conductors"));
        let u = e("# rlgc 1\nconductors 1\nunit f GHz R ohm/m L nH/m G S/m C pF/m\n");
        assert!(u.contains("units are fixed"), "{u}");
        assert!(e(&format!("{HEAD}0 1 2\n")).contains("line 4: 3 numbers"));
        assert!(e(&format!("{HEAD}0 1 2 3 4 5 6 7 8 9 10 11 12p\n")).contains("`12p`"));
        assert!(e(&format!("{HEAD}0 1 2 3 4 5 6 7 8 9 10 11 nan\n")).contains("`nan`"));
    }

    #[test]
    fn table_names_of_cards() {
        let f = |c: &str| table_name(c);
        assert_eq!(
            f("W1 a 0 b 0 N=1 FILE=\"My Pair.rlgc\" L=1"),
            Some("My Pair.rlgc".into())
        );
        assert_eq!(
            f("w1 a 0 b 0 n = 1 file = x.rlgc l=1"),
            Some("x.rlgc".into())
        );
        // the switch never names a file; other elements neither
        assert_eq!(f("W1 a b V1 sw"), None);
        assert_eq!(f("V1 a 0 PWL FILE=x N=1"), None);
    }
}
