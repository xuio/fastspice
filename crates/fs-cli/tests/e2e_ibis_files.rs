//! IBIS files from outside the repository in the engine: each waveform of a file is simulated in its
//! own fixture and compared with the file and with the replay of `ibis check`; drivers with an
//! enable input are also switched off and on. Prints totals only, no names (`FS_IBIS_VERBOSE=1` names
//! the waveforms that are missed by more than their swing). `FS_IBIS_JOBS`: files at the same time
//! (default 1). Run with
//! `FS_IBIS_FILES=<list of paths> cargo test --release -p fs-cli --test e2e_ibis_files -- --ignored --nocapture`.

mod common;
use common::{interp, try_run_text};
use fs_ibis::element::Element;
use fs_ibis::ktab::Wave;
use fs_ibis::replay::replay;
use fs_ibis::{Corner, Ibis, PartOptions};
use fs_spec::fmax;
use std::fmt::Write as _;

/// Models of one file that are simulated, evenly spread over it.
const MODELS: usize = 12;

#[derive(Default)]
struct Total {
    models: usize,
    refused: usize,
    receivers: usize,
    runs: usize,
    failed: usize,
    points: usize,
    edges: usize,
    /// Per waveform: distance from the file, distance beyond that of the replay (parts of swing).
    used: Vec<f64>,
    unused: Vec<f64>,
    beyond: Vec<f64>,
    /// Drivers switched off and on; largest distance of a settled level from the steady one.
    switched: usize,
    level: f64,
    /// Models with bus holds or pulsed clamps.
    triggered: usize,
    /// Why models are refused, by a phrase of the message.
    why: std::collections::BTreeMap<&'static str, usize>,
    /// What is being run, by its numbers.
    label: String,
    /// Bytes and seconds of reading.
    bytes: usize,
    seconds: f64,
}

impl Total {
    fn add(&mut self, o: Total) {
        self.models += o.models;
        self.refused += o.refused;
        self.receivers += o.receivers;
        self.runs += o.runs;
        self.failed += o.failed;
        self.points += o.points;
        self.edges += o.edges;
        self.used.extend(o.used);
        self.unused.extend(o.unused);
        self.beyond.extend(o.beyond);
        self.switched += o.switched;
        self.level = fmax(self.level, o.level);
        self.triggered += o.triggered;
        for (k, n) in o.why {
            *self.why.entry(k).or_default() += n;
        }
        self.bytes += o.bytes;
        self.seconds += o.seconds;
    }

    fn refuse(&mut self, e: &fs_ibis::Error) {
        self.refused += 1;
        let e = e.to_string();
        let phrases = [
            "fall-back",
            "External Model",
            "Driver Schedule",
            "Model_type",
            "[Ramp]",
            "[Pullup]",
            "Voltage Range",
            "cannot be solved",
            "is not supported",
            "submodel",
        ];
        let k = phrases.into_iter().find(|p| e.contains(p));
        *self.why.entry(k.unwrap_or("other")).or_default() += 1;
    }
}

/// The driver on, off, on into the fixture of its first waveform: the settled levels are those of
/// runs in which the enable input stands still.
fn switched(path: &str, name: &str, c: Corner, e: &Element, w: &Wave, n: &mut Total) {
    let Some(low) = e.enable else { return };
    let d = e.drive.as_ref().unwrap();
    let (gap, supply) = (1.5 * d.length(), (e.nominal[0] - e.nominal[1]).abs());
    let (on, off) = if low { (0, 1) } else { (1, 0) };
    let (a, b) = (1e-9, 1e-9 + gap);
    let mut s = format!("* enable\n.ibis m file=\"{path}\" corner={}\n", c.name());
    let moving = format!(
        "PWL(0 {on} {a:e} {on} {:e} {off} {b:e} {off} {:e} {on})",
        a + 1e-12,
        b + 1e-12
    );
    // input high and low, each with the enable input moving, off, on
    for (k, (input, en)) in [0, 1]
        .into_iter()
        .flat_map(|i| {
            [
                (i, moving.clone()),
                (i, off.to_string()),
                (i, on.to_string()),
            ]
        })
        .enumerate()
    {
        let _ = writeln!(
            s,
            "Vi{k} i{k} 0 {input}\nVe{k} e{k} 0 {en}\nVf{k} f{k} 0 {:e}\nR{k} p{k} f{k} {:e}\n\
             X{k} p{k} i{k} e{k} NC NC NC m model=\"{name}\" supply=file",
            w.vf, w.r
        );
    }
    let _ = writeln!(s, ".options plotwinsize=0\n.tran 0 {:e}\n.end", b + gap);
    n.switched += 1;
    let Ok(r) = try_run_text("ibisenable", &s, &["--raw-double", "--no-ltspice-lib"]) else {
        n.failed += 1;
        return;
    };
    let q = &r.plots[0];
    let at = |k: usize, t: f64| interp(q.x(), common::real(q, &format!("v(p{k})")), t);
    for k in [0, 3] {
        for (t, steady) in [(b - 1e-12, k + 1), (b + 0.999 * gap, k + 2)] {
            n.level = fmax(n.level, (at(k, t) - at(steady, t)).abs() / supply);
        }
    }
}

fn spread(v: &mut [f64]) -> String {
    v.sort_by(f64::total_cmp);
    let at = |p: usize| {
        v.get((v.len().max(1) - 1) * p / 100)
            .copied()
            .unwrap_or(0.0)
    };
    format!(
        "{} waveforms, median {:.3} %, 95 % {:.3} %, largest {:.3} %",
        v.len(),
        100.0 * at(50),
        100.0 * at(95),
        100.0 * at(100)
    )
}

