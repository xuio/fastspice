//! Phase timings of the spectral post-processing paths: the fs-emi receiver
//! (resample / taper / record FFT / pre-scan without and with QP / full `measure` incl. the
//! final-table re-tune) and `.four` (fs-out::four::analyze), on the runs of a `.raw` file.
//! Ignored by default; run with
//!   FS_BENCH_RAW=run.raw FS_BENCH_TRACES='V(a),V(b)' [FS_BENCH_FROM=0.5m FS_BENCH_TO=1.5m]
//!   [FS_BENCH_FOUR=100k] [FS_BENCH_RUNS=3] cargo test --release -p fs-cli --test spectral_bench -- --ignored --nocapture
//! Each line also prints an FNV-1a hash over the bits of every reading, so two builds can be
//! checked for bit-identical receiver output on the same input.

use std::time::Instant;

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|s| !s.is_empty())
}

fn num(s: &str) -> f64 {
    let s = s.trim().to_ascii_lowercase();
    let (m, mul) = if let Some(p) = s.strip_suffix("meg") {
        (p, 1e6)
    } else if let Some(p) = s.strip_suffix('k') {
        (p, 1e3)
    } else if let Some(p) = s.strip_suffix('m') {
        (p, 1e-3)
    } else if let Some(p) = s.strip_suffix('u') {
        (p, 1e-6)
    } else if let Some(p) = s.strip_suffix('n') {
        (p, 1e-9)
    } else {
        (s.as_str(), 1.0)
    };
    m.parse::<f64>().expect("number") * mul
}

struct Fnv(u64);
impl Fnv {
    fn add(&mut self, v: f64) {
        for b in v.to_bits().to_le_bytes() {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x100_0000_01b3);
        }
    }
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1e3
}

#[test]
#[ignore = "benchmark: needs FS_BENCH_RAW"]
fn spectral_phases() {
    let Some(raw) = env("FS_BENCH_RAW") else {
        eprintln!("FS_BENCH_RAW not set");
        return;
    };
    let traces: Vec<String> = env("FS_BENCH_TRACES")
        .expect("FS_BENCH_TRACES")
        .split(',')
        .map(str::to_string)
        .collect();
    let t = Instant::now();
    let bytes = std::fs::read(&raw).expect("read raw");
    let rf = fs_out::raw::read_raw(&bytes).expect("parse raw");
    let t_read = ms(t);
    let plots: Vec<&fs_out::Plot> = rf
        .plots
        .iter()
        .filter(|p| p.kind == fs_out::AnalysisKind::Tran && !p.is_complex())
        .collect();
    let max_runs = env("FS_BENCH_RUNS").map_or(usize::MAX, |s| s.parse().unwrap());
    println!(
        "raw {raw}: {} bytes, {} tran runs, read+parse {t_read:.1} ms",
        bytes.len(),
        plots.len()
    );
    let o = fs_emi::Options::default();
    let mut tot = [0.0f64; 8];
    for (ri, p) in plots.iter().enumerate().take(max_runs) {
        let x = p.x();
        let (x0, x1) = (x[0], x[x.len() - 1]);
        let lo = env("FS_BENCH_FROM").map_or(x0, |s| fs_spec::fmax(num(&s), x0));
        let hi = env("FS_BENCH_TO").map_or(x1, |s| fs_spec::fmin(num(&s), x1));
        let mut ys: Vec<(String, Vec<f64>)> = vec![];
        for tr in &traces {
            let i = p
                .names
                .iter()
                .position(|n| n.eq_ignore_ascii_case(tr))
                .unwrap_or_else(|| panic!("no trace {tr}"));
            let y: Vec<f64> = match &p.cols[i] {
                fs_out::Column::Real(v) => v.clone(),
                fs_out::Column::Complex(v) => v.iter().map(|z| z.re).collect(),
            };
            ys.push((tr.clone(), y));
        }
        if ys.len() >= 2 {
            let (cm, dm) = fs_emi::cm_dm(&ys[0].1, &ys[1].1);
            ys.push(("CM".into(), cm));
            ys.push(("DM".into(), dm));
        }
        for (name, y) in &ys {
            let period = hi - lo;
            let bands: Vec<fs_emi::Band> = [fs_emi::BAND_A, fs_emi::BAND_B]
                .into_iter()
                .filter(|b| b.fits(period))
                .collect();
            let mut h = Fnv(0xcbf2_9ce4_8422_2325);
            let mut ph = [0.0f64; 8];
            for b in &bands {
                let nrec = fs_emi::fft::next_pow2(
                    (period * b.fmax() * 2.2).ceil(),
                    256,
                    fs_emi::rx::MAX_RECORD,
                );
                let t = Instant::now();
                let _r = fs_emi::fft::resample(x, y, nrec + 1, lo, hi);
                ph[0] += ms(t);
                let t = Instant::now();
                let rec = fs_emi::rx::periodic_record(x, y, lo, hi, b.fmax(), o.max_record);
                ph[1] += ms(t);
                let t = Instant::now();
                let Some(mut rx) = fs_emi::Receiver::new(&rec, *b) else {
                    continue;
                };
                ph[2] += ms(t);
                let freqs = fs_emi::rx::scan_freqs(b);
                let t = Instant::now();
                let s0 = fs_emi::rx::receiver_at(&mut rx, &freqs, false);
                ph[3] += ms(t);
                let t = Instant::now();
                let s1 = fs_emi::rx::receiver_at(&mut rx, &freqs, true);
                ph[4] += ms(t);
                for v in s0.pk.iter().chain(&s1.pk).chain(&s1.av).chain(&s1.qp) {
                    h.add(*v);
                }
                println!(
                    "    band {} n={} m={} freqs={}",
                    b.id,
                    rec.sig.len(),
                    rx_m(&rec, b),
                    freqs.len()
                );
            }
            let t = Instant::now();
            let m = fs_emi::measure(x, y, lo, hi, &o, name.starts_with("V("));
            ph[5] += ms(t);
            for r in m.rows.iter().map(|r| &r.row) {
                h.add(r.f);
                h.add(r.qp.unwrap_or(0.0));
                h.add(r.av.unwrap_or(0.0));
            }
            for s in &m.scans {
                for v in [&s.pk, &s.qp, &s.av].into_iter().flatten().flatten() {
                    h.add(*v);
                }
            }
            if let Some(f) = env("FS_BENCH_FOUR") {
                let t = Instant::now();
                let fo = fs_out::four::analyze(x, y, num(&f), 9, 1);
                ph[6] += ms(t);
                let t = Instant::now();
                let fa = fs_out::four::analyze(x, y, num(&f), 9, -1);
                ph[7] += ms(t);
                for v in fo.mag.iter().chain(&fa.mag).chain(&fa.phase) {
                    h.add(*v);
                }
            }
            println!(
                "run {} {name}: pts={} resample {:.1} record {:.1} recfft {:.1} scan_pk {:.1} scan_qp {:.1} measure {:.1} four1p {:.2} fourall {:.1} ms hash {:016x}",
                ri + 1,
                x.len(),
                ph[0],
                ph[1],
                ph[2],
                ph[3],
                ph[4],
                ph[5],
                ph[6],
                ph[7],
                h.0
            );
            for (a, b) in tot.iter_mut().zip(ph) {
                *a += b;
            }
        }
    }
    println!(
        "TOTAL resample {:.1} record {:.1} recfft {:.1} scan_pk {:.1} scan_qp {:.1} measure {:.1} four1p {:.1} fourall {:.1} ms",
        tot[0], tot[1], tot[2], tot[3], tot[4], tot[5], tot[6], tot[7]
    );
}

