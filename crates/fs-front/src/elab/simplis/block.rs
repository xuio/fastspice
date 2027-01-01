//! The definition of a logic block, a text between `.file NAME` and `.endf` in a language of its own.
//! Here it becomes a list of words and numbers; the engine
//! (fs-dev sxdig/block.rs) reads the statements.

use fs_ir::Value;

use super::Keys;
use crate::elab::{Elab, LErr};
use crate::num::{match_number, si_value};

/// Operators of two characters.
const TWO: [&str; 10] = [":=", "==", "!=", "<>", "<=", ">=", "<<", ">>", "&&", "||"];

impl Elab<'_> {
    /// The words of the text that `FILE=` names, with the numbers of `USER=` in their places.
    pub(super) fn block_text(&mut self, m: &mut Keys) -> Result<Vec<Value>, LErr> {
        let file = m.take("file").ok_or_else(|| m.missing("file"))?;
        let file = file.trim_matches('"');
        let text = match self.lib.texts.get(&file.to_lowercase()) {
            Some(Some(t)) => t.to_lowercase(),
            Some(None) => return Err(m.bad(&format!("two different texts .file {file}"))),
            None => return Err(m.bad(&format!("there is no .file {file}"))),
        };
        let scale = self.event_num(m, "user_scale", 1.0)?;
        let mut user = Vec::new();
        let list = m.take("user").unwrap_or_default();
        for v in (list.trim_matches(['[', ']']).split(',')).filter(|v| !v.is_empty()) {
            user.push(scale * self.eval_num(v, m.env)?);
        }
        let mut out: Vec<Value> = Vec::new();
        let is = |v: Option<&Value>, s: &str| matches!(v, Some(Value::Str(w)) if w == s);
        for line in text.lines().filter(|l| !l.trim_start().starts_with('*')) {
            let mut rest = line.split("//").next().unwrap_or("").trim_start();
            while let Some(c) = rest.chars().next() {
                let name = |c: char| c == '_' || c.is_ascii_alphanumeric();
                let word = rest.find(|c| !name(c)).unwrap_or(rest.len());
                let (word, value) = if let Some(hex) = rest[..word].strip_prefix("0x") {
                    let v = u32::from_str_radix(hex, 16);
                    let v = v.map_err(|_| m.bad(&format!("0x{hex} is no number of 32 bits")))?;
                    (word, Value::Num(f64::from(v)))
                } else if let Some((_, n)) = match_number(rest) {
                    let v = si_value(&rest[..n]).unwrap_or(f64::NAN);
                    (n, Value::Num(v))
                } else {
                    let two = TWO.iter().any(|o| rest.starts_with(o));
                    let n = if two { 2 } else { word.max(c.len_utf8()) };
                    (n, Value::Str(rest[..n].into()))
                };
                match &rest[..word] {
                    "device" => return Err(m.no("device", "DEVICE[]")),
                    "bitwise" => return Err(m.no("bitwise", "BITWISE=")),
                    "en" if is(out.last(), ".") => {
                        return Err(m.no("en", "an output that is switched off (.EN)"));
                    }
                    _ => {}
                }
                out.push(value);
                rest = rest[word..].trim_start();
                // USER[n]
                if let [.., u, a, Value::Num(n), b] = &out[..]
                    && is(Some(u), "user")
                    && is(Some(a), "[")
                    && is(Some(b), "]")
                {
                    let v = user.get(*n as usize).copied();
                    let v = v.ok_or_else(|| m.bad(&format!("USER= has no value {n}")))?;
                    out.truncate(out.len() - 4);
                    out.push(Value::Num(v));
                }
            }
        }
        Ok(out)
    }
}
