//! `--snp[=ri|ma|db]`: the S-parameters of a finished run as Touchstone files
//! next to its `.raw`.
//!
//! The files are made from the run's own `.raw` (complex doubles, so nothing is rounded) and the
//! `.net` lines of its `.log`, which hold the ports and their reference impedances. So they are
//! the same bytes for a serial run, `--jobs`, a split sweep and a run on other hosts, and
//! [`networks`] works on the files of any earlier run.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fs_ir::{Analysis, Circuit, InstKind, NetPort, NetPortKind};
use fs_out::plot::{Column, Plot};
use fs_out::post::to_plot;
use fs_sparam::touchstone::{Format, Version, WriteOptions, write};
use fs_sparam::{C64, NPort, NoisePoint};

use crate::emc::network::element;
use crate::engine::{self, Caches};
use crate::job::{Control, JobError, Opts, OutputPlan, core_err, simulate_point_as};
use crate::points::Reader;

/// First comment line of every file `--snp` writes: a file without it is never replaced.
const MARK: &str = "! fastspice --snp";

/// The name of these outputs in messages ([`crate::job::check_inputs`]).
pub const FLAG: &str = "--snp";

/// One network of one `.step` point.
#[derive(Clone, Debug)]
pub struct RunNet {
    /// The name in the vectors, `S21(<source>)`.
    pub source: String,
    /// Index of the `.step` point; of large-signal S-parameters that of the network among those of
    /// the run (its points are the frequencies).
    pub step: usize,
    pub net: NPort,
}

/// The log line of a `.net ... hb` card: `.net hb v1: 2 ports: 1 v1 50 ohm -30 dBm available at 1e+08 Hz, ...`,
/// per port its reference impedance, the power that is available from it (from the peak value of its
/// source, whatever `z=` says) and its own frequency.
pub(crate) fn large_line(c: &fs_ir::Circuit, n: &fs_ir::NetSpec) -> String {
    let ports: Vec<String> = (n.ports.iter().enumerate())
        .map(|(i, p)| {
            let (a, f) = c.hb_port(n, i).unwrap_or((fs_spec::NAN, fs_spec::NAN));
            // the source's peak value a behind z0
            let dbm = 10.0 * fs_libm::log10(a * a / (8.0 * p.z0) / 1e-3);
            let dbm = format!("{dbm:.9e}").parse().unwrap_or(dbm);
            let g = |x: f64| fs_out::fmt::c_g(x, 15);
            format!(
                "{} {} {} ohm {} dBm available at {} Hz",
                i + 1,
                p.name,
                p.z0,
                g(dbm),
                g(f)
            )
        })
        .collect();
    let s = if ports.len() == 1 { "" } else { "s" };
    format!(
        ".net hb {}: {} port{s}: {}",
        n.source,
        ports.len(),
        ports.join(", ")
    )
}

/// A [`large_line`]: names, reference impedances, levels in dBm, frequencies.
struct Large {
    source: String,
    names: Vec<String>,
    z0: Vec<f64>,
    dbm: Vec<f64>,
    f: Vec<f64>,
}

fn large_port_line(l: &str) -> Option<Large> {
    let (source, rest) = l.strip_prefix(".net hb ")?.split_once(": ")?;
    let (count, list) = rest.split_once(": ")?;
    let mut o = Large {
        source: source.to_string(),
        names: Vec::new(),
        z0: Vec::new(),
        dbm: Vec::new(),
        f: Vec::new(),
    };
    for (i, p) in list.split(", ").enumerate() {
        let [k, name, z, "ohm", dbm, "dBm", "available", "at", f, "Hz"] =
            p.split(' ').collect::<Vec<_>>()[..]
        else {
            return None;
        };
        if k.parse() != Ok(i + 1) {
            return None;
        }
        o.names.push(name.to_string());
        o.z0.push(z.parse().ok()?);
        o.dbm.push(dbm.parse().ok()?);
        o.f.push(f.parse().ok()?);
    }
    (count.split(' ').next()?.parse() == Ok(o.names.len())).then_some(o)
}

