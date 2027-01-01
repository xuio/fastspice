//! SIMPLIS primitives: cards of SIMetrix files that become parts
//! of the ordinary engine. Meaning from the public SIMPLIS reference (device statements, device
//! models, initial conditions). A parameter that is missing or not known there is refused by name.

use fs_ir::{ExprId, InstKind, Leaf, Model, Op, Param, Source, SrcLoc, Value, Wave, WaveKind};

use super::{Elab, LErr, decline, err};
use crate::Severity;
use crate::lex::{kv, split_tokens};
use crate::library::{Dialect, ElemCard};
use crate::sx;

pub(super) mod analysis;
mod block;
mod digital;
mod events;
pub use events::EventPart;

/// A start value of a `.INIT` card: its text and whether a part took it.
pub struct Start {
    text: String,
    used: bool,
    loc: SrcLoc,
}

/// The element being read: its tokens, environment, place, and full lower-case name.
struct Part<'a> {
    toks: &'a [String],
    env: usize,
    loc: SrcLoc,
    name: String,
}

/// Edges without duration take this long (or 1e-6 of the period, if that is less).
const EDGE: f64 = 1e-12;

const SOURCES: [&str; 8] = ["saw", "tri", "squ", "pul", "sin", "cos", "exp", "pwl"];

/// First letters of the elements that carry their current as an unknown.
const BRANCH: [char; 4] = ['v', 'e', 'h', 'l'];

/// A delay as the place `-period < d <= 0` of the last start of a period; a delay of whole
/// periods is none, whatever its last bits say.
fn in_period(delay: f64, per: f64) -> f64 {
    fs_spec::fmin(delay - (delay / per - 1e-9).ceil() * per, 0.0)
}

/// `KEY=value` parameters of a card or model by lower-case key; every one has to be read
/// ([`Elab::simplis_num`], [`Keys::word`]), a rest is refused ([`Keys::done`]).
struct Keys {
    /// `Q1: model MQ` or `V1: SAW`, for messages.
    what: String,
    /// `sx:prim:<type>`.
    key: String,
    env: usize,
    list: Vec<(String, String)>,
}

impl Keys {
    fn new(what: String, ty: &str, env: usize, toks: &[String]) -> Result<Keys, LErr> {
        let key = format!("sx:prim:{ty}");
        let mut list: Vec<(String, String)> = Vec::new();
        for t in toks {
            let Some((k, v)) = kv(t) else {
                return Err(decline(key, format!("{what}: {t} is not supported")));
            };
            let k = k.to_ascii_lowercase();
            if list.iter().any(|(o, _)| *o == k) {
                return Err(err(key, format!("{what}: {k}= is given twice")));
            }
            list.push((k, v.trim().to_string()));
        }
        Ok(Keys {
            what,
            key,
            env,
            list,
        })
    }

    fn take(&mut self, key: &str) -> Option<String> {
        let i = self.list.iter().position(|(k, _)| k == key)?;
        Some(self.list.remove(i).1)
    }

    fn has(&self, key: &str) -> bool {
        self.list.iter().any(|(k, _)| k == key)
    }

    fn missing(&self, key: &str) -> LErr {
        let up = key.to_uppercase();
        err(self.key.clone(), format!("{}: {up}= is missing", self.what))
    }

    fn bad(&self, msg: &str) -> LErr {
        err(self.key.clone(), format!("{}: {msg}", self.what))
    }

    /// One of two words; `None` when the parameter is not given.
    fn word(&mut self, key: &str, yes: &str, no: &str) -> Result<Option<bool>, LErr> {
        let Some(v) = self.take(key) else {
            return Ok(None);
        };
        let v = v.trim_matches('\'');
        if v.eq_ignore_ascii_case(yes) {
            Ok(Some(true))
        } else if v.eq_ignore_ascii_case(no) {
            Ok(Some(false))
        } else {
            let up = key.to_uppercase();
            Err(self.bad(&format!("{up}={v} is neither {yes} nor {no}")))
        }
    }

    /// Refused as `sx:prim:<type>:<sub>`.
    fn no(&self, sub: &str, msg: &str) -> LErr {
        let key = format!("{}:{sub}", self.key);
        decline(key, format!("{}: {msg} is not supported", self.what))
    }

    fn done(&self) -> Result<(), LErr> {
        match self.list.first() {
            None => Ok(()),
            Some((k, _)) => Err(self.no(k, &format!("{}=", k.to_uppercase()))),
        }
    }
}

/// `user = [a, b]` and `user [a b]` as one word, `user=[a,b]`.
fn lists(text: &str) -> String {
    let mut parts = text.split('[');
    let mut out = parts.next().unwrap_or("").to_string();
    for p in parts {
        let (list, rest) = p.split_once(']').unwrap_or((p, ""));
        let words: Vec<&str> = (list.split([',', ' ', '\t']).filter(|w| !w.is_empty())).collect();
        out.truncate(out.trim_end_matches([' ', '\t', '=']).len());
        out += &format!("=[{}] {rest}", words.join(","));
    }
    out
}

/// The model types of [`Elab::simplis`].
fn is_part(ty: &str) -> bool {
    const TYPES: &str = " vcsw icsw vcqpos vcqneg icqpos icqneg vpwlr ipwlr pwlc pwll ";
    TYPES.contains(&format!(" {ty} ")) || logic(ty).is_some() || product(ty).is_some()
}

