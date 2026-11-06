//! Brute-force verifier (LU ordering is shared code, verified by a brute-force
//! checker). An independent dense implementation of the ordering rules (matching, constrained
//! minimum degree, static check, Markowitz fallback with every tie rule) and of the spec
//! arithmetic, written for clarity over speed: full scans, recursion, candidate lists sorted by
//! an explicit key. For small matrices (n <= ~40) in tests and fuzzing.
#![forbid(unsafe_code)]

use std::cmp::Ordering;

use crate::mnagen::{Mna, Rng};
use crate::{
    LPhase, LuError, Numeric, OrderRules, PivotParams, ReorderInfo, ReorderOptions, Symbolic, Tier,
};

const NONE: usize = usize::MAX;

/// Dense structure + values.
#[derive(Clone, Debug)]
pub struct Dense {
    pub n: usize,
    pub s: Vec<Vec<bool>>,
    pub a: Vec<Vec<f64>>,
    pub nlrow: Vec<bool>,
    pub nlcol: Vec<bool>,
}

impl Dense {
    pub fn new(n: usize, entries: &[(u32, u32, f64)], nlrow: &[bool], nlcol: &[bool]) -> Dense {
        let mut s = vec![vec![false; n]; n];
        let mut a = vec![vec![0.0; n]; n];
        for &(r, c, v) in entries {
            s[r as usize][c as usize] = true;
            a[r as usize][c as usize] = v;
        }
        let pv = |v: &[bool]| {
            if v.is_empty() {
                vec![false; n]
            } else {
                v.to_vec()
            }
        };
        Dense {
            n,
            s,
            a,
            nlrow: pv(nlrow),
            nlcol: pv(nlcol),
        }
    }
}

/// Augmenting path search from column `c`; `top`: the row visiting order of `c` itself (the
/// branch pivot rule), deeper columns visit their rows ascending.
fn augment(
    d: &Dense,
    c: usize,
    top: Option<&[usize]>,
    visited: &mut [bool],
    rmatch: &mut [usize],
    mrow: &mut [usize],
) -> bool {
    let asc: Vec<usize> = (0..d.n).filter(|&r| d.s[r][c]).collect();
    let rows = top.unwrap_or(&asc);
    for &r in rows {
        if rmatch[r] == NONE {
            rmatch[r] = c;
            mrow[c] = r;
            return true;
        }
    }
    for &r in rows {
        if !visited[r] {
            visited[r] = true;
            let c2 = rmatch[r];
            if augment(d, c2, None, visited, rmatch, mrow) {
                rmatch[r] = c;
                mrow[c] = r;
                return true;
            }
        }
    }
    false
}

/// Branch pivot rule ratio, restated for the verifier.
const BRANCH_RATIO_V: f64 = 1e10;

/// Dense row weight for a branch column `c`: max |a[r][j]| over the pattern entries j != c of
/// row r whose column j has a structural diagonal (incidences/gains of other branch
/// currents are not conductances); NaN counts as +inf. `own == false`: the coupling weight,
/// without the row's own diagonal j == r.
fn weight(d: &Dense, a: &[Vec<f64>], r: usize, c: usize, own: bool) -> f64 {
    let mut w = 0.0f64;
    for j in 0..d.n {
        if j != c && (own || j != r) && d.s[r][j] && d.s[j][j] {
            let m = a[r][j].abs();
            if m.is_nan() {
                return f64::INFINITY;
            }
            if m > w {
                w = m;
            }
        }
    }
    w
}

