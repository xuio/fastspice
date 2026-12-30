//! Output rows from the core to the output layer (fs-out) and in-memory results.
//!
//! Protocol (fs-core, one analysis): `begin(analysis, columns)`, then `meta(&RowMeta)` once,
//! then one `row_flags(scale, values, flags)` per output row, then `end()`. Sinks that do not
//! care about the metadata or the flags implement only `begin`/`row`/`end` (the defaults of
//! `meta` and `row_flags` ignore them and forward to `row`).
//!
//! Transient rows: one per accepted point with `t >= tstart`. With `tstart > 0` the core posts
//! a breakpoint at `tstart` (LTspice restarts the step there, probe `tests/decks/core/tstart`),
//! so the first output row lies exactly at `tstart`: its scale is reported as `tstart` itself
//! (the landing point can differ from `tstart` by rounding; it is never more than `delmin`
//! away). LTspice's `.raw` stores `time - tstart` for these rows (fs-out's job).
//!
//! `.tran ... steady`: at the start of the kept window the core calls `restart()`: the
//! rows so far are void and the next row is the first one, as if `tstart` lay there.
//!
//! `.ac` rows (analysis `"ac"`) are complex: every row holds two values per column,
//! real and imaginary part interleaved (`values.len() == 2 * columns.len()`); the scale is the
//! frequency. `.dc` rows (`"dc"`) carry the swept value (inner sweep) as the scale; `.tf`
//! (`"tf"`) sends one row with the three LTspice quantities.

use serde::{Deserialize, Serialize};

/// Per-row facts the output layer needs (additive; for fs-out's modified trap).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowFlags {
    /// The point lies on a breakpoint of the step controller (source corners, device events,
    /// `tstart`, `tstop`, and the t = 0 operating point): the step controller's
    /// breakpoint test holds at the accepted time. LTspice leaves such rows unsmoothed. Also set for the
    /// row after a located switch flip (`fs_swloc`), for the same effect.
    pub breakpoint: bool,
    /// The row before this one stays unsmoothed as well: a located switch flip lies between the
    /// two. A sink that smooths a row when its successor arrives needs no more delay.
    #[serde(default)]
    pub flip: bool,
}

/// Per-analysis metadata, sent once after `begin`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RowMeta {
    /// Names (IR spelling, lower case, no `V()`) of the terminal nodes of independent voltage
    /// sources and of A-devices ([`pins_unsmoothed`]), including the outer node of
    /// a source's synthetic series resistance (`V ... Rser=`) and excluding ground, in instance
    /// order without duplicates. LTspice never smooths the `V()` columns of these nodes.
    pub vsource_nodes: Vec<String>,
    /// Per column of `begin`: `V(node)` of a node in `vsource_nodes`, or the current `I(I..)`
    /// of an independent current source.
    pub plain_columns: Vec<bool>,
    /// `.tran` start of saving (0 for `.op` and when not given).
    pub tstart: f64,
    /// The axis is logarithmic (`.ac`/`.dc` `dec`/`oct`; the raw file's `log` flag). Additive
    #[serde(default)]
    pub axis_log: bool,
    /// The sweep runs downwards (`.dc` with stop < start; the raw file's `reverse` flag).
    /// Additive.
    #[serde(default)]
    pub reverse: bool,
}

/// Receives accepted rows. Implemented by fs-out's writers and by [`Waveforms`].
pub trait RowSink {
    /// Column names (LTspice style: `V(n1)`, `I(V1)`, ...), once per analysis.
    fn begin(&mut self, analysis: &str, columns: &[String]);
    /// Analysis metadata, once, after `begin` and before the first row. Default: ignored.
    fn meta(&mut self, _meta: &RowMeta) {}
    /// One accepted point: the scale (time) and the saved values (double, before smoothing).
    fn row(&mut self, scale: f64, values: &[f64]);
    /// [`RowSink::row`] with per-row flags; the core always calls this one. Default: `row`.
    fn row_flags(&mut self, scale: f64, values: &[f64], _flags: RowFlags) {
        self.row(scale, values);
    }
    /// The rows of this analysis so far are void (`.tran ... steady`).
    fn restart(&mut self) {}
    fn end(&mut self);
}

