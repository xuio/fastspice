//! `.scale PART.. [C=] [R=] [L=]`: factors on every C, R and L inside a subcircuit part,
//! for a model that is not to be edited. A value is multiplied after the model's own expressions
//! and goes on as 15-digit text ([`crate::vary`]): the bits of a model with that number typed in.

use fs_ir::InstKind::*;

use super::*;
use crate::vary::{glob, text15};

const LETTERS: [char; 3] = ['c', 'r', 'l'];

struct Card {
    loc: SrcLoc,
    /// The parts as written (lower case), and whether one was found.
    names: Vec<(String, bool)>,
    factors: [Option<f64>; 3],
    /// Parts scaled by this card, each with the number of values per letter.
    parts: Vec<(String, [usize; 3])>,
    /// It names a place that is left open in this run.
    open: bool,
}

/// The part being flattened.
struct Part {
    card: usize,
    path: String,
    n: [usize; 3],
    /// Its first instance.
    start: usize,
}

#[derive(Default)]
pub(super) struct State {
    cards: Vec<Card>,
    part: Option<Part>,
    /// The log names the parts at the first `.step` point only.
    quiet: bool,
}

fn bad(m: impl std::fmt::Display) -> LErr {
    err("fs:scale", format!(".scale: {m}"))
}

/// `A, B, C and 4 more`.
fn list(names: &[String]) -> String {
    let more = match names.len() {
        0..=3 => String::new(),
        n => format!(" and {} more", n - 3),
    };
    names[..names.len().min(3)].join(", ").to_uppercase() + &more
}