impl Elab<'_> {
    /// Reads `card` of a SIMetrix file as a SIMPLIS primitive (`None`: done), or gives the text
    /// that the ordinary reader takes.
    pub(super) fn simplis(&mut self, card: &ElemCard, env: usize) -> Result<Option<String>, LErr> {
        if card.text.starts_with('.') {
            return Ok(None); // `.init`, read by `simplis_init`
        }
        let plain = self.cache.tokens(&card.text);
        let name = format!("{}{}", self.envs[env].prefix, plain[0].to_lowercase());
        let mut toks = plain.to_vec();
        let is_model = |t: &String| kv(t).is_some_and(|(k, _)| k.eq_ignore_ascii_case("model"));
        if let Some(i) = toks.iter().position(is_model) {
            // `MODEL=name` is the word `name` after the nodes, wherever the parameters stand
            let model = toks.remove(i);
            let (_, model) = kv(&model).unwrap_or_default();
            let (mut words, keys): (Vec<_>, Vec<_>) =
                toks.into_iter().partition(|t| kv(t).is_none());
            words.push(model.trim().to_string());
            words.extend(keys);
            toks = words;
        }
        let (toks, loc) = (&toks[..], card.loc);
        let mut p = Part {
            toks,
            env,
            loc,
            name,
        };
        let word = |i: usize| toks.get(i).map(|t| t.to_ascii_lowercase());
        let letter = card.text.chars().next().unwrap_or(' ').to_ascii_lowercase();
        let at = toks.iter().position(|t| kv(t).is_some());
        let at = at.unwrap_or(toks.len()).saturating_sub(1);
        match letter {
            'l' | 'c' | 'r' | 'b' | 's' | 'q' | 'd' if at >= 3 => {
                if let Some((ty, model)) = self.simplis_model(env, &toks[at], &toks[0], is_part)? {
                    let fits = match ty.as_str() {
                        "vpwlr" | "ipwlr" => 'r',
                        "pwlc" => 'c',
                        "pwll" => 'l',
                        "vcsw" | "icsw" => 's',
                        t if t.contains("cq") => 'q',
                        t if logic(t).is_some() => 'd',
                        _ => 'b',
                    };
                    if letter != fits {
                        return Err(model.bad(&format!("a {ty} model does not fit this element")));
                    }
                    match letter {
                        'b' => self.simplis_product(&p, at, &ty, model)?,
                        's' | 'q' => self.simplis_switch(&p, at, &ty, model)?,
                        'd' => self.simplis_logic(&p, at, &ty, model)?,
                        _ => self.simplis_lines(&p, at, &ty, model)?,
                    }
                    return Ok(None);
                }
            }
            _ => {}
        }
        let toks = &plain[..];
        p.toks = toks;
        match letter {
            // the current of any element controls; a part with a branch of its own stays F or H
            'f' | 'h' if toks.len() == 5 && !toks[3].to_ascii_lowercase().starts_with(BRANCH) => {
                let sense = toks[3].trim_start_matches('!');
                if kv(sense).is_some() || sense.starts_with('(') || sense == "0" {
                    return Ok(Some(card.text.clone()));
                }
                let gain = self.eval_num(&toks[4], env)?;
                let x = self.current_ref(env, sense, loc, None);
                let e = self.math(Op::Mul, x, gain);
                let kind = match letter {
                    'f' => InstKind::BehavioralI,
                    _ => InstKind::BehavioralV,
                };
                let nodes = vec![self.term(env, &toks[1]), self.term(env, &toks[2])];
                let i = self.behavioral(&p.name, kind, nodes, e, loc);
                self.push(i)?;
                return Ok(None);
            }
            'l' | 'c' => return Ok(Some(self.simplis_lc(&p, letter))),
            'v' | 'i' => {
                if let Some(kind) = word(3)
                    && SOURCES.contains(&kind.as_str())
                    && toks.len() > 4
                    && kv(&toks[4]).is_some()
                {
                    self.simplis_source(&p, letter, &kind)?;
                    return Ok(None);
                }
            }
            'r' if self.simplis_joint(toks, env) => return Ok(None),
            'a' if (toks.iter().filter_map(|t| kv(t)))
                .any(|(k, _)| k.eq_ignore_ascii_case("model")) =>
            {
                self.simplis_digital(&p)?;
                return Ok(None);
            }
            'a' if self.simplis_events(&p)? => return Ok(None),
            't' if word(1).is_some_and(|t| t.starts_with("n_wind")) => {
                let msg = format!("{}: ideal transformer !T is not supported", toks[0]);
                return Err(decline("sx:prim:transformer", msg));
            }
            'm' if word(0).is_some_and(|t| t.starts_with("m-")) => {
                let msg = format!("{}: mutual inductance in henry: use K", toks[0]);
                return Err(decline("sx:prim:mutual", msg));
            }
            _ => {}
        }
        Ok(Some(card.text.clone()))
    }

    /// The `.INIT` cards of one instance of a body. The enclosing circuit is read before its
    /// subcircuits, so its value stays.
    pub(super) fn simplis_init(&mut self, cards: &[ElemCard], env: usize) {
        self.simplis_joins(cards, env);
        for card in cards {
            if card.dialect != Dialect::Simetrix || !card.text.starts_with('.') {
                continue;
            }
            for t in split_tokens(&card.text).iter().skip(1) {
                if let Err(e) = self.simplis_init_item(t, env, card.loc) {
                    self.report(e, Some(card.loc));
                }
            }
        }
    }

    /// `V(X1.C1)=5`, `I(L1)=1`, `V(B1:IC)=0`, `Q1=OPEN`, `!R1=3`, `!D9=1`.
    fn simplis_init_item(&mut self, t: &str, env: usize, loc: SrcLoc) -> Result<(), LErr> {
        let bad = || err("sx:dot:init", format!(".INIT: {t} is not understood"));
        let (what, v) = t.split_once('=').ok_or_else(bad)?;
        let what = what.trim().to_ascii_lowercase();
        let (part, text) = match what.strip_suffix(')') {
            Some(w) => {
                let part = w.strip_prefix("v(").or(w.strip_prefix("i("));
                let part = part.ok_or_else(bad)?.trim();
                let last = part.rsplit('.').next().unwrap_or(part);
                // the voltage of a capacitor, or the output (`:IC`) of a multiplier
                let kind = if part.ends_with(":ic") { 'b' } else { 'c' };
                let is_v = last.trim_start_matches('!').starts_with(kind);
                if is_v != w.starts_with('v') {
                    return Err(bad());
                }
                (
                    part.trim_end_matches(":ic"),
                    format!("{:e}", self.eval_num(v, env)?),
                )
            }
            None => (what.as_str(), v.trim().to_string()),
        };
        if part.is_empty() || text.is_empty() {
            return Err(bad());
        }
        let name = format!("{}{}", self.envs[env].prefix, part.replace('!', ""));
        self.sx_init.entry(name).or_insert(Start {
            text,
            used: false,
            loc,
        });
        Ok(())
    }

    pub(super) fn simplis_init_unused(&mut self) {
        for (name, s) in std::mem::take(&mut self.sx_init) {
            if !s.used {
                self.diags.push(
                    Severity::Warning,
                    "sx:dot:init:unused",
                    Some(s.loc),
                    format!(".INIT: no part {name} that takes a start value"),
                );
            }
        }
    }

    /// The start value of a part: `.INIT` before `IC=`.
    fn simplis_start(&mut self, name: &str, ic: Option<String>) -> Option<String> {
        match self.sx_init.get_mut(name) {
            Some(s) => {
                s.used = true;
                Some(s.text.clone())
            }
            None => ic,
        }
    }

    /// L and C: the start value of `.INIT`, and an inductor without LTspice's hidden series
    /// resistance and damping.
    fn simplis_lc(&mut self, p: &Part, letter: char) -> String {
        let is = |t: &str, k: &str| kv(t).is_some_and(|(n, _)| n.eq_ignore_ascii_case(k));
        let mut toks = p.toks.to_vec();
        if let Some(v) = self.simplis_start(&p.name, None) {
            // (also when the part says ICMODE=0, IC= only with `uic`)
            toks.retain(|t| !is(t, "ic") && !is(t, "icmode"));
            toks.push(format!("IC={v}"));
        }
        if letter == 'l' && !toks.iter().any(|t| is(t, "flux") || is(t, "hc")) {
            for k in ["Rser", "Rpar"] {
                if !toks.iter().any(|t| is(t, k)) {
                    toks.push(format!("{k}=0"));
                }
            }
        }
        toks.join(" ")
    }

    /// The SIMPLIS model `name` seen from `env`: its type and parameters. `None`: no such model, or
    /// one whose type does not fit.
    fn simplis_model(
        &mut self,
        env: usize,
        name: &str,
        part: &str,
        fits: impl Fn(&str) -> bool,
    ) -> Result<Option<(String, Keys)>, LErr> {
        let lib = self.lib;
        let low = name.to_lowercase();
        let mut cur = Some(env);
        while let Some(e) = cur {
            let Some(&d) = self.own_models(e, &low).and_then(|d| d.last()) else {
                cur = self.envs[e].parent;
                continue;
            };
            let md = &lib.models[d];
            let empty = std::collections::HashMap::new();
            let sc = sx::Scope {
                local: self.envs[e].sx.as_ref().unwrap_or(&empty),
                options: &[],
            };
            // values and words that the preprocessor of the defining instance sets
            let mut ty = sx::substitute(&md.type_name, &sc).0.to_lowercase();
            let mut body = split_tokens(&lists(&sx::substitute(&md.body, &sc).0));
            if ty == "digital1" && !body.is_empty() {
                // `.MODEL m DIGITAL1 D_AND ..`
                ty = body.remove(0).to_lowercase();
            }
            if !fits(&ty) {
                return Ok(None);
            }
            let what = format!("{part}: model {name}");
            let keys = Keys::new(what, &ty, e, &body)?;
            return Ok(Some((ty, keys)));
        }
        Ok(None)
    }

    /// The number of parameter `key`, which has to be given and finite.
    fn simplis_num(&mut self, k: &mut Keys, key: &str) -> Result<f64, LErr> {
        let v = k.take(key).ok_or_else(|| k.missing(key))?;
        let x = self.eval_num(&v, k.env)?;
        if x.is_finite() {
            Ok(x)
        } else {
            Err(k.bad(&format!("{}= is not a finite number", key.to_uppercase())))
        }
    }

    fn simplis_nums<const N: usize>(
        &mut self,
        k: &mut Keys,
        names: [&str; N],
    ) -> Result<[f64; N], LErr> {
        let mut out = [0.0; N];
        for (x, name) in out.iter_mut().zip(names) {
            *x = self.simplis_num(k, name)?;
        }
        Ok(out)
    }

    /// `DELAY=` of a model (0 when not given): every change comes out that much later. Another
    /// kind of delay is refused, unless there is none.
    fn simplis_transport(&mut self, m: &mut Keys) -> Result<f64, LErr> {
        let delay = match m.list.iter().any(|(k, _)| k == "delay") {
            true => self.simplis_num(m, "delay")?,
            false => 0.0,
        };
        for (key, want) in [("delay_type", "transport"), ("always_delay", "yes")] {
            let other = (m.take(key))
                .filter(|v| delay != 0.0 && !v.trim_matches('\'').eq_ignore_ascii_case(want));
            if let Some(v) = other {
                return Err(m.no(key, &format!("{}={v}", key.to_uppercase())));
            }
        }
        Ok(delay)
    }

    /// `S n+ n- nc+ nc- model IC=` and the `Q` transistor switch of LEVEL 1 as an SW switch: closed
    /// from TH + HYSTWD/2 on, open from TH - HYSTWD/2 on (LOGIC=NEG: the other way round). `Q`:
    /// closed RSAT in series with VSAT, open ROFF. With a current-controlled model the control is
    /// the current of the named part.
    fn simplis_switch(&mut self, p: &Part, at: usize, ty: &str, mut m: Keys) -> Result<(), LErr> {
        let Part { toks, env, loc, .. } = *p;
        let part = &toks[0];
        let is_q = ty.contains('q');
        let by_current = ty.starts_with('i');
        if at != if by_current { 4 } else { 5 } {
            return Err(m.no("control", "control by one part (V) or two nodes (I)"));
        }
        let mut inst_keys = Keys::new(part.clone(), ty, env, &toks[at + 1..])?;
        let ic = inst_keys.take("ic");
        // netlist spelling of the control: N = between nodes, two of them
        let nodes = [("cntl_var_type", "n"), ("num_cntl_items", "2")];
        for (key, want) in nodes.into_iter().filter(|_| !by_current) {
            if let Some(v) = inst_keys
                .take(key)
                .filter(|v| !v.eq_ignore_ascii_case(want))
            {
                return Err(inst_keys.no(key, &format!("{}={v}", key.to_uppercase())));
            }
        }
        inst_keys.done()?;
        inst_keys.list.extend(
            self.simplis_start(&p.name, ic)
                .map(|v| ("ic".to_string(), v)),
        );
        let closed = inst_keys.word("ic", "CLOSE", "OPEN")?.unwrap_or(false);
        let (mut vsat, mut gain) = (0.0, None);
        if is_q {
            vsat = self.simplis_num(&mut m, "vsat")?;
            let level = self.simplis_num(&mut m, "level")?;
            if level == 2.0 {
                gain = Some(self.simplis_num(&mut m, "gain")?);
            } else if level == 1.0 {
                let _ = m.take("gain"); // without effect
            } else {
                return Err(m.no("level", &format!("LEVEL={level}")));
            }
            // LEVEL=1 does not restrict the direction of the current, LEVEL=2 blocks one
            let same = match m.word("iflow", "BIDIR", "UNIDIR")? {
                None => true,
                Some(both) => both == gain.is_none() && (!both || vsat == 0.0),
            };
            if !same {
                let msg = "this IFLOW= with this LEVEL= and VSAT=";
                return Err(m.no("iflow", msg));
            }
        }
        if self.simplis_transport(&mut m)? != 0.0 {
            return Err(m.no("delay", "DELAY= of a switch other than 0"));
        }
        let names = [if is_q { "rsat" } else { "ron" }, "roff", "th", "hystwd"];
        let [ron, roff, th, hyst] = self.simplis_nums(&mut m, names)?;
        let pos = m
            .word("logic", "POS", "NEG")?
            .ok_or_else(|| m.missing("logic"))?;
        m.done()?;
        if !(ron > 0.0 && roff > 0.0 && hyst >= 0.0) {
            return Err(m.bad("the resistances have to be positive and HYSTWD not negative"));
        }
        self.diags.feature(format!("sx:prim:{ty}"));
        let terms: Vec<u32> = toks[1..at].iter().map(|n| self.term(env, n)).collect();
        let (cp, cn) = if by_current {
            let e = self.current_ref(env, toks[3].trim_start_matches('!'), loc, None);
            let sense = format!("{}#ctl", p.name);
            let n = self.internal(&sense);
            let mut b = self.behavioral(&sense, InstKind::BehavioralV, vec![n, 0], e, loc);
            b.flags.synthetic = true;
            self.push(b)?;
            (n, 0)
        } else {
            (terms[2], terms[3])
        };
        let (cp, cn, vt) = if pos { (cp, cn, th) } else { (cn, cp, -th) };
        if let Some(gain) = gain {
            if gain <= 0.0 {
                return Err(m.bad("GAIN has to be positive"));
            }
            return self.simplis_transistor(
                p,
                ty.ends_with("neg"),
                [terms[0], terms[1], cp, cn],
                [ron, roff, vsat, gain, vt, 0.5 * hyst],
                closed,
            );
        }
        let mut params = vec![
            num("ron", ron),
            num("roff", roff),
            num("vt", vt),
            num("vh", 0.5 * hyst),
        ];
        if vsat != 0.0 {
            params.push(num("vser", vsat));
        }
        let model = self.models.len() as fs_ir::ModelId;
        self.models.push(Model {
            name: format!("{}#{ty}", p.name),
            type_name: "sw".into(),
            params,
            loc: Some(loc),
        });
        // I() of our switch runs from its second to its first node: turned round, it is that of S
        let nodes = vec![terms[1], terms[0], cp, cn];
        let mut i = self.inst(p.name.clone(), InstKind::LtSwitch, nodes, loc);
        i.model = Some(model);
        if closed {
            i.params.push(num("#ic", 1.0));
        }
        if vsat != 0.0 {
            i.params.push(num("#vopen", 1.0));
        }
        self.push(i)?;
        Ok(())
    }

    /// `Q` of LEVEL 2: ROFF, and when closed beside it the current GAIN (control - opening
    /// threshold), at most what RSAT in series with VSAT takes, and none backwards. A buffer with
    /// 0 V and 1 V at its output says whether the part is closed.
    fn simplis_transistor(
        &mut self,
        p: &Part,
        neg: bool,
        [a, b, cp, cn]: [u32; 4],
        [ron, roff, vsat, gain, vt, half]: [f64; 6],
        closed: bool,
    ) -> Result<(), LErr> {
        let bit = self.internal(&format!("{}#bit", p.name));
        self.synth(
            &p.name,
            "rbit",
            InstKind::Resistor,
            bit,
            0,
            Value::Num(1.0),
            p.loc,
        )?;
        let name = format!("{}#logic", p.name);
        let mut i = self.inst(name, InstKind::SxLogic, vec![bit, 0, cp, cn], p.loc);
        i.flags.synthetic = true;
        i.params.push(Param {
            key: "type".into(),
            value: Value::Str("buf".into()),
        });
        i.params.extend([
            num("outputs", 1.0),
            num("th", vt),
            num("hystwd", 2.0 * half),
            num("voh", 1.0),
            num("rout", 1.0),
            num("ic", f64::from(u8::from(closed))),
            num("diff", 1.0),
        ]);
        self.push(i)?;
        let (v, vsat) = if neg {
            (self.volts(b, a), -vsat)
        } else {
            (self.volts(a, b), vsat)
        };
        let zero = self.pool.konst(0.0);
        let leak = self.math(Op::Div, v, roff);
        let line = self.math(Op::Sub, v, vsat);
        let line = self.math(Op::Div, line, ron);
        let line = self.pool.op(Op::Sub, vec![line, leak], true);
        let drive = self.volts(cp, cn);
        let drive = self.math(Op::Sub, drive, vt - half);
        let drive = self.math(Op::Mul, drive, gain);
        let bit = self.volts(bit, 0);
        let drive = self.pool.op(Op::Mul, vec![drive, bit], true);
        let on = self.pool.op(Op::Min, vec![line, drive], true);
        let on = self.pool.op(Op::Max, vec![on, zero], true);
        let mut e = self.pool.op(Op::Add, vec![leak, on], true);
        if neg {
            e = self.pool.op(Op::Neg, vec![e], true);
        }
        let i = self.behavioral(&p.name, InstKind::BehavioralI, vec![a, b], e, p.loc);
        self.push(i)?;
        Ok(())
    }

    /// The voltage from node `a` to node `b`.
    fn volts(&mut self, a: u32, b: u32) -> ExprId {
        let [a, b] = [a, b].map(|n| match n {
            0 => self.pool.konst(0.0),
            n => self.pool.leaf(Leaf::V(n)),
        });
        self.pool.op(Op::Sub, vec![a, b], true)
    }

    fn math(&mut self, op: Op, x: ExprId, c: f64) -> ExprId {
        let c = self.pool.konst(c);
        self.pool.op(op, vec![x, c], true)
    }

    /// `!R n+ n- model IC=segment`, `!C` and `!L` with `IC=` value: straight lines through the
    /// points of the model, the first and the last one without end. VPWLR: current of the voltage,
    /// IPWLR: voltage of the current, PWLC: charge of the voltage, PWLL: flux of the current.
    fn simplis_lines(&mut self, p: &Part, at: usize, ty: &str, mut m: Keys) -> Result<(), LErr> {
        let Part { toks, env, loc, .. } = *p;
        if at != 3 {
            return Err(m.bad("two nodes are needed"));
        }
        let mut pts = self.simplis_points(&mut m)?;
        m.done()?;
        if ty == "ipwlr" {
            pts.iter_mut().for_each(|q| *q = (q.1, q.0));
        }
        let n = pts.len() - 1;
        let rises = |i: usize| pts[i - 1].1 < pts[i].1;
        let ends = ty.ends_with('r'); // a resistor may fall in between
        if n < 2
            || pts.windows(2).any(|w| w[0].0 >= w[1].0)
            || !(1..=n).all(|i| rises(i) || (ends && i > 1 && i < n))
        {
            return Err(m.bad(match ty {
                "vpwlr" => "X has to ascend, and Y in the first and the last of 2 or more segments",
                "ipwlr" => "Y has to ascend, and X in the first and the last of 2 or more segments",
                _ => "X and Y have to ascend over 2 or more segments",
            }));
        }
        let mut k = Keys::new(toks[0].clone(), ty, env, &toks[4..])?;
        let ic = k.take("ic");
        k.done()?;
        let ic = match self.simplis_start(&p.name, ic) {
            Some(v) => Some(self.eval_num(&v, env)?),
            None => None,
        };
        self.diags.feature(format!("sx:prim:{ty}"));
        let (a, b) = (self.term(env, &toks[1]), self.term(env, &toks[2]));
        let (kind, key, x) = match ty {
            "vpwlr" => (InstKind::BehavioralI, "i", self.volts(a, b)),
            "ipwlr" => {
                let own = toks[0].trim_start_matches('!');
                let own = self.current_ref(env, own, loc, None);
                (InstKind::BehavioralV, "v", own)
            }
            "pwlc" => (InstKind::ChargeCap, "q", self.pool.leaf(Leaf::X)),
            _ => (InstKind::FluxInductor, "flux", self.pool.leaf(Leaf::X)),
        };
        let slope = |i: usize| (pts[i].1 - pts[i - 1].1) / (pts[i].0 - pts[i - 1].0);
        let mut e = self.pool.konst(pts[1].1);
        if n > 2 {
            let mut args = vec![x];
            for q in &pts[1..n] {
                args.extend([self.pool.konst(q.0), self.pool.konst(q.1)]);
            }
            e = self.pool.op(Op::Table, args, true);
        }
        for (op, from, slope) in [
            (Op::Min, pts[1].0, slope(1)),
            (Op::Max, pts[n - 1].0, slope(n)),
        ] {
            let d = self.math(Op::Sub, x, from);
            let d = self.math(op, d, 0.0);
            let d = self.math(Op::Mul, d, slope);
            e = self.pool.op(Op::Add, vec![e, d], true);
        }
        let value = match key {
            "q" => self.scaled('c', Value::Expr(e))?,
            "flux" => self.scaled('l', Value::Expr(e))?,
            _ => Value::Expr(e),
        };
        let mut i = self.inst(p.name.clone(), kind, vec![a, b], loc);
        i.params.push(Param {
            key: key.into(),
            value,
        });
        match (ty, ic) {
            // the segment is a suggestion: the circuit decides
            ("vpwlr" | "ipwlr", Some(s)) if s.fract() != 0.0 || !(1.0..=n as f64).contains(&s) => {
                return Err(k.bad(&format!("IC= has to be a segment, 1 to {n}")));
            }
            ("pwll", Some(ic)) => i.params.push(num("ic", ic)),
            // a capacitor of no weight beside it sets the start voltage
            ("pwlc", Some(ic)) => {
                let c = 1e-9 * (1..=n).map(slope).fold(f64::INFINITY, fs_spec::fmin);
                let mut s = self.inst(
                    format!("{}#ic", p.name),
                    InstKind::Capacitor,
                    vec![a, b],
                    loc,
                );
                s.flags.synthetic = true;
                s.params.extend([num("value", c), num("ic", ic)]);
                self.push(s)?;
            }
            _ => {}
        }
        self.push(i)?;
        Ok(())
    }

    /// `B in ... HLIM REF OUT model IC=`: GAIN times the product of the numerator inputs over that
    /// of the denominator inputs, each to its exponent, between VOL and the lower one of VOH and
    /// V(HLIM), then a low-pass of one pole and ROUT.
    fn simplis_product(&mut self, p: &Part, at: usize, ty: &str, mut m: Keys) -> Result<(), LErr> {
        let Part { toks, env, loc, .. } = *p;
        let Some((over, under)) = product(ty) else {
            return Err(m.bad("not a multiplier model"));
        };
        if at != over + under + 4 {
            let msg = format!("{} inputs, HLIM, REF and OUT are needed", over + under);
            return Err(m.bad(&msg));
        }
        let names = ["gain", "vol", "voh", "rin", "rout", "lowpass_freq"];
        let [gain, vol, voh, rin, rout, freq] = self.simplis_nums(&mut m, names)?;
        if !(rin > 0.0 && rout > 0.0 && freq > 0.0 && vol >= 0.0 && voh > vol) {
            return Err(m.bad("RIN, ROUT, LOWPASS_FREQ > 0 and VOH > VOL >= 0 are needed"));
        }
        let nodes: Vec<u32> = toks[1..at].iter().map(|n| self.term(env, n)).collect();
        let [.., hlim, refn, out] = nodes[..] else {
            return Err(m.bad("too few nodes"));
        };
        let square = ty.ends_with("square"); // (A - 1) B / C^2
        let zero = self.pool.konst(0.0);
        let one = self.pool.konst(1.0);
        let (mut top, mut den) = (self.pool.konst(gain), one);
        let mut least = None; // of the inputs whose root is taken
        for (i, &node) in nodes.iter().enumerate().take(over + under) {
            let mut v = self.volts(node, refn);
            let exp = match (square, i) {
                (true, 0) => {
                    v = self.pool.op(Op::Sub, vec![v, one], true);
                    1.0
                }
                (true, 2) => 2.0,
                _ if square || ty == "multiplier" => 1.0,
                _ if i < over => self.simplis_num(&mut m, &format!("n{}_exp", i + 1))?,
                _ => self.simplis_num(&mut m, &format!("d{}_exp", i + 1 - over))?,
            };
            if !(0.5..=3.0).contains(&exp) || (2.0 * exp).fract() != 0.0 {
                return Err(m.bad("an exponent has to be 0.5, 1, 1.5, 2, 2.5 or 3"));
            }
            let mut f = vec![v; exp as usize];
            if exp.fract() != 0.0 {
                let pos = self.pool.op(Op::Max, vec![v, zero], true);
                f.push(self.pool.op(Op::Sqrt, vec![pos], true));
                least = Some(match least {
                    None => v,
                    Some(l) => self.pool.op(Op::Min, vec![l, v], true),
                });
            }
            let to = if i < over { &mut top } else { &mut den };
            for f in f {
                *to = self.pool.op(Op::Mul, vec![*to, f], true);
            }
        }
        m.done()?;
        let mut k = Keys::new(toks[0].clone(), ty, env, &toks[at + 1..])?;
        let ic = k.take("ic");
        k.done()?;
        let mut y = top;
        if under > 0 {
            let tiny = self.pool.konst(1e-30);
            let size = self.pool.op(Op::Abs, vec![den], true);
            let small = self.pool.op(Op::Lt, vec![size, tiny], true);
            let den = self.pool.op(Op::If, vec![small, tiny, den], true);
            y = self.pool.op(Op::Div, vec![y, den], true);
        }
        if let Some(least) = least {
            let below = self.pool.op(Op::Lt, vec![least, zero], true);
            y = self.pool.op(Op::If, vec![below, zero, y], true);
        }
        let high = self.volts(hlim, refn);
        y = self.math(Op::Min, y, voh);
        y = self.pool.op(Op::Min, vec![y, high], true);
        y = self.math(Op::Max, y, vol);
        self.diags.feature(format!("sx:prim:{ty}"));
        for (i, &n) in nodes.iter().enumerate().filter(|(_, n)| **n != refn) {
            let r = Value::Num(if i + 1 == nodes.len() { rout } else { rin });
            let role = format!("r{}", i + 1);
            self.synth(&p.name, &role, InstKind::Resistor, n, refn, r, loc)?;
        }
        // the low-pass: the product as a current into 1 kOhm and C
        let f = self.internal(&format!("{}#lowpass", p.name));
        let e = self.math(Op::Mul, y, 1e-3);
        let name = format!("{}#product", p.name);
        let mut i = self.behavioral(&name, InstKind::BehavioralI, vec![refn, f], e, loc);
        i.flags.synthetic = true;
        self.push(i)?;
        self.synth(
            &p.name,
            "rf",
            InstKind::Resistor,
            f,
            refn,
            Value::Num(1e3),
            loc,
        )?;
        let mut c = self.inst(
            format!("{}#cf", p.name),
            InstKind::Capacitor,
            vec![f, refn],
            loc,
        );
        c.flags.synthetic = true;
        c.params
            .push(num("value", 1e-3 / (std::f64::consts::TAU * freq)));
        if let Some(ic) = self.simplis_start(&p.name, ic) {
            c.params.push(num("ic", self.eval_num(&ic, env)?));
        }
        self.push(c)?;
        let e = self.volts(f, refn);
        let e = self.math(Op::Div, e, rout);
        let i = self.behavioral(&p.name, InstKind::BehavioralI, vec![refn, out], e, loc);
        self.push(i)?;
        Ok(())
    }

    /// `!D out ... ref in ... model IC=0|1`: the logic part, RIN from every input and ROUT from
    /// every output to the reference.
    fn simplis_logic(&mut self, p: &Part, at: usize, ty: &str, mut m: Keys) -> Result<(), LErr> {
        let Part { toks, env, loc, .. } = *p;
        let Some((func, nin, nout)) = logic(ty) else {
            return Err(m.bad("not a logic model"));
        };
        if at != nin + nout + 2 {
            let msg = format!("{nout} outputs, the reference and {nin} inputs are needed");
            return Err(m.bad(&msg));
        }
        let mut k = Keys::new(toks[0].clone(), ty, env, &toks[at + 1..])?;
        let ic = k.take("ic");
        k.done()?;
        let ic = self.simplis_start(&p.name, ic).unwrap_or("0".into());
        let ic = self.eval_num(&ic, env)?;
        if ic != 0.0 && ic != 1.0 {
            return Err(k.bad("IC= has to be 0 or 1"));
        }
        let names = ["vol", "voh", "rin", "rout", "hystwd"];
        let [vol, voh, rin, rout, hyst] = self.simplis_nums(&mut m, names)?;
        let diff = ty == "comp";
        let th = if diff {
            0.0
        } else {
            self.simplis_num(&mut m, "th")?
        };
        // the inverter and the comparator have no negative logic
        let pos = m.word("logic", "POS", "NEG")?;
        let pos = match pos {
            None if !diff && ty != "inv" => return Err(m.missing("logic")),
            Some(false) if diff || ty == "inv" => return Err(m.no("logic", "LOGIC=NEG")),
            v => v.unwrap_or(true),
        };
        let level = match func {
            "latch" => Some(("enable_level", "1", "0")),
            f if f.starts_with("clk") => Some(("trig_cond", "0_TO_1", "1_TO_0")),
            _ => None,
        };
        let high = match level {
            Some((key, yes, no)) => (m.word(key, yes, no)?).ok_or_else(|| m.missing(key))?,
            None => true,
        };
        let delay = self.simplis_transport(&mut m)?;
        m.done()?;
        if !(rin > 0.0 && rout > 0.0 && hyst >= 0.0 && delay >= 0.0 && voh > vol) {
            return Err(m.bad("RIN and ROUT > 0, HYSTWD and DELAY >= 0 and VOH > VOL are needed"));
        }
        self.diags.feature(format!("sx:prim:{func}"));
        let nodes: Vec<u32> = toks[1..at].iter().map(|n| self.term(env, n)).collect();
        for (i, &n) in nodes.iter().enumerate().filter(|(i, _)| *i != nout) {
            let r = Value::Num(if i < nout { rout } else { rin });
            let role = format!("r{}", i + 1);
            self.synth(&p.name, &role, InstKind::Resistor, n, nodes[nout], r, loc)?;
        }
        let mut i = self.inst(p.name.clone(), InstKind::SxLogic, nodes, loc);
        let mut put = |key: &'static str, value: Value| {
            i.params.push(Param {
                key: key.into(),
                value,
            });
        };
        put("type", Value::Str(func.into()));
        for (key, v) in [
            ("outputs", nout as f64),
            ("th", th),
            ("hystwd", hyst),
            ("vol", vol),
            ("voh", voh),
            ("rout", rout),
            ("ic", ic),
            ("delay", delay),
            ("neg", f64::from(u8::from(!pos))),
            ("low", f64::from(u8::from(!high))),
            ("diff", f64::from(u8::from(diff))),
        ] {
            put(key, Value::Num(v));
        }
        self.push(i)?;
        Ok(())
    }

    /// `V n+ n- SAW V1=.. V2=.. ...` and the other source kinds with named parameters.
    fn simplis_source(&mut self, p: &Part, letter: char, kind: &str) -> Result<(), LErr> {
        let Part { toks, env, loc, .. } = *p;
        let what = format!("{}: {}", toks[0], kind.to_uppercase());
        let mut k = Keys::new(what, kind, env, &toks[4..])?;
        let idle = k.word("idle_in_pop", "YES", "NO")?.unwrap_or(false);
        let mut second = None;
        let wave = match kind {
            "sin" | "cos" => self.simplis_sine(&mut k, kind == "cos")?,
            "exp" => {
                let (a, b) = self.simplis_exp(&mut k)?;
                second = b;
                a
            }
            "pwl" => self.simplis_pwl(&mut k)?,
            _ => self.simplis_periodic(&mut k, kind)?,
        };
        k.done()?;
        self.diags.feature(format!("sx:prim:{kind}"));
        let name = p.name.clone();
        let (a, b) = (self.term(env, &toks[1]), self.term(env, &toks[2]));
        let inst_kind = match letter {
            'v' => InstKind::Vsource,
            _ => InstKind::Isource,
        };
        let mut end = b;
        if let Some(w) = second {
            // the second part of the waveform: in series (V) or in parallel (I)
            let role = format!("{name}#2");
            let from = if letter == 'v' {
                end = self.internal(&format!("{name}#n1"));
                end
            } else {
                a
            };
            let mut i = self.inst(role, inst_kind, vec![from, b], loc);
            i.source = Some(w);
            i.flags.synthetic = true;
            i.flags.idle_in_pop = idle;
            self.push(i)?;
        }
        let mut i = self.inst(name, inst_kind, vec![a, end], loc);
        i.source = Some(wave);
        i.flags.idle_in_pop = idle;
        self.push(i)?;
        Ok(())
    }

    /// The delay and whether the source runs already at t = 0 (`OFF_UNTIL_DELAY=NO`, or no
    /// positive delay).
    fn simplis_delay(&mut self, k: &mut Keys, key: &str) -> Result<(f64, bool), LErr> {
        let delay = self.simplis_num(k, key)?;
        let off = k.word("off_until_delay", "YES", "NO")?;
        let off = off.ok_or_else(|| k.missing("off_until_delay"))?;
        Ok((delay, !off || delay <= 0.0))
    }

    /// SAW, TRI, SQU, PUL as a PULSE. With `d` the start of a period at or before t = 0:
    /// SQU and PUL begin with the level they have just after t = 0, SAW and TRI on their ramp.
    fn simplis_periodic(&mut self, k: &mut Keys, kind: &str) -> Result<Source, LErr> {
        let [v1, v2, freq] = self.simplis_nums(k, ["v1", "v2", "freq"])?;
        let per = 1.0 / freq;
        let edge = fs_spec::fmin(EDGE, 1e-6 * per);
        if kind == "pul" && k.list.iter().any(|(k, _)| k == "pwidth") {
            return self.simplis_pulse(k, [v1, v2, per, edge]);
        }
        let ratio = match kind {
            "tri" | "pul" => self.simplis_num(k, "dratio")?,
            _ => 0.5,
        };
        let (delay, runs) = self.simplis_delay(k, "delay")?;
        let high = ratio * per;
        if !(freq > 0.0 && per.is_finite() && high > edge && per - high > edge) {
            return Err(k.bad("FREQ has to be positive and DRATIO between 0 and 1"));
        }
        let d = if runs { in_period(delay, per) } else { delay };
        let mut args = match kind {
            "saw" => {
                let top = v1 + (v2 - v1) * ((per - edge) / per);
                vec![v1, top, d, per - edge, edge, 0.0, per]
            }
            "tri" => vec![v1, v2, d, high, per - high, 0.0, per],
            // high at t = 0: the next edge is the fall
            _ if runs && high + d > 1e-9 * per => {
                vec![v2, v1, high + d, edge, edge, per - high - edge, per]
            }
            _ => {
                let td = if runs { per + d } else { d };
                vec![v1, v2, td, edge, edge, high - edge, per]
            }
        };
        if args[2] < 0.0 {
            args.extend([1e300, 1.0]); // no end; the negative delay as it is (`Waveform::pulse`)
        }
        Ok(wave(WaveKind::Pulse, args, vec![]))
    }

    /// `PUL` with `T_RISE T_FALL PWIDTH`; the width is the time at V2, without the edges.
    fn simplis_pulse(
        &mut self,
        k: &mut Keys,
        [v1, v2, per, edge]: [f64; 4],
    ) -> Result<Source, LErr> {
        let [rise, fall, width] = self.simplis_nums(k, ["t_rise", "t_fall", "pwidth"])?;
        let (delay, runs) = self.simplis_delay(k, "delay")?;
        let (r, f) = (fs_spec::fmax(rise, edge), fs_spec::fmax(fall, edge));
        let low = per - r - width - f;
        let whole = per > 0.0 && per.is_finite() && low >= -1e-9 * per;
        if !(whole && rise >= 0.0 && fall >= 0.0 && width > 0.0) {
            return Err(k.bad("T_RISE, PWIDTH and T_FALL have to fit into the period of FREQ"));
        }
        let low = fs_spec::fmax(low, 0.0);
        let d = if runs { in_period(delay, per) } else { delay };
        let (at, eps) = (-d, 1e-9 * per); // the place in the period at t = 0
        let mut args = if runs && at >= rise && at < r + width - eps {
            // at V2 at t = 0: the next edge is the fall
            vec![v2, v1, r + width - at, f, r, low, per]
        } else if runs && at >= r + width + fall - eps {
            vec![v1, v2, per - at, r, f, width, per]
        } else {
            vec![v1, v2, d, r, f, width, per]
        };
        if args[2] < 0.0 {
            args.extend([1e300, 1.0]); // as above
        }
        Ok(wave(WaveKind::Pulse, args, vec![]))
    }

    /// `VOFFSET + APEAK exp(-DAMP_COEF (t - TDELAY)) sin(2 pi FREQ (t - TDELAY))`, or cos.
    fn simplis_sine(&mut self, k: &mut Keys, cos: bool) -> Result<Source, LErr> {
        let names = ["voffset", "apeak", "freq", "damp_coef"];
        let [voff, peak, freq, damp] = self.simplis_nums(k, names)?;
        if freq <= 0.0 {
            return Err(k.bad("FREQ has to be positive"));
        }
        let (delay, runs) = if k.list.iter().any(|(k, _)| k == "pdelay") {
            let (deg, runs) = self.simplis_delay(k, "pdelay")?;
            (deg / (360.0 * freq), runs)
        } else {
            self.simplis_delay(k, "tdelay")?
        };
        let lead = if cos { 90.0 } else { 0.0 };
        if runs {
            let turns = freq * delay;
            let peak = peak * fs_libm::exp(damp * delay);
            let phase = lead - 360.0 * (turns - turns.floor());
            let args = vec![voff, peak, freq, 0.0, damp, phase];
            return Ok(wave(WaveKind::Sin, args, vec![]));
        }
        if cos {
            return Err(k.no("off_until_delay", "OFF_UNTIL_DELAY=YES with a delay"));
        }
        let args = vec![voff, peak, freq, delay, damp, 0.0];
        Ok(wave(WaveKind::Sin, args, vec![]))
    }

    /// `v2 + (v1 - v2) exp(-(t - r)/tr)` from r = DELAY_R on, `v1 + (s(f) - v1) exp(-(t - f)/tf)`
    /// from f = DELAY_F on. EXP falls by the whole `v2 - v1` instead of the `s(f) - v1` reached:
    /// the second wave, `a (exp(-(t - f)/tr) - exp(-(t - f)/tf))` with `a = (v2 - v1) exp(-(f - r)/tr)`,
    /// is the difference.
    fn simplis_exp(&mut self, k: &mut Keys) -> Result<(Source, Option<Source>), LErr> {
        let [v1, v2] = self.simplis_nums(k, ["v1", "v2"])?;
        let [r, f, tr, tf] = self.simplis_nums(k, ["delay_r", "delay_f", "tau_r", "tau_f"])?;
        if !(r >= 0.0 && f > r && tr >= 0.0 && tf >= 0.0) {
            return Err(k.bad("0 <= DELAY_R < DELAY_F and time constants >= 0 are needed"));
        }
        // a time constant of 0 is a jump
        let (tr, tf) = (fs_spec::fmax(tr, EDGE), fs_spec::fmax(tf, EDGE));
        let a = (v2 - v1) * fs_libm::exp(-(f - r) / tr);
        let second = (a != 0.0).then(|| wave(WaveKind::Exp, vec![0.0, a, f, tf, f, tr], vec![]));
        Ok((
            wave(WaveKind::Exp, vec![v1, v2, r, tr, f, tf], vec![]),
            second,
        ))
    }

    fn simplis_pwl(&mut self, k: &mut Keys) -> Result<Source, LErr> {
        let pts = self.simplis_points(k)?;
        if pts.windows(2).any(|p| p[1].0 < p[0].0) {
            return Err(k.bad("the times have to ascend"));
        }
        Ok(wave(WaveKind::Pwl, Vec::new(), pts))
    }

    /// `NSEG=k X0= Y0= ... Xk= Yk=`.
    fn simplis_points(&mut self, k: &mut Keys) -> Result<Vec<(f64, f64)>, LErr> {
        let n = self.simplis_num(k, "nseg")?;
        if !(n.fract() == 0.0 && (1.0..=255.0).contains(&n)) {
            return Err(k.bad("NSEG has to be a whole number up to 255"));
        }
        let mut pts = Vec::new();
        for i in 0..=n as usize {
            let x = self.simplis_num(k, &format!("x{i}"))?;
            pts.push((x, self.simplis_num(k, &format!("y{i}"))?));
        }
        Ok(pts)
    }
}