/// In-memory waveforms (double precision).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Waveforms {
    pub analysis: String,
    pub columns: Vec<String>,
    pub scale: Vec<f64>,
    /// `data[c][k]`: column c at point k (`.ac`: `data[c][2k]`, `data[c][2k+1]` = re, im).
    pub data: Vec<Vec<f64>>,
}

impl RowSink for Waveforms {
    fn begin(&mut self, analysis: &str, columns: &[String]) {
        self.analysis = analysis.to_string();
        self.columns = columns.to_vec();
        self.scale.clear();
        self.data = vec![Vec::new(); columns.len()];
    }
    fn row(&mut self, scale: f64, values: &[f64]) {
        self.scale.push(scale);
        if values.len() == 2 * self.data.len() && !self.data.is_empty() {
            // complex (`.ac`) rows: each column holds (re, im) pairs
            for (c, v) in self.data.iter_mut().zip(values.chunks_exact(2)) {
                c.extend_from_slice(v);
            }
            return;
        }
        for (c, v) in self.data.iter_mut().zip(values) {
            c.push(*v);
        }
    }
    fn restart(&mut self) {
        self.scale.clear();
        self.data.iter_mut().for_each(Vec::clear);
    }
    fn end(&mut self) {}
}

/// A sink adapter that also records the flags and the metadata (tests, fs-out callers that
/// keep [`Waveforms`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FlaggedWaveforms {
    pub waves: Waveforms,
    pub flags: Vec<RowFlags>,
    pub meta: RowMeta,
}

impl RowSink for FlaggedWaveforms {
    fn begin(&mut self, analysis: &str, columns: &[String]) {
        self.waves.begin(analysis, columns);
        self.flags.clear();
        self.meta = RowMeta::default();
    }
    fn meta(&mut self, meta: &RowMeta) {
        self.meta = meta.clone();
    }
    fn row(&mut self, scale: f64, values: &[f64]) {
        self.row_flags(scale, values, RowFlags::default());
    }
    fn row_flags(&mut self, scale: f64, values: &[f64], flags: RowFlags) {
        self.waves.row(scale, values);
        self.flags.push(flags);
    }
    fn restart(&mut self) {
        self.waves.restart();
        self.flags.clear();
    }
    fn end(&mut self) {
        self.waves.end();
    }
}

/// Whether LTspice's modified-trap output smoothing leaves the `V()` columns of
/// `inst`'s terminal nodes unsmoothed because of the instance itself: independent voltage
/// sources (not the synthetic current-sense sources) and LTspice A-devices, except the OTA,
/// whose pins (inputs, multiplier, output, com) LTspice smooths like ordinary nodes
/// (probes `tests/decks/front/fe2/ota/mt_ota*.net`; the other A-devices: probe
/// `tests/decks/front/fe2/adev1/mt_pins.net`). The synthetic parts of a source (`V ... Rser=`)
/// are decided by the caller, which knows the source names. Independent current sources are
/// not in this set: LTspice 17.2.4 smooths `V()` at their terminals like ordinary nodes (
/// correcting probe `tests/decks/decl11/iplain_pw0.net` at
/// `plotwinsize=0`, LT's `V(a)` equals 1k times its smoothed `I(R1)` to 2e-15; the earlier
/// "unsmoothed" reading came from LTspice's compressed rows); only their own current column is
/// plain ([`isource_current_column`]).
pub fn pins_unsmoothed(inst: &crate::Instance) -> bool {
    match inst.kind {
        crate::InstKind::Vsource => !inst.flags.synthetic,
        crate::InstKind::LtADevice => !inst
            .params
            .iter()
            .rev()
            .find(|p| p.key == "type")
            .is_some_and(
                |p| matches!(&p.value, crate::Value::Str(t) if t.eq_ignore_ascii_case("ota")),
            ),
        _ => false,
    }
}

