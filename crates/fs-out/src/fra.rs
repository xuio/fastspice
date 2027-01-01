//! `.fra` outputs (tier F1): per `@` device the DFT gain over the analysis windows of its
//! schedule (fs-spec `fra`), the `<deck>.fra_<n>.raw` file and LTspice's log lines.
//!
//! With `.step` every point is analysed on its own ([`FraRun`], as a separate run would
//! be); one raw per device then holds the points' rows back to back (`stepped` flag) and the log
//! lists the margins in LTspice's `PhaseMargin_<n>` / `GainMargin_<n>` tables ([`step_tables`]).
//!
//! Deviations from LTspice 17.2.4 (documented): the analysis reads the
//! transient as written, so a window before `Tstart` is skipped with LTspice's "Insufficient
//! number of time points" message (LTspice analyses it from internal data); LTspice's biased
//! first (highest-frequency) point is not reproduced.

use fs_ir::FraDev;
use fs_spec::fra::{Margins, Schedule, cdiv, dft_avg, margins};

use crate::fmt::g6;
use crate::plot::{C64, Column, Plot};
use crate::raw::{RawHeader, write_raw};

/// One analysed point: (frequency, gain or impedance, stimulus pp, intnode gain).
pub type FraPoint = (f64, (f64, f64), f64, Option<(f64, f64)>);

/// One device's analysed points (ascending frequency) in one run or `.step` point.
#[derive(Clone, Debug, PartialEq)]
pub struct FraOut {
    pub points: Vec<FraPoint>,
    /// The loop margins (gain mode of an enabled device, else none).
    pub margins: Option<Margins>,
    /// End of the device's schedule, NaN when it is disabled.
    pub end: f64,
    /// The points that are not to be trusted: frequency and what the window holds beside
    /// the tone, relative to the tone, above [`FRA_DOUBT`].
    pub doubt: Vec<(f64, f64)>,
}

/// A point gets a WARNING when the input or the output holds more than this share of its
/// tone at a frequency next to it ([`fs_spec::fra::Segment::beside`]).
const FRA_DOUBT: f64 = 0.1;

impl Default for FraOut {
    fn default() -> Self {
        FraOut {
            points: Vec::new(),
            margins: None,
            end: f64::NAN,
            doubt: Vec::new(),
        }
    }
}

/// The `.fra` result of one run or `.step` point: `outs[i]` belongs to the circuit's `fras[i]`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FraRun {
    pub outs: Vec<FraOut>,
    /// "Insufficient number of time points" lines (skipped frequencies).
    pub skipped: Vec<String>,
}

impl FraRun {
    /// The numbers of [`FraRun::outs`] as a flat list (process protocols; [`FraRun::decode`]).
    pub fn encode(&self) -> Vec<f64> {
        let mut v = vec![self.outs.len() as f64];
        for o in &self.outs {
            v.extend([o.points.len() as f64, o.end]);
            match o.margins {
                None => v.push(0.0),
                Some(Margins::NoCrossover) => v.push(1.0),
                Some(Margins::Found { f0db, pm, gm: None }) => v.extend([2.0, f0db, pm]),
                Some(Margins::Found {
                    f0db,
                    pm,
                    gm: Some((db, f)),
                }) => v.extend([3.0, f0db, pm, db, f]),
            }
            for &(f, g, pp, gi) in &o.points {
                v.extend([f, g.0, g.1, pp]);
                match gi {
                    None => v.push(0.0),
                    Some(z) => v.extend([1.0, z.0, z.1]),
                }
            }
            v.push(o.doubt.len() as f64);
            v.extend(o.doubt.iter().flat_map(|d| [d.0, d.1]));
        }
        v
    }

    /// [`FraRun::encode`]'s inverse; `None` for a malformed list.
    pub fn decode(v: &[f64], skipped: Vec<String>) -> Option<FraRun> {
        let mut it = v.iter().copied();
        let mut outs = Vec::new();
        for _ in 0..it.next()? as usize {
            let n = it.next()? as usize;
            let end = it.next()?;
            let margins = match it.next()? as u32 {
                0 => None,
                1 => Some(Margins::NoCrossover),
                k @ (2 | 3) => Some(Margins::Found {
                    f0db: it.next()?,
                    pm: it.next()?,
                    gm: if k == 3 {
                        Some((it.next()?, it.next()?))
                    } else {
                        None
                    },
                }),
                _ => return None,
            };
            let mut points = Vec::new();
            for _ in 0..n {
                let (f, g, pp) = (it.next()?, (it.next()?, it.next()?), it.next()?);
                let gi = if it.next()? != 0.0 {
                    Some((it.next()?, it.next()?))
                } else {
                    None
                };
                points.push((f, g, pp, gi));
            }
            let doubt = (0..it.next()? as usize)
                .map(|_| Some((it.next()?, it.next()?)))
                .collect::<Option<_>>()?;
            outs.push(FraOut {
                points,
                margins,
                end,
                doubt,
            });
        }
        it.next().is_none().then_some(FraRun { outs, skipped })
    }