/// `name=value` of a `.step` log line.
fn step_values(l: &str) -> Vec<(&str, &str)> {
    (l.trim_start_matches(".step ").split(' '))
        .filter_map(|t| t.split_once('='))
        .collect()
}

/// The S-parameters of one plot, row by row per frequency.
fn matrix(plot: &Plot, source: &str, n: usize, points: usize) -> Result<Vec<C64>, String> {
    let sep = if n < 10 { "" } else { "_" };
    let mut s = vec![C64 { re: 0.0, im: 0.0 }; n * n * points];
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
    Ok(s)
}

/// Large-signal S-parameters: every `.step` point has one frequency. The step parameters that move
/// the frequency of a port are the frequency axis of a network, each combination of the others is a
/// network of its own. Points without a solution are left out.
fn large_networks(plots: &[Plot], log: &str) -> Result<Vec<RunNet>, String> {
    let runs: Vec<Large> = log.lines().filter_map(large_port_line).collect();
    let steps: Vec<Vec<(&str, &str)>> = (log.lines())
        .filter(|l| l.starts_with(".step "))
        .map(step_values)
        .collect();
    let at = |k: usize| steps.get(k).map_or(&[][..], Vec::as_slice);
    // a parameter that moves a frequency while all others stand still
    let moves = |name: &str| {
        let rest =
            |k: usize| -> Vec<&(&str, &str)> { at(k).iter().filter(|v| v.0 != name).collect() };
        let mut first: std::collections::HashMap<Vec<&(&str, &str)>, usize> = Default::default();
        (0..runs.len()).any(|k| runs[*first.entry(rest(k)).or_insert(k)].f != runs[k].f)
    };
    let axis: Vec<&str> = (at(0).iter().map(|v| v.0)).filter(|n| moves(n)).collect();
    // the values of the other parameters, and the runs with them
    type Group<'a> = (Vec<(&'a str, &'a str)>, Vec<usize>);
    let mut groups: Vec<Group> = Vec::new();
    for k in 0..runs.len() {
        let key: Vec<_> = (at(k).iter().copied())
            .filter(|v| !axis.contains(&v.0))
            .collect();
        match groups.iter_mut().find(|g| g.0 == key) {
            Some(g) => g.1.push(k),
            None => groups.push((key, vec![k])),
        }
    }
    // one point per run, in the order of the runs: how the reader cuts them into plots does not
    // matter (it starts a new one where the frequency falls)
    let mut all = Vec::new();
    for plot in plots {
        let points = plot.cols.first().map_or(0, Column::len);
        let (one, n) = (&runs[0], runs[0].names.len());
        let m = matrix(plot, &one.source, n, points)?;
        all.extend(m.chunks_exact(n * n).map(<[C64]>::to_vec));
    }
    if all.len() != runs.len() {
        return Err(format!(
            "large-signal S-parameters: {} points in the .raw, {} in the .log",
            all.len(),
            runs.len()
        ));
    }
    let mut out = Vec::new();
    for (number, (key, mut points)) in groups.into_iter().enumerate() {
        let one = &runs[points[0]];
        points.sort_by(|&a, &b| runs[a].f[0].total_cmp(&runs[b].f[0]));
        if let Some(w) = points
            .windows(2)
            .find(|w| runs[w[0]].f[0] == runs[w[1]].f[0])
        {
            return Err(format!(
                "large-signal S-parameters ({}): two .step points have port 1 at {} Hz with other \
                 frequencies elsewhere; a Touchstone file has one row per frequency",
                one.source, runs[w[0]].f[0]
            ));
        }
        if let Some(&k) = points.iter().find(|&&k| runs[k].z0 != one.z0) {
            let i = (0..one.z0.len())
                .find(|&i| runs[k].z0[i] != one.z0[i])
                .unwrap_or(0);
            return Err(format!(
                "large-signal S-parameters ({}): port {} has {} ohm at {} Hz and {} ohm at {} Hz; a \
                 Touchstone file has one reference impedance per port, and numbers of a level cannot be \
                 converted to another one",
                one.source, one.names[i], one.z0[i], one.f[0], runs[k].z0[i], runs[k].f[0]
            ));
        }
        let solved = |k: &usize| all[*k].iter().all(|z| z.re.is_finite() && z.im.is_finite());
        let (points, lost): (Vec<usize>, Vec<usize>) = points.into_iter().partition(solved);
        if points.is_empty() {
            continue;
        }
        let f: Vec<f64> = points.iter().map(|&k| runs[k].f[0]).collect();
        let s: Vec<C64> = points
            .iter()
            .flat_map(|&k| all[k].iter().copied())
            .collect();
        let span = |v: &dyn Fn(&Large) -> f64, unit: &str| {
            let all = || points.iter().map(|&k| v(&runs[k]));
            let (a, b) = (
                all().fold(f64::INFINITY, fs_spec::fmin),
                all().fold(f64::NEG_INFINITY, fs_spec::fmax),
            );
            let g = |x: f64| fs_out::fmt::c_g(x, 15);
            if a == b {
                format!("{} {unit}", g(a))
            } else {
                format!("{} to {} {unit}", g(a), g(b))
            }
        };
        let mut large = vec![format!(
            "{}: not a linear network, valid only for these levels",
            fs_sparam::touchstone::LARGE_SIGNAL
        )];
        large.extend((0..one.names.len()).map(|i| {
            format!(
                "port {} {}: driven alone with {} at {}",
                i + 1,
                one.names[i],
                span(&|r| r.dbm[i], "dBm"),
                span(&|r| r.f[i], "Hz")
            )
        }));
        if points
            .iter()
            .any(|&k| runs[k].f.iter().any(|x| *x != runs[k].f[0]))
        {
            large.push(
                "the ports have different frequencies; the frequency column is that of port 1"
                    .into(),
            );
        }
        if !lost.is_empty() {
            let f: Vec<String> = (lost.iter())
                .map(|&k| fs_out::fmt::c_g(runs[k].f[0], 15))
                .collect();
            large.push(format!("no solution, no row: {} Hz", f.join(", ")));
        }
        if !key.is_empty() {
            let t: Vec<String> = key.iter().map(|(n, v)| format!("{n}={v}")).collect();
            large.push(format!("step: {}", t.join(" ")));
        }
        let net = (NPort::new(f, one.z0.clone(), s)).and_then(|p| p.with_names(one.names.clone()));
        out.push(RunNet {
            net: (net.map_err(|e| format!("network {}: {e}", one.source))?)
                .with_large_signal(large),
            source: one.source.clone(),
            step: number,
        });
    }
    if out.is_empty() {
        return Err("large-signal S-parameters: no point has a solution".into());
    }
    Ok(out)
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
///
/// With each row the noise figure at the reference of port 1, which the run computes directly; NaN
/// without its column.
fn noise_table(plot: &Plot, source: &str, f: &[f64]) -> (Vec<NoisePoint>, Vec<f64>) {
    let col = |name: &str| match plot.column(&format!("{name}({source})")) {
        Some(Column::Complex(v)) => Some(v),
        _ => None,
    };
    let (Some(nf), Some(rn), Some(g)) = (col("nfmin"), col("rn"), col("gopt")) else {
        return Default::default();
    };
    let own = col("nf");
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
        .zip((0..f.len()).map(|k| own.map_or(f64::NAN, |v| v[k].re)))
        .filter(|(p, _)| {
            [p.nfmin_db, p.gopt.re, p.gopt.im, p.rn]
                .iter()
                .all(|v| v.is_finite())
        })
        .unzip()
}

/// The networks of a run from its plots (one per `.step` point) and its `.log`, step after step
/// in the order of the `.net` cards. Empty: the run computed none.
pub fn networks(plots: &[Plot], log: &str) -> Result<Vec<RunNet>, String> {
    if log.lines().any(|l| large_port_line(l).is_some()) {
        return large_networks(plots, log);
    }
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
        let f: Vec<f64> = match plot.column("frequency") {
            Some(Column::Complex(v)) => v.iter().map(|z| z.re).collect(),
            Some(Column::Real(v)) => v.clone(),
            None => return Err("the .raw has no frequency axis".into()),
        };
        let s = matrix(plot, &source, n, f.len())?;
        let (noise, nf) = if n == 2 {
            noise_table(plot, &source, &f)
        } else {
            Default::default()
        };
        let net = (NPort::new(f, z0, s).and_then(|p| p.with_names(names)))
            .and_then(|p| p.with_noise(noise)?.with_matched_nf(nf));
        out.push(RunNet {
            net: net.map_err(|e| format!("network {source}: {e}"))?,
            source,
            step,
        });
    }
    Ok(out)
}

