use super::*;
use fs_ir::output::RowSink;
use fs_libm::{cos, pow, sin};
use fs_out::raw::{RowsPart, write_raw_rows};
use fs_out::rows::RowStore;
use std::io::{Cursor, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The test-only FSRS-1 encoder (fs-out's tests share it; no writer ships with fs-wavecmp).
#[path = "../../fs-out/src/rawstream_testenc.rs"]
mod enc;

/// Compare two in-memory raws.
fn cmp(b: &[u8], c: &[u8]) -> CmpResult {
    compare(Cursor::new(b.to_vec()), Cursor::new(c.to_vec()))
}

/// Default STEP labels: `p=<index>`.
fn labels(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("p={i}")).collect()
}

/// A transient raw of `runs` (each a list of rows, time first), file or FSRS-1 stream form
/// (ROWS blocks of 37 rows, STEP labels `p=<index>`).
fn raw(names: &[&str], runs: &[Vec<Vec<f64>>], double: bool, stream: bool) -> Vec<u8> {
    let l = labels(runs.len());
    raw_l(names, runs, double, stream, &l)
}

/// [`raw`] with the given STEP labels.
fn raw_l(
    names: &[&str],
    runs: &[Vec<Vec<f64>>],
    double: bool,
    stream: bool,
    labels: &[String],
) -> Vec<u8> {
    let cols: Vec<String> = names[1..].iter().map(|s| s.to_string()).collect();
    let stores: Vec<RowStore> = runs
        .iter()
        .map(|rows| {
            let mut s = RowStore::new();
            s.begin("tran", &cols);
            for r in rows {
                s.row(r[0], &r[1..]);
            }
            s.end();
            s
        })
        .collect();
    let vars = names
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let t = if i == 0 { "time" } else { "voltage" };
            (n.to_string(), t.to_string())
        })
        .collect();
    let mut h = RawHeader::for_kind(fs_out::AnalysisKind::Tran, "t", "d", vars);
    h.double = double;
    h.stepped = runs.len() > 1;
    let parts: Vec<RowsPart> = stores
        .iter()
        .map(|s| RowsPart {
            rows: s,
            axis_offset: Some(0.0),
            lead: None,
        })
        .collect();
    let mut out = Vec::new();
    write_raw_rows(&mut out, &h, &parts).unwrap();
    if stream {
        let lens: Vec<usize> = runs.iter().map(|r| r.len()).collect();
        let l: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
        out = enc::encode(&out, &lens, &l, 37);
    }
    out
}

/// time, V(a), I(r1), I(sp) on an uneven grid with a repeated time point (a breakpoint).
fn wave(n: usize, dt: f64, phase: f64, scale: f64) -> Vec<Vec<f64>> {
    (0..n)
        .map(|k| {
            let kk = if k == n / 2 { k - 1 } else { k };
            let t = pow(kk as f64 * dt, 1.01);
            vec![
                t,
                sin(60.0 * t + phase),
                scale * (1e-3 * cos(60.0 * t) - 5e-4),
                if (t * 40.0).fract() < 0.01 { 1e-2 } else { 0.0 },
            ]
        })
        .collect()
}

fn close(a: f64, b: f64) -> bool {
    (a.is_nan() && b.is_nan()) || a == b || (a - b).abs() <= 1e-12 * a.abs().max(b.abs())
}

fn same_stats(s: &[ColStat], o: &[ColStat]) {
    assert_eq!(s.len(), o.len());
    for (x, y) in s.iter().zip(o) {
        assert_eq!(
            (&x.name, x.cand, x.at),
            (&y.name, y.cand, y.at),
            "{x:?} {y:?}"
        );
        let fx = [
            x.max_abs_diff,
            x.t,
            x.base_at,
            x.cand_at,
            x.max_abs_base,
            x.rel,
            x.rms_diff,
        ];
        let fy = [
            y.max_abs_diff,
            y.t,
            y.base_at,
            y.cand_at,
            y.max_abs_base,
            y.rel,
            y.rms_diff,
        ];
        let a = fx.iter().chain(&x.base).chain(&x.cand_stats);
        let b = fy.iter().chain(&y.base).chain(&y.cand_stats);
        for (a, b) in a.zip(b) {
            assert!(close(*a, *b), "{}: {a} vs {b}", x.name);
        }
        assert!(close(x.first.0, y.first.0) && close(x.first.1, y.first.1));
        assert!(close(x.last.0, y.last.0) && close(x.last.1, y.last.1));
    }
}

