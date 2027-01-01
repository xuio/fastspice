//! Small-signal and sweep analyses (M2): `.ac`, `.dc`, `.tf`.
//!
//! All three are drivers over the same [`Engine`] the transient uses (one engine,
//! no special cases in the core): the OP sequence first, then
//!
//! - **`.ac`**: one more DC load at the converged OP gives every group's cells (the Newton
//!   Jacobian `G`); each group's [`fs_dev::api::Group::ac_load`] corrects them, adds its
//!   capacitances `C` and AC excitations (the core adds its linear C/L aggregates: `C` resp.
//!   `-L`; the OP-only conductances are dropped). `G`, `C` and the excitation are folded per
//!   slot/row in canonical order once (CONST, STEP, ITER classes); per
//!   frequency `Y = (G + Fre) + j(w*C + Fim)` with the frequency-dependent cells `F` of
//!   [`fs_dev::api::AcSupport::Frequency`] groups folded the same way, `w = 2*pi*f`. The complex
//!   LU (fs-lu `ComplexLu`) factors with the current program and reorders at the first
//!   frequency and after a pivot failure (rules, complex magnitude `|re| + |im|`).
//!   Device current columns are the instance's own row sums (`Group::ac_probe_node`).
//! - **`.dc`**: nested sweeps; every point is a Newton solve continued from the previous
//!   point's solution and states (direct Newton at INITFLOAT, then the full OP sequence
//!   from scratch if that fails), the first point the OP sequence.
//! - **`.tf`**: the Newton Jacobian at the OP solved for the unit input excitation and, for the
//!   output impedance, a unit current into the output.
//!
//! Frequency axis (LTspice 17.2.4 probes `tests/decks/ac/ac_dec*`, `ac_oct*`, `ac_lin*`,
//! `ac_list`, `ac_end*`; bit-exact): `dec`/`oct` are the running product `f(k+1) = f(k)*r`,
//! `r = exp(ln(10 or 2)/points)` from `min(fstart, fstop)`; `lin` the running sum with
//! `d = (fstop - fstart)/(points - 1)`; the sweep ends with exactly `fstop`: the last grid point
//! `g <= fstop` is replaced by `fstop` when `fstop - g < 0.01*(next(g) - g)` (1 % of the FORWARD
//! step, the start included), otherwise `fstop` follows it (`fs_spec::sweep::sweep_to`,
//! LTspice probe axes `tests/fixtures/sweep_end/lt17_2_4.tsv`); `list` is sorted ascending
//! without duplicates. `.dc` sweeps (`fs_spec::sweep::dc_values`) have their own bands.

use fs_dev::api::{Decline, Init, Mode, Phase, StepCx};
pub(crate) use fs_dev::range::freq_list;
use fs_ir::output::{RowFlags, RowSink};
use fs_ir::{Analysis, Circuit, Method, Sweep};
use fs_lu::{C64, Scalar};

use crate::engine::{AcSys, Engine, IterOut};
use crate::newton::Cycle;
use crate::op::op_checked;
use crate::plan::{Plan, SaveCol, Target};
use crate::sim::{Diag, RunStats, SimError};

/// `.ac` parameters, resolved.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AcSpec {
    pub freqs: Vec<f64>,
    /// `dec`/`oct` (the raw file's `log` flag).
    pub log: bool,
    /// `.loopgain` probes, in card order (one more output column each).
    pub loops: Vec<LoopSpec>,
    /// `.ac ... hb`: on the `.hb` solution, with the sidebands up to this index sum.
    pub hb: Option<u32>,
}

/// A `.loopgain` probe: the V source(s) as unknowns.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LoopSpec {
    pub mode: fs_ir::LoopGainMode,
    /// Per source: its first node A and its branch current (A through the source to B).
    pub at: Vec<(u32, u32)>,
    /// The (first) source instance, for messages.
    pub inst: u32,
    pub column: String,
}

impl LoopSpec {
    fn resolve(c: &Circuit, l: &fs_ir::LoopGain) -> Result<LoopSpec, Decline> {
        let pair = l.mode != fs_ir::LoopGainMode::Single;
        let at: Option<Vec<(u32, u32)>> = (l.sources.iter())
            .map(|&i| {
                let v = c.instances.get(i as usize)?;
                Some((*v.terminals.first().filter(|&&a| a != 0)?, v.branch?))
            })
            .collect();
        match at {
            Some(at) if at.len() == 1 + usize::from(pair) => Ok(LoopSpec {
                mode: l.mode,
                at,
                inst: l.sources[0],
                column: l.column.clone(),
            }),
            _ => Err(bad(
                "core:loopgain:internal",
                format!("{}: not a V source between two nodes", l.column),
            )),
        }
    }

    /// The two right-hand sides (unknown u at index u - 1). E: 1 V in the source, no current
    /// injected; J: the source at 0 V, 1 A into its node A. A pair splits them: `dm` +-0.5 V
    /// and +-1 A, `cm` 1 V and 0.5 A each.
    pub fn rhs(&self, n: usize) -> [Vec<C64>; 2] {
        use fs_ir::LoopGainMode::*;
        let (e, j): (&[f64], &[f64]) = match self.mode {
            Single => (&[1.0], &[1.0]),
            Dm => (&[0.5, -0.5], &[1.0, -1.0]),
            Cm => (&[1.0, 1.0], &[0.5, 0.5]),
        };
        let mut r = [vec![C64::ZERO; n], vec![C64::ZERO; n]];
        for (k, &(a, br)) in self.at.iter().enumerate() {
            r[0][br as usize - 1].re += e[k];
            r[1][a as usize - 1].re += j[k];
        }
        r
    }

    /// Voltage of side A and probe current in one of the two solutions (`dm`: difference of
    /// the voltages, half the difference of the currents; `cm`: mean voltage, summed current).
    pub fn read(&self, x: &[C64]) -> (C64, C64) {
        use fs_ir::LoopGainMode::*;
        let at = |k: usize| {
            let (a, br) = self.at[k];
            (x[a as usize - 1], x[br as usize - 1])
        };
        let (v, i) = at(0);
        if self.mode == Single {
            return (v, i);
        }
        let (v2, i2) = at(1);
        let half = |z: C64| C64::new(0.5 * z.re, 0.5 * z.im);
        let sum = |a: C64, b: C64| C64::new(a.re + b.re, a.im + b.im);
        match self.mode {
            Dm => (v.sub(v2), half(i.sub(i2))),
            _ => (half(sum(v, v2)), sum(i, i2)),
        }
    }
}

