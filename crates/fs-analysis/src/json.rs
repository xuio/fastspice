//! A small deterministic JSON writer shared by every analysis: keys in insertion order, floats
//! as Rust's shortest round-trip decimal (`{:?}`), NaN / inf as `null` (a quantity that could not
//! be computed is `null` and a notice says why).

use std::fmt::Write as _;

/// A JSON number, or `null` when not finite.
pub fn num(v: f64) -> String {
    if v.is_finite() {
        format!("{v:?}")
    } else {
        "null".into()
    }
}

/// An optional number (`None` -> `null`).
pub fn opt(v: Option<f64>) -> String {
    v.map_or_else(|| "null".into(), num)
}

/// A JSON string literal.
pub fn str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// An array of already-encoded values.
pub fn arr<I: IntoIterator<Item = String>>(items: I) -> String {
    let v: Vec<String> = items.into_iter().collect();
    format!("[{}]", v.join(","))
}

/// An object built key by key (insertion order is the output order).
#[derive(Debug, Default)]
pub struct Obj {
    parts: Vec<String>,
}

impl Obj {
    pub fn new() -> Self {
        Self::default()
    }
    /// Adds `"key":value` with `value` already encoded.
    pub fn raw(mut self, key: &str, value: String) -> Self {
        self.parts.push(format!("{}:{value}", str(key)));
        self
    }
    pub fn num(self, key: &str, v: f64) -> Self {
        self.raw(key, num(v))
    }
    pub fn opt(self, key: &str, v: Option<f64>) -> Self {
        self.raw(key, opt(v))
    }
    pub fn int(self, key: &str, v: usize) -> Self {
        self.raw(key, v.to_string())
    }
    pub fn str(self, key: &str, v: &str) -> Self {
        let e = str(v);
        self.raw(key, e)
    }
    pub fn opt_str(self, key: &str, v: Option<&str>) -> Self {
        self.raw(key, v.map_or_else(|| "null".into(), str))
    }
    pub fn bool(self, key: &str, v: bool) -> Self {
        self.raw(key, v.to_string())
    }
    pub fn finish(self) -> String {
        format!("{{{}}}", self.parts.join(","))
    }
}