fn offline(b: &[u8], c: &[u8]) -> Vec<ColStat> {
    let (nb, cb) = load_columns(b).unwrap();
    let (nc, cc) = load_columns(c).unwrap();
    offline_v5((&nb, &cb), (&nc, &cc))
}

/// Different grids (one and two runs, a repeated time point, columns in another order, one
/// only in cand, float32 and double): the streaming statistics are the offline v5 port's, for
/// every mix of file and stream forms, and the forms change no bit of them.
#[test]
fn stream_equals_offline_v5() {
    let nb = ["time", "V(a)", "I(r1)", "I(sp)"];
    let nc = ["time", "I(r1)", "V(a)", "I(sp)", "V(extra)"];
    for (runs, double) in [(1, true), (2, true), (2, false)] {
        let b: Vec<Vec<Vec<f64>>> = (0..runs).map(|_| wave(997, 1e-3, 0.0, 1.0)).collect();
        let c: Vec<Vec<Vec<f64>>> = (0..runs)
            .map(|r| {
                wave(613 + 50 * r, 1.7e-3, 1e-3, 1.01)
                    .into_iter()
                    .map(|v| vec![v[0], v[2], v[1], v[3], 0.5])
                    .collect()
            })
            .collect();
        let mut want: Option<Vec<ColStat>> = None;
        for (sb, sc) in [(false, false), (true, false), (false, true), (true, true)] {
            let rb = raw(&nb, &b, double, sb);
            let rc = raw(&nc, &c, double, sc);
            let r = cmp(&rb, &rc);
            assert_eq!(r.verdict, Verdict::Diff, "{}", r.detail);
            assert_eq!(r.runs, (runs as u64, runs as u64));
            assert_eq!(r.columns.len(), 3);
            same_stats(&r.columns, &offline(&rb, &rc));
            if let Some(w) = &want {
                same_stats(&r.columns, w);
            }
            want = Some(r.columns.clone());
        }
        // coldiff v5's synthetic check (test_coldiff_v5.py): a 1 % scaled current keeps STAT
        // below 0.02, and every time-weighted |mean| stays within its RMS
        let rb = raw(&nb, &b, double, false);
        let cs: Vec<Vec<Vec<f64>>> = b
            .iter()
            .map(|run| {
                run.iter()
                    .map(|v| vec![v[0], v[1], 1.01 * v[2], v[3]])
                    .collect()
            })
            .collect();
        let r = cmp(&rb, &raw(&nb, &cs, double, true));
        assert_eq!(r.verdict, Verdict::Diff);
        let (v, n, _, _) = summary(&r.columns).stat.unwrap();
        assert!(n == "I(r1)" && v < 0.02, "{v} {n}");
        for c in &r.columns {
            assert!(c.base[0].abs() <= c.base[1] * (1.0 + 1e-12), "{c:?}");
        }
    }
}

const N: [&str; 4] = ["time", "V(a)", "I(r1)", "I(sp)"];

