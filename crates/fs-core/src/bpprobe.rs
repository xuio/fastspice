//! Bypass upper-bound probe (diagnostics only; hidden, results unchanged).
//!
//! Per load and nonlinear instance, `r` = the largest
//! `|x_j - xl_j| / (reltol*max(|x_j|, |xl_j|) + vntol|abstol)` over the instance's inputs
//! (`Plan::iter_cols`), `xl` = its inputs at the previous load of the same attempt. Bins:
//! `r == 0`, `<= 1e-3`, `<= 1e-2`, `<= 0.1`, `<= 1`, `> 1`; row 0 = loads at iteration 2,
//! row 1 = iteration >= 3, row 2 = iteration 1 against the previous attempt's last load
//! (across steps: what a SPICE3-style bypass across time points could reuse; record-less
//! evaluations count in `first`).

/// Bin edges of `r` (after the exact bin 0).
pub const EDGES: [f64; 4] = [1e-3, 1e-2, 0.1, 1.0];

#[derive(Clone, Debug, Default)]
pub struct BypassProbe {
    /// Inputs at the previous load, parallel to `Plan::iter_cols`.
    xl: Vec<f64>,
    /// Per runtime group (recipe index): `[row][bin]` instance counts.
    pub grp: Vec<[[u64; 6]; 3]>,
    /// Per runtime group: iteration-1 (or record-less) instance evaluations.
    pub first: Vec<u64>,
    /// Per load (rows as above): bin of the largest `r` over all nonlinear instances.
    pub load: [[u64; 6]; 3],
    pub loads_first: u64,
}

impl BypassProbe {
    pub(crate) fn observe(
        &mut self,
        p: &crate::plan::Plan,
        groups: &[(usize, Box<dyn fs_dev::api::Group>)],
        x: &[f64],
        iter: u32,
    ) {
        if self.xl.len() != p.iter_cols.len() {
            self.xl = vec![f64::NAN; p.iter_cols.len()];
            self.grp = vec![[[0; 6]; 3]; p.groups.len()];
            self.first = vec![0; p.groups.len()];
        }
        let (rt, at, vt) = (p.run.reltol, p.run.abstol, p.run.vntol);
        let row = match iter {
            0 | 1 => 2,
            2 => 0,
            _ => 1,
        };
        let mut worst = 0usize;
        let mut any = false;
        for (gi, _) in groups {
            let rec = &p.groups[*gi];
            if !rec.nonlinear {
                continue;
            }
            for &inst in &rec.insts {
                let i = inst as usize;
                if i + 1 >= p.iter_cols_ptr.len() {
                    continue;
                }
                let (a, b) = (p.iter_cols_ptr[i] as usize, p.iter_cols_ptr[i + 1] as usize);
                let mut r = 0.0f64;
                let mut have = true;
                for k in a..b {
                    let j = p.iter_cols[k] as usize;
                    let (xn, xo) = (x[j], self.xl[k]);
                    have &= !xo.is_nan();
                    let atol = if p.unk_kind[j] == fs_ir::UnknownKind::Branch {
                        at
                    } else {
                        vt
                    };
                    let d = (xn - xo).abs();
                    if d != 0.0 {
                        r = fs_spec::fmax(r, d / (rt * fs_spec::fmax(xn.abs(), xo.abs()) + atol));
                    }
                    self.xl[k] = xn;
                }
                if !have {
                    self.first[*gi] += 1;
                    continue;
                }
                let bin = if r == 0.0 {
                    0
                } else {
                    1 + EDGES.iter().take_while(|&&e| r > e).count()
                };
                self.grp[*gi][row][bin] += 1;
                worst = worst.max(bin);
                any = true;
            }
        }
        if any {
            self.load[row][worst] += 1;
        } else {
            self.loads_first += 1;
        }
    }

    /// Plain-text report per kind (`names`: group display names, kind key first).
    pub fn report(&self, names: &[String]) -> String {
        use std::fmt::Write;
        let mut s = String::new();
        let mut kinds: std::collections::BTreeMap<&str, ([[u64; 6]; 3], u64)> =
            std::collections::BTreeMap::new();
        for (g, c) in self.grp.iter().enumerate() {
            let k = names
                .get(g)
                .and_then(|n| n.split(' ').next())
                .unwrap_or("?");
            let e = kinds.entry(k).or_default();
            for (er, cr) in e.0.iter_mut().zip(c) {
                for (eb, cb) in er.iter_mut().zip(cr) {
                    *eb += cb;
                }
            }
            e.1 += self.first[g];
        }
        let _ = writeln!(
            s,
            "bypass probe: kind first | it2 bins [0,1e-3,1e-2,0.1,1,>1] | it>=3 bins | it1 vs previous attempt"
        );
        for (k, (c, f)) in &kinds {
            if c.iter().flatten().sum::<u64>() + f == 0 {
                continue;
            }
            let _ = writeln!(s, "BP {k} {f} | {:?} | {:?} | {:?}", c[0], c[1], c[2]);
        }
        let _ = writeln!(
            s,
            "BPLOAD first {} | {:?} | {:?} | {:?}",
            self.loads_first, self.load[0], self.load[1], self.load[2]
        );
        s
    }
}
