//! S-parameter files as circuit elements:
//!
//! ```text
//! .snp NAME FILE [dc=open|short|thru|(S values)] [active=0|1] [maxerr=0.01..0.1]
//! X1 p1 .. pN NAME [M=n]           every port against ground; n equal blocks in parallel
//! X1 p1 .. pN ref NAME             one common reference node
//! X1 p1+ p1- .. pN+ pN- NAME       a reference node per port
//! ```
//!
//! `.snp` is ours; the `X` line lets an ordinary schematic symbol stand for the network. Also read:
//! the form of Xyce (Reference Guide 7.8, section 2.3.24 "Linear device"), node pairs only:
//!
//! ```text
//! YLIN NAME p1+ p1- .. pN+ pN- MODEL
//! .model MODEL LIN TSTONEFILE=FILE [dc=..] [active=0|1] [maxerr=..]
//! ```
//!
//! FILE may also be a model file (`.fsmodel`, `fs_sparam::stored`).
//!
//! The file is read with the deck (`library.rs`); what its data mean is in `fs_sparam::block`.

use std::sync::Arc;

use fs_ir::fx::FxHashMap as HashMap;
use fs_ir::{InstKind, Param, SnpBlock, SnpCheck, SnpData, SnpDc, SnpNoise, SrcLoc, Value};
use fs_sparam::NoisePoint;
use fs_sparam::block::{class, quality};
use fs_sparam::model::hz;
use fs_sparam::stored;
use fs_sparam::touchstone::{ReadOptions, ports_from_name, read_with};

use super::{Elab, LErr, cat, decline, err};
use crate::lex::{kv, split_tokens, split_top};

/// One card that names a file.
#[derive(Clone, Debug)]
pub struct SnpCard {
    /// Lower case.
    pub name: String,
    /// As written.
    pub file: String,
    /// `key=value` of the card, keys in lower case.
    args: Vec<(String, String)>,
    pub loc: SrcLoc,
    /// Canonical path; empty when there is no file.
    pub path: String,
    /// The content, or why there is none (reported where the block is used).
    pub data: Result<Arc<SnpData>, String>,
}

impl SnpCard {
    fn new(name: &str, file: &str, args: Vec<(String, String)>, loc: SrcLoc) -> SnpCard {
        SnpCard {
            name: name.to_lowercase(),
            file: file.to_string(),
            args,
            loc,
            path: String::new(),
            data: Err("not read".into()),
        }
    }
}

fn plain(t: &str) -> &str {
    t.trim().trim_matches(['"', '\''])
}

fn args(toks: &[String]) -> Result<Vec<(String, String)>, String> {
    toks.iter()
        .map(|t| match kv(t) {
            Some((k, v)) => Ok((k.to_ascii_lowercase(), v.trim().to_string())),
            None => Err(format!("`{t}` is not key=value")),
        })
        .collect()
}

/// The rest of a `.snp` card.
pub fn card(rest: &str, loc: SrcLoc) -> Result<SnpCard, String> {
    let toks = split_tokens(rest);
    match &toks[..] {
        [name, file, more @ ..] if kv(name).is_none() && kv(file).is_none() => {
            let args = args(more).map_err(|e| format!(".snp {name}: {e}"))?;
            Ok(SnpCard::new(name, plain(file), args, loc))
        }
        _ => Err(
            ".snp needs a name and a file: .snp NAME FILE [dc=..] [active=0|1] [maxerr=..]".into(),
        ),
    }
}

/// The body of a `.model <name> LIN` card.
pub fn lin_model(name: &str, body: &str, loc: SrcLoc) -> Result<SnpCard, String> {
    let toks: Vec<String> = (split_top(body, ',').iter())
        .flat_map(|p| split_tokens(p))
        .collect();
    let mut args = args(&toks).map_err(|e| format!("model {name}: {e}"))?;
    let Some(i) = args.iter().position(|(k, _)| k == "tstonefile") else {
        return Err(format!("model {name}: LIN needs TSTONEFILE=<file>"));
    };
    let file = args.remove(i).1;
    Ok(SnpCard::new(name, plain(&file), args, loc))
}

