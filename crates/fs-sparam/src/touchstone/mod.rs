//! Touchstone files (`.sNp`, `.ts`), version 1.0, 1.1, 2.0 and 2.1, after the "Touchstone File
//! Format Specification, Version 2.1" of the IBIS Open Forum
//! (<https://ibis.org/touchstone_ver2.1/touchstone_ver2_1.pdf>). Bytes in, bytes out.
//!
//! [`read`] accepts every legal file, plus deviations that have only one meaning (listed at
//! [`read`]); where it had to assume something it says so in [`Touchstone::notices`]. Anything else
//! is an [`crate::Error`] with the line number. [`write`] writes numbers with the shortest text that
//! reads back to the same double.

mod heading;
mod read;
#[cfg(test)]
mod tests;
mod write;

use crate::NPort;
use crate::convert::Kind;

pub use read::{read, read_with};
pub use write::{WriteOptions, Written, write};

/// How the comment line of a file with large-signal S-parameters begins (`.net ... hb`).
pub const LARGE_SIGNAL: &str = "large-signal S-parameters";
/// What whoever uses such numbers as a network must know.
pub const LARGE_SIGNAL_WARNING: &str = "these are large-signal S-parameters: they hold only for the \
     levels and terminations they were computed with. Cascading, de-embedding, another reference \
     impedance, mixed mode, stability and passivity are the algebra of linear networks and give \
     wrong results with them";

/// Format of the number pairs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    /// Real and imaginary part: the only one without rounding.
    #[default]
    Ri,
    /// Magnitude and angle in degrees.
    Ma,
    /// 20 log10 of the magnitude, and the angle in degrees.
    Db,
}

/// The two generations of the format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    /// 1.0 and 1.1: option line and numbers.
    V1,
    /// 2.0 and 2.1: with keywords in brackets.
    V2,
}

/// Order of the four values of a two-port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TwoPortOrder {
    /// N11 N21 N12 N22: the rule of version 1.
    O21_12,
    /// N11 N12 N21 N22.
    O12_21,
}

/// Limits, checked before memory is taken, for callers that read untrusted files. The memory for the
/// result stays within a small multiple of the file size in any case, whatever the file claims about
/// itself: so there are none by default, but for the number of ports, whose square must be a number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadLimits {
    pub bytes: usize,
    pub ports: usize,
    /// Frequencies (network data and noise data each).
    pub points: usize,
}

impl Default for ReadLimits {
    fn default() -> ReadLimits {
        ReadLimits {
            bytes: usize::MAX,
            ports: 10_000,
            points: usize::MAX,
        }
    }
}

/// What the caller knows about a file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadOptions {
    /// Number of ports, usually from the file name (`.s4p`, see [`ports_from_name`]). Without it
    /// the number follows from the first frequency point; a file that contradicts it is an error.
    pub ports: Option<usize>,
    /// Order of two-port data where the file does not state it: version 1 files of tools that
    /// ignore the rule, version 2 files without `[Two-Port Data Order]`.
    pub order: Option<TwoPortOrder>,
    pub limits: ReadLimits,
}

/// Something the reader had to assume or ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    /// 1-based line; 0 = the whole file.
    pub line: usize,
    pub msg: String,
    /// The result may be wrong because of it; `false`: for information.
    pub warning: bool,
}

/// A file that was read.
#[derive(Clone, Debug)]
pub struct Touchstone {
    pub net: NPort,
    pub version: Version,
    /// The parameters in the file (`net` is S in any case).
    pub kind: Kind,
    pub format: Format,
    pub notices: Vec<Notice>,
}

/// The number of ports in a file name that ends in `.sNp` (any case); `None` for other names.
pub fn ports_from_name(name: &str) -> Option<usize> {
    let ext = name.rsplit_once('.')?.1.as_bytes();
    let (first, rest) = ext.split_first()?;
    let (last, digits) = rest.split_last()?;
    if !first.eq_ignore_ascii_case(&b's')
        || !last.eq_ignore_ascii_case(&b'p')
        || !digits.iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let n = std::str::from_utf8(digits).ok()?.parse().ok()?;
    (n > 0).then_some(n)
}
