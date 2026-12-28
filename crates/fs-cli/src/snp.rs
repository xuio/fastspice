//! `--snp[=ri|ma|db]`: the S-parameters of a finished run as Touchstone files
//! next to its `.raw`.
//!
//! The files are made from the run's own `.raw` (complex doubles, so nothing is rounded) and the
//! `.net` lines of its `.log`, which hold the ports and their reference impedances. So they are
//! the same bytes for a serial run, `--jobs`, a split sweep and a run on other hosts, and
//! [`networks`] works on the files of any earlier run.

use std::io::Write;
use std::path::{Path, PathBuf};

use fs_out::plot::{Column, Plot};
use fs_sparam::touchstone::{Format, Version, WriteOptions, write};
use fs_sparam::{C64, NPort, NoisePoint};

use crate::job::JobError;

/// First comment line of every file `--snp` writes: a file without it is never replaced.
const MARK: &str = "! fastspice --snp";

/// The name of these outputs in messages ([`crate::job::check_inputs`]).
pub const FLAG: &str = "--snp";

/// One network of one `.step` point.
#[derive(Clone, Debug)]
pub struct RunNet {
    /// The name in the vectors, `S21(<source>)`.
    pub source: String,
    /// Index of the `.step` point.
    pub step: usize,
    pub net: NPort,
}

/// The ports of a `.net` log line, `.net v1: 2 ports: 1 v1 50, 2 rl 75 ohm`: source, names and
/// reference impedances.
fn port_line(l: &str) -> Option<(String, Vec<String>, Vec<f64>)> {
    let (source, rest) = l.strip_prefix(".net ")?.split_once(": ")?;
    let (count, list) = rest.strip_suffix(" ohm")?.split_once(": ")?;
    let n: usize = count.split(' ').next()?.parse().ok()?;
    let mut names = Vec::new();
    let mut z0 = Vec::new();
    for (i, p) in list.split(", ").enumerate() {
        let (k, p) = p.split_once(' ')?;
        let (name, z) = p.rsplit_once(' ')?;
        if k.parse() != Ok(i + 1) {
            return None;
        }
        names.push(name.to_string());
        z0.push(z.parse().ok()?);
    }
    (names.len() == n).then(|| (source.to_string(), names, z0))
}

/// The noise parameters of the network `source`, from its columns. Frequencies where they do not
/// exist are left out; empty without all three columns (no `noise=1`, or a `.save` card).
fn noise_table(plot: &Plot, source: &str, f: &[f64]) -> Vec<NoisePoint> {
    let col = |name: &str| match plot.column(&format!("{name}({source})")) {
        Some(Column::Complex(v)) => Some(v),
        _ => None,
    };
    let (Some(nf), Some(rn), Some(g)) = (col("nfmin"), col("rn"), col("gopt")) else {
        return Vec::new();
    };
    (0..f.len())
        .map(|k| NoisePoint {
            f: f[k],
            nfmin_db: nf[k].re,
            gopt: C64 {
                re: g[k].re,
                im: g[k].im,
            },
            rn: rn[k].re,
        })
        .filter(|p| {
            [p.nfmin_db, p.gopt.re, p.gopt.im, p.rn]
                .iter()
                .all(|v| v.is_finite())
        })
        .collect()
}

/// The networks of a run from its plots (one per `.step` point) and its `.log`, step after step
/// in the order of the `.net` cards. Empty: the run computed none.
pub fn networks(plots: &[Plot], log: &str) -> Result<Vec<RunNet>, String> {
    let mut seen: Vec<(String, usize)> = Vec::new();
    let mut out = Vec::new();
    for (source, names, z0) in log.lines().filter_map(port_line) {
        let step = match seen.iter_mut().find(|(s, _)| *s == source) {
            Some((_, k)) => {
                *k += 1;
                *k
            }
            None => {
                seen.push((source.clone(), 0));
                0
            }
        };
        let plot = (plots.get(step))
            .ok_or_else(|| format!("the .log has more .step points than the .raw ({source})"))?;
        let n = names.len();
        let sep = if n < 10 { "" } else { "_" };
        let f: Vec<f64> = match plot.column("frequency") {
            Some(Column::Complex(v)) => v.iter().map(|z| z.re).collect(),
            Some(Column::Real(v)) => v.clone(),
            None => return Err("the .raw has no frequency axis".into()),
        };
        let mut s = vec![C64 { re: 0.0, im: 0.0 }; n * n * f.len()];
        for i in 0..n {
            for j in 0..n {
                let name = format!("S{}{sep}{}({source})", i + 1, j + 1);
                let Some(Column::Complex(v)) = plot.column(&name.to_lowercase()) else {
                    return Err(format!(
                        "{name} is not in the .raw: a Touchstone file needs every S-parameter of \
                         the network, so name all of them on .save, or remove the .save card"
                    ));
                };
                for (k, z) in v.iter().enumerate() {
                    s[(k * n + i) * n + j] = C64 { re: z.re, im: z.im };
                }
            }
        }
        let noise = if n == 2 {
            noise_table(plot, &source, &f)
        } else {
            Vec::new()
        };
        let net = (NPort::new(f, z0, s).and_then(|p| p.with_names(names)))
            .and_then(|p| p.with_noise(noise));
        out.push(RunNet {
            net: net.map_err(|e| format!("network {source}: {e}"))?,
            source,
            step,
        });
    }
    Ok(out)
}