/// The loop gain at a probe from its two injection solutions (Tian et al.,
/// "Striving for Small-Signal Stability", IEEE Circuits & Devices 17(1), 2001: the bilateral
/// loop gain, in terms of the two-port seen from the probe
/// `T = (yab + yba) / (yaa + ybb)`): run E gives `p = V(A)`, `i1 = I`, run J `v2 = V(A)`,
/// `q = I`; `d = i1 v2 - p q`, `D = (p + q) + 2 d`, `T = D / (1 - D)`. Positive at DC for
/// negative feedback, critical point -1. Products and quotient as written (no fused
/// multiply-add; the quotient by Smith's rule). `None`: `1 - D` is exactly 0.
pub(crate) fn loop_gain((p, i1): (C64, C64), (v2, q): (C64, C64)) -> Option<C64> {
    let mul = |a: C64, b: C64| C64::new(a.re * b.re - a.im * b.im, a.re * b.im + a.im * b.re);
    let d = mul(i1, v2).sub(mul(p, q));
    let n = C64::new((p.re + q.re) + 2.0 * d.re, (p.im + q.im) + 2.0 * d.im);
    let m = C64::new(1.0 - n.re, -n.im);
    if m.re == 0.0 && m.im == 0.0 {
        return None;
    }
    Some(if m.re.abs() >= m.im.abs() {
        let r = m.im / m.re;
        let s = m.re + m.im * r;
        C64::new((n.re + n.im * r) / s, (n.im - n.re * r) / s)
    } else {
        let r = m.re / m.im;
        let s = m.re * r + m.im;
        C64::new((n.re * r + n.im) / s, (n.im * r - n.re) / s)
    })
}

/// What `.dc` sweeps (one level).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DcTarget {
    /// An independent V or I source (instance id): its DC value.
    Source(u32),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DcLevel {
    pub target: DcTarget,
    /// The raw file's name of the swept variable (`v1`, `temperature`).
    pub name: String,
    pub values: Vec<f64>,
    /// Swept downwards (the raw file's `reverse` flag for the inner sweep).
    pub reverse: bool,
    pub log: bool,
}

/// `.dc`: levels innermost first (LTspice lists the inner sweep first).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DcSpec {
    pub levels: Vec<DcLevel>,
}

/// `.tf` output and input.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TfSpec {
    pub output: TfOut,
    /// Input source instance and whether it is a current source.
    pub input: u32,
    pub input_is_i: bool,
    pub input_name: String,
    pub output_text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TfOut {
    /// `V(a[,b])` (unknown ids, 0 = ground).
    V(u32, u32),
    /// `I(src)`: the branch unknown of a V source.
    I(u32),
    /// `I(elem)` of an element without a branch unknown (LTspice reports 0).
    Zero,
}

/// The small-signal and sweep analyses of a circuit.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SmallSignal {
    pub ac: Option<AcSpec>,
    pub dc: Option<DcSpec>,
    pub tf: Option<TfSpec>,
    /// `.noise`.
    pub noise: Option<crate::noise::NoiseSpec>,
    /// `.hb`.
    pub hb: Option<crate::hb::HbSpec>,
}

fn bad(key: &str, msg: impl Into<String>) -> Decline {
    Decline::new(key, None, msg)
}

impl SmallSignal {
    pub fn any(&self) -> bool {
        self.ac.is_some()
            || self.dc.is_some()
            || self.tf.is_some()
            || self.noise.is_some()
            || self.hb.is_some()
    }

    pub fn resolve(c: &Circuit) -> Result<SmallSignal, Decline> {
        let mut s = SmallSignal::default();
        for a in &c.analyses {
            match a {
                Analysis::Ac {
                    sweep,
                    points,
                    fstart,
                    fstop,
                    list,
                    hb,
                } => {
                    if s.ac.is_some() {
                        return Err(bad("lt:ac:multiple", "more than one .ac"));
                    }
                    s.ac = Some(AcSpec {
                        freqs: freq_list(*sweep, *points, *fstart, *fstop, list)?,
                        log: matches!(sweep, Sweep::Dec | Sweep::Oct),
                        loops: (c.loopgains.iter())
                            .map(|l| LoopSpec::resolve(c, l))
                            .collect::<Result<_, _>>()?,
                        hb: if *hb {
                            Some(crate::hb::side_option(c)?)
                        } else {
                            None
                        },
                    });
                }
                // a single `.dc temp` level: every point is a circuit of its own (front end) that
                // the job layer runs as a warm-started `.op` (`Sim::set_op_start`)
                // the `.dc` driver has nothing to sweep (`run_small` of it fails
                // with `NoAnalysis`)
                Analysis::Dc { sweeps } if crate::sweep::dc_temp_level(sweeps) => {}
                Analysis::Dc { sweeps } => {
                    if s.dc.is_some() {
                        return Err(bad("lt:dc:multiple", "more than one .dc"));
                    }
                    s.dc = Some(crate::sweep::resolve_dc(c, sweeps)?);
                }
                Analysis::Tf { output, input } => {
                    if s.tf.is_some() {
                        return Err(bad("lt:tf:multiple", "more than one .tf"));
                    }
                    s.tf = Some(crate::sweep::resolve_tf(c, output, input)?);
                }
                Analysis::Noise { .. } => {
                    if s.noise.is_some() {
                        return Err(bad("lt:noise:multiple", "more than one .noise"));
                    }
                    s.noise = Some(crate::noise::resolve(c, a)?);
                }
                Analysis::Hb { .. } => {
                    if s.hb.is_some() {
                        return Err(bad("fs:hb:multiple", "more than one .hb"));
                    }
                    let mut hb = crate::hb::HbSpec::resolve(a)?;
                    hb.stable = crate::hb::stable_option(c)?;
                    s.hb = Some(hb);
                }
                _ => {}
            }
        }
        if let Some(hb) = &mut s.hb {
            hb.osc = crate::hb::oscillator(c)?;
        }
        if let (Some(hb), Some(k)) = (&s.hb, s.noise.as_mut().and_then(|n| n.hb.as_mut())) {
            match hb.osc {
                Some(_) => crate::hb::harmonic(k, hb)?,
                None => crate::hb::input_side(k, hb)?,
            }
        }
        Ok(s)
    }
}

/// The DC-OP step context (t = 0, DC coefficients).
pub(crate) fn dc_step(p: &Plan) -> StepCx {
    StepCx {
        run: p.run,
        t: 0.0,
        h: 0.0,
        order: 1,
        method: Method::Trap,
        ag: [0.0; 7],
        delta_old: [0.0; 7],
        minbreak: 0.0,
        src_fact: 1.0,
        src_lt: false,
    }
}

/// Per output column: how its AC value is formed.
pub(crate) enum AcCol {
    Unk(usize),
    /// `sign * x[u]`.
    Signed(usize, f64),
    /// Sum over the instance's contributions: matrix (contrib index, column, sign), RHS
    /// excitation (contrib index, sign), linear capacitors (cap index, sign).
    Sum {
        mat: Vec<(usize, usize, f64)>,
        rhs: Vec<(usize, f64)>,
        caps: Vec<(usize, f64)>,
    },
    /// `sum of sign * column`, in order (a port current with terminal currents of its own).
    Mix(Vec<(AcCol, f64)>),
    /// `AcProbe::Row`: the device's row of probe `k` (`AcBufs::rows`) plus linear capacitors
    /// (cap index, sign).
    Row {
        k: usize,
        caps: Vec<(usize, f64)>,
    },
    /// `AcProbe::Kcl`: minus the sum of these columns (the instance's other probes).
    Kcl(Vec<AcCol>),
    Nan,
}