/// Resistance of a tie: that of the shunt every floating group has at the operating point, which it
/// takes the place of. So the operating point stays that of the deck.
const TIE: f64 = 1.0 / fs_spec::defaults::FLOAT_SHUNT_G.value;

/// Point `step` of an `.ac` deck once more with 0 Hz as its only frequency: the same matrices around
/// the same operating point. Every node group that only capacitors hold is tied to ground and the tie
/// is one more port behind the network's own; the nodes tied.
fn zero_run(
    pts: &mut Reader,
    step: usize,
    o: &Opts,
    caches: &Caches,
) -> Result<(Plot, Vec<String>), String> {
    let text = |e: JobError| e.message();
    let floating =
        |c: &Circuit| engine::floating(&Arc::new(c.clone()), o.spec).map_err(|e| text(core_err(e)));
    let mut c = (*pts.circuit(step).map_err(text)?).clone();
    only_s(&mut c, vec![0.0]);
    let ties = floating(&c)?;
    for name in &ties {
        let Some(node) = c.unknowns.iter().position(|u| u.name == name.as_str()) else {
            continue; // inside a device: found again below
        };
        let elem = c.instances.len() as u32;
        let part = element(&format!("tie{elem}"), InstKind::Resistor, &[node, 0], TIE);
        c.instances.push(part);
        for n in &mut c.nets {
            n.ports.push(NetPort {
                name: name.clone(),
                kind: NetPortKind::Resistor,
                plus: node as u32,
                minus: 0,
                elem: Some(elem),
                rser: None,
                z0: TIE,
            });
        }
    }
    // a capacitor with `IC=` counts as a connection there, but is none at 0 Hz
    let mut bare = c.clone();
    (bare.instances.iter_mut()).for_each(|i| i.params.retain(|p| p.key != "ic"));
    if let Some(node) = floating(&bare)?.first() {
        return Err(only_capacitors(node));
    }
    Ok((run_plot(c, o, caches)?, ties))
}

