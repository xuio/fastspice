//! The Touchstone reader: one pass over the lines, no recursion, no look-ahead.

use super::heading::{heading_unit, unit_name};
use super::{Format, Notice, ReadOptions, Touchstone, TwoPortOrder, Version};
use crate::convert::{Kind, renormalize_reflection, to_s};
use crate::dense::{ZERO, finite, scale};
use crate::mixed::mode_z0;
use crate::model::hz;
use crate::nport::check_modes;
use crate::{C64, Error, Mode, NPort, NoisePoint};

/// [`read_with`] with default options: the number of ports comes from the file.
pub fn read(bytes: &[u8]) -> Result<Touchstone, Error> {
    read_with(bytes, &ReadOptions::default())
}

/// Reads a file. Z, Y, H and G data (normalized in version 1) is converted to S for the reference
/// resistances of the file.
///
/// Accepted beyond the specification, because it can only mean one thing: any line ends (LF, CR LF,
/// CR), tabs, a byte order mark, comments in any encoding, frequency points of version 1 split over
/// lines in any way or on one long line, keywords of version 2 in any order before `[Network
/// Data]`, `-inf` as a dB value. With a notice: later option lines that differ (ignored, as
/// specified), no `[End]`, lines that start with `*` before the data of version 1 (no number, option
/// or keyword starts so), comment lines in quotation marks (`"! a, b"`), a typographic minus sign
/// before a number. With a warning: no option line (the one complete option text in the comments
/// before the data is used, else the documented defaults GHz, S, MA, 50 ohm); a heading of the columns
/// in a comment line that names another frequency unit than the option line, which counts.
///
/// Errors, never a guess: values that are not finite numbers, frequencies that do not rise, a
/// number of values that does not fit the number of ports, a two-port of version 2 without
/// `[Two-Port Data Order]` (unless [`ReadOptions::order`] is given), unknown keywords and options,
/// version 1.1 Z/Y/H/G data with different resistances (its normalization is not defined), Z/Y/H/G
/// data without an S matrix, and anything above the limits.
pub fn read_with(bytes: &[u8], opt: &ReadOptions) -> Result<Touchstone, Error> {
    if bytes.len() > opt.limits.bytes {
        return Err(Error::new(format!(
            "the file has {} bytes; the limit is {}",
            bytes.len(),
            opt.limits.bytes
        )));
    }
    if bytes.starts_with(b"\xff\xfe") || bytes.starts_with(b"\xfe\xff") {
        return Err(Error::new(
            "this is UTF-16 text; save the file as plain text (ASCII or UTF-8)",
        ));
    }
    let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let mut r = Reader::new(opt);
    let mut rest = text;
    let mut line = 0;
    while !rest.is_empty() {
        line += 1;
        let end = (rest.iter().position(|c| matches!(c, b'\n' | b'\r'))).unwrap_or(rest.len());
        let (l, tail) = rest.split_at(end);
        rest = if tail.starts_with(b"\r\n") {
            &tail[2..]
        } else {
            tail.get(1..).unwrap_or(&[])
        };
        let mark = l.iter().position(|c| *c == b'!');
        let (l, comment) = l.split_at(mark.unwrap_or(l.len()));
        // 0x1a: end-of-file mark of old DOS programs
        let l = trim(l.strip_suffix(b"\x1a").unwrap_or(l));
        if l.is_empty() || l == b"\"" {
            r.comment(line, comment);
        }
        if l.is_empty() {
            continue;
        }
        r.line = line;
        if l == b"\"" && mark.is_some() {
            // spreadsheets write a comment line with a comma in it as "! text, text"
            r.assume(Assumed::Quote);
        } else if let Some(l) = (!l.is_ascii()).then(|| plain_minus(l)).flatten() {
            r.assume(Assumed::Minus);
            r.feed(&l)?;
        } else {
            r.feed(l)?;
        }
    }
    r.line = line;
    r.finish()
}

fn is_space(c: &u8) -> bool {
    matches!(c, b' ' | b'\t' | 0x0b | 0x0c)
}

fn trim(mut l: &[u8]) -> &[u8] {
    while let [a, t @ ..] = l
        && is_space(a)
    {
        l = t;
    }
    while let [t @ .., a] = l
        && is_space(a)
    {
        l = t;
    }
    l
}

fn words(l: &[u8]) -> impl Iterator<Item = &[u8]> + Clone {
    l.split(is_space).filter(|w| !w.is_empty())
}

/// The line with every typographic minus sign that stands where the sign of a number can stand (before
/// a digit or a point; at the start of a word or after `e`) written as `-`; `None` if it has none.
/// U+2212, U+FF0D and U+2013 in UTF-8, the minus of Shift-JIS (JIS X 0208, 1-61) and the en dash of
/// Windows-1252: in that place they mean nothing else.
fn plain_minus(l: &[u8]) -> Option<Vec<u8>> {
    const SIGNS: [&[u8]; 5] = [
        b"\xe2\x88\x92",
        b"\xef\xbc\x8d",
        b"\xe2\x80\x93",
        b"\x81\x7c",
        b"\x96",
    ];
    let mut out = Vec::with_capacity(l.len());
    let mut found = false;
    let mut rest = l;
    while let [c, tail @ ..] = rest {
        let place = out
            .last()
            .is_none_or(|p| is_space(p) || matches!(p, b'e' | b'E'));
        let number = |t: &[u8]| matches!(t.first(), Some(b'0'..=b'9' | b'.'));
        let sign = (SIGNS.iter())
            .filter_map(|m| rest.strip_prefix(*m))
            .find(|t| number(t));
        if let (true, Some(t)) = (place, sign) {
            out.push(b'-');
            (found, rest) = (true, t);
        } else {
            out.push(*c);
            rest = tail;
        }
    }
    found.then_some(out)
}