/// The current into instance `inst` at node `node` (or, at ground, minus the sum over the
/// instance's other voltage rows: KCL over the element), as contribution lists.
fn row_sum(p: &Plan, inst: u32, node: u32) -> AcCol {
    let rows: Vec<(u32, f64)> = if node != 0 {
        vec![(node, 1.0)]
    } else {
        // KCL over the element: minus the currents into its other (non-ground) terminals
        let mut r: Vec<u32> = p.circuit.instances[inst as usize]
            .terminals
            .iter()
            .copied()
            .filter(|&r| r != 0)
            .collect();
        r.sort_unstable();
        r.dedup();
        r.into_iter().map(|r| (r, -1.0)).collect()
    };
    let (mut mat, mut rhs, mut caps) = (Vec::new(), Vec::new(), Vec::new());
    for &(row, sg) in &rows {
        for (k, c) in p.contribs.iter().enumerate() {
            // device cells of the instance only: core cells (linear C/L aggregates, which sit
            // at the position of their first instance) are summed per capacitor below
            let cls = crate::plan::class_rank(c.class);
            if c.inst != inst || c.cell as usize >= p.n_dev_cells[cls] {
                continue;
            }
            match c.target {
                Target::Mat(r, col) if r == row => mat.push((k, col as usize, sg)),
                Target::Rhs(r) if r == row => rhs.push((k, -sg)),
                _ => {}
            }
        }
        for k in 0..p.caps.c.len() {
            if p.caps.inst[k] != inst {
                continue;
            }
            if p.caps.a[k] == row {
                caps.push((k, sg));
            }
            if p.caps.b[k] == row {
                caps.push((k, -sg));
            }
        }
    }
    AcCol::Sum { mat, rhs, caps }
}

fn probe_col(p: &Plan, k: u32) -> AcCol {
    use fs_dev::api::AcProbe;
    let (inst, _) = p.probes.list[k as usize];
    for (gi, &(first, n)) in p.probes.range.iter().enumerate() {
        if k >= first && k < first + n {
            return match p.groups[gi].ac_probes.get((k - first) as usize).copied() {
                Some(AcProbe::Unknown(node, s)) if s.is_nan() => row_sum(p, inst, node),
                Some(AcProbe::Unknown(u, s)) => AcCol::Signed(u as usize, s),
                Some(AcProbe::Cells) => {
                    let mut col =
                        cell_sum(p, inst, &p.groups[gi].ac_probe_cells[(k - first) as usize]);
                    if let AcCol::Sum { caps, .. } = &mut col {
                        *caps = probe_caps(p, k);
                    }
                    col
                }
                Some(AcProbe::Row) => AcCol::Row {
                    k: k as usize,
                    caps: probe_caps(p, k),
                },
                // minus the instance's other probes of the group, each formable on its own
                Some(AcProbe::Kcl) => {
                    let mut cols = Vec::new();
                    for k2 in first..first + n {
                        if k2 == k || p.probes.list[k2 as usize].0 != inst {
                            continue;
                        }
                        let own = p.groups[gi].ac_probes.get((k2 - first) as usize).copied();
                        if matches!(own, Some(AcProbe::Kcl | AcProbe::None) | None) {
                            return AcCol::Nan;
                        }
                        cols.push(probe_col(p, k2));
                    }
                    if cols.is_empty() {
                        AcCol::Nan
                    } else {
                        AcCol::Kcl(cols)
                    }
                }
                _ => AcCol::Nan,
            };
        }
    }
    AcCol::Nan
}

/// The time-domain form of probe `k` of a `Group::probes_from_cells` group: the same
/// contribution and capacitor lists as its AC column, resolved to cells for the engine's
/// per-row value (`PortCol`, engine `port_value`); `nan` when the probe is not a `Terminal`
/// row sum or a `Cells` list.
pub(crate) fn probe_port_col(p: &Plan, k: u32) -> crate::plan::PortCol {
    match probe_col(p, k) {
        AcCol::Sum { mat, rhs, caps } => {
            let mut c = crate::plan::PortCol {
                mat,
                rhs,
                caps,
                ..Default::default()
            };
            c.resolve(&p.contribs);
            c
        }
        _ => crate::plan::PortCol {
            nan: true,
            ..Default::default()
        },
    }
}

/// The core-owned capacitors of probe `k` (`Group::probe_caps`): (cap index, sign).
pub(crate) fn probe_caps(p: &Plan, k: u32) -> Vec<(usize, f64)> {
    p.probes
        .caps
        .iter()
        .filter(|c| c.0 == k)
        .map(|&(_, kc, sg)| (kc as usize, sg))
        .collect()
}

/// The current of an `AcProbe::Cells` probe: the instance's own contributions at the listed
/// `(class, cell, sign)` cells.
fn cell_sum(p: &Plan, inst: u32, cells: &[(fs_dev::api::Class, u32, f64)]) -> AcCol {
    let (mut mat, mut rhs) = (Vec::new(), Vec::new());
    for (k, c) in p.contribs.iter().enumerate() {
        if c.inst != inst {
            continue;
        }
        for &(cls, cell, sg) in cells {
            if c.class == cls && c.cell == cell {
                match c.target {
                    Target::Mat(_, col) => mat.push((k, col as usize, sg)),
                    Target::Rhs(_) => rhs.push((k, -sg)),
                }
            }
        }
    }
    AcCol::Sum {
        mat,
        rhs,
        caps: Vec::new(),
    }
}

fn cap_col(p: &Plan, state: u32) -> AcCol {
    let k = (state - p.caps.i_base) as usize;
    AcCol::Sum {
        mat: Vec::new(),
        rhs: Vec::new(),
        caps: vec![(k, 1.0)],
    }
}

/// Whether [`col_value`] of `c` reads cells the last `Engine::ac_freq` wrote.
fn reads_freq(p: &Plan, c: &AcCol) -> bool {
    use fs_ir::InstKind::{LossyLine, Ltra, SParam, TLine};
    // lines and S-parameter parts: only in the rows of their own branches, which no column sums
    let freq = |i: u32| {
        !matches!(
            p.circuit.instances[i as usize].kind,
            TLine | LossyLine | Ltra | SParam
        ) && (p.groups.iter())
            .any(|r| r.ac == fs_dev::api::AcSupport::Frequency && r.insts.contains(&i))
    };
    match c {
        AcCol::Sum { mat, .. } => mat.iter().any(|m| freq(p.contribs[m.0].inst)),
        AcCol::Row { k, .. } => freq(p.probes.list[*k].0),
        AcCol::Kcl(v) => v.iter().any(|c| reads_freq(p, c)),
        AcCol::Mix(v) => v.iter().any(|(c, _)| reads_freq(p, c)),
        AcCol::Unk(_) | AcCol::Signed(..) | AcCol::Nan => false,
    }
}

