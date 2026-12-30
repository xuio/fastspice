//! Network parameters (S, Z, Y, H) in the deck: every way of writing the ports ends in the same
//! [`NetSpec`].
//!
//! | form | reference impedance | analysis card |
//! |---|---|---|
//! | `.net [V(out[,ref])\|I(Rout)] <Vin\|Iin> [Rin=] [Rout=]` (LTspice) | `Rin=`/`Rout=`, else `Rser` or the resistor, else 1 ohm | `.ac` |
//! | `.net V1 V2 V3 ... [z0=]` | `z0=`, else each source's `Rser=`; missing = error | `.ac` |
//! | `P<name> n+ n- [[DC] v] port=<n> [z0=<v>] [AC ..] [transient]` + `.lin` | `z0`, default 50 ohm | `.ac` |
//! | `V<name> ... portnum <n> [z0 <v>]` | `z0`, default 50 ohm | `.sp` |
//!
//! Sources: LTspice 17.2.4 probes for the first form; Xyce Reference Guide 7.9 (SAND2024-14132,
//! xyce.sandia.gov) 2.1.17 `.LIN` and 2.3.11 "Port Device" for the third; ngspice manual 47
//! (ngspice.sourceforge.io) 4.1.11 "RF Port" and 11.3.8 `.SP` for the fourth. In both of these the
//! port is a voltage source in series with z0 in every analysis, and the numbers are 1..N, each
//! once: the element becomes a voltage source with `Rser = z0`, exactly the second form.

use fs_ir::{NetPort, NetPortKind, NetSpec};

use super::*;

/// Default `z0` of a port element and of an ngspice RF port (ohm).
const PORT_Z0: &str = "50";
/// Most ports of one network (every point holds 3 N^2 + N complex values).
const MAX_PORTS: usize = fs_ir::MOST_CURRENTS;

/// Who writes ports this way; one deck uses one family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Family {
    /// `.net`
    Net,
    /// `P... port=` and `.lin`
    PortElem,
    /// `V... portnum` and `.sp`
    PortNum,
}

impl Family {
    fn name(self) -> &'static str {
        match self {
            Family::Net => ".net",
            Family::PortElem => "P ... port= / .lin",
            Family::PortNum => "V ... portnum / .sp",
        }
    }
}

/// A numbered port element (`P... port=`, `V... portnum`).
struct PortDecl {
    family: Family,
    number: u32,
    /// The flattened element name.
    name: String,
    loc: SrcLoc,
}

/// The output side of LTspice's `.net`.
enum Output {
    /// `V(out[,ref])`: node names as written, lower case.
    Nodes(String, Option<String>),
    /// `I(Rout)`
    Current(String),
}

/// A `.net` card; its names are resolved when the unknowns are numbered.
struct NetCard {
    output: Option<Output>,
    sources: Vec<String>,
    rin: Option<f64>,
    rout: Option<f64>,
    z0: Option<f64>,
    noise: bool,
    stab: bool,
    /// `.net V1 V2 hb`: large-signal S-parameters.
    hb: bool,
    loc: SrcLoc,
}

/// Everything the deck says about ports.
#[derive(Default)]
pub(super) struct NetState {
    ports: Vec<PortDecl>,
    cards: Vec<NetCard>,
    /// `.lin` cards: location, `SPARCALC` and `noise`.
    lin: Vec<(SrcLoc, bool, bool)>,
    /// `.sp` cards: location and `donoise`.
    sp: Vec<(SrcLoc, bool)>,
    /// `.save` items that name a network parameter, as written.
    saves: Vec<(SrcLoc, String)>,
}

/// The value of a two-valued key.
fn flag(key: &str, v: f64) -> Result<bool, LErr> {
    match v {
        0.0 => Ok(false),
        1.0 => Ok(true),
        _ => Err(err("net:flag", format!("{key} must be 0 or 1"))),
    }
}

/// A reference impedance: real, finite, > 0.
fn check_z0(what: &str, z: f64) -> Result<f64, LErr> {
    if z.is_finite() && z > 0.0 {
        Ok(z)
    } else {
        Err(err(
            "net:z0",
            format!("{what}: the reference impedance must be finite and > 0 (got {z})"),
        ))
    }
}

