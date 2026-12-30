//! `fastspice analyze impedance`: the supply impedance (PDN) of a run or a Touchstone file against a
//! target over frequency. The numbers (margins, bands, peaks between the points, parts in two-port
//! files) are in [`fs_sparam::impedance`]; this module has the arguments, the curves and the three
//! output forms.
//!
//! ```text
//! fastspice analyze impedance board.net Z11 --target 10k:5m,1meg:5m,100meg:0.5
//! ```

use std::fmt::Write as _;
use std::path::Path;

use fs_analysis::json::{Obj, arr, num as jnum, str as jstr};
use fs_sparam::impedance::{
    AtDc, Band, Check, Margin, PartKind, Peak, Report, Seen, Target, Verdict, examine,
    hidden_pairs, over, part_kind, part_z, points_per_decade, relative_noise,
};
use fs_sparam::model::hz;
use fs_sparam::rational::noise_level;
use fs_sparam::{C64, NPort};

use super::sparam::{Fail, Input, load as load_networks};
use super::{EXIT_NEGATIVE, Sum, is_raw, num, simulate, usage, usage_error};
use crate::cli::{Comp, Help, Opt, Pos, RAW_OR_DECK_GLOB, Section, flag, opt};

const TARGET: &[Opt] = &[
    opt(
        "--target",
        "[Z=]VALUE",
        Comp::Free,
        "The highest allowed |Z|: 10m, or points F:OHM joined by straight lines in log-log scale \
         (10k:5m,1meg:5m,100meg:0.5), or vdd=0.9,ripple=3%,step=10 for vdd x ripple / step. \
         Z11=10m is for Z11 only; without a name for all others.",
    )
    .multi(),
    opt(
        "--from",
        "F",
        Comp::Free,
        "Start of the frequency range that is checked, Hz. Default: that of the points, else of \
         the data.",
    ),
    opt("--to", "F", Comp::Free, "End of the checked range, Hz."),
];

const OUTPUT: &[Opt] = &[
    opt(
        "--signal",
        "Z",
        Comp::Free,
        "An impedance to check, same as a Z argument.",
    )
    .multi(),
    opt(
        "--steps",
        "LIST",
        Comp::Free,
        "The .step runs to analyse, a 1-based comma list. Default: all.",
    ),
    flag(
        "--json",
        "Print the JSON document (format fastspice-analysis-1), with |Z| over frequency.",
    ),
    flag(
        "--csv",
        "Print |Z|, phase, target and margin over frequency as CSV.",
    ),
    flag(
        "--fail",
        "Exit 9 unless every impedance with a target passes.",
    ),
    flag(
        "--no-ltspice-lib",
        "When simulating a deck, do not search the local LTspice install's libraries.",
    ),
];

/// `fastspice analyze impedance`.
pub static HELP: Help = Help {
    name: "analyze impedance",
    summary: "Supply impedance (PDN) against a target over frequency",
    usage: &["analyze impedance RUN.raw[:NAME]|DECK|FILE.sNp [Z...] [OPTIONS]"],
    about: "Does the supply network stay below the target impedance, seen from the chip? Reports \
            the smallest margin, every band above the target, the resonance peaks and |Z| at 0 Hz, \
            per .step run.\n\n\
            Z is Z11, Z22, ... (into a port of .net or of the file, all other ports open), Z21 \
            (transfer impedance), V(vdd)/I(I1) of an .ac run, V(vdd) for a source of 1 A, or \
            'series' / 'shunt' for the part measured in a two-port file. Default: Z11, Z22, ... \
            of all ports.\n\n\
            A resonance may fall between two points. It is estimated from the points around it; \
            if it could exceed the target the verdict is 'undecided', not 'pass'.",
    positionals: &[
        Pos {
            name: "source",
            comp: Comp::Glob(RAW_OR_DECK_GLOB),
            rest: false,
        },
        Pos {
            name: "signal",
            comp: Comp::Free,
            rest: true,
        },
    ],
    sections: &[
        Section {
            title: "Target",
            opts: TARGET,
        },
        Section {
            title: "Output",
            opts: OUTPUT,
        },
    ],
    examples: &[
        (
            "analyze impedance brd.net --target vdd=0.9,ripple=3%,step=10",
            "Every supply pin (port of .net) against 2.7 mohm",
        ),
        (
            "analyze impedance p.raw V(vdd)/I(I1) --target 1k:5m,1meg:5m,1g:5",
            "A current source instead of a port, a target with corners",
        ),
        (
            "analyze impedance cap.s2p shunt",
            "Impedance of a capacitor from its maker's shunt-through file",
        ),
    ],
    exit_codes: &[
        ("0", "ok (a failed check too, unless --fail)"),
        ("2", "usage error"),
        (
            "4",
            "I/O error: file missing, unreadable, or without the data",
        ),
        (
            "1, 3, ...",
            "a simulated deck failed: the simulation's own exit code",
        ),
        (
            "9",
            "an impedance is above its target or undecided, with --fail",
        ),
    ],
    hidden: false,
    extends: None,
};

// ---- arguments ----

/// A target as given.
#[derive(Clone, Debug)]
struct Goal {
    /// `None`: for every impedance without its own.
    name: Option<String>,
    target: Target,
    /// The formula with its numbers.
    formula: Option<String>,
}

/// What to look at.
#[derive(Clone, Debug, PartialEq)]
enum Spec {
    /// `Z21`: (row, column), 0-based.
    Net(usize, usize),
    Part(PartKind),
    /// Voltage over current, or over 1 A.
    Ratio(String, Option<String>),
}

#[derive(Debug)]
struct Args {
    source: String,
    specs: Vec<Spec>,
    goals: Vec<Goal>,
    from: Option<f64>,
    to: Option<f64>,
    steps: Option<Vec<usize>>,
    json: bool,
    csv: bool,
    fail: bool,
    ltspice_lib: bool,
}