/// The value of one AC output column at angular frequency `w` (`x`: the solution).
pub(crate) fn col_value(
    p: &Plan,
    a: &crate::engine::AcBufs,
    x: &[C64],
    w: f64,
    freq_dep: bool,
    col: &AcCol,
) -> C64 {
    match col {
        AcCol::Unk(u) => x[*u],
        AcCol::Kcl(cols) => {
            let mut acc = C64::ZERO;
            for c in cols {
                let t = col_value(p, a, x, w, freq_dep, c);
                acc = C64::new(acc.re - t.re, acc.im - t.im);
            }
            acc
        }
        AcCol::Signed(u, s) => C64::new(s * x[*u].re, s * x[*u].im),
        AcCol::Mix(parts) => {
            let mut acc = C64::ZERO;
            for (c, sg) in parts {
                let t = col_value(p, a, x, w, freq_dep, c);
                acc = C64::new(acc.re + sg * t.re, acc.im + sg * t.im);
            }
            acc
        }
        AcCol::Nan => C64::new(fs_spec::NAN, fs_spec::NAN),
        AcCol::Sum { mat, rhs, caps } => {
            let mut acc = C64::ZERO;
            for &(ci, col, sg) in mat {
                let ct = &p.contribs[ci];
                let (cls, cell) = (crate::plan::class_rank(ct.class), ct.cell as usize);
                let mut yv = C64::new(a.g[cls][cell], w * a.c[cls][cell]);
                if freq_dep {
                    yv = C64::new(yv.re + a.fre[cls][cell], yv.im + a.fim[cls][cell]);
                }
                let t = yv.mul(x[col]);
                acc = C64::new(acc.re + sg * t.re, acc.im + sg * t.im);
            }
            for &(ci, sg) in rhs {
                let ct = &p.contribs[ci];
                let (cls, cell) = (crate::plan::class_rank(ct.class), ct.cell as usize);
                acc = C64::new(
                    acc.re + sg * a.sre[cls][cell],
                    acc.im + sg * a.sim[cls][cell],
                );
            }
            cap_sum(p, caps, x, w, acc)
        }
        AcCol::Row { k, caps } => {
            let mut acc = C64::ZERO;
            for &(u, gv, cv) in &a.rows[*k] {
                let t = C64::new(gv, w * cv).mul(x[u as usize]);
                acc = C64::new(acc.re + t.re, acc.im + t.im);
            }
            if freq_dep {
                for &(u, re, im) in &a.rowsf[*k] {
                    let t = C64::new(re, im).mul(x[u as usize]);
                    acc = C64::new(acc.re + t.re, acc.im + t.im);
                }
            }
            cap_sum(p, caps, x, w, acc)
        }
    }
}

/// `acc` plus the currents `sign * j*w*C*v` of the listed linear capacitors.
pub(crate) fn cap_sum(p: &Plan, caps: &[(usize, f64)], x: &[C64], w: f64, mut acc: C64) -> C64 {
    for &(k, sg) in caps {
        let v = x[p.caps.a[k] as usize].sub(x[p.caps.b[k] as usize]);
        let wc = w * p.caps.c[k];
        // j*w*C*v
        acc = C64::new(acc.re - sg * wc * v.im, acc.im + sg * wc * v.re);
    }
    acc
}

/// C19b: a device current column the small-signal model cannot form is written as NaN; one
/// result-neutral log notice per instance says so (a NaN in the output is data to compare
/// tools, not a warning).
fn ac_nan_notices(p: &Plan, cols: &[AcCol], out: &mut Vec<fs_dev::api::Diagnostic>) {
    let mut per: Vec<(u32, u64)> = Vec::new();
    for (s, c) in p.saves.iter().zip(cols) {
        let k = match *s {
            SaveCol::Probe(k) | SaveCol::StateProbe(_, k) => k,
            _ => continue,
        };
        if !matches!(c, AcCol::Nan) {
            continue;
        }
        let inst = p.probes.list[k as usize].0;
        match per.iter_mut().find(|e| e.0 == inst) {
            Some(e) => e.1 += 1,
            None => per.push((inst, 1)),
        }
    }
    for (inst, count) in per {
        out.push(fs_dev::api::Diagnostic {
            inst,
            key: "core:ac:current_nan",
            count,
            message: "AC terminal current(s) not available in the small-signal model, written \
                      as NaN (e.g. a VDMOS with drain and source on one node)",
        });
    }
}

fn ac_columns(p: &Plan) -> Vec<AcCol> {
    p.saves.iter().map(|s| ac_column(p, s)).collect()
}

pub(crate) fn ac_column(p: &Plan, s: &SaveCol) -> AcCol {
    match *s {
        // no default damping of inductors in the small signal
        SaveCol::Unk(u) | SaveCol::UnkProbe(u, _) => AcCol::Unk(u as usize),
        SaveCol::Probe(k) => probe_col(p, k),
        SaveCol::State(j) => cap_col(p, j),
        // the probe's row sum already holds the instance's own linear capacitors
        SaveCol::StateProbe(_, k) => probe_col(p, k),
        SaveCol::Nan => AcCol::Nan,
        SaveCol::Sum(ref v) => AcCol::Mix(v.iter().map(|c| (ac_column(p, c), 1.0)).collect()),
        SaveCol::Lin(ref v) => AcCol::Mix(
            v.iter()
                .map(|&(k, u)| (AcCol::Unk(u as usize), k))
                .collect(),
        ),
        SaveCol::Zero => AcCol::Sum {
            mat: Vec::new(),
            rhs: Vec::new(),
            caps: Vec::new(),
        },
        // the same row sums as in the time domain, with the small-signal cells
        SaveCol::Port(j) => {
            let pc = &p.port_cols[j as usize];
            if pc.nan {
                AcCol::Nan
            } else {
                let sum = AcCol::Sum {
                    mat: pc.mat.clone(),
                    rhs: pc.rhs.clone(),
                    caps: pc.caps.clone(),
                };
                if pc.cols.is_empty() {
                    sum
                } else {
                    // plus the terminal currents elements report on their own
                    let mut parts = vec![(sum, 1.0)];
                    parts.extend(pc.cols.iter().map(|(c, sg)| (ac_column(p, c), *sg)));
                    AcCol::Mix(parts)
                }
            }
        }
    }
}

pub(crate) fn engine_err(e: IterOut, what: &str) -> SimError {
    match e {
        IterOut::Mismatch => SimError::Internal("check mismatch".into()),
        IterOut::TooLarge(sz) => SimError::LuTooLarge(sz),
        IterOut::Unwritten(i) => SimError::Internal(format!(
            "device instance {i} did not write a declared cell ({what})"
        )),
        IterOut::Eval(i) => SimError::OpFailed {
            reason: format!("{what}: evaluation error in instance {i} (G1)"),
        },
        _ => SimError::OpFailed {
            reason: format!("{what}: non-finite small-signal stamp (G1)"),
        },
    }
}

