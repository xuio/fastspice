//! IBIS parts (our own syntax, LTspice has none):
//!
//! ```text
//! .ibis <name> file="<file>.ibs" [component="<component>"] [corner=typ|min|max]
//! X<part> <pad> <in> <en> <rx> <supply> <ground> <name> pin=<pin> [select=<model>] [...]
//! X<part> <pad> <in> <en> <rx> <supply> <ground> <name> model=<model> [...]
//! ```
//!
//! The six pins are always written; an unused one is `NC` (or `NC_<...>`, as LTspice names open
//! pins). Parameters of the part: docs/USER-GUIDE.md section 5.9. The file is read with the deck
//! (`library.rs`); a model is prepared once per corner and shared by all `.step` points. Pins that
//! a package model couples get their R, L, C after the last card ([`Elab::ibis_packages`]).

use std::sync::Arc;

use fs_ibis::check::{CheckOptions, check};
use fs_ibis::element::{Element, Receiver};
use fs_ibis::package::Network;
use fs_ibis::select::{Chosen, Coupled, Package, PackageFrom, Request};
use fs_ibis::{Corner, Ibis, Level, PackageModel, PartOptions};
use fs_ir::fx::FxHashMap as HashMap;
use fs_ir::{InstKind, Model, Param, Source, SrcLoc, Table, Value};

use super::{Elab, LErr, cat, err};
use crate::Severity;
use crate::lex::{kv, split_tokens};

/// An `.ibis` card.
#[derive(Clone, Debug)]
pub struct IbisCard {
    /// Lower case.
    pub name: String,
    pub file: String,
    /// The file as found (canonical).
    pub path: String,
    pub component: Option<String>,
    /// Expression or name.
    pub corner: Option<String>,
    pub loc: SrcLoc,
    /// The file, or why there is none.
    pub data: Result<Arc<Ibis>, String>,
    /// The `.pkg` files next to it (name, content) when it names a package model that it does not
    /// define.
    pub pkg: Vec<(String, Arc<Ibis>)>,
}

/// The words of a card before its file is read.
pub fn parse_card(rest: &str, loc: SrcLoc) -> Result<IbisCard, String> {
    let toks = split_tokens(rest);
    let name = match toks.first() {
        Some(t) if kv(t).is_none() => t.to_lowercase(),
        _ => return Err("the name is missing: .ibis <name> file=\"<file>.ibs\"".into()),
    };
    let mut c = IbisCard {
        name,
        file: String::new(),
        path: String::new(),
        component: None,
        corner: None,
        loc,
        data: Err("not read".into()),
        pkg: vec![],
    };
    for t in &toks[1..] {
        let Some((k, v)) = kv(t) else {
            return Err(format!("`{t}` is no key=value"));
        };
        match k.to_ascii_lowercase().as_str() {
            "file" => c.file = plain(v),
            "component" => c.component = Some(plain(v)),
            "corner" => c.corner = Some(plain(v)),
            _ => return Err(format!("unknown parameter {k}=")),
        }
    }
    if c.file.is_empty() {
        return Err("file= is missing".into());
    }
    Ok(c)
}

fn plain(v: &str) -> String {
    v.trim().trim_matches(['"', '\'']).to_string()
}

/// One model in one corner with the options of the part, ready for the circuit.
struct Ready {
    name: String,
    e: Element,
    data: Table,
    /// `[Rac]`, `[Cac]` in series.
    rac_cac: Option<(f64, f64)>,
    /// Messages: severity, key, text.
    notes: Vec<(Severity, String, String)>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    file: String,
    model: String,
    odt: Option<String>,
    corner: usize,
    c_comp: Option<u64>,
    vref: Option<u64>,
}

/// Prepared models and what the pins need, for the whole run.
#[derive(Default)]
pub struct IbisCache {
    parts: HashMap<Key, Arc<Ready>>,
    /// By file, request and corner of the package.
    pins: HashMap<String, Arc<Chosen>>,
    /// By file and name.
    packages: HashMap<(String, Coupled), Arc<PackageModel>>,
}