/// The content of a Touchstone file, checked for the use as a block.
pub fn read(name: &str, bytes: &[u8]) -> Result<Arc<SnpData>, String> {
    if stored::is_model(bytes) {
        return read_model(bytes).map_err(|e| e.to_string());
    }
    let opt = ReadOptions {
        ports: ports_from_name(name),
        ..ReadOptions::default()
    };
    let t = read_with(bytes, &opt).map_err(|e| e.to_string())?;
    let q = quality(&t.net).map_err(|e| e.to_string())?;
    let class = class(&t.net, &q);
    let notice = |n: &fs_sparam::touchstone::Notice| match n.line {
        0 => n.msg.clone(),
        l => format!("line {l}: {}", n.msg),
    };
    let lines = |warning: bool| {
        let own = t.notices.iter().filter(|n| n.warning == warning);
        own.map(notice).collect()
    };
    Ok(Arc::new(SnpData {
        f: t.net.f().to_vec(),
        z0: t.net.z0().to_vec(),
        s: t.net.s().iter().map(|x| (x.re, x.im)).collect(),
        noise: t.net.noise().iter().map(noise_point).collect(),
        notices: lines(false),
        warnings: lines(true),
        check: SnpCheck {
            sigma: q.sigma,
            sigma_f: q.sigma_f,
            noise: q.noise,
            coarse: q.coarse,
            coarse_f: q.coarse_f,
            active: class.active,
        },
        gain: class.text,
        ..SnpData::default()
    }))
}

fn noise_point(p: &NoisePoint) -> SnpNoise {
    SnpNoise {
        f: p.f,
        nfmin_db: p.nfmin_db,
        gopt: (p.gopt.re, p.gopt.im),
        rn: p.rn,
    }
}

/// The content of a model file: samples of the model for everything that looks at data, and the
/// model itself for the analyses.
fn read_model(bytes: &[u8]) -> Result<Arc<SnpData>, fs_sparam::Error> {
    let m = stored::decode(bytes)?;
    let net = m.sample()?;
    let q = quality(&net)?;
    let digest: String = m.source[..8].iter().map(|b| format!("{b:02x}")).collect();
    let about = format!(
        "a fitted model, order {}, {}: error against its S-parameter data {:.1e} (max) from {} to {}; \
         every analysis uses the model; digest of the data {digest}",
        m.order(),
        m.options,
        m.error,
        hz(m.band.0),
        hz(m.band.1)
    );
    let mut notices = vec![about];
    if m.noise.is_none() {
        notices.push(
            "this model file is of a version up to 1.1.0 and does not say whether its S-parameter file had \
             noise data: .noise and the noise figure do without them. Make it again from that file"
                .into(),
        );
    }
    let noise = m.noise.iter().flatten();
    Ok(Arc::new(SnpData {
        f: net.f().to_vec(),
        z0: net.z0().to_vec(),
        s: net.s().iter().map(|x| (x.re, x.im)).collect(),
        noise: noise.map(noise_point).collect(),
        notices,
        check: SnpCheck {
            sigma: q.sigma,
            sigma_f: q.sigma_f,
            // a model without gain stays below 1 everywhere; one that was made with active=1 stays active
            // also where its gain is small
            active: !m.passive || q.sigma > q.gain_limit(net.n()),
            ..SnpCheck::default()
        },
        model: bytes.to_vec(),
        ..SnpData::default()
    }))
}

/// The blocks of this circuit.
#[derive(Default)]
pub(super) struct SnpState {
    pub blocks: Vec<SnpBlock>,
    /// By card and the scope instance it was evaluated in.
    known: HashMap<(usize, usize), usize>,
}

/// How the nodes of an element may be written.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Form {
    X,
    /// Xyce: pairs only.
    Pairs,
}

