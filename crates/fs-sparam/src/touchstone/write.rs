//! The Touchstone writer.

use super::{Format, Version};
use crate::dense::{abs, finite};
use crate::{C64, Error, Mode, NPort};
use std::fmt::Write as _;

/// Options of [`write`].
#[derive(Clone, Debug, Default)]
pub struct WriteOptions {
    pub format: Format,
    /// `None`: version 1 if it can hold the data, else version 2.0.
    pub version: Option<Version>,
    /// Comment lines for the head of the file. Do not put a date or a path here: the same run
    /// should give the same file.
    pub comments: Vec<String>,
}

/// A written file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    pub bytes: Vec<u8>,
    /// Version 2 is understood by fewer programs; callers should say so when it was needed.
    pub version: Version,
}

/// dB value written for a magnitude of 0: `10^(-6600/20)` is 0 in doubles, so it reads back
/// exactly (the format has no "minus infinity").
const DB_ZERO: f64 = -6600.0;

/// The shortest text that reads back to the same double.
fn num(o: &mut String, x: f64) {
    let a = x.abs();
    let _ = if a == 0.0 || (1e-4..1e16).contains(&a) {
        write!(o, "{x}")
    } else {
        write!(o, "{x:e}")
    };
}

fn angle(z: C64) -> f64 {
    fs_libm::atan2(z.im, z.re) * (180.0 / std::f64::consts::PI)
}

fn pair(o: &mut String, z: C64, format: Format) {
    let (a, b) = match format {
        Format::Ri => (z.re, z.im),
        Format::Ma => (abs(z), angle(z)),
        Format::Db => {
            let m = abs(z);
            let db = if m == 0.0 {
                DB_ZERO
            } else {
                20.0 * fs_libm::log10(m)
            };
            (db, angle(z))
        }
    };
    o.push(' ');
    num(o, a);
    o.push(' ');
    num(o, b);
}

/// Text for a comment line: printable ASCII only, one line per line of the input.
fn comment(o: &mut String, text: &str) {
    for l in text.lines() {
        o.push_str("! ");
        for c in l.chars() {
            if (' '..='~').contains(&c) {
                o.push(c);
            } else {
                o.extend(c.escape_default());
            }
        }
        o.push('\n');
    }
}

/// Writes S-parameters in Hz.
///
/// Version 1 has one reference resistance and no mixed mode, so ports with different resistances
/// and mixed-mode data need version 2. The option line always carries the reference of port 1,
/// because the noise block refers to that value in both versions (specification, "Noise Parameter
/// Data"). Real/imaginary data is written without rounding; magnitude and angle round once.
///
/// Errors: no frequencies, NaN or infinite values, or a requested version 1 that cannot hold the
/// data.
pub fn write(p: &NPort, opt: &WriteOptions) -> Result<Written, Error> {
    let n = p.n();
    let (f, z0) = (p.f(), p.line_z0()?);
    let Some(&last) = f.last() else {
        return Err(Error::new("there are no frequencies to write"));
    };
    if let Some(k) = (0..f.len()).find(|&k| !p.at(k).iter().all(|x| finite(*x))) {
        return Err(Error::new(format!(
            "S is not a finite number at {} Hz; such data cannot be written",
            f[k]
        )));
    }
    if opt.format != Format::Ri && !p.s().iter().all(|x| abs(*x).is_finite()) {
        return Err(Error::new(
            "a magnitude is too large for a double; write real/imaginary data",
        ));
    }
    let noise = p.noise();
    if let Some(q) =
        (noise.iter()).find(|q| !(q.nfmin_db.is_finite() && finite(q.gopt) && q.rn.is_finite()))
    {
        return Err(Error::new(format!(
            "the noise parameters are not finite at {} Hz",
            q.f
        )));
    }
    // reasons why version 1 cannot hold the data
    let why = if !p.modes().is_empty() {
        Some("mixed-mode data")
    } else if z0.iter().any(|r| *r != z0[0]) {
        Some("ports with different reference resistances")
    } else if noise.first().is_some_and(|q| q.f > last) {
        Some("noise data that starts above the last frequency of the network data")
    } else {
        None
    };
    let version = match (opt.version, why) {
        (Some(Version::V1), Some(why)) => {
            return Err(Error::new(format!("version 1 of the format has no {why}")));
        }
        (None, None) | (Some(Version::V1), None) => Version::V1,
        _ => Version::V2,
    };

    let mut o = String::new();
    for c in &opt.comments {
        comment(&mut o, c);
    }
    for c in p.large_signal() {
        comment(&mut o, c);
    }
    for (i, name) in p.names().iter().enumerate() {
        comment(
            &mut o,
            &format!("port {}: {}", i + 1, name.replace(['\n', '\r'], " ")),
        );
    }
    if version == Version::V2 {
        o.push_str("[Version] 2.0\n");
    }
    let format = match opt.format {
        Format::Ri => "RI",
        Format::Ma => "MA",
        Format::Db => "DB",
    };
    let _ = write!(o, "# HZ S {format} R ");
    num(&mut o, z0[0]);
    o.push('\n');
    if version == Version::V2 {
        let _ = writeln!(o, "[Number of Ports] {n}");
        if n == 2 {
            o.push_str("[Two-Port Data Order] 21_12\n");
        }
        let _ = writeln!(o, "[Number of Frequencies] {}", f.len());
        if !noise.is_empty() {
            let _ = writeln!(o, "[Number of Noise Frequencies] {}", noise.len());
        }
        o.push_str("[Reference]");
        for r in &z0 {
            o.push(' ');
            num(&mut o, *r);
        }
        o.push('\n');
        if !p.modes().is_empty() {
            o.push_str("[Mixed-Mode Order]");
            for m in p.modes() {
                let _ = match *m {
                    Mode::Single(a) => write!(o, " S{}", a + 1),
                    Mode::Diff(a, b) => write!(o, " D{},{}", a + 1, b + 1),
                    Mode::Common(a, b) => write!(o, " C{},{}", a + 1, b + 1),
                };
            }
            o.push('\n');
        }
        o.push_str("[Network Data]\n");
    }
    for (k, f) in f.iter().enumerate() {
        let s = p.at(k);
        num(&mut o, *f);
        if n == 2 {
            for x in [s[0], s[2], s[1], s[3]] {
                pair(&mut o, x, opt.format);
            }
            o.push('\n');
            continue;
        }
        for row in s.chunks_exact(n) {
            for four in row.chunks(4) {
                for x in four {
                    pair(&mut o, *x, opt.format);
                }
                o.push('\n');
            }
        }
    }
    if !noise.is_empty() {
        if version == Version::V2 {
            o.push_str("[Noise Data]\n");
        }
        for q in noise {
            num(&mut o, q.f);
            o.push(' ');
            num(&mut o, q.nfmin_db);
            pair(&mut o, q.gopt, Format::Ma);
            o.push(' ');
            // normalized in version 1, ohm in version 2
            let rn = match version {
                Version::V1 => q.rn / z0[0],
                Version::V2 => q.rn,
            };
            num(&mut o, rn);
            o.push('\n');
        }
    }
    if version == Version::V2 {
        o.push_str("[End]\n");
    }
    Ok(Written {
        bytes: o.into_bytes(),
        version,
    })
}