/// The value of `--snp=`.
pub fn format(v: &str) -> Option<Format> {
    Some(match v.to_ascii_lowercase().as_str() {
        "ri" => Format::Ri,
        "ma" => Format::Ma,
        "db" => Format::Db,
        _ => return None,
    })
}

fn io(p: &Path, e: &std::io::Error) -> JobError {
    JobError::Io(format!("--snp {}: {e}", p.display()))
}

/// Whether `p` begins like a file of `--snp`.
fn ours(p: &Path) -> bool {
    use std::io::Read as _;
    let mut head = vec![0; MARK.len()];
    std::fs::File::open(p)
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok()
        && head == MARK.as_bytes()
}

/// The folder of `p` as `read_dir` takes it.
fn folder(p: &Path) -> &Path {
    match p.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    }
}

/// The existing `.sNp` files that a `--snp` run of `decks` may remove or replace, as `(what,
/// path)` outputs: those of an earlier run ([`clear`]), and `<deck>.sNp` whoever wrote it. One
/// listing per folder.
pub fn targets(decks: &[PathBuf]) -> Vec<(String, PathBuf)> {
    use std::collections::{BTreeMap, HashSet};
    let mut dirs: BTreeMap<&Path, HashSet<String>> = BTreeMap::new();
    for d in decks {
        let stem = d.file_stem().unwrap_or_default().to_string_lossy();
        dirs.entry(folder(d)).or_default().insert(stem.into_owned());
    }
    let mut out = Vec::new();
    for (dir, stems) in dirs {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if fs_sparam::touchstone::ports_from_name(&name).is_none() {
                continue;
            }
            // `a.v1.s2p` belongs to the deck `a` or `a.v1`
            let end = name.rfind('.').unwrap_or(name.len());
            let mut cuts = (name.match_indices('.').map(|(i, _)| i)).filter(|&i| i < end);
            let p = match dir.to_str() {
                Some(".") => PathBuf::from(e.file_name()),
                _ => dir.join(e.file_name()),
            };
            if stems.contains(&name[..end])
                || (cuts.any(|i| stems.contains(&name[..i])) && ours(&p))
            {
                out.push((FLAG.to_string(), p));
            }
        }
    }
    out
}

/// Whether the `--snp` run of one of `decks` removes or replaces the file `p` of [`targets`]:
/// always when an earlier run wrote it, else when a deck computes the network of that name (the
/// file is then in the way; [`export`] would refuse it after the simulation).
pub(crate) fn replaces(p: &Path, decks: &[&Path], o: &crate::job::Opts) -> bool {
    if ours(p) {
        return true;
    }
    let ports = fs_sparam::touchstone::ports_from_name(&p.to_string_lossy());
    let stem = p.file_stem();
    (decks.iter())
        .filter(|d| d.file_stem() == stem && folder(d) == folder(p))
        .filter_map(|d| crate::job::load_run(d, o).ok())
        .any(|d| match &d.circuits[..] {
            // several networks or `.step` points: longer names
            [c] => c.nets.len() == 1 && Some(c.nets[0].ports.len()) == ports,
            _ => false,
        })
}

