//! One `.options` key into [`Options`]: the single setter behind the deck's `.options` card
//! (elab) and the command line's `--option KEY=NUM` (fs-cli), so both give the same circuit
//! Keys the spec reads become typed fields; every other key goes to
//! `Options::other`, where the core understands its own (`fs_*`, ignored LTspice options) and
//! declines the rest.

use fs_ir::{Method, Options, Param, Value};

/// The value of one option entry.
#[derive(Clone, Copy, Debug)]
pub enum OptVal<'a> {
    /// `KEY` without `=value`.
    Flag,
    Num(f64),
    /// A value that is not a number (or did not evaluate to one).
    Text(&'a str),
}

#[derive(Clone, Debug, PartialEq)]
pub enum OptErr {
    /// A numeric key without a value.
    NeedsValue,
    /// A numeric key with a non-numeric value.
    NotNumeric,
    /// `method=<v>` other than `trap` / `gear` (LTspice: "Unknown integration method", fatal).
    Method(String),
}

/// What [`set_option`] did beyond storing the value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Applied {
    Set,
    /// `pivtol` is read and ignored (LTspice has no absolute pivot threshold).
    PivtolIgnored,
    /// `ptrantau` is read and ignored: fastspice's pseudo transient holds the sources
    /// instead of ramping them, so there is no time constant to map it to; warned loudly.
    PtrantauIgnored,
    /// `baudrate`: LTspice's eye display in its waveform window; no result depends on it.
    BaudrateIgnored,
    /// `plotwinsize` other than 0 is stored and noted: fs-out never compresses waveforms
    /// the stored value selects nested `.dc`'s point drop.
    PlotwinsizeNoCompression,
    /// The deck set this LTspice key before: the value was checked and ignored
    /// ([`set_deck_option`]).
    Duplicate,
}

/// Options of a PSpice deck that only steer PSpice's own solver (the way to an operating point,
/// the order of its matrix, threads) or what its output file lists: accepted there, not used,
/// named in one notice. A key that can change a result, or whose meaning is not certain,
/// is not in this list and declines as in every deck.
pub const PSPICE_UNUSED: [&str; 11] = [
    "advconv", "stepgmin", "preorder", "threads", "expand", "library", "list", "node", "opts",
    "nomod", "nopage",
];

/// A fastspice-only key (`fsmode`, `fs_*`): no LTspice semantics to follow.
pub fn is_fastspice_key(key: &str) -> bool {
    key == "fsmode" || key.starts_with("fs_")
}

/// Whether `key` (lower case) already has a value in `o`. `pivtol` is never stored, so it is
/// never set.
fn is_set(o: &Options, key: &str) -> bool {
    match key {
        "reltol" => o.reltol.is_some(),
        "abstol" => o.abstol.is_some(),
        "vntol" => o.vntol.is_some(),
        "chgtol" => o.chgtol.is_some(),
        "trtol" => o.trtol.is_some(),
        "gmin" => o.gmin.is_some(),
        "gshunt" => o.gshunt.is_some(),
        "cshunt" => o.cshunt.is_some(),
        "pivrel" => o.pivrel.is_some(),
        "pivtol" => false,
        "ptrantau" => false,
        "itl1" => o.itl1.is_some(),
        "itl4" => o.itl4.is_some(),
        "maxstep" => o.maxstep.is_some(),
        "maxord" => o.maxord.is_some(),
        "plotwinsize" => o.plotwinsize.is_some(),
        "noopiter" => o.noopiter,
        "gminsteps" => o.gminsteps.is_some(),
        "srcsteps" => o.srcsteps.is_some(),
        "tnom" => o.tnom.is_some(),
        "method" => o.method.is_some(),
        _ => o.other.iter().any(|p| p.key.eq_ignore_ascii_case(key)),
    }
}

/// One entry of the deck's `.options` cards, in deck order. **The first setting of an LTspice
/// key wins**: LTspice 17.2.4 keeps the first value of a
/// key set twice, across cards, across `.include` files, within one card and after `.tran`
/// (probes reltol, abstol, maxstep, method, plotwinsize,
/// tnom). A later duplicate is still checked like a first setting (same errors), then ignored
/// silently (LTspice says nothing either). fastspice-only keys ([`is_fastspice_key`]) keep the
/// last setting, and the CLI's `--option` ([`set_option`]) overrides the deck.
pub fn set_deck_option(o: &mut Options, key: &str, val: OptVal<'_>) -> Result<Applied, OptErr> {
    if is_fastspice_key(key) || !is_set(o, key) {
        return set_option(o, key, val);
    }
    set_option(&mut Options::default(), key, val)?;
    Ok(Applied::Duplicate)
}

