//! Digital parts of SIMetrix files with numbered pins:
//! `A1 GND_REF=1 N_INPUT=2 N_OUTPUT=2 ref y yn a b MODEL=m` or `A1 %gnd_ref ref [ y yn ] [ a b ]
//! MODEL=m IC=0`.

use fs_ir::{InstKind, Param, Value};

use super::{Keys, Part};
use crate::elab::{Elab, LErr, decline};
use crate::lex::kv;
use crate::library::{Dialect, ElemCard};
use crate::num::si_value;

/// The words of a card with its nodes in lists, `%gnd_ref ref [ y yn ] [ a b ]` (the first two only
/// with a reference pin), in the numbered form.
fn numbered(words: &[String]) -> Vec<String> {
    let (mut count, mut list, mut out) = ([0; 3], 0, Vec::new());
    for w in words {
        match w.as_str() {
            "[" | "[]" => list += 1,
            "]" => {}
            _ if w.trim_start_matches('%').eq_ignore_ascii_case("gnd_ref") => {}
            _ => {
                count[list.min(2)] += usize::from(kv(w).is_none());
                out.push(w.clone());
            }
        }
    }
    let [with_ref, outs, ins] = count;
    out.push(format!("GND_REF={with_ref}"));
    out.push(format!("N_OUTPUT={outs}"));
    out.push(format!("N_INPUT={ins}"));
    out
}

/// Fewest and most inputs, most outputs of a model type.
fn shape(ty: &str) -> Option<[usize; 3]> {
    Some(match ty {
        "d_and" | "d_or" | "d_xor" => [1, 32, 2],
        "d_buffer" => [1, 1, 2],
        "d_srlatch" => [2, 2, 2],
        "d_srlatch_en" => [3, 3, 2],
        "d_dff" | "d_tff" | "d_dlatch" => [4, 4, 2],
        "d_srff" | "d_jkff" => [5, 5, 2],
        "d_up_counter" | "d_down_counter" => [3, 3, 32],
        "d_updown_counter" => [5, 5, 32],
        "d_constant" => [0, 0, 32],
        "d_pulse" => [0, 0, 2],
        "d_d_comparator" => [2, 32, 5],
        _ => return None,
    })
}