/// Row visiting order of a column without a structural diagonal under the branch pivot rule:
/// ascending row, unless all weights are finite, the smallest is > 0 and one row's coupling
/// weight exceeds BRANCH_RATIO_V times it; then ascending (weight, row).
fn branch_rows(d: &Dense, a: &[Vec<f64>], c: usize) -> Vec<usize> {
    let rows: Vec<usize> = (0..d.n).filter(|&r| d.s[r][c]).collect();
    if rows.len() < 2 {
        return rows;
    }
    let mut w: Vec<(f64, usize)> = rows
        .iter()
        .map(|&r| (weight(d, a, r, c, true), r))
        .collect();
    if w.iter().any(|x| !x.0.is_finite()) {
        return rows;
    }
    let lo = w
        .iter()
        .map(|x| x.0)
        .fold(f64::INFINITY, |m, x| if x < m { x } else { m });
    if lo <= 0.0
        || rows
            .iter()
            .all(|&r| weight(d, a, r, c, false) <= BRANCH_RATIO_V * lo)
    {
        return rows;
    }
    w.sort_by(|x, y| x.0.partial_cmp(&y.0).expect("finite").then(x.1.cmp(&y.1)));
    w.into_iter().map(|x| x.1).collect()
}

/// Detector of the branch pivot rule, dense: the steps of `seq` whose column has no structural
/// diagonal and whose pivot row's coupling weight is more than BRANCH_RATIO_V times the lightest
/// other row's weight of
/// the column (all finite, the lightest > 0).
pub fn branch_risk(d: &Dense, a: &[Vec<f64>], seq: &[(u32, u32)]) -> u32 {
    let mut k = 0;
    for &(r, c) in seq {
        let (r, c) = (r as usize, c as usize);
        if d.s[c][c] {
            continue;
        }
        let wo = (0..d.n)
            .filter(|&t| t != r && d.s[t][c])
            .map(|t| weight(d, a, t, c, true))
            .fold(None, |m: Option<f64>, x| {
                Some(m.map_or(x, |m| if x < m { x } else { m }))
            });
        let Some(wo) = wo else {
            continue;
        };
        let wr = weight(d, a, r, c, false);
        if wr.is_finite() && wo.is_finite() && wo > 0.0 && wr > BRANCH_RATIO_V * wo {
            k += 1;
        }
    }
    k
}

/// The sequence the first reorder of a fresh `Numeric` checks with the values `a`
/// (branch pivot rule): the structural static sequence, unless the detector finds a risky branch
/// pivot on it; then the value-aware static sequence ([`static_sequence_with`] on `a`).
/// Structural when `FASTSPICE_NO_BRANCHPIV` is set. The production rule's work budget is not
/// modelled (verifier matrices are far below it).
pub fn first_sequence(
    d: &Dense,
    a: &[Vec<f64>],
    lphase: LPhase,
) -> Result<(Vec<(u32, u32)>, u32), u32> {
    let st = static_sequence(d, lphase)?;
    if std::env::var_os("FASTSPICE_NO_BRANCHPIV").is_some() || branch_risk(d, a, &st.0) == 0 {
        return Ok(st);
    }
    static_sequence_with(d, Some(a), lphase)
}

/// Static sequence by the spec rules (dense, recursive). Returns ((row, col) per step,
/// L units), or the first unmatched column.
pub fn static_sequence(d: &Dense, lphase: LPhase) -> Result<(Vec<(u32, u32)>, u32), u32> {
    static_sequence_with(d, None, lphase)
}