impl Elab<'_> {
    /// The S-parameter block `name` (lower case) seen from `env`: the scope instance that has the
    /// card, and the card.
    pub(super) fn find_snp(&self, env: usize, name: &str) -> Option<(usize, usize)> {
        if self.lib.snps.is_empty() {
            return None;
        }
        let mut cur = Some(env);
        while let Some(e) = cur {
            if let Some(&id) = self.lib.scopes[self.envs[e].scope].snps.get(name) {
                return Some((e, id));
            }
            cur = self.envs[e].parent;
        }
        None
    }

    /// `YLIN <name> <nodes> <model>`.
    pub(super) fn elem_ylin(
        &mut self,
        toks: &[String],
        env: usize,
        loc: SrcLoc,
    ) -> Result<(), LErr> {
        if toks.len() < 5 {
            return Err(err(
                "snp:syntax",
                "YLIN needs a name, a node pair per port and a model",
            ));
        }
        let model = toks[toks.len() - 1].to_lowercase();
        let Some(found) = self.find_snp(env, &model) else {
            return Err(self.unresolved(
                "snp:model",
                format!("{}: no `.model {model} LIN TSTONEFILE=..`", toks[1]),
            ));
        };
        self.elem_snp(&toks[1..], toks.len() - 1, env, loc, found, Form::Pairs)
    }

    /// `toks` = name, nodes, block name (at `end - 1`), for the X form then `M=`.
    pub(super) fn elem_snp(
        &mut self,
        toks: &[String],
        end: usize,
        env: usize,
        loc: SrcLoc,
        (at, id): (usize, usize),
        form: Form,
    ) -> Result<(), LErr> {
        let lib = self.lib;
        let card = &lib.snps[id];
        let name = cat(&self.envs[env].prefix, &toks[0].to_lowercase());
        self.diags.feature("fs:elem:snp");
        let mut m = None;
        for t in &toks[end.min(toks.len())..] {
            match kv(t) {
                Some((k, v)) if form == Form::X && k.eq_ignore_ascii_case("m") && m.is_none() => {
                    let v = self.eval_num(v, env)?;
                    if !(v.is_finite() && v > 0.0) {
                        return Err(err("snp:m", format!("{name}: M={v}: need a number > 0")));
                    }
                    m = Some(v);
                }
                _ => {
                    return Err(err(
                        "snp:syntax",
                        format!(
                            "{name}: `{t}` after the block name (only M= may stand there; dc=, \
                             active= and maxerr= belong on .snp)"
                        ),
                    ));
                }
            }
        }
        let data = (card.data.as_ref())
            .map_err(|e| err("snp:file", format!("{name}: {}: {e}", card.file)))?;
        let n = data.z0.len();
        let nodes = &toks[1..end - 1];
        let pairs = nodes.len() == 2 * n;
        let common = nodes.len() == n + 1;
        if !pairs && (form == Form::Pairs || !(common || nodes.len() == n)) {
            let want = match form {
                Form::Pairs => format!("{} (a pair per port)", 2 * n),
                Form::X => format!(
                    "{n} (reference = ground), {} (common reference last) or {} (a pair per port)",
                    n + 1,
                    2 * n
                ),
            };
            return Err(err(
                "snp:nodes",
                format!(
                    "{name}: {} has {n} port(s): {want} nodes, the card has {}",
                    card.file,
                    nodes.len()
                ),
            ));
        }
        let mut terms = Vec::with_capacity(2 * n);
        for k in 0..n {
            if pairs {
                terms.push(self.term(env, &nodes[2 * k]));
                terms.push(self.term(env, &nodes[2 * k + 1]));
            } else {
                terms.push(self.term(env, &nodes[k]));
                // read once per port: each is a terminal with its own current
                terms.push(if common { self.term(env, &nodes[n]) } else { 0 });
            }
        }
        let block = match self.snp.known.get(&(id, at)) {
            Some(&b) => b,
            None => {
                let b = self.snp_block(card, data, at)?;
                self.snp.blocks.push(b);
                self.snp.known.insert((id, at), self.snp.blocks.len() - 1);
                self.snp.blocks.len() - 1
            }
        };
        let mut i = self.inst(name, InstKind::SParam, terms, loc);
        i.m = m.unwrap_or(1.0);
        i.params.push(Param {
            key: "snp".into(),
            value: Value::Num(block as f64),
        });
        self.push(i)?;
        Ok(())
    }

    fn snp_block(
        &mut self,
        card: &SnpCard,
        data: &Arc<SnpData>,
        env: usize,
    ) -> Result<SnpBlock, LErr> {
        let what = &card.name;
        let (mut dc, mut active, mut max_error) = (SnpDc::Data, None, None);
        for (k, v) in &card.args {
            match k.as_str() {
                "dc" => {
                    dc = match plain(v).to_ascii_lowercase().as_str() {
                        "open" => SnpDc::Open,
                        "short" => SnpDc::Short,
                        "thru" => SnpDc::Thru,
                        _ => SnpDc::Values(self.snp_values(v, env)?),
                    };
                    let want = data.z0.len() * data.z0.len();
                    if let SnpDc::Values(v) = &dc
                        && v.len() != want
                    {
                        return Err(err(
                            "snp:dc",
                            format!(
                                "{what}: dc= is open, short, thru or {want} S value(s) row by row, \
                                 not {} value(s)",
                                v.len()
                            ),
                        ));
                    }
                }
                "active" => match self.eval_num(v, env)? {
                    0.0 => active = Some(false),
                    1.0 => active = Some(true),
                    x => {
                        return Err(err("snp:active", format!("{what}: active={x}: 0 or 1")));
                    }
                },
                "maxerr" => {
                    let x = self.eval_num(v, env)?;
                    if !(0.01..=0.1).contains(&x) {
                        return Err(err(
                            "snp:maxerr",
                            format!(
                                "{what}: maxerr={x}: 0.01 to 0.1 (the .tran model may miss the file by \
                                 this much; 0.03 is the rule without it)"
                            ),
                        ));
                    }
                    max_error = Some(x);
                }
                // Xyce's choice between two rules; ours is a third
                "interpolation" => self.diags.push(
                    crate::Severity::Notice,
                    "snp:interpolation",
                    Some(card.loc),
                    format!("{what}: INTERPOLATION={v} ignored: a cubic through 4 points is used"),
                ),
                "isc_fd" if matches!(plain(v).to_ascii_lowercase().as_str(), "false" | "0") => {}
                k => {
                    return Err(decline(
                        format!("snp:param:{k}"),
                        format!("{what}: {k}= is not supported on an S-parameter block"),
                    ));
                }
            }
        }
        Ok(SnpBlock {
            name: card.name.clone(),
            file: card.file.clone(),
            data: data.clone(),
            dc,
            active: active.unwrap_or(data.check.active),
            active_given: active.is_some(),
            max_error,
        })
    }

    /// `(1, 0, {x}, 0)`, also with blanks and in quotes.
    fn snp_values(&mut self, v: &str, env: usize) -> Result<Vec<f64>, LErr> {
        let v = plain(v);
        let v = v
            .strip_prefix('(')
            .and_then(|v| v.strip_suffix(')'))
            .unwrap_or(v);
        let mut out = Vec::new();
        for part in split_top(v, ',') {
            for t in split_tokens(&part) {
                out.push(self.eval_num(&t, env)?);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: SrcLoc = SrcLoc { file: 0, line: 1 };

    #[test]
    fn cards() {
        let c = card("Filt \"my file.s2p\" dc=(1, 0, 0, 1) active = 1", AT).unwrap();
        assert_eq!((&c.name[..], &c.file[..]), ("filt", "my file.s2p"));
        assert_eq!(c.args[0], ("dc".into(), "(1, 0, 0, 1)".into()));
        assert_eq!(c.args[1], ("active".into(), "1".into()));
        assert!(card("filt", AT).is_err());
        assert!(card("filt dc=open", AT).is_err());
        assert!(card("filt a.s2p open", AT).unwrap_err().contains("`open`"));
        let c = lin_model("m", "TSTONEFILE=Y.y2p INTERPOLATION=2", AT).unwrap();
        assert_eq!((&c.file[..], c.args.len()), ("Y.y2p", 1));
        assert!(lin_model("m", "ISC_FD=true", AT).is_err());
    }
}