/// `Z21`, `z10_2`.
fn net_name(s: &str) -> Option<(usize, usize)> {
    let d = s.strip_prefix(['z', 'Z'])?;
    let (i, j) = match d.split_once('_') {
        Some(x) => x,
        None if d.len() == 2 && d.is_ascii() => d.split_at(1),
        None => return None,
    };
    let p = |s: &str| s.parse::<usize>().ok()?.checked_sub(1);
    Some((p(i)?, p(j)?))
}

fn spec(s: &str) -> Result<Spec, Fail> {
    if let Some((i, j)) = net_name(s) {
        return Ok(Spec::Net(i, j));
    }
    match s.to_ascii_lowercase().as_str() {
        "series" => return Ok(Spec::Part(PartKind::Series)),
        "shunt" => return Ok(Spec::Part(PartKind::Shunt)),
        _ => {}
    }
    // the slash before the current; a node name may have one too
    if let Some(k) = s.to_ascii_lowercase().rfind("/i") {
        let (v, i) = (s[..k].trim(), s[k + 1..].trim());
        if !v.is_empty() && i.contains('(') {
            return Ok(Spec::Ratio(v.into(), Some(i.into())));
        }
    }
    if s.to_ascii_lowercase().starts_with("v(") {
        return Ok(Spec::Ratio(s.into(), None));
    }
    Err(usage(format!(
        "{s}: need Z11, Z21, ..., V(node)/I(source), V(node), series or shunt"
    )))
}

impl Spec {
    fn name(&self) -> String {
        match self {
            Spec::Net(i, j) if *i < 9 && *j < 9 => format!("Z{}{}", i + 1, j + 1),
            Spec::Net(i, j) => format!("Z{}_{}", i + 1, j + 1),
            Spec::Part(k) => k.word().into(),
            Spec::Ratio(v, Some(i)) => format!("{v}/{i}"),
            Spec::Ratio(v, None) => v.clone(),
        }
    }
}

/// `[NAME=]VALUE`.
fn goal(v: &str) -> Result<Goal, Fail> {
    let bad = |e: fs_sparam::Error| usage(format!("--target {v}: {}", e.msg));
    let form = || {
        usage(format!(
            "--target {v}: need OHM, F:OHM,F:OHM,... or vdd=V,ripple=P%,step=A, for one impedance \
             with its name in front, e.g. Z11=10m"
        ))
    };
    let (name, value) = match v.split_once('=') {
        Some((n, x)) if !n.trim().eq_ignore_ascii_case("vdd") => {
            (Some(spec(n.trim())?.name()), x.trim())
        }
        _ => (None, v.trim()),
    };
    if value.contains('=') {
        let (mut vdd, mut ripple, mut step) = (None, None, None);
        for p in value.split(',') {
            let (k, x) = p.split_once('=').ok_or_else(form)?;
            let x = x.trim();
            let at = match k.trim().to_ascii_lowercase().as_str() {
                "vdd" => &mut vdd,
                "ripple" => &mut ripple,
                "step" => &mut step,
                _ => return Err(form()),
            };
            let n = match x.strip_suffix('%') {
                Some(p) => num(p.trim(), "--target")? / 100.0,
                None => num(x, "--target")?,
            };
            if at.replace(n).is_some() {
                return Err(form());
            }
        }
        let (Some(vdd), Some(ripple), Some(step)) = (vdd, ripple, step) else {
            return Err(form());
        };
        let target = Target::from_design(vdd, ripple, step).map_err(bad)?;
        return Ok(Goal {
            name,
            target,
            formula: Some(format!(
                "vdd x ripple / step = {vdd} V x {} % / {step} A",
                digits(ripple * 100.0)
            )),
        });
    }
    let target = if value.contains(':') {
        let mut p = Vec::new();
        for x in value.split(',') {
            let (f, z) = x.split_once(':').ok_or_else(form)?;
            p.push((num(f.trim(), "--target")?, num(z.trim(), "--target")?));
        }
        if p.len() < 2 {
            return Err(usage(format!(
                "--target {v}: a line needs two points; for a flat target give the ohms alone and \
                 the range with --from and --to"
            )));
        }
        Target::new(p)
    } else {
        Target::flat(num(value, "--target")?)
    };
    Ok(Goal {
        name,
        target: target.map_err(bad)?,
        formula: None,
    })
}

fn parse(args: &[String]) -> Result<Option<Args>, Fail> {
    let mut a = Args {
        source: String::new(),
        specs: vec![],
        goals: vec![],
        from: None,
        to: None,
        steps: None,
        json: false,
        csv: false,
        fail: false,
        ltspice_lib: true,
    };
    let mut source = None;
    let mut it = args.iter();
    while let Some(s) = it.next() {
        let mut val = || {
            it.next()
                .map(String::as_str)
                .ok_or_else(|| usage(format!("{s} needs a value")))
        };
        match s.as_str() {
            "-h" | "--help" => return Ok(None),
            "--target" => {
                let g = goal(val()?)?;
                if a.goals.iter().any(|x| x.name == g.name) {
                    return Err(usage(format!(
                        "two targets for {}",
                        g.name.as_deref().unwrap_or("all impedances")
                    )));
                }
                a.goals.push(g);
            }
            "--from" => a.from = Some(num(val()?, s)?),
            "--to" => a.to = Some(num(val()?, s)?),
            "--signal" => a.specs.push(spec(val()?)?),
            "--steps" => {
                let v = val()?;
                let l: Option<Vec<usize>> = v
                    .split(',')
                    .map(|p| p.trim().parse().ok().filter(|i| *i >= 1))
                    .collect();
                a.steps =
                    Some(l.ok_or_else(|| usage(format!("--steps {v}: need 1-based run numbers")))?);
            }
            "--json" => a.json = true,
            "--csv" => a.csv = true,
            "--fail" => a.fail = true,
            "--no-ltspice-lib" => a.ltspice_lib = false,
            o if o.starts_with("--") => {
                return Err(usage(crate::cli::unknown_option(o, HELP.flags())));
            }
            p if source.is_none() => source = Some(p.to_string()),
            p => a.specs.push(spec(p)?),
        }
    }
    a.source = source.ok_or_else(|| usage("no .raw file, deck or Touchstone file given"))?;
    if a.json && a.csv {
        return Err(usage("--json and --csv exclude each other"));
    }
    if a.goals.is_empty() {
        for (o, given) in [
            ("--from", a.from.is_some()),
            ("--to", a.to.is_some()),
            ("--fail", a.fail),
        ] {
            if given {
                return Err(usage(format!("{o} needs a --target")));
            }
        }
    }
    if let (Some(x), Some(y)) = (a.from, a.to)
        && x > y
    {
        return Err(usage("--from is above --to"));
    }
    let ratio = |s: &Spec| matches!(s, Spec::Ratio(..));
    if a.specs.iter().any(ratio) && !a.specs.iter().all(ratio) {
        return Err(usage(
            "V(..)/I(..) and impedances of ports need one call each (they come from different runs)",
        ));
    }
    Ok(Some(a))
}