    /// The enabled devices (indices) in completion order: by the end of their schedule, then in
    /// card order (probe c_two).
    fn completion_order(&self) -> Vec<usize> {
        let mut o: Vec<usize> = (0..self.outs.len())
            .filter(|&k| !self.outs[k].end.is_nan())
            .collect();
        o.sort_by(|&a, &b| {
            self.outs[a]
                .end
                .total_cmp(&self.outs[b].end)
                .then(a.cmp(&b))
        });
        o
    }

    /// The lines LTspice prints after an unstepped run: the skipped frequencies, then one
    /// margin line per gain-mode device in completion order.
    pub fn tail_lines(&self, devs: &[FraDev]) -> Vec<String> {
        let mut v = self.skipped.clone();
        for k in self.completion_order() {
            if let (Some(m), Some(d)) = (self.outs[k].margins, devs.get(k)) {
                v.push(margin_line(&d.name, m));
            }
        }
        v
    }
}

/// The segment lines LTspice prints before the run (`FRA @1 - Simultaneous frequencies ...`).
pub fn head_lines(devs: &[FraDev]) -> Vec<String> {
    let mut out = Vec::new();
    for d in devs.iter().filter(|d| d.enabled) {
        let Ok(s) = Schedule::decode(&d.schedule) else {
            continue;
        };
        for seg in &s.segs {
            let fs: Vec<String> = seg.tones.iter().map(|t| g6(t.freq)).collect();
            out.push(format!(
                "FRA @{} - Simultaneous frequencies [{}] Hz applied from time {} to {} sec",
                d.name,
                fs.join(", "),
                g6(seg.t0),
                g6(seg.t1)
            ));
        }
    }
    out
}

/// Analyse every device on the transient plot (`t0` = the plot axis offset, `.tran` Tstart).
pub fn analyze(devs: &[FraDev], plot: Option<&Plot>, t0: f64) -> FraRun {
    let mut outs = Vec::new();
    let mut skipped = Vec::new();
    let time: Option<Vec<f64>> = plot.and_then(|p| match p.column("time") {
        Some(Column::Real(v)) => Some(v.iter().map(|t| t + t0).collect()),
        _ => None,
    });
    let node = |n: &str| -> Option<Vec<f64>> {
        let p = plot?;
        if n == "0" {
            return Some(vec![0.0; p.npoints()]);
        }
        match p.column(&format!("v({n})")) {
            Some(Column::Real(v)) => Some(v.clone()),
            _ => None,
        }
    };
    for d in devs {
        let mut o = FraOut::default();
        let sched = Schedule::decode(&d.schedule).ok().filter(|_| d.enabled);
        let (Some(s), Some(t)) = (sched, time.as_ref()) else {
            outs.push(o);
            continue;
        };
        let rel = |v: Option<Vec<f64>>| -> Option<Vec<f64>> {
            let v = v?;
            match d.refnode.as_deref() {
                Some(r) => {
                    let r = node(r)?;
                    Some(v.iter().zip(&r).map(|(a, b)| a - b).collect())
                }
                None => Some(v),
            }
        };
        let (vo, vi) = (rel(node(&d.out)), rel(node(&d.inp)));
        let vint = d.intnode.as_deref().and_then(|n| rel(node(n)));
        // zm: the stimulus current as the source drives it, at the same points
        let istim: Vec<f64> = if d.zm {
            t.iter().map(|&x| s.value(x)).collect()
        } else {
            Vec::new()
        };
        for seg in &s.segs {
            let (a, b) = seg.window();
            // Averaged over the switching period where the settling time has room for it
            let l = if a - s.tsw >= fs_spec::fmax(seg.t0, t[0]) {
                s.tsw
            } else {
                0.0
            };
            let ft = |v: &[f64], f: f64| dft_avg(t, v, f, a, b, l);
            for tn in &seg.tones {
                let f = tn.freq;
                // the largest part beside the tone, relative to it
                let beside = |v: &[f64], x: (f64, f64)| {
                    let of = |z: (f64, f64)| fs_libm::hypot(z.0, z.1);
                    (seg.beside(tn).into_iter())
                        .filter_map(|g| ft(v, g))
                        .fold(0.0, |m, z| fs_spec::fmax(m, of(z) / of(x)))
                };
                let est = (|| {
                    let (vo, vi) = (vo.as_ref()?, vi.as_ref()?);
                    if d.zm {
                        let v: Vec<f64> = vo.iter().zip(vi).map(|(x, y)| x - y).collect();
                        let xv = ft(&v, f)?;
                        let xi = ft(&istim, f)?;
                        Some((cdiv(xv, xi), None, beside(&v, xv)))
                    } else {
                        let xo = ft(vo, f)?;
                        let xi = ft(vi, f)?;
                        let gi = match vint.as_ref() {
                            Some(w) => Some(cdiv(ft(w, f)?, xi)),
                            None => None,
                        };
                        let q = fs_spec::fmax(beside(vo, xo), beside(vi, xi));
                        Some((cdiv(xo, xi), gi, q))
                    }
                })();
                match est {
                    Some((g, gi, q)) if a >= t[0] => {
                        o.points.push((f, g, tn.pp, gi));
                        if q > FRA_DOUBT {
                            o.doubt.push((f, q));
                        }
                    }
                    _ => skipped.push(format!(
                        "FRA Instance @{}: Insufficient number of time points for {} Hz; \
                         skipping analysis of this frequency.",
                        d.name,
                        g6(f)
                    )),
                }
            }
        }
        o.points.sort_by(|x, y| x.0.total_cmp(&y.0));
        o.doubt.sort_by(|x, y| x.0.total_cmp(&y.0));
        if !d.zm {
            let pts: Vec<(f64, (f64, f64))> = o.points.iter().map(|p| (p.0, p.1)).collect();
            o.margins = Some(margins(&pts));
        }
        o.end = s.end();
        outs.push(o);
    }
    FraRun { outs, skipped }
}

