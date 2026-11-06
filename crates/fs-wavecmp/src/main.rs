//! `fs-wavecmp LT.raw EN.raw [--windows N] [--json] [--xvar] [--cross VAR] [--dump SIGNAL [--step K]]`: compare a
//! fastspice transient raw with LTspice's (see the library docs). Prints one line
//! (`PASS`/`WARN ...`) or the JSON report; `--dump` prints the per-window metrics of one signal
//! (points, min, max, AC RMS, crossings; LTspice, then engine) after the line. `--xvar` also
//! prints the report-only crossing-band variants (an `xvar` summary line and one `xsig`
//! line per signal with a score); it never changes the verdict line, the JSON or the exit status.
//! `--cross old|side|mid|midf` selects the gated crossing band (default `midf`; the others
//! only for comparisons).
//! Exit status: 0 pass, 1 findings (WARN), 2 usage or read error, 3 nothing compared (`n/a`: no
//! common transient signal, e.g. AC/noise raws; never a pass).

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut files = vec![];
    let mut tol = fs_wavecmp::Tol::default();
    let mut json = false;
    let mut dump: Option<String> = None;
    let mut step = 0usize;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => json = true,
            "--xvar" => tol.xvar = true,
            "--cross" => match it.next().and_then(|v| fs_wavecmp::XVar::parse(v)) {
                Some(v) => tol.cross = v,
                None => usage(),
            },
            "--windows" => match it.next().and_then(|v| v.parse().ok()) {
                Some(n) if n > 0 => tol.windows = n,
                _ => usage(),
            },
            "--dump" => dump = Some(it.next().unwrap_or_else(|| usage()).to_lowercase()),
            "--step" => match it.next().and_then(|v| v.parse().ok()) {
                Some(k) => step = k,
                None => usage(),
            },
            "-h" | "--help" => usage(),
            _ => files.push(a.clone()),
        }
    }
    if files.len() != 2 {
        usage();
    }
    let read = |p: &str| {
        std::fs::read(p).unwrap_or_else(|e| {
            eprintln!("fs-wavecmp: {p}: {e}");
            std::process::exit(2)
        })
    };
    let (lt, en) = (read(&files[0]), read(&files[1]));
    let waves = |b: &[u8], what: &str| {
        fs_wavecmp::waves_from_raw(b).unwrap_or_else(|e| {
            eprintln!("fs-wavecmp: {what} raw: {e}");
            std::process::exit(2)
        })
    };
    let (a, b) = (waves(&lt, "LTspice"), waves(&en, "engine"));
    let r = fs_wavecmp::compare(&a, &b, &tol);
    println!("{}", if json { r.json() } else { r.line() });
    if tol.xvar {
        println!("{}", r.xvar_line());
        for l in r.xvar_signal_lines() {
            println!("{l}");
        }
    }
    if let Some(sig) = dump {
        match fs_wavecmp::window_table(&a, &b, step, &sig, &tol) {
            None => eprintln!("fs-wavecmp: no signal {sig} in step {step} on both sides"),
            Some(rows) => {
                if a.get(step).is_some_and(|w| w.compressed) {
                    // LTspice's default raw is compressed; its rows are not steps
                    println!("# LT n = compressed raw rows, not LTspice steps");
                }
                println!("t0 t1 / LT n min max rms cross / EN n min max rms cross");
                for w in rows {
                    println!(
                        "{:.6e} {:.6e} / {} {:.6e} {:.6e} {:.4e} {} / {} {:.6e} {:.6e} {:.4e} {}",
                        w.t0,
                        w.t1,
                        w.n[0],
                        w.min[0],
                        w.max[0],
                        w.rms[0],
                        w.cross[0],
                        w.n[1],
                        w.min[1],
                        w.max[1],
                        w.rms[1],
                        w.cross[1]
                    );
                }
            }
        }
    }
    std::process::exit(if r.flagged() {
        1
    } else if r.vacuous() {
        3
    } else {
        0
    });
}

fn usage() -> ! {
    eprintln!(
        "usage: fs-wavecmp LT.raw EN.raw [--windows N] [--json] [--xvar] [--cross VAR] [--dump SIGNAL [--step K]]"
    );
    std::process::exit(2)
}
