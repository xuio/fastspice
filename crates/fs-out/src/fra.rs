//! `.fra` outputs (tier F1): per `@` device the DFT gain over the analysis windows of its
//! schedule (fs-spec `fra`), the `<deck>.fra_<n>.raw` file and LTspice's log lines.
//!
//! Deviations from LTspice 17.2.4 (documented): the analysis reads the
//! transient as written, so a window before `Tstart` is skipped with LTspice's "Insufficient
//! number of time points" message (LTspice analyses it from internal data); LTspice's biased
//! first (highest-frequency) point is not reproduced.

use fs_ir::FraDev;
use fs_spec::fra::{Margins, Schedule, cdiv, dft, margins};

use crate::fmt::g6;
use crate::plot::{C64, Column, Plot};
use crate::raw::{RawHeader, write_raw};

/// One analysed point: (frequency, gain or impedance, stimulus pp, intnode gain).
pub type FraPoint = (f64, (f64, f64), f64, Option<(f64, f64)>);

/// One device's analysed points (ascending frequency).
#[derive(Clone, Debug, Default)]
pub struct FraOut {
    pub dev: FraDev,
    pub points: Vec<FraPoint>,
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
/// Returns the results and the log lines printed after the run.
pub fn analyze(devs: &[FraDev], plot: Option<&Plot>, t0: f64) -> (Vec<FraOut>, Vec<String>) {
    let mut outs = Vec::new();
    let mut tail = Vec::new();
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
    // (end time, device index, lines): margin lines in completion order (probe c_two)
    let mut ends: Vec<(f64, usize, Vec<String>)> = Vec::new();
    for (k, d) in devs.iter().enumerate() {
        let mut o = FraOut {
            dev: d.clone(),
            points: Vec::new(),
        };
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
        let mut lines = Vec::new();
        for seg in &s.segs {
            let (a, b) = seg.window();
            for tn in &seg.tones {
                let f = tn.freq;
                let est = (|| {
                    let (vo, vi) = (vo.as_ref()?, vi.as_ref()?);
                    if d.zm {
                        let v: Vec<f64> = vo.iter().zip(vi).map(|(x, y)| x - y).collect();
                        let xv = dft(t, &v, f, a, b)?;
                        let xi = dft(t, &istim, f, a, b)?;
                        Some((cdiv(xv, xi), None))
                    } else {
                        let xo = dft(t, vo, f, a, b)?;
                        let xi = dft(t, vi, f, a, b)?;
                        let gi = match vint.as_ref() {
                            Some(w) => Some(cdiv(dft(t, w, f, a, b)?, xi)),
                            None => None,
                        };
                        Some((cdiv(xo, xi), gi))
                    }
                })();
                match est {
                    Some((g, gi)) if a >= t[0] => o.points.push((f, g, tn.pp, gi)),
                    _ => tail.push(format!(
                        "FRA Instance @{}: Insufficient number of time points for {} Hz; \
                         skipping analysis of this frequency.",
                        d.name,
                        g6(f)
                    )),
                }
            }
        }
        o.points.sort_by(|x, y| x.0.total_cmp(&y.0));
        if !d.zm {
            let pts: Vec<(f64, (f64, f64))> = o.points.iter().map(|p| (p.0, p.1)).collect();
            lines.push(margin_line(&d.name, margins(&pts)));
        }
        ends.push((s.end(), k, lines));
        outs.push(o);
    }
    ends.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)));
    tail.extend(ends.into_iter().flat_map(|e| e.2));
    (outs, tail)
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
fn freq_text(f: f64) -> String {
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
/// ascending frequency; a disabled device gets a file without points).
pub fn write_raws(
    stem: &std::path::Path,
    outs: &[FraOut],
    title: &str,
    date: &str,
) -> std::io::Result<()> {
    for o in outs {
        let n = &o.dev.name;
        let (gname, gtype, sname, stype) = if o.dev.zm {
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
            Column::Real(o.points.iter().map(|p| p.0).collect()),
            Column::Complex(o.points.iter().map(|p| c(p.1)).collect()),
            Column::Real(o.points.iter().map(|p| p.2).collect()),
        ];
        if let (Some(int), false) = (&o.dev.intnode, o.dev.zm) {
            vars.push((format!("gain_{n}_{int}"), "gain".to_string()));
            cols.push(Column::Complex(
                o.points
                    .iter()
                    .map(|p| c(p.3.unwrap_or((f64::NAN, f64::NAN))))
                    .collect(),
            ));
        }
        let mut h = RawHeader::for_kind(crate::plot::AnalysisKind::Ac, title, date, vars);
        h.plotname = PLOTNAME.into();
        h.nocompression = false;
        let mut path = stem.as_os_str().to_owned();
        path.push(".");
        path.push(raw_ext(n));
        let mut f = std::io::BufWriter::new(std::fs::File::create(std::path::PathBuf::from(path))?);
        write_raw(&mut f, &h, &cols)?;
        std::io::Write::flush(&mut f)?;
    }
    Ok(())
}