// ---- curves ----

/// One impedance over frequency.
struct Curve {
    name: String,
    f: Vec<f64>,
    z: Vec<C64>,
    seen: Seen,
    /// Relative deviation of |Z| from the scatter of a file.
    noise: Vec<f64>,
    hidden: Vec<usize>,
}

struct Run {
    step: usize,
    label: Option<String>,
    network: Option<String>,
    curves: Vec<Curve>,
    notices: Vec<String>,
}

/// A file with a row at 0 Hz: points between it and the first frequency, on the curve the circuit
/// element uses ([`fs_sparam::below`]), 10 per decade over 6 decades. The impedance of a capacitor is no
/// straight line there. `None` without a row.
fn low_end(p: &NPort, notices: &mut Vec<String>) -> Result<Option<NPort>, String> {
    use fs_sparam::block::{Block, DOUBT, dc_value, quality};
    use fs_sparam::model::Dc;
    if p.f().first() != Some(&0.0) {
        return Ok(None);
    }
    // too few points for a curve
    let Ok(q) = quality(p) else { return Ok(None) };
    let e = |e: fs_sparam::Error| e.msg;
    let net = std::sync::Arc::new(p.clone());
    let dc = dc_value(p, &Dc::Data, &q, true).map_err(e)?;
    let b = Block::new(net, &dc).map_err(e)?;
    let (f1, m) = (p.f()[1], p.n() * p.n());
    let low = f1 * 1e-6;
    let (mut f, mut s) = (vec![0.0], p.at(0).to_vec());
    for k in (1..=60).rev() {
        f.push(f1 * fs_libm::pow(10.0, -0.1 * f64::from(k)));
        let at = s.len();
        s.resize(at + m, C64::new(0.0, 0.0));
        b.s(f[f.len() - 1], &mut s[at..]);
    }
    let (d, at) = b.doubt(low);
    if d.is_nan() || d > DOUBT {
        notices.push(format!(
            "WARNING: the file has no points between 0 Hz and {}, and its low end does not fix S \
             there: uncertain by about {d:.1e} near {}",
            hz(f1),
            hz(at)
        ));
    }
    f.extend(&p.f()[1..]);
    s.extend(&p.s()[m..]);
    NPort::new(f, p.z0().to_vec(), s).map(Some).map_err(e)
}

fn of_network(input: Input, specs: &[Spec], is_file: bool) -> Result<Run, String> {
    let p: &NPort = &input.net;
    let n = p.n();
    if !p.modes().is_empty() {
        return Err("mixed-mode data: a supply impedance needs single-ended ports".into());
    }
    let mut notices = Vec::new();
    let own: Vec<Spec> = (0..n).map(|i| Spec::Net(i, i)).collect();
    let kind = part_kind(p).filter(|_| is_file);
    if specs.is_empty()
        && let Some(k) = kind
    {
        notices.push(format!(
            "the file looks like one part measured in {}: Z11 is not the impedance of the part, \
             '{0}' is",
            k.word()
        ));
    }
    let specs = if specs.is_empty() { &own } else { specs };
    let scatter = p;
    let more = if is_file {
        low_end(p, &mut notices)?
    } else {
        None
    };
    let p = more.as_ref().unwrap_or(p);
    let zall: Vec<C64> = (0..p.f().len())
        .flat_map(|k| fs_sparam::convert::s_to_z(p.at(k), p.z0()))
        .collect();
    let column = |i: usize, j: usize| -> Vec<C64> {
        zall.chunks_exact(n * n).map(|z| z[i * n + j]).collect()
    };
    let sigma = if is_file {
        let w: Vec<f64> = (scatter.f().iter())
            .map(|f| std::f64::consts::TAU * f)
            .collect();
        noise_level(&w, scatter.s())
    } else {
        0.0
    };
    let rough = |z: &[C64], r: f64| -> Vec<f64> {
        if sigma > 0.0 {
            z.iter().map(|z| relative_noise(*z, r, sigma)).collect()
        } else {
            vec![]
        }
    };
    let mut curves = Vec::new();
    for s in specs {
        let (z, seen, noise, hidden) = match s {
            Spec::Net(i, j) => {
                if *i >= n || *j >= n {
                    return Err(format!("{}: the network has {n} port(s)", s.name()));
                }
                let z = column(*i, *j);
                if i == j {
                    let noise = rough(&z, p.z0()[*i]);
                    (z, Seen::Port, noise, vec![])
                } else {
                    // the resonances of a network show in the impedance of its ports
                    let mut hidden = Vec::new();
                    for k in [*i, *j] {
                        let own = column(k, k);
                        hidden.extend(hidden_pairs(p.f(), &own, &rough(&own, p.z0()[k])));
                    }
                    (z, Seen::Transfer, vec![], hidden)
                }
            }
            Spec::Part(k) => {
                if n != 2 {
                    return Err(format!(
                        "{}: a part in series or shunt needs a two-port, the network has {n} port(s)",
                        s.name()
                    ));
                }
                if let Some(is) = kind.filter(|is| is != k) {
                    notices.push(format!(
                        "WARNING: the file looks like a part measured in {}, not in {}: the \
                         impedance is wrong",
                        is.word(),
                        k.word()
                    ));
                }
                let z = part_z(p, *k).map_err(|e| e.msg)?;
                // |dZ| = 2 R/|S21|^2 |dS| or (R/2)/|1 - S21|^2 |dS|
                let r = p.z0()[0];
                let abs = |z: C64| fs_libm::hypot(z.re, z.im);
                let noise = if sigma > 0.0 {
                    (z.iter())
                        .map(|z| {
                            let m = abs(*z);
                            let d = match k {
                                PartKind::Series => abs(C64::new(z.re + 2.0 * r, z.im)),
                                PartKind::Shunt => abs(C64::new(2.0 * z.re + r, 2.0 * z.im)),
                            };
                            d * d / (2.0 * r * m) * sigma
                        })
                        .collect()
                } else {
                    vec![]
                };
                (z, Seen::Port, noise, vec![])
            }
            Spec::Ratio(..) => unreachable!("runs only"),
        };
        curves.push(Curve {
            name: s.name(),
            f: p.f().to_vec(),
            z,
            seen,
            noise,
            hidden,
        });
    }
    Ok(Run {
        step: input.step,
        label: input.label,
        network: input.network,
        curves,
        notices,
    })
}