/// The columns [`analyze`] reads of a transient with these (LTspice style) column names.
pub fn columns_read(devs: &[FraDev], columns: &[String]) -> Vec<bool> {
    let want: Vec<String> = devs
        .iter()
        .filter(|d| d.enabled)
        .flat_map(|d| {
            [
                Some(d.out.as_str()),
                Some(d.inp.as_str()),
                d.refnode.as_deref(),
                d.intnode.as_deref(),
            ]
        })
        .flatten()
        .map(|n| format!("v({n})"))
        .collect();
    columns
        .iter()
        .map(|c| want.contains(&c.to_lowercase()))
        .collect()
}

/// The devices of a stepped run by name, in first-seen order: per device its card and, per
/// `.step` point, its result (`None`: the point has no such device).
fn by_device<'a>(
    steps: &[(&'a [FraDev], &'a FraRun)],
) -> Vec<(&'a FraDev, Vec<Option<&'a FraOut>>)> {
    let mut v: Vec<(&FraDev, Vec<Option<&FraOut>>)> = Vec::new();
    for (k, (devs, run)) in steps.iter().enumerate() {
        for (d, o) in devs.iter().zip(&run.outs) {
            let i = match v.iter().position(|e| e.0.name == d.name) {
                Some(i) => i,
                None => {
                    v.push((d, vec![None; steps.len()]));
                    v.len() - 1
                }
            };
            v[i].1[k] = Some(o);
        }
    }
    v
}

/// LTspice's margin tables of a stepped run, one text block each (its line ends): per
/// gain-mode device, in completion order of the last point that has it enabled,
/// `Measurement: PhaseMargin_<n>` and `Measurement: GainMargin_<n>` with a row per `.step` point
/// (`inf` without a crossing; no row where the device is disabled). `digits`: `.options
/// measdgt`. Fixtures `tests/fixtures/ltspice/fra/fra_st_*.log`.
pub fn step_tables(steps: &[(&[FraDev], &FraRun)], digits: usize) -> Vec<String> {
    let mut devs: Vec<_> = by_device(steps)
        .into_iter()
        .filter(|(_, o)| o.iter().flatten().any(|o| o.margins.is_some()))
        .collect();
    let end = |o: &[Option<&FraOut>]| {
        o.iter()
            .rev()
            .flatten()
            .map(|o| o.end)
            .find(|e| !e.is_nan())
            .unwrap_or(f64::NAN)
    };
    devs.sort_by(|a, b| end(&a.1).total_cmp(&end(&b.1)));
    let g = |x: f64| crate::fmt::c_g(x, digits);
    let mut out = Vec::new();
    for (d, o) in &devs {
        let rows: Vec<(usize, Margins)> = o
            .iter()
            .enumerate()
            .filter_map(|(k, o)| Some((k + 1, (*o)?.margins?)))
            .collect();
        for (what, unit) in [("PhaseMargin", "\u{b0}"), ("GainMargin", "dB")] {
            let mut s = format!("Measurement: {what}_{}\r\n  step\t{what}\tat\r\n", d.name);
            for &(k, m) in &rows {
                let v = match m {
                    Margins::Found { f0db, pm, .. } if unit != "dB" => Some((pm, f0db)),
                    Margins::Found { gm, .. } if unit == "dB" => gm,
                    _ => None,
                };
                let v = v.map_or("inf\tinf".to_string(), |(v, f)| {
                    format!("{}{unit}\t{}", g(v), g(f))
                });
                s.push_str(&format!("{k:>11}\t{v}\r\n"));
            }
            out.push(s);
        }
    }
    out
}