/// Text of the file for a message: printable, at most 40 characters.
fn show(w: &[u8]) -> String {
    let mut s: String = (w.iter().take(40))
        .flat_map(|c| std::ascii::escape_default(*c))
        .map(char::from)
        .collect();
    if w.len() > 40 {
        s.push_str("...");
    }
    s
}

/// A decimal number; `None` for anything else (also `nan`, `inf`, hexadecimal). May overflow to inf.
fn decimal(w: &[u8]) -> Option<f64> {
    if !(w.iter()).all(|c| matches!(c, b'0'..=b'9' | b'+' | b'-' | b'.' | b'e' | b'E')) {
        return None;
    }
    std::str::from_utf8(w).ok()?.parse().ok()
}

/// `w * 10^exp` with one rounding: the exponent is changed in the text, so 5.1 GHz is the double
/// next to 5.1e9.
fn decimal_shifted(w: &[u8], exp: i64) -> Option<f64> {
    let v = decimal(w)?;
    if exp == 0 {
        return Some(v);
    }
    let t = std::str::from_utf8(w).ok()?;
    let (m, e) = t.split_once(['e', 'E']).unwrap_or((t, "0"));
    match e.parse::<i64>() {
        Ok(e) if e.abs() < 1_000_000 => format!("{m}e{}", e + exp).parse().ok(),
        // far outside the range of doubles either way: 0 or inf
        _ => Some(v),
    }
}

/// `(cos, sin)` of an angle in degrees, exact at multiples of 90.
fn cis_deg(a: f64) -> C64 {
    let a = fs_libm::fmod(a, 360.0);
    let q = (a / 90.0).round();
    let (s, c) = fs_libm::sincos((a - 90.0 * q) * (std::f64::consts::PI / 180.0));
    match (q as i64).rem_euclid(4) {
        0 => C64::new(c, s),
        1 => C64::new(-s, c),
        2 => C64::new(-c, -s),
        _ => C64::new(s, -c),
    }
}

fn to_complex(a: f64, b: f64, format: Format) -> C64 {
    match format {
        Format::Ri => C64::new(a, b),
        Format::Ma => scale(cis_deg(b), a),
        Format::Db => scale(cis_deg(b), fs_libm::pow(10.0, a / 20.0)),
    }
}

#[derive(Clone, Debug, PartialEq)]
struct OptionLine {
    /// Decimal exponent of the frequency unit.
    exp: i64,
    kind: Kind,
    format: Format,
    /// One value, or one per port (version 1.1).
    r: Vec<f64>,
}

impl Default for OptionLine {
    fn default() -> OptionLine {
        OptionLine {
            exp: 9,
            kind: Kind::S,
            format: Format::Ma,
            r: vec![50.0],
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Header,
    /// Between `[Begin Information]` and `[End Information]`.
    Information,
    Network,
    Noise,
    End,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Triangle {
    Full,
    Lower,
    Upper,
}

/// Keyword whose arguments may go on in the next lines.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Open {
    No,
    Reference,
    Mixed,
}

/// What is accepted beyond the format and reported once per file.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Assumed {
    Star,
    Quote,
    Minus,
}

struct Reader<'a> {
    opt: &'a ReadOptions,
    line: usize,
    phase: Phase,
    version: Version,
    notices: Vec<Notice>,
    seen: Vec<String>,
    assumed: Vec<Assumed>,
    option: Option<OptionLine>,
    /// The option line names a frequency unit.
    unit_given: bool,
    /// The different complete option texts in comments (at most two), for a file without the line.
    commented: Vec<(usize, OptionLine, String)>,
    /// `option` is one of them.
    from_comment: bool,
    /// The frequency units in headings of the columns (decimal exponents), each with its first line.
    headings: Vec<(usize, i64)>,
    /// The marker of large-signal data and the comments that belong to it.
    large: Vec<String>,
    open: Open,
    n: Option<usize>,
    order: Option<TwoPortOrder>,
    points: Option<usize>,
    noise_points: Option<usize>,
    reference: Vec<f64>,
    /// Line of `[Reference]` / `[Mixed-Mode Order]`, for messages.
    reference_line: usize,
    mixed_line: usize,
    triangle: Triangle,
    modes: Vec<Mode>,
    /// Reference resistance per row, set when the network data starts and n is known.
    z0: Vec<f64>,
    /// Numbers of the current frequency point (frequency first) and the line where it starts.
    cur: Vec<f64>,
    cur_line: usize,
    f: Vec<f64>,
    s: Vec<C64>,
    noise: Vec<NoisePoint>,
}