fn column(p: &fs_out::Plot, sum: &Sum) -> Vec<C64> {
    let mut out = vec![C64::new(0.0, 0.0); p.npoints()];
    for &(i, w) in &sum.1 {
        match &p.cols[i] {
            fs_out::Column::Complex(v) => {
                for (o, v) in out.iter_mut().zip(v) {
                    *o = C64::new(o.re + w * v.re, o.im + w * v.im);
                }
            }
            fs_out::Column::Real(v) => out.iter_mut().zip(v).for_each(|(o, v)| o.re += w * v),
        }
    }
    out
}

/// The direction of the current and the kind of a voltage over a current: into a passive network
/// the resistance is never negative.
fn orient(name: &str, z: &mut [C64], notices: &mut Vec<String>) -> Seen {
    let sure = |z: &&C64| z.re.abs() > 0.01 * fs_libm::hypot(z.re, z.im);
    let minus = z.iter().filter(sure).filter(|z| z.re < 0.0).count();
    let plus = z.iter().filter(sure).filter(|z| z.re > 0.0).count();
    if minus > 0 && plus == 0 {
        for z in z.iter_mut() {
            *z = C64::new(-z.re, -z.im);
        }
        notices.push(format!(
            "{name}: the current flows out of the network, its sign is reversed"
        ));
    } else if minus > 0 {
        notices.push(format!(
            "{name}: the resistance is negative at {minus} of {} points: a transfer impedance or \
             an active network, so fewer rules find a peak between two points",
            z.len()
        ));
        return Seen::Transfer;
    }
    Seen::Port
}

fn of_ratios(a: &Args, err: &mut String) -> Result<Vec<Run>, Fail> {
    let path = Path::new(&a.source);
    let raw = if is_raw(path) {
        path.to_path_buf()
    } else {
        // `simulate` has written the message
        simulate(path, a.ltspice_lib, err).map_err(|c| (c, String::new()))?
    };
    let io = |e: &dyn std::fmt::Display| (4, format!("{}: {e}", raw.display()));
    let bytes = std::fs::read(&raw).map_err(|e| io(&e))?;
    let rf = fs_out::raw::read_raw(&bytes).map_err(|e| io(&e))?;
    let plots: Vec<&fs_out::Plot> = (rf.plots.iter())
        .filter(|p| p.kind == fs_out::AnalysisKind::Ac && p.npoints() > 0)
        .collect();
    let Some(first) = plots.first() else {
        return Err(io(&"no .ac sweep in the run"));
    };
    let find = |t: &str| {
        super::eye::resolve(&first.names, t).ok_or_else(|| {
            let names: Vec<&str> = first.names.iter().skip(1).map(String::as_str).collect();
            usage(format!(
                "no trace {t} in {} (traces: {})",
                raw.display(),
                names.join(" ")
            ))
        })
    };
    let mut sums = Vec::new();
    for s in &a.specs {
        let Spec::Ratio(v, i) = s else {
            unreachable!("checked by parse")
        };
        sums.push((s.name(), find(v)?, i.as_deref().map(&find).transpose()?));
    }
    let labels = crate::rawsel::labels_if_stepped(&raw, plots.len());
    let mut runs = Vec::new();
    for k in crate::rawsel::select_steps(a.steps.as_deref(), plots.len()).map_err(usage)? {
        let p = plots[k];
        let x: Vec<f64> = match p.axis.map(|i| &p.cols[i]) {
            Some(fs_out::Column::Complex(v)) => v.iter().map(|z| z.re).collect(),
            Some(fs_out::Column::Real(v)) => v.clone(),
            None => return Err(io(&"the .ac run has no frequency axis")),
        };
        // a list of frequencies may come in any order
        let mut order: Vec<usize> = (0..x.len()).collect();
        order.sort_by(|a, b| x[*a].total_cmp(&x[*b]));
        order.dedup_by(|b, a| x[*a] == x[*b]);
        let mut notices = Vec::new();
        let mut curves = Vec::new();
        for (name, v, i) in &sums {
            let v = column(p, v);
            let mut z: Vec<C64> = match i {
                Some(i) => {
                    let i = column(p, i);
                    order.iter().map(|&k| over(v[k], i[k])).collect()
                }
                None => {
                    notices.push(format!(
                        "{name}: taken as an impedance, which needs a source of 1 A (AC 1)"
                    ));
                    order.iter().map(|&k| v[k]).collect()
                }
            };
            let seen = orient(name, &mut z, &mut notices);
            curves.push(Curve {
                name: name.clone(),
                f: order.iter().map(|&k| x[k]).collect(),
                z,
                seen,
                noise: vec![],
                hidden: vec![],
            });
        }
        runs.push(Run {
            step: k + 1,
            label: labels.as_ref().map(|l| l[k].clone()),
            network: None,
            curves,
            notices,
        });
    }
    Ok(runs)
}