/// An element name in a subcircuit (`x1:v1`, `x1.v1`).
fn hierarchical(name: &str) -> bool {
    name.contains([':', '.'])
}

impl Elab<'_> {
    fn z0_num(&mut self, what: &str, text: &str, env: usize) -> Result<f64, LErr> {
        if text.contains(',') && !text.starts_with(['{', '\'']) {
            return Err(decline(
                "net:z0:complex",
                format!("{what}{text}: a complex reference impedance is not supported"),
            ));
        }
        let z = self.eval_num(text, env)?;
        check_z0(what, z)
    }

    // -------------------------------------------------------------- port elements

    /// `P<name> n+ n- [[DC] v] port=<n> [z0=<v>] [AC [mag [phase]]] [transient]`: a voltage
    /// source with the series resistance z0. `None`: not a port element (no `port=`; LTspice
    /// reads a P line as a coupled line).
    pub(super) fn elem_port(
        &mut self,
        toks: &[String],
        name: &str,
        env: usize,
        loc: SrcLoc,
        dp: &str,
    ) -> Option<Result<(), LErr>> {
        let is = |t: &String, k: &str| kv(t).is_some_and(|(n, _)| n.eq_ignore_ascii_case(k));
        if !toks.iter().skip(3).any(|t| is(t, "port")) {
            return None;
        }
        let (mut port, mut z0) = (None, None);
        let mut rest: Vec<String> = toks[..3].to_vec();
        for t in &toks[3..] {
            let slot = match kv(t) {
                Some((k, v)) if k.eq_ignore_ascii_case("port") => (&mut port, v),
                Some((k, v)) if k.eq_ignore_ascii_case("z0") => (&mut z0, v),
                Some((k, _)) => {
                    return Some(Err(err(
                        "syntax:elem:P",
                        format!("{name}: a port element has no parameter {k}"),
                    )));
                }
                None => {
                    rest.push(t.clone());
                    continue;
                }
            };
            if slot.0.replace(slot.1.to_string()).is_some() {
                return Some(Err(err(
                    "syntax:elem:P",
                    format!("{name}: {t} given twice"),
                )));
            }
        }
        let port = port.expect("checked above");
        Some(self.port_source(Family::PortElem, rest, &port, z0, name, env, loc, dp))
    }

    /// `V<name> n+ n- ... portnum <n> [z0 <v>]`. `None`: no `portnum` on the line.
    pub(super) fn elem_portnum(
        &mut self,
        toks: &[String],
        name: &str,
        env: usize,
        loc: SrcLoc,
        dp: &str,
    ) -> Option<Result<(), LErr>> {
        let at = |w: &str| -> Vec<usize> {
            (3..toks.len())
                .filter(|&i| toks[i].eq_ignore_ascii_case(w))
                .collect()
        };
        let (nums, z0s) = (at("portnum"), at("z0"));
        let &p = nums.first()?;
        let bad = |m: &str| Some(Err(err("syntax:elem:V", format!("{name}: {m}"))));
        if nums.len() > 1 || z0s.len() > 1 {
            return bad("portnum or z0 given twice");
        }
        if toks
            .iter()
            .any(|t| kv(t).is_some_and(|(k, _)| k.eq_ignore_ascii_case("rser")))
        {
            return bad("give the port's series resistance with z0, not with Rser=");
        }
        let z = z0s.first().copied();
        let Some(port) = toks.get(p + 1) else {
            return bad("portnum needs a number");
        };
        let z0 = match z {
            None => None,
            Some(z) => match toks.get(z + 1) {
                Some(v) => Some(v.clone()),
                None => return bad("z0 needs a value"),
            },
        };
        let drop = |i: usize| i == p || i == p + 1 || z.is_some_and(|z| i == z || i == z + 1);
        let rest = (0..toks.len())
            .filter(|&i| !drop(i))
            .map(|i| toks[i].clone())
            .collect();
        Some(self.port_source(Family::PortNum, rest, port, z0, name, env, loc, dp))
    }

    #[allow(clippy::too_many_arguments)]
    fn port_source(
        &mut self,
        family: Family,
        mut toks: Vec<String>,
        port: &str,
        z0: Option<String>,
        name: &str,
        env: usize,
        loc: SrcLoc,
        dp: &str,
    ) -> Result<(), LErr> {
        if env != 0 {
            return Err(decline(
                "net:port:subckt",
                format!("{name}: a port inside a subcircuit is not supported"),
            ));
        }
        let n = self.eval_num(port, env)?;
        if !(n >= 1.0 && n <= MAX_PORTS as f64 && n.fract() == 0.0) {
            return Err(err(
                "net:port:number",
                format!("{name}: the port number must be an integer from 1 to {MAX_PORTS}"),
            ));
        }
        let z0 = z0.unwrap_or_else(|| PORT_Z0.to_string());
        self.z0_num(&format!("{name}: z0="), &z0, env)?;
        toks.push(format!("rser={z0}"));
        self.elem_source(&toks, name, env, loc, 'v', dp)?;
        self.net.ports.push(PortDecl {
            family,
            number: n as u32,
            name: name.to_string(),
            loc,
        });
        Ok(())
    }

    // -------------------------------------------------------------- cards

    pub(super) fn net_card(&mut self, toks: &[String], loc: SrcLoc) -> Result<(), LErr> {
        let bad = |m: String| err("syntax:net", m);
        let mut card = NetCard {
            output: None,
            sources: Vec::new(),
            rin: None,
            rout: None,
            z0: None,
            noise: false,
            stab: false,
            hb: false,
            loc,
        };
        for (i, t) in toks.iter().enumerate() {
            if let Some((k, v)) = kv(t) {
                let key = k.to_ascii_lowercase();
                let slot = match key.as_str() {
                    "rin" => &mut card.rin,
                    "rout" => &mut card.rout,
                    "z0" => &mut card.z0,
                    "noise" => {
                        card.noise = flag("noise", self.eval_num(v, 0)?)?;
                        continue;
                    }
                    "stab" => {
                        card.stab = flag("stab", self.eval_num(v, 0)?)?;
                        continue;
                    }
                    _ => return Err(bad(format!("unknown .net parameter {k}"))),
                };
                *slot = Some(self.z0_num(&format!(".net {k}="), v, 0)?);
                continue;
            }
            match call_form(t) {
                Some((f, inner)) if i == 0 => {
                    let low = inner.to_lowercase();
                    let args: Vec<&str> = low.split(',').map(str::trim).collect();
                    card.output = Some(match (f.to_ascii_lowercase().as_str(), &args[..]) {
                        ("v", [a]) if !a.is_empty() => Output::Nodes(a.to_string(), None),
                        ("v", [a, b]) if !a.is_empty() && !b.is_empty() => {
                            Output::Nodes(a.to_string(), Some(b.to_string()))
                        }
                        ("i", [r]) if !r.is_empty() => Output::Current(r.to_string()),
                        _ => return Err(bad(format!(".net output {t} is not V(..) or I(R..)"))),
                    });
                }
                Some(_) => {
                    return Err(bad(format!("unexpected {t}: the .net output comes first")));
                }
                // no source can have this name
                None if t.eq_ignore_ascii_case("hb") => card.hb = true,
                None => card.sources.push(t.to_lowercase()),
            }
        }
        if card.hb {
            let word = [
                (card.output.is_some(), "an output V(..) or I(R..)"),
                (card.rin.is_some(), "Rin="),
                (card.rout.is_some(), "Rout="),
                (card.z0.is_some(), "z0="),
                (card.noise, "noise=1"),
                (card.stab, "stab=1"),
            ];
            if let Some((_, w)) = word.iter().find(|w| w.0) {
                return Err(err(
                    "net:hb:form",
                    format!(
                        ".net ... hb does not take {w}: list the ports as voltage sources with \
                         Rser= (the reference impedance) and TONE(freq dbm=), .net V1 V2 hb"
                    ),
                ));
            }
        }
        match (&card.output, card.sources.len()) {
            (_, 0) => return Err(bad(".net without an input source".into())),
            (Some(_), n) if n > 1 => {
                return Err(bad(format!(
                    "unexpected {}: .net with an output takes one input source",
                    card.sources[1]
                )));
            }
            (Some(_), _) if card.z0.is_some() => {
                return Err(bad(
                    ".net with an output takes Rin= and Rout=, not z0=".into()
                ));
            }
            (None, n) if n > 1 && (card.rin.is_some() || card.rout.is_some()) => {
                return Err(bad(
                    ".net with a list of ports takes z0=, not Rin= or Rout=".into(),
                ));
            }
            (None, _) if card.rin.is_some() && card.z0.is_some() => {
                return Err(bad(".net: give Rin= or z0=, not both".into()));
            }
            _ => {}
        }
        for (i, s) in card.sources.iter().enumerate() {
            if card.sources[..i].contains(s) {
                return Err(err("net:source:twice", format!(".net names {s} twice")));
            }
            if hierarchical(s) {
                return Err(decline(
                    "net:source",
                    format!(".net {s}: a source inside a subcircuit is not supported"),
                ));
            }
        }
        if card.sources.len() > MAX_PORTS {
            return Err(err(
                "net:ports",
                format!(".net: at most {MAX_PORTS} ports are supported"),
            ));
        }
        // LTspice: fatal "Duplicate .net source name" (the vectors carry that name)
        if self
            .net
            .cards
            .iter()
            .any(|c| c.sources[0] == card.sources[0])
        {
            return Err(err(
                "lt:net:duplicate",
                format!(
                    "a second .net with the source {} (LTspice stops: Duplicate .net source name)",
                    card.sources[0]
                ),
            ));
        }
        self.net.cards.push(card);
        Ok(())
    }

    /// `.lin [SPARCALC=1|0] [FORMAT=] [LINTYPE=] [DATAFORMAT=] [FILE=] [WIDTH=] [PRECISION=]`
    /// (Xyce Reference Guide 7.9, 2.1.17). All but SPARCALC only describe the file. `noise=1` is
    /// ours, the same word as on `.net`.
    pub(super) fn lin_card(&mut self, toks: &[String], loc: SrcLoc) -> Result<(), LErr> {
        let (mut calc, mut noise) = (true, false);
        let mut file_keys: Vec<String> = Vec::new();
        for t in toks {
            let Some((k, v)) = kv(t) else {
                return Err(err("syntax:lin", format!("unexpected {t} on .lin")));
            };
            let key = k.to_ascii_uppercase();
            let one_of = |set: &[&str]| {
                if set.iter().any(|s| v.eq_ignore_ascii_case(s)) {
                    Ok(())
                } else {
                    Err(err(
                        "syntax:lin",
                        format!(".lin {k}={v}: expected {}", set.join(", ")),
                    ))
                }
            };
            match key.as_str() {
                "SPARCALC" => {
                    calc = flag("SPARCALC", self.eval_num(v, 0)?)?;
                    continue;
                }
                "NOISE" => {
                    noise = flag("noise", self.eval_num(v, 0)?)?;
                    continue;
                }
                "FORMAT" => one_of(&["TOUCHSTONE2", "TOUCHSTONE"])?,
                "LINTYPE" => one_of(&["S", "Y", "Z"])?,
                "DATAFORMAT" => one_of(&["RI", "MA", "DB"])?,
                "FILE" | "FILENAME" | "WIDTH" | "PRECISION" => {}
                _ => {
                    return Err(err(
                        format!("net:lin:{}", key.to_ascii_lowercase()),
                        format!(".lin option {k} is not supported"),
                    ));
                }
            }
            file_keys.push(key);
        }
        if calc && !file_keys.is_empty() {
            self.diags.push(
                Severity::Notice,
                "net:lin:file",
                Some(loc),
                format!(
                    ".lin {}: ignored, the deck does not choose the output file; S, Z and Y are \
                     in the result, --snp[=ri|ma|db] writes a Touchstone file",
                    file_keys.join(", ")
                ),
            );
        }
        self.net.lin.push((loc, calc, noise));
        Ok(())
    }

    /// `.sp dec|oct|lin n fstart fstop [donoise]` (ngspice manual 47, 11.3.8): the sweep of
    /// `.ac` with the RF ports.
    pub(super) fn sp_card(&mut self, toks: &[String], loc: SrcLoc) -> Result<Analysis, LErr> {
        if !matches!(toks.len(), 4 | 5) {
            return Err(err(
                "syntax:sp",
                "unparsable .sp (.sp dec|oct|lin n fstart fstop [donoise])",
            ));
        }
        let sweep = sweep_kind(&toks[0])?;
        let noise = match toks.get(4) {
            Some(t) => flag("donoise", self.eval_num(t, 0)?)?,
            None => false,
        };
        let a = Analysis::Ac {
            sweep,
            points: self.sweep_num(&toks[1])?,
            fstart: self.sweep_num(&toks[2])?,
            fstop: self.sweep_num(&toks[3])?,
            list: Vec::new(),
            hb: false,
        };
        self.net.sp.push((loc, noise));
        Ok(a)
    }

    // -------------------------------------------------------------- resolution

    /// The deck's network-parameter requests with numbered unknowns (called by `finish`).
    pub(super) fn net_specs(
        &mut self,
        analyses: &[Analysis],
        nodes: &HashMap<&str, UnknownId>,
    ) -> Vec<NetSpec> {
        let st = std::mem::take(&mut self.net);
        if !self.net_one_family(&st) || !self.net_numbers(&st.ports) {
            return Vec::new();
        }
        let request = (st.cards.first().map(|c| (".net", c.loc)))
            .or(st.lin.iter().find(|l| l.1).map(|l| (".lin", l.0)))
            .or(st.sp.first().map(|l| (".sp", l.0)));
        let Some((word, loc)) = request else {
            return Vec::new();
        };
        if let Some(card) = st.cards.iter().find(|c| c.hb) {
            return match self.net_large(card, &st.cards, analyses) {
                Ok(s) => s.into_iter().collect(),
                Err(e) => {
                    self.report(e, Some(card.loc));
                    Vec::new()
                }
            };
        }
        if matches!(analyses.first(), Some(Analysis::Ac { hb: true, .. })) {
            self.diags.push(
                Severity::Unsupported,
                "fs:hb:net",
                Some(loc),
                format!(
                    "{word} with .ac ... hb: network parameters on a .hb solution are not available"
                ),
            );
            return Vec::new();
        }
        if !matches!(analyses.first(), Some(Analysis::Ac { .. })) {
            // LTspice runs such a deck without a message and without the vectors
            let large = match analyses.first() {
                Some(Analysis::Hb { .. }) => {
                    "; large-signal S-parameters on the .hb solution: .net V1 V2 hb"
                }
                _ => "",
            };
            self.diags.push(
                Severity::Notice,
                "net:no-ac",
                Some(loc),
                format!(
                    "{word} without .ac: no network parameters (they need its frequencies){large}"
                ),
            );
            return Vec::new();
        }
        let mut specs = Vec::new();
        for card in &st.cards {
            if card.output.is_none() && card.rout.is_some() {
                self.diags.push(
                    Severity::Notice,
                    "lt:net:rout-unused",
                    Some(card.loc),
                    ".net: Rout= without an output V(..) or I(R..) is ignored (as LTspice): one port",
                );
            }
            match self.net_resolve(card, nodes) {
                Ok(s) => specs.extend(s),
                Err(e) => self.report(e, Some(card.loc)),
            }
        }
        if st.cards.is_empty() {
            match self.net_from_ports(&st, word, loc) {
                Ok(s) => specs.push(s),
                Err(e) => self.report(e, Some(loc)),
            }
        }
        specs
    }

    /// The networks and their `.save` names, once the nodes are numbered.
    pub(super) fn net_fixup(&mut self, c: &mut Circuit, nodes: &HashMap<&str, UnknownId>) {
        let saves = std::mem::take(&mut self.net.saves);
        c.nets = self.net_specs(&c.analyses, nodes);
        let names: HashSet<String> = (c.nets.iter().flat_map(NetSpec::columns))
            .map(|(n, _)| n.to_lowercase())
            .collect();
        for (loc, item) in saves {
            let name: String = item.split_whitespace().collect::<String>().to_lowercase();
            if !names.contains(&name) {
                self.diags.push(
                    Severity::Warning,
                    "lt:save:form",
                    Some(loc),
                    format!(".save item {item} not understood (ignored)"),
                );
            } else if !self.print_all && !c.net_saves.contains(&name) {
                c.net_saves.push(name);
            }
        }
    }

    /// A `.save` item `S21(v1)`, `Zin(v1)`: kept until the networks are known. False: not one.
    pub(super) fn net_save(&mut self, item: &str, loc: SrcLoc) -> bool {
        let net = call_form(item)
            .is_some_and(|(w, a)| fs_ir::output::net_type(w).is_some() && !a.contains('('));
        if net {
            self.net.saves.push((loc, item.to_string()));
        }
        net
    }

    fn net_one_family(&mut self, st: &NetState) -> bool {
        let first = |f: Family| {
            let card = match f {
                Family::Net => st.cards.first().map(|c| c.loc),
                Family::PortElem => st.lin.first().map(|l| l.0),
                Family::PortNum => st.sp.first().map(|l| l.0),
            };
            card.or_else(|| st.ports.iter().find(|p| p.family == f).map(|p| p.loc))
                .map(|loc| (f, loc))
        };
        let used: Vec<(Family, SrcLoc)> = [Family::Net, Family::PortElem, Family::PortNum]
            .into_iter()
            .filter_map(first)
            .collect();
        let [a, b, ..] = &used[..] else {
            return true;
        };
        self.diags.push(
            Severity::Error,
            "net:mixed",
            Some(b.1),
            format!(
                "ports written in two ways, \"{}\" (line {}) and \"{}\": use one of them",
                a.0.name(),
                a.1.line,
                b.0.name()
            ),
        );
        false
    }

    /// Port numbers are 1..N, each once.
    fn net_numbers(&mut self, ports: &[PortDecl]) -> bool {
        let mut by: Vec<&PortDecl> = ports.iter().collect();
        by.sort_by_key(|p| p.number);
        for (i, p) in by.iter().enumerate() {
            let want = i as u32 + 1;
            if p.number == want {
                continue;
            }
            let msg = if p.number < want {
                format!(
                    "{} and {} have the same port number {}",
                    by[i - 1].name,
                    p.name,
                    p.number
                )
            } else {
                format!("port {want} is missing: the port numbers must be 1 to N without gaps")
            };
            self.diags
                .push(Severity::Error, "net:port:number", Some(p.loc), msg);
            return false;
        }
        true
    }

    /// The `Rser` of a V source port: its resistor and value; `None` without one (or 0).
    fn net_rser(&self, name: &str) -> Result<Option<(InstId, f64)>, LErr> {
        let Some(&r) = self.inst_ix.get(format!("{name}#rser").as_str()) else {
            return Ok(None);
        };
        let v = self.insts[r as usize]
            .params
            .iter()
            .find(|p| p.key == "value");
        match v.map(|p| &p.value) {
            Some(Value::Num(x)) => Ok(Some((r, check_z0(&format!("{name} Rser="), *x)?))),
            _ => Err(decline(
                "net:z0",
                format!("{name}: Rser of a port must be a number"),
            )),
        }
    }

    /// The port of an independent source; `z0` replaces its own series resistance. The second
    /// value is false when neither exists (z0 is then 1, LTspice's default).
    fn net_source_port(&self, name: &str, z0: Option<f64>) -> Result<(NetPort, bool), LErr> {
        let unknown = || {
            err(
                "net:source:unknown",
                format!(".net: {name} is no independent voltage or current source of this circuit"),
            )
        };
        let &id = self.inst_ix.get(name).ok_or_else(unknown)?;
        let inst = &self.insts[id as usize];
        let (a, b) = match inst.terminals[..] {
            [a, b] => (a, b),
            _ => return Err(unknown()),
        };
        let mut port = NetPort {
            name: name.to_string(),
            kind: NetPortKind::Vsource,
            plus: a,
            minus: b,
            elem: Some(id),
            rser: None,
            z0: 1.0,
        };
        let mut own = None;
        match inst.kind {
            InstKind::Vsource if !inst.flags.synthetic => {
                if let Some((r, v)) = self.net_rser(name)? {
                    port.rser = Some(r);
                    port.minus = self.insts[r as usize].terminals[1];
                    own = Some(v);
                }
            }
            InstKind::Isource if !inst.flags.synthetic => {
                // the source's current flows into the network at its second node
                port.kind = NetPortKind::Isource;
                (port.plus, port.minus) = (b, a);
            }
            _ => return Err(unknown()),
        }
        let given = z0.or(own);
        port.z0 = given.unwrap_or(1.0);
        Ok((port, given.is_some()))
    }

    fn net_default_note(&mut self, who: &str, key: &str, loc: SrcLoc) {
        self.diags.push(
            Severity::Notice,
            "lt:net:1ohm",
            Some(loc),
            format!(
                ".net: {who} has no reference impedance, 1 ohm is used (as LTspice); set {key}="
            ),
        );
    }

    /// `None`: an element of the card was declined and is reported there.
    fn net_resolve(
        &mut self,
        card: &NetCard,
        nodes: &HashMap<&str, UnknownId>,
    ) -> Result<Option<NetSpec>, LErr> {
        if card.sources.iter().any(|s| self.failed_elems.contains(s)) {
            return Ok(None);
        }
        let n = card.sources.len() + usize::from(card.output.is_some());
        if n != 2 && (card.noise || card.stab) {
            return Err(err(
                "net:two-port",
                format!(".net noise=1 and stab=1 need two ports (this card has {n})"),
            ));
        }
        let mut ports = Vec::with_capacity(n);
        let list = card.sources.len() > 1;
        for s in &card.sources {
            let (p, given) = self.net_source_port(s, card.rin.or(card.z0))?;
            if list && p.kind != NetPortKind::Vsource {
                return Err(err(
                    "net:source:current",
                    format!(".net: port {s} must be a voltage source with Rser="),
                ));
            }
            if !given {
                if list {
                    return Err(err(
                        "net:z0:missing",
                        format!(
                            ".net: port {s} has no reference impedance; give {s} Rser= or the card z0="
                        ),
                    ));
                }
                self.net_default_note(s, "Rin", card.loc);
            }
            ports.push(p);
        }
        match &card.output {
            None => {}
            Some(Output::Nodes(a, b)) => {
                let node = |raw: &str| -> Result<UnknownId, LErr> {
                    let (lit, hier) = (
                        self.node_name(0, raw),
                        self.node_name(0, &lt_hier_node(raw)),
                    );
                    if lit == "0" {
                        return Ok(0);
                    }
                    (nodes.get(lit.as_str()).or_else(|| nodes.get(hier.as_str())))
                        .copied()
                        .ok_or_else(|| {
                            err(
                                "net:node",
                                format!(".net: node {raw} is not in the circuit"),
                            )
                        })
                };
                let (plus, minus) = (node(a)?, b.as_deref().map_or(Ok(0), node)?);
                if plus == minus {
                    return Err(err(
                        "net:node",
                        ".net: the output port has the same node twice",
                    ));
                }
                if card.rout.is_none() {
                    self.net_default_note("the output", "Rout", card.loc);
                }
                ports.push(NetPort {
                    name: match b {
                        Some(b) => format!("v({a},{b})"),
                        None => format!("v({a})"),
                    },
                    kind: NetPortKind::Nodes,
                    plus,
                    minus,
                    elem: None,
                    rser: None,
                    z0: card.rout.unwrap_or(1.0),
                });
            }
            Some(Output::Current(r)) => {
                if self.failed_elems.contains(r) {
                    return Ok(None);
                }
                ports.push(self.net_resistor_port(r, card.rout)?);
            }
        }
        Ok(Some(NetSpec {
            source: card.sources[0].clone(),
            ports,
            noise: card.noise,
            stab: card.stab,
            hb: false,
            loc: Some(card.loc),
        }))
    }

    /// `.net V1 V2 ... hb`: every port a voltage source with `Rser=` and one `TONE`, which
    /// is its level and its frequency.
    fn net_large(
        &mut self,
        card: &NetCard,
        cards: &[NetCard],
        analyses: &[Analysis],
    ) -> Result<Option<NetSpec>, LErr> {
        if cards.len() > 1 {
            return Err(err(
                "net:hb:cards",
                "a deck with .net ... hb takes no other .net card",
            ));
        }
        match analyses.first() {
            Some(Analysis::Hb { wave: None, .. }) => {}
            Some(Analysis::Hb { .. }) => {
                return Err(err(
                    "net:hb:wave",
                    ".net ... hb: the word wave of the .hb card needs a run without the .net card \
                     (the result is the S-parameters, one .hb solution per port)",
                ));
            }
            _ => {
                return Err(err(
                    "net:hb:no-card",
                    ".net ... hb needs a .hb card with the frequencies of the ports as its only \
                     analysis, e.g. .hb 100Meg",
                ));
            }
        }
        if card.sources.iter().any(|s| self.failed_elems.contains(s)) {
            return Ok(None);
        }
        let mut ports = Vec::with_capacity(card.sources.len());
        for s in &card.sources {
            let (p, given) = self.net_source_port(s, None)?;
            let need = |what: &str| {
                err(
                    "net:hb:port",
                    format!(
                        ".net ... hb: port {s} {what}; a port is a voltage source with its reference \
                         impedance, its level and its frequency: {s} n+ n- TONE(100Meg dbm=-10) \
                         Rser=50"
                    ),
                )
            };
            if p.kind != NetPortKind::Vsource {
                return Err(need("is a current source"));
            }
            if !given {
                return Err(need("has no Rser="));
            }
            let wave = p.elem.and_then(|e| {
                let src = self.insts[e as usize].source.as_ref()?;
                src.wave.as_ref()
            });
            match wave {
                Some(w) if w.kind == WaveKind::Tones => match w.args[..] {
                    [_, 0.0, ..] => return Err(need("has the level 0")),
                    [_, _, _, _] => {}
                    _ => return Err(need("has more than one TONE or a modulated one (am=)")),
                },
                _ => return Err(need("has no TONE(...)")),
            }
            ports.push(p);
        }
        Ok(Some(NetSpec {
            source: card.sources[0].clone(),
            ports,
            noise: false,
            stab: false,
            hb: true,
            loc: Some(card.loc),
        }))
    }

    /// `I(Rout)`: the resistor is the termination, not a part of the network.
    fn net_resistor_port(&self, name: &str, rout: Option<f64>) -> Result<NetPort, LErr> {
        if hierarchical(name) {
            return Err(decline(
                "net:source",
                format!(".net I({name}): a resistor inside a subcircuit is not supported"),
            ));
        }
        let inst = (self
            .inst_ix
            .get(name)
            .map(|&i| (i, &self.insts[i as usize])))
        .filter(|(_, i)| i.kind == InstKind::Resistor && !i.flags.synthetic);
        let Some((id, inst)) = inst else {
            return Err(err(
                "lt:net:output",
                format!(
                    ".net: {name} is no resistor of this circuit (LTspice stops: Unknown output resistor)"
                ),
            ));
        };
        let z0 = match (rout, &inst.params[..]) {
            (Some(z), _) => z,
            // the effective resistance, as LTspice (`m=2` ends the port in R/2)
            (
                None,
                [
                    Param {
                        key,
                        value: Value::Num(v),
                    },
                ],
            ) if *key == "value" => check_z0(name, *v / inst.m)?,
            _ => {
                return Err(decline(
                    "net:z0:resistor",
                    format!(
                        ".net I({name}): give Rout=, this resistor's value depends on more than one number"
                    ),
                ));
            }
        };
        Ok(NetPort {
            name: name.to_string(),
            kind: NetPortKind::Resistor,
            plus: inst.terminals[0],
            minus: inst.terminals[1],
            elem: Some(id),
            rser: None,
            z0,
        })
    }

    fn net_from_ports(&self, st: &NetState, word: &str, loc: SrcLoc) -> Result<NetSpec, LErr> {
        let mut decls: Vec<&PortDecl> = st.ports.iter().collect();
        decls.sort_by_key(|p| p.number);
        let Some(first) = decls.first() else {
            return Err(err(
                "net:ports",
                format!(
                    "{word} without ports ({})",
                    match word {
                        ".sp" => "V ... portnum <n>",
                        _ => "P ... port=<n>",
                    }
                ),
            ));
        };
        let noise = st.sp.first().is_some_and(|s| s.1) || st.lin.iter().any(|l| l.1 && l.2);
        if noise && decls.len() != 2 {
            return Err(decline(
                "net:two-port",
                format!(
                    "{word} with noise parameters needs two ports here (this deck has {})",
                    decls.len()
                ),
            ));
        }
        let ports = (decls.iter())
            .map(|p| Ok(self.net_source_port(&p.name, None)?.0))
            .collect::<Result<Vec<_>, LErr>>()?;
        Ok(NetSpec {
            source: first.name.clone(),
            ports,
            noise,
            stab: false,
            hb: false,
            loc: Some(loc),
        })
    }
}
