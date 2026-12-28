//! The QR algorithm for large Hessenberg matrices: many shifts per sweep, and a look ahead for
//! eigenvalues that are ready ("aggressive early deflation").
//!
//! Source: K. Braman, R. Byers, R. Mathias, "The multishift QR algorithm. Part I: Maintaining
//! well-focused shifts and level 3 performance; Part II: Aggressive early deflation", SIAM J.
//! Matrix Anal. Appl. 23, 2002. Exchange of two diagonal blocks: Z. Bai, J. W. Demmel, "On swapping
//! diagonal blocks in real Schur form", Linear Algebra Appl. 186, 1993. Every step is an orthogonal
//! similarity, so the eigenvalues are those of a matrix within rounding of the given one, as with
//! the double-shift sweep.

use super::{Bulge, LANES, SWEEP, francis, reflect, reflector, sweep_rows};

/// Two shifts: the zeros of `(x - s)(y - s) - w`.
pub(super) type Pair = [f64; 3];

/// Blocks of at least so many rows are treated here. (The pole search stays below.)
pub(super) const LARGE: usize = 150;

/// Columns to the right of a window that get its reflectors together.
const COLUMNS: usize = 64;

/// Rows of the window that is looked at for ready eigenvalues, and pairs of shifts of a sweep.
pub(super) fn sizes(rows: usize) -> (usize, usize) {
    let pairs = (rows / 48).clamp(4, 32);
    (3 * pairs, pairs)
}

/// The start of a double-shift sweep at row `l`: the first column of `(H - s1)(H - s2)`, scaled.
fn start(n: usize, h: &[f64], l: usize, [x, y, w]: Pair) -> Option<[f64; 3]> {
    let below = h[(l + 1) * n + l];
    if below == 0.0 {
        return None;
    }
    let z = h[l * n + l];
    let (a, b) = (x - z, y - z);
    let p = (a * b - w) / below + h[l * n + l + 1];
    let q = h[(l + 1) * n + l + 1] - z - a - b;
    let r = h[(l + 2) * n + l + 1];
    let s = p.abs() + q.abs() + r.abs();
    (s > 0.0 && s.is_finite()).then(|| [p / s, q / s, r / s])
}

/// One double-shift sweep for each of the `shifts` over the rows and columns `l..=hi`, each three
/// steps behind the one before it. A window holds `group` steps of all of them; the rest of the
/// matrix gets their reflectors afterwards, as in [`francis`].
pub(super) fn train(
    n: usize,
    h: &mut [f64],
    (l, hi): (usize, usize),
    shifts: &[Pair],
    group: usize,
) {
    let behind = 3 * (shifts.len() - 1);
    let mut bulges: Vec<Bulge> = Vec::with_capacity(group * shifts.len());
    let mut lanes = vec![[0.0; LANES]; group + behind + 2];
    let mut lane = vec![[0.0; 1]; group + behind + 2];
    let mut at = l;
    while at < hi + behind {
        let to = (at + group).min(hi + behind);
        let from = at.saturating_sub(behind).max(l);
        let end = (to + 2).min(hi + 1);
        bulges.clear();
        for (i, pair) in shifts.iter().enumerate() {
            for k in at.saturating_sub(3 * i).max(l)..to.saturating_sub(3 * i).min(hi) {
                let first = if k == l {
                    let Some(p) = start(n, h, l, *pair) else {
                        continue;
                    };
                    Some(p)
                } else {
                    None
                };
                bulges.extend(reflect(n, h, k, first, (l, hi), (from, end)));
            }
        }
        for c in (end..hi + 1).step_by(COLUMNS) {
            let last = (c + COLUMNS).min(hi + 1);
            for b in &bulges {
                b.rows(n, h, c, last);
            }
        }
        let mut fours = h[l * n..from * n].chunks_exact_mut(LANES * n);
        for rows in &mut fours {
            sweep_rows(n, rows, from, end, &bulges, &mut lanes);
        }
        for row in fours.into_remainder().chunks_exact_mut(n) {
            sweep_rows(n, row, from, end, &bulges, &mut lane);
        }
        at = to;
    }
}

/// `m` times the reflector `I - tau v v^T` for the rows `rows`, from column `first` on.
fn right(n: usize, m: &mut [f64], rows: std::ops::Range<usize>, first: usize, tau: f64, v: &[f64]) {
    for row in m[rows.start * n..rows.end * n].chunks_exact_mut(n) {
        let row = &mut row[first..first + v.len()];
        let s = tau * super::dot(row, v);
        super::axpy(-s, v, row);
    }
}