impl Elab<'_> {
    /// A resistor of exactly 0 ohm joins two nodes: the name not used so far becomes another name
    /// of the other node. (The files join the pins of their parts so.)
    pub(super) fn simplis_joins(&mut self, cards: &[ElemCard], env: usize) {
        for card in cards {
            if card.dialect != Dialect::Simetrix || !card.text.starts_with(['r', 'R']) {
                continue;
            }
            let t = self.cache.tokens(&card.text);
            if t.len() != 4 || si_value(&t[3]) != Some(0.0) {
                continue;
            }
            let [mut old, mut new] = [1, 2].map(|k| self.node_name(env, &t[k]));
            if self.node_ix.contains_key(&new) || new == "0" {
                std::mem::swap(&mut old, &mut new);
            }
            if new != "0" && !self.node_ix.contains_key(&new) {
                let id = self.node_id(&old, false);
                self.node_ix.insert(new, id);
            }
        }
    }

    /// Whether `t` is a resistor that [`Self::simplis_joins`] has made a joint of.
    pub(super) fn simplis_joint(&mut self, t: &[String], env: usize) -> bool {
        t.len() == 4
            && si_value(&t[3]) == Some(0.0)
            && self.node_ix.get(&self.node_name(env, &t[1]))
                == self.node_ix.get(&self.node_name(env, &t[2]))
    }

    /// One digital part. The engine gets numbers only: the levels and delays, the inverted inputs as
    /// bits, what set and reset give.
    pub(super) fn simplis_digital(&mut self, p: &Part) -> Result<(), LErr> {
        let part = &p.toks[0];
        let mut words = p.toks[1..].to_vec();
        if words.iter().any(|w| w.starts_with('[')) {
            words = numbered(&words);
        }
        let (keys, nodes): (Vec<_>, Vec<_>) = words.into_iter().partition(|t| kv(t).is_some());
        let mut k = Keys::new(part.clone(), "digital", p.env, &keys)?;
        let [with_ref, ins, outs] =
            self.simplis_nums(&mut k, ["gnd_ref", "n_input", "n_output"])?;
        let ic = k.take("ic");
        let model = k.take("model").ok_or_else(|| k.missing("model"))?;
        k.done()?;
        let Some((ty, mut m)) = self.simplis_model(p.env, &model, part, |t| t.starts_with("d_"))?
        else {
            return Err(k.bad(&format!("no digital model {model}")));
        };
        let Some([lo, hi, most]) = shape(&ty) else {
            let msg = format!("{part}: digital part {ty} is not supported");
            return Err(decline(format!("sx:prim:{ty}"), msg));
        };
        let fits = |x: f64, lo: usize, hi: usize| (lo..=hi).any(|n| n as f64 == x);
        // (a constant has no levels: digital nets only)
        if !(fits(with_ref, 0, usize::from(ty != "d_constant"))
            && fits(ins, lo, hi)
            && fits(outs, 1, most))
            || nodes.len() as f64 != with_ref + ins + outs
        {
            let msg = format!("GND_REF, N_INPUT, N_OUTPUT and the nodes do not fit a {ty}");
            return Err(m.bad(&msg));
        }
        let mut num = vec![("outs", outs), ("ref", with_ref)];
        if ty != "d_constant" {
            let names = ["rout", "vol", "voh", "rin", "hystwd", "th"];
            let mut v = [1.0; 6];
            for (v, name) in (v.iter_mut().zip(names)).take(if hi == 0 { 3 } else { 6 }) {
                *v = self.simplis_num(&mut m, name)?;
            }
            if !(v[0] > 0.0 && v[3] > 0.0 && v[4] >= 0.0) {
                return Err(m.bad("RIN and ROUT have to be positive and HYSTWD not negative"));
            }
            num.extend(names.into_iter().zip(v));
        }
        let start = self.simplis_start(&format!("{}:ic", p.name), ic);
        let mut ic = start.map_or(Ok(0.0), |v| self.eval_num(&v, p.env))?;
        let mut inv = 0;
        match ty.as_str() {
            "d_constant" => ic = self.digital_num(&mut m, "value")?,
            "d_pulse" => {
                let names = ["period", "width", "delay"];
                let v = self.simplis_nums(&mut m, names)?;
                let [period, width, delay] = v;
                if !(width > 0.0 && delay >= 0.0 && (period == 0.0 || period > width)) {
                    return Err(
                        m.bad("PERIOD (or 0) has to be longer than WIDTH, DELAY not negative")
                    );
                }
                num.extend(names.into_iter().zip(v));
                // without a delay it starts up
                ic = f64::from(u8::from(delay == 0.0));
            }
            "d_d_comparator" => {
                if !(m.take("code"))
                    .is_some_and(|c| c.trim_matches('\'').eq_ignore_ascii_case("unsigned"))
                {
                    return Err(m.no("code", "a CODE= other than UNSIGNED"));
                }
                let [a, b] = ["numbits_a", "numbits_b"].map(|n| self.digital_num(&mut m, n));
                let (a, b) = (a?, b?);
                if a * b == 0.0 || a + b != ins {
                    return Err(m.bad("NUMBITS_A and NUMBITS_B do not fit its inputs"));
                }
                num.push(("numbits_a", a));
                num.push(("rise", self.digital_delay(&mut m, "out_delay")?));
            }
            "d_buffer" => {
                if m.has("out_delay") {
                    num.push(("rise", self.digital_delay(&mut m, "out_delay")?));
                } else {
                    num.push(("rise", self.digital_delay(&mut m, "rise_delay")?));
                    num.push(("fall", self.digital_delay(&mut m, "fall_delay")?));
                }
                if m.has("stored_delay") && self.simplis_num(&mut m, "stored_delay")? != 0.0 {
                    return Err(m.no("stored_delay", "a STORED_DELAY"));
                }
            }
            "d_srlatch" | "d_srlatch_en" => {
                let dom = m.take("dom").ok_or_else(|| m.missing("dom"))?;
                let at = (["none", "s", "r"].iter()).position(|w| dom.eq_ignore_ascii_case(w));
                let both = at.ok_or_else(|| m.bad("DOM= is none of S, R, NONE"))?;
                num.push(("both", both as f64));
                num.push(("rise", self.digital_delay(&mut m, "out_delay")?));
                inv = 3 * u32::from(!self.digital_yes(&mut m, "set_reset_level", "1", "0")?);
            }
            "d_dlatch" => {
                num.push(("rise", self.digital_delay(&mut m, "out_delay")?));
                num.push(("level", self.digital_delay(&mut m, "set_reset_delay")?));
                inv = 12 * u32::from(!self.digital_yes(&mut m, "set_reset_level", "1", "0")?);
            }
            "d_and" | "d_or" | "d_xor" => {
                let n = self.digital_num(&mut m, "num_inverted_inputs")?;
                let plain = fs_spec::fmax(ins - n, 0.0) as u32;
                inv = ((1u64 << ins as u32) - (1u64 << plain)) as u32;
                num.push(("rise", self.digital_delay(&mut m, "out_delay")?));
            }
            _ => {
                // clock, and the first of set and reset, in the order of the inputs
                let counter = ty.ends_with("counter");
                let of = match ty.as_str() {
                    "d_up_counter" => "reset",
                    "d_down_counter" => "set",
                    _ => "set_reset",
                };
                let clock = if counter { 1 } else { 1 << (ins as u32 - 3) };
                if !self.digital_yes(&mut m, "trig_cond", "0_to_1", "1_to_0")? {
                    inv = clock;
                }
                if !self.digital_yes(&mut m, &format!("{of}_level"), "1", "0")? {
                    inv |= match ins as u32 {
                        3 => 4,
                        _ if counter => 12,
                        _ => 6 * clock,
                    };
                }
                if !self.digital_yes(&mut m, &format!("{of}_type"), "async", "sync")? {
                    return Err(m.no("sync", "a set or reset that waits for the clock"));
                }
                num.push(("rise", self.digital_delay(&mut m, "clk_to_out_delay")?));
                num.push(("level", self.digital_delay(&mut m, &format!("{of}_delay"))?));
                let names = ["setup_time", "hold_time", "min_clk"];
                num.extend(names.into_iter().zip(self.simplis_nums(&mut m, names)?));
                if counter {
                    let v = self.simplis_num(&mut m, "enable_delay")?;
                    num.push(("enable_delay", v));
                    for name in ["set_to", "reset_to"] {
                        if m.has(name) {
                            num.push((name, self.digital_num(&mut m, name)?));
                        }
                    }
                }
            }
        }
        m.done()?;
        num.extend([("ic", ic), ("inv", f64::from(inv))]);
        self.diags.feature(format!("sx:prim:{ty}"));
        let mut terms = if with_ref == 1.0 { vec![] } else { vec![0] };
        terms.extend(nodes.iter().map(|n| self.term(p.env, n)));
        let mut i = self.inst(p.name.clone(), InstKind::SxDigital, terms, p.loc);
        let num = num.into_iter().map(|(k, v)| (k, Value::Num(v)));
        i.params = (num.chain([("type", Value::Str(ty))]))
            .map(|(k, value)| Param {
                key: k.into(),
                value,
            })
            .collect();
        self.push(i)?;
        Ok(())
    }

    fn digital_yes(&mut self, m: &mut Keys, name: &str, yes: &str, no: &str) -> Result<bool, LErr> {
        m.word(name, yes, no)?.ok_or_else(|| m.missing(name))
    }

    fn digital_delay(&mut self, m: &mut Keys, name: &str) -> Result<f64, LErr> {
        let v = self.simplis_num(m, name)?;
        if v > 0.0 {
            return Ok(v);
        }
        Err(m.bad(&format!("{}= has to be longer than 0", name.to_uppercase())))
    }

    /// A whole number of at most 32 bits.
    fn digital_num(&mut self, m: &mut Keys, name: &str) -> Result<f64, LErr> {
        let v = self.simplis_num(m, name)?;
        if v.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(&v) {
            return Ok(v);
        }
        Err(m.bad(&format!("{}={v} is not possible", name.to_uppercase())))
    }
}