/// Per `.step` point the notices about FRA raws whose points a reader cannot tell apart: the
/// raw has no step column, so a new point shows only where the frequency does not rise. That
/// fails when a device has no frequencies in some points only, or when a point's grid starts
/// above the end of the one before (stepped `fstart`/`fend`/`enabled`).
pub fn step_notices(steps: &[(&[FraDev], &FraRun)]) -> Vec<Vec<String>> {
    let mut v = vec![Vec::new(); steps.len()];
    for (d, o) in by_device(steps) {
        let pts = |k: usize| o[k].map_or(&[][..], |o| &o.points[..]);
        if (0..steps.len()).all(|k| pts(k).is_empty()) {
            continue;
        }
        let bad = (0..steps.len()).find(|&k| {
            pts(k).is_empty()
                || (k > 0
                    && pts(k - 1)
                        .last()
                        .zip(pts(k).first())
                        .is_some_and(|(a, b)| b.0 > a.0))
        });
        if let Some(k) = bad {
            v[k].push(format!(
                "NOTICE: FRA-STEPS: the .step runs in the {} file cannot all be told apart (it has \
                 no step column, and @{} has {} in step {}); the margin tables of the .log are \
                 per step",
                raw_ext(&d.name),
                d.name,
                if pts(k).is_empty() {
                    "no frequencies"
                } else {
                    "a grid above the previous step's"
                },
                k + 1
            ));
        }
    }
    v
}

/// Per `.step` point, what LTspice's margin line and tables do not say: the gain margin of a loop
/// whose gain does not fall through 0 dB, and a sweep whose phase steps are too large for
/// any margin, and the frequencies whose value is not to be trusted.
pub fn margin_notices(steps: &[(&[FraDev], &FraRun)]) -> Vec<Vec<String>> {
    let one = |d: &FraDev, o: &FraOut| {
        let mut v = Vec::new();
        if !o.doubt.is_empty() {
            let f: Vec<String> = o.doubt.iter().map(|d| freq_text(d.0)).collect();
            let q = o.doubt.iter().map(|d| d.1).fold(0.0, fs_spec::fmax);
            v.push(format!(
                "WARNING: FRA Instance {}: do not trust the result at {}: next to the tone the \
                 window holds up to {:.0} % of it (switching jitter, a loop that has not settled, or \
                 one driven too hard to be linear); compare with another pp0, a longer tsettle or a \
                 larger tavgmin",
                d.name,
                f.join(", "),
                100.0 * q
            ));
        }
        let Some(m) = o.margins else { return v };
        let pts: Vec<(f64, (f64, f64))> = o.points.iter().map(|p| (p.0, p.1)).collect();
        if let (Margins::NoCrossover, Some((db, f))) = (m, fs_spec::fra::gain_margin(&pts)) {
            v.push(format!(
                "NOTICE: FRA Instance {}: the gain does not fall through 0 dB, so LTspice gives no \
                 margins; the phase does cross -180 degrees: Gain Margin = {db:.1} dB at {}",
                d.name,
                freq_text(f)
            ));
        }
        if let Some((s, a, b)) = fs_spec::fra::phase_step(&pts).filter(|s| s.0 > 90.0) {
            v.push(format!(
                "WARNING: FRA Instance {}: the phase steps {s:.0} degrees between {} and {}: too few \
                 frequencies for reliable margins; use a larger oct",
                d.name,
                freq_text(a),
                freq_text(b)
            ));
        }
        v
    };
    (steps.iter())
        .map(|(devs, run)| {
            (devs.iter().zip(&run.outs))
                .flat_map(|(d, o)| one(d, o))
                .collect()
        })
        .collect()
}