/// The reflector times the rows of `m` from `first` on, in the columns from `column` on.
fn left(n: usize, m: &mut [f64], first: usize, column: usize, tau: f64, v: &[f64]) {
    let rows = &mut m[first * n..(first + v.len()) * n];
    let mut w = vec![0.0; n - column];
    for (v, row) in v.iter().zip(rows.chunks_exact(n)) {
        super::axpy(*v, &row[column..], &mut w);
    }
    for (v, row) in v.iter().zip(rows.chunks_exact_mut(n)) {
        super::axpy(-(tau * v), &w, &mut row[column..]);
    }
}

/// Exchanges the neighbouring diagonal blocks of `p` and `q` rows from row `j` on of the
/// quasi-triangular `t`; `v` gets the same columns operations. `false`, and nothing changed, if
/// their eigenvalues are too close for that.
pub(super) fn exchange(
    n: usize,
    t: &mut [f64],
    v: &mut [f64],
    j: usize,
    p: usize,
    q: usize,
) -> bool {
    let m = p + q;
    let at = |i: usize, k: usize| t[(j + i) * n + j + k];
    // X with A X - X B = C for the blocks [A C; 0 B]: the columns of [-X; 1] span the space of B
    let size = p * q;
    let mut a = [[0.0f64; 5]; 4];
    for i in 0..p {
        for k in 0..q {
            let row = &mut a[i * q + k];
            for r in 0..p {
                row[r * q + k] += at(i, r);
            }
            for r in 0..q {
                row[i * q + r] -= at(p + r, p + k);
            }
            row[4] = at(i, p + k);
        }
    }
    for c in 0..size {
        let mut best = c;
        for r in c + 1..size {
            if a[r][c].abs() > a[best][c].abs() {
                best = r;
            }
        }
        a.swap(c, best);
        let top = a[c];
        if top[c] == 0.0 {
            return false;
        }
        for row in a.iter_mut().take(size).skip(c + 1) {
            let k = row[c] / top[c];
            for (x, y) in row.iter_mut().zip(&top) {
                *x -= k * y;
            }
        }
    }
    let mut x = [0.0f64; 4];
    for c in (0..size).rev() {
        let mut s = a[c][4];
        for r in c + 1..size {
            s -= a[c][r] * x[r];
        }
        x[c] = s / a[c][c];
    }
    if !x.iter().all(|x| x.is_finite()) {
        return false;
    }
    // its QR factorization, column by column
    let mut basis = [[0.0f64; 4]; 2];
    for (k, b) in basis.iter_mut().enumerate().take(q) {
        for i in 0..p {
            b[i] = -x[i * q + k];
        }
        b[p + k] = 1.0;
    }
    let mut turns: [(f64, [f64; 4]); 2] = [(0.0, [0.0; 4]); 2];
    for k in 0..q {
        let mut u = basis[k];
        let tau = reflector(&mut u[k..m]);
        u[k] = 1.0;
        for b in basis.iter_mut().take(q).skip(k + 1) {
            let s = tau * super::dot(&u[k..m], &b[k..m]);
            super::axpy(-s, &u[k..m], &mut b[k..m]);
        }
        turns[k] = (tau, u);
    }
    // on a copy of the two blocks first
    let mut d = [0.0f64; 16];
    let mut size = 0.0;
    for i in 0..m {
        for k in 0..m {
            d[i * m + k] = at(i, k);
            if d[i * m + k].abs() > size {
                size = d[i * m + k].abs();
            }
        }
    }
    for (k, (tau, u)) in turns.iter().enumerate().take(q) {
        left(m, &mut d[..m * m], k, 0, *tau, &u[k..m]);
        right(m, &mut d[..m * m], 0..m, k, *tau, &u[k..m]);
    }
    let rest = |i: usize, k: usize| d[(q + i) * m + k].abs() <= 10.0 * f64::EPSILON * size;
    if !(0..p).all(|i| (0..q).all(|k| rest(i, k))) {
        return false;
    }
    for (k, (tau, u)) in turns.iter().enumerate().take(q) {
        left(n, t, j + k, j, *tau, &u[k..m]);
        right(n, t, 0..j + m, j + k, *tau, &u[k..m]);
        right(n, v, 0..n, j + k, *tau, &u[k..m]);
    }
    for i in 0..p {
        t[(j + q + i) * n + j..][..q].fill(0.0);
    }
    true
}

/// Rows of the diagonal block that ends before row `end` of the quasi-triangular `t`.
fn block(n: usize, t: &[f64], end: usize) -> usize {
    if end > 1 && t[(end - 1) * n + end - 2] != 0.0 {
        2
    } else {
        1
    }
}