/// [`static_sequence`] with the branch pivot rule's row order ([`branch_rows`] on the values
/// `a`) for the column each augmenting search starts from.
pub fn static_sequence_with(
    d: &Dense,
    a: Option<&[Vec<f64>]>,
    lphase: LPhase,
) -> Result<(Vec<(u32, u32)>, u32), u32> {
    let n = d.n;
    let mut mrow = vec![NONE; n];
    let mut rmatch = vec![NONE; n];
    for c in 0..n {
        if d.s[c][c] {
            mrow[c] = c;
            rmatch[c] = c;
        }
    }
    for c in 0..n {
        if mrow[c] == NONE {
            let mut visited = vec![false; n];
            let top = a.map(|a| branch_rows(d, a, c));
            if !augment(d, c, top.as_deref(), &mut visited, &mut rmatch, &mut mrow) {
                return Err(c as u32);
            }
        }
    }
    let unit_n: Vec<bool> = (0..n).map(|c| d.nlrow[mrow[c]] || d.nlcol[c]).collect();
    let mut g = vec![vec![false; n]; n];
    for c in 0..n {
        for c2 in 0..n {
            if c2 != c && d.s[mrow[c]][c2] {
                g[c][c2] = true;
                g[c2][c] = true;
            }
        }
    }
    let mut alive = vec![true; n];
    let mut seq = Vec::new();
    let mut p = 0;
    let mut phase_l = true;
    for _ in 0..n {
        let deg = |c: usize, g: &Vec<Vec<bool>>| (0..n).filter(|&x| alive[x] && g[c][x]).count();
        if let LPhase::Capped(cap) = lphase {
            // the phase ends when no L unit is left or the best one has degree d, d * d > cap
            let best_l = (0..n)
                .filter(|&c| alive[c] && !unit_n[c])
                .map(|c| deg(c, &g))
                .min();
            if best_l.is_none_or(|d| (d * d) as u64 > cap as u64) {
                phase_l = false;
            }
        }
        let best = (0..n)
            .filter(|&c| alive[c])
            .min_by_key(|&c| ((phase_l && unit_n[c]) as u8, deg(c, &g), c))
            .expect("unit left");
        let nb: Vec<usize> = (0..n).filter(|&x| alive[x] && g[best][x]).collect();
        for &x in &nb {
            for &y in &nb {
                if x != y {
                    g[x][y] = true;
                }
            }
        }
        alive[best] = false;
        // L units: the leading run of L units (LPhase::All: all of them, they come first)
        if !unit_n[best] && p as usize == seq.len() {
            p += 1;
        }
        seq.push((mrow[best] as u32, best as u32));
    }
    Ok((seq, p))
}

/// Outcome of [`reorder`].
#[derive(Clone, Debug)]
pub struct Reordered {
    pub seq: Vec<(u32, u32)>,
    pub p: u32,
    pub static_steps: u32,
    /// Factor values in IR coordinates (diagonal = rpiv), as (row, col, value).
    pub values: Vec<(u32, u32, f64)>,
}