/// LTspice's end-of-run line of one gain-mode device.
fn margin_line(name: &str, m: Margins) -> String {
    match m {
        Margins::NoCrossover => {
            format!("FRA Instance {name}: Phase margin not found (gain does not fall through 0dB).")
        }
        Margins::Found { f0db, pm, gm } => {
            let gm = match gm {
                Some((db, f)) => format!("Gain Margin = {db:.1} dB at {}", freq_text(f)),
                None => "Gain Margin not found (phase does not cross -180 degrees).".into(),
            };
            format!(
                "FRA Instance {name}: F(0dB) = {}, Phase Margin = {pm:.1} degrees, {gm}",
                freq_text(f0db)
            )
        }
    }
}

/// `90.986 kHz` (probes p1, a_gm: three decimals in the engineering unit).
pub fn freq_text(f: f64) -> String {
    let (v, u) = if f >= 1e9 {
        (f / 1e9, "GHz")
    } else if f >= 1e6 {
        (f / 1e6, "MHz")
    } else if f >= 1e3 {
        (f / 1e3, "kHz")
    } else {
        (f, "Hz")
    };
    format!("{v:.3} {u}")
}

/// The output extension of FRA device `dev`'s raw: `<stem>.fra_<dev>.raw` (one per device).
/// fs-cli's output rule (`bundle::is_output_ext`) accepts this form, so a multi-machine
/// worker returns these files and a new run removes stale ones.
pub fn raw_ext(dev: &str) -> String {
    format!("{RAW_EXT_PREFIX}{dev}{RAW_EXT_SUFFIX}")
}

/// [`raw_ext`] = `RAW_EXT_PREFIX` + device name + `RAW_EXT_SUFFIX`.
pub const RAW_EXT_PREFIX: &str = "fra_";
/// See [`RAW_EXT_PREFIX`].
pub const RAW_EXT_SUFFIX: &str = ".raw";
/// The plot name of every FRA raw (the header line `Plotname: ...`).
pub const PLOTNAME: &str = "Frequency Response Analysis";

/// Write `<stem>.fra_<n>.raw` (LTspice: plot "Frequency Response Analysis", complex forward,
/// ascending frequency; a disabled device gets a file without points). `steps`: the run, or
/// every `.step` point in order (their rows back to back, flag `stepped`, as LTspice).
pub fn write_raws(
    stem: &std::path::Path,
    steps: &[(&[FraDev], &FraRun)],
    title: &str,
    date: &str,
) -> std::io::Result<()> {
    for (dev, outs) in by_device(steps) {
        let n = &dev.name;
        let points = || outs.iter().flatten().flat_map(|o| &o.points);
        let (gname, gtype, sname, stype) = if dev.zm {
            (
                format!("impedance_{n}"),
                "impedance",
                format!("I(stimulus_{n})"),
                "current",
            )
        } else {
            (
                format!("gain_{n}"),
                "gain",
                format!("V(stimulus_{n})"),
                "voltage",
            )
        };
        let mut vars = vec![
            ("frequency".to_string(), "frequency".to_string()),
            (gname, gtype.to_string()),
            (sname, stype.to_string()),
        ];
        let c = |z: (f64, f64)| C64 { re: z.0, im: z.1 };
        let mut cols = vec![
            Column::Real(points().map(|p| p.0).collect()),
            Column::Complex(points().map(|p| c(p.1)).collect()),
            Column::Real(points().map(|p| p.2).collect()),
        ];
        if let (Some(int), false) = (&dev.intnode, dev.zm) {
            vars.push((format!("gain_{n}_{int}"), "gain".to_string()));
            cols.push(Column::Complex(
                points()
                    .map(|p| c(p.3.unwrap_or((f64::NAN, f64::NAN))))
                    .collect(),
            ));
        }
        let mut h = RawHeader::for_kind(crate::plot::AnalysisKind::Ac, title, date, vars);
        h.plotname = PLOTNAME.into();
        h.nocompression = false;
        h.stepped = steps.len() > 1;
        let mut path = stem.as_os_str().to_owned();
        path.push(".");
        path.push(raw_ext(n));
        let mut f = std::io::BufWriter::new(std::fs::File::create(std::path::PathBuf::from(path))?);
        write_raw(&mut f, &h, &cols)?;
        std::io::Write::flush(&mut f)?;
    }
    Ok(())
}