/// Remove the files `--snp` wrote in an earlier run of `deck`, before this one starts: a failed
/// run leaves no file that reads as its own. Other `.sNp` files stay.
pub fn clear(deck: &Path) -> Result<(), JobError> {
    let stem = deck.file_stem().unwrap_or_default().to_string_lossy();
    let old = (std::fs::read_dir(folder(deck)).into_iter())
        .flatten()
        .flatten();
    for p in old.map(|e| e.path()) {
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        let rest = name.strip_prefix(&*stem).filter(|r| r.starts_with('.'));
        if rest.is_some_and(|r| fs_sparam::touchstone::ports_from_name(r).is_some())
            && !crate::job::is_deck(&p, deck)
            && ours(&p)
        {
            std::fs::remove_file(&p).map_err(|e| io(&p, &e))?;
        }
    }
    Ok(())
}

/// Write the Touchstone files of the finished run of `deck`: `<deck>.s2p`; with several networks
/// `<deck>.<source>.s2p`; `.step` point k `<deck>.step<k>.s2p`. Messages go to `err`.
pub fn export(deck: &Path, format: Format, err: &mut dyn Write) -> Result<Vec<PathBuf>, JobError> {
    let read = |ext: &str| {
        let p = deck.with_extension(ext);
        std::fs::read(&p).map_err(|e| io(&p, &e))
    };
    let log = fs_out::log::decode_log(&read("log")?);
    let raw = fs_out::raw::read_raw(&read("raw")?)
        .map_err(|e| JobError::Io(format!("--snp {}: {e}", deck.display())))?;
    let nets = networks(&raw.plots, &log)
        .map_err(|e| JobError::Io(format!("--snp {}: {e}", deck.display())))?;
    if nets.is_empty() {
        let _ = writeln!(
            err,
            "NOTICE: --snp: {} has no network parameters (.net, .lin or .sp with an .ac sweep), \
             no Touchstone file written.",
            deck.display()
        );
        return Ok(Vec::new());
    }
    let several = nets.iter().any(|n| n.source != nets[0].source);
    let steps: Vec<&str> = log
        .lines()
        .filter_map(|l| l.strip_prefix(".step "))
        .collect();
    let mut files = Vec::new();
    let mut v2 = false;
    for n in &nets {
        let mut ext = String::new();
        if several {
            ext += &format!("{}.", n.source);
        }
        if raw.plots.len() > 1 {
            ext += &format!("step{}.", n.step + 1);
        }
        let p = deck.with_extension(format!("{ext}s{}p", n.net.n()));
        if p.exists() && !ours(&p) {
            return Err(JobError::Io(format!(
                "--snp {}: the file exists and was not written by --snp; rename it or the deck",
                p.display()
            )));
        }
        let mut comments = vec![format!("fastspice --snp ({})", env!("CARGO_PKG_VERSION"))];
        if raw.plots.len() > 1 {
            comments.extend(steps.get(n.step).map(|s| format!("step: {s}")));
        }
        let w = write(
            &n.net,
            &WriteOptions {
                format,
                version: None,
                comments,
            },
        )
        .map_err(|e| JobError::Io(format!("--snp {}: {e}", p.display())))?;
        v2 |= w.version == Version::V2;
        std::fs::write(&p, &w.bytes).map_err(|e| io(&p, &e))?;
        files.push(p);
    }
    if v2 {
        let _ = writeln!(
            err,
            "NOTICE: --snp: the ports have different reference impedances, which only version 2 \
             of the Touchstone format can hold; some programs read version 1 only."
        );
    }
    let more = match files.len() {
        1 => String::new(),
        n => format!(" (+{} more)", n - 1),
    };
    let _ = writeln!(
        err,
        "fastspice: S-parameters in {}{more}",
        files[0].display()
    );
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_lines() {
        let l = ".net v1: 3 ports: 1 v1 50, 2 v(a,b) 0.1, 3 rl 1e-7 ohm";
        let (s, n, z) = port_line(l).unwrap();
        assert_eq!((s.as_str(), z), ("v1", vec![50.0, 0.1, 1e-7]));
        assert_eq!(n, ["v1", "v(a,b)", "rl"]);
        for bad in [
            ".net v1: 2 ports: 1 v1 50 ohm",
            ".net v1: 1 port: 2 v1 50 ohm",
            ".net v1: 1 port: 1 v1 x ohm",
            "net v1: 1 port: 1 v1 50 ohm",
            ".net I(R1) V1",
        ] {
            assert!(port_line(bad).is_none(), "{bad}");
        }
    }
}