/// Equal bytes are SAME (every mix of file and stream form, stepped too); one changed value is
/// DIFF with its time as the first difference; a prefix of the other is DIFF at the first
/// missing record; a run more is RUNS_DIFFER.
#[test]
fn verdicts() {
    let b = vec![wave(500, 1e-3, 0.0, 1.0)];
    let rf = raw(&N, &b, true, false);
    let rs = raw(&N, &b, true, true);
    let two = vec![b[0].clone(), wave(300, 1e-3, 0.5, 1.0)];
    let tf = raw(&N, &two, false, false);
    let ts = raw(&N, &two, false, true);
    for (x, y) in [
        (&rf, &rf),
        (&rf, &rs),
        (&rs, &rf),
        (&rs, &rs),
        (&tf, &ts),
        (&ts, &tf),
        (&ts, &ts),
    ] {
        let r = cmp(x, y);
        assert_eq!(r.verdict, Verdict::Same, "{}", r.detail);
        assert_eq!(r.first_diff_t, None);
        assert!(r.columns.is_empty());
    }
    let mut c = b.clone();
    c[0][321][2] += 1e-9;
    let r = cmp(&rs, &raw(&N, &c, true, true));
    assert_eq!(r.verdict, Verdict::Diff);
    assert_eq!(r.first_diff_t, Some(b[0][321][0]));
    let i = r.columns.iter().find(|c| c.name == "I(r1)").unwrap();
    assert_eq!(i.at, 321);
    // one bit of one value (the last mantissa bit) is a DIFF at that record
    let mut one = b.clone();
    one[0][77][1] = f64::from_bits(one[0][77][1].to_bits() ^ 1);
    let r = cmp(&rs, &raw(&N, &one, true, true));
    assert_eq!(r.verdict, Verdict::Diff, "{}", r.detail);
    assert_eq!(r.first_diff_t, Some(b[0][77][0]));
    // a prefix of the other: the first missing record's time
    let short = vec![b[0][..400].to_vec()];
    let r = cmp(&rs, &raw(&N, &short, true, true));
    assert_eq!(r.verdict, Verdict::Diff);
    assert_eq!(r.first_diff_t, Some(b[0][400][0]));
    // one run more in cand, or in base
    let two = vec![b[0].clone(), b[0].clone()];
    let r = cmp(&rs, &raw(&N, &two, true, true));
    assert_eq!(r.verdict, Verdict::RunsDiffer);
    let r = cmp(&raw(&N, &two, true, true), &rs);
    assert_eq!(r.verdict, Verdict::RunsDiffer);
    // the JSON names the verdict and the statistics
    let r = cmp(&rs, &raw(&N, &c, true, true));
    let j = to_json("k", &r);
    assert!(j.starts_with("{\"deck\":\"k\",\"verdict\":\"DIFF\""), "{j}");
    assert!(j.contains("\"STAT\"") && j.contains("\"columns\""), "{j}");
}

/// Stepped streams are compared point by point: other STEP labels are RUNS_DIFFER even with
/// equal rows; against a file raw (no labels) only the rows count; a STEP cuts a run even
/// where the time does not fall back.
#[test]
fn step_labels() {
    let two = vec![wave(200, 1e-3, 0.0, 1.0), wave(150, 1e-3, 0.3, 1.0)];
    let l = |a: &str, b: &str| vec![a.to_string(), b.to_string()];
    let a = raw_l(&N, &two, true, true, &l("r=1", "r=2"));
    let b = raw_l(&N, &two, true, true, &l("r=1", "r=3"));
    let f = raw(&N, &two, true, false);
    assert_eq!(cmp(&a, &a).verdict, Verdict::Same);
    let r = cmp(&a, &b);
    assert_eq!(r.verdict, Verdict::RunsDiffer, "{}", r.detail);
    assert!(r.detail.contains("point 1"), "{}", r.detail);
    assert!(r.columns.is_empty());
    assert_eq!(cmp(&a, &f).verdict, Verdict::Same);
    assert_eq!(cmp(&f, &b).verdict, Verdict::Same);
    let shifted: Vec<Vec<f64>> = two[0]
        .iter()
        .map(|v| {
            let mut v = v.clone();
            v[0] += 10.0;
            v
        })
        .collect();
    let up = vec![two[0].clone(), shifted];
    let s = raw(&N, &up, true, true);
    let r = cmp(&s, &s);
    assert_eq!((r.verdict, r.runs), (Verdict::Same, (2, 2)), "{}", r.detail);
    let mut up2 = up.clone();
    up2[1][7][1] += 1e-3;
    let s2 = raw(&N, &up2, true, true);
    let r = cmp(&s, &s2);
    assert_eq!((r.verdict, r.runs), (Verdict::Diff, (2, 2)), "{}", r.detail);
    let v = r.columns.iter().find(|c| c.name == "V(a)").unwrap();
    assert!((v.max_abs_diff - 1e-3).abs() < 1e-12, "{v:?}");
}