fn model(f: &Ibis, path: &str, name: &str, c: Corner, n: &mut Total) {
    let p = match f.part(name, c, &PartOptions::default()) {
        Ok(p) => p,
        Err(e) => return n.refuse(&e),
    };
    let e = match p.element(None) {
        Ok(e) => e,
        Err(e) => return n.refuse(&e),
    };
    n.triggered += usize::from(!(e.holds.is_empty() && e.pulses.is_empty()));
    let Some(d) = &p.drive else {
        n.receivers += 1;
        return;
    };
    let supply = (e.nominal[0] - e.nominal[1]).abs();
    let waves: Vec<_> = (p.waves.iter())
        .filter(|w| !w.reactive && w.swing().abs() > 1e-3 * supply)
        .collect();
    if waves.is_empty() {
        return;
    }
    switched(path, name, c, &e, waves[0], n);
    let mut end = 0.0;
    let mut s = format!("* fixtures\n.ibis m file=\"{path}\" corner={}\n", c.name());
    let on = if e.enable == Some(true) { 0 } else { 1 };
    let _ = writeln!(s, "Ven en 0 {on}");
    for (k, w) in waves.iter().enumerate() {
        end = fmax(end, w.t[w.t.len() - 1]);
        let (a, b) = if w.rising != e.inverting {
            (0, 1)
        } else {
            (1, 0)
        };
        let en = if e.enable.is_some() { "en" } else { "NC" };
        let _ = writeln!(
            s,
            "V{k} i{k} 0 PWL(0 {a} 0.999n {a} 1.001n {b})\nVf{k} f{k} 0 {:e}\nR{k} p{k} f{k} {:e}\n\
             C{k} p{k} 0 {:e}\nX{k} p{k} i{k} {en} NC NC NC m model=\"{name}\" supply=file",
            w.vf, w.r, w.cf
        );
    }
    let _ = writeln!(s, ".options plotwinsize=0\n.tran 0 {:e}\n.end", 1e-9 + end);
    n.runs += 1;
    let r = match try_run_text("ibisfile", &s, &["--raw-double", "--no-ltspice-lib"]) {
        Ok(r) => r,
        Err(_) => {
            n.failed += 1;
            return;
        }
    };
    let q = &r.plots[0];
    n.points += q.x().len();
    n.edges += waves.len();
    for (k, w) in waves.iter().enumerate() {
        let y = common::real(q, &format!("v(p{k})"));
        let mut worst = 0.0;
        for (t, v) in w.t.iter().zip(&w.v) {
            worst = fmax(worst, (interp(q.x(), y, 1e-9 + t) - v).abs());
        }
        let part = worst / w.swing().abs();
        if part.is_nan() || part > 1.0 {
            println!(
                "{}: waveform {k} is off by {part:.3e} of its swing",
                n.label
            );
        }
        let fit = replay(&p, d, w);
        if part > 1.0 && std::env::var_os("FS_IBIS_VERBOSE").is_some() {
            println!(
                "{path}: {name} {}: waveform in line {}: {part:e} of the swing",
                c.name(),
                w.line
            );
        }
        if fit.used { &mut n.used } else { &mut n.unused }.push(part);
        n.beyond.push(fmax(part - fit.part, 0.0));
    }
}

#[test]
#[ignore = "needs FS_IBIS_FILES"]
fn waveforms_of_the_files() {
    let list =
        std::env::var("FS_IBIS_FILES").expect("FS_IBIS_FILES: a file with one path per line");
    let list = std::fs::read_to_string(list).unwrap();
    let paths: Vec<&str> = list.lines().filter(|l| !l.is_empty()).collect();
    let jobs = std::env::var("FS_IBIS_JOBS").map_or(1, |v| v.parse::<usize>().unwrap());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let all = std::sync::Mutex::new((Total::default(), 0));
    std::thread::scope(|s| {
        for _ in 0..jobs {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(path) = paths.get(i) else { break };
                    let raw = std::fs::read(path).unwrap();
                    let mut n = Total {
                        bytes: raw.len(),
                        ..Total::default()
                    };
                    let start = std::time::Instant::now();
                    let Ok(f) = Ibis::read(raw) else { continue };
                    n.seconds = start.elapsed().as_secs_f64();
                    let all_models = f.models.len();
                    for k in 0..all_models.min(MODELS) {
                        let name = &f.models[k * all_models / all_models.min(MODELS)].name;
                        for c in Corner::ALL {
                            n.models += 1;
                            n.label = format!("line {} model {k} {}", i + 1, c.name());
                            model(&f, path, name, c, &mut n);
                        }
                    }
                    let mut all = all.lock().unwrap();
                    all.0.add(n);
                    all.1 += 1;
                }
            });
        }
    });
    let (mut n, files) = all.into_inner().unwrap();
    println!(
        "{files} files; {} models x corners: {} refused, {} without driver; {} runs, {} failed; \
         {} points for {} edges",
        n.models, n.refused, n.receivers, n.runs, n.failed, n.points, n.edges
    );
    println!(
        "waveforms used in the solution against the file: {}",
        spread(&mut n.used)
    );
    println!(
        "other waveforms against the file: {}",
        spread(&mut n.unused)
    );
    println!("error beyond that of the replay: {}", spread(&mut n.beyond));
    println!(
        "{} of {} files not read; {:.1} MB in {:.2} s; refused by reason: {:?}",
        paths.len() - files,
        paths.len(),
        n.bytes as f64 / 1e6,
        n.seconds,
        n.why
    );
    println!(
        "{} drivers switched off and on: settled levels within {:.4} % of the supply; {} models x \
         corners with bus hold or pulsed clamp",
        n.switched,
        100.0 * n.level,
        n.triggered
    );
    assert!(files > 0 && n.runs > 0);
}