/// Applies option `key` (lower case) = `val` to `o`; a later call for the same key wins.
pub fn set_option(o: &mut Options, key: &str, val: OptVal<'_>) -> Result<Applied, OptErr> {
    let num = || match val {
        OptVal::Num(x) => Ok(x),
        OptVal::Flag => Err(OptErr::NeedsValue),
        OptVal::Text(_) => Err(OptErr::NotNumeric),
    };
    match key {
        "reltol" => o.reltol = Some(num()?),
        "abstol" => o.abstol = Some(num()?),
        "vntol" => o.vntol = Some(num()?),
        "chgtol" => o.chgtol = Some(num()?),
        "trtol" => o.trtol = Some(num()?),
        "gmin" => o.gmin = Some(num()?),
        "gshunt" => o.gshunt = Some(num()?),
        "cshunt" => o.cshunt = Some(num()?),
        "pivrel" => o.pivrel = Some(num()?),
        // LTspice ignores it: no absolute pivot floor (probes q2, core/piv_r16_pt)
        // FSSPEC-2's pivtol is an internal refactor guard
        "pivtol" => {
            num()?;
            return Ok(Applied::PivtolIgnored);
        }
        // LTspice ramps the sources of its pseudo transient with this time constant
        // (default 0.1; probes on a bistable latch
        // the OP it lands at depends on it); fastspice's pseudo transient holds the sources
        // (ptran), so the value is checked and ignored with a warning
        "ptrantau" => {
            num()?;
            return Ok(Applied::PtrantauIgnored);
        }
        "baudrate" => return Ok(Applied::BaudrateIgnored),
        "itl1" => o.itl1 = Some(num()? as u32),
        "itl4" => o.itl4 = Some(num()? as u32),
        "maxstep" => o.maxstep = Some(num()?),
        "maxord" => o.maxord = Some(num()? as u32),
        "plotwinsize" => {
            let v = num()?;
            o.plotwinsize = Some(v as u32);
            if v != 0.0 {
                return Ok(Applied::PlotwinsizeNoCompression);
            }
        }
        // a flag whatever its value: LTspice 17.2.4 logs `noOpIter = 1` and skips the
        // direct Newton OP for `noopiter`, `=0`, `=1`, `=2` alike (probe
        // tests/decks/front/opts/noopiter_*); the value is not read
        "noopiter" => o.noopiter = true,
        "gminsteps" => o.gminsteps = Some(num()? as i32),
        "srcsteps" => o.srcsteps = Some(num()? as i32),
        "tnom" => o.tnom = Some(num()?),
        "method" => {
            let v = match val {
                OptVal::Text(t) => t.to_ascii_lowercase(),
                OptVal::Flag => String::new(),
                OptVal::Num(x) => format!("{x}"),
            };
            // LTspice 17.2.4 (probes parity/syn_meth_*): `trap` is its default modified trap
            // (log "method = modified trap", raw byte-identical to the default:
            // tests/fixtures/ltspice/meas/modtrap_*_trap); `modtrap`, `modified`, `euler` are
            // "Unknown integration method" (fatal)
            o.method = Some(match v.as_str() {
                "gear" => Method::Gear,
                "trap" => Method::ModTrap,
                _ => return Err(OptErr::Method(v)),
            });
        }
        _ => {
            let value = match val {
                OptVal::Flag => Value::Num(1.0),
                OptVal::Num(x) => Value::Num(x),
                OptVal::Text(t) => Value::Str(t.to_string()),
            };
            o.other.push(Param {
                key: key.to_string().into(),
                value,
            });
        }
    }
    Ok(Applied::Set)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_keys_and_other() {
        let mut o = Options::default();
        assert_eq!(
            set_option(&mut o, "reltol", OptVal::Num(1e-4)),
            Ok(Applied::Set)
        );
        assert_eq!(
            set_option(&mut o, "reltol", OptVal::Num(1e-5)),
            Ok(Applied::Set)
        );
        assert_eq!(o.reltol, Some(1e-5));
        assert_eq!(
            set_option(&mut o, "itl4", OptVal::Num(40.0)),
            Ok(Applied::Set)
        );
        assert_eq!(o.itl4, Some(40));
        assert_eq!(
            set_option(&mut o, "pivtol", OptVal::Num(1e-13)),
            Ok(Applied::PivtolIgnored)
        );
        assert_eq!(
            set_option(&mut o, "ptrantau", OptVal::Num(0.1)),
            Ok(Applied::PtrantauIgnored)
        );
        assert_eq!(
            set_option(&mut o, "baudrate", OptVal::Num(1e9)),
            Ok(Applied::BaudrateIgnored)
        );
        assert!(o.other.is_empty());
        assert_eq!(
            set_option(&mut o, "ptrantau", OptVal::Flag),
            Err(OptErr::NeedsValue)
        );
        assert_eq!(
            set_option(&mut o, "gmin", OptVal::Flag),
            Err(OptErr::NeedsValue)
        );
        assert_eq!(
            set_option(&mut o, "gmin", OptVal::Text("x")),
            Err(OptErr::NotNumeric)
        );
        assert_eq!(o.gmin, None);
        assert_eq!(
            set_option(&mut o, "method", OptVal::Text("Euler")),
            Err(OptErr::Method("euler".into()))
        );
        assert_eq!(
            set_option(&mut o, "method", OptVal::Text("GEAR")),
            Ok(Applied::Set)
        );
        assert_eq!(o.method, Some(Method::Gear));
        assert_eq!(
            set_option(&mut o, "fs_crawl", OptVal::Num(0.0)),
            Ok(Applied::Set)
        );
        assert_eq!(set_option(&mut o, "foo", OptVal::Flag), Ok(Applied::Set));
        let keys: Vec<_> = o.other.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, ["fs_crawl", "foo"]);
        assert!(o.reltol.is_some() && o.other.iter().all(|p| p.key != "reltol"));
    }

    /// The deck's first setting of an LTspice key wins (LTspice 17.2.4);
    /// fastspice-only keys keep the last; the CLI setter still overrides.
    #[test]
    fn deck_first_setting_wins() {
        let mut o = Options::default();
        let set = |o: &mut Options, k, v| set_deck_option(o, k, v);
        assert_eq!(set(&mut o, "reltol", OptVal::Num(5e-3)), Ok(Applied::Set));
        assert_eq!(
            set(&mut o, "reltol", OptVal::Num(1e-5)),
            Ok(Applied::Duplicate)
        );
        assert_eq!(o.reltol, Some(5e-3));
        assert_eq!(
            set(&mut o, "method", OptVal::Text("gear")),
            Ok(Applied::Set)
        );
        assert_eq!(
            set(&mut o, "method", OptVal::Text("trap")),
            Ok(Applied::Duplicate)
        );
        assert_eq!(o.method, Some(Method::Gear));
        // a duplicate is still checked
        assert_eq!(
            set(&mut o, "method", OptVal::Text("euler")),
            Err(OptErr::Method("euler".into()))
        );
        assert_eq!(set(&mut o, "reltol", OptVal::Flag), Err(OptErr::NeedsValue));
        assert_eq!(o.reltol, Some(5e-3));
        assert_eq!(
            set(&mut o, "plotwinsize", OptVal::Num(0.0)),
            Ok(Applied::Set)
        );
        assert_eq!(
            set(&mut o, "plotwinsize", OptVal::Num(300.0)),
            Ok(Applied::Duplicate)
        );
        assert_eq!(o.plotwinsize, Some(0));
        assert_eq!(set(&mut o, "noopiter", OptVal::Flag), Ok(Applied::Set));
        assert_eq!(
            set(&mut o, "noopiter", OptVal::Flag),
            Ok(Applied::Duplicate)
        );
        // pivtol is never stored: every setting gets its note
        assert_eq!(
            set(&mut o, "pivtol", OptVal::Num(1e-13)),
            Ok(Applied::PivtolIgnored)
        );
        assert_eq!(
            set(&mut o, "pivtol", OptVal::Num(1e-12)),
            Ok(Applied::PivtolIgnored)
        );
        // generic LTspice keys (stored in `other`): first wins, one entry
        assert_eq!(set(&mut o, "numdgt", OptVal::Num(15.0)), Ok(Applied::Set));
        assert_eq!(
            set(&mut o, "numdgt", OptVal::Num(4.0)),
            Ok(Applied::Duplicate)
        );
        let n: Vec<_> = o.other.iter().filter(|p| p.key == "numdgt").collect();
        assert_eq!(n.len(), 1);
        assert!(matches!(n[0].value, Value::Num(x) if x == 15.0));
        // fastspice-only keys: every setting is kept, the core reads the last
        assert_eq!(set(&mut o, "fs_crawl", OptVal::Num(0.0)), Ok(Applied::Set));
        assert_eq!(set(&mut o, "fs_crawl", OptVal::Num(1.0)), Ok(Applied::Set));
        assert_eq!(
            set(&mut o, "fsmode", OptVal::Text("fast")),
            Ok(Applied::Set)
        );
        assert_eq!(
            set(&mut o, "fsmode", OptVal::Text("ltcompat")),
            Ok(Applied::Set)
        );
        let fs: Vec<_> = o.other.iter().filter(|p| p.key.starts_with("fs")).collect();
        assert_eq!(fs.len(), 4);
        // the CLI setter overrides the deck
        assert_eq!(
            set_option(&mut o, "reltol", OptVal::Num(1e-4)),
            Ok(Applied::Set)
        );
        assert_eq!(o.reltol, Some(1e-4));
    }
}
