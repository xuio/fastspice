//! The cards that write a file of a name of their own, and what `.loadbias` files gave.
//!
//! `.savebias` as LTspice 17.2.4 does it (black-box probes): the operating point, or with `time=`
//! the first time point from there on; of a `.step` deck the last point, or `step=N` counted from
//! 0; of a `.dc` sweep the first point, or the one nearest to `DC1=`.

use fs_ir::files::{SaveBias, WaveOut, dc_index};
use fs_ir::pcm::Samples;
use fs_ir::{Analysis, Circuit, SrcLoc, StepPoint, Wave, WaveKind};

use crate::Severity;
use crate::diag::Diags;
use crate::elab::{Elab, LErr, err};
use crate::lex::{kv, split_tokens};
use crate::library::{WaveFile, canonical, resolve_ci, separators};
use crate::step::StepSpec;

/// The file name of a card: the first word, quotes optional.
fn name_of(toks: &[String], card: &str) -> Result<String, LErr> {
    let n = toks.first().map_or("", |t| t.trim_matches(['"', '\'']));
    if n.is_empty() {
        return Err(err(
            &*format!("syntax:{}", &card[1..]),
            format!("{card} without a file"),
        ));
    }
    Ok(n.to_string())
}

/// One `.savebias` card.
pub(crate) fn savebias(e: &mut Elab, rest: &str, loc: SrcLoc) -> Result<SaveBias, LErr> {
    let bad = |m: String| err("syntax:savebias", format!(".savebias: {m}"));
    let toks = split_tokens(rest);
    let mut s = SaveBias {
        file: name_of(&toks, ".savebias")?,
        loc: Some(loc),
        ..SaveBias::default()
    };
    for t in &toks[1..] {
        let (key, v) = match kv(t) {
            Some((k, v)) => (k.to_ascii_lowercase(), Some(v)),
            None => (t.to_ascii_lowercase(), None),
        };
        let val = v.map(|v| e.eval_num_pub(v)).transpose()?;
        match (key.as_str(), val) {
            // LTspice writes the same file with and without the word
            ("internal", None) => {}
            ("repeat", None) => s.repeat = true,
            ("time", Some(v)) if v >= 0.0 && v.is_finite() => s.time = Some(v),
            ("time", Some(_)) => return Err(bad(format!("{t}: a time from 0 on"))),
            ("temp", Some(v)) => s.temp = Some(v),
            ("step", Some(v)) if v >= 0.0 && v.fract() == 0.0 && v < 1e9 => s.step = Some(v as u32),
            ("step", Some(_)) => {
                return Err(bad(format!(
                    "{t}: step= is the number of the .step point, counted from 0"
                )));
            }
            ("dc1" | "dc2" | "dc3", Some(v)) => {
                s.dc[usize::from(key.as_bytes()[2] - b'1')] = Some(v);
            }
            _ => return Err(bad(format!("unknown word {t}"))),
        }
    }
    if s.repeat && s.time.is_none_or(|t| t == 0.0) {
        return Err(bad("repeat needs time=".into()));
    }
    Ok(s)
}

