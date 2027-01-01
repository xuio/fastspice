//! Places on the board whose part is chosen per run ([`crate::Swaps::places`]): the card of every
//! choice is made when the deck is read, with the files it needs, and a run takes one of them.

use super::*;

/// A place at the top level of the deck.
#[derive(Clone, Debug)]
pub struct Place {
    /// The X line, lower case.
    pub name: String,
    /// The choice that is the deck's own part.
    pub own: Option<usize>,
    /// The line with each choice; `None`: the place is open.
    pub cards: Vec<Option<ElemCard>>,
}

impl Place {
    /// The line with the choice number `k`, a text from [`crate::vary`].
    pub fn card(&self, k: &str) -> Result<Option<&ElemCard>, String> {
        let at =
            (k.parse::<f64>().ok()).and_then(|k| (0..self.cards.len()).find(|&i| i as f64 == k));
        match at {
            Some(i) => Ok(self.cards[i].as_ref()),
            None => Err(format!(
                "the list has the parts 0 to {}, not {k}",
                self.cards.len().saturating_sub(1)
            )),
        }
    }
}

/// The card of the part `low` (lower case) at the top level: its number and its tokens.
pub(super) fn top_card(lib: &Lib, low: &str) -> Result<(usize, Vec<String>), String> {
    let first = |t: &str| {
        split_tokens(t)
            .first()
            .is_some_and(|t| t.to_lowercase() == low)
    };
    let at = (lib.scopes[0].elems.iter())
        .position(|c| first(&c.text))
        .ok_or(
            "the deck has no such part at its top level (a part inside a subcircuit \
                    cannot be exchanged)",
        )?;
    let text = &lib.scopes[0].elems[at].text;
    let toks = match crate::elab::expand_node_groups(text, usize::MAX) {
        Some(t) => split_tokens(&t),
        None => split_tokens(text),
    };
    Ok((at, toks))
}

impl Loader<'_> {
    pub(super) fn place(&mut self, p: &crate::Place) -> Result<(), String> {
        let low = p.elem.trim().to_lowercase();
        if self.lib.places.iter().any(|q| q.name == low) {
            return Err("this place is named twice".into());
        }
        let (at, toks) = top_card(&self.lib, &low)?;
        if !low.starts_with('x') {
            let line = match &toks[..] {
                [n, a, b, ..] if low.starts_with(['c', 'r', 'l']) => {
                    format!("; write this line as: X{n} {a} {b} PART")
                }
                _ => String::new(),
            };
            return Err(format!("parts can be chosen for an X line only{line}"));
        }
        let card = self.lib.scopes[0].elems[at].clone();
        let at = model_at(&self.lib, &low, &toks)?;
        let (line, own) = toks.split_at(at);
        if line.len() < 2 || !self.is_part(own, card.loc) {
            let n = &toks[0];
            return Err(format!(
                "its line must be `{n} NODES PART`, with a subcircuit or an S-parameter file as PART"
            ));
        }
        let plain = |t: &String| t.trim_matches(['"', '\'']).to_lowercase();
        let same = |t: &[String]| t.iter().map(plain).eq(own.iter().map(plain));
        let more = |t: &String| kv(t).is_some() || t.to_lowercase().starts_with("params:");
        let mut place = Place {
            name: low,
            own: None,
            cards: Vec::new(),
        };
        for (k, c) in p.choices.iter().enumerate() {
            if c.trim().eq_ignore_ascii_case("open") {
                place.cards.push(None);
                continue;
            }
            let part = split_tokens(c);
            if part.first().is_none_or(more) || !part[1..].iter().all(more) {
                return Err(format!(
                    "{c:?} is not the name of a subcircuit or a file, with its parameters behind it"
                ));
            }
            if has_random_call(c) {
                return Err(format!("{c}: a part of a list cannot have random values"));
            }
            if !self.is_part(&part, card.loc) {
                let n = &part[0];
                return Err(format!(
                    "there is no subcircuit {n} in the deck or in the given file"
                ));
            }
            if place.own.is_none() && same(&part) {
                place.own = Some(k);
            }
            let toks = [line, &part].concat();
            if let Some((c, ..)) = crate::elab::snp::on_line(&toks, card.loc)
                && !self.lib.scopes[0].snps.contains_key(&c.name)
            {
                self.snp_card(0, c);
            }
            place.cards.push(Some(ElemCard {
                text: toks.join(" "),
                ..card.clone()
            }));
        }
        if own.len() > 1 && place.own.is_none() {
            return Err(format!(
                "`{}` on its line would be lost with a part of the list; write it behind the parts \
                 there that need it, and take the deck's own part into the list",
                own[1..].join(" ")
            ));
        }
        self.lib.places.push(place);
        Ok(())
    }

    /// Can `part` stand behind the nodes of an X line?
    fn is_part(&self, part: &[String], loc: SrcLoc) -> bool {
        let n = &part[0];
        is_subckt(&self.lib, n)
            || self.lib.scopes[0].snps.contains_key(&n.to_lowercase())
            || crate::elab::snp::on_line(&[&["x".into()], part].concat(), loc).is_some()
    }
}
