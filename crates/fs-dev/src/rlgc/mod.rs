//! Lossy coupled line from R, L, G, C per metre (`W` with `N=`). The
//! network of the line: [`fs_sparam::line`]; stamps
//! and noise: [`crate::nport`]; tables: [`fit`].
//!
//! `.op`, `.dc`, `.tf`, `.ac` and `.noise` use the exact line, with the rows of a table as they are
//! ([`rows`]); `.tran` a model of it up to a highest frequency: delays and poles, from the fit of the
//! table ([`fs_sparam::delay`], [`tran`], [`band`]).

pub mod fit;
mod rows;
pub(crate) mod tran;

use fs_ir::{Analysis, Circuit, InstId, InstKind, Instance, Value};
use fs_sparam::line::uniform_line;
use fs_sparam::memo::Memo;
use fs_sparam::{C64, delay, stored, work};

use crate::api::{Decline, DeviceKind, Group, PlanCx};
use crate::nport::{NPortGroup, Port, Rows, Source};
use crate::params;
use crate::snptran::{Fast, speeds};
use fit::{Foster, Reactive, min_eigen_scaled};
use rows::{Given, TableRows};

const KEY: &str = "line:elem:W";
/// Most conductors (without the reference): both ends have names for their currents.
pub const MAX_N: usize = fs_ir::MOST_CURRENTS / 2 - 1;
/// Corners of the constant loss tangent of `Gd` (rad/s: 10 mHz, 1 THz), and the frequency at which
/// the capacitance is `Co` (1 GHz). `G = Go + f Gd` holds within 1 % from 1 Hz to 15 GHz ([`off_law`]).
const LOSS_LO: f64 = 2.0 * std::f64::consts::PI * 1e-2;
const LOSS_HI: f64 = 2.0 * std::f64::consts::PI * 1e12;
const LOSS_AT: f64 = 2.0 * std::f64::consts::PI * 1e9;
/// Smallest eigenvalue (matrix scaled to a unit diagonal) that still counts as semidefinite:
/// tables are written with 6 or more digits.
const PSD_TOL: f64 = 1e-6;
/// Largest S error of the fit at the table's own frequencies: warning, decline.
const MISFIT_WARN: f64 = 1e-2;
const MISFIT_MAX: f64 = 5e-2;
/// Largest relative error of R and of the attenuation in the fit for `.tran`: warning.
const LOSS_WARN: f64 = 0.1;
/// Fewest table rows.
const MIN_ROWS: usize = 4;

/// Impedance and admittance per metre as functions of the frequency.
#[derive(Clone, Debug)]
enum Law {
    /// The `.model` constants (IBIS-ISS 1.0, 11.8-11.9), full matrices.
    Constants {
        lo: Vec<f64>,
        co: Vec<f64>,
        ro: Vec<f64>,
        go: Vec<f64>,
        rs: Vec<f64>,
        gd: Vec<f64>,
    },
    Table {
        z: Foster,
        y: Foster,
    },
}

impl Law {
    fn at(&self, w: f64, z: &mut [C64], y: &mut [C64]) {
        use std::f64::consts::PI;
        match self {
            Law::Constants {
                lo,
                co,
                ro,
                go,
                rs,
                gd,
            } => {
                let sf = (w / (2.0 * PI)).sqrt();
                let (re, im) = dielectric(w);
                let c1 = re / (PI * PI);
                let g1 = -(w * im) / (PI * PI);
                for (k, z) in z.iter_mut().enumerate() {
                    *z = C64::new(ro[k] + sf * rs[k], w * lo[k] + sf * rs[k]);
                }
                for (k, y) in y.iter_mut().enumerate() {
                    *y = C64::new(go[k] + g1 * gd[k], w * (co[k] + c1 * gd[k]));
                }
            }
            Law::Table { z: a, y: b } => {
                foster_at(a, w, z);
                foster_at(b, w, y);
            }
        }
    }

    /// Every number of the law, for the memo of [`model`].
    fn bits(&self, out: &mut Vec<u64>) {
        let mut put = |v: &[f64]| out.extend(v.iter().map(|v| v.to_bits()));
        match self {
            Law::Constants {
                lo,
                co,
                ro,
                go,
                rs,
                gd,
            } => {
                for m in [lo, co, ro, go, rs, gd] {
                    put(m);
                }
            }
            Law::Table { z, y } => {
                for f in [z, y] {
                    put(&f.r0);
                    put(&f.linf);
                    for (p, r) in &f.poles {
                        put(&[*p]);
                        put(r);
                    }
                }
            }
        }
    }

    /// L and C at infinite frequency (they set the reference resistance).
    fn high(&self) -> (Vec<f64>, Vec<f64>) {
        match self {
            Law::Constants { lo, co, gd, .. } => {
                let k = dielectric_offset() / (std::f64::consts::PI * std::f64::consts::PI);
                let c = co.iter().zip(gd).map(|(c, g)| c - k * g).collect();
                (lo.clone(), c)
            }
            Law::Table { z, y } => (z.linf.clone(), y.linf.clone()),
        }
    }
}

/// `Re ln((w2 + jw) / (w1 + jw))`.
fn log_ratio(w: f64) -> f64 {
    0.5 * fs_libm::log((LOSS_HI * LOSS_HI + w * w) / (LOSS_LO * LOSS_LO + w * w))
}

fn dielectric_offset() -> f64 {
    log_ratio(LOSS_AT)
}

/// `ln((w2 + jw)/(w1 + jw)) - Re ln(..)|1 GHz`, real and imaginary part.
fn dielectric(w: f64) -> (f64, f64) {
    let im = fs_libm::atan(w / LOSS_HI) - fs_libm::atan(w / LOSS_LO);
    (log_ratio(w) - dielectric_offset(), im)
}

/// By how much the loss of `Gd` at `f` (Hz) is below `f Gd`, relative.
fn off_law(f: f64) -> f64 {
    use std::f64::consts::PI;
    1.0 + 2.0 / PI * dielectric(2.0 * PI * f).1
}

fn foster_at(f: &Foster, w: f64, out: &mut [C64]) {
    for (k, o) in out.iter_mut().enumerate() {
        *o = C64::new(f.r0[k], w * f.linf[k]);
    }
    for (p, r) in &f.poles {
        let d = w * w + p * p;
        let (re, im) = (w * w / d, w * p / d);
        for (o, r) in out.iter_mut().zip(r) {
            *o = C64::new(o.re + r * re, o.im + r * im);
        }
    }
}

/// The exact line as rows of [`crate::nport`]: with `rho_e = 1 - Se`, `rho_o = 1 + So` and the
/// sums and differences of the two ends,
/// `rho_e (v1 + v2) = r (2 - rho_e)(i1 + i2)`, `(2 - rho_o)(v1 - v2) = r rho_o (i1 - i2)`.
struct ExactLine {
    n: usize,
    len: f64,
    r: f64,
    /// Without inductance (`r` is then only a resistance of the right size).
    no_l: bool,
    law: Law,
    /// The table as it is; `law` is its fit.
    rows: Option<TableRows>,
    z: Vec<C64>,
    y: Vec<C64>,
}