/// Looks at the last `size` rows and columns of the active block `l..=hi`: in the basis of their own Schur
/// form, eigenvalues whose coupling to the rest is below rounding are ready. They are moved to the
/// end of the block, cut off, and the others brought back to Hessenberg form. Returns how many
/// were ready, and the others as shifts, the least coupled first. `None` if the Schur form was not found.
pub(super) fn deflate(
    n: usize,
    h: &mut [f64],
    (l, hi): (usize, usize),
    size: usize,
) -> Option<(usize, Vec<Pair>)> {
    let first = hi + 1 - size;
    let coupling = if first > l {
        h[first * n + first - 1]
    } else {
        0.0
    };
    let mut t = Vec::with_capacity(size * size);
    for row in h[first * n..(hi + 1) * n].chunks_exact(n) {
        t.extend_from_slice(&row[first..=hi]);
    }
    let mut v = vec![0.0; size * size];
    v.iter_mut().step_by(size + 1).for_each(|x| *x = 1.0);
    francis(size, &mut t, SWEEP, Some(&mut v))?;

    // `..top`: not ready, `top..end`: not looked at, `end..`: ready
    let (mut top, mut end) = (0, size);
    'look: while top < end {
        let b = block(size, &t, end);
        let from = end - b;
        let own = t[from * size + from].abs();
        let mut scale = own;
        let mut c = (coupling * v[from]).abs();
        if b == 2 {
            scale +=
                t[(from + 1) * size + from].abs().sqrt() * t[from * size + from + 1].abs().sqrt();
            let other = (coupling * v[from + 1]).abs();
            if other > c {
                c = other;
            }
        }
        if scale == 0.0 {
            scale = coupling.abs();
        }
        if c <= f64::EPSILON * scale {
            end = from;
            continue;
        }
        let mut at = from;
        while at > top {
            let before = block(size, &t, at);
            if !exchange(size, &mut t, &mut v, at - before, before, b) {
                break 'look;
            }
            at -= before;
        }
        top += b;
    }

    let mut shifts: Vec<(f64, Pair)> = Vec::new();
    let mut single: Vec<(f64, f64)> = Vec::new();
    let mut last = end;
    while last > 0 {
        let b = block(size, &t, last);
        last -= b;
        let at = |i: usize, k: usize| t[(last + i) * size + last + k];
        if b == 2 {
            let p = 0.5 * (at(0, 0) - at(1, 1));
            let mean = 0.5 * (at(0, 0) + at(1, 1));
            let c = v[last].abs() + v[last + 1].abs();
            shifts.push((c, [mean, mean, p * p + at(0, 1) * at(1, 0)]));
        } else {
            single.push((v[last].abs(), at(0, 0)));
        }
    }
    single.sort_by(|a, b| a.0.total_cmp(&b.0));
    for s in single.chunks_exact(2) {
        shifts.push((s[0].0 + s[1].0, [s[0].1, s[1].1, 0.0]));
    }
    shifts.sort_by(|a, b| a.0.total_cmp(&b.0));
    let shifts = shifts.into_iter().map(|s| s.1).collect();
    if end == size {
        return Some((0, shifts));
    }

    if first > l {
        let mut beta = 0.0;
        if end > 0 {
            // the couplings of the others into one number, then Hessenberg form again
            let mut z = v[..end].to_vec();
            for k in 0..end {
                let tau = if k == 0 {
                    let tau = reflector(&mut z);
                    beta = z[0];
                    tau
                } else {
                    z.truncate(end - k);
                    for (i, z) in z.iter_mut().enumerate() {
                        *z = t[(k + i) * size + k - 1];
                    }
                    let tau = reflector(&mut z);
                    for (i, z) in z.iter().enumerate() {
                        t[(k + i) * size + k - 1] = if i == 0 { *z } else { 0.0 };
                    }
                    tau
                };
                if tau != 0.0 {
                    z[0] = 1.0;
                    left(size, &mut t, k, k, tau, &z);
                    right(size, &mut t, 0..end, k, tau, &z);
                    right(size, &mut v, 0..size, k, tau, &z);
                }
            }
        }
        h[first * n + first - 1] = coupling * beta;
    }
    for (row, t) in h[first * n..(hi + 1) * n]
        .chunks_exact_mut(n)
        .zip(t.chunks_exact(size))
    {
        row[first..=hi].copy_from_slice(t);
    }
    let mut sum = vec![0.0; size];
    for row in h[l * n..first * n].chunks_exact_mut(n) {
        let row = &mut row[first..=hi];
        sum.fill(0.0);
        for (x, v) in row.iter().zip(v.chunks_exact(size)) {
            super::axpy(*x, v, &mut sum);
        }
        row.copy_from_slice(&sum);
    }
    Some((size - end, shifts))
}
