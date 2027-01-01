//! The value overrides of a run inside the elaborator: where an element, a model or
//! a `.param` reads the text of its value, the text is replaced by the new number with 15 digits,
//! which then takes the normal path. The same places fill the catalogue of names.

use std::borrow::Cow;

use super::*;
use crate::vary::{Elem, ModelInfo, Nominal, Slot, is_main_key, new_text};

/// Parameters an element card may get although it does not have them, by element letter. All
/// others must be on the card (a wrong name would otherwise change nothing).
fn settable(letter: char) -> &'static [&'static str] {
    match letter {
        'r' => &["temp", "m"],
        'c' => &["rser", "lser", "rpar", "cpar", "temp", "m"],
        'l' => &["rser", "rpar", "cpar", "temp", "m"],
        'v' => &["rser", "cpar"],
        'd' | 'q' | 'j' | 'z' => &["area", "temp", "m"],
        'm' => &["l", "w", "ad", "as", "pd", "ps", "nrd", "nrs", "temp", "m"],
        _ => &[],
    }
}

/// Letters whose `key=value` parameters can be varied.
fn has_keys(letter: char) -> bool {
    matches!(
        letter,
        'r' | 'c' | 'l' | 'v' | 'i' | 'd' | 's' | 'w' | 'm' | 'q' | 'j' | 'z' | 't'
    )
}

pub(super) struct State<'a> {
    /// The overrides to apply; `None` while the catalogue is made.
    set: Option<&'a Resolved>,
    /// Per slot of `set`: the new value, once it was used.
    done: Vec<Option<f64>>,
    rec: Catalog,
    /// The parameters read so far on the X line at hand (catalogue).
    x_keys: Vec<(String, Nominal)>,
}

impl<'a> Elab<'a> {
    pub(super) fn vary_start<'s: 'a>(&mut self, v: &Vary<'s>) {
        match v {
            Vary::None => {}
            Vary::Apply { set, .. } => self.vary_set(set),
            Vary::Record(_) => {
                self.vary = Some(Box::new(State {
                    set: None,
                    done: Vec::new(),
                    rec: Catalog::default(),
                    x_keys: Vec::new(),
                }));
            }
        }
    }

    /// Applies `set` from here on (`.step` and `.temp` cards read parameters too).
    pub(crate) fn vary_set(&mut self, set: &'a Resolved) {
        self.vary = Some(Box::new(State {
            set: Some(set),
            done: vec![None; set.slots().len()],
            rec: Catalog::default(),
            x_keys: Vec::new(),
        }));
    }

    /// Hands the results back; an override that reached nothing is an error of the run.
    pub(super) fn vary_end(&mut self, v: &mut Vary<'_>, c: &Circuit) {
        let Some(st) = self.vary.take() else { return };
        match v {
            Vary::None => {}
            Vary::Apply { set, done } => {
                if self.diags.worst() < Some(Severity::Unsupported) {
                    for ((slot, _), d) in set.slots().iter().zip(&st.done) {
                        if d.is_none() && *slot != Slot::Temp {
                            self.diags.push(
                                Severity::Error,
                                "fs:vary:unused",
                                None,
                                format!("{slot} is not part of the circuit in this run"),
                            );
                        }
                    }
                }
                *done = st.done;
            }
            Vary::Record(cat) => {
                *cat = st.rec;
                cat.params.clone_from(&c.params);
                cat.models = (self.models.iter())
                    .map(|m| ModelInfo {
                        name: m.name.to_lowercase(),
                        params: (m.params.iter())
                            .map(|p| (p.key.to_string(), nominal(&p.value)))
                            .collect(),
                    })
                    .collect();
                cat.index();
            }
        }
    }

    fn vary_rec(&mut self) -> Option<&mut Catalog> {
        self.vary
            .as_mut()
            .filter(|s| s.set.is_none())
            .map(|s| &mut s.rec)
    }

    /// The number the text of a value stands for.
    fn vary_num(&mut self, text: &str, env: usize) -> Nominal {
        match self.eval_value(text, env) {
            Ok(v) => nominal(&v),
            Err(e) => Nominal::Fixed(format!(
                "its value {text} is not a number ({}); put the number into a .param",
                e.msg
            )),
        }
    }