/// One `.wave` card: `.wave FILE BITS RATE TRACE ...`.
pub(crate) fn wave(e: &mut Elab, rest: &str, loc: SrcLoc) -> Result<WaveOut, LErr> {
    let bad = |m: String| err("syntax:wave", format!(".wave: {m}"));
    let toks = split_tokens(rest);
    let file = name_of(&toks, ".wave")?;
    let [_, bits, rate, cols @ ..] = &toks[..] else {
        return Err(bad(
            "needs FILE BITS RATE TRACE ..., as `.wave out.wav 16 44.1k V(out)`".into(),
        ));
    };
    let (b, r) = (e.eval_num_pub(bits)?, e.eval_num_pub(rate)?.round());
    if !((1.0..=32.0).contains(&b) && b.fract() == 0.0) {
        return Err(bad(format!("{bits} bits: a whole number from 1 to 32")));
    }
    if !(1.0..=f64::from(u32::MAX)).contains(&r) {
        return Err(bad(format!("{rate}: not a number of samples per second")));
    }
    let mut out = WaveOut {
        file,
        loc: Some(loc),
        bits: b as u32,
        rate: r as u32,
        cols: Vec::new(),
        now: false,
    };
    for t in cols {
        let c: String = t.to_lowercase().split_whitespace().collect();
        let inner = c.split_once('(').and_then(|(f, x)| {
            let x = x.strip_suffix(')')?;
            (f.starts_with(['v', 'i']) && f.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(x)
        });
        if inner.is_none_or(|x| x.is_empty() || x.contains([',', '(', ')'])) {
            return Err(bad(format!(
                "{t}: only single traces are possible, V(node) or I(element); write another one \
                 with a B source"
            )));
        }
        out.cols.push(c);
    }
    if out.cols.is_empty() {
        return Err(bad(format!("{} has no trace", out.file)));
    }
    if out.cols.len() * out.bits.div_ceil(8) as usize > usize::from(u16::MAX) {
        return Err(bad(format!("{} has too many traces", out.file)));
    }
    // a source of the same deck plays it: looked up as the source does it (`\`, upper case); in a
    // virtual file system the path as written
    let deck = std::path::Path::new(&e.lib.files[0].path);
    let dir = deck.parent().unwrap_or(std::path::Path::new(""));
    let to = resolve_ci(dir, &out.file).unwrap_or_else(|| dir.join(separators(&out.file)));
    let to = canonical(&to);
    let read = |f: &WaveFile| f.2.as_ref().is_ok_and(|f| to == *f.0);
    if e.lib.wave_files.iter().any(read) {
        return Err(bad(format!(
            "{} is the file of a wavefile= source: it would be overwritten",
            out.file
        )));
    }
    Ok(out)
}

/// Marks the cards whose file this `.step` point writes.
pub(crate) fn choose(c: &mut Circuit, specs: &[StepSpec], p: &StepPoint, diags: &mut Diags) {
    // the first level of a `.dc` card runs inside the point, unless it is `param` or `temp`
    let inner = matches!(c.analyses.first(), Some(Analysis::Dc { sweeps })
        if sweeps.first().is_some_and(|s| !s.source.eq_ignore_ascii_case("temp")));
    let last = specs.iter().map(|l| l.values.len()).product::<usize>();
    for w in &mut c.waves {
        w.now = p.index as usize + 1 == last;
    }
    let temp = c.temp;
    // the temperature of a `.dc` sweep that temp= means
    let sweep = specs.iter().find(|l| l.dc && l.temperature);
    let near = |t| sweep.and_then(|l| Some(l.values[dc_index(&l.values, Some(t))?]));
    for s in &mut c.savebias {
        match point(s, specs, usize::from(inner)) {
            // (one of several `.temp` or the only temperature)
            Some(k) if k == p.index as usize => {
                s.now = (s.temp).is_none_or(|t| (near(t).unwrap_or(t) - temp).abs() < 1e-6);
                if !s.now {
                    say(diags, s, "the circuit has another temperature than temp=");
                }
            }
            None if p.index == 0 => say(diags, s, "the deck has no such point"),
            _ => {}
        }
    }
}

fn say(diags: &mut Diags, s: &SaveBias, why: &str) {
    diags.push(
        Severity::Notice,
        "lt:savebias:none",
        s.loc,
        format!(".savebias {}: no file is written: {why}", s.file),
    );
}

/// The index of the `.step` point a card means. `dc`: the `.dc` levels that are no step points.
fn point(s: &SaveBias, specs: &[StepSpec], mut dc: usize) -> Option<usize> {
    let mut nth = s.step.map(|n| n as usize);
    let (mut at, mut size) = (0, 1);
    for l in specs {
        let n = l.values.len();
        let i = if l.dc {
            let v = (s.dc.get(dc).copied().flatten()).or(s.temp.filter(|_| l.temperature));
            dc += 1;
            dc_index(&l.values, v)?
        } else if let Some(k) = &mut nth {
            let i = *k % n;
            *k /= n;
            i
        } else if let (true, Some(t)) = (l.temperature, s.temp) {
            l.values.iter().rposition(|x| (x - t).abs() < 1e-6)?
        } else {
            n - 1
        };
        at += i * size;
        size *= n;
    }
    nth.is_none_or(|k| k == 0).then_some(at)
}

/// The file of a `wavefile=` source: `V1 a 0 wavefile="x.wav" chan=1`, also `wavefile x.wav`.
pub(crate) fn wavefile_of(card: &str) -> Option<String> {
    if !card.starts_with(['v', 'V', 'i', 'I']) || !contains_word(card, "wavefile") {
        return None;
    }
    let toks = split_tokens(card);
    let at = toks.iter().skip(3).position(|t| {
        kv(t)
            .map_or(&**t, |(k, _)| k)
            .eq_ignore_ascii_case("wavefile")
    })?;
    let name = match kv(&toks[at + 3]) {
        Some((_, v)) => v,
        None => toks.get(at + 4)?,
    };
    Some(name.trim_matches(['"', '\'']).to_string()).filter(|n| !n.is_empty())
}

fn contains_word(card: &str, word: &str) -> bool {
    (card.as_bytes().windows(word.len())).any(|w| w.eq_ignore_ascii_case(word.as_bytes()))
}

/// The samples of a `wavefile=` source. Channels count from 0; as LTspice, one that the file does
/// not have is the last one, with a message.
pub(crate) fn wavefile(
    e: &mut Elab,
    name: &str,
    file: &str,
    chan: f64,
    loc: SrcLoc,
) -> Result<Wave, LErr> {
    let bad = |m: String| err("lt:src:wavefile", format!("{name}: {file}: {m}"));
    let read = (e.lib.wave_files.iter()).find(|s| s.0 == loc.file && s.1 == file);
    let pcm = match read {
        Some((_, _, Ok((_, p)))) => p.clone(),
        Some((_, _, Err(m))) => return Err(bad(m.clone())),
        None => return Err(bad("not read".into())),
    };
    if chan.fract() != 0.0 {
        return Err(bad(format!("chan={chan}: a channel is a whole number")));
    }
    let last = pcm.channels() - 1;
    let k = if chan >= 0.0 && chan <= last as f64 {
        chan as usize
    } else {
        e.diags.push(
            Severity::Warning,
            "lt:src:wavefile:chan",
            Some(loc),
            format!(
                "{name}: {file} has no channel {chan}, its last one is {last} (they count from 0): \
                 channel {last} is used"
            ),
        );
        last
    };
    let sum = pcm.sum();
    Ok(Wave {
        kind: WaveKind::File,
        args: vec![
            pcm.rate(),
            pcm.frames() as f64,
            k as f64,
            (sum >> 32) as f64,
            (sum & 0xffff_ffff) as f64,
        ],
        ncycles: None,
        pwl: Vec::new(),
        pwl_repeat: None,
        samples: Some(Samples { pcm, chan: k }),
    })
}

/// The names of one `.loadbias` file.
#[derive(Default)]
pub(crate) struct Loaded {
    pub fit: usize,
    /// Those of no node here; without the nodes inside LTspice's device models (`d1#int1`).
    pub gone: Vec<String>,
}

/// One line per file with names that do not fit.
pub(crate) fn loaded(name: &str, loc: SrcLoc, l: &Loaded, diags: &mut Diags) {
    const SHOWN: usize = 5;
    if l.gone.is_empty() {
        return;
    }
    let mut list = l.gone[..l.gone.len().min(SHOWN)].join(", ");
    if l.gone.len() > SHOWN {
        list.push_str(", ...");
    }
    let of = l.fit + l.gone.len();
    let (sev, hint) = if l.fit == 0 {
        (Severity::Warning, " (the file of another circuit?)")
    } else {
        (Severity::Notice, "")
    };
    diags.push(
        sev,
        "lt:loadbias:names",
        Some(loc),
        format!(
            ".loadbias {name}: {} of {of} names are nodes of this circuit{hint}, left out: {list}",
            l.fit
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(values: &[f64], temperature: bool, dc: bool) -> StepSpec {
        StepSpec {
            name: "x".into(),
            values: values.to_vec(),
            temperature,
            source: dc,
            dc,
        }
    }

    #[test]
    fn the_point_of_a_card() {
        let (a, b) = (
            spec(&[1., 2., 3.], false, false),
            spec(&[0., 27.], true, false),
        );
        let at = |f: &dyn Fn(&mut SaveBias), specs: &[StepSpec]| {
            let mut s = SaveBias::default();
            f(&mut s);
            point(&s, specs, 1)
        };
        let two = [a.clone(), b];
        assert_eq!(at(&|_| {}, &[]), Some(0));
        assert_eq!(at(&|_| {}, &two), Some(5));
        assert_eq!(at(&|s| s.step = Some(4), &two), Some(4));
        assert_eq!(at(&|s| s.step = Some(6), &two), None);
        assert_eq!(at(&|s| s.step = Some(0), &[]), Some(0));
        assert_eq!(at(&|s| s.step = Some(1), &[]), None);
        assert_eq!(at(&|s| s.temp = Some(0.0), &two), Some(2));
        assert_eq!(at(&|s| s.temp = Some(50.0), &two), None);
        // an outer .dc level varies fastest and starts at its first value
        let dc = [spec(&[0., 1., 2.], false, true), a];
        assert_eq!(at(&|_| {}, &dc), Some(6));
        // temp= means the temperature of a .dc sweep as DC1= does
        let t = [spec(&[0., 25., 50.], true, true)];
        let at0 = |f: &dyn Fn(&mut SaveBias)| {
            let mut s = SaveBias::default();
            f(&mut s);
            point(&s, &t, 0)
        };
        assert_eq!(at0(&|_| {}), Some(0));
        assert_eq!(at0(&|s| s.temp = Some(50.0)), Some(2));
        assert_eq!(at0(&|s| s.temp = Some(30.0)), Some(1));
        assert_eq!(at0(&|s| s.temp = Some(80.0)), None);
        assert_eq!(at(&|s| s.dc[1] = Some(1.2), &dc), Some(7));
        assert_eq!(
            at(&|s| (s.dc[1], s.step) = (Some(2.0), Some(0)), &dc),
            Some(2)
        );
    }
}
