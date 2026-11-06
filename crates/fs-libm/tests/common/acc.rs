//! Accuracy against the mpmath reference files of tools/gen_ref.py.
//!
//! File `<fn>.<dist>.bin`: 16-byte header `b"NCMREF2\0"`, u32 nargs, u32 count; then count records
//! of nargs input doubles + hi + lo + qe (little-endian): hi the correctly rounded result,
//! lo = (ref - hi) / 2^qe in ulps of the reference's binade (qe = -1074 for subnormals). For
//! results beyond DBL_MAX, hi = +-inf, lo = (|ref| - DBL_MAX) / ulp(DBL_MAX), qe = 971.
//! The error of a result y against the reference v: |y - v| / ulp(v), ulp(v) = 2^qe.
#![allow(dead_code)]

use super::{Func, same};
use std::path::Path;

#[derive(Default, Clone, Copy)]
pub struct Stat {
    pub maxe: f64,
    pub sum: f64,
    pub n: u64,
    pub notcr: u64,
    pub worst_x: f64,
    pub worst_y: f64,
}

impl Stat {
    fn add(&mut self, e: f64, cr: bool, x: f64, y: f64) {
        self.n += 1;
        self.sum += e;
        self.notcr += u64::from(!cr);
        if e > self.maxe {
            self.maxe = e;
            self.worst_x = x;
            self.worst_y = y;
        }
    }
    pub fn merge(&mut self, b: &Stat) {
        if b.maxe > self.maxe {
            self.maxe = b.maxe;
            self.worst_x = b.worst_x;
            self.worst_y = b.worst_y;
        }
        self.n += b.n;
        self.sum += b.sum;
        self.notcr += b.notcr;
    }
    pub fn notcr_pct(&self) -> f64 {
        100.0 * self.notcr as f64 / (self.n.max(1)) as f64
    }
}

fn ldexp(mut x: f64, mut e: i32) -> f64 {
    let p = |k: i32| f64::from_bits(((1023 + k) as u64) << 52);
    while e > 1000 {
        x *= p(1000);
        e -= 1000;
    }
    while e < -1000 {
        x *= p(-1000);
        e += 1000;
    }
    x * p(e)
}

pub fn err_ulps(got: f64, hi: f64, lo: f64, qe: f64) -> f64 {
    if hi.is_nan() {
        return if got.is_nan() { 0.0 } else { 1e300 };
    }
    if got.is_nan() {
        return 1e300;
    }
    if hi.is_infinite() {
        if got == hi {
            return 0.0;
        }
        if got.abs() == f64::MAX && got.is_sign_negative() == hi.is_sign_negative() {
            return lo;
        }
        return 1e300;
    }
    if got.is_infinite() {
        return 1e300;
    }
    (ldexp(got - hi, -(qe as i32)) - lo).abs()
}

fn is_cr(got: f64, hi: f64) -> bool {
    if hi == 0.0 {
        return got == 0.0; // exact zero reference: either sign accepted
    }
    same(got, hi)
}

pub struct FileResult {
    pub dist: String,
    pub ours: Stat,
    pub sys: Stat,
    /// vector or array result != scalar result
    pub vbad: u64,
}

/// Reads one reference file and evaluates `f` (and the system libm) on it.
pub fn run_file(path: &Path, f: &Func) -> Result<FileResult, String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if data.len() < 16 || &data[..8] != b"NCMREF2\0" {
        return Err(format!("{}: bad header", path.display()));
    }
    let na = u32::from_le_bytes(data[8..12].try_into().expect("4 bytes")) as usize;
    let cnt = u32::from_le_bytes(data[12..16].try_into().expect("4 bytes")) as usize;
    let rec = na + 3;
    if data.len() != 16 + cnt * rec * 8 {
        return Err(format!("{}: short file", path.display()));
    }
    let val = |i: usize, k: usize| {
        let o = 16 + (i * rec + k) * 8;
        f64::from_le_bytes(data[o..o + 8].try_into().expect("8 bytes"))
    };
    let xs: Vec<f64> = (0..cnt).map(|i| val(i, 0)).collect();
    let ys: Vec<f64> = (0..cnt)
        .map(|i| if na > 1 { val(i, 1) } else { 0.0 })
        .collect();
    let mut ra = vec![0.0; cnt];
    (f.a)(&mut ra, &xs, &ys);
    let mut ours = Stat::default();
    let mut sys = Stat::default();
    let mut vbad = 0u64;
    for i in 0..cnt {
        let (hi, lo, qe) = (val(i, na), val(i, na + 1), val(i, na + 2));
        let (x, y) = (xs[i], ys[i]);
        let g = (f.s)(x, y);
        let gs = (f.sys)(x, y);
        ours.add(err_ulps(g, hi, lo, qe), is_cr(g, hi), x, y);
        sys.add(err_ulps(gs, hi, lo, qe), is_cr(gs, hi), x, y);
        vbad += u64::from(!same(g, ra[i]));
        if i + 1 < cnt {
            let v = (f.v)([x, xs[i + 1]], [y, ys[i + 1]]);
            let g1 = (f.s)(xs[i + 1], ys[i + 1]);
            let bad = u64::from(!same(v[0], g)) + u64::from(!same(v[1], g1));
            if bad != 0 && std::env::var_os("FS_LIBM_SHOW_MISMATCH").is_some() {
                eprintln!(
                    "{} v2 mismatch x=({:e},{:e}) y=({:e},{:e}): v=({:e},{:e}) s=({:e},{:e})",
                    f.name,
                    x,
                    xs[i + 1],
                    y,
                    ys[i + 1],
                    v[0],
                    v[1],
                    g,
                    g1
                );
            }
            vbad += bad;
        }
    }
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let dist = name.split('.').nth(1).unwrap_or("").to_string();
    Ok(FileResult {
        dist,
        ours,
        sys,
        vbad,
    })
}

/// The accuracy each function is documented to meet (max ulp over the full reference sets,
/// rounded up); the CI subset and the full runs are checked against it.
pub fn bound(name: &str) -> f64 {
    match name {
        "sqrt" | "fmod" => 0.5, // exact operations
        "sin" | "cos" => 0.60,
        "tan" => 0.65,
        "erf" => 0.515,
        "erfc" => 0.55,
        "pow" => 0.503,
        // single-double variants (SPEC option fs_fastexp), measured on the exp/log sets
        "exp_fast" | "log_fast" => 0.55,
        _ => 0.502,
    }
}