impl Elab<'_> {
    /// Reads the cards: before the elements, which need the factors.
    pub(super) fn scale_start(&mut self, first: bool) {
        self.scale.quiet = !first;
        for d in self.lib.directives.iter().filter(|d| d.word == "scale") {
            self.cur_loc = Some(d.loc);
            match self.scale_card(&d.rest, d.loc) {
                Ok(c) => self.scale.cards.push(c),
                Err(e) => self.report(e, Some(d.loc)),
            }
        }
    }

    fn scale_card(&mut self, rest: &str, loc: SrcLoc) -> Result<Card, LErr> {
        let (mut names, mut factors) = (Vec::new(), [None; 3]);
        for t in split_tokens(rest) {
            let Some((k, v)) = kv(&t) else {
                names.push((lt_hier_node(&t.to_lowercase()), false));
                continue;
            };
            let Some(i) = LETTERS
                .iter()
                .position(|l| k.eq_ignore_ascii_case(&l.to_string()))
            else {
                return Err(bad(format!("unknown word {t}; C=, R= and L= are known")));
            };
            let f = self.eval_num_pub(v)?;
            if !(f > 0.0 && f.is_finite()) {
                return Err(bad(format!("{t}: the factor is {f}, it has to be above 0")));
            }
            if factors[i].replace(f).is_some() {
                return Err(bad(format!("{}= is given twice", k.to_uppercase())));
            }
        }
        if names.is_empty() || factors == [None; 3] {
            return Err(bad("parts and factors, as `.scale X_C7 C=0.62 R=1.1`"));
        }
        Ok(Card {
            loc,
            names,
            factors,
            parts: Vec::new(),
            open: false,
        })
    }

    /// The card for the X part `path`, and whether it names it exactly. As in `[tolerance]`: the
    /// exact name first, then the pattern with more fixed characters.
    fn scale_find(&mut self, path: &str) -> Result<Option<(usize, bool)>, LErr> {
        // a schematic's part `X§U1` is U1
        let short = path.replace("x\u{a7}", "");
        let mut best: Option<((bool, usize), usize)> = None;
        let mut tie = false;
        for (i, c) in self.scale.cards.iter_mut().enumerate() {
            for (pat, found) in &mut c.names {
                if !glob(pat, path) && !glob(pat, &short) {
                    continue;
                }
                *found = true;
                let rank = (!pat.contains('*'), pat.replace('*', "").len());
                match best {
                    Some((b, j)) if b == rank => tie |= i != j,
                    Some((b, _)) if b > rank => {}
                    _ => (best, tie) = (Some((rank, i)), false),
                }
            }
        }
        if tie {
            let p = path.to_uppercase();
            return Err(bad(format!("two cards name {p}: write one card for it")));
        }
        Ok(best.map(|(rank, i)| (i, rank.0)))
    }

    /// The X line `x` starts a part; true when a card scales it. `sub`: it is a subcircuit, not
    /// an S-parameter file, an IBIS or a Verilog-A part.
    pub(super) fn scale_part(&mut self, x: &ElemCard, env: usize, sub: bool) -> bool {
        if self.scale.cards.is_empty() {
            return false;
        }
        let name = split_tokens(&x.text).swap_remove(0).to_lowercase();
        let path = cat(&self.envs[env].prefix, &name);
        self.scale_enter(&path, sub).unwrap_or_else(|e| {
            self.report(e, Some(x.loc));
            false
        })
    }

    /// The place of the X line `x` is left open in this run: a card may name it all the same.
    pub(super) fn scale_open(&mut self, x: &ElemCard, env: usize) {
        let name = split_tokens(&x.text).swap_remove(0).to_lowercase();
        let path = cat(&self.envs[env].prefix, &name);
        if let Ok(Some((card, _))) = self.scale_find(&path) {
            self.scale.cards[card].open = true;
        }
    }

    fn scale_enter(&mut self, path: &str, sub: bool) -> Result<bool, LErr> {
        let Some((card, exact)) = self.scale_find(path)? else {
            return Ok(false);
        };
        let shown = path.to_uppercase();
        if let Some(p) = &self.scale.part {
            let outer = p.path.to_uppercase();
            return Err(bad(format!(
                "{shown} lies inside {outer}, which has a card"
            )));
        }
        if !sub {
            let m = format!(
                "{shown} is an S-parameter file, an IBIS or a Verilog-A part, no subcircuit: it \
                 cannot be scaled"
            );
            let mut e = bad(m);
            if !exact {
                e.sev = Severity::Warning;
            }
            return Err(e);
        }
        self.scale.part = Some(Part {
            card,
            path: path.to_string(),
            n: [0; 3],
            start: self.insts.len(),
        });
        Ok(true)
    }

    /// The value `v` of a C, R or L with the factor of the part at hand.
    pub(super) fn scaled(&mut self, letter: char, v: Value) -> Result<Value, LErr> {
        let Some(p) = &mut self.scale.part else {
            return Ok(v);
        };
        let i = LETTERS.iter().position(|l| *l == letter);
        let Some((i, f)) = i.and_then(|i| Some((i, self.scale.cards[p.card].factors[i]?))) else {
            return Ok(v);
        };
        if v == Value::Num(0.0) {
            return Ok(v);
        }
        p.n[i] += 1;
        match v {
            v if f == 1.0 => Ok(v),
            Value::Num(x) if (x * f).is_finite() => self.eval_value(&text15(x * f), 0),
            Value::Expr(e) => {
                let f = self.pool.konst(f);
                Ok(Value::Expr(self.pool.op(Op::Mul, vec![e, f], true)))
            }
            _ => Err(bad("a value that is no finite number cannot be scaled")),
        }
    }

    /// The part is complete: what the factors reached, and what they did not.
    pub(super) fn scale_part_end(&mut self) {
        let Some(p) = self.scale.part.take() else {
            return;
        };
        let card = &mut self.scale.cards[p.card];
        let [c, r, l] = card.factors.map(|f| f.is_some());
        let [mut sources, mut others, mut chips, mut own] = [const { Vec::new() }; 4];
        for i in &self.insts[p.start..] {
            let name = i.name.split('#').next().unwrap_or_default().to_string();
            let flux = i.params.iter().any(|p| p.key == "flux");
            let to = match i.kind {
                Vcvs | Vccs | Cccs | Ccvs | BehavioralV | BehavioralI | Laplace => &mut sources,
                TLine | LossyLine | Ltra | LtADevice | LtMachine | SxLogic | SxDigital | SParam
                | Ibis | Va => &mut others,
                FluxInductor if l && !flux => &mut others, // a magnetic core
                Diode | IdealDiode | LtSwitch | LtCSwitch | PSwitch | PCSwitch | Vdmos | Mos1
                | Mos2 | Mos3 | Bsim3 | Bsim4 | Bjt | Jfet | Igbt
                    if c || r =>
                {
                    &mut chips
                }
                ChargeCap if c => &mut own,
                FluxInductor if l => &mut own,
                _ => continue,
            };
            if !to.contains(&name) {
                to.push(name);
            }
        }
        let shown = p.path.to_uppercase();
        let mut say = |s: Severity, key: &str, names: &[String], m: &str| {
            if !names.is_empty() {
                let m = format!(".scale {shown}: {}: {m}", list(names));
                self.diags
                    .push(s, format!("fs:scale:{key}"), Some(card.loc), m);
            }
        };
        let m = "controlled sources are not scaled, and a model can make its C, R or L with them: \
                 check the part with .ac";
        say(Severity::Warning, "source", &sources, m);
        say(Severity::Warning, "other", &others, "not scaled");
        let m = "diodes, transistors and switches are not scaled, neither their capacitances nor their \
                 resistances";
        say(Severity::Warning, "junction", &chips, m);
        let m = "follows its own voltage or current (Q=, Flux=); the factor comes on top";
        say(Severity::Notice, "own", &own, m);
        if !self.scale.quiet {
            let done: Vec<String> = (LETTERS.iter().zip(card.factors).zip(p.n))
                .filter_map(|((l, f), n)| {
                    let s = if n == 1 { "" } else { "s" };
                    Some(format!("{} x {} ({n} value{s})", l.to_uppercase(), f?))
                })
                .collect();
            let at = if self.stepped {
                " (first .step point)"
            } else {
                ""
            };
            let m = format!(".scale {shown}: {}{at}", done.join(", "));
            (self.diags).push(Severity::Note, "fs:scale:done", Some(card.loc), m);
        }
        card.parts.push((p.path, p.n));
    }

    /// After the last element: names and factors that reached nothing are errors.
    pub(super) fn scale_end(&mut self) {
        if self.diags.worst() >= Some(Severity::Unsupported) {
            return; // a part may be missing for that reason
        }
        for c in std::mem::take(&mut self.scale.cards) {
            for (name, _) in c.names.iter().filter(|n| !n.1) {
                let shown = name.to_uppercase();
                let m = if self.inst_ix.contains_key(name.as_str()) {
                    format!("{shown} is not a subcircuit: change its own value")
                } else {
                    format!("there is no subcircuit part {shown} (a chip U1 on a sheet is XU1)")
                };
                self.report(bad(m), Some(c.loc));
            }
            for (i, l) in LETTERS.iter().enumerate() {
                if c.factors[i].is_none() || (c.open && c.parts.is_empty()) {
                    continue;
                }
                let l = l.to_uppercase();
                let none: Vec<String> = (c.parts.iter().filter(|p| p.1[i] == 0))
                    .map(|p| p.0.clone())
                    .collect();
                if none.len() == c.parts.len() {
                    if c.names.iter().any(|n| n.1) {
                        let m = format!("{l}= reaches no {l} in any part of this card");
                        self.report(bad(m), Some(c.loc));
                    }
                } else if !none.is_empty() {
                    let m = format!(".scale: no {l} to scale in {}", list(&none));
                    (self.diags).push(Severity::Warning, "fs:scale:none", Some(c.loc), m);
                }
            }
        }
    }
}