/// Numeric reorder by the spec rules, dense, with the spec arithmetic.
pub fn reorder(
    d: &Dense,
    st: &[(u32, u32)],
    st_p: u32,
    prm: PivotParams,
    force_fail: Option<u32>,
    rules: OrderRules,
    lphase: LPhase,
) -> Result<Reordered, LuError> {
    let n = d.n;
    let mut s = d.s.clone();
    let a = d.a.clone();
    let mut a = a;
    let mut acc = vec![vec![0.0f64; n]; n];
    let mut ract = vec![true; n];
    let mut cact = vec![true; n];
    let mut out = Reordered {
        seq: Vec::new(),
        p: n as u32,
        static_steps: n as u32,
        values: Vec::new(),
    };
    let mut use_static = true;
    let mut phase_l = true;
    let abs_ok = |v: f64| {
        let m = v.abs();
        m > 0.0 && m >= prm.pivtol && m <= f64::MAX
    };
    // `row_len`: active entries of the candidate's row (singleton-row exemption)
    let accept = |v: f64, cmax: f64, row_len: usize| {
        abs_ok(v) && (v.abs() >= prm.pivrel * cmax || (rules.singleton_exempt && row_len == 1))
    };
    for step in 0..n {
        if use_static && phase_l && step as u32 == st_p {
            phase_l = false;
            out.p = step as u32;
        }
        // column maxima over active rows (NaN if any NaN)
        let cmax: Vec<f64> = (0..n)
            .map(|t| {
                let vals: Vec<f64> = (0..n)
                    .filter(|&i| ract[i] && s[i][t])
                    .map(|i| (a[i][t] - acc[i][t]).abs())
                    .collect();
                if vals.iter().any(|v| v.is_nan()) {
                    f64::NAN
                } else {
                    vals.iter().fold(0.0, |m, &v| if v > m { v } else { m })
                }
            })
            .collect();
        let mut pick = None;
        if use_static {
            let (r, c) = (st[step].0 as usize, st[step].1 as usize);
            let row_len = (0..n).filter(|&x| cact[x] && s[r][x]).count();
            if force_fail != Some(step as u32)
                && s[r][c]
                && accept(a[r][c] - acc[r][c], cmax[c], row_len)
            {
                pick = Some((r, c));
            } else {
                use_static = false;
                out.static_steps = step as u32;
            }
        }
        while pick.is_none() {
            // all candidates with their full keys
            let mut cand: Vec<(u8, u64, f64, usize, usize)> = Vec::new();
            for i in 0..n {
                for t in 0..n {
                    if !(ract[i] && cact[t] && s[i][t]) {
                        continue;
                    }
                    if phase_l && (d.nlrow[i] || d.nlcol[t]) {
                        continue;
                    }
                    let v = a[i][t] - acc[i][t];
                    let ri = (0..n).filter(|&x| cact[x] && s[i][x]).count() as u64;
                    if !accept(v, cmax[t], ri as usize) {
                        continue;
                    }
                    let ct = (0..n).filter(|&x| ract[x] && s[x][t]).count() as u64;
                    let class = if rules.diag_pref { (i != t) as u8 } else { 0 };
                    cand.push((class, (ri - 1) * (ct - 1), v.abs(), t, i));
                }
            }
            cand.sort_by(|x, y| {
                x.0.cmp(&y.0)
                    .then(x.1.cmp(&y.1))
                    .then(y.2.partial_cmp(&x.2).unwrap_or(Ordering::Equal))
                    .then(x.3.cmp(&y.3))
                    .then(x.4.cmp(&y.4))
            });
            let first = cand.first().copied();
            if let (true, LPhase::Capped(cap), Some((_, prod, _, _, _))) = (phase_l, lphase, first)
            {
                if prod > cap as u64 {
                    phase_l = false;
                    out.p = step as u32;
                    continue;
                }
            }
            if let Some((_, _, _, t, i)) = first {
                pick = Some((i, t));
            } else if phase_l {
                phase_l = false;
                out.p = step as u32;
            } else {
                let col = (0..n).find(|&t| cact[t]).unwrap_or(0) as u32;
                return Err(LuError::Singular { col });
            }
        }
        let (r, c) = pick.expect("pivot");
        let u = a[r][c] - acc[r][c];
        let rpiv = 1.0 / u;
        out.values.push((r as u32, c as u32, rpiv));
        let ucols: Vec<(usize, f64)> = (0..n)
            .filter(|&t| t != c && cact[t] && s[r][t])
            .map(|t| (t, a[r][t] - acc[r][t]))
            .collect();
        for &(t, v) in &ucols {
            out.values.push((r as u32, t as u32, v));
        }
        for i in 0..n {
            if i == r || !ract[i] || !s[i][c] {
                continue;
            }
            let l = (a[i][c] - acc[i][c]) * rpiv;
            out.values.push((i as u32, c as u32, l));
            for &(t, ut) in &ucols {
                if !s[i][t] {
                    s[i][t] = true;
                    a[i][t] = 0.0;
                    acc[i][t] = 0.0;
                }
                acc[i][t] = fs_libm::fma(l, ut, acc[i][t]);
            }
        }
        ract[r] = false;
        cact[c] = false;
        out.seq.push((r as u32, c as u32));
    }
    if phase_l {
        out.p = n as u32;
    }
    if lphase != LPhase::All {
        // the leading steps whose pivot row and column are both L
        out.p = out
            .seq
            .iter()
            .take_while(|&&(r, c)| !d.nlrow[r as usize] && !d.nlcol[c as usize])
            .count() as u32;
    }
    Ok(out)
}