/// Fold per-class cell arrays over the matrix slots (canonical order: CONST, STEP, ITER).
pub(crate) fn fold_slots(p: &Plan, cells: [&[f64]; 3], out: &mut [f64]) {
    for (s, o) in out.iter_mut().enumerate() {
        let mut acc = 0.0;
        for (cls, v) in cells.iter().enumerate() {
            let csr = &p.sched.mat[cls];
            for &c in &csr.cell[csr.range(s)] {
                acc += v[c as usize];
            }
        }
        *o = acc;
    }
}

/// [`fold_slots`] for many calls: the cells of a slot in one list, slots without a cell left out.
pub(crate) struct Fold {
    /// Slot and the end of its cells.
    slots: Vec<(u32, u32)>,
    /// Class and cell.
    cells: Vec<(u32, u32)>,
}

impl Fold {
    pub(crate) fn new(p: &Plan, n_slots: usize) -> Fold {
        let (mut slots, mut cells) = (Vec::new(), Vec::new());
        for s in 0..n_slots {
            let before = cells.len();
            for (cls, csr) in p.sched.mat.iter().enumerate() {
                let own = &csr.cell[csr.range(s)];
                cells.extend(own.iter().map(|&c| (cls as u32, c)));
            }
            if cells.len() > before {
                slots.push((s as u32, cells.len() as u32));
            }
        }
        Fold { slots, cells }
    }

    /// `out` of the slots without a cell stays 0.
    pub(crate) fn run(&self, v: [&[f64]; 3], out: &mut [f64]) {
        let mut from = 0;
        for &(s, end) in &self.slots {
            let mut acc = 0.0;
            for &(cls, c) in &self.cells[from..end as usize] {
                acc += v[cls as usize][c as usize];
            }
            out[s as usize] = acc;
            from = end as usize;
        }
    }
}

/// Fold per-class cell arrays over the RHS rows.
pub(crate) fn fold_rows(p: &Plan, cells: [&[f64]; 3], out: &mut [f64]) {
    for (r, o) in out.iter_mut().enumerate() {
        let mut acc = 0.0;
        for (cls, v) in cells.iter().enumerate() {
            let csr = &p.sched.rhs[cls];
            for &c in &csr.cell[csr.range(r)] {
                acc += v[c as usize];
            }
        }
        *o = acc;
    }
}