/// An ERRO frame on one side is ERROR_BASE / ERROR_CAND with the exit code and message and no
/// statistics; a format error is BAD_*, an unknown mandatory frame UNSUPPORTED (an optional
/// one is skipped); a side cut anywhere is TRUNCATED_*.
#[test]
fn loud_verdicts() {
    let b = vec![wave(300, 1e-3, 0.0, 1.0)];
    let rs = raw(&N, &b, true, true);
    let file = raw(&N, &b, true, false);
    let (mut e, body) = enc::Builder::from_file_raw(&file, 300);
    e.head();
    e.rows(&body[..100 * e.rec]);
    e.erro(3, "Error: matrix is singular");
    let r = cmp(&rs, &e.out);
    assert_eq!(r.verdict, Verdict::ErrorCand, "{}", r.detail);
    assert!(r.detail.contains("exit code 3") && r.detail.contains("singular"));
    assert!(r.columns.is_empty());
    let r = cmp(&e.out, &file);
    assert_eq!(r.verdict, Verdict::ErrorBase, "{}", r.detail);
    assert!(to_json("k", &r).contains("\"verdict\":\"ERROR_BASE\""));
    // END rows count off by one
    let mut bad = rs.clone();
    let k = bad.len() - 32;
    bad[k] ^= 1;
    assert_eq!(cmp(&rs, &bad).verdict, Verdict::BadCand);
    assert_eq!(cmp(&bad, &rs).verdict, Verdict::BadBase);
    for (flags, want) in [(0, Verdict::Unsupported), (1, Verdict::Same)] {
        let (mut u, body) = enc::Builder::from_file_raw(&file, 300);
        u.head();
        u.push(b"XTRA", flags, &[1, 2, 3]);
        u.rows(&body);
        u.end(false);
        assert_eq!(cmp(&rs, &u.out).verdict, want);
    }
    // every cut in the last 64 bytes: inside END (48 bytes), the clean frame boundary just
    // before END (all rows there, only END missing) and the end of the last ROWS payload
    for cut in (0..rs.len()).step_by(29).chain(rs.len() - 64..rs.len()) {
        let r = cmp(&rs, &rs[..cut]);
        assert_eq!(r.verdict, Verdict::TruncatedCand, "cut {cut}: {}", r.detail);
        assert!(r.columns.is_empty());
        let r = cmp(&rs[..cut], &rs);
        assert_eq!(r.verdict, Verdict::TruncatedBase, "cut {cut}");
    }
    let r = cmp(&file, &file[..file.len() - 4]);
    assert_eq!(r.verdict, Verdict::TruncatedCand);
}

/// Run `producer` on its own thread, writing into two OS pipes, and compare their read ends
/// with a time limit: a deadlock fails the test instead of hanging it.
fn cmp_pipes(
    producer: impl FnOnce(std::io::PipeWriter, std::io::PipeWriter) + Send + 'static,
) -> CmpResult {
    let (rb, wb) = std::io::pipe().unwrap();
    let (rc, wc) = std::io::pipe().unwrap();
    std::thread::spawn(move || producer(wb, wc));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(compare(rb, rc));
    });
    rx.recv_timeout(Duration::from_secs(120))
        .expect("compare did not finish within 120 s (deadlock)")
}