/// A pin of a package that couples it to others: its elements are made when all are known.
pub(super) struct PackagePin {
    card: usize,
    /// Name prefix of the (sub)circuit instance the part stands in.
    circuit: String,
    name: String,
    /// The component of the pin: another one is another chip.
    component: Option<String>,
    /// The pin's name in the file.
    label: String,
    at: Coupled,
    pin: u32,
    die: u32,
    ground: u32,
    /// The ports and pins whose current passes through `pin` and `ground`.
    tags: [Vec<u32>; 2],
    loc: SrcLoc,
}

/// Terminals 0 and 1 of the elements of a package: nodes with the ports and pins behind them, in the
/// form of `term_pending`.
fn at_pins(a: (u32, &[u32]), b: (u32, &[u32])) -> Vec<(u32, u32, Vec<u32>)> {
    vec![(0, a.0, a.1.to_vec()), (1, b.0, b.1.to_vec())]
}

/// The parameters of an X line.
struct Args {
    q: Request,
    odt: Option<String>,
    corner: Corner,
    pkg_corner: Corner,
    c_comp: Option<f64>,
    vlogic: f64,
    vref: Option<f64>,
    own_supply: bool,
}

fn not_connected(t: &str) -> bool {
    let t = t.to_ascii_lowercase();
    t == "nc" || t.starts_with("nc_")
}

