//! Reader for the matrices captured from the ngspice fork (`fork-prof`, `NGFORK_PROF_DUMP`,
//! format). The captured data is PRIVATE (corpus
//! decks): tools read it from `$FASTSPICE_REF/proto/newcore/kernel/data` on the build host; it is
//! never committed, nor is anything derived from it.
//!
//! `PREFIX.mat`: `size nelem`, then `size` lines `ext_row ext_col` (internal index i+1 -> external
//! row/col, 1-based, 0 = ground), then `nelem` lines `int_row int_col value` (hex float), in
//! Sparse's internal (pivot-ordered) numbering, including Sparse's fill-ins.
//! `PREFIX.rhs` / `.sol`: `n`, then n + 1 values (index 0 = ground).

use std::path::Path;

/// One captured matrix in IR coordinates (0-based).
#[derive(Clone, Debug)]
pub struct Captured {
    pub n: usize,
    /// (row, col, value), every element of the dump (Sparse's filled pattern).
    pub entries: Vec<(u32, u32, f64)>,
    pub rhs: Vec<f64>,
    pub sol: Vec<f64>,
    /// Sparse's pivot sequence (row, col) per step, IR 0-based.
    pub piv: Vec<(u32, u32)>,
}

impl Captured {
    /// Elements with a nonzero value: the assumed original pattern (Sparse's fill-ins and
    /// structurally present zeros are dropped; zero elements carry no information at a load).
    pub fn nonzero(&self) -> Vec<(u32, u32, f64)> {
        self.entries
            .iter()
            .copied()
            .filter(|e| e.2 != 0.0)
            .collect()
    }
}

/// Parse a C `%a` hex float (or a decimal float).
pub fn parse_float(s: &str) -> Option<f64> {
    let t = s.trim();
    let (neg, u) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let Some(h) = u.strip_prefix("0x").or_else(|| u.strip_prefix("0X")) else {
        return t.parse::<f64>().ok();
    };
    let (mant, exp) = match h.find(['p', 'P']) {
        Some(k) => (&h[..k], h[k + 1..].parse::<i32>().ok()?),
        None => (h, 0),
    };
    let (ip, fp) = match mant.find('.') {
        Some(k) => (&mant[..k], &mant[k + 1..]),
        None => (mant, ""),
    };
    let mut m: u64 = 0;
    for ch in ip.chars().chain(fp.chars()) {
        let d = ch.to_digit(16)? as u64;
        if m >> 60 != 0 {
            return None; // more than 60 significant bits: not produced by %a
        }
        m = m * 16 + d;
    }
    let mut e = exp - 4 * fp.len() as i32;
    let mut v = m as f64; // exact: %a prints at most 53 significant bits
    while e > 0 {
        v *= 2.0;
        e -= 1;
    }
    while e < 0 {
        v *= 0.5;
        e += 1;
    }
    Some(if neg { -v } else { v })
}

fn read_vec(path: &Path) -> std::io::Result<Vec<f64>> {
    let txt = std::fs::read_to_string(path)?;
    let mut it = txt.split_whitespace();
    let bad = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("bad {}", path.display()),
        )
    };
    let n: usize = it.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
    let mut v = Vec::with_capacity(n + 1);
    for _ in 0..=n {
        v.push(parse_float(it.next().ok_or_else(bad)?).ok_or_else(bad)?);
    }
    Ok(v)
}

/// The prefixes of the captured matrices in `dir` (every `*.mat`, file stem, sorted; empty when
/// `dir` cannot be read). The benches take the set from the data directory instead of naming
/// matrices (captured private matrices are named after their decks).
pub fn list(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "mat"))
        .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .collect();
    v.sort();
    v
}

/// Read `PREFIX.mat`, `.rhs`, `.sol`. rhs/sol are returned 0-based (ground dropped).
pub fn read(prefix: &Path) -> std::io::Result<Captured> {
    let p = |ext: &str| prefix.with_extension(ext);
    let txt = std::fs::read_to_string(p("mat"))?;
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "bad .mat");
    let mut it = txt.split_whitespace();
    let mut num =
        || -> std::io::Result<usize> { it.next().ok_or_else(bad)?.parse().map_err(|_| bad()) };
    let size = num()?;
    let nel = num()?;
    let mut maps = Vec::with_capacity(size);
    for _ in 0..size {
        let (r, c) = (num()?, num()?);
        maps.push((r, c));
    }
    let mut entries = Vec::with_capacity(nel);
    let mut it2 = txt.split_whitespace().skip(2 + 2 * size);
    for _ in 0..nel {
        let r: usize = it2.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
        let c: usize = it2.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
        let v = parse_float(it2.next().ok_or_else(bad)?).ok_or_else(bad)?;
        if r == 0 || c == 0 || r > size || c > size {
            return Err(bad());
        }
        let (er, ec) = (maps[r - 1].0, maps[c - 1].1);
        if er == 0 || ec == 0 || er > size || ec > size {
            return Err(bad());
        }
        entries.push(((er - 1) as u32, (ec - 1) as u32, v));
    }
    let rhs = read_vec(&p("rhs"))?;
    let sol = read_vec(&p("sol"))?;
    if rhs.len() != size + 1 || sol.len() != size + 1 {
        return Err(bad());
    }
    let piv = maps
        .iter()
        .map(|&(r, c)| ((r - 1) as u32, (c - 1) as u32))
        .collect();
    Ok(Captured {
        piv,
        n: size,
        entries,
        rhs: rhs[1..].to_vec(),
        sol: sol[1..].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    /// `list`: the `*.mat` stems of a directory, sorted; other files ignored; a missing
    /// directory gives no matrices (the benches then skip the captured set).
    #[test]
    fn list_takes_the_mat_stems_sorted() {
        let d = std::env::temp_dir().join(format!("fs-lu-matlist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for f in ["b.mat", "b.rhs", "a.mat", "c.sol", "a.x"] {
            std::fs::write(d.join(f), "").unwrap();
        }
        assert_eq!(super::list(&d), ["a", "b"]);
        let _ = std::fs::remove_dir_all(&d);
        assert!(super::list(&d).is_empty());
    }
}