    /// The text to read instead of `text` (the value of `slot`), if the run changes it.
    fn vary_text(&mut self, slot: &Slot, text: &str, env: usize) -> Result<Option<String>, LErr> {
        let Some(set) = self.vary.as_ref().and_then(|s| s.set) else {
            return Ok(None);
        };
        let Some(i) = set.find(slot) else {
            return Ok(None);
        };
        let before = match set.slots()[i].1.first() {
            Some(crate::vary::Op::Set(_)) => Nominal::Num(0.0),
            _ => self.vary_num(text, env),
        };
        self.vary_done(set, i, &before).map(Some)
    }

    fn vary_done(&mut self, set: &Resolved, i: usize, before: &Nominal) -> Result<String, LErr> {
        let (slot, ops) = &set.slots()[i];
        let bad = |m: String| err("fs:vary:value", format!("{slot}: {m}"));
        let before = match before {
            Nominal::Num(v) => *v,
            Nominal::Unset => return Err(bad("the deck gives no value".into())),
            Nominal::Fixed(m) => return Err(bad(m.clone())),
        };
        let t = new_text(ops, before).map_err(bad)?;
        if let Some(st) = self.vary.as_mut() {
            st.done[i] = t.parse().ok();
        }
        Ok(t)
    }

    // ------------------------------------------------------------------ places

    /// A global `.param` with the definition `text`.
    pub(super) fn vary_param(
        &mut self,
        name: &str,
        text: &str,
        env: usize,
    ) -> Result<Option<String>, LErr> {
        if env != 0 || self.vary.is_none() {
            return Ok(None);
        }
        self.vary_text(&Slot::Param(name.to_string()), text, env)
    }