impl<'a> Reader<'a> {
    fn new(opt: &'a ReadOptions) -> Reader<'a> {
        Reader {
            opt,
            line: 0,
            phase: Phase::Header,
            version: Version::V1,
            notices: Vec::new(),
            seen: Vec::new(),
            assumed: Vec::new(),
            option: None,
            unit_given: false,
            commented: Vec::new(),
            from_comment: false,
            headings: Vec::new(),
            large: Vec::new(),
            open: Open::No,
            n: None,
            order: None,
            points: None,
            noise_points: None,
            reference: Vec::new(),
            reference_line: 0,
            mixed_line: 0,
            triangle: Triangle::Full,
            modes: Vec::new(),
            z0: Vec::new(),
            cur: Vec::new(),
            cur_line: 0,
            f: Vec::new(),
            s: Vec::new(),
            noise: Vec::new(),
        }
    }

    fn err<T>(&self, msg: impl Into<String>) -> Result<T, Error> {
        Err(Error::at(self.line, msg))
    }

    fn notice(&mut self, line: usize, msg: impl Into<String>) {
        self.notices.push(Notice {
            line,
            msg: msg.into(),
            warning: false,
        });
    }

    fn warning(&mut self, line: usize, msg: String) {
        self.notices.push(Notice {
            line,
            msg,
            warning: true,
        });
    }

    /// The option text at the end of a comment (`!# Hz S RI R 50`): with unit, parameter and format,
    /// and nothing but options after the `#`.
    fn option_text(&self, l: &[u8]) -> Option<(OptionLine, String)> {
        let at = l.iter().rposition(|c| *c == b'#')?;
        let text = trim(l[at + 1..].split(|c| *c == b'"').next()?);
        let has =
            |all: &[&[u8]]| words(text).any(|w| all.iter().any(|x| w.eq_ignore_ascii_case(x)));
        let complete = has(&[b"HZ", b"KHZ", b"MHZ", b"GHZ"])
            && has(&[b"S", b"Y", b"Z", b"H", b"G"])
            && has(&[b"RI", b"MA", b"DB"]);
        let o = complete.then(|| self.parse_options(text).ok()).flatten()?;
        Some((o, format!("# {}", show(text))))
    }

    /// The file has no option line: the one in a comment, else the defaults.
    fn no_option_line(&mut self) {
        let mut texts = std::mem::take(&mut self.commented);
        if texts.len() == 1
            && let Some((line, o, text)) = texts.pop()
        {
            self.warning(
                line,
                format!(
                    "there is no option line; the text \"{text}\" in this comment is used as one; if \
                     that is wrong, add the option line"
                ),
            );
            self.option = Some(o);
            (self.unit_given, self.from_comment) = (true, true);
            return;
        }
        let why = if texts.is_empty() {
            ""
        } else {
            ", and comments hold different ones"
        };
        self.warning(
            self.line,
            format!(
                "there is no option line (#){why}; the defaults GHz, S, MA, R 50 are used; if that is \
                 wrong, add the option line"
            ),
        );
    }

    /// A comment line: before the data it may be the heading of the columns, or hold the option line.
    fn comment(&mut self, line: usize, l: &[u8]) {
        let text = trim(l.strip_prefix(b"!").unwrap_or(l));
        if text.starts_with(super::LARGE_SIGNAL.as_bytes())
            && self
                .notices
                .iter()
                .all(|n| n.msg != super::LARGE_SIGNAL_WARNING)
        {
            self.warning(line, super::LARGE_SIGNAL_WARNING.into());
        }
        // the marker and the lines that belong to it go with the network into the next file
        if text.starts_with(super::LARGE_SIGNAL.as_bytes())
            || (!self.large.is_empty() && belongs(text))
        {
            self.large.push(String::from_utf8_lossy(text).into_owned());
        }
        if self.phase == Phase::Header
            && self.option.is_none()
            && self.commented.len() < 2
            && let Some((o, text)) = self.option_text(l)
            && self.commented.iter().all(|c| c.1 != o)
        {
            self.commented.push((line, o, text));
        }
        if matches!(self.phase, Phase::Header | Phase::Network)
            && self.f.is_empty()
            && self.cur.is_empty()
            && let Some(exp) = heading_unit(l)
            && self.headings.iter().all(|h| h.1 != exp)
        {
            self.headings.push((line, exp));
        }
    }

    /// The warning about a heading with another frequency unit than the one that was used.
    fn check_unit(&mut self) {
        let used = self.options().exp;
        if self.headings.iter().any(|h| h.1 == used) {
            return;
        }
        let (Some(&(line, exp)), Some(first), Some(last)) =
            (self.headings.first(), self.f.first(), self.f.last())
        else {
            return;
        };
        let unit = unit_name(used);
        let (says, cure) = match (&self.option, self.unit_given) {
            (Some(_), true) if self.from_comment => (
                format!("the option text in the comment says {unit}"),
                "add the option line",
            ),
            (Some(_), true) => (
                format!("the option line says {unit}"),
                "correct the option line",
            ),
            (Some(_), false) => (
                format!("the option line names no frequency unit, which means {unit}"),
                "add the unit to the option line",
            ),
            (None, _) => (
                format!("there is no option line, which means {unit}"),
                "add an option line",
            ),
        };
        let msg = format!(
            "{says}, the column heading says {}: read as {unit} ({} to {}); if that is wrong, {cure}",
            unit_name(exp),
            hz(*first),
            hz(*last),
        );
        self.warning(line, msg);
    }

    /// A notice at the first line that needs it.
    fn assume(&mut self, what: Assumed) {
        if self.assumed.contains(&what) {
            return;
        }
        self.assumed.push(what);
        self.notice(
            self.line,
            match what {
                Assumed::Star => {
                    "lines that start with * are taken as comments (the comment sign of the \
                     format is !)"
                }
                Assumed::Quote => "lines in quotation marks that start with ! are taken as comments",
                Assumed::Minus => {
                    "a typographic minus sign is read as - (the format allows ASCII characters only)"
                }
            },
        );
    }

    fn options(&self) -> OptionLine {
        self.option.clone().unwrap_or_default()
    }

    /// One line without comment and surrounding blanks, not empty.
    fn feed(&mut self, l: &[u8]) -> Result<(), Error> {
        if self.phase == Phase::Information {
            // free text, except for its end mark
            if l[0] == b'[' && self.keyword(l).is_ok_and(|k| k.0 == "end information") {
                self.phase = Phase::Header;
            }
            return Ok(());
        }
        if self.phase == Phase::End {
            return self.err("there is text after [End]");
        }
        match l[0] {
            b'*' if self.version == Version::V1 && self.phase == Phase::Header => {
                self.assume(Assumed::Star);
                self.comment(self.line, l);
                Ok(())
            }
            b'#' => self.option_line(&l[1..]),
            b'[' => self.keyword_line(l),
            _ => match (self.phase, self.version) {
                (Phase::Header, Version::V1) => {
                    self.begin_network()?;
                    self.data_line(l)
                }
                (Phase::Header, Version::V2) => self.argument_line(l),
                (Phase::Noise, _) => self.noise_line(l),
                _ => self.data_line(l),
            },
        }
    }

    // ---- header ----

    fn option_line(&mut self, l: &[u8]) -> Result<(), Error> {
        if (self.option.is_none() || self.from_comment) && self.phase != Phase::Header {
            return self.err("the option line (#) must come before the data");
        }
        if self.option.is_some() {
            // only the first option line counts (specification, "Option Line")
            if self.parse_options(l).ok() != self.option {
                self.notice(self.line, "a second, different option line (#) is ignored");
            }
            return Ok(());
        }
        self.open = Open::No;
        self.option = Some(self.parse_options(l)?);
        let unit = |w: &[u8]| w.len() > 1 && w.to_ascii_uppercase().ends_with(b"HZ");
        self.unit_given = words(l).any(unit);
        Ok(())
    }

    fn parse_options(&self, l: &[u8]) -> Result<OptionLine, Error> {
        let mut o = OptionLine::default();
        let mut set = [false; 4];
        let mut it = words(l).peekable();
        while let Some(w) = it.next() {
            let (slot, name) = match w.to_ascii_uppercase().as_slice() {
                b"HZ" => {
                    o.exp = 0;
                    (0, "frequency unit")
                }
                b"KHZ" => {
                    o.exp = 3;
                    (0, "frequency unit")
                }
                b"MHZ" => {
                    o.exp = 6;
                    (0, "frequency unit")
                }
                b"GHZ" => {
                    o.exp = 9;
                    (0, "frequency unit")
                }
                k @ (b"S" | b"Z" | b"Y" | b"H" | b"G") => {
                    o.kind = match k[0] {
                        b'S' => Kind::S,
                        b'Z' => Kind::Z,
                        b'Y' => Kind::Y,
                        b'H' => Kind::H,
                        _ => Kind::G,
                    };
                    (1, "parameter")
                }
                k @ (b"RI" | b"MA" | b"DB") => {
                    o.format = match k {
                        b"RI" => Format::Ri,
                        b"MA" => Format::Ma,
                        _ => Format::Db,
                    };
                    (2, "number format")
                }
                b"R" => {
                    o.r.clear();
                    while let Some(x) = it.peek().and_then(|w| decimal(w)) {
                        if o.r.len() >= self.opt.limits.ports {
                            return self.err(format!(
                                "more than {} reference resistances",
                                self.opt.limits.ports
                            ));
                        }
                        o.r.push(self.resistance(x)?);
                        it.next();
                    }
                    if o.r.is_empty() {
                        return self.err(
                            "R in the option line needs a real number > 0 (complex reference \
                             impedances are not part of the format)",
                        );
                    }
                    (3, "reference resistance")
                }
                _ => {
                    return self.err(format!(
                        "\"{}\" is not an option; expected # [Hz|kHz|MHz|GHz] [S|Y|Z|G|H] \
                         [DB|MA|RI] [R n]",
                        show(w)
                    ));
                }
            };
            if std::mem::replace(&mut set[slot], true) {
                return self.err(format!("the option line has two entries for the {name}"));
            }
        }
        if o.r.len() > 1 && self.version == Version::V2 {
            return self.err(
                "version 2 gives one resistance in the option line; one per port belongs in \
                 [Reference]",
            );
        }
        Ok(o)
    }

    fn resistance(&self, x: f64) -> Result<f64, Error> {
        if x.is_finite() && x > 0.0 {
            Ok(x)
        } else {
            self.err(format!("a reference resistance must be > 0, not {x:?}"))
        }
    }

    /// Splits `[Name of Keyword] arguments`; the name in lower case with single blanks.
    fn keyword<'l>(&self, l: &'l [u8]) -> Result<(String, &'l [u8]), Error> {
        let Some(end) = l.iter().position(|c| *c == b']') else {
            return self.err(format!("\"{}\" has no closing bracket", show(l)));
        };
        let name = (words(&l[1..end]))
            .map(|w| {
                String::from_utf8_lossy(w)
                    .to_ascii_lowercase()
                    .replace('-', " ")
            })
            .collect::<Vec<_>>()
            .join(" ");
        Ok((name, trim(&l[end + 1..])))
    }

