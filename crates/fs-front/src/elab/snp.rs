//! S-parameter files as circuit elements:
//!
//! ```text
//! .snp NAME FILE [dc=open|short|thru|(S values)] [active=0|1] [maxerr=0.01..0.1]
//!      [ports=FILE]
//! X1 p1 .. pN NAME [M=n]           every port against ground; n equal blocks in parallel
//! X1 p1 .. pN ref NAME             one common reference node
//! X1 p1+ p1- .. pN+ pN- NAME       a reference node per port
//! X1 NAME PORT=n PORT=(p,n) ..     ports by name or number (`snpports.rs`)
//! X1 .. "FILE.s2p" [dc=..] ..      card and part in one line, in each of these forms ([`on_line`])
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

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, UNIX_EPOCH};

use fs_ir::fx::FxHashMap as HashMap;
use fs_ir::{InstKind, Param, SnpBlock, SnpCheck, SnpData, SnpDc, SnpNoise, SrcLoc, Value};
use fs_sparam::NoisePoint;
use fs_sparam::block::{class, quality};
use fs_sparam::model::hz;
use fs_sparam::stored;
use fs_sparam::touchstone::{ReadOptions, ports_from_name, read_with};
use fs_spec::sha256::Sha256;

use super::snpports::{self, Names, Pairs};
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
    /// Port names in the comments of the file.
    pub own: Pairs,
    /// Those of `ports=`, or what is wrong with that file.
    pub list: Option<Result<Pairs, String>>,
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
            own: Pairs::new(),
            list: None,
        }
    }

    /// Takes `key=` from the card.
    pub fn arg(&mut self, key: &str) -> Option<String> {
        let i = self.args.iter().position(|(k, _)| k == key)?;
        Some(plain(&self.args.remove(i).1).to_string())
    }

    /// The names of the `n` ports. A `ports=` file that is wrong is an error for every use.
    fn names(&self, n: usize) -> Result<Names, String> {
        let own = snpports::own(&self.own, n);
        match &self.list {
            None => Ok(own),
            Some(list) => {
                let v = list.as_ref().map_err(String::clone)?;
                let v = snpports::given(v, &own, n).map_err(|e| format!("ports= file: {e}"))?;
                Ok(Ok(v))
            }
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
            ".snp needs a name and a file: .snp NAME FILE [dc=..] [active=0|1] [maxerr=..] [ports=FILE]"
                .into(),
        ),
    }
}

/// An `X` line with a file in place of the name: `X1 a b "part.s2p" dc=open M=2`. Its card, the line without
/// the words of the card, and where the file stands. The name of the card is the file, a tab, these words and
/// the deck file that has the line: the same name can be another file there.
pub fn on_line(toks: &[String], loc: SrcLoc) -> Option<(SnpCard, Vec<String>, usize)> {
    let tail = |t: &String| kv(t).is_some() || snpports::is_named(t);
    let i = (1..toks.len()).find(|&i| toks.get(i + 1).is_none_or(tail))?;
    let file = plain(&toks[i]);
    if ports_from_name(file).is_none() && !file.to_ascii_lowercase().ends_with(".fsmodel") {
        return None;
    }
    let of_card = |t: &String| {
        let keys = ["dc", "active", "maxerr", "fmax", "ports"];
        kv(t).is_some_and(|(k, _)| keys.iter().any(|c| k.eq_ignore_ascii_case(c)))
    };
    let (card, part): (Vec<_>, Vec<_>) = toks[i + 1..].iter().cloned().partition(of_card);
    let mut c = SnpCard::new("", file, args(&card).ok()?, loc);
    c.name = format!("{file}\t{} {}", card.join(" "), loc.file);
    Some((c, [&toks[..=i], &part].concat(), i))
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

/// Number of ports from the name, and the digest of the content: all that [`read`] depends on.
type FileKey = (Option<usize>, [u8; 32]);
type FileSlot = Arc<OnceLock<Result<Arc<SnpData>, String>>>;

/// Files of the last decks of this process, with their sizes; the oldest leaves first.
static FILES: Mutex<Vec<(FileKey, usize, FileSlot)>> = Mutex::new(Vec::new());
/// Most bytes of all these files: a thousand parts and a board. What is kept of a file takes about as much.
const MOST_BYTES: usize = 128 << 20;

/// Path, device, inode, size and times of a file: the same stamp is the same content.
type Stamp = (PathBuf, [i64; 7]);

/// The stamp of a file, to be taken before it is read. `None`: changed less than `age` seconds ago (the
/// next change could get the same times), or a system that does not tell the time of every change.
pub fn stamp(path: &Path, age: u64) -> Option<Stamp> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(path).ok()?;
        let changed = UNIX_EPOCH + Duration::from_secs(u64::try_from(m.ctime()).ok()?);
        let [dev, ino, size] = [m.dev(), m.ino(), m.size()].map(|v| v as i64);
        let (at, all) = ([m.mtime(), m.mtime_nsec()], [m.ctime(), m.ctime_nsec()]);
        let s = [dev, ino, size, at[0], at[1], all[0], all[1]];
        (changed.elapsed().ok()?.as_secs() >= age).then(|| (path.into(), s))
    }
    #[cfg(not(unix))]
    None
}