/// `.ac`: the OP, the small-signal load, then one complex solve per frequency.
pub(crate) fn run_ac<E: Engine>(
    p: &Plan,
    e: &mut E,
    sink: &mut dyn RowSink,
    stats: &mut RunStats,
    diag: Diag,
) -> Result<(), SimError> {
    let Some(spec) = &p.ss.ac else {
        return Err(SimError::NoAnalysis("ac"));
    };
    if let Some(limit) = spec.hb {
        return crate::hb::run_ac_hb(p, spec, limit, e, sink, stats, diag);
    }
    let sc = dc_step(p);
    e.s2(Phase::DcOp).map_err(SimError::Internal)?;
    let mut cyc = Cycle::new(p.n_unk, p.n_decisions);
    cyc.g7_off = diag.g7_off;
    stats.op_path = op_checked(e, &sc, Phase::DcOp, stats, &mut cyc)?;
    crate::bias::at_op(p, e.x(), stats);
    let ic = fs_dev::api::IterCx {
        step: &sc,
        mode: Mode {
            phase: Phase::DcOp,
            init: Init::Float,
        },
        iter: 1,
        lin_check: false,
    };
    e.ac_load(&ic).map_err(|x| engine_err(x, "AC load"))?;
    e.ac_sweep(spec.freqs.len());
    let n_slots = p.sym.n_slots();
    let (mut g, mut c) = (vec![0.0; n_slots], vec![0.0; n_slots]);
    let (mut bre, mut bim) = (vec![0.0; p.n_unk], vec![0.0; p.n_unk]);
    let freq_dep = p
        .groups
        .iter()
        .any(|r| r.ac == fs_dev::api::AcSupport::Frequency);
    {
        let a = e.ac_bufs();
        fold_slots(p, [&a.g[0], &a.g[1], &a.g[2]], &mut g);
        fold_slots(p, [&a.c[0], &a.c[1], &a.c[2]], &mut c);
        fold_rows(p, [&a.sre[0], &a.sre[1], &a.sre[2]], &mut bre);
        fold_rows(p, [&a.sim[0], &a.sim[1], &a.sim[2]], &mut bim);
    }
    if !(g
        .iter()
        .chain(&c)
        .chain(&bre)
        .chain(&bim)
        .all(|v| v.is_finite()))
    {
        return Err(SimError::OpFailed {
            reason: "non-finite small-signal matrix (G1)".into(),
        });
    }
    // one immutable `G + jwC` system per sweep (`fs_lu::GcSys`: the LU keeps its per-sweep
    // screen terms by its id)
    let gc = fs_lu::GcSys::new(g, c);
    let (g, c) = (gc.g(), gc.c());
    // network parameters: their own systems, their columns put into the rows
    let sink = &mut crate::net::NetRun::new(p, e, sink)?;
    let cols = ac_columns(p);
    ac_nan_notices(p, &cols, &mut stats.diagnostics);
    let fold = Fold::new(p, if freq_dep { n_slots } else { 0 });
    // consecutive frequencies are solved in lanes (T1: in lockstep, `Engine::ac_solve_lanes`);
    // one at a time where the state of the last `Engine::ac_freq` is read after the solve
    let after = freq_dep && (sink.noise() || cols.iter().any(|c| reads_freq(p, c)));
    let lanes = if after { 1 } else { fs_lu::AC_LANES };
    // the frequency-dependent part (re, im) per lane; only networks need it after the matrix
    let kept = if sink.any() { lanes } else { 1 };
    let mut fs = vec![(vec![0.0; n_slots], vec![0.0; n_slots]); if freq_dep { kept } else { 0 }];
    // frequency-dependent: the lane matrices are built here; otherwise the engine builds
    // `G + j w C` itself (`Engine::ac_solve_gc_lanes`)
    let mut ys: Vec<Vec<C64>> = (0..if freq_dep { lanes } else { 0 })
        .map(|_| vec![C64::ZERO; n_slots])
        .collect();
    // G1 on `w * c[s]` for every slot without forming it: |w| * |c[s]| <= |w| * max |c| and
    // rounding is monotone, so every product is finite iff the one with the largest |c| is
    // (all c are finite, checked above; no slots: nothing to check)
    let c_max = c.iter().fold(0.0f64, |m, v| fs_spec::fmax(m, v.abs()));
    let mut ws = [0.0f64; fs_lu::AC_LANES];
    let b0: Vec<C64> = (1..p.n_unk).map(|r| C64::new(bre[r], bim[r])).collect();
    let mut bl = vec![vec![C64::ZERO; p.n]; lanes];
    let mut x = vec![C64::ZERO; p.n_unk];
    // `.loopgain`: two more right-hand sides per probe on the factors of the deck's own
    // solve; its columns follow the deck's. Without a card the calls are those of today.
    let loops = &spec.loops;
    let extra: Vec<Vec<C64>> = loops.iter().flat_map(|l| l.rhs(p.n)).collect();
    let mut fwd: Vec<&[C64]> = vec![&b0];
    fwd.extend(extra.iter().map(Vec::as_slice));
    let rhs = fs_lu::MultiRhs {
        fwd: &fwd,
        adj: &[],
    };
    let mut el = vec![vec![C64::ZERO; p.n]; extra.len() * lanes];
    let mut undefined = vec![0u64; loops.len()];
    let mut row = vec![0.0; 2 * (p.saves.len() + loops.len())];
    let mut meta = p.meta.clone();
    if loops.is_empty() {
        sink.begin("ac", &p.columns);
    } else {
        let mut names = p.columns.clone();
        names.extend(loops.iter().map(|l| l.column.clone()));
        sink.begin("ac", &names);
        meta.plain_columns.resize(names.len(), false);
    }
    meta.axis_log = spec.log;
    sink.meta(&meta);
    for chunk in spec.freqs.chunks(lanes) {
        if let Some(stop) = e.interrupt() {
            // (it counts them: the same number on every machine)
            chunk.iter().for_each(|_| stop());
        }
        // y = G + jwC per lane (frequency-dependent: built here, with the G1 finiteness check
        // folded into the same pass, the same verdict as checking every finished cell; else
        // G1 by `c_max` and the engine builds it); a failing lane ends the chunk: the lanes
        // before it are solved and written first, as one frequency at a time would
        let mut m = chunk.len();
        for (l, &f) in chunk.iter().enumerate() {
            let w = 2.0 * std::f64::consts::PI * f;
            if !freq_dep {
                ws[l] = w;
                if n_slots > 0 && !(w * c_max).is_finite() {
                    m = l;
                    break;
                }
                continue;
            }
            e.ac_freq(w);
            let a = e.ac_bufs();
            let (fre, fim) = &mut fs[l % kept];
            fold.run([&a.fre[0], &a.fre[1], &a.fre[2]], fre);
            fold.run([&a.fim[0], &a.fim[1], &a.fim[2]], fim);
            let y = &mut ys[l];
            let mut fin = true;
            for s in 0..n_slots {
                let v = C64::new(g[s] + fre[s], w * c[s] + fim[s]);
                fin &= v.re.is_finite() & v.im.is_finite();
                y[s] = v;
            }
            if !fin {
                m = l;
                break;
            }
        }
        let r = {
            let mut br: Vec<&mut [C64]> = bl[..m].iter_mut().map(Vec::as_mut_slice).collect();
            if freq_dep {
                for b in br.iter_mut() {
                    b.copy_from_slice(&b0);
                }
                let yr: Vec<&[C64]> = ys[..m].iter().map(Vec::as_slice).collect();
                if loops.is_empty() {
                    e.ac_solve_lanes(&yr, &mut br)
                } else {
                    br.extend(el[..extra.len() * m].iter_mut().map(Vec::as_mut_slice));
                    e.ac_multi_lanes(AcSys::Circuit, &yr, &rhs, &mut br, &mut [])
                }
            } else if !loops.is_empty() {
                br.extend(el[..extra.len() * m].iter_mut().map(Vec::as_mut_slice));
                e.ac_multi_gc_lanes(AcSys::Circuit, &gc, &ws[..m], &rhs, &mut br, &mut [])
            } else {
                e.ac_solve_gc_lanes(&gc, &ws[..m], &b0, &mut br)
            }
        };
        let mut done = match &r {
            Ok(()) => m,
            Err((l, _)) => *l,
        };
        let net = sink.solve(p, e, &chunk[..done], freq_dep.then_some(&fs[..]));
        if let Err((l, _)) = &net {
            done = *l;
        }
        for (l, (&f, b)) in chunk.iter().zip(&bl).enumerate().take(done) {
            let w = 2.0 * std::f64::consts::PI * f;
            x[0] = C64::ZERO;
            let mut fin = true;
            for (xs, bs) in x[1..].iter_mut().zip(b) {
                fin &= bs.re.is_finite() & bs.im.is_finite();
                *xs = *bs;
            }
            for q in 0..extra.len() {
                let s = &el[q * m + l];
                fin &= s.iter().all(|v| v.re.is_finite() & v.im.is_finite());
            }
            if !fin {
                return Err(SimError::OpFailed {
                    reason: format!("non-finite AC solution at {f:e} Hz (G1)"),
                });
            }
            let a = e.ac_bufs();
            for (k, col) in cols.iter().enumerate() {
                let v = col_value(p, a, &x[..], w, freq_dep, col);
                row[2 * k] = v.re;
                row[2 * k + 1] = v.im;
            }
            for (k, lp) in loops.iter().enumerate() {
                let (e, j) = (&el[2 * k * m + l], &el[(2 * k + 1) * m + l]);
                let t = loop_gain(lp.read(e), lp.read(j)).unwrap_or_else(|| {
                    undefined[k] += 1;
                    C64::new(fs_spec::NAN, fs_spec::NAN)
                });
                let c = cols.len() + k;
                (row[2 * c], row[2 * c + 1]) = (t.re, t.im);
            }
            sink.row_flags(
                f,
                &row,
                RowFlags {
                    breakpoint: false,
                    ..Default::default()
                },
            );
            stats.rows += 1;
        }
        if let Err((_, err)) = net {
            return Err(err);
        }
        if let Err((l, err)) = r {
            let f = chunk[l];
            return Err(match err {
                IterOut::Mismatch => SimError::Internal("check mismatch".into()),
                IterOut::TooLarge(sz) => SimError::LuTooLarge(sz),
                _ => SimError::OpFailed {
                    reason: format!("singular AC matrix at {f:e} Hz"),
                },
            });
        }
        if m < chunk.len() {
            let f = chunk[m];
            return Err(SimError::OpFailed {
                reason: format!("non-finite AC matrix at {f:e} Hz (G1)"),
            });
        }
    }
    sink.end();
    for (l, &count) in loops.iter().zip(&undefined).filter(|(_, n)| **n > 0) {
        stats.diagnostics.push(fs_dev::api::Diagnostic {
            inst: l.inst,
            key: "core:ac:loopgain_nan",
            count,
            message: "loop gain of .loopgain infinite at some frequencies, written as NaN",
        });
    }
    sink.diagnostics(&mut stats.diagnostics);
    (stats.loads, stats.solves, stats.lu_fallbacks) = e.work();
    (stats.lu_branch_moved, stats.lu_branch_risk) = e.lu_branch();
    e.diagnostics(&mut stats.diagnostics);
    crate::sim::run_declined(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn end_rule() {
        let v = freq_list(Sweep::Lin, 7.0, 0.1, 1.3, &[]).unwrap();
        assert_eq!(v.len(), 7);
        assert_eq!(*v.last().unwrap(), 1.3);
        let v = freq_list(Sweep::Lin, 4.0, 1000.0, 100.0, &[]).unwrap();
        assert_eq!(v, vec![100.0, 400.0, 700.0, 1000.0]);
        let v = freq_list(Sweep::List, 0.0, 0.0, 0.0, &[1e3, 10.0, 33.0, 1e3]).unwrap();
        assert_eq!(v, vec![10.0, 33.0, 1e3]);
        assert_eq!(
            freq_list(Sweep::Lin, 1.0, 10.0, 1e3, &[]).unwrap(),
            vec![10.0]
        );
    }

    /// Every `.ac`/`.noise`/`.dc` probe of `tests/fixtures/sweep_end/lt17_2_4.tsv` (498
    /// LTspice 17.2.4 axes around the end rule's thresholds) has LTspice's point count and last
    /// value. `.noise` uses the `.ac` list (`crate::noise`), LTspice the same rule.
    #[test]
    fn end_rule_lt_fixture() {
        use fs_ir::{DcKind, DcSweep};
        // read at run time: a compiled-in tests/ file breaks the gsel changed-files table
        let p = fs_spec::manifest_dir!().join("../../tests/fixtures/sweep_end/lt17_2_4.tsv");
        let tsv = std::fs::read_to_string(&p).unwrap();
        let (mut rows, mut bad) = (0, Vec::new());
        for l in tsv.lines().filter(|l| !l.starts_with('#')) {
            let c: Vec<&str> = l.split('\t').collect();
            let num = |i: usize| c[i].parse::<f64>().unwrap();
            let (pts, start, stop, n, last) = (num(2), num(3), num(4), num(5) as usize, num(6));
            let v = if c[0] == "ac" || c[0] == "noise" {
                let sweep = match c[1] {
                    "dec" => Sweep::Dec,
                    "oct" => Sweep::Oct,
                    _ => Sweep::Lin,
                };
                freq_list(sweep, pts, start, stop, &[]).unwrap()
            } else {
                let kind = match c[1] {
                    "dec" => DcKind::Dec,
                    "oct" => DcKind::Oct,
                    _ => DcKind::Lin,
                };
                let s = DcSweep {
                    source: "v1".into(),
                    start,
                    stop,
                    step: pts,
                    kind,
                    list: Vec::new(),
                };
                crate::sweep::dc_values(&s).unwrap().0
            };
            rows += 1;
            // LTspice reads some stops one ulp off (10.1 -> 10.100000000000001)
            let l_ok = v
                .last()
                .is_some_and(|x| (x.abs() - last).abs() <= 1e-12 * fs_spec::fmax(last, 1.0));
            if v.len() != n || !l_ok {
                bad.push(format!("{l}: fs n={} last={:?}", v.len(), v.last()));
            }
        }
        assert_eq!(rows, 498);
        assert!(
            bad.is_empty(),
            "{} of {rows} differ:\n{}",
            bad.len(),
            bad.join("\n")
        );
    }

    /// `loop_gain` on the two injection solutions of a chosen two-port (closed form from its
    /// y-parameters): the bilateral loop gain, the same with the probe reversed; T = 0,
    /// |T| = 1e9 and an infinite T.
    #[test]
    fn loop_gain_of_y_parameters() {
        let add = |a: C64, b: C64| C64::new(a.re + b.re, a.im + b.im);
        let div = |a: C64, b: C64| a.mul(b.recip());
        let run = |y: [C64; 4]| {
            // run E: V(A) - V(B) = 1, run J: V(A) = V(B) with 1 A into A
            let [aa, ab, ba, bb] = y;
            let sum = add(add(aa, ab), add(ba, bb));
            let p = div(add(ab, bb), sum);
            let one = C64::new(1.0, 0.0);
            let i1 = add(ba.mul(p), bb.mul(p.sub(one)));
            let v2 = div(one, sum);
            loop_gain((p, i1), (v2, add(ba, bb).mul(v2)))
        };
        let z = |re: f64, im: f64| C64::new(re, im);
        let cases = [
            // forward and reverse transmission, complex
            [z(1e-3, 2e-4), z(4e-2, -1e-3), z(-3e-3, 5e-3), z(2e-4, 7e-4)],
            [z(1.0, 0.0), z(1e9, 0.0), z(0.0, 0.0), z(1e-3, 0.0)],
            [z(2.0, 1.0), z(-1.5, 0.0), z(0.0, 0.0), z(1.0, 0.0)],
        ];
        for y in cases {
            let want = div(add(y[1], y[2]), add(y[0], y[3]));
            for y in [y, [y[3], y[2], y[1], y[0]]] {
                let t = run(y).unwrap();
                let e = t.sub(want).mag() / want.mag();
                assert!(e < 1e-6, "{y:?}: {t:?}, want {want:?}");
            }
        }
        // no transmission: exactly 0, not a division by zero
        let o = C64::ZERO;
        assert_eq!(run([z(0.5, 0.0), o, o, z(0.5, 0.0)]), Some(o));
        // yaa + ybb = 0: infinite
        let one = z(1.0, 0.0);
        assert_eq!(loop_gain((one, o), (o, o)), None);
    }

    /// `Engine::ac_multi_gc_lanes` / `ac_multi_lanes` (several right-hand sides per
    /// factorization) on both tiers and in check mode: the bits of one `ac_solve` /
    /// `ac_solve_t` per right-hand side at every frequency, over a sweep whose pivot order must
    /// change (a weak pivot decades above the first frequency), with a second matrix solved in
    /// between that must not disturb the first.
    #[test]
    fn multi_rhs_matches_single_solves() {
        use crate::check::Lockstep;
        use crate::engine::{AcSys, Rt, ac_y};
        use crate::t0::T0;
        use crate::t1::T1;
        use fs_lu::{AC_LANES, GcSys, MultiRhs};
        type Out = (Vec<Vec<C64>>, u64);
        let dir = std::env::temp_dir().join(format!("fs-core-multi-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let net = dir.join("multi.net");
        let mut deck = String::from("* multi\nV1 n0 0 AC 1\n");
        for k in 0..12 {
            deck += &format!("R{k} n{k} n{} {}\n", k + 1, 10.0 + k as f64);
            deck += &format!("C{k} n{} 0 {}n\n", k + 1, 1 + k);
            deck += &format!("L{k} n{} m{k} {}u\nRl{k} m{k} 0 1k\n", k + 1, 1 + k);
        }
        // nodes between inductors only (no diagonal): a unit pivot next to `w L`, good at 1 Hz
        // and weak decades later
        deck += "V2 p0 0 0\n";
        for k in 0..4 {
            deck += &format!("Ls{k} p{k} p{} {} Rser=0\n", k + 1, 1 + k);
        }
        deck += "Rs p4 0 1\nGs p4 0 n2 0 1m\n";
        deck += "G1 n3 0 n9 0 1m\n.ac dec 20 1 1g\n.end\n";
        std::fs::write(&net, deck).unwrap();
        let d = fs_front::load(&net, &fs_front::FrontOptions::default()).expect("deck loads");
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!d.has_errors(), "{}", d.render_diagnostics());
        let c = d.circuits.into_iter().next().expect("one circuit");
        let p = crate::plan(&c, &crate::PlanOptions::default()).unwrap_or_else(|d| panic!("{d:?}"));
        let freqs = &p.ss.ac.as_ref().unwrap().freqs;
        let unit = |k: usize, v: C64| {
            let mut b = vec![C64::ZERO; p.n];
            b[k % p.n] = v;
            b
        };
        let fwd = [
            unit(0, C64::new(1.0, 0.0)),
            unit(5, C64::new(0.3, -2.0)),
            unit(p.n - 1, C64::new(1.0, 0.0)),
        ];
        let adj = [unit(3, C64::new(1.0, 0.0)), unit(7, C64::new(0.0, 1.0))];
        let (nf, na) = (fwd.len(), adj.len());

        /// `mode` 0: single solves, 1: gc lanes, 2: given matrices, each with a reference
        /// matrix in between; per frequency the solutions of `fwd`, then `adj`.
        fn sweep<E: Engine>(
            p: &Plan,
            e: &mut E,
            mode: u8,
            freqs: &[f64],
            fwd: &[Vec<C64>],
            adj: &[Vec<C64>],
        ) -> Out {
            let sc = dc_step(p);
            e.s2(Phase::DcOp).unwrap();
            let mut st = RunStats::default();
            let mut cyc = Cycle::new(p.n_unk, p.n_decisions);
            op_checked(e, &sc, Phase::DcOp, &mut st, &mut cyc).unwrap();
            let ic = fs_dev::api::IterCx {
                step: &sc,
                mode: Mode {
                    phase: Phase::DcOp,
                    init: Init::Float,
                },
                iter: 1,
                lin_check: false,
            };
            assert!(e.ac_load(&ic).is_ok());
            e.ac_sweep(freqs.len());
            let ns = p.sym.n_slots();
            let (mut g, mut c) = (vec![0.0; ns], vec![0.0; ns]);
            let a = e.ac_bufs();
            fold_slots(p, [&a.g[0], &a.g[1], &a.g[2]], &mut g);
            fold_slots(p, [&a.c[0], &a.c[1], &a.c[2]], &mut c);
            let refg: Vec<f64> = g.iter().map(|v| v * 1.5).collect();
            let gr = GcSys::new(refg, c.clone());
            let gc = GcSys::new(g, c);
            let before = e.work().1;
            let mut out = Vec::new();
            for chunk in freqs.chunks(AC_LANES) {
                let m = chunk.len();
                let ws: Vec<f64> = chunk.iter().map(|f| f * std::f64::consts::TAU).collect();
                if mode == 0 {
                    for &w in &ws {
                        let y = ac_y(gc.g(), gc.c(), w);
                        for b in fwd {
                            let mut x = b.clone();
                            assert!(e.ac_solve(&y, &mut x).is_ok());
                            out.push(x);
                        }
                        for b in adj {
                            let mut z = b.clone();
                            assert!(e.ac_solve_t(&mut z).is_ok());
                            out.push(z);
                        }
                    }
                    continue;
                }
                let f: Vec<&[C64]> = fwd.iter().map(Vec::as_slice).collect();
                let t: Vec<&[C64]> = adj.iter().map(Vec::as_slice).collect();
                let rhs = MultiRhs { fwd: &f, adj: &t };
                let ys: Vec<Vec<C64>> = ws.iter().map(|&w| ac_y(gc.g(), gc.c(), w)).collect();
                let yr: Vec<&[C64]> = ys.iter().map(Vec::as_slice).collect();
                let buf = |e: &mut E, sys: AcSys, gs: &GcSys| {
                    let mut x = vec![vec![C64::ZERO; p.n]; fwd.len() * m];
                    let mut z = vec![vec![C64::ZERO; p.n]; adj.len() * m];
                    let mut xr: Vec<&mut [C64]> = x.iter_mut().map(Vec::as_mut_slice).collect();
                    let mut zr: Vec<&mut [C64]> = z.iter_mut().map(Vec::as_mut_slice).collect();
                    let r = if mode == 1 || sys == AcSys::Reference {
                        e.ac_multi_gc_lanes(sys, gs, &ws, &rhs, &mut xr, &mut zr)
                    } else {
                        e.ac_multi_lanes(sys, &yr, &rhs, &mut xr, &mut zr)
                    };
                    assert!(r.is_ok());
                    (x, z)
                };
                let (x, z) = buf(e, AcSys::Circuit, &gc);
                buf(e, AcSys::Reference, &gr);
                for l in 0..m {
                    out.extend((0..fwd.len()).map(|q| x[q * m + l].clone()));
                    out.extend((0..adj.len()).map(|k| z[k * m + l].clone()));
                }
            }
            (out, e.work().1 - before)
        }

        let caches = fs_dev::api::DevCaches::default();
        let bits = |o: &Out| -> Vec<(u64, u64)> {
            let it = o.0.iter().flatten();
            it.map(|v| (v.re.to_bits(), v.im.to_bits())).collect()
        };
        let run0 = |mode| {
            let mut e = Rt::<T0>::new(&p, &caches).unwrap();
            sweep(&p, &mut e, mode, freqs, &fwd, &adj)
        };
        let want = run0(0);
        assert_eq!(want.0.len(), freqs.len() * (nf + na));
        assert!(
            want.0
                .iter()
                .flatten()
                .all(|v| v.re.is_finite() && v.im.is_finite())
        );
        for mode in [1, 2] {
            let r0 = run0(mode);
            let mut e1 = Rt::<T1>::new(&p, &caches).unwrap();
            let r1 = sweep(&p, &mut e1, mode, freqs, &fwd, &adj);
            // the sweep needs more than its first pivot order (else the fallback is untested)
            let reorders = e1.ac.as_deref().unwrap().lu.lu.counts().0;
            assert!(reorders > 1, "{reorders} reorder(s)");
            let mut ec = Lockstep::new(&p, &caches).unwrap();
            let rc = sweep(&p, &mut ec, mode, freqs, &fwd, &adj);
            assert!(ec.take_mismatch().is_none());
            for (name, r) in [("T0", &r0), ("T1", &r1), ("check", &rc)] {
                assert!(bits(r) == bits(&want), "mode {mode} {name}");
                // both matrices count their solves
                assert_eq!(r.1, 2 * want.1, "mode {mode} {name}: solves");
            }
        }
    }
}