    fn count(&self, args: &[u8], what: &str, limit: usize) -> Result<usize, Error> {
        let mut it = words(args);
        let v = (it.next())
            .filter(|w| w.iter().all(u8::is_ascii_digit))
            .and_then(|w| std::str::from_utf8(w).ok()?.parse::<u128>().ok());
        match (v, it.next()) {
            (Some(v), None) if v > 0 && v <= limit as u128 => Ok(v as usize),
            (Some(v), None) if v > 0 => self.err(format!("{v} {what}; the limit is {limit}")),
            _ => self.err(format!(
                "the number of {what} must be one whole number > 0, not \"{}\"",
                show(args)
            )),
        }
    }

    fn keyword_line(&mut self, l: &[u8]) -> Result<(), Error> {
        let (name, args) = self.keyword(l)?;
        let k = name.as_str();
        if k == "version" {
            if self.option.is_some() || self.phase != Phase::Header || !self.seen.is_empty() {
                return self.err("[Version] must be the first line of the file");
            }
            if !matches!(args, b"2.0" | b"2.1") {
                return self.err(format!(
                    "version \"{}\" is not supported (2.0 and 2.1 are)",
                    show(args)
                ));
            }
            self.version = Version::V2;
            self.seen.push(name);
            return Ok(());
        }
        if self.version == Version::V1 {
            return self.err(format!(
                "keyword \"{}\" in a file that does not start with [Version]",
                show(l)
            ));
        }
        self.open = Open::No;
        let limits = self.opt.limits;
        if self.phase != Phase::Header {
            self.point_must_be_complete()?;
            match k {
                "noise data" if self.phase == Phase::Network => {
                    self.network_must_be_complete()?;
                    if self.n != Some(2) || !self.modes.is_empty() {
                        return self.err("noise data needs two single-ended ports");
                    }
                    if self.noise_points.is_none() {
                        return self.err("[Noise Data] without [Number of Noise Frequencies]");
                    }
                    self.phase = Phase::Noise;
                    return self.no_arguments(args);
                }
                "end" => {
                    self.network_must_be_complete()?;
                    self.phase = Phase::End;
                    return self.no_arguments(args);
                }
                _ => return self.err(format!("\"{}\" is not expected here", show(l))),
            }
        }
        if self.seen.contains(&name) {
            return self.err(format!("\"{}\" appears twice", show(l)));
        }
        match k {
            "number of ports" => {
                let n = self.count(args, "ports", limits.ports)?;
                if let Some(m) = self.opt.ports
                    && m != n
                {
                    return self.err(format!("the file has {n} ports, but {m} were expected"));
                }
                self.n = Some(n);
            }
            "two port data order" | "two port order" => {
                self.order = Some(match args {
                    b"21_12" => TwoPortOrder::O21_12,
                    b"12_21" => TwoPortOrder::O12_21,
                    _ => {
                        return self.err(format!(
                            "the two-port data order must be 12_21 or 21_12, not \"{}\"",
                            show(args)
                        ));
                    }
                });
            }
            "number of frequencies" => {
                self.points = Some(self.count(args, "frequencies", limits.points)?);
            }
            "number of noise frequencies" => {
                self.noise_points = Some(self.count(args, "noise frequencies", limits.points)?);
            }
            "matrix format" => {
                self.triangle = match args.to_ascii_lowercase().as_slice() {
                    b"full" => Triangle::Full,
                    b"lower" => Triangle::Lower,
                    b"upper" => Triangle::Upper,
                    _ => {
                        return self.err(format!(
                            "the matrix format must be Full, Lower or Upper, not \"{}\"",
                            show(args)
                        ));
                    }
                };
            }
            "reference" => {
                self.open = Open::Reference;
                self.reference_line = self.line;
                self.argument_line(args)?;
            }
            "mixed mode order" => {
                self.open = Open::Mixed;
                self.mixed_line = self.line;
                self.argument_line(args)?;
            }
            "begin information" => {
                self.no_arguments(args)?;
                self.phase = Phase::Information;
            }
            "network data" => {
                self.no_arguments(args)?;
                self.begin_network()?;
            }
            _ => return self.err(format!("unknown keyword \"{}\"", show(l))),
        }
        self.seen.push(name);
        Ok(())
    }