fn runs(a: &Args, err: &mut String) -> Result<Vec<Run>, Fail> {
    if a.specs.iter().any(|s| matches!(s, Spec::Ratio(..))) {
        return of_ratios(a, err);
    }
    let l = load_networks(&a.source, None, a.ltspice_lib, err).map_err(|(c, m)| {
        let more = if m.contains("no S-parameters") {
            "; without ports name a voltage and a current, e.g. V(vdd)/I(I1)"
        } else {
            ""
        };
        (c, format!("{m}{more}"))
    })?;
    let mut nets = l.nets;
    if let Some(s) = &a.steps {
        let runs = nets.iter().map(|n| n.step).max().unwrap_or(0);
        let keep = crate::rawsel::select_steps(Some(s), runs).map_err(usage)?;
        nets.retain(|n| keep.contains(&(n.step - 1)));
    }
    (nets.into_iter())
        .map(|n| of_network(n, &a.specs, l.is_file).map_err(usage))
        .collect()
}

// ---- report ----

struct Done<'a> {
    curve: Curve,
    goal: Option<&'a Goal>,
    report: Report,
    /// Why the verdict is open.
    reasons: Vec<String>,
}

struct RunDone<'a> {
    step: usize,
    label: Option<String>,
    network: Option<String>,
    curves: Vec<Done<'a>>,
    notices: Vec<String>,
}

impl Done<'_> {
    fn ok(&self) -> bool {
        (self.report.check.as_ref()).is_none_or(|c| c.verdict == Verdict::Pass)
    }
}

/// At most five significant digits, without trailing zeros.
fn digits(x: f64) -> String {
    let a = x.abs();
    let n = match a {
        a if a >= 1e3 => 1,
        a if a >= 1e2 => 2,
        a if a >= 10.0 => 3,
        _ => 4,
    };
    let s = format!("{x:.n$}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn ohm(z: f64) -> String {
    let (k, u) = match z {
        z if !z.is_finite() => return "infinite".into(),
        z if z >= 1e6 => (1e-6, "Mohm"),
        z if z >= 1e3 => (1e-3, "kohm"),
        z if z >= 1.0 || z == 0.0 => (1.0, "ohm"),
        z if z >= 1e-3 => (1e3, "mohm"),
        _ => (1e6, "uohm"),
    };
    format!("{} {u}", digits(z * k))
}

fn finish<'a>(c: Curve, a: &'a Args, notices: &mut Vec<String>) -> Result<Done<'a>, String> {
    let goal = (a.goals.iter())
        .find(|g| {
            g.name
                .as_ref()
                .is_some_and(|n| n.eq_ignore_ascii_case(&c.name))
        })
        .or_else(|| a.goals.iter().find(|g| g.name.is_none()));
    let target = goal.map(|g| (&g.target, (a.from, a.to)));
    let report = examine(&c.f, &c.z, c.seen, &c.noise, &c.hidden, target)
        .map_err(|e| format!("{}: {}", c.name, e.msg))?;
    let mut reasons = Vec::new();
    if let Some(k) = &report.check {
        let (lo, hi) = (c.f[0], c.f[c.f.len() - 1]);
        if k.covered != Some(k.range) {
            reasons.push(format!(
                "the target goes from {} to {}, the data only from {} to {}",
                hz(k.range.0),
                hz(k.range.1),
                hz(lo),
                hz(hi)
            ));
        }
        if k.undefined > 0 {
            reasons.push(format!(
                "Z does not exist at {} point(s) in the range",
                k.undefined
            ));
        }
        for (x, y) in k.gaps.iter().take(3) {
            let part = if x == y {
                format!("at {}", hz(*x))
            } else {
                format!("from {} to {}", hz(*x), hz(*y))
            };
            reasons.push(format!(
                "Z is not known {part}: it does not exist at a point beside or in that part"
            ));
        }
        if k.gaps.len() > 3 {
            reasons.push(format!(
                "{} more parts of the range where Z is not known",
                k.gaps.len() - 3
            ));
        }
        for p in &report.peaks {
            let (f, z) = p.top();
            let shown = |t: f64| p.point.is_some_and(|q| q.1 > t);
            if let Some(t) = p.target.filter(|t| p.may_exceed() && !shown(*t)) {
                let near = if z > t {
                    String::new()
                } else {
                    format!(", too close to the target of {} for an estimate", ohm(t))
                };
                let q = p.q.unwrap_or(1.0);
                let seen = p.point.map_or("no point is near its top".into(), |p| {
                    format!("the points reach {}", ohm(p.1))
                });
                reasons.push(format!(
                    "a peak of about {} at {} between two points ({seen}){near}: about {:.0} points \
                     per decade are needed there",
                    ohm(z),
                    hz(f),
                    points_per_decade(q)
                ));
            }
        }
        for (x, y) in report.hidden.iter().take(3) {
            reasons.push(format!(
                "there is or may be a resonance between the points {} and {}, its height cannot be \
                 estimated: more points are needed there",
                hz(*x),
                hz(*y)
            ));
        }
        if report.hidden.len() > 3 {
            reasons.push(format!(
                "{} more pairs of points with a possible resonance between them",
                report.hidden.len() - 3
            ));
        }
        if let Some(m) = &k.margin {
            let at = c.f.iter().position(|f| *f == m.f);
            if let Some(n) = at.and_then(|i| c.noise.get(i)).filter(|n| **n > 0.1) {
                notices.push(format!(
                    "{}: the scatter of the file makes |Z| uncertain by about {:.0} % at {}",
                    c.name,
                    n * 100.0,
                    hz(m.f)
                ));
            }
        }
        if a.from.is_none() && a.to.is_none() && goal.is_some_and(|g| g.target.range().is_none()) {
            notices.push(format!(
                "{}: a flat target without --from and --to is checked over the range of the data, \
                 {} to {}",
                c.name,
                hz(lo),
                hz(hi)
            ));
        }
    } else {
        for (x, y) in &report.hidden {
            notices.push(format!(
                "{}: there is or may be a resonance between the points {} and {}",
                c.name,
                hz(*x),
                hz(*y)
            ));
        }
    }
    Ok(Done {
        curve: c,
        goal,
        report,
        reasons,
    })
}

