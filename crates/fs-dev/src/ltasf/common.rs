//! Shared pieces of the analog special-function A-devices: type lookup, parameter reading with
//! precise refusals, pin roles, and the implicit-flip guard.

use fs_ir::{Circuit, InstId, InstKind, Instance, UnknownId, Value};

use crate::api::Decline;

/// Lower-case TYPE of an A-device instance (`None` for other instances).
pub fn adev_type(ir: &Circuit, inst: InstId) -> Option<&str> {
    let i = &ir.instances[inst as usize];
    if i.kind != InstKind::LtADevice {
        return None;
    }
    match crate::params::get(&i.params, "type") {
        Some(Value::Str(s)) => Some(s.as_str()),
        _ => None,
    }
}

/// True if `inst` is an A-device of type `ty` (lower case).
pub fn is_type(ir: &Circuit, inst: InstId, ty: &str) -> bool {
    adev_type(ir, inst).is_some_and(|t| t.eq_ignore_ascii_case(ty))
}

/// Validated numeric parameters of one instance. Every key outside `known` is refused as
/// `lt:adev:<TYPE>:param:<key>`; every value that is not a finite number (or, for `table`, a
/// list of finite numbers) as `lt:adev:<TYPE>:value:<key>`.
pub struct Params {
    pub id: InstId,
    pub ty: &'static str,
    nums: Vec<(String, f64)>,
    table: Option<Vec<f64>>,
}

impl Params {
    pub fn read(
        id: InstId,
        inst: &Instance,
        ty: &'static str,
        known: &[&str],
    ) -> Result<Params, Decline> {
        if inst.terminals.len() != 8 {
            return Err(Decline::new(
                "lt:adev:nodes",
                Some(id),
                "A-device needs 8 nodes",
            ));
        }
        let mut nums = Vec::new();
        let mut table = None;
        for p in &inst.params {
            let k = p.key.as_str();
            if k == "type" {
                continue;
            }
            if !known.contains(&k) {
                return Err(Decline::new(
                    format!("lt:adev:{ty}:param:{k}"),
                    Some(id),
                    format!("{ty} parameter `{k}` is not measured"),
                ));
            }
            let bad = || {
                Decline::new(
                    format!("lt:adev:{ty}:value:{k}"),
                    Some(id),
                    format!("{ty} parameter `{k}` must fold to finite numbers at netlist time"),
                )
            };
            if k == "table" {
                let Value::List(l) = &p.value else {
                    return Err(bad());
                };
                let mut v = Vec::with_capacity(l.len());
                for x in l {
                    match x {
                        Value::Num(x) if x.is_finite() => v.push(*x),
                        _ => return Err(bad()),
                    }
                }
                // a later table wins (probe va_out A20)
                table = Some(v);
                continue;
            }
            match p.value {
                Value::Num(v) if v.is_finite() => nums.push((k.to_string(), v)),
                _ => return Err(bad()),
            }
        }
        Ok(Params {
            id,
            ty,
            nums,
            table,
        })
    }

    /// Last given value of `key` (later definitions win).
    pub fn get(&self, key: &str) -> Option<f64> {
        self.nums
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|&(_, v)| v)
    }

    /// The `table(...)`/`tbl(...)` values, if given.
    pub fn table(&self) -> Option<&[f64]> {
        self.table.as_deref()
    }

    /// A refusal of this instance's value of `key`.
    pub fn bad_value(&self, key: &str, why: &str) -> Decline {
        Decline::new(
            format!("lt:adev:{}:value:{key}", self.ty),
            Some(self.id),
            format!("{} `{key}`: {why}", self.ty),
        )
    }

    /// A refusal under `lt:adev:<TYPE>:<what>`.
    pub fn refuse(&self, what: &str, why: impl Into<String>) -> Decline {
        Decline::new(
            format!("lt:adev:{}:{what}", self.ty),
            Some(self.id),
            why.into(),
        )
    }
}

/// Pin roles of an 8-node A-device: a pin whose unknown equals n8's is tied to com.
#[derive(Clone, Copy, Debug)]
pub struct Pins {
    pub t: [UnknownId; 8],
}