fn num(key: &'static str, v: f64) -> Param {
    Param {
        key: key.into(),
        value: Value::Num(v),
    }
}

/// The numbers of numerator and denominator inputs of a multiplier model type.
fn product(ty: &str) -> Option<(usize, usize)> {
    match ty {
        "multiplier" => return Some((2, 0)),
        "mult_then_div_by_square" => return Some((2, 1)),
        _ => {}
    }
    let (over, under) = ty.strip_prefix("mult")?.split_once("_div")?;
    let (over, under) = (over.parse().ok()?, under.parse().ok()?);
    (over < 10 && under < 10 && over + under > 0).then_some((over, under))
}

/// The function of a logic model type with its numbers of inputs and outputs.
fn logic(ty: &str) -> Option<(&'static str, usize, usize)> {
    Some(match ty {
        "inv" => ("inv", 1, 1),
        "comp" => ("buf", 2, 1),
        "xor" => ("xor", 2, 1),
        "srff" => ("srff", 2, 2),
        "clk_srff" => ("clksrff", 3, 2),
        "clk_jkff" => ("clkjkff", 3, 2),
        "clk_dff" => ("clkdff", 2, 2),
        "clk_tff" => ("clktff", 2, 2),
        "latch" => ("latch", 2, 1),
        _ => {
            let k = ty.strip_suffix(|c| matches!(c, '2'..='9'))?;
            let k = ["nand", "and", "nor", "or"].into_iter().find(|n| *n == k)?;
            (k, usize::from(ty.as_bytes()[ty.len() - 1] - b'0'), 1)
        }
    })
}

fn wave(kind: WaveKind, args: Vec<f64>, pwl: Vec<(f64, f64)>) -> Source {
    let w = Wave {
        kind,
        args,
        pwl,
        ncycles: None,
        pwl_repeat: None,
        samples: None,
    };
    Source {
        dc: None,
        ac: None,
        wave: Some(w),
    }
}
