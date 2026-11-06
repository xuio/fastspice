//! Validated original pattern: CSR (rows, columns ascending) and CSC (columns, rows ascending).
//! A pattern entry is identified by its CSR position `pidx`.

use crate::{LuError, Pattern};

pub(crate) const NONE: u32 = u32::MAX;

#[derive(Clone, Debug)]
pub(crate) struct Csr {
    pub n: usize,
    /// Row r: columns `rcol[rbeg[r]..rbeg[r+1]]` ascending; the position is the pidx.
    pub rbeg: Vec<u32>,
    pub rcol: Vec<u32>,
    /// Column c: rows `crow[cbeg[c]..cbeg[c+1]]` ascending, with their pidx.
    pub cbeg: Vec<u32>,
    pub crow: Vec<u32>,
    pub cpidx: Vec<u32>,
}

impl Csr {
    pub fn build(p: &Pattern) -> Result<Csr, LuError> {
        let n = p.n;
        if n >= NONE as usize - 1 {
            return Err(LuError::InvalidPattern {
                row: NONE,
                col: NONE,
            });
        }
        let mut e: Vec<(u32, u32)> = Vec::with_capacity(p.entries.len());
        for &(r, c) in &p.entries {
            if r as usize >= n || c as usize >= n {
                return Err(LuError::InvalidPattern { row: r, col: c });
            }
            e.push((r, c));
        }
        e.sort_unstable();
        e.dedup();
        let mut rbeg = vec![0u32; n + 1];
        let mut cbeg = vec![0u32; n + 1];
        for &(r, c) in &e {
            rbeg[r as usize + 1] += 1;
            cbeg[c as usize + 1] += 1;
        }
        for i in 0..n {
            rbeg[i + 1] += rbeg[i];
            cbeg[i + 1] += cbeg[i];
        }
        let rcol: Vec<u32> = e.iter().map(|&(_, c)| c).collect();
        let mut crow = vec![0u32; e.len()];
        let mut cpidx = vec![0u32; e.len()];
        let mut fill = cbeg.clone();
        // e is sorted by (row, col): walking it fills each column with rows ascending
        for (pidx, &(r, c)) in e.iter().enumerate() {
            let q = fill[c as usize] as usize;
            crow[q] = r;
            cpidx[q] = pidx as u32;
            fill[c as usize] += 1;
        }
        Ok(Csr {
            n,
            rbeg,
            rcol,
            cbeg,
            crow,
            cpidx,
        })
    }

    pub fn nnz(&self) -> usize {
        self.rcol.len()
    }

    /// Columns of row r (ascending) with their pidx range start.
    #[inline]
    pub fn row(&self, r: usize) -> (&[u32], u32) {
        let (a, b) = (self.rbeg[r] as usize, self.rbeg[r + 1] as usize);
        (&self.rcol[a..b], a as u32)
    }

    /// Rows of column c (ascending) and their pidx.
    #[inline]
    pub fn col(&self, c: usize) -> (&[u32], &[u32]) {
        let (a, b) = (self.cbeg[c] as usize, self.cbeg[c + 1] as usize);
        (&self.crow[a..b], &self.cpidx[a..b])
    }

    pub fn find(&self, r: u32, c: u32) -> Option<u32> {
        if r as usize >= self.n {
            return None;
        }
        let (cols, base) = self.row(r as usize);
        cols.binary_search(&c).ok().map(|k| base + k as u32)
    }
}

/// Partition vector: empty = all false, else length n.
pub(crate) fn partition(v: &[bool], n: usize) -> Result<Vec<bool>, LuError> {
    if v.is_empty() {
        Ok(vec![false; n])
    } else if v.len() == n {
        Ok(v.to_vec())
    } else {
        Err(LuError::InvalidPattern {
            row: NONE,
            col: NONE,
        })
    }
}

/// FNV-1a 64 (deterministic, platform independent).
pub(crate) struct Fnv(pub u64);

impl Fnv {
    pub fn new() -> Fnv {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
    pub fn u32(&mut self, x: u32) {
        for b in x.to_le_bytes() {
            self.0 ^= b as u64;
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}