/// Leaves of the outputs of an `.ac` circuit only S, at the frequencies `f`.
fn only_s(c: &mut Circuit, f: Vec<f64>) {
    if let Some(Analysis::Ac { sweep, list, .. }) = c.analyses.first_mut() {
        (*sweep, *list) = (fs_ir::Sweep::List, f);
    }
    c.loopgains.clear();
    c.saves.clear();
    c.net_saves.clear();
    (c.nets.iter_mut()).for_each(|n| (n.noise, n.stab) = (false, false));
}

fn run_plot(c: Circuit, o: &Opts, caches: &Caches) -> Result<Plot, String> {
    let plan = OutputPlan::new(&c, o);
    let p = simulate_point_as(&Arc::new(c), o, Control::default(), plan, caches, None);
    let p = p.map_err(|e| e.message())?;
    to_plot(p.out.data.first().ok_or("no result")?, None)
}

/// S of the network of an `.ac` deck at the frequencies `f`, without the messages of a run.
pub(crate) fn s_at(deck: &Path, o: &Opts, f: &[f64]) -> Result<Vec<C64>, String> {
    let pts = Reader::open(deck, o).map_err(|e| e.message())?;
    let mut c = (**pts.first()).clone();
    only_s(&mut c, f.to_vec());
    let net = c.nets.first().ok_or("no network")?;
    let (source, n) = (net.source.clone(), net.ports.len());
    matrix(&run_plot(c, o, &Caches::default())?, &source, n, f.len())
}