/// Envelope FFT length of the receiver (as Receiver::new).
fn rx_m(rec: &fs_emi::rx::Record, b: &fs_emi::Band) -> usize {
    let df = 1.0 / rec.period;
    let nb = ((5.0 * b.rbw) / df).ceil() + 1.0;
    fs_emi::fft::next_pow2(2.0 * nb, 64, 1 << 20).max(64)
}

/// Wall time of `fastspice emi` run in-process (`fs_cli::emi::run`), repeated
/// FS_BENCH_REPS times (default 3), args from FS_BENCH_EMI_ARGS (whitespace separated, the raw
/// first). The first repetition is cold (fresh allocations, plan caches empty); compare with
/// the process wall time of the same command to see the process-level overhead.
#[test]
#[ignore = "benchmark: needs FS_BENCH_EMI_ARGS"]
fn emi_cli_inprocess() {
    let Some(args) = env("FS_BENCH_EMI_ARGS") else {
        eprintln!("FS_BENCH_EMI_ARGS not set");
        return;
    };
    let args: Vec<String> = args.split_whitespace().map(str::to_string).collect();
    let reps: usize = env("FS_BENCH_REPS").map_or(3, |s| s.parse().unwrap());
    for k in 0..reps {
        let (mut out, mut err) = (String::new(), String::new());
        let t = Instant::now();
        let rc = fs_cli::emi::run(&args, &mut out, &mut err);
        let dt = ms(t);
        let mut h = Fnv(0xcbf2_9ce4_8422_2325);
        for b in out.bytes() {
            h.add(f64::from(b));
        }
        println!(
            "emi_inproc rep {k}: rc {rc} {dt:.1} ms out {} bytes hash {:016x}",
            out.len(),
            h.0
        );
    }
}
