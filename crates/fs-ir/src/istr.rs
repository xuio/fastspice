//! [`IStr`]: an immutable string that keeps up to [`IStr::INLINE`] bytes inline.
//!
//! The IR of a big deck holds millions of short strings (parameter keys like `r`); a `String`
//! costs a heap block for each. `IStr` has the size of a `String` (24 bytes), stores short text
//! in place and longer text in one exact-size heap block. It behaves as a `str` (`Deref`,
//! comparisons, hashing, ordering, `Display`) and serializes as a plain JSON string, so the IR
//! JSON and its hashes are unchanged.

use std::borrow::Borrow;
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Deref;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Clone)]
enum Repr {
    Inline { len: u8, buf: [u8; IStr::INLINE] },
    Heap(Box<str>),
}

/// Immutable string, short text inline (see the module docs).
#[derive(Clone)]
pub struct IStr(Repr);

impl IStr {
    /// Longest text kept inline (bytes).
    pub const INLINE: usize = 22;

    pub fn new(s: &str) -> Self {
        let b = s.as_bytes();
        if b.len() <= Self::INLINE {
            let mut buf = [0u8; Self::INLINE];
            buf[..b.len()].copy_from_slice(b);
            // len <= 22 fits a u8
            Self(Repr::Inline {
                len: b.len() as u8,
                buf,
            })
        } else {
            Self(Repr::Heap(s.into()))
        }
    }

    pub fn as_str(&self) -> &str {
        match &self.0 {
            // built from a `str` (whole UTF-8 sequences), so the prefix is valid UTF-8
            Repr::Inline { len, buf } => {
                std::str::from_utf8(&buf[..*len as usize]).expect("IStr: inline text is UTF-8")
            }
            Repr::Heap(s) => s,
        }
    }
}

impl Default for IStr {
    fn default() -> Self {
        Self::new("")
    }
}

impl Deref for IStr {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for IStr {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Borrow<str> for IStr {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl From<&str> for IStr {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

impl From<&String> for IStr {
    fn from(s: &String) -> Self {
        Self::new(s)
    }
}

impl From<String> for IStr {
    fn from(s: String) -> Self {
        if s.len() <= Self::INLINE {
            Self::new(&s)
        } else {
            Self(Repr::Heap(s.into_boxed_str()))
        }
    }
}

impl From<&IStr> for String {
    fn from(s: &IStr) -> Self {
        s.as_str().to_owned()
    }
}

impl From<IStr> for String {
    fn from(s: IStr) -> Self {
        match s.0 {
            Repr::Heap(b) => b.into_string(),
            Repr::Inline { .. } => s.as_str().to_owned(),
        }
    }
}

impl PartialEq for IStr {
    fn eq(&self, o: &Self) -> bool {
        self.as_str() == o.as_str()
    }
}
impl Eq for IStr {}

impl PartialEq<str> for IStr {
    fn eq(&self, o: &str) -> bool {
        self.as_str() == o
    }
}
impl PartialEq<&str> for IStr {
    fn eq(&self, o: &&str) -> bool {
        self.as_str() == *o
    }
}
impl PartialEq<String> for IStr {
    fn eq(&self, o: &String) -> bool {
        self.as_str() == o.as_str()
    }
}
impl PartialEq<IStr> for str {
    fn eq(&self, o: &IStr) -> bool {
        self == o.as_str()
    }
}
impl PartialEq<IStr> for &str {
    fn eq(&self, o: &IStr) -> bool {
        *self == o.as_str()
    }
}
impl PartialEq<IStr> for String {
    fn eq(&self, o: &IStr) -> bool {
        self.as_str() == o.as_str()
    }
}

impl PartialOrd for IStr {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for IStr {
    fn cmp(&self, o: &Self) -> Ordering {
        self.as_str().cmp(o.as_str())
    }
}

/// Hashes as the `str` (so `HashMap<IStr, _>` can be looked up by `&str`).
impl Hash for IStr {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.as_str().hash(h);
    }
}

impl fmt::Debug for IStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl fmt::Display for IStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.as_str(), f)
    }
}

impl Serialize for IStr {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for IStr {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(Self::from)
    }
}

#[cfg(test)]
mod tests {
    use super::IStr;

    #[test]
    fn inline_and_heap_round_trip() {
        for s in [
            "",
            "r",
            "tc1",
            "a_22_byte_long_key_xyz",
            "a_23_byte_long_key_xyzw",
            "ä€😀x",
        ] {
            let i = IStr::from(s);
            assert_eq!(i.as_str(), s);
            assert_eq!(i, s);
            assert_eq!(String::from(i.clone()), s);
            assert_eq!(
                serde_json::to_string(&i).unwrap(),
                serde_json::to_string(s).unwrap()
            );
            let back: IStr = serde_json::from_str(&serde_json::to_string(s).unwrap()).unwrap();
            assert_eq!(back, i);
        }
        assert_eq!(std::mem::size_of::<IStr>(), std::mem::size_of::<String>());
        let long = "x".repeat(IStr::INLINE + 1);
        assert_eq!(IStr::from(long.clone()), long);
    }

    #[test]
    fn hash_and_order_as_str() {
        use std::collections::HashMap;
        let mut m: HashMap<IStr, u32> = HashMap::new();
        m.insert("key".into(), 1);
        assert_eq!(m.get("key"), Some(&1));
        let v: Vec<IStr> = ["b", "a"].into_iter().map(IStr::from).collect();
        assert!(v[1] < v[0]);
    }
}
