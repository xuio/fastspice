//! GMRES (Saad and Schultz 1986), flexible form with the preconditioner on the right (Saad
//! 1993): the residual that is measured is the true one.

use super::dense::dot;

pub(crate) struct Krylov {
    pub x: Vec<f64>,
    /// Residual at the end, relative to `|b|`.
    pub rel: f64,
}

/// From this many steps on: stop when the mean rate so far does not reach `tol` in `max` steps.
const LOOK: usize = 25;

/// Solve `A x = b` from zero. `pre(v, z)` writes `z ~ A^-1 v`, `mul(z, w)` writes `w = A z`.
/// Stops early when it stalls: look at `rel`.
pub(crate) fn gmres(
    b: &[f64],
    tol: f64,
    max: usize,
    pre: &mut dyn FnMut(&[f64], &mut [f64]),
    mul: &mut dyn FnMut(&[f64], &mut [f64]),
) -> Krylov {
    let n = b.len();
    let beta = dot(b, b).sqrt();
    let mut x = vec![0.0; n];
    if !(beta > 0.0 && beta.is_finite()) {
        return Krylov { x, rel: beta };
    }
    let mut v: Vec<Vec<f64>> = vec![b.iter().map(|a| a / beta).collect()];
    let mut z: Vec<Vec<f64>> = Vec::new();
    // columns of the triangular factor, rotations, right-hand side
    let mut h: Vec<Vec<f64>> = Vec::new();
    let mut rot: Vec<(f64, f64)> = Vec::new();
    let mut g = vec![beta];
    let mut rel = 1.0;
    for k in 0..max {
        let mut zk = vec![0.0; n];
        pre(&v[k], &mut zk);
        let mut w = vec![0.0; n];
        mul(&zk, &mut w);
        z.push(zk);
        let mut c = vec![0.0; k + 2];
        // twice is enough (Giraud, Langou et al. 2005)
        for _ in 0..2 {
            for (j, q) in v.iter().enumerate() {
                let s = dot(q, &w);
                c[j] += s;
                for (a, b) in w.iter_mut().zip(q) {
                    *a -= s * *b;
                }
            }
        }
        let norm = dot(&w, &w).sqrt();
        c[k + 1] = norm;
        for (j, &(cs, sn)) in rot.iter().enumerate() {
            let (a, b) = (c[j], c[j + 1]);
            c[j] = cs * a + sn * b;
            c[j + 1] = cs * b - sn * a;
        }
        let r = (c[k] * c[k] + norm * norm).sqrt();
        if !(r > 0.0 && r.is_finite()) {
            z.pop();
            break;
        }
        let (cs, sn) = (c[k] / r, norm / r);
        rot.push((cs, sn));
        c[k] = r;
        c.truncate(k + 1);
        h.push(c);
        let t = g[k];
        g[k] = cs * t;
        g.push(-sn * t);
        rel = g[k + 1].abs() / beta;
        if rel <= tol || norm <= 1e-300 {
            break;
        }
        let share = fs_libm::log(rel) / fs_libm::log(tol);
        if k + 1 >= LOOK && share * max as f64 <= (k + 1) as f64 {
            break;
        }
        v.push(w.iter().map(|a| a / norm).collect());
    }
    let m = h.len();
    let mut y = g[..m].to_vec();
    for k in (0..m).rev() {
        y[k] /= h[k][k];
        for j in 0..k {
            y[j] -= h[k][j] * y[k];
        }
    }
    for (y, z) in y.iter().zip(&z) {
        for (a, b) in x.iter_mut().zip(z) {
            *a += *y * *b;
        }
    }
    Krylov { x, rel }
}

#[cfg(test)]
mod tests {
    #[test]
    fn solves() {
        let n = 40;
        let a = |r: usize, c: usize| {
            if r == c {
                4.0
            } else {
                1.0 / (1.0 + (r as f64 - 2.0 * c as f64).abs())
            }
        };
        let x: Vec<f64> = (0..n).map(|i| (i % 7) as f64 - 3.0).collect();
        let mut mul = |x: &[f64], y: &mut [f64]| {
            for (r, y) in y.iter_mut().enumerate() {
                *y = (0..n).map(|c| a(r, c) * x[c]).sum();
            }
        };
        let mut b = vec![0.0; n];
        mul(&x, &mut b);
        let k = super::gmres(&b, 1e-12, 60, &mut |v, z| z.copy_from_slice(v), &mut mul);
        assert!(k.rel <= 1e-12);
        assert!(k.x.iter().zip(&x).all(|(p, q)| (p - q).abs() < 1e-10));
    }
}