impl Elab<'_> {
    /// The `.ibis` card called `name` (lower case).
    pub(super) fn ibis_card(&self, name: &str) -> Option<usize> {
        self.lib.ibis.iter().position(|c| c.name == name)
    }

    fn ibis_corner(&mut self, name: &str, v: &str, env: usize) -> Result<Corner, LErr> {
        if let Some(c) = (Corner::ALL.into_iter()).find(|c| c.name().eq_ignore_ascii_case(v)) {
            return Ok(c);
        }
        let x = self.eval_num(v, env)?;
        (Corner::ALL.into_iter())
            .find(|c| *c as usize as f64 == x)
            .ok_or_else(|| {
                let msg = format!("{name}: corner={v}: typ, min or max (or 0, 1, 2)");
                err("ibis:corner", msg)
            })
    }

    fn ibis_args(
        &mut self,
        name: &str,
        toks: &[String],
        card: usize,
        env: usize,
    ) -> Result<Args, LErr> {
        let lib = self.lib;
        let card = &lib.ibis[card];
        let mut corner = card.corner.clone();
        let mut pkg_corner = None;
        let mut a = Args {
            q: Request {
                component: card.component.clone(),
                ..Request::default()
            },
            odt: None,
            corner: Corner::Typ,
            pkg_corner: Corner::Typ,
            c_comp: None,
            vlogic: 1.0,
            vref: None,
            own_supply: false,
        };
        for t in toks {
            let Some((k, v)) = kv(t) else {
                if t.eq_ignore_ascii_case("params:") {
                    continue;
                }
                let msg = format!("{name}: `{t}` after the first key=value");
                return Err(err("ibis:syntax", msg));
            };
            let word = plain(v);
            let bad = |what: &str| {
                err(
                    format!("ibis:param:{what}"),
                    format!("{name}: {k}={word} is not possible"),
                )
            };
            match k.to_ascii_lowercase().as_str() {
                "pin" => a.q.pin = Some(word),
                "model" => a.q.model = Some(word),
                "component" => a.q.component = Some(word),
                "select" => a.q.select = Some(word),
                "odt" => a.odt = Some(word),
                "corner" => corner = Some(word),
                "pkg_corner" => pkg_corner = Some(word),
                "pkg" => {
                    a.q.package = match word.to_ascii_lowercase().as_str() {
                        "file" => PackageFrom::File,
                        "model" => PackageFrom::Model,
                        "pin" => PackageFrom::Pin,
                        "none" => PackageFrom::None,
                        _ => return Err(bad("pkg")),
                    }
                }
                "supply" if word.eq_ignore_ascii_case("file") => a.own_supply = true,
                "supply" => return Err(bad("supply")),
                "c_comp" => match self.eval_num(v, env)? {
                    c if c >= 0.0 && c.is_finite() => a.c_comp = Some(c),
                    _ => return Err(bad("c_comp")),
                },
                "vlogic" => match self.eval_num(v, env)? {
                    c if c > 0.0 && c.is_finite() => a.vlogic = c,
                    _ => return Err(bad("vlogic")),
                },
                "vref" => match self.eval_num(v, env)? {
                    c if c.is_finite() => a.vref = Some(c),
                    _ => return Err(bad("vref")),
                },
                key => {
                    let msg = format!("{name}: unknown parameter {k}= of an IBIS part");
                    return Err(err(format!("ibis:param:{key}"), msg));
                }
            }
        }
        if let Some(c) = corner {
            a.corner = self.ibis_corner(name, &c, env)?;
        }
        a.pkg_corner = match pkg_corner {
            Some(c) => self.ibis_corner(name, &c, env)?,
            None => a.corner,
        };
        Ok(a)
    }

    /// `X... <name of an .ibis card>`: `toks[1..end - 1]` are the nodes.
    pub(super) fn elem_ibis(
        &mut self,
        toks: &[String],
        end: usize,
        card: usize,
        env: usize,
        loc: SrcLoc,
    ) -> Result<(), LErr> {
        self.diags.feature("ibis:elem:X");
        self.term_pending.clear();
        self.term_seq = 0;
        let name = cat(&self.envs[env].prefix, &toks[0].to_lowercase());
        let nodes = &toks[1..end - 1];
        if nodes.len() != 6 {
            return Err(err(
                "ibis:nodes",
                format!(
                    "{name}: an IBIS part has six nodes: pad in en rx supply ground (NC = unused), \
                     the card has {}",
                    nodes.len()
                ),
            ));
        }
        let a = self.ibis_args(&name, &toks[end..], card, env)?;
        let lib = self.lib;
        let c = &lib.ibis[card];
        let f = match &c.data {
            Ok(f) => f.clone(),
            Err(e) => return Err(err("ibis:file", format!("{name}: {}: {e}", c.file))),
        };
        let fail = |e: fs_ibis::Error| err("ibis:model", format!("{name}: {}: {e}", c.file));
        let ask = format!("{}\n{:?}\n{:?}", c.path, a.q, a.pkg_corner);
        let chosen = match self.cache.ibis.pins.get(&ask) {
            Some(p) => p.clone(),
            None => {
                let pkg: Vec<&Ibis> = c.pkg.iter().map(|p| &*p.1).collect();
                let p = Arc::new(f.choose(&a.q, a.pkg_corner, &pkg).map_err(fail)?);
                self.cache.ibis.pins.insert(ask, p.clone());
                p
            }
        };
        let key = Key {
            file: c.path.clone(),
            model: chosen.model.clone(),
            odt: a.odt.clone(),
            corner: a.corner as usize,
            c_comp: a.c_comp.map(f64::to_bits),
            vref: a.vref.map(f64::to_bits),
        };
        let ready = match self.cache.ibis.parts.get(&key) {
            Some(r) => r.clone(),
            None => {
                let r = Arc::new(prepare(&f, &chosen.model, &a).map_err(fail)?);
                self.cache.ibis.parts.insert(key, r.clone());
                r
            }
        };
        let e = &ready.e;

        // the pins that the model needs, and those it does not know
        let open: Vec<bool> = nodes.iter().map(|n| not_connected(n)).collect();
        let need = |k: usize, pin: &str, why: &str| {
            if open[k] {
                let msg = format!("{name}: {pin} is not connected, but {why}");
                return Err(err(format!("ibis:pin:{pin}"), msg));
            }
            Ok(())
        };
        need(0, "pad", "it is the pin of the buffer")?;
        let mut notes = chosen.notes.clone();
        if e.drive.is_some() {
            need(1, "in", "the model has a driver")?;
        } else if !open[1] {
            notes.push("the model has no driver: in is not used".into());
        }
        if e.enable.is_some() {
            need(2, "en", "the driver of this model can be switched off")?;
        } else if !open[2] {
            notes.push("the driver cannot be switched off: en is not used".into());
        }
        if !open[3] && e.receiver.is_none() {
            let msg = format!(
                "{name}: rx is connected, but the model has no receiver with a level for one pin \
                 (none at all, or differential thresholds only: compare the two pads in the netlist)"
            );
            return Err(err("ibis:pin:rx", msg));
        }
        if a.own_supply && !open[4] {
            let msg = format!("{name}: with supply=file the supply pin must be NC");
            return Err(err("ibis:pin:supply", msg));
        }
        if !a.own_supply {
            need(
                4,
                "supply",
                "it feeds the buffer (supply=file: ideal supply)",
            )?;
            need(
                5,
                "ground",
                "it feeds the buffer (supply=file: ideal supply)",
            )?;
        }

        for n in notes {
            self.diags.push(
                Severity::Notice,
                "ibis:pin",
                Some(loc),
                format!("{name}: {n}"),
            );
        }
        for (sev, key, msg) in &ready.notes {
            let text = format!("{name}: {} ({}): {msg}", ready.name, a.corner.name());
            self.diags.push(*sev, key.clone(), Some(loc), text);
        }
        let p = &chosen.package;
        let c_die: f64 = e.caps.iter().map(|c| c.1).sum();
        self.diags.push(
            Severity::Note,
            "ibis:part",
            Some(loc),
            format!(
                "{name}: model {} of {}, corner {} (min = slow and weak, max = fast and strong), \
                 supply {} V, ground {} V, C_comp {c_die:.4e} F, package R {:.4e} L {:.4e} C {:.4e} \
                 from {}",
                ready.name,
                c.file,
                a.corner.name(),
                e.nominal[0],
                e.nominal[1],
                p.r,
                p.l,
                p.c,
                p.origin
            ),
        );

        // terminals in the order of the card
        let mut t = [0; 6];
        for (k, n) in nodes.iter().enumerate() {
            if !open[k] {
                self.term_seq = k as u32;
                t[k] = self.term(env, n);
            }
        }
        if a.own_supply {
            self.own_supply(&name, e, &mut t, open[5], loc)?;
        }
        // `I1` and `I6` of the part are the currents into its pins: with what the package has there
        let tags = [(0, "I1"), (5, "I6")].map(|(k, current)| {
            let pin = super::PIN_TAG + self.pin_terms.len() as u32;
            let node = self.nodes[t[k as usize] as usize].0.clone();
            self.pin_terms.push((name.clone(), current, node, vec![]));
            match self.term_pending.iter_mut().find(|p| p.0 == k) {
                Some(p) => p.2.push(pin),
                None => self.term_pending.push((k, t[k as usize], vec![pin])),
            }
            let own = self.term_pending.iter().find(|p| p.0 == k);
            own.map_or(vec![], |p| p.2.clone())
        });
        let pad = t[0];
        let mut of_part = std::mem::take(&mut self.term_pending);
        self.term_pending = at_pins((pad, &tags[0]), (t[5], &tags[1]));
        t[0] = match &p.coupled {
            None => self.package(&name, p, t[0], t[5], loc)?,
            Some(at) => {
                let die = if p.r > 0.0 || p.l > 0.0 {
                    self.node_id(&format!("{name}.die"), false)
                } else {
                    t[0]
                };
                self.ibis_pins.push(PackagePin {
                    card,
                    circuit: self.envs[env].prefix.clone(),
                    name: name.clone(),
                    component: chosen.component.clone(),
                    label: a.q.pin.clone().unwrap_or_default(),
                    at: at.clone(),
                    pin: t[0],
                    die,
                    ground: t[5],
                    tags: tags.clone(),
                    loc,
                });
                die
            }
        };
        let die = t[0];
        if let Some((r, c)) = ready.rac_cac {
            let mid = self.node_id(&format!("{name}#ac"), true);
            self.synth(
                &name,
                "rac",
                InstKind::Resistor,
                die,
                mid,
                Value::Num(r),
                loc,
            )?;
            self.synth(
                &name,
                "cac",
                InstKind::Capacitor,
                mid,
                t[5],
                Value::Num(c),
                loc,
            )?;
        }
        if die != pad {
            // the part is not at the pin
            of_part.retain(|p| p.0 != 0);
        }
        self.term_pending = of_part;
        let model = self.models.len() as u32;
        self.models.push(Model {
            name: format!("{name}@{}", ready.name),
            type_name: "ibis".into(),
            params: vec![Param {
                key: "data".into(),
                value: Value::Table(ready.data.clone()),
            }],
            loc: Some(loc),
        });
        let mut i = self.inst(name, InstKind::Ibis, t.to_vec(), loc);
        i.model = Some(model);
        let mut set = |k: &str, v: f64| {
            i.params.push(Param {
                key: k.into(),
                value: Value::Num(v),
            });
        };
        set("vlogic", a.vlogic);
        if !open[3] {
            set("rx", 1.0);
        }
        self.push(i)?;
        Ok(())
    }

    /// The coupled packages: the parts of one `.ibis` name and one component in one (sub)circuit are
    /// the pins of one chip.
    pub(super) fn ibis_packages(&mut self) {
        let mut pins = std::mem::take(&mut self.ibis_pins);
        while !pins.is_empty() {
            let first = pins.remove(0);
            let one_chip = |p: &PackagePin| {
                p.card == first.card
                    && p.circuit == first.circuit
                    && p.component == first.component
                    && (p.at.file, &p.at.name) == (first.at.file, &first.at.name)
            };
            let (more, rest): (Vec<_>, Vec<_>) = pins.into_iter().partition(one_chip);
            let mut group = vec![first];
            group.extend(more);
            pins = rest;
            if let Err(e) = self.ibis_package(&group) {
                self.diags.push(e.sev, e.key, Some(group[0].loc), e.msg);
            }
        }
        self.term_pending.clear();
    }

    fn ibis_package(&mut self, g: &[PackagePin]) -> Result<(), LErr> {
        let lib = self.lib;
        let card = &lib.ibis[g[0].card];
        let fail = |e: fs_ibis::Error| err("ibis:package", format!("{}: {e}", card.file));
        for (i, p) in g.iter().enumerate() {
            if let Some(q) = g[..i].iter().find(|q| q.at == p.at) {
                let msg = format!(
                    "{} and {} are both pin {} of the coupled package {}: every chip needs an \
                     .ibis line of its own (the same file may be used)",
                    q.name, p.name, p.label, p.at.name
                );
                return Err(err("ibis:package", msg));
            }
        }
        let key = (
            card.path.clone(),
            Coupled {
                pin: 0,
                ..g[0].at.clone()
            },
        );
        let model = match self.cache.ibis.packages.get(&key) {
            Some(m) => m.clone(),
            None => {
                let file = match (key.1.file, &card.data) {
                    (0, Ok(f)) => f,
                    (0, Err(e)) => return Err(err("ibis:file", e.clone())),
                    (k, _) => &card.pkg[k - 1].1,
                };
                let m = Arc::new(file.package_model(&key.1.name).map_err(fail)?);
                self.cache.ibis.packages.insert(key, m.clone());
                m
            }
        };
        let places: Vec<usize> = g.iter().map(|p| p.at.pin).collect();
        let n = model.network(&places).map_err(fail)?;
        self.ibis_package_note(card, &model, g, &n);
        self.ibis_network(g, &n)
    }

    fn ibis_package_note(
        &mut self,
        card: &IbisCard,
        model: &PackageModel,
        g: &[PackagePin],
        n: &Network,
    ) {
        let mut msg = format!("package model {}: ", model.name);
        let who: Vec<String> = g
            .iter()
            .map(|p| format!("{} (pin {})", p.name, p.label))
            .collect();
        if let [one] = &who[..] {
            msg += &format!("{one} is the only pin of this chip with a part");
        } else {
            let k = n.k.iter().fold(0.0, |m, k| fs_spec::fmax(m, k.2.abs()));
            msg += &format!(
                "{} are pins of one chip and coupled (largest k = {k:.3}); a part of another chip \
                 needs an .ibis line of its own",
                who.join(", ")
            );
        }
        if n.open > 0 {
            msg += &format!(
                ". {} other pins couple to them and have no part: they carry no current and rest \
                 at ground",
                n.open
            );
        }
        if let Some((own, other, k)) = n.strongest {
            msg += &format!(
                " (largest k = {k:.3}, pins {} and {})",
                g[own].label, model.pins[other]
            );
        }
        let from = match g[0].at.file {
            0 => &card.file,
            k => &card.pkg[k - 1].0,
        };
        let msg = format!("{msg} ({from}, line {})", model.line);
        let at = Some(g[0].loc);
        self.diags.push(Severity::Notice, "ibis:package", at, msg);
    }

    /// R and L from the pins to the dies with their couplings, C at the pins.
    fn ibis_network(&mut self, g: &[PackagePin], n: &Network) -> Result<(), LErr> {
        for (i, p) in g.iter().enumerate() {
            // these elements come after all X cards: the ports are those of this pin
            self.term_pending = at_pins((p.pin, &p.tags[0]), (p.ground, &p.tags[1]));
            let loc = p.loc;
            if n.c[i] > 0.0 {
                let v = Value::Num(n.c[i]);
                self.synth(
                    &p.name,
                    "cpkg",
                    InstKind::Capacitor,
                    p.pin,
                    p.ground,
                    v,
                    loc,
                )?;
            }
            // mutual resistances: a voltage in series that follows the current of the other pin
            let mut from = p.pin;
            for &(a, b, r) in n.r_mutual.iter().filter(|m| m.0 == i || m.1 == i) {
                let other = &g[if a == i { b } else { a }];
                let j = if a == i { b } else { a };
                if !(n.l[i] > 0.0 && n.l[j] > 0.0) {
                    let msg = format!(
                        "{}: pins {} and {} have a mutual resistance, but no inductance",
                        p.name, p.label, other.label
                    );
                    return Err(err("ibis:package", msg));
                }
                let mid = self.node_id(&format!("{}#r{j}", p.name), true);
                let mut h = self.inst(
                    format!("{}#hpkg{j}", p.name),
                    InstKind::Ccvs,
                    vec![from, mid],
                    loc,
                );
                h.flags.synthetic = true;
                h.params.push(Param {
                    key: "value".into(),
                    value: Value::Num(r),
                });
                let id = self.push(h)?;
                let ctrl = vec![format!("{}#lpkg", other.name)];
                self.pending_controls.push((id, ctrl, loc));
                from = mid;
            }
            if from != p.die {
                self.series(&p.name, [n.r[i], n.l[i]], from, p.die, loc)?;
            }
        }
        for &(i, j, c) in &n.c_mutual {
            let (a, b) = (&g[i], &g[j]);
            self.term_pending = at_pins((a.pin, &a.tags[0]), (b.pin, &b.tags[0]));
            let role = format!("cpkg{j}");
            let v = Value::Num(c);
            self.synth(&a.name, &role, InstKind::Capacitor, a.pin, b.pin, v, a.loc)?;
        }
        for &(i, j, k) in &n.k {
            let (a, b) = (&g[i], &g[j]);
            let mut m = self.inst(
                format!("{}#kpkg{j}", a.name),
                InstKind::Mutual,
                vec![],
                a.loc,
            );
            m.flags.synthetic = true;
            m.params.push(Param {
                key: "k".into(),
                value: Value::Num(k),
            });
            let id = self.push(m)?;
            let ls = [a, b].map(|p| format!("{}#lpkg", p.name));
            self.pending_controls.push((id, ls.into(), a.loc));
        }
        Ok(())
    }

    /// R and L as one branch.
    fn series(
        &mut self,
        name: &str,
        [r, l]: [f64; 2],
        from: u32,
        to: u32,
        loc: SrcLoc,
    ) -> Result<(), LErr> {
        if l <= 0.0 {
            return self.synth(
                name,
                "rpkg",
                InstKind::Resistor,
                from,
                to,
                Value::Num(r),
                loc,
            );
        }
        let mut i = self.inst(
            format!("{name}#lpkg"),
            InstKind::Inductor,
            vec![from, to],
            loc,
        );
        i.flags.synthetic = true;
        for (k, v) in [("value", l), ("rser", r)] {
            i.params.push(Param {
                key: k.into(),
                value: Value::Num(v),
            });
        }
        self.push(i)?;
        Ok(())
    }

    /// Ideal supplies with the voltages of the file (`supply=file`).
    fn own_supply(
        &mut self,
        name: &str,
        e: &Element,
        t: &mut [u32; 6],
        no_ground: bool,
        loc: SrcLoc,
    ) -> Result<(), LErr> {
        let [hi, lo] = e.nominal;
        if no_ground && lo != 0.0 {
            t[5] = self.node_id(&format!("{name}.ground"), false);
            self.ideal(name, "vground", [t[5], 0], lo, loc)?;
        }
        t[4] = self.node_id(&format!("{name}.supply"), false);
        self.ideal(name, "vsupply", [t[4], t[5]], hi - lo, loc)
    }

    fn ideal(
        &mut self,
        name: &str,
        role: &str,
        nodes: [u32; 2],
        v: f64,
        loc: SrcLoc,
    ) -> Result<(), LErr> {
        let name = format!("{name}#{role}");
        let mut i = self.inst(name, InstKind::Vsource, nodes.to_vec(), loc);
        i.flags.synthetic = true;
        i.source = Some(Source {
            dc: Some(v),
            ac: None,
            wave: None,
        });
        self.push(i)?;
        Ok(())
    }

    /// R and L from the pin to the die, C from the pin to the ground pin; returns the die node
    /// (`<part>.die`, the pin itself without R and L).
    fn package(
        &mut self,
        name: &str,
        p: &Package,
        pin: u32,
        ground: u32,
        loc: SrcLoc,
    ) -> Result<u32, LErr> {
        if p.c > 0.0 {
            self.synth(
                name,
                "cpkg",
                InstKind::Capacitor,
                pin,
                ground,
                Value::Num(p.c),
                loc,
            )?;
        }
        if !(p.r > 0.0 || p.l > 0.0) {
            return Ok(pin);
        }
        let die = self.node_id(&format!("{name}.die"), false);
        self.series(name, [p.r, p.l], pin, die, loc)?;
        Ok(die)
    }
}