impl Pins {
    pub fn of(inst: &Instance) -> Pins {
        let mut t = [0; 8];
        t.copy_from_slice(&inst.terminals[..8]);
        Pins { t }
    }
    pub fn com(&self) -> UnknownId {
        self.t[7]
    }
    /// Pin `n` (1-based, as in the netlist).
    pub fn n(&self, n: usize) -> UnknownId {
        self.t[n - 1]
    }
    /// Pin `n` (1-based) when it is not tied to com.
    pub fn conn(&self, n: usize) -> Option<UnknownId> {
        let u = self.t[n - 1];
        (u != self.t[7]).then_some(u)
    }
}

/// Implicit-flip branch hold (also used by the special-function devices): the earliest Newton iteration at which
/// an A B A B cycle of an instance's logic word freezes it.
pub const HOLD_MIN_ITER: u32 = 4;

/// Guard counters (group totals, reported through `Group::diagnostics`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HoldCounters {
    pub holds: u64,
    pub releases: u64,
}

/// Per-instance scratch of the implicit-flip guard. The logic word (clock bit, enable bit, DAC
/// word) is evaluated at the Newton iterate; a word that differs from the last iteration's
/// reports NONCON (the solution must be recomputed with the new stamps). A word cycling
/// A B A B from iteration [`HOLD_MIN_ITER`] on is frozen at the previous word for the rest of
/// the attempt (NONCON while the iterate disagrees); still inconsistent two iterations later,
/// the hold is released (it may engage again). A true 2-cycle therefore never converges: the
/// core rejects the attempt and shrinks the step (G6 at the floor).
#[derive(Clone, Copy, Debug, Default)]
pub struct FlipGuard {
    w1: u32,
    w2: u32,
    w3: u32,
    used: u32,
    hold: Option<u32>,
    hold_at: u32,
}

impl FlipGuard {
    /// The word to use at iteration `iter` given the iterate's raw word; and NONCON.
    pub fn step(&mut self, iter: u32, raw: u32, c: &mut HoldCounters) -> (u32, bool) {
        let mut w = raw;
        let mut nc = false;
        if iter <= 1 {
            self.hold = None;
            self.w1 = raw;
            self.w2 = raw;
            self.w3 = raw;
            self.used = raw;
            return (raw, false);
        }
        if let Some(h) = self.hold {
            w = h;
            if h != raw {
                nc = true;
                if iter >= self.hold_at + 2 {
                    self.hold = None;
                    c.releases += 1;
                    w = raw;
                }
            }
        } else if iter >= HOLD_MIN_ITER && raw == self.w2 && self.w1 == self.w3 && raw != self.w1 {
            w = self.w1;
            self.hold = Some(w);
            self.hold_at = iter;
            c.holds += 1;
            nc = true;
        }
        if w != self.used {
            nc = true;
        }
        self.w3 = self.w2;
        self.w2 = self.w1;
        self.w1 = raw;
        self.used = w;
        (w, nc)
    }
}

/// Write a 2x2 conductance quad (`g` between a and b) into four cells.
#[inline]
pub fn quad(out: &mut [f64], m: &[u32; 4], g: f64) {
    out[m[0] as usize] = g;
    out[m[1] as usize] = -g;
    out[m[2] as usize] = -g;
    out[m[3] as usize] = g;
}

/// The A-device current columns of LTspice 17.2.4 (fixtures devprobe adp_asf): per
/// instance `I8` (into com) always, then `I7` / `I6` for n7 / n6 not on com, each the
/// output's own current. The core forms them from the instances' contributions in every
/// analysis (`Group::probes_from_cells`): a row sum at the pin (`AcProbe::Terminal`) where
/// the stage is the instance's only element on that row, else the group's cell list.
#[derive(Default)]
pub struct TermProbes(Vec<(InstId, &'static str, crate::api::AcProbe)>);

impl TermProbes {
    /// `I8` and, with n7 driven, `I7` as row sums at com and n7.
    pub fn add(&mut self, inst: InstId, n7: bool) {
        self.push(inst, "I8", crate::api::AcProbe::Terminal(7));
        if n7 {
            self.push(inst, "I7", crate::api::AcProbe::Terminal(6));
        }
    }
    pub fn push(&mut self, inst: InstId, name: &'static str, ac: crate::api::AcProbe) {
        self.0.push((inst, name, ac));
    }
    pub fn names(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for &(i, n, _) in &self.0 {
            sink(i, n);
        }
    }
    pub fn ac(&self, k: usize) -> crate::api::AcProbe {
        self.0[k].2
    }
}