    /// The X line `card` as it is in this run: with another part on a place, or `None` for an
    /// open one.
    pub(super) fn vary_place<'c>(
        &mut self,
        card: &'c ElemCard,
        env: usize,
    ) -> Result<Option<&'c ElemCard>, LErr>
    where
        'a: 'c,
    {
        let lib = self.lib;
        if env != 0 || lib.places.is_empty() {
            return Ok(Some(card));
        }
        let name = self.cache.tokens(&card.text)[0].to_lowercase();
        let Some(p) = lib.places.iter().find(|p| p.name == name) else {
            return Ok(Some(card));
        };
        let own = p.own.map_or(String::new(), |k| k.to_string());
        match self.vary_text(&Slot::Part(name), &own, env)? {
            Some(k) => (p.card(&k)).map_err(|m| err("fs:vary:value", format!("{}: {m}", p.name))),
            None => Ok(Some(card)),
        }
    }

    /// Start of an element card: the `key=value` parameters of the run.
    pub(super) fn vary_card(
        &mut self,
        name: &str,
        letter: char,
        toks: Arc<[String]>,
        env: usize,
    ) -> Result<Arc<[String]>, LErr> {
        if self.vary.is_none() {
            return Ok(toks);
        }
        // `tc=1m 2m`, `ic=0.6 2`: bare values after some keys continue a list
        let is_list = |i: usize, key: &str| {
            matches!(key, "tc" | "ic") && toks.get(i + 1).is_some_and(|t| is_valueish(t))
        };
        if self.vary_rec().is_some() {
            // the random generator serves the real evaluation only
            let rng = self.cache.rng.clone();
            let mut e = Elem {
                name: name.to_string(),
                settable: settable(letter).iter().map(|s| s.to_string()).collect(),
                ..Elem::default()
            };
            if matches!(letter, 'r' | 'c' | 'l' | 'k' | 'v' | 'i') {
                // replaced where the value is read
                e.main = Some(Nominal::Fixed(
                    "its value is an expression or a table of the circuit, not a number; put the \
                     number into a .param"
                        .into(),
                ));
            }
            for (i, t) in toks.iter().enumerate().skip(1) {
                let Some((k, v)) = kv(t).filter(|_| has_keys(letter)) else {
                    continue;
                };
                let key = k.to_ascii_lowercase();
                if is_main_key(name, &key) {
                    continue;
                }
                let v = if is_list(i, &key) {
                    Nominal::Fixed("it is a list of values".into())
                } else {
                    self.vary_num(v, env)
                };
                e.keys.push((key, v));
            }
            self.cache.rng = rng;
            if let Some(r) = self.vary_rec() {
                r.elems.push(e);
            }
            return Ok(toks);
        }
        let Some(set) = self.vary.as_ref().and_then(|s| s.set) else {
            return Ok(toks);
        };
        let mut out: Option<Vec<String>> = None;
        for &i in set.of_elem(name) {
            let (slot @ Slot::Inst(_, key), _) = &set.slots()[i] else {
                continue;
            };
            let at = (toks.iter().enumerate().skip(1))
                .filter_map(|(j, t)| kv(t).map(|(k, v)| (j, k, v)))
                .find(|(_, k, _)| k.eq_ignore_ascii_case(key));
            match at {
                Some((j, k, v)) => {
                    if let Some(t) = self.vary_text(slot, v, env)? {
                        out.get_or_insert_with(|| toks.to_vec())[j] = format!("{k}={t}");
                    }
                }
                // an area may stand without its name after the model
                None if key == "area" => {}
                None => {
                    let t = self.vary_done(set, i, &unset(set, i))?;
                    out.get_or_insert_with(|| toks.to_vec())
                        .push(format!("{key}={t}"));
                }
            }
        }
        Ok(out.map_or(toks, Into::into))
    }

    /// The text of an element's main value.
    pub(super) fn vary_main<'t>(
        &mut self,
        name: &str,
        text: &'t str,
        env: usize,
    ) -> Result<Cow<'t, str>, LErr> {
        if self.vary.is_none() {
            return Ok(Cow::Borrowed(text));
        }
        if self.vary_rec().is_some() {
            let rng = self.cache.rng.clone();
            let v = self.vary_num(text, env);
            self.cache.rng = rng;
            if let Some(e) = self.vary_rec().and_then(|r| r.elems.last_mut()) {
                e.main = Some(v);
            }
            return Ok(Cow::Borrowed(text));
        }
        let t = self.vary_text(&Slot::Main(name.to_string()), text, env)?;
        Ok(t.map_or(Cow::Borrowed(text), Cow::Owned))
    }

    /// End of a V or I card: a source without a DC value has 0, one with a waveform has no
    /// single value.
    pub(super) fn vary_source(
        &mut self,
        name: &str,
        src: &mut Source,
        env: usize,
    ) -> Result<(), LErr> {
        if self.vary.is_none() {
            return Ok(());
        }
        if let Some(r) = self.vary_rec() {
            if let Some(e) = r.elems.last_mut() {
                if src.wave.is_some() {
                    e.main = Some(Nominal::Fixed(
                        "it has a waveform, so there is no single value; put the number you want \
                         to vary into a .param and use {name} in the waveform"
                            .into(),
                    ));
                } else if src.dc.is_none() {
                    e.main = Some(Nominal::Num(0.0));
                }
            }
        } else if src.dc.is_none()
            && let Some(t) = self.vary_text(&Slot::Main(name.to_string()), "0", env)?
        {
            src.dc = Some(self.eval_inst_num(&t, env)?);
        }
        Ok(())
    }

    /// An area written without its name (`Q1 c b e mod 2`).
    pub(super) fn vary_area<'t>(
        &mut self,
        name: &str,
        text: &'t str,
        env: usize,
    ) -> Result<Cow<'t, str>, LErr> {
        if self.vary.is_none() {
            return Ok(Cow::Borrowed(text));
        }
        if self.vary_rec().is_some() {
            let v = self.vary_num(text, env);
            if let Some(e) = self.vary_rec().and_then(|r| r.elems.last_mut()) {
                e.keys.push(("area".into(), v));
            }
            return Ok(Cow::Borrowed(text));
        }
        let t = self.vary_text(&Slot::Inst(name.to_string(), "area".into()), text, env)?;
        Ok(t.map_or(Cow::Borrowed(text), Cow::Owned))
    }

    /// An area the card does not have: appended to its `key=value` parameters.
    pub(super) fn vary_area_end(&mut self, name: &str, kvs: &mut Vec<String>) -> Result<(), LErr> {
        let Some(st) = &self.vary else { return Ok(()) };
        let Some(set) = st.set else { return Ok(()) };
        if let Some(i) = set.find(&Slot::Inst(name.to_string(), "area".into()))
            && st.done[i].is_none()
        {
            let t = self.vary_done(set, i, &unset(set, i))?;
            kvs.push(format!("area={t}"));
        }
        Ok(())
    }

    /// The parameters of a model for all its users, after its card was read.
    pub(super) fn vary_model(&mut self, name: &str, params: &mut [Param]) -> Result<(), LErr> {
        let Some(set) = self.vary.as_ref().and_then(|s| s.set) else {
            return Ok(());
        };
        self.vary_params(set, set.of_model(&name.to_lowercase()), params)
    }

    /// The model of the element at hand: a copy of its own when the run changes one of its
    /// parameters for this element only.
    pub(super) fn vary_copy(&mut self, name: &str, model: ModelId) -> Result<ModelId, LErr> {
        if let Some(r) = self.vary_rec() {
            if let Some(e) = r.elems.last_mut() {
                e.model = Some(model as usize);
            }
            return Ok(model);
        }
        let Some(set) = self.vary.as_ref().and_then(|s| s.set) else {
            return Ok(model);
        };
        let own: Vec<usize> = (set.of_elem(name).iter().copied())
            .filter(|&i| matches!(set.slots()[i].0, Slot::Copy(..)))
            .collect();
        if own.is_empty() {
            return Ok(model);
        }
        let mut md = self.models[model as usize].clone();
        self.vary_params(set, &own, &mut md.params)?;
        md.name = format!("{}#{name}", md.name);
        self.models.push(md);
        Ok(self.models.len() as ModelId - 1)
    }

    fn vary_params(
        &mut self,
        set: &Resolved,
        slots: &[usize],
        params: &mut [Param],
    ) -> Result<(), LErr> {
        for &i in slots {
            let (Slot::Model(_, key) | Slot::Copy(_, key)) = &set.slots()[i].0 else {
                continue;
            };
            let Some(p) = params.iter_mut().rev().find(|p| p.key == key.as_str()) else {
                continue; // reported as unused at the end
            };
            let t = self.vary_done(set, i, &nominal(&p.value))?;
            // read as the text on a `.model` card is
            p.value = self.eval_value_or_str(&t, 0)?;
        }
        Ok(())
    }

    /// The text of a parameter on an X line.
    pub(super) fn vary_x<'t>(
        &mut self,
        path: &str,
        key: &str,
        text: &'t str,
        env: usize,
    ) -> Result<Cow<'t, str>, LErr> {
        if self.vary.is_none() {
            return Ok(Cow::Borrowed(text));
        }
        if self.vary_rec().is_some() {
            let rng = self.cache.rng.clone();
            let v = self.vary_num(text, env);
            self.cache.rng = rng;
            if let Some(st) = self.vary.as_mut() {
                st.x_keys.push((key.to_string(), v));
            }
            return Ok(Cow::Borrowed(text));
        }
        let slot = Slot::Inst(path.to_string(), key.to_string());
        let t = self.vary_text(&slot, text, env)?;
        Ok(t.map_or(Cow::Borrowed(text), Cow::Owned))
    }

    /// End of an X line: the parameters the run sets although the line does not have them.
    pub(super) fn vary_x_end(
        &mut self,
        path: &str,
        def: &crate::library::Scope,
    ) -> Result<Vec<(String, String)>, LErr> {
        let Some(st) = self.vary.as_mut() else {
            return Ok(Vec::new());
        };
        let Some(set) = st.set else {
            let mut names: Vec<String> = (def.defaults.iter().map(|(k, _)| k.clone()))
                .chain(def.params.keys().cloned())
                .collect();
            names.sort_unstable();
            names.dedup();
            let e = Elem {
                name: path.to_string(),
                keys: std::mem::take(&mut st.x_keys),
                settable: names,
                ..Elem::default()
            };
            st.rec.elems.push(e);
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for &i in set.of_elem(path) {
            if let (Slot::Inst(_, key), _) = &set.slots()[i]
                && self.vary.as_ref().is_some_and(|s| s.done[i].is_none())
            {
                out.push((key.clone(), self.vary_done(set, i, &unset(set, i))?));
            }
        }
        Ok(out)
    }
}

/// What a value the card does not give starts from: nothing, unless the first operation sets it.
fn unset(set: &Resolved, i: usize) -> Nominal {
    match set.slots()[i].1.first() {
        Some(crate::vary::Op::Set(_)) => Nominal::Num(0.0),
        _ => Nominal::Unset,
    }
}

fn nominal(v: &Value) -> Nominal {
    Nominal::Fixed(match v {
        Value::Num(x) if x.is_finite() => return Nominal::Num(*x),
        Value::Num(x) => format!("its value is {x}"),
        Value::Str(s) => format!("its value {s} is a word"),
        Value::Expr(_) => {
            "its value is an expression of the circuit, not a number; put the number into a .param"
                .into()
        }
        Value::List(_) | Value::Table(_) => "it is a list of values".into(),
    })
}