impl ExactLine {
    fn new(n: usize, len: f64, law: Law) -> ExactLine {
        let (l, c) = law.high();
        let tr = |m: &[f64]| (0..n).map(|i| m[i * n + i]).sum::<f64>();
        let no_l = tr(&l) == 0.0;
        let r = match &law {
            Law::Constants { ro, .. } if no_l && tr(&c) > 0.0 => tr(ro) * len,
            Law::Constants { ro, go, .. } if no_l => (tr(ro) / tr(go)).sqrt(),
            _ => (tr(&l) / tr(&c)).sqrt(),
        };
        ExactLine {
            n,
            len,
            r,
            no_l,
            law,
            rows: None,
            z: vec![C64::new(0.0, 0.0); n * n],
            y: vec![C64::new(0.0, 0.0); n * n],
        }
    }
}

impl ExactLine {
    /// The reference of the model of a line without inductance, which has no natural one: between
    /// its total resistance and its characteristic impedance at the end of the band
    fn diffusive(&self, w_max: f64) -> f64 {
        let c = self.law.high().1[0];
        if c > 0.0 {
            // r = R l here
            (self.r * (self.r / self.len / (w_max * c)).sqrt()).sqrt()
        } else {
            self.r
        }
    }
}

impl Source for ExactLine {
    fn rows(&mut self, omega: f64, rows: &mut Rows) {
        let (n, r) = (self.n, self.r);
        self.law.at(omega, &mut self.z, &mut self.y);
        if let Some(t) = &self.rows {
            t.follow(omega, &mut self.z, &mut self.y);
        }
        let Some(s) = uniform_line(n, &self.z, &self.y, self.len, r) else {
            rows.p.fill(C64::new(f64::NAN, f64::NAN));
            return;
        };
        let zero = C64::new(0.0, 0.0);
        for i in 0..n {
            for j in 0..n {
                let two = if i == j { 2.0 } else { 0.0 };
                let (e, o) = (s.rho_e[i * n + j], s.rho_o[i * n + j]);
                // even rows 0..n, odd rows n..2n
                let (pe, qe) = (e, C64::new(r * (two - e.re), zero.im - r * e.im));
                let (po, qo) = (C64::new(two - o.re, -o.im), C64::new(r * o.re, r * o.im));
                let m = 2 * n;
                for (col, sign) in [(j, 1.0), (n + j, -1.0)] {
                    rows.p[i * m + col] = pe;
                    rows.q[i * m + col] = qe;
                    rows.p[(n + i) * m + col] = C64::new(sign * po.re, sign * po.im);
                    rows.q[(n + i) * m + col] = C64::new(sign * qo.re, sign * qo.im);
                }
            }
        }
    }
}

// ------------------------------------------------------------------ data and checks

/// Context of the messages of one line.
struct Cx<'a> {
    inst: &'a Instance,
    i: InstId,
    n: usize,
}

impl Cx<'_> {
    fn no(&self, key: &str, msg: impl std::fmt::Display) -> Decline {
        Decline::new(
            format!("line:{key}"),
            Some(self.i),
            format!("lossy line {}: {msg}", self.inst.name),
        )
    }

    /// The lower triangle `v` (row by row) as a full matrix.
    fn full(&self, v: &[f64]) -> Vec<f64> {
        let n = self.n;
        let mut m = vec![0.0; n * n];
        let mut k = 0;
        for i in 0..n {
            for j in 0..=i {
                m[i * n + j] = v[k];
                m[j * n + i] = v[k];
                k += 1;
            }
        }
        m
    }

    /// `m` (named `what`, at `at`) is finite and positive definite (`definite`) or semidefinite.
    fn check(&self, what: &str, at: &str, m: &[f64], definite: bool) -> Result<(), Decline> {
        if let Some(v) = m.iter().find(|v| !v.is_finite()) {
            return Err(self.no("value", format!("{what}{at} has the value {v}")));
        }
        let e = min_eigen_scaled(self.n, m);
        let zero_row = (0..self.n).any(|i| m[i * self.n + i] <= 0.0);
        if definite && (zero_row || e <= PSD_TOL) {
            return Err(self.no(
                "definite",
                format!(
                    "{what}{at} is not positive definite (diagonal scaled to 1: smallest \
                     eigenvalue {e:.3e})"
                ),
            ));
        }
        if !definite && e < -PSD_TOL {
            return Err(self.no(
                "semidefinite",
                format!(
                    "{what}{at} is not positive semidefinite, the line would be active (diagonal \
                     scaled to 1: smallest eigenvalue {e:.3e})"
                ),
            ));
        }
        Ok(())
    }

    /// Maxwell form: no positive coupling term in C.
    fn maxwell(&self, at: &str, c: &[f64]) -> Result<(), Decline> {
        let n = self.n;
        for i in 0..n {
            for j in 0..i {
                let v = c[i * n + j];
                if v > PSD_TOL * (c[i * n + i] * c[j * n + j]).sqrt() {
                    return Err(self.no(
                        "maxwell",
                        format!(
                            "C{}{}{at} = {v:e} F/m is positive: C must be the Maxwell matrix \
                             (coupling terms <= 0)",
                            i + 1,
                            j + 1
                        ),
                    ));
                }
            }
        }
        Ok(())
    }
}