/// One producer writes one whole stream (1.3 MB, far more than a pipe holds) before it starts
/// the other: reading both sides at once finishes, with the statistics of the in-memory
/// compare. Reading one side after the other would wait for the second side's HEAD while the
/// producer waits on the first side's full pipe, forever.
#[test]
fn no_deadlock_when_one_producer_runs_far_ahead() {
    let b = vec![wave(40_000, 2.5e-5, 0.0, 1.0)];
    let c = vec![wave(31_000, 3.2e-5, 1e-3, 1.01)];
    let (sb, sc) = (raw(&N, &b, true, true), raw(&N, &c, false, true));
    assert!(sb.len() > 1 << 20 && sc.len() > 1 << 19);
    let want = cmp(&sb, &sc);
    assert_eq!(want.verdict, Verdict::Diff);
    for base_first in [true, false] {
        let (x, y) = (sb.clone(), sc.clone());
        let r = cmp_pipes(move |mut wb, mut wc| {
            if base_first {
                let _ = wb.write_all(&x);
                drop(wb);
                let _ = wc.write_all(&y);
            } else {
                let _ = wc.write_all(&y);
                drop(wc);
                let _ = wb.write_all(&x);
            }
        });
        assert_eq!(r.verdict, Verdict::Diff, "{}", r.detail);
        assert_eq!((r.pts, r.runs), (want.pts, want.runs));
        same_stats(&r.columns, &want.columns);
    }
}

/// Backpressure: with a fast base producer and a slow cand producer (25.6 MB each), the base
/// producer is held to the lead limit (channel, reader buffers, pipe) ahead of the cand
/// producer instead of running to its end; the equal streams are SAME.
#[test]
fn faster_side_waits_at_the_lead_limit() {
    let file = raw(&N, &[vec![vec![0.0; 4]]], true, false);
    let (mut s, _) = enc::Builder::from_file_raw(&file, 1);
    s.head();
    let mut blk = Vec::new();
    for k in 0..800_000u64 {
        let t = k as f64 * 1e-6;
        for v in [t, (k % 97) as f64, 1e-3 * (k % 13) as f64, 0.5] {
            blk.extend_from_slice(&v.to_le_bytes());
        }
        if blk.len() >= 64 << 10 {
            s.rows(&blk);
            blk.clear();
        }
    }
    s.rows(&blk);
    s.end(false);
    let s = Arc::new(s.out);
    let wrote_b = Arc::new(AtomicU64::new(0));
    let wrote_c = Arc::new(AtomicU64::new(0));
    let lead = Arc::new(AtomicU64::new(0));
    let (s2, wb2, wc2, lead2) = (s.clone(), wrote_b.clone(), wrote_c.clone(), lead.clone());
    let r = cmp_pipes(move |mut wb, mut wc| {
        let (s3, wb3) = (s2.clone(), wb2.clone());
        let fast = std::thread::spawn(move || {
            for piece in s3.chunks(64 << 10) {
                if wb.write_all(piece).is_err() {
                    return;
                }
                wb3.fetch_add(piece.len() as u64, Ordering::SeqCst);
            }
        });
        for piece in s2.chunks(64 << 10) {
            if wc.write_all(piece).is_err() {
                break;
            }
            let c = wc2.fetch_add(piece.len() as u64, Ordering::SeqCst) + piece.len() as u64;
            let b = wb2.load(Ordering::SeqCst);
            lead2.fetch_max(b.saturating_sub(c), Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(2));
        }
        drop(wc);
        let _ = fast.join();
    });
    assert_eq!(r.verdict, Verdict::Same, "{}", r.detail);
    assert_eq!(r.pts, (800_000, 800_000));
    let total = s.len() as u64;
    let lead = lead.load(Ordering::SeqCst);
    let bound = (LEAD_BLOCKS as u64 + 1) * BLOCK_BYTES as u64 + (4 << 20);
    assert!(lead <= bound, "base ran {lead} bytes ahead (bound {bound})");
    assert!(total > 2 * bound, "{total}");
    assert_eq!(wrote_b.load(Ordering::SeqCst), total);
}