    fn no_arguments(&self, args: &[u8]) -> Result<(), Error> {
        if args.is_empty() {
            return Ok(());
        }
        self.err(format!(
            "\"{}\" after a keyword without arguments; data starts on the next line",
            show(args)
        ))
    }

    /// Arguments of `[Reference]` or `[Mixed-Mode Order]`, which may span lines.
    fn argument_line(&mut self, l: &[u8]) -> Result<(), Error> {
        for w in words(l) {
            let count = match self.open {
                Open::No => {
                    return self.err(format!(
                        "\"{}\" is not expected before [Network Data]",
                        show(l)
                    ));
                }
                Open::Reference => {
                    let Some(x) = decimal(w) else {
                        return self.err(format!("\"{}\" is not a resistance", show(w)));
                    };
                    let x = self.resistance(x)?;
                    self.reference.push(x);
                    self.reference.len()
                }
                Open::Mixed => {
                    let Some(m) = descriptor(w) else {
                        return self.err(format!(
                            "\"{}\" is not a mode; expected S<port>, D<port>,<port> or \
                             C<port>,<port>",
                            show(w)
                        ));
                    };
                    self.modes.push(m);
                    self.modes.len()
                }
            };
            if count > self.opt.limits.ports {
                return self.err(format!(
                    "more entries than the limit of {} ports",
                    self.opt.limits.ports
                ));
            }
        }
        Ok(())
    }