fn describe(g: &Goal, k: &Check) -> String {
    let range = format!("{} to {}", hz(k.range.0), hz(k.range.1));
    match (g.target.points(), &g.formula) {
        ([p], Some(t)) => format!("{t} = {}, {range}", ohm(p.1)),
        ([p], None) => format!("{}, {range}", ohm(p.1)),
        (p, _) => {
            let p: Vec<String> = (p.iter())
                .map(|p| format!("{} {}", hz(p.0), ohm(p.1)))
                .collect();
            format!("{} ({range})", p.join(", "))
        }
    }
}

/// The smallest margin of the points and of the peaks between them, and that peak.
fn least(r: &Report) -> Option<(Margin, Option<&Peak>)> {
    let mut least = (r.check.as_ref()?.margin?, None);
    for p in r.peaks.iter().filter(|p| p.between.is_some()) {
        let ((f, z), Some(target)) = (p.top(), p.target) else {
            continue;
        };
        let m = Margin { f, z, target };
        if m.factor() < least.0.factor() {
            least = (m, Some(p));
        }
    }
    Some(least)
}

/// How far a height between two points can be trusted.
fn estimate(p: &Peak) -> &'static str {
    match (p.between, p.point) {
        (None, _) => "",
        // the points show it: the estimate only sharpens the numbers
        (Some(z), Some(x)) if x.1 * 1.1 > z.1 => " (fitted)",
        _ => " (estimated, between two points)",
    }
}

fn db(m: &Margin) -> String {
    format!("{:.2} dB", m.db())
}

/// Peaks printed as text; `--json` has all.
const SHOWN: usize = 8;

fn text(r: &RunDone, several: bool, out: &mut String) {
    if several {
        let step = r.label.clone().unwrap_or_else(|| format!("run {}", r.step));
        let net = (r.network.as_ref()).map_or(String::new(), |n| format!(" {n}"));
        let _ = writeln!(out, ".step {step}{net}");
    }
    for d in &r.curves {
        let (c, rep) = (&d.curve, &d.report);
        match (&rep.check, d.goal) {
            (Some(k), Some(g)) => {
                let _ = writeln!(out, "{}: {}", c.name, k.verdict.word().to_uppercase());
                let _ = writeln!(out, "  target: {}", describe(g, k));
                if let Some((m, peak)) = &least(rep) {
                    let _ = writeln!(
                        out,
                        "  smallest margin: {} (factor {}) at {}: |Z| {}, target {}{}",
                        db(m),
                        digits(m.factor()),
                        hz(m.f),
                        ohm(m.z),
                        ohm(m.target),
                        peak.map_or("", estimate)
                    );
                }
                for b in &k.bands {
                    let _ = writeln!(
                        out,
                        "  above the target: {} to {}, worst {} at {} ({} over)",
                        hz(b.from),
                        hz(b.to),
                        ohm(b.worst.z),
                        hz(b.worst.f),
                        format_args!("{:.2} dB", -b.worst.db())
                    );
                }
                for x in &d.reasons {
                    let _ = writeln!(out, "  open: {x}");
                }
            }
            _ => {
                let _ = writeln!(out, "{}:", c.name);
            }
        }
        let _ = match rep.dc {
            AtDc::Row(z) => writeln!(out, "  |Z| at 0 Hz: {}", ohm(z)),
            AtDc::LowEnd(z) => writeln!(
                out,
                "  |Z| at 0 Hz: about {} (resistance at {})",
                ohm(z),
                hz(c.f[0])
            ),
            AtDc::Unknown => writeln!(
                out,
                "  |Z| at 0 Hz: not known (no resistance yet at {})",
                hz(c.f[0])
            ),
        };
        if rep.peaks.is_empty() {
            let _ = writeln!(out, "  peaks: none");
        }
        for p in rep.peaks.iter().take(SHOWN) {
            let (f, z) = p.top();
            let mut l = format!("  peak: {} at {}", ohm(z), hz(f));
            if let Some(q) = p.q {
                let _ = write!(l, ", Q {}, width {}", digits(q), hz(f / q));
            }
            if let Some(t) = p.target {
                let m = Margin { f, z, target: t };
                let _ = write!(l, ", margin {}", db(&m));
            } else if rep.check.is_some() {
                l.push_str(", outside the checked range");
            }
            l.push_str(estimate(p));
            let _ = writeln!(out, "{l}");
        }
        if rep.peaks.len() > SHOWN {
            let _ = writeln!(out, "  ... {} more peaks", rep.peaks.len() - SHOWN);
        }
    }
}

fn margin_obj(m: &Margin) -> Obj {
    Obj::new()
        .num("f", m.f)
        .num("ohm", m.z)
        .num("target_ohm", m.target)
        .num("factor", m.factor())
        .num("db", m.db())
}