/// Dense residual check helper: max |A x - b| / (|A| |x| + |b|) over rows (diagnostic).
pub fn rel_residual(n: usize, entries: &[(u32, u32, f64)], x: &[f64], b: &[f64]) -> f64 {
    let mut r = vec![0.0f64; n];
    let mut s = vec![0.0f64; n];
    for &(i, j, v) in entries {
        r[i as usize] += v * x[j as usize];
        s[i as usize] += (v * x[j as usize]).abs();
    }
    let mut worst = 0.0f64;
    for i in 0..n {
        let d = (r[i] - b[i]).abs() / (s[i] + b[i].abs() + f64::MIN_POSITIVE);
        if d > worst || d.is_nan() {
            worst = d;
        }
    }
    worst
}

fn bits(v: &[f64]) -> Vec<u64> {
    v.iter().map(|x| x.to_bits()).collect()
}

/// Factor entries mapped to IR coordinates, sorted, as bits.
pub fn ir_entries(num: &Numeric) -> Vec<(u32, u32, u64)> {
    let (seq, _) = num.pivot_sequence();
    let mut v: Vec<(u32, u32, u64)> = num
        .factor_entries()
        .iter()
        .map(|&(i, j, x)| (seq[i as usize].0, seq[j as usize].1, x.to_bits()))
        .collect();
    v.sort_unstable();
    v
}

macro_rules! ensure {
    ($c:expr, $($m:tt)*) => {
        if !$c {
            return Err(format!($($m)*));
        }
    };
}

/// Outcome of [`differential`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Outcome {
    pub structurally_singular: bool,
    pub singular: bool,
    pub info: Option<ReorderInfo>,
    /// Newton-like iterations compared (factor_iter + solve_iter), pivot failures among them.
    pub iters: u32,
    pub pivot_failures: u32,
    pub cols_skipped: u64,
    pub cols_computed: u64,
    /// The first reorder checked the value-aware static sequence (branch pivot rule).
    pub branch_moved: bool,
    /// FNV-1a over every compared T0 result (factor entries in IR coordinates, solutions) in
    /// order: equal on two platforms means the same bits there (`xtask identity`, D33).
    pub digest: u64,
}

fn fold(h: &mut u64, w: u64) {
    *h = (*h ^ w).wrapping_mul(0x100_0000_01b3);
}

fn fold_entries(h: &mut u64, e: &[(u32, u32, u64)]) {
    for &(r, c, x) in e {
        fold(h, (u64::from(r) << 32) | u64::from(c));
        fold(h, x);
    }
}

fn fold_bits(h: &mut u64, v: &[f64]) {
    for x in v {
        fold(h, x.to_bits());
    }
}

/// Differential check of one matrix: the static sequence and the reorder against the dense
/// brute-force rules (pivot sequence, L phase, static steps, every factor value bitwise), T0 vs
/// T1 (factor, solve, full factor, partial refactorization with forward reuse), then `iters`
/// Newton-like iterations over `steps` steps: per step all non-ITER values move (factor_step,
/// solve_step), per iteration a random subset of ITER values moves (or none); T1's partial path
/// (with column skipping) must equal T0's full factorization and solve bitwise, pivot failures
/// included (both reorder after one).
pub fn differential(
    m: &Mna,
    force: Option<u32>,
    neon: bool,
    rules: OrderRules,
    steps: usize,
    iters: usize,
) -> Result<Outcome, String> {
    differential_with(m, force, neon, rules, steps, iters, &mut |_| {})
}

/// [`differential`] with a hook called on the fast-tier `Numeric` after every reorder (attach
/// T2 kernels for the new program; added for `fs-jit`).
pub fn differential_with(
    m: &Mna,
    force: Option<u32>,
    neon: bool,
    rules: OrderRules,
    steps: usize,
    iters: usize,
    after_reorder: &mut dyn FnMut(&mut Numeric),
) -> Result<Outcome, String> {
    differential_rule(
        m,
        force,
        neon,
        rules,
        LPhase::All,
        steps,
        iters,
        after_reorder,
    )
}