    // ---- network data ----

    /// The header is complete.
    fn begin_network(&mut self) -> Result<(), Error> {
        if self.option.is_none() {
            self.no_option_line();
        }
        self.phase = Phase::Network;
        if self.version == Version::V1 {
            if let Some(n) = self.opt.ports {
                self.set_ports(n)?;
            }
            return Ok(());
        }
        let Some(n) = self.n else {
            return self.err("[Number of Ports] is missing");
        };
        if self.points.is_none() {
            return self.err("[Number of Frequencies] is missing");
        }
        if n == 2 && self.triangle == Triangle::Full && self.order.is_none() {
            self.order = self.opt.order;
            if self.order.is_none() {
                return self.err(
                    "[Two-Port Data Order] is missing: without it S21 and S12 cannot be told apart",
                );
            }
        }
        if n != 2 && self.order.is_some() {
            self.notice(
                0,
                "[Two-Port Data Order] is ignored: the file has not two ports",
            );
        }
        if self.noise_points.is_some() && n != 2 {
            return self.err("noise data needs two single-ended ports");
        }
        self.set_ports(n)
    }

    /// Fixes the number of ports and what depends on it.
    fn set_ports(&mut self, n: usize) -> Result<(), Error> {
        if n == 0 || n > self.opt.limits.ports {
            return self.err(format!("{n} ports; the limit is {}", self.opt.limits.ports));
        }
        let o = self.options();
        if matches!(o.kind, Kind::H | Kind::G) && (n != 2 || !self.modes.is_empty()) {
            return self.err("H and G parameters need two single-ended ports");
        }
        let r = if self.reference_line > 0 {
            if self.reference.len() != n {
                return Err(Error::at(
                    self.reference_line,
                    format!(
                        "[Reference] has {} values for {n} ports",
                        self.reference.len()
                    ),
                ));
            }
            self.reference.clone()
        } else if o.r.len() == 1 {
            vec![o.r[0]; n]
        } else if o.r.len() == n {
            o.r.clone()
        } else {
            return self.err(format!(
                "the option line has {} reference resistances for {n} ports",
                o.r.len()
            ));
        };
        if self.version == Version::V1 && o.kind != Kind::S && r.iter().any(|x| *x != r[0]) {
            return self.err(
                "Z, Y, H or G data of version 1 is normalized to one resistance; with different \
                 resistances per port its meaning is not defined",
            );
        }
        self.z0 = if self.mixed_line > 0 {
            check_modes(n, &self.modes)
                .map_err(|m| Error::at(self.mixed_line, format!("[Mixed-Mode Order]: {m}")))?;
            mode_z0(&self.modes, &r).map_err(|e| Error::at(self.mixed_line, e.msg))?
        } else {
            r
        };
        self.n = Some(n);
        Ok(())
    }

    /// Values per frequency point, with the frequency.
    fn per_point(&self, n: usize) -> usize {
        match self.triangle {
            Triangle::Full => 1 + 2 * n * n,
            _ => 1 + n * (n + 1),
        }
    }