/// Reads, checks and extracts one model.
fn prepare(f: &Ibis, model: &str, a: &Args) -> Result<Ready, fs_ibis::Error> {
    let o = PartOptions { c_comp: a.c_comp };
    let p = f.part(model, a.corner, &o)?;
    let odt = match &a.odt {
        Some(m) => Some(f.part(m, a.corner, &PartOptions::default())?),
        None => None,
    };
    let mut e = p.element(odt.as_ref())?;
    let mut notes = vec![];
    let mut add = |sev, code: &str, msg: String| notes.push((sev, format!("ibis:{code}"), msg));
    let all = check(
        f,
        &CheckOptions {
            model: Some(model.into()),
        },
    )?;
    for n in all.notes.iter().filter(|n| !n.subject.is_empty()) {
        let sev = match n.level {
            // shape of the tables, no effect inside the supply range
            Level::Notice if matches!(n.code, "iv-end-slope" | "iv-not-monotone") => Severity::Note,
            Level::Notice => Severity::Notice,
            // what makes a model unusable has been refused above
            _ => Severity::Warning,
        };
        add(sev, n.code, format!("line {}: {}", n.line, n.msg));
    }
    if let Some(o) = &odt {
        let (c, d) = (p.c_comp.total(), o.c_comp.total());
        if (c - d).abs() > 0.01 * c {
            let msg = format!(
                "C_comp of the termination model {} is {d:.4e} F, that of the driver {c:.4e} F is used",
                o.name
            );
            add(Severity::Notice, "odt-c-comp", msg);
        }
        if e.enable.is_none() {
            let msg = "the driver is always on: the termination of odt= is never active";
            add(Severity::Warning, "odt", msg.into());
        }
        if o.terminator.rac_cac.is_some() {
            return Err(fs_ibis::Error {
                line: o.line,
                msg: format!("[Rac], [Cac] of the termination model {}", o.name),
            });
        }
    }
    if e.supply.is_some() {
        let msg = "the current of the supply pin contains that of the pre-driver ([Composite \
                   Current]); it does not follow the supply voltage";
        add(Severity::Note, "composite-current", msg.into());
    }
    if e.isso_pu.is_some() || e.isso_pd.is_some() {
        let msg = "a moving supply changes the strength of the driver ([ISSO PU], [ISSO PD]), not \
                   its delay";
        add(Severity::Note, "isso-delay", msg.into());
    }
    if let Some(v) = a.vref {
        if e.receiver.is_none() {
            return Err(fs_ibis::Error {
                line: p.line,
                msg: "vref= needs a model with a receiver".into(),
            });
        }
        e.receiver = Some(Receiver {
            lo: v,
            hi: v,
            tracks: None,
        });
    }
    Ok(Ready {
        name: p.name.clone(),
        data: Table(e.encode().into()),
        rac_cac: p.terminator.rac_cac,
        e,
        notes,
    })
}