fn pair(p: (f64, f64)) -> String {
    arr([jnum(p.0), jnum(p.1)])
}

fn peak_json(p: &Peak) -> String {
    let (f, z) = p.top();
    let m = p.target.map(|target| Margin { f, z, target });
    Obj::new()
        .num("f", f)
        .num("ohm", z)
        .bool("between_points", p.between.is_some())
        .raw("point", p.point.map_or("null".into(), pair))
        .opt("q", p.q)
        .opt("width_hz", p.q.map(|q| f / q))
        .opt("target_ohm", p.target)
        .opt("margin_db", m.map(|m| m.db()))
        .finish()
}

fn band_json(b: &Band) -> String {
    Obj::new()
        .num("from", b.from)
        .num("to", b.to)
        .raw("worst", margin_obj(&b.worst).finish())
        .finish()
}

/// Columns over frequency: |Z|, phase and with a target its value and the margin (NaN outside the
/// checked range).
fn columns(d: &Done) -> Vec<(&'static str, Vec<f64>)> {
    let c = &d.curve;
    let m: Vec<f64> = c.z.iter().map(|z| fs_libm::hypot(z.re, z.im)).collect();
    let deg = |z: &C64| fs_libm::atan2(z.im, z.re) * (180.0 / std::f64::consts::PI);
    let mut t = vec![
        ("ohm", m.clone()),
        ("deg", c.z.iter().map(deg).collect::<Vec<f64>>()),
    ];
    if let (Some(k), Some(g)) = (&d.report.check, d.goal) {
        let (lo, hi) = k.covered.unwrap_or((f64::NAN, f64::NAN));
        let limit: Vec<f64> = (c.f.iter())
            .map(|f| {
                if *f >= lo && *f <= hi {
                    g.target.at(*f)
                } else {
                    f64::NAN
                }
            })
            .collect();
        let margin = (c.f.iter().zip(&m).zip(&limit))
            .map(|((f, z), t)| {
                let m = Margin {
                    f: *f,
                    z: *z,
                    target: *t,
                };
                m.db()
            })
            .collect();
        t.push(("target_ohm", limit));
        t.push(("margin_db", margin));
    }
    t
}

fn curve_json(d: &Done) -> String {
    let r = &d.report;
    let (dc, from) = match r.dc {
        AtDc::Row(z) => (Some(z), "row"),
        AtDc::LowEnd(z) => (Some(z), "low_end"),
        AtDc::Unknown => (None, "unknown"),
    };
    let mut o = Obj::new().str("name", &d.curve.name);
    if let (Some(k), Some(g)) = (&r.check, d.goal) {
        o = o
            .str("verdict", k.verdict.word())
            .raw(
                "target",
                Obj::new()
                    .raw(
                        "points",
                        arr(g.target.points().iter().map(|p| {
                            if g.target.range().is_some() {
                                pair(*p)
                            } else {
                                arr(["null".to_string(), jnum(p.1)])
                            }
                        })),
                    )
                    .opt_str("formula", g.formula.as_deref())
                    .raw("range", pair(k.range))
                    .raw("covered", k.covered.map_or("null".into(), pair))
                    .finish(),
            )
            .raw(
                "margin",
                least(r).map_or("null".into(), |(m, p)| {
                    margin_obj(&m).bool("between_points", p.is_some()).finish()
                }),
            )
            .raw("above", arr(k.bands.iter().map(band_json)))
            .raw("open", arr(d.reasons.iter().map(|s| jstr(s))));
    }
    let nums = |v: &[f64]| arr(v.iter().map(|x| jnum(*x)));
    let mut data = Obj::new().raw("f_hz", nums(&d.curve.f));
    for (n, v) in columns(d) {
        data = data.raw(n, nums(&v));
    }
    o.raw("peaks", arr(r.peaks.iter().map(peak_json)))
        .raw("hidden", arr(r.hidden.iter().map(|p| pair(*p))))
        .raw("dc", Obj::new().opt("ohm", dc).str("from", from).finish())
        .raw("data", data.finish())
        .finish()
}

fn json(a: &Args, runs: &[RunDone], out: &mut String) {
    let run = |r: &RunDone| {
        Obj::new()
            .int("step", r.step)
            .opt_str("label", r.label.as_deref())
            .opt_str("network", r.network.as_deref())
            .str("status", "ok")
            .raw("impedances", arr(r.curves.iter().map(curve_json)))
            .raw("notices", arr(r.notices.iter().map(|n| jstr(n))))
            .finish()
    };
    let doc = Obj::new()
        .str("format", fs_analysis::FORMAT)
        .str("kind", "impedance")
        .str("source", &a.source)
        .raw(
            "options",
            Obj::new().opt("from", a.from).opt("to", a.to).finish(),
        )
        .raw("runs", arr(runs.iter().map(run)))
        .raw(
            "summary",
            Obj::new()
                .int("runs", runs.len())
                .bool("all_ok", all_ok(runs))
                .finish(),
        )
        .finish();
    out.push_str(&doc);
    out.push('\n');
}

fn all_ok(runs: &[RunDone]) -> bool {
    runs.iter().all(|r| r.curves.iter().all(Done::ok))
}

fn csv(runs: &[RunDone], out: &mut String) -> Result<(), String> {
    let head = |r: &RunDone| -> Vec<String> {
        (r.curves.iter())
            .flat_map(|d| {
                let name = &d.curve.name;
                let quote = name.contains(',');
                columns(d).into_iter().map(move |c| {
                    if quote {
                        format!("\"{name}_{}\"", c.0)
                    } else {
                        format!("{name}_{}", c.0)
                    }
                })
            })
            .collect()
    };
    let names = head(&runs[0]);
    if runs.iter().any(|r| head(r) != names) {
        return Err("--csv: the networks have different columns; name one, e.g. run.raw:v1".into());
    }
    let several = runs.len() > 1;
    if several {
        out.push_str("step,network,");
    }
    let _ = writeln!(out, "f_hz,{}", names.join(","));
    for r in runs {
        let t: Vec<Vec<f64>> = (r.curves.iter())
            .flat_map(|d| columns(d).into_iter().map(|c| c.1))
            .collect();
        for (k, f) in r.curves[0].curve.f.iter().enumerate() {
            if several {
                let _ = write!(
                    out,
                    "{},{},",
                    r.step,
                    r.network.as_deref().unwrap_or_default()
                );
            }
            let _ = write!(out, "{f:?}");
            for v in &t {
                let _ = write!(out, ",{:?}", v[k]);
            }
            out.push('\n');
        }
    }
    Ok(())
}