    fn data_line(&mut self, l: &[u8]) -> Result<(), Error> {
        let count = words(l).count();
        if self.n.is_none() && !self.cur.is_empty() && count % 2 == 1 {
            // a line with an odd number of values starts with a frequency: the first point is full
            self.infer_ports()?;
        }
        if self.cur.is_empty() {
            self.cur_line = self.line;
            // version 1: the noise block starts where the frequency does not rise any more
            if self.version == Version::V1
                && self.n == Some(2)
                && count == 5
                && let (Some(last), Some(w)) = (self.f.last(), words(l).next())
                && self.frequency(w)? <= *last
            {
                self.phase = Phase::Noise;
                return self.noise_line(l);
            }
        }
        // without a known number of ports the largest allowed one bounds the memory
        let per = self.per_point(self.n.unwrap_or(self.opt.limits.ports));
        for w in words(l) {
            if self.cur.len() == per {
                let f = self.cur[0];
                return match self.n {
                    Some(n) => self.err(format!(
                        "{n} ports need {per} numbers per frequency, but the point at {f} Hz \
                         (from line {}) has more",
                        self.cur_line
                    )),
                    None => self.err(format!(
                        "more ports than the limit of {}",
                        self.opt.limits.ports
                    )),
                };
            }
            let x = if self.cur.is_empty() {
                let x = self.frequency(w)?;
                if let Some(last) = self.f.last()
                    && x <= *last
                {
                    return self.err(format!("frequencies must rise: {x} Hz follows {last} Hz"));
                }
                x
            } else {
                self.value(w, self.cur.len() % 2 == 1)?
            };
            self.cur.push(x);
        }
        if self.n.is_some() && self.cur.len() == per {
            self.point()?;
        }
        Ok(())
    }

    fn frequency(&self, w: &[u8]) -> Result<f64, Error> {
        match decimal_shifted(w, self.option.as_ref().map_or(9, |o| o.exp)) {
            Some(x) if x.is_finite() && x >= 0.0 => Ok(x),
            _ => self.err(format!("\"{}\" is not a frequency", show(w))),
        }
    }

    /// One number of the network data; `first` = first of a pair.
    fn value(&self, w: &[u8], first: bool) -> Result<f64, Error> {
        match decimal(w) {
            Some(x) if x.is_finite() => Ok(x),
            None if first
                && self.option.as_ref().map(|o| o.format) == Some(Format::Db)
                && w.eq_ignore_ascii_case(b"-inf") =>
            {
                Ok(f64::NEG_INFINITY)
            }
            _ => self.err(format!("\"{}\" is not a finite number", show(w))),
        }
    }

    /// The number of ports from the size of the first frequency point.
    fn infer_ports(&mut self) -> Result<(), Error> {
        let cells = self.cur.len() / 2;
        let n = cells.isqrt();
        if self.cur.len() % 2 == 0 || n * n != cells || n == 0 {
            return self.err(format!(
                "the first frequency point (from line {}) has {} numbers; that fits no number of \
                 ports (1 + 2 n^2 are needed)",
                self.cur_line,
                self.cur.len()
            ));
        }
        self.set_ports(n)?;
        self.point()
    }

    /// A complete frequency point: to a full matrix, to S.
    fn point(&mut self) -> Result<(), Error> {
        let (Some(n), o) = (self.n, self.options()) else {
            return Ok(());
        };
        let limit = self.points.unwrap_or(self.opt.limits.points);
        if self.f.len() >= limit {
            return self.err(match self.points {
                Some(p) => format!("more data than the {p} frequencies of [Number of Frequencies]"),
                None => format!("more than {limit} frequencies"),
            });
        }
        let mut m = vec![ZERO; n * n];
        let mut v = (self.cur[1..].chunks_exact(2)).map(|p| to_complex(p[0], p[1], o.format));
        let order = self
            .order
            .or(self.opt.order)
            .unwrap_or(TwoPortOrder::O21_12);
        for i in 0..n {
            let cols = match self.triangle {
                Triangle::Full => 0..n,
                Triangle::Lower => 0..i + 1,
                Triangle::Upper => i..n,
            };
            for j in cols {
                let x = v.next().unwrap_or(ZERO);
                if self.triangle != Triangle::Full {
                    m[j * n + i] = x;
                } else if n == 2 && order == TwoPortOrder::O21_12 {
                    m[j * n + i] = x;
                    continue;
                }
                m[i * n + j] = x;
            }
        }
        if !m.iter().all(|x| finite(*x)) {
            return Err(Error::at(
                self.cur_line,
                format!("a value at {} Hz is too large", self.cur[0]),
            ));
        }
        if self.version == Version::V1 {
            // normalized to R: ohm values are R times, 1/ohm values 1/R times the number
            let r = self.z0[0];
            match o.kind {
                Kind::S => {}
                Kind::Z => m.iter_mut().for_each(|x| *x = scale(*x, r)),
                Kind::Y => m.iter_mut().for_each(|x| *x = scale(*x, 1.0 / r)),
                Kind::H => (m[0], m[3]) = (scale(m[0], r), scale(m[3], 1.0 / r)),
                Kind::G => (m[0], m[3]) = (scale(m[0], 1.0 / r), scale(m[3], r)),
            }
        }
        let s = to_s(o.kind, &m, &self.z0).filter(|s| s.iter().all(|x| finite(*x)));
        let Some(s) = s else {
            return Err(Error::at(
                self.cur_line,
                format!(
                    "the {:?} matrix at {} Hz has no S matrix (singular with the reference \
                     resistances)",
                    o.kind, self.cur[0]
                ),
            ));
        };
        if self.s.try_reserve(s.len()).is_err() || self.f.try_reserve(1).is_err() {
            return self.err("not enough memory for the data");
        }
        self.s.extend(s);
        self.f.push(self.cur[0]);
        self.cur.clear();
        Ok(())
    }