/// [`differential_with`] under the ordering rule `lphase` (S1 and every reorder).
#[allow(clippy::too_many_arguments)]
pub fn differential_rule(
    m: &Mna,
    force: Option<u32>,
    neon: bool,
    rules: OrderRules,
    lphase: LPhase,
    steps: usize,
    iters: usize,
    after_reorder: &mut dyn FnMut(&mut Numeric),
) -> Result<Outcome, String> {
    let prm = PivotParams::DEFAULT;
    let mut out = Outcome {
        digest: 0xcbf2_9ce4_8422_2325,
        ..Outcome::default()
    };
    let pat = m.pattern();
    let d = Dense::new(m.n, &m.entries, &m.nonlinear_row, &m.nonlinear_col);
    let sym = match Symbolic::analyze_rule(&pat, lphase) {
        Ok(s) => s,
        Err(e) => {
            ensure!(
                matches!(e, LuError::StructurallySingular { .. }),
                "analyze: {e:?}"
            );
            ensure!(
                static_sequence(&d, lphase).is_err(),
                "verifier finds a matching"
            );
            out.structurally_singular = true;
            return Ok(out);
        }
    };
    let (st, stp) = sym.static_sequence();
    let (vst, vp) =
        static_sequence(&d, lphase).map_err(|c| format!("verifier: no matching ({c})"))?;
    ensure!(st == vst, "static sequence differs from the verifier");
    ensure!(stp == vp, "static L units differ");
    let vals = m.values(&sym);
    let o = ReorderOptions {
        force_fail_at: force,
        rules,
        ..Default::default()
    };
    let ro = ReorderOptions {
        rules,
        ..Default::default()
    };
    let mut t0 = Numeric::new(&sym, Tier::Ref);
    let mut t1 = Numeric::new(&sym, Tier::Tape);
    t1.set_tape_neon(neon);
    let r0 = t0.reorder_with(&vals, prm, o);
    let r1 = t1.reorder_with(&vals, prm, o);
    after_reorder(&mut t1);
    ensure!(r0 == r1, "reorder T0 {r0:?} vs T1 {r1:?}");
    // the first reorder checks the structural sequence, or the value-aware one when the branch
    // pivot rule's detector fires on it (dense mirror, independent of order.rs)
    let (fst, fp) =
        first_sequence(&d, &d.a, lphase).map_err(|c| format!("verifier: no matching ({c})"))?;
    out.branch_moved = fst != vst;
    match (&r0, reorder(&d, &fst, fp, prm, force, rules, lphase)) {
        (Err(e), Err(ve)) => {
            ensure!(*e == ve, "error {e:?} vs verifier {ve:?}");
            out.singular = true;
            return Ok(out);
        }
        (Ok(()), Ok(v)) => {
            let (seq, p) = t0.pivot_sequence();
            ensure!(seq == v.seq, "pivot sequence vs verifier");
            ensure!(p == v.p, "L phase {p} vs verifier {}", v.p);
            ensure!(
                t0.last_reorder().static_steps == v.static_steps,
                "static steps vs verifier"
            );
            let mut ve: Vec<(u32, u32, u64)> = v
                .values
                .iter()
                .map(|&(r, c, x)| (r, c, x.to_bits()))
                .collect();
            ve.sort_unstable();
            ensure!(
                ir_entries(&t0) == ve,
                "factor values: T0 vs dense right-looking verifier"
            );
        }
        (a, b) => return Err(format!("reorder {a:?} vs verifier {:?}", b.err())),
    }
    out.info = Some(t0.last_reorder());
    let e0 = ir_entries(&t0);
    ensure!(e0 == ir_entries(&t1), "factor T0 vs T1");
    fold_entries(&mut out.digest, &e0);
    let (mut b0, mut b1) = (m.rhs.clone(), m.rhs.clone());
    t0.solve(&mut b0);
    t1.solve(&mut b1);
    ensure!(bits(&b0) == bits(&b1), "solve T0 vs T1");
    fold_bits(&mut out.digest, &b0);
    t1.factor(&vals, prm)
        .map_err(|e| format!("T1 factor: {e:?}"))?;
    ensure!(ir_entries(&t0) == ir_entries(&t1), "T1 full factor");
    let mut b2 = m.rhs.clone();
    t1.solve(&mut b2);
    ensure!(bits(&b0) == bits(&b2), "T1 solve after full factor");
    // Newton-like sequence
    let nl = |r: u32, c: u32| {
        !m.nonlinear_row.is_empty() && m.nonlinear_row[r as usize] && m.nonlinear_col[c as usize]
    };
    let mut rng = Rng(m.n as u64 * 7919 + 3 + force.unwrap_or(0) as u64);
    let mut cur = vals.clone();
    for step in 0..steps {
        if step > 0 {
            for &(r, c, x) in &m.entries {
                if !nl(r, c) && rng.chance(0.5) {
                    cur[sym.slot(r, c).expect("slot") as usize] = x * (1.0 + 0.5 * rng.f());
                }
            }
        }
        let rhs_step: Vec<f64> = m
            .rhs
            .iter()
            .map(|&b| b * (1.0 + 0.1 * step as f64))
            .collect();
        let e0 = t0.factor_step(&cur, prm);
        let e1 = t1.factor_step(&cur, prm);
        ensure!(e0 == e1, "factor_step T0 {e0:?} vs T1 {e1:?}");
        fold(&mut out.digest, e0.is_err() as u64);
        if e0.is_err() {
            out.pivot_failures += 1;
            let a = t0.reorder_with(&cur, prm, ro);
            let b = t1.reorder_with(&cur, prm, ro);
            after_reorder(&mut t1);
            ensure!(a == b, "reorder after step failure");
            if a.is_err() {
                return Ok(out);
            }
        }
        t0.solve_step(&rhs_step);
        t1.solve_step(&rhs_step);
        for it in 0..iters {
            let mut v = cur.clone();
            if it % 3 != 2 {
                let p = if it % 2 == 0 { 0.1 } else { 0.6 };
                for &(r, c, x) in &m.entries {
                    if nl(r, c) && rng.chance(p) {
                        v[sym.slot(r, c).expect("slot") as usize] = x * rng.logu(0.316, 3.16);
                    }
                }
            }
            let f0 = t0.factor_iter(&v, prm);
            let f1 = t1.factor_iter(&v, prm);
            ensure!(f0 == f1, "factor_iter T0 {f0:?} vs T1 {f1:?}");
            fold(&mut out.digest, f0.is_err() as u64);
            out.iters += 1;
            if f0.is_err() {
                out.pivot_failures += 1;
                let a = t0.reorder_with(&v, prm, ro);
                let b = t1.reorder_with(&v, prm, ro);
                after_reorder(&mut t1);
                ensure!(a == b, "reorder after iter failure");
                if a.is_err() {
                    return Ok(out);
                }
                ensure!(ir_entries(&t0) == ir_entries(&t1), "factor after reorder");
                // the step part is now from v; resynchronize the step data
                cur = v.clone();
                t0.solve_step(&rhs_step);
                t1.solve_step(&rhs_step);
                continue;
            }
            let e0 = ir_entries(&t0);
            ensure!(
                e0 == ir_entries(&t1),
                "factor_iter (skipping) vs T0, step {step} iter {it}"
            );
            fold_entries(&mut out.digest, &e0);
            let mut rhs = rhs_step.clone();
            for (i, x) in rhs.iter_mut().enumerate() {
                if !m.nonlinear_row.is_empty() && m.nonlinear_row[i] {
                    *x *= 1.0 + 0.25 * rng.f();
                }
            }
            let (mut c0, mut c1) = (rhs.clone(), rhs.clone());
            t0.solve_iter(&mut c0);
            t1.solve_iter(&mut c1);
            ensure!(
                bits(&c0) == bits(&c1),
                "solve_iter vs T0, step {step} iter {it}"
            );
            fold_bits(&mut out.digest, &c0);
        }
    }
    let s = t1.stats();
    out.cols_skipped = s.cols_skipped;
    out.cols_computed = s.cols_computed;
    Ok(out)
}