fn go(a: &Args, out: &mut String, err: &mut String) -> Result<i32, Fail> {
    let mut done = Vec::new();
    for r in runs(a, err)? {
        let mut notices = r.notices;
        let curves = (r.curves.into_iter())
            .map(|c| finish(c, a, &mut notices).map_err(usage))
            .collect::<Result<Vec<_>, Fail>>()?;
        done.push(RunDone {
            step: r.step,
            label: r.label,
            network: r.network,
            curves,
            notices,
        });
    }
    // a target for an impedance that is not looked at would be lost silently
    for g in &a.goals {
        if let Some(n) = &g.name {
            let has = |r: &RunDone| (r.curves.iter()).any(|d| d.curve.name.eq_ignore_ascii_case(n));
            if !done.iter().any(has) {
                return Err(usage(format!("--target {n}=..: {n} is not analysed")));
            }
        }
    }
    let several = done.len() > 1;
    if a.json {
        json(a, &done, out);
    } else if a.csv {
        csv(&done, out).map_err(usage)?;
    } else {
        for r in &done {
            text(r, several, out);
        }
    }
    for r in &done {
        for n in &r.notices {
            let _ = if several {
                writeln!(err, "fastspice analyze: run {}: {n}", r.step)
            } else {
                writeln!(err, "fastspice analyze: {n}")
            };
        }
    }
    Ok(if a.fail && !all_ok(&done) {
        EXIT_NEGATIVE
    } else {
        0
    })
}

/// `fastspice analyze impedance ARGS` (the arguments after `impedance`), outputs as strings.
pub fn run(args: &[String], out: &mut String, err: &mut String) -> i32 {
    let a = match parse(args) {
        Ok(Some(a)) => a,
        Ok(None) => {
            out.push_str(&HELP.render(crate::cli::help_width()));
            return 0;
        }
        Err((code, m)) => {
            err.push_str(&usage_error("analyze impedance", &m));
            return code;
        }
    };
    match go(&a, out, err) {
        Ok(c) => c,
        Err((code, m)) => {
            if !m.is_empty() {
                let _ = writeln!(err, "fastspice analyze: {m}");
            }
            code
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn arguments() {
        let x = parse(&a(
            "b.s3p Z11 z21 Z10_2 --target vdd=0.9,ripple=3%,step=10 --target \
             z21=10k:5m,1meg:5m,100meg:0.5 --to 50meg --fail",
        ))
        .unwrap()
        .unwrap();
        assert_eq!(x.specs, [Spec::Net(0, 0), Spec::Net(1, 0), Spec::Net(9, 1)]);
        assert_eq!(x.specs[2].name(), "Z10_2");
        assert!((x.goals[0].target.at(1e6) - 2.7e-3).abs() < 1e-15);
        assert_eq!(x.goals[1].name.as_deref(), Some("Z21"));
        assert_eq!(x.goals[1].target.range(), Some((1e4, 1e8)));
        let x = parse(&a("b.raw V(a,b)/I(I1) v(c) --target V(c)=1"))
            .unwrap()
            .unwrap();
        assert_eq!(
            x.specs[0],
            Spec::Ratio("V(a,b)".into(), Some("I(I1)".into()))
        );
        assert_eq!(x.specs[1], Spec::Ratio("v(c)".into(), None));
        for (bad, says) in [
            ("", "no .raw file"),
            ("a.raw Z1", "need Z11"),
            ("a.raw I(R1)", "need Z11"),
            ("a.raw Z11 V(a)/I(b)", "one call each"),
            ("a.raw --target 0", "ohm > 0"),
            ("a.raw --target 1k:1", "two points"),
            ("a.raw --target 1k:1,2k", "need OHM"),
            ("a.raw --target 2k:1,1k:1", "must rise"),
            ("a.raw --target vdd=1,ripple=3%", "need OHM"),
            ("a.raw --target vdd=1,ripple=3,step=1", "0 and 100 %"),
            ("a.raw --target 1 --target 2", "two targets for all"),
            ("a.raw --from 1", "needs a --target"),
            ("a.raw --fail", "needs a --target"),
            ("a.raw --target 1 --from 2 --to 1", "above"),
            ("a.raw --json --csv", "exclude"),
            ("a.raw --steps 0", "1-based"),
            ("a.raw --traget 1", "did you mean '--target'"),
        ] {
            let e = parse(&a(bad)).unwrap_err();
            assert!(e.0 == 2 && e.1.contains(says), "{bad}: {}", e.1);
        }
        for f in super::super::table_flag_args(&HELP) {
            let mut v = a("x.raw");
            v.extend(f.iter().cloned());
            assert!(!super::super::is_unknown_option(&parse(&v)), "{f:?}");
        }
    }

    #[test]
    fn numbers_as_text() {
        assert_eq!(ohm(2.7e-3), "2.7 mohm");
        assert_eq!(ohm(12.3456789), "12.346 ohm");
        assert_eq!(ohm(4.5e-7), "0.45 uohm");
        assert_eq!(ohm(1234.0), "1.234 kohm");
        assert_eq!(ohm(f64::INFINITY), "infinite");
        assert_eq!(digits(100.0), "100");
        assert_eq!(digits(0.0), "0");
    }
}