    fn point_must_be_complete(&self) -> Result<(), Error> {
        match self.n {
            Some(n) if !self.cur.is_empty() => self.err(format!(
                "the frequency point at {} Hz (from line {}) has {} numbers; {n} ports need {}",
                self.cur[0],
                self.cur_line,
                self.cur.len(),
                self.per_point(n)
            )),
            _ => Ok(()),
        }
    }

    fn network_must_be_complete(&self) -> Result<(), Error> {
        match self.points {
            Some(p) if p != self.f.len() => self.err(format!(
                "the file has {} frequencies; [Number of Frequencies] says {p}",
                self.f.len()
            )),
            _ => Ok(()),
        }
    }

    // ---- noise data ----

    fn noise_line(&mut self, l: &[u8]) -> Result<(), Error> {
        let mut v = [0.0; 5];
        let count = words(l).count();
        if count != 5 {
            return self.err(format!(
                "a line of noise data has 5 numbers (frequency, minimum noise figure, magnitude \
                 and angle of the optimum reflection, noise resistance), this one has {count}"
            ));
        }
        for (i, w) in words(l).enumerate() {
            v[i] = if i == 0 {
                self.frequency(w)?
            } else {
                match decimal(w) {
                    Some(x) if x.is_finite() => x,
                    _ => return self.err(format!("\"{}\" is not a finite number", show(w))),
                }
            };
        }
        if let Some(p) = self.noise.last()
            && v[0] <= p.f
        {
            return self.err(format!(
                "noise frequencies must rise: {} Hz follows {} Hz",
                v[0], p.f
            ));
        }
        let limit = self.noise_points.unwrap_or(self.opt.limits.points);
        if self.noise.len() >= limit {
            return self.err(format!("more than {limit} noise frequencies"));
        }
        // The optimum reflection refers to the option line, whatever [Reference] says; the noise
        // resistance is normalized to the same value in version 1 only.
        let r = self.options().r[0];
        let gopt = renormalize_reflection(to_complex(v[2], v[3], Format::Ma), r, self.z0[0]);
        let rn = match self.version {
            Version::V1 => v[4] * r,
            Version::V2 => v[4],
        };
        if !(finite(gopt) && rn.is_finite()) {
            return self.err("a value is too large");
        }
        if self.noise.try_reserve(1).is_err() {
            return self.err("not enough memory for the data");
        }
        self.noise.push(NoisePoint {
            f: v[0],
            nfmin_db: v[1],
            gopt,
            rn,
        });
        Ok(())
    }

    // ---- end ----

    fn finish(mut self) -> Result<Touchstone, Error> {
        match self.phase {
            Phase::Header => return self.err("the file has no network data"),
            Phase::Information => return self.err("[End Information] is missing"),
            _ => {}
        }
        if self.n.is_none() && !self.cur.is_empty() {
            self.infer_ports()?;
        }
        self.point_must_be_complete()?;
        self.network_must_be_complete()?;
        if self.f.is_empty() {
            return self.err("the file has no network data");
        }
        if let Some(p) = self.noise_points
            && p != self.noise.len()
        {
            return self.err(format!(
                "the file has {} noise frequencies; [Number of Noise Frequencies] says {p}",
                self.noise.len()
            ));
        }
        if self.version == Version::V2 && self.phase != Phase::End {
            self.notice(self.line, "[End] is missing");
        }
        self.check_unit();
        let o = self.options();
        let mut net = NPort::new(self.f, self.z0, self.s)?.with_noise(self.noise)?;
        if !self.modes.is_empty() {
            net = net.with_modes(self.modes)?;
        }
        net = net.with_large_signal(self.large);
        Ok(Touchstone {
            net,
            version: self.version,
            kind: o.kind,
            format: o.format,
            notices: self.notices,
        })
    }
}

/// A comment that `.net ... hb --snp` writes below the marker of large-signal data.
fn belongs(text: &[u8]) -> bool {
    let t = String::from_utf8_lossy(text);
    (t.starts_with("port ") && t.contains(": driven alone with "))
        || t.starts_with("the ports have different frequencies")
        || t.starts_with("no solution, no row: ")
        || t.starts_with("step: ")
}

/// `S3`, `D1,2`, `C1,2` (1-based, any case).
fn descriptor(w: &[u8]) -> Option<Mode> {
    let (c, rest) = w.split_first()?;
    let port = |t: &str| -> Option<usize> {
        if !t.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        t.parse::<usize>().ok()?.checked_sub(1)
    };
    let t = std::str::from_utf8(rest).ok()?;
    match c.to_ascii_uppercase() {
        b'S' => Some(Mode::Single(port(t)?)),
        k @ (b'D' | b'C') => {
            let (a, b) = t.split_once(',')?;
            let (a, b) = (port(a)?, port(b)?);
            Some(if k == b'D' {
                Mode::Diff(a, b)
            } else {
                Mode::Common(a, b)
            })
        }
        _ => None,
    }
}