fn only_capacitors(node: &str) -> String {
    format!("nothing but capacitors holds node {node}")
}

/// S at 0 Hz of a network with the reference impedances `z0`, from a [`zero_run`]. The voltage of a
/// tied node is open at 0 Hz: S is exact if no port sees it, else there is none.
fn zero_row(plot: &Plot, ties: &[String], source: &str, z0: &[f64]) -> Result<Vec<C64>, String> {
    let (n, all) = (z0.len(), z0.len() + ties.len());
    let s = matrix(plot, source, all, 1)?;
    for (k, node) in ties.iter().enumerate() {
        let q = n + k;
        // S_pq = 2 V_p sqrt(TIE / z0_p), S_qq = 2 V_q - 1: the port's voltage over the node's. An
        // open voltage of 1 V then moves S by about as much. A rounding error of the matrix is
        // 1e-16 of its largest conductance, 1000 S and more next to small series resistances.
        let v = |p: usize| s[p * all + q].re.abs() / 2.0 * (z0[p] / TIE).sqrt();
        let own = (s[q * all + q].re + 1.0).abs() / 2.0;
        if !(0..n).all(|p| v(p) <= 1e-9 * own) {
            return Err(only_capacitors(node));
        }
    }
    Ok((0..n).flat_map(|i| s[i * all..][..n].to_vec()).collect())
}