/// Digests of the last files: that of a board of 100 MB takes 0.3 s, and every deck of a list names it.
static DIGESTS: Mutex<Vec<(Stamp, [u8; 32])>> = Mutex::new(Vec::new());

fn digest(stamp: Option<Stamp>, bytes: &[u8]) -> [u8; 32] {
    let all = || DIGESTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(d) = all().iter().find(|d| Some(&d.0) == stamp.as_ref()) {
        return d.1;
    }
    let mut h = Sha256::default();
    h.update(bytes);
    let d = h.finish();
    if let Some(s) = stamp {
        let mut all = all();
        if all.len() >= 2000 {
            all.remove(0);
        }
        all.push((s, d));
    }
    d
}

/// [`read`] for processes that load many decks: the same content is read and prepared once. Models for
/// `.tran` stay with their deck ([`fs_ir::SnpFits::prepared`]).
pub fn read_shared(name: &str, bytes: &[u8], stamp: Option<Stamp>) -> Result<Arc<SnpData>, String> {
    if bytes.len() > MOST_BYTES {
        return read(name, bytes);
    }
    let key = (ports_from_name(name), digest(stamp, bytes));
    let slot = {
        let mut all = FILES.lock().unwrap_or_else(|e| e.into_inner());
        match all.iter().find(|x| x.0 == key) {
            Some(x) => Arc::clone(&x.2),
            None => {
                let mut sum = bytes.len() + all.iter().map(|x| x.1).sum::<usize>();
                while sum > MOST_BYTES {
                    sum -= all.remove(0).1;
                }
                all.push((key, bytes.len(), FileSlot::default()));
                Arc::clone(&all[all.len() - 1].2)
            }
        }
    };
    let d = slot.get_or_init(|| read(name, bytes)).as_ref();
    let d = d.map_err(String::clone)?;
    Ok(Arc::new(SnpData {
        fits: d.fits.prepared(),
        ..(**d).clone()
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

/// Parts with the same file whose wiring the log lists.
const WIRINGS: usize = 3;

/// The blocks of this circuit.
#[derive(Default)]
pub(super) struct SnpState {
    pub blocks: Vec<SnpBlock>,
    /// By card and the scope instance it was evaluated in.
    known: HashMap<(usize, usize), usize>,
    /// Parts per file whose wiring is a matter of the log, with the number of ports.
    wired: Vec<(String, usize, usize)>,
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
                    m = Some(self.snp_m(&name, v, env)?);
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
        let names =
            (card.names(n)).map_err(|e| err("snp:ports", format!("{name}: {}: {e}", card.file)))?;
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
        self.snp_wiring(&name, card, &names, &terms, &[], loc);
        self.snp_push(name, terms, m, loc, data, (at, id))
    }

    /// The wiring of a part as a line of the `.log`, if its file names the ports or some are open.
    fn snp_wiring(
        &mut self,
        name: &str,
        card: &SnpCard,
        names: &Names,
        terms: &[u32],
        open: &[usize],
        loc: SrcLoc,
    ) {
        if names.is_err() && open.is_empty() {
            return;
        }
        let n = terms.len() / 2;
        let wired = &mut self.snp.wired;
        let i = (wired.iter().position(|w| w.0 == card.file)).unwrap_or_else(|| {
            wired.push((card.file.clone(), n, 0));
            wired.len() - 1
        });
        wired[i].2 += 1;
        if wired[i].2 > WIRINGS {
            return;
        }
        let node = |t: u32| self.nodes[t as usize].0.clone();
        let nodes: Vec<_> = terms
            .chunks_exact(2)
            .map(|t| (node(t[0]), node(t[1])))
            .collect();
        let text = snpports::wiring(names, &nodes, open);
        let text = format!("{name} ({}): {text}", card.file);
        // the log has 10 lines per key: hundreds of capacitors do not hide a board
        let key = format!("snp:ports:{n}");
        self.diags.push(crate::Severity::Note, key, Some(loc), text);
    }

    /// After the last element.
    pub(super) fn snp_wiring_end(&mut self) {
        for (file, n, parts) in std::mem::take(&mut self.snp.wired) {
            if parts > WIRINGS {
                let text = format!(
                    "{file}: and {} more part(s) with this file",
                    parts - WIRINGS
                );
                let key = format!("snp:ports:{n}");
                self.diags.push(crate::Severity::Note, key, None, text);
            }
        }
    }

    /// `toks` = name, block name, then a word per port ([`snpports::wires`]).
    pub(super) fn elem_snp_named(
        &mut self,
        toks: &[String],
        env: usize,
        loc: SrcLoc,
        (at, id): (usize, usize),
    ) -> Result<(), LErr> {
        let lib = self.lib;
        let card = &lib.snps[id];
        let name = cat(&self.envs[env].prefix, &toks[0].to_lowercase());
        self.diags.feature("fs:elem:snp");
        self.diags.feature("fs:elem:snp:named");
        let bad = |key: &str, e: String| err(key, format!("{name}: {}: {e}", card.file));
        let data = (card.data.as_ref()).map_err(|e| bad("snp:file", e.clone()))?;
        let n = data.z0.len();
        let names = card.names(n).map_err(|e| bad("snp:ports", e))?;
        let w = snpports::wires(&names, n, &toks[2..]).map_err(|e| bad("snp:ports", e))?;
        let m = match &w.m {
            Some(v) => Some(self.snp_m(&name, v, env)?),
            None => None,
        };
        // port by port, as for nodes by position: the same circuit has the same bits
        let mut terms = Vec::with_capacity(2 * n);
        for (k, two) in w.nodes.iter().enumerate() {
            terms.push(match two {
                Some((p, _)) => self.term(env, p),
                None => self.internal(&format!("{name}#p{}", k + 1)),
            });
            let minus = two.as_ref().and_then(|(_, q)| q.as_ref());
            terms.push(match minus.or(w.reference.as_ref()) {
                Some(q) => self.term(env, q),
                None => 0,
            });
        }
        self.snp_wiring(&name, card, &names, &terms, &w.open, loc);
        self.snp_push(name, terms, m, loc, data, (at, id))
    }

    fn snp_m(&mut self, name: &str, v: &str, env: usize) -> Result<f64, LErr> {
        let v = self.eval_num(v, env)?;
        if !(v.is_finite() && v > 0.0) {
            return Err(err("snp:m", format!("{name}: M={v}: need a number > 0")));
        }
        Ok(v)
    }

    fn snp_push(
        &mut self,
        name: String,
        terms: Vec<u32>,
        m: Option<f64>,
        loc: SrcLoc,
        data: &Arc<SnpData>,
        (at, id): (usize, usize),
    ) -> Result<(), LErr> {
        let card = &self.lib.snps[id];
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
        // of a file on the X line without its words
        let what = card.name.split('\t').next().unwrap_or("");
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
            name: what.to_string(),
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

    /// Two decks with the same content share what is prepared from it, and no model for `.tran`.
    #[test]
    fn a_file_is_read_once_per_process() {
        let text = |r: f64| {
            let row = |k: i32| format!("{k} {r} 0 0.5 0 0.5 0 {r} 0\n");
            let rows: String = (1..=20).map(row).collect();
            format!("# MHz S RI R 50\n{rows}")
        };
        let (a, b) = (text(0.25), text(0.26));
        let get = |name: &str, t: &str| read_shared(name, t.as_bytes(), None).unwrap();
        let (x, y, z) = (get("a.s2p", &a), get("b.s2p", &a), get("a.s2p", &b));
        assert!(x == y && x != z && !Arc::ptr_eq(&x, &y));
        assert_eq!(*x, *read("a.s2p", a.as_bytes()).unwrap());
        let key = || fs_ir::SnpFits::PREPARED.to_vec();
        assert_eq!(*x.fits.get(key(), || 1), 1);
        assert_eq!((*y.fits.get(key(), || 2), *z.fits.get(key(), || 3)), (1, 3));
        assert_eq!(*x.fits.get(vec![7, 7], || 1), 1);
        assert_eq!(*y.fits.get(vec![7, 7], || 2), 2);
        // the number of ports in the name counts: this is no file of four ports
        let as4 = |f: fn(&str, &[u8]) -> Result<Arc<SnpData>, String>| f("a.s4p", a.as_bytes());
        assert_eq!(
            as4(|n, b| read_shared(n, b, None)).unwrap_err(),
            as4(read).unwrap_err()
        );
    }

    /// A file rewritten between two decks is read again, also with the same size and an old time.
    #[cfg(unix)]
    #[test]
    fn a_rewritten_file_is_read_again() {
        let dir = std::env::temp_dir().join(format!("fs-front-stamp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (snp, net) = (dir.join("a.s1p"), dir.join("a.net"));
        std::fs::write(
            &net,
            "* a\n.snp A \"a.s1p\"\nX1 a 0 A\nV1 a 0 1\n.op\n.end\n",
        )
        .unwrap();
        let old = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        let put = |r: f64| {
            let rows: String = (0..20).map(|k| format!("{k} {r} 0\n")).collect();
            std::fs::write(&snp, format!("# MHz S RI R 50\n{rows}")).unwrap();
            let f = std::fs::File::options().write(true).open(&snp).unwrap();
            f.set_modified(old).unwrap();
            (stamp(&snp, 0).unwrap(), std::fs::read(&snp).unwrap())
        };
        let value = || {
            let d = crate::load(&net, &crate::FrontOptions::default()).unwrap();
            assert!(!d.has_errors(), "{}", d.render_diagnostics());
            d.circuits[0].snps[0].data.s[0].0
        };
        let (s1, a) = put(0.25);
        // just written: nothing is remembered of it
        assert!(stamp(&snp, 3).is_none());
        assert_eq!(value(), 0.25);
        let da = digest(Some(s1.clone()), &a);
        let (s2, b) = put(0.26);
        assert!(a.len() == b.len() && a != b && s1.1[..5] == s2.1[..5] && s1 != s2);
        assert_eq!(value(), 0.26);
        assert_ne!(digest(Some(s2.clone()), &b), da);
        // known: the bytes are not looked at again
        assert!(digest(Some(s1), b"") == da && digest(Some(s2), b"") == digest(None, &b));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The file is the last word before `key=value`; the words of the card leave the line.
    #[test]
    fn files_on_the_line() {
        let of = |t: &str| on_line(&split_tokens(t), AT);
        let (c, line, i) = of("X1 a b \"my cap.S2P\" DC=open M=2 active=0").unwrap();
        assert_eq!((&c.file[..], c.args.len(), i), ("my cap.S2P", 2, 3));
        assert_eq!(line, ["X1", "a", "b", "\"my cap.S2P\"", "M=2"]);
        let (c, line, i) = of("X1 b.s50p VIN=(in,0) 7=c \"dc\"=d ports=n.txt").unwrap();
        assert_eq!((c.args.len(), line.len(), i), (1, 5, 1));
        assert!(of("X1 a c.fsmodel").is_some());
        for t in [
            "X1 a b.s2p SUB x=1",
            "X1 a b SUB",
            "X1 a b c.sp",
            "X1",
            "X1 M=1",
        ] {
            assert!(of(t).is_none(), "{t}");
        }
    }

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