fn list(p: &[fs_ir::Param], key: &str) -> Option<Vec<f64>> {
    match params::get(p, key)? {
        Value::Num(v) => Some(vec![*v]),
        Value::List(l) => l
            .iter()
            .map(|v| match v {
                Value::Num(v) => Some(*v),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

/// A resolved line: its source and the lines for the log.
struct Resolved {
    n: usize,
    line: ExactLine,
    /// End of the table (Hz).
    table_end: Option<f64>,
    notices: Vec<String>,
}

fn resolve(c: &Circuit, i: InstId) -> Result<Resolved, Decline> {
    let inst = &c.instances[i as usize];
    let mut cx = Cx { inst, i, n: 1 };
    params::check_known(inst, i, &["l", "causal", "fmax"], "line:param")?;
    if inst.m != 1.0 {
        return Err(cx.no("param:m", "m= is not supported"));
    }
    let len = params::opt_num(inst, i, "l", "line:param")?
        .ok_or_else(|| cx.no("length", "the length L= (m) is missing"))?;
    if !(len.is_finite() && len > 0.0) {
        return Err(cx.no("length", format!("L = {len} m: the length must be > 0")));
    }
    let mp = params::model_params(c, inst);
    let n = params::num(mp, "n").unwrap_or(0.0);
    if !(n >= 1.0 && n <= MAX_N as f64 && n == n.floor()) {
        return Err(cx.no(
            "n",
            format!("N = {n}: 1 to {MAX_N} conductors are supported"),
        ));
    }
    let n = n as usize;
    cx.n = n;
    if inst.terminals.len() != 2 * n + 2 {
        return Err(cx.no(
            "nodes",
            format!(
                "N={n} needs {} nodes, not {}",
                2 * n + 2,
                inst.terminals.len()
            ),
        ));
    }
    let causal_rg = params::get(&inst.params, "causal").is_some();
    let tri = n * (n + 1) / 2;
    if params::get(mp, "f").is_some() {
        return table(&cx, c, mp, len, causal_rg);
    }
    if causal_rg {
        return Err(cx.no(
            "param:causal",
            "causal=RG is for tables (FILE=); the constants of a .model are causal by form",
        ));
    }
    let get = |key: &str, required: bool| -> Result<Vec<f64>, Decline> {
        match list(mp, key) {
            Some(v) if v.len() == tri => Ok(cx.full(&v)),
            Some(v) => Err(cx.no(
                "entries",
                format!(
                    "{key} has {} values, N={n} needs the {tri} of the lower triangle",
                    v.len()
                ),
            )),
            None if required => Err(cx.no("entries", format!("the model has no {key}="))),
            None => Ok(vec![0.0; n * n]),
        }
    };
    let ltra = inst.kind == InstKind::Ltra;
    let (lo, co) = (get("lo", !ltra)?, get("co", !ltra)?);
    let (ro, go) = (get("ro", false)?, get("go", false)?);
    let (rs, gd) = (get("rs", false)?, get("gd", false)?);
    let mut notices = Vec::new();
    if ltra {
        // LTspice: "At least two of R,L,G,C must be specified and nonzero", "RL line not supported
        // yet", "Nonzero G (except RG) line not supported yet" (the last one runs here)
        let has = |m: &[f64]| m[0] != 0.0;
        let (l, c, r, g) = (has(&lo), has(&co), has(&ro), has(&go));
        if !(l && c || !l && r && (c || g)) {
            return Err(cx.no(
                "elements",
                "an LTRA line needs L and C, or without L: R and one of C and G",
            ));
        }
        if g && (l || c) {
            notices.push(format!(
                "NOTICE: lossy line {}: G together with L or C: LTspice stops at this line",
                inst.name
            ));
        }
    }
    if ltra
        && c.analyses
            .iter()
            .any(|a| matches!(a, Analysis::Noise { .. }))
    {
        notices.push(format!(
            "NOTICE: lossy line {}: the thermal noise of an O line is left out, as in LTspice",
            inst.name
        ));
    }
    let empty = |m: &[f64]| ltra && m[0] == 0.0;
    if !empty(&lo) {
        cx.check("Lo", "", &lo, true)?;
    }
    if !empty(&co) {
        cx.check("Co", "", &co, true)?;
    }
    cx.maxwell("", &co)?;
    for (what, m) in [("Ro", &ro), ("Go", &go), ("Rs", &rs), ("Gd", &gd)] {
        cx.check(what, "", m, false)?;
    }
    // Gd / Co per conductor
    let loss: Vec<f64> = (0..n)
        .map(|i| {
            if gd[i * n + i] > 0.0 {
                gd[i * n + i] / co[i * n + i]
            } else {
                0.0
            }
        })
        .collect();
    let law = Law::Constants {
        lo,
        co,
        ro,
        go,
        rs,
        gd,
    };
    let high = law.high().1;
    if !empty(&high) {
        cx.check(
            "the dielectric loss Gd is too large for Co: C at high frequency",
            "",
            &high,
            true,
        )?;
    }
    // C(f) falls by Gd ln(10) / pi^2 per decade
    const PI2: f64 = std::f64::consts::PI * std::f64::consts::PI;
    let fall = (0..n)
        .map(|i| 100.0 * loss[i] * std::f64::consts::LN_10 / PI2)
        .fold(0.0, fs_spec::fmax);
    if fall > 0.0 {
        notices.push(format!(
            "NOTICE: lossy line {}: Gd > 0: C(f) equals Co at 1 GHz and falls by {} {fall:.2} % per \
             decade (the C that belongs to the loss); G = Go + f Gd within 1 % from 1 Hz to 15 GHz{}",
            inst.name,
            if n > 1 { "up to" } else { "about" },
            outside_law(c)
        ));
    }
    Ok(Resolved {
        n,
        line: ExactLine::new(n, len, law),
        table_end: None,
        notices,
    })
}

/// Where a sweep of the deck leaves the range in which the loss is `f Gd`.
fn outside_law(c: &Circuit) -> String {
    let mut out = String::new();
    let (mut lo, mut hi) = (f64::INFINITY, 0.0);
    for a in &c.analyses {
        if let Analysis::Ac {
            fstart,
            fstop,
            list,
            ..
        }
        | Analysis::Noise {
            fstart,
            fstop,
            list,
            ..
        } = a
        {
            for f in list.iter().chain([fstart, fstop]).filter(|f| **f > 0.0) {
                lo = fs_spec::fmin(lo, *f);
                hi = fs_spec::fmax(hi, *f);
            }
        }
    }
    let mut said = f64::NAN;
    for f in [lo, hi] {
        if f.is_finite() && f > 0.0 && f != said && off_law(f) > 0.01 {
            use std::fmt::Write as _;
            let _ = write!(
                out,
                "; at {f:.3e} Hz the part f Gd is {:.1} % smaller",
                100.0 * off_law(f)
            );
            said = f;
        }
    }
    out
}

/// The largest S difference of two lines `(z, y)` at one frequency.
fn s_error(n: usize, len: f64, r: f64, a: (&[C64], &[C64]), b: (&[C64], &[C64])) -> f64 {
    let s = |x: (&[C64], &[C64])| uniform_line(n, x.0, x.1, len, r).map(|v| v.s());
    let (Some(a), Some(b)) = (s(a), s(b)) else {
        return f64::NAN;
    };
    let mut m = 0.0;
    for (x, y) in a.iter().zip(&b) {
        let d = fs_libm::hypot(x.re - y.re, x.im - y.im);
        if d > m || d.is_nan() {
            m = d;
        }
    }
    m
}

fn table(
    cx: &Cx,
    c: &Circuit,
    mp: &[fs_ir::Param],
    len: f64,
    causal_rg: bool,
) -> Result<Resolved, Decline> {
    use std::f64::consts::PI;
    let n = cx.n;
    let tri = n * (n + 1) / 2;
    let bad = || cx.no("table", "the table is damaged");
    let f = list(mp, "f").ok_or_else(bad)?;
    let col = |key: &str| -> Result<Vec<Vec<f64>>, Decline> {
        let v = list(mp, key).filter(|v| v.len() == tri * f.len());
        let v = v.ok_or_else(bad)?;
        Ok(v.chunks(tri).map(|m| cx.full(m)).collect())
    };
    let (r, l, g, cc) = (col("r")?, col("l")?, col("g")?, col("c")?);
    if f.len() < MIN_ROWS {
        return Err(cx.no(
            "rows",
            format!(
                "the table has {} rows, at least {MIN_ROWS} are needed",
                f.len()
            ),
        ));
    }
    for (k, &v) in f.iter().enumerate() {
        if !(v.is_finite() && v >= 0.0) || (k > 0 && v <= f[k - 1]) {
            return Err(cx.no(
                "frequency",
                format!("table row {}: the frequency {v} Hz does not rise", k + 1),
            ));
        }
        let at = format!(" at {v:.4e} Hz");
        cx.check("L", &at, &l[k], true)?;
        cx.check("C", &at, &cc[k], true)?;
        cx.maxwell(&at, &cc[k])?;
        cx.check("R", &at, &r[k], false)?;
        cx.check("G", &at, &g[k], false)?;
    }
    let mode = if causal_rg {
        Reactive::FromLoss
    } else {
        Reactive::Given
    };
    let (z, y) = (
        fit::fit(n, &f, &r, &l, mode),
        fit::fit(n, &f, &g, &cc, mode),
    );
    let f_top = f[f.len() - 1];
    cx.check("L at infinite frequency from the table", "", &z.linf, true)?;
    cx.check("C at infinite frequency from the table", "", &y.linf, true)?;
    let mut notices = Vec::new();
    let name = &cx.inst.name;
    let given = Given {
        f: &f,
        r: &r,
        l: &l,
        g: &g,
        c: &cc,
    };
    let rows = TableRows::new(&given, &z, &y, causal_rg);
    let mut line = ExactLine::new(n, len, Law::Table { z, y });
    line.rows = Some(rows);
    let Law::Table { z, y } = &line.law else {
        return Err(bad());
    };

    // no row at 0 Hz: is R0 (G0) fixed by the table?
    if f[0] > 0.0 {
        let from = f.iter().position(|&v| v >= 9.999 * f[0]).unwrap_or(f.len());
        let free = |key: &str, how: String| {
            Err(cx.no(
                key,
                format!(
                    "the table has no row at 0 Hz and does not fix the value there ({how}); \
                     add the row `0`"
                ),
            ))
        };
        if f.len() - from < MIN_ROWS {
            return free("dc-row", "it spans too few rows above one decade".into());
        }
        let (z2, y2) = (
            fit::fit(n, &f[from..], &r[from..], &l[from..], mode),
            fit::fit(n, &f[from..], &g[from..], &cc[from..], mode),
        );
        for i in 0..n {
            let k = i * n + i;
            for (what, unit, a, b, scale) in [
                ("R", "ohm/m", z.r0[k], z2.r0[k], len / line.r),
                ("G", "S/m", y.r0[k], y2.r0[k], len * line.r),
            ] {
                let d = (a - b).abs();
                if d > 0.05 * a && d * scale > 0.01 {
                    return free(
                        "dc-row",
                        format!(
                            "{what}{0}{0} = {a:.3e} {unit}, or {b:.3e} without the lowest decade",
                            i + 1
                        ),
                    );
                }
            }
        }
        let diag = |m: &[f64]| {
            let v: Vec<String> = (0..n).map(|i| format!("{:.4e}", m[i * n + i])).collect();
            v.join(", ")
        };
        notices.push(format!(
            "WARNING: lossy line {name}: the table has no row at 0 Hz; used at DC: R = {} ohm/m, \
             G = {} S/m (from the fit)",
            diag(&z.r0),
            diag(&y.r0)
        ));
    }

    // the fit against the table, as an error of the S parameters over the whole length
    let zero = vec![C64::new(0.0, 0.0); n * n];
    let (mut za, mut ya) = (zero.clone(), zero);
    let (mut worst, mut at) = (0.0, 0);
    let raw = |k: usize| {
        let w = 2.0 * PI * f[k];
        let m = |a: &[f64], b: &[f64]| -> Vec<C64> {
            a.iter().zip(b).map(|(a, b)| C64::new(*a, w * b)).collect()
        };
        // causal=RG: L and C of the table are not used below its end
        if causal_rg {
            let mut v = (za_at(z, w), za_at(y, w));
            for (v, t) in v.0.iter_mut().zip(&r[k]) {
                v.re = *t;
            }
            for (v, t) in v.1.iter_mut().zip(&g[k]) {
                v.re = *t;
            }
            return v;
        }
        (m(&r[k], &l[k]), m(&g[k], &cc[k]))
    };
    for k in (0..f.len()).filter(|&k| f[k] > 0.0) {
        line.law.at(2.0 * PI * f[k], &mut za, &mut ya);
        let (zt, yt) = raw(k);
        let e = s_error(n, len, line.r, (&za, &ya), (&zt, &yt));
        if e > worst || e.is_nan() {
            (worst, at) = (e, k);
        }
    }
    if !(worst <= MISFIT_WARN) {
        // which of the two tables it is
        line.law.at(2.0 * PI * f[at], &mut za, &mut ya);
        let (zt, yt) = raw(at);
        let ez = s_error(n, len, line.r, (&za, &yt), (&zt, &yt));
        let ey = s_error(n, len, line.r, (&zt, &ya), (&zt, &yt));
        let pair = match (causal_rg, ez >= ey) {
            (false, true) => "L(f) does not belong to R(f)",
            (false, false) => "C(f) does not belong to G(f)",
            (true, true) => "R(f) is no resistance of a passive conductor",
            (true, false) => "G(f) is no conductance of a passive dielectric",
        };
        let what = format!(
            "the table is not causal: {pair}; error of the waves over {len} m: {worst:.2e} at \
             {:.3e} Hz",
            f[at]
        );
        if !(worst <= MISFIT_MAX) {
            let hint = if causal_rg {
                ""
            } else {
                "; if L or C was written as a constant, causal=RG on the element keeps R and G and \
                 computes L(f) and C(f) from them"
            };
            return Err(cx.no("not-causal", format!("{what} (limit {MISFIT_MAX}){hint}")));
        }
        notices.push(format!("WARNING: lossy line {name}: {what}"));
    }
    if has_tran(c) {
        let mut off = LossError::default();
        for k in (0..f.len()).filter(|&k| f[k] > 0.0) {
            line.law.at(2.0 * PI * f[k], &mut za, &mut ya);
            let (zt, yt) = raw(k);
            for i in (0..n).map(|i| i * n + i) {
                off.see(f[k], (za[i], ya[i]), (zt[i], yt[i]));
            }
        }
        notices.push(off.line(name, len, worst));
    }
    if causal_rg {
        let w = 2.0 * PI * f[usize::from(f[0] == 0.0)];
        let change = |m: &Foster, t: &[Vec<f64>]| {
            let v = za_at(m, w);
            let t = &t[usize::from(f[0] == 0.0)];
            (0..n)
                .map(|i| 100.0 * (v[i * n + i].im / w / t[i * n + i] - 1.0))
                .fold(0.0, |a: f64, b| if b.abs() > a.abs() { b } else { a })
        };
        notices.push(format!(
            "NOTICE: lossy line {name}: causal=RG: L(f) and C(f) are computed from R(f) and G(f) and \
             equal the table at {f_top:.3e} Hz; at {:.3e} Hz L differs from the table by {:+.2} %, \
             C by {:+.2} %",
            w / (2.0 * PI),
            change(z, &l),
            change(y, &cc)
        ));
    }
    let sweep_top = c
        .analyses
        .iter()
        .filter_map(|a| match a {
            Analysis::Ac { fstop, list, .. } | Analysis::Noise { fstop, list, .. } => {
                Some(list.iter().fold(*fstop, |m, v| fs_spec::fmax(m, *v)))
            }
            _ => a.hb_range().map(|r| r.1),
        })
        .fold(0.0, fs_spec::fmax)
        + fs_ir::sideband_shift(&c.analyses);
    if sweep_top > f_top * (1.0 + 1e-9) {
        notices.push(format!(
            "WARNING: lossy line {name}: the table ends at {f_top:.3e} Hz, the analysis goes to \
             {sweep_top:.3e} Hz: the values above the end are the continuation of the fit, joined to \
             the last row"
        ));
    }
    Ok(Resolved {
        n,
        line,
        table_end: Some(f_top),
        notices,
    })
}

/// What the fit for `.tran` does to R and to the attenuation of each conductor by itself. The error
/// of the waves alone hides them where they are small beside the reactance.
#[derive(Default)]
struct LossError {
    /// Relative error, frequency, fit and table: of R (ohm/m) and of the attenuation (Np/m).
    r: (f64, f64, f64, f64),
    a: (f64, f64, f64, f64),
}

impl LossError {
    fn see(&mut self, f: f64, fit: (C64, C64), table: (C64, C64)) {
        let alpha = |(z, y): (C64, C64)| {
            // Re sqrt(p) without cancellation: p = z y is near the negative real axis
            let p = C64::new(z.re * y.re - z.im * y.im, z.re * y.im + z.im * y.re);
            let m = fs_libm::hypot(p.re, p.im);
            if p.re > 0.0 {
                (0.5 * (m + p.re)).sqrt()
            } else {
                p.im / (2.0 * (m - p.re)).sqrt()
            }
        };
        for (worst, a, b) in [
            (&mut self.r, fit.0.re, table.0.re),
            (&mut self.a, alpha(fit), alpha(table)),
        ] {
            let e = if a == b { 0.0 } else { a / b - 1.0 };
            if e.abs() > worst.0.abs() {
                *worst = (e, f, a, b);
            }
        }
    }

    fn line(&self, name: &str, len: f64, waves: f64) -> String {
        let bad = self.r.0.abs() > LOSS_WARN || self.a.0.abs() > LOSS_WARN;
        let db = len * 20.0 / std::f64::consts::LN_10;
        let ((_, fr, r, rt), (_, fa, a, at)) = (self.r, self.a);
        format!(
            "{}: lossy line {name}: the fit of the table for .tran, largest errors at its rows: \
             waves {waves:.1e}, R {} at {fr:.3e} Hz ({r:.4e} for {rt:.4e} ohm/m), attenuation {} at \
             {fa:.3e} Hz ({:.4e} for {:.4e} dB){}",
            if bad { "WARNING" } else { "NOTICE" },
            percent(self.r.0),
            percent(self.a.0),
            a * db,
            at * db,
            if bad {
                ": the losses in .tran are not those of the table; .ac uses the table itself"
            } else {
                ""
            }
        )
    }
}

fn percent(e: f64) -> String {
    if e.is_finite() {
        format!("{:+.2} %", 100.0 * e)
    } else {
        "above 0".into()
    }
}

fn za_at(f: &Foster, w: f64) -> Vec<C64> {
    let mut v = vec![C64::new(0.0, 0.0); f.n * f.n];
    foster_at(f, w, &mut v);
    v
}

fn is_line(kind: InstKind) -> bool {
    matches!(kind, InstKind::LossyLine | InstKind::Ltra)
}

/// The log lines of all lossy lines, in netlist order (lines that decline have none).
pub fn notices(c: &Circuit) -> Vec<String> {
    let mut out = Vec::new();
    let mut fits: Vec<Vec<u64>> = Vec::new();
    for (i, inst) in c.instances.iter().enumerate() {
        if !is_line(inst.kind) {
            continue;
        }
        let Ok(r) = resolve(c, i as InstId) else {
            continue;
        };
        out.extend(r.notices.iter().cloned());
        if has_tran(c) {
            let cx = Cx {
                inst,
                i: i as InstId,
                n: r.n,
            };
            if let Ok(m) = model(&cx, c, &r) {
                // (an equal line takes over the model: no fit, no line)
                if !fits.contains(&m.key) {
                    if m.expected.cached {
                        out.push(format!(
                            "NOTICE: lossy line {}: model for .tran: {}",
                            inst.name,
                            stored::CACHED
                        ));
                    } else {
                        out.extend(long_fit(&inst.name, r.n, &m.expected));
                    }
                    fits.push(m.key.clone());
                }
                m.log(&cx, c, &r, &mut out);
            }
        }
    }
    out
}

// ------------------------------------------------------------------ the model of the transient

/// Largest S error of the model up to the highest frequency.
const MODEL_MAX: f64 = 1e-2;
/// Target of the fit.
const MODEL_TARGET: f64 = 1e-3;
/// Without a faster source the band reaches this many times `1 / tstop`.
const PER_RUN: f64 = 1000.0;
/// A sine needs this many times its frequency.
const PER_SINE: f64 = 5.0;

fn has_tran(c: &Circuit) -> bool {
    c.analyses
        .iter()
        .any(|a| matches!(a, Analysis::Tran { .. }))
}

/// A vertical step counts as an edge of this part of the delay of the line: the band then moves an
/// arrival by less than that.
const STEP_OF_DELAY: f64 = 1e-3;
/// The shortest edge that a vertical step counts as (s).
const STEP_MIN: f64 = 1e-12;

/// The fastest edge of the independent sources ([`speeds`]).
struct Edge<'a> {
    /// Its length (s); for a sine `1 / (5 f)`.
    t: f64,
    source: &'a str,
    /// Two points of a PWL at one time; `t` is then what the step counts as.
    vertical: bool,
}

/// The edge (s) that a vertical step counts as on this line. No band holds the step itself.
fn step_counts_as(r: &Resolved) -> f64 {
    let (l, c) = r.line.law.high();
    let (n, len) = (r.n, r.line.len);
    let slowest = (0..n)
        .map(|i| match &r.line.law {
            // the time constant of a line without inductance
            Law::Constants { ro, .. } if r.line.no_l => {
                0.5 * ro[i * n + i] * c[i * n + i] * len * len
            }
            _ => fs_spec::fmax(l[i * n + i] * c[i * n + i], 0.0).sqrt() * len,
        })
        .fold(0.0, fs_spec::fmax);
    fs_spec::fmax(STEP_OF_DELAY * slowest, STEP_MIN)
}

fn fastest_edge<'a>(c: &'a Circuit, r: &Resolved) -> Option<Edge<'a>> {
    let edges = speeds(c).into_iter().map(|(source, x)| {
        let (t, vertical) = match x {
            Fast::Edge(0.0) => (step_counts_as(r), true),
            Fast::Edge(t) => (t, false),
            Fast::Sine(f) => (1.0 / (PER_SINE * f), false),
        };
        Edge {
            t,
            source,
            vertical,
        }
    });
    edges
        .filter(|e| e.t > 0.0 && e.t.is_finite())
        .reduce(|a, b| if b.t < a.t { b } else { a })
}

/// The highest frequency of the model (Hz) and where it comes from.
fn band(cx: &Cx, c: &Circuit, r: &Resolved) -> Result<(f64, String), Decline> {
    if let Some(f) = params::opt_num(cx.inst, cx.i, "fmax", "line:param")? {
        if !(f.is_finite() && f > 0.0) {
            return Err(cx.no("fmax", format!("fmax = {f} Hz: it must be > 0")));
        }
        return Ok((f, "fmax=".into()));
    }
    if let Some(f) = r.table_end {
        return Ok((f, "end of the table".into()));
    }
    let run = (c.tran_scale()).and_then(|(tstop, _)| (tstop > 0.0).then_some(PER_RUN / tstop));
    let run = run.unwrap_or(0.0);
    let need = match fastest_edge(c, r) {
        Some(Edge {
            t,
            source,
            vertical,
        }) if 1.0 / t > run => Ok((
            1.0 / t,
            if vertical {
                format!("the vertical step of {source} counts as an edge of {t:.3e} s")
            } else {
                format!("1 / fastest source edge, {t:.3e} s of {source}")
            },
        )),
        _ if run > 0.0 => Ok((run, format!("{PER_RUN} / stop time"))),
        _ => Err(cx.no("fmax", "no highest frequency for the model: give fmax=")),
    };
    // The states belong to the fit of the run that was saved
    let old = (c.tran_start.iter().flat_map(|s| &s.parts)).find(|p| p.name == *cx.inst.name);
    let Some(&f) = old.and_then(|p| p.words.first()) else {
        return need;
    };
    let (f, (more, why)) = (f64::from_bits(f), need?);
    if more > f * (1.0 + 1e-9) {
        return Err(cx.no(
            "fmax",
            format!(
                "the model of the saved state goes up to {f:.3e} Hz and this run needs {more:.3e} \
                 Hz ({why}): give fmax={more:.3e} on the line in both runs, the one that saves and \
                 this one"
            ),
        ));
    }
    Ok((f, "as in the run of the saved state".into()))
}

/// A fit expected to take longer than this on one core (s) is announced before it starts.
const LONG_FIT: f64 = 10.0;
/// After so much work, about 5 minutes on one core, a good model is good enough: a closer one is not looked
/// for any more. Operations, not time: every machine ends the same fit at the same place.
const ENOUGH_WORK: f64 = 300.0 * work::PER_SECOND;
/// What makes a fit short.
const SHORTER: &str =
    "only a conductor and its nearest neighbours on each side; a lower fmax= can help too";

/// The line before a long fit.
fn long_fit(name: &str, n: usize, fit: &Expected) -> Option<String> {
    let s = fit.work / work::PER_SECOND;
    if !(s > LONG_FIT) {
        return None;
    }
    let time = if s < 90.0 {
        format!("about {:.0} s", 10.0 * (0.1 * s).ceil())
    } else {
        format!("about {:.0} min", (s / 60.0).ceil())
    };
    Some(format!(
        "NOTICE: lossy line {name}: the fit of the .tran model of {n} conductors with {} different \
         delays takes {time} {}. Shorter: {SHORTER}",
        fit.delays,
        crate::snptran::OLD_CORE,
    ))
}

/// What the fit said about itself before it started.
#[derive(Clone, Copy, Default)]
struct Expected {
    /// The model came out of the cache.
    cached: bool,
    work: f64,
    delays: usize,
}

/// The transient model of a line.
#[derive(Clone)]
struct LineModel {
    /// Lines with the same key share the fit.
    key: Vec<u64>,
    f_max: f64,
    why: String,
    model: delay::Model,
    report: delay::Report,
    expected: Expected,
}

type Fitted = (
    Result<(delay::Model, delay::Report), delay::Error>,
    Expected,
);
/// Models remembered, as the fits of [`fit`].
static SEEN: Memo<Fitted> = Memo::new(32);

fn model(cx: &Cx, c: &Circuit, r: &Resolved) -> Result<LineModel, Decline> {
    use std::f64::consts::PI;
    let (f_max, why) = band(cx, c, r)?;
    let mut key = vec![r.n as u64, r.line.len.to_bits(), f_max.to_bits()];
    key.push(u64::from(r.table_end.is_some()));
    r.line.law.bits(&mut key);
    let fit = || {
        let (l, ch) = r.line.law.high();
        let law = |w: f64, z: &mut [C64], y: &mut [C64]| r.line.law.at(w, z, y);
        let line = delay::Line {
            n: r.n,
            len: r.line.len,
            law: &law,
            l: &l,
            c: &ch,
            reference: r.line.no_l.then(|| r.line.diffusive(2.0 * PI * f_max)),
        };
        let mut expected = Expected::default();
        let mut begin = |work: f64, delays: usize| {
            (expected.work, expected.delays) = (work, delays);
            if let Some(line) = long_fit(&cx.inst.name, r.n, &expected) {
                work::live(&line);
            }
        };
        let m = delay::fit_within(
            &line,
            2.0 * PI * f_max,
            MODEL_TARGET,
            ENOUGH_WORK,
            &mut begin,
        );
        (m, expected)
    };
    let fitted = SEEN.get(key.clone(), || {
        let decode = |b: &[u8], cached: bool| {
            let (m, (work, delays)) = stored::decode_line(b)?;
            Ok((
                m,
                Expected {
                    cached,
                    work,
                    delays,
                },
            ))
        };
        let encode = |m: &Fitted| stored::encode_line(&m.0, (m.1.work, m.1.delays));
        stored::kept(
            concat!("line ", env!("CARGO_PKG_VERSION")),
            &key,
            decode,
            encode,
            fit,
        )
    });
    let (result, expected) = fitted.as_ref().clone();
    let hint = format!("highest frequency {f_max:.3e} Hz ({why}); fmax= sets another one");
    let (model, report) = result.map_err(|e| match e {
        delay::Error::Data | delay::Error::Enough => cx.no(
            "model",
            format!("no .tran model: the values cannot be represented; {hint}"),
        ),
        delay::Error::Modes(w) => cx.no(
            "model",
            format!(
                "no .tran model: the modes at {:.3e} Hz were not found; {hint}",
                w / (2.0 * PI)
            ),
        ),
    })?;
    if !(report.error <= MODEL_MAX) {
        return Err(cx.no(
            "model-error",
            format!(
                "the .tran model has an S error of {:.2e} at {:.3e} Hz (limit {MODEL_MAX}); {hint}",
                report.error,
                report.at / (2.0 * PI)
            ),
        ));
    }
    if !report.passivity.passive {
        return Err(cx.no(
            "model-passive",
            format!(
                "the .tran model could not be made passive (largest singular value 1 + {:.1e}); {hint}",
                report.passivity.after - 1.0
            ),
        ));
    }
    Ok(LineModel {
        key,
        f_max,
        why,
        model,
        report,
        expected,
    })
}

impl LineModel {
    fn log(&self, cx: &Cx, c: &Circuit, r: &Resolved, out: &mut Vec<String>) {
        let n = cx.n;
        let name = &cx.inst.name;
        let m = &self.model;
        // V = W v, I = W^-T i with the reference 1: Zc = W W'
        let zc =
            |i: usize, j: usize| -> f64 { (0..n).map(|k| m.w[i * n + k] * m.w[j * n + k]).sum() };
        let rows: Vec<String> = (0..n)
            .map(|i| {
                let v: Vec<String> = (0..=i).map(|j| format!("{:.4}", zc(i, j))).collect();
                v.join(" ")
            })
            .collect();
        let pair = if n == 2 {
            let (a, b, k) = (zc(0, 0), zc(1, 1), zc(1, 0));
            format!(
                ", Zdiff = {:.4} ohm, Zcomm = {:.4} ohm",
                a + b - 2.0 * k,
                0.25 * (a + b + 2.0 * k)
            )
        } else {
            String::new()
        };
        if r.line.no_l {
            out.push(format!(
                "NOTICE: lossy line {name}: no inductance: no delay; reference of the model {:.4} ohm",
                m.w[0] * m.w[0]
            ));
        } else {
            out.push(format!(
                "NOTICE: lossy line {name}: Zc at high frequency = {} ohm{pair}",
                rows.join(" / ")
            ));
        }
        let modes: Vec<String> = (self.report.modes.iter())
            .map(|(np, t)| format!("{t:.4e} s, {:.3} dB", np * 20.0 / std::f64::consts::LN_10))
            .collect();
        let leak = m.leak().map_or_else(String::new, |r| {
            format!("; it leaks to ground at 0 Hz, through about {r:.1e} times the impedance of the line")
        });
        let orders = |f: &[fs_sparam::rational::Rational]| {
            let v: Vec<String> = f.iter().map(|f| f.order().to_string()).collect();
            v.join("+")
        };
        out.push(format!(
            "NOTICE: lossy line {name}: .tran model up to {:.3e} Hz ({}): delay and attenuation \
             there: {}; {}, order {}/{}/{}, S error {:.1e}, largest singular value 1 {:+.1e} (before \
             the correction {:+.1e}); a crosstalk below the S error is not resolved{leak}",
            self.f_max,
            self.why,
            modes.join(" | "),
            if m.is_short() {
                "short line without a delay".to_string()
            } else {
                format!("{} delay(s)", m.delays.len())
            },
            m.p.order(),
            orders(&m.a),
            orders(&m.c),
            self.report.error,
            self.report.passivity.after - 1.0,
            self.report.passivity.before - 1.0
        ));
        if let Some(Edge {
            t,
            source,
            vertical,
        }) = fastest_edge(c, r)
        {
            let k = t * self.f_max;
            if k < 1.0 - 1e-9 {
                let level = if k < 0.5 { "WARNING" } else { "NOTICE" };
                out.push(format!(
                    "{level}: lossy line {name}: the edge of {source} ({}{t:.3e} s) is faster than the \
             model's band ({:.3e} Hz) allows; edges below {:.1e} s are not reliable",
                    if vertical { "vertical, counts as " } else { "" },
                    self.f_max,
                    1.0 / self.f_max
                ));
            }
        }
        let makes_edges = |i: &&fs_ir::Instance| {
            use fs_ir::InstKind::{Ibis, LtADevice, LtCSwitch, LtSwitch, PCSwitch, PSwitch};
            matches!(
                i.kind,
                LtSwitch | LtCSwitch | PSwitch | PCSwitch | LtADevice | Ibis
            )
        };
        if params::get(&cx.inst.params, "fmax").is_none()
            && let Some(s) = c.instances.iter().find(makes_edges)
        {
            out.push(format!(
                "NOTICE: lossy line {name}: the edges that parts make (switches, logic, IBIS drivers: \
                 {}) are not considered in the model's band: set fmax= to 1 / the fastest edge",
                s.name
            ));
        }
        if let Some(end) = r.table_end
            && self.f_max > end * (1.0 + 1e-9)
        {
            out.push(format!(
                "WARNING: lossy line {name}: the table ends at {end:.3e} Hz, fmax= asks for \
                 {:.3e} Hz: the values above the end are the continuation of the fit",
                self.f_max
            ));
        }
    }
}

/// The DC connections of a line for the floating-node rule of the core. Both ends on
/// one reference: each conductor joins its two nodes, and all nodes where the line has a DC
/// conductance. Different references: each end is one group (only voltages between a node and its
/// own reference pass through the line).
pub fn dc_groups(c: &Circuit, inst: &Instance) -> Vec<Vec<u32>> {
    let t = &inst.terminals;
    let half = t.len() / 2;
    if half == 0 || t[half - 1] != t[2 * half - 1] {
        return t.chunks(half.max(1)).map(<[u32]>::to_vec).collect();
    }
    let mp = params::model_params(c, inst);
    // the first matrix of `g` is its value at the lowest frequency (0 Hz when given)
    let g = list(mp, "go").or_else(|| list(mp, "g")).unwrap_or_default();
    let shunt = |k: usize| g.get(k * (k + 1) / 2 + k).is_some_and(|&v| v > 0.0);
    (0..half - 1)
        .map(|k| {
            let mut v = vec![t[k], t[half + k]];
            if shunt(k) {
                v.push(t[half - 1]);
            }
            v
        })
        .collect()
}

pub struct LossyLine;

impl DeviceKind for LossyLine {
    fn key(&self) -> &'static str {
        KEY
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        [InstKind::LossyLine, InstKind::Ltra].contains(&ir.instances[inst as usize].kind)
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut group = NPortGroup::default();
        for &i in insts {
            let c = cx.circuit();
            let r = resolve(c, i)?;
            let inst = &c.instances[i as usize];
            let me = Cx { inst, i, n: r.n };
            let tran = if has_tran(c) {
                let m = model(&me, c, &r)?;
                let mut l = tran::LineTran::new(&m.model);
                l.f_max = m.f_max;
                Some(Box::new(l))
            } else {
                None
            };
            let mut line = r.line;
            let mut dc = Rows::new(2 * r.n);
            line.rows(0.0, &mut dc);
            if !dc.p.iter().chain(&dc.q).all(|v| v.re.is_finite()) {
                return Err(me.no("length", format!("no DC solution for L = {} m", line.len)));
            }
            let (t, n) = (inst.terminals.clone(), r.n);
            // LTspice's O line has no thermal noise
            let ltra = inst.kind == InstKind::Ltra;
            let temp = (!ltra).then(|| inst.temp.unwrap_or(cx.run().temp));
            // terminals a1..aN aref b1..bN bref
            let ports = (0..2 * n)
                .map(|k| {
                    let (at, end) = if k < n { (k, n) } else { (k + 1, 2 * n + 1) };
                    // the names of the T line for LTspice's O
                    let (probe, back) = match (ltra, k) {
                        (true, 0) => (Some("Ia"), Some("Ic")),
                        (true, _) => (Some("Ib"), Some("Id")),
                        // `I1(W1)` is the current into the first node
                        (false, _) => (fs_ir::line_currents().get(at).copied(), None),
                    };
                    Port {
                        p: t[at],
                        n: t[end],
                        probe,
                        back,
                    }
                })
                .collect();
            match tran {
                Some(t) => group.add_transient(cx, i, ports, Box::new(line), t, temp),
                None => group.add(cx, i, ports, Box::new(line), temp),
            }
        }
        Ok(Some(Box::new(group)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    /// Table of the published law `z = Ro + (1 + j) sqrt(f) Rs + jw Lo` (IBIS-ISS 1.0, 11.8) with a
    /// lossless dielectric. `inner` scales the internal inductance: 1 is causal.
    struct Published {
        n: usize,
        ro: Vec<f64>,
        rs: Vec<f64>,
        lo: Vec<f64>,
        co: Vec<f64>,
        inner: f64,
    }

    impl Published {
        fn new(n: usize) -> Published {
            let near = |c: usize| [1.0, 0.2, 0.04, 0.008][(c / n).abs_diff(c % n)];
            let one = |c: usize| if c / n == c % n { 1.0 } else { 0.0 };
            let m = |f: &dyn Fn(usize) -> f64| (0..n * n).map(f).collect::<Vec<f64>>();
            Published {
                n,
                ro: m(&|c| 5.0 * one(c) + 0.3),
                rs: m(&|c| 1e-3 * (one(c) + 0.1 * near(c))),
                lo: m(&|c| 3e-7 * near(c)),
                co: m(&|c| 1.2e-10 * (1.1 * one(c) - 0.1 * near(c))),
                inner: 1.0,
            }
        }

        fn row(&self, f: f64) -> (Vec<f64>, Vec<f64>) {
            if f == 0.0 {
                return (self.ro.clone(), self.lo.clone());
            }
            let q = f.sqrt();
            let r = self.ro.iter().zip(&self.rs).map(|(a, b)| a + q * b);
            let l = self.lo.iter().zip(&self.rs);
            let l = l.map(|(a, b)| a + self.inner * q * b / (2.0 * PI * f));
            (r.collect(), l.collect())
        }

        /// S error of the fit at the rows of the table, for lines of 0.05, 0.5 and 5 m.
        fn misfit(&self, from: f64, to: f64, per_decade: f64, dc: bool) -> [f64; 3] {
            let k = (per_decade * fs_libm::log10(to / from)).round();
            let f: Vec<f64> = (dc.then_some(0.0).into_iter())
                .chain((0..=k as usize).map(|i| from * fs_libm::pow(to / from, i as f64 / k)))
                .collect();
            let (r, l): (Vec<_>, Vec<_>) = f.iter().map(|&f| self.row(f)).unzip();
            let z = fit::fit(self.n, &f, &r, &l, Reactive::Given);
            let mut worst = [0.0; 3];
            for (k, &f) in f.iter().enumerate().skip(usize::from(dc)) {
                let w = 2.0 * PI * f;
                let c = |m: &[f64], x: &[f64]| -> Vec<C64> {
                    m.iter().zip(x).map(|(a, b)| C64::new(*a, w * b)).collect()
                };
                let (za, zt) = (za_at(&z, w), c(&r[k], &l[k]));
                let y = c(&vec![0.0; self.n * self.n], &self.co);
                for (e, len) in worst.iter_mut().zip([0.05, 0.5, 5.0]) {
                    let d = s_error(self.n, len, 50.0, (&za, &y), (&zt, &y));
                    assert!(d.is_finite());
                    *e = fs_spec::fmax(*e, d);
                }
            }
            worst
        }
    }

    /// The internal inductance of the published law grows like 1/sqrt(f) downwards and is many
    /// times Lo at the first frequencies; its value at 0 Hz does not exist (tables carry Lo there).
    #[test]
    fn tables_of_the_published_law_are_causal() {
        for n in [1, 2, 4] {
            let law = Published::new(n);
            for from in [1.0, 1e3, 1e6] {
                for (to, per_decade) in [(1e9, 20.0), (1e10, 10.0), (1e10, 3.0), (5e10, 3.0)] {
                    // a few seconds in a debug build are enough
                    if n == 4 && (from == 1.0 || per_decade > 3.0) {
                        continue;
                    }
                    for dc in [true, false] {
                        let e = law.misfit(from, to, per_decade, dc);
                        assert!(e.iter().all(|&e| e < 2e-3), "{n} {from} {to} {dc}: {e:?}");
                    }
                }
            }
        }
    }

    /// The same table with a wrong internal inductance is not causal. The misfit of a line of 0.5 m
    /// grows with the error: nothing at 0.1 %, refused at 3 % and more.
    #[test]
    fn a_wrong_internal_inductance_shows() {
        for n in [1, 2] {
            for (from, dc) in [(1e3, true), (1e3, false), (1e6, true)] {
                let at = |inner: f64| {
                    let mut law = Published::new(n);
                    law.inner = inner;
                    law.misfit(from, 1e10, 10.0, dc)[1]
                };
                for off in [-1.0, -0.1, -0.03, 0.03, 0.1, 1.0] {
                    let e = at(1.0 + off);
                    assert!(e > MISFIT_MAX, "{n} {from} {dc} {off}: {e:.1e}");
                }
                let e = at(1.001);
                assert!(e < MISFIT_WARN, "{n} {from} {dc}: {e:.1e}");
            }
        }
    }
}