/// Puts S at 0 Hz in front of the networks of `deck` (in step order), if its sweep leaves 0 Hz out.
/// The first network without a value there, and why; it stays as it is.
pub(crate) fn add_zero_hz(deck: &Path, o: &Opts, nets: &mut [RunNet]) -> Option<(usize, String)> {
    if (nets.iter()).any(|n| !n.net.large_signal().is_empty() || n.net.f().first() == Some(&0.0)) {
        return None;
    }
    let mut pts = match Reader::open(deck, o) {
        Ok(p) => p,
        Err(e) => return Some((0, e.message())),
    };
    if matches!(
        pts.first().analyses.first(),
        Some(Analysis::Ac { hb: true, .. })
    ) {
        return Some((0, "the sweep is not around an operating point".into()));
    }
    let caches = Caches::default();
    let (mut last, mut missing) = (None, None);
    for (k, n) in nets.iter_mut().enumerate() {
        let (_, plot) = match last.take().filter(|(step, _)| *step == n.step) {
            Some(l) => last.insert(l),
            None => last.insert((n.step, zero_run(&mut pts, n.step, o, &caches))),
        };
        let row = (plot.as_ref().map_err(String::clone))
            .and_then(|(p, ties)| zero_row(p, ties, &n.source, n.net.z0()))
            .and_then(|s| n.net.clone().with_zero_hz(s).map_err(|e| e.to_string()));
        match row {
            Ok(net) => n.net = net,
            Err(e) => missing = missing.or(Some((k, e))),
        }
    }
    missing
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
pub(crate) fn replaces(p: &Path, decks: &[&Path], o: &Opts) -> bool {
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

/// Why a file has no noise parameters at some frequencies ([`NPort::lost_noise`]).
pub fn lost_noise(rows: usize) -> String {
    format!(
        "the noise parameters at {rows} frequencies are left out: NFmin, Gopt and Rn do not contain the \
         noise of this network (nearly a short or a shunt at port 1: they are differences of nearly \
         equal numbers)"
    )
}

/// What is said about noise parameters that no two-port can have ([`NPort::impossible_noise`]).
pub fn impossible_noise(p: &NPort) -> Option<String> {
    let bad = p.impossible_noise();
    let &(k, why) = bad.first()?;
    Some(format!(
        "the noise parameters at {} of {} frequencies belong to no real two-port (the first at {}: {why}): \
         no noise figure and no noise circles there",
        bad.len(),
        p.noise().len(),
        fs_sparam::model::hz(p.noise()[k].f)
    ))
}

/// Write the Touchstone files of the finished run of `deck`: `<deck>.s2p`; with several networks
/// `<deck>.<source>.s2p`; `.step` point k `<deck>.step<k>.s2p`. A sweep without 0 Hz gets a row
/// there ([`add_zero_hz`]). Messages go to `err`.
pub fn export(
    deck: &Path,
    o: &Opts,
    format: Format,
    err: &mut dyn Write,
) -> Result<Vec<PathBuf>, JobError> {
    let read = |ext: &str| {
        let p = deck.with_extension(ext);
        std::fs::read(&p).map_err(|e| io(&p, &e))
    };
    let log = fs_out::log::decode_log(&read("log")?);
    let raw = fs_out::raw::read_raw(&read("raw")?)
        .map_err(|e| JobError::Io(format!("--snp {}: {e}", deck.display())))?;
    let mut nets = networks(&raw.plots, &log)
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
    let missing = add_zero_hz(deck, o, &mut nets);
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
        let linear = n.net.large_signal().is_empty();
        let stepped = if linear {
            raw.plots.len() > 1
        } else {
            nets.len() > 1
        };
        if stepped {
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
        if linear && raw.plots.len() > 1 {
            comments.extend(steps.get(n.step).map(|s| format!("step: {s}")));
        }
        let (net, lost) = (n.net.without_lost_noise())
            .map_err(|e| JobError::Io(format!("--snp {}: {e}", p.display())))?;
        if lost > 0 {
            let _ = writeln!(err, "WARNING: --snp {}: {}", p.display(), lost_noise(lost));
        }
        let w = write(
            &net,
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
    if let Some((n, why)) = missing {
        let _ = writeln!(
            err,
            "NOTICE: --snp {}: no row at 0 Hz: {why}",
            files[n].display()
        );
    }
    if nets.iter().any(|n| !n.net.large_signal().is_empty()) {
        let _ = writeln!(
            err,
            "NOTICE: --snp: large-signal S-parameters hold only for their levels; the file says so in \
             a comment that other programs do not read."
        );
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

    /// Large-signal runs: levels are networks of their own, numbered one by one; a point without a
    /// solution has no row and is named; a level without any leaves no network.
    #[test]
    fn large_signal_runs_and_failed_points() {
        let run = |f: &str, p: &str| {
            format!(
                ".step f={f} p={p}\n.net hb v1: 1 port: 1 v1 50 ohm {p} dBm available at {f} Hz\n"
            )
        };
        let steps = [
            ("1000", "0"),
            ("2000", "0"),
            ("1000", "5"),
            ("2000", "5"),
            ("1000", "9"),
            ("2000", "9"),
        ];
        let log: String = steps.iter().map(|(f, p)| run(f, p)).collect();
        let s = [f64::NAN, f64::NAN, 0.3, f64::NAN, 0.5, 0.6];
        // as the reader gives them: a new plot where the frequency falls
        let plots: Vec<Plot> = (s.chunks(2))
            .map(|s| {
                let col = |v: Vec<f64>| {
                    Column::Complex(v.iter().map(|&x| fs_out::plot::C64::new(x, 0.0)).collect())
                };
                Plot::new(
                    fs_out::plot::AnalysisKind::Hb,
                    Some(0),
                    vec!["frequency".into(), "S11(v1)".into()],
                    vec![Column::Real(vec![1000.0, 2000.0]), col(s.to_vec())],
                )
                .unwrap()
            })
            .collect();
        let nets = networks(&plots, &log).unwrap();
        let got: Vec<_> = nets.iter().map(|n| (n.step, n.net.f().to_vec())).collect();
        assert_eq!(got, [(1, vec![1000.0]), (2, vec![1000.0, 2000.0])]);
        let text = nets[0].net.large_signal().join("\n");
        assert!(
            text.contains("no solution, no row: 2000 Hz") && text.contains("step: p=5"),
            "{text}"
        );
        assert!(
            text.contains("driven alone with 5 dBm at 1000 Hz"),
            "{text}"
        );
        let none = networks(
            &plots[..1],
            &steps[..2]
                .iter()
                .map(|(f, p)| run(f, p))
                .collect::<String>(),
        );
        assert!(none.unwrap_err().contains("no point has a solution"));
    }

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