/// Whether LTspice leaves the output column `col` (as written: `I(I1)`, `I(u1:I2)` of `xu1.i2`)
/// unsmoothed as the current of an independent current source: `I(..)` of an element whose
/// name (the part after the last `:`) starts with `I`, i.e. a netlist `I` element, plain or `load`
/// (LTspice 17.2.4 probes tests/decks/decl11/iplain_smooth.net
/// and iplain_pw0.net store I(I) as the plain solve value, i.e. the source law (for `load`: the law
/// at the unsmoothed node voltages), not its modified-trap average). Synthetic parts
/// (`#` in the name) and the FRA injector (`@`) are not `I` elements.
pub fn isource_current_column(col: &str) -> bool {
    let Some(inner) = col
        .get(..2)
        .filter(|h| h.eq_ignore_ascii_case("i("))
        .and_then(|_| col[2..].strip_suffix(')'))
    else {
        return false;
    };
    let leaf = inner.rsplit(':').next().unwrap_or(inner);
    !inner.contains('#') && leaf.starts_with(['I', 'i'])
}

/// LTspice's variable type of a network-parameter column by its word (`s21` of `S21(v1)`, any
/// case; [`crate::NetSpec::columns`]); `None`: no such word.
pub fn net_type(word: &str) -> Option<&'static str> {
    let l = word.to_ascii_lowercase();
    match l.as_str() {
        "zout" | "rn" => return Some("impedance"),
        "yin" | "yout" | "h22" => return Some("conductance"),
        "h11" => return Some("impedance"),
        "h12" | "h21" => return Some("H-parameter"),
        "k" | "mu1" | "mu2" | "gmax" | "nf" | "nfmin" | "gopt" => return Some("S-parameter"),
        _ => {}
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if let Some(port) = l.strip_prefix("zin") {
        return (port.is_empty() || digits(port)).then_some("impedance");
    }
    let mut cs = l.chars();
    let ty = match cs.next()? {
        's' => "S-parameter",
        'z' => "impedance",
        'y' => "conductance",
        _ => return None,
    };
    let ix = cs.as_str();
    let ok = match ix.split_once('_') {
        Some((i, j)) => digits(i) && digits(j),
        None => ix.len() == 2 && digits(ix),
    };
    ok.then_some(ty)
}

/// One row of the `.print parts` table; columns in lower case.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub name: String,
    /// The voltage between its main pins (two pins: these; `c`-`e`, `d`-`s` of a transistor):
    /// two columns, `None` = the reference node.
    pub across: Option<[Option<String>; 2]>,
    /// The current into the first of them: column and sign.
    /// (several: the parallel parasitics that the element's own column leaves out).
    pub through: Vec<(String, f64)>,
    /// The power into it is the sum of `sign * V * I` over these: voltage, current, sign.
    pub power: Vec<(String, String, f64)>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NetPort, NetPortKind, NetSpec};

    fn spec(n: usize) -> NetSpec {
        let port = NetPort {
            name: "v".into(),
            kind: NetPortKind::Nodes,
            plus: 1,
            minus: 0,
            elem: None,
            rser: None,
            z0: 50.0,
        };
        NetSpec {
            source: "v1".into(),
            ports: vec![port; n],
            noise: n == 2,
            stab: n == 2,
            hb: false,
            loc: None,
        }
    }

    #[test]
    fn network_columns() {
        let names = |n| -> Vec<String> { spec(n).columns().into_iter().map(|c| c.0).collect() };
        let short = |n| -> String {
            let v: Vec<String> = names(n).iter().map(|s| s.replace("(v1)", "")).collect();
            v.join(" ")
        };
        assert_eq!(names(1), ["S11(v1)", "Zin(v1)", "Yin(v1)"]);
        assert_eq!(
            short(2),
            "S11 S21 S12 S22 Z11 Z21 Z12 Z22 Y11 Y21 Y12 Y22 H11 H21 H12 H22 Zout Yout Zin Yin \
             K mu1 mu2 Gmax NF NFmin Rn Gopt"
        );
        assert!(short(3).ends_with("Y33 Zin1 Zin2 Zin3"));
        assert_eq!(names(3).len(), 30);
        assert_eq!(names(10)[9..11], ["S10_1(v1)", "S1_2(v1)"]);
        // every column has a type, nothing else has
        for n in [1, 2, 3, 10, 100] {
            for c in names(n) {
                assert!(net_type(c.split('(').next().unwrap()).is_some(), "{c}");
            }
        }
        for w in [
            "v", "i", "s1", "s111", "s", "z_1", "h33", "sin", "zi", "yin1", "k1",
        ] {
            assert_eq!(net_type(w), None, "{w}");
        }
    }
}
