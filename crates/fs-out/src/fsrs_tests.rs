//! FSRS-1 writer tests: the stream's oracle bytes ([`to_file_bytes`]) equal the file writer's
//! `.raw` for the same rows (tran f32/double, ac, stepped `.op`), in step order whatever order
//! the points arrive in; every truncation, `ERRO` and a failed write are loud; a slow reader
//! holds the producer back (bounded queue).

use super::*;
use crate::plot::AnalysisKind;
use crate::raw::{RowsPart, var_type, write_raw_rows};
use crate::rows::RowStore;
use fs_ir::output::RowSink;
use std::sync::atomic::AtomicUsize;

/// A `Write` into a shared buffer (the hub's writer thread owns its copy).
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        lock(&self.0).extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Shared {
    fn bytes(&self) -> Vec<u8> {
        lock(&self.0).clone()
    }
}

struct Case {
    header: RawHeader,
    /// Per point: the store and its record shape.
    points: Vec<(RowStore, RecordShape)>,
}

fn store(analysis: &str, cols: &[&str], rows: &[(f64, Vec<f64>)]) -> RowStore {
    let mut s = RowStore::new();
    let cols: Vec<String> = cols.iter().map(|c| c.to_string()).collect();
    s.begin(analysis, &cols);
    for (t, v) in rows {
        s.push_row(*t, v);
    }
    s.finish();
    s
}

fn tran_rows(n: usize, k: usize) -> Vec<(f64, Vec<f64>)> {
    (0..n)
        .map(|i| {
            let t = i as f64 * 1.0e-6 + 1.0e-9 * k as f64;
            (
                t,
                vec![
                    t * 1.3e5 / (1.0 + t * t * 1.0e10) + k as f64,
                    1.0e-3 / (1.0 + t) - 0.1,
                ],
            )
        })
        .collect()
}

fn vars(names: &[(&str, &str)]) -> Vec<(String, String)> {
    names
        .iter()
        .map(|(n, t)| (n.to_string(), t.to_string()))
        .collect()
}

fn tran_case(double: bool, npoints: usize, rows: usize) -> Case {
    let mut header = RawHeader::for_kind(
        AnalysisKind::Tran,
        "* fsrs test",
        "Fri Oct 16 22:40:23 2026",
        vars(&[
            ("time", "time"),
            ("V(out)", "voltage"),
            ("I(R1)", "device_current"),
        ]),
    );
    header.double = double;
    header.stepped = npoints > 1;
    let shape = RecordShape {
        double,
        complex: false,
        nvars: 3,
        axis_offset: Some(0.0),
        lead: None,
        complex_rows: false,
    };
    let points = (0..npoints)
        .map(|k| {
            (
                store("tran", &["V(out)", "I(R1)"], &tran_rows(rows + k, k)),
                shape,
            )
        })
        .collect();
    Case { header, points }
}

fn ac_case() -> Case {
    let header = RawHeader::for_kind(
        AnalysisKind::Ac,
        "* fsrs ac",
        "Fri Oct 16 22:40:23 2026",
        vars(&[("frequency", "frequency"), ("V(out)", "voltage")]),
    );
    let rows: Vec<(f64, Vec<f64>)> = (0..50)
        .map(|i| {
            let f = 1.0 + (i * i) as f64 * 37.5;
            (f, vec![1.0 / (1.0 + f * f), -f / (1.0 + f * f)])
        })
        .collect();
    let shape = RecordShape {
        double: false,
        complex: true,
        nvars: 2,
        axis_offset: Some(0.0),
        lead: None,
        complex_rows: true,
    };
    Case {
        header,
        points: vec![(store("ac", &["V(out)"], &rows), shape)],
    }
}

/// Stepped `.op`: no axis, the step value is the constant first variable.
fn op_stepped_case() -> Case {
    let mut header = RawHeader::for_kind(
        AnalysisKind::Op,
        "* fsrs op step",
        "Fri Oct 16 22:40:23 2026",
        vars(&[("r", "voltage"), ("V(a)", "voltage"), ("V(b)", "voltage")]),
    );
    header.stepped = true;
    let points = (0..4)
        .map(|k| {
            let shape = RecordShape {
                double: false,
                complex: false,
                nvars: 3,
                axis_offset: None,
                lead: Some(1.0e3 * (k + 1) as f64),
                complex_rows: false,
            };
            let v = 1.0 / (k + 1) as f64;
            (
                store("op", &["V(a)", "V(b)"], &[(0.0, vec![v, 2.0 * v])]),
                shape,
            )
        })
        .collect();
    Case { header, points }
}

fn file_bytes(c: &Case) -> Vec<u8> {
    let parts: Vec<RowsPart<'_>> = c
        .points
        .iter()
        .map(|(s, sh)| RowsPart {
            rows: s,
            axis_offset: sh.axis_offset,
            lead: sh.lead,
        })
        .collect();
    let mut out = Vec::new();
    write_raw_rows(&mut out, &c.header, &parts).expect("file raw");
    out
}

fn feed(hub: &Arc<Hub>, c: &Case, k: usize) -> PointTap {
    let (s, shape) = &c.points[k];
    let mut tap = PointTap::new(Arc::clone(hub), k);
    tap.begin(PointBegin {
        shape: *shape,
        header: (k == 0).then(|| c.header.clone()),
    });
    for (t, r) in s.scale().iter().zip(s.rows()) {
        tap.row_any(*t, r);
    }
    tap
}

/// Stream `c` with the points begun and finished in `order` (all begin first).
fn stream(c: &Case, order: &[usize]) -> Vec<u8> {
    let out = Shared::default();
    let hub = Hub::new(out.clone()).expect("hub");
    if c.points.len() > 1 {
        hub.set_points((0..c.points.len()).map(|k| format!("p={k}")).collect());
    }
    let taps: Vec<(usize, PointTap)> = order.iter().map(|&k| (k, feed(&hub, c, k))).collect();
    for (_, t) in taps {
        t.finish();
    }
    hub.end().expect("END");
    out.bytes()
}

#[test]
fn stream_equals_the_file_raw() {
    for (name, c) in [
        ("tran f32", tran_case(false, 1, 300)),
        ("tran double", tran_case(true, 1, 300)),
        ("tran stepped", tran_case(false, 3, 40)),
        ("ac", ac_case()),
        ("op stepped", op_stepped_case()),
    ] {
        let order: Vec<usize> = (0..c.points.len()).collect();
        let s = stream(&c, &order);
        assert_eq!(to_file_bytes(&s).expect(name), file_bytes(&c), "{name}");
    }
}

#[test]
fn points_out_of_order_stream_in_step_order() {
    for c in [tran_case(false, 4, 30), op_stepped_case()] {
        let want = file_bytes(&c);
        for order in [[3, 2, 1, 0], [1, 3, 0, 2], [2, 0, 3, 1]] {
            let s = stream(&c, &order);
            assert_eq!(to_file_bytes(&s).expect("oracle"), want, "{order:?}");
        }
    }
}

#[test]
fn every_truncation_is_an_error() {
    let c = tran_case(false, 2, 20);
    let s = stream(&c, &[0, 1]);
    for cut in 0..s.len() {
        assert!(to_file_bytes(&s[..cut]).is_err(), "cut at {cut}");
    }
    let mut more = s.clone();
    more.push(0);
    assert!(to_file_bytes(&more).is_err(), "bytes after END");
}

#[test]
fn a_failed_run_ends_with_erro() {
    let c = tran_case(false, 1, 10);
    let out = Shared::default();
    let hub = Hub::new(out.clone()).expect("hub");
    let tap = feed(&hub, &c, 0);
    drop(tap); // the point never finishes
    hub.fail(3, "timestep too small");
    let e = to_file_bytes(&out.bytes()).expect_err("ERRO");
    assert_eq!(e, "ERRO 3: timestep too small");
    assert!(hub.end().is_err(), "END after ERRO");
}

#[test]
fn end_with_a_missing_point_is_an_error() {
    let c = tran_case(false, 2, 10);
    let out = Shared::default();
    let hub = Hub::new(out.clone()).expect("hub");
    hub.set_points(vec!["a".into(), "b".into()]);
    feed(&hub, &c, 0).finish();
    let e = hub.end().expect_err("point 1 missing");
    assert!(e.contains("1 of 2 points"), "{e}");
    assert!(to_file_bytes(&out.bytes()).is_err());
}

/// A writer that accepts `ok` bytes, then fails (a closed pipe).
struct Breaks {
    ok: usize,
}

impl Write for Breaks {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.ok == 0 {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
        }
        let n = b.len().min(self.ok);
        self.ok -= n;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_broken_pipe_breaks_the_hub_loudly() {
    let c = tran_case(true, 1, 60_000); // > 3 blocks of 256 KiB
    let hub = Hub::new(Breaks {
        ok: PREAMBLE_LEN + 100,
    })
    .expect("hub");
    let tap = feed(&hub, &c, 0);
    // the writer thread fails asynchronously; the hub must report it by the end at the latest
    tap.finish();
    let e = hub.end().expect_err("broken pipe");
    assert!(
        e.contains("write failed") && e.contains("pipe closed"),
        "{e}"
    );
    assert!(hub.broken());
}

/// A writer that blocks until opened (a slow reader); counts the frames written.
struct Gate {
    open: Arc<AtomicBool>,
    preamble: bool,
    out: Shared,
}

impl Write for Gate {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.preamble {
            while !self.open.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        self.out.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.preamble = true;
        Ok(())
    }
}

#[test]
fn a_slow_reader_holds_the_producer_back() {
    let c = Arc::new(tran_case(true, 1, 200_000)); // ~12 blocks
    let open = Arc::new(AtomicBool::new(false));
    let out = Shared::default();
    let hub = Hub::new(Gate {
        open: Arc::clone(&open),
        preamble: false,
        out: out.clone(),
    })
    .expect("hub");
    let rows_in = Arc::new(AtomicUsize::new(0));
    let producer = {
        let (hub, c, rows_in) = (Arc::clone(&hub), Arc::clone(&c), Arc::clone(&rows_in));
        std::thread::spawn(move || {
            let (s, shape) = &c.points[0];
            let mut tap = PointTap::new(Arc::clone(&hub), 0);
            tap.begin(PointBegin {
                shape: *shape,
                header: Some(c.header.clone()),
            });
            for (t, r) in s.scale().iter().zip(s.rows()) {
                tap.row_any(*t, r);
                rows_in.fetch_add(1, Ordering::SeqCst);
            }
            tap.finish();
        })
    };
    // (the producer waits inside a send holding the hub's lock: read only the atomics here)
    std::thread::sleep(Duration::from_millis(300));
    let held = rows_in.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        held < 200_000,
        "the producer ran to its end past a blocked reader"
    );
    assert_eq!(rows_in.load(Ordering::SeqCst), held, "producer not held");
    // the queue, one frame in the writer's hand and the block being sent, at most
    let per_block = BLOCK_BYTES.div_ceil(24);
    assert!(
        held <= (QUEUE_FRAMES + 2) * per_block,
        "{held} rows taken while the reader was blocked"
    );
    assert_eq!(out.bytes().len(), PREAMBLE_LEN, "nothing passed the gate");
    open.store(true, Ordering::SeqCst);
    producer.join().expect("producer");
    hub.end().expect("END");
    assert_eq!(to_file_bytes(&out.bytes()).expect("oracle"), file_bytes(&c));
}

#[test]
fn a_block_is_cut_after_its_oldest_row_waited() {
    let c = tran_case(false, 1, 3);
    let out = Shared::default();
    let hub = Hub::new(out.clone()).expect("hub");
    let (s, shape) = &c.points[0];
    let mut tap = PointTap::new(Arc::clone(&hub), 0);
    tap.begin(PointBegin {
        shape: *shape,
        header: Some(c.header.clone()),
    });
    let rows: Vec<_> = s.scale().iter().zip(s.rows()).collect();
    tap.row_any(*rows[0].0, rows[0].1);
    assert_eq!(lock(&hub.st).rows, 0, "one young row stays in the block");
    // the writer advances the epoch once per TICK; one spare tick absorbs scheduling delay
    std::thread::sleep(BLOCK_WAIT + TICK);
    tap.row_any(*rows[1].0, rows[1].1);
    assert_eq!(
        lock(&hub.st).rows,
        2,
        "the waited block went out with the new row"
    );
    tap.row_any(*rows[2].0, rows[2].1);
    tap.finish();
    hub.end().expect("END");
    assert_eq!(to_file_bytes(&out.bytes()).expect("oracle"), file_bytes(&c));
}

#[test]
fn a_block_is_aged_by_the_writer_epoch_not_by_a_clock_on_the_row_path() {
    let c = tran_case(false, 1, 4);
    let out = Shared::default();
    let hub = Hub::new(out.clone()).expect("hub");
    let (s, shape) = &c.points[0];
    let mut tap = PointTap::new(Arc::clone(&hub), 0);
    tap.begin(PointBegin {
        shape: *shape,
        header: Some(c.header.clone()),
    });
    let rows: Vec<_> = s.scale().iter().zip(s.rows()).collect();
    tap.row_any(*rows[0].0, rows[0].1);
    let e0 = hub.epoch.load(Ordering::Relaxed);
    // no time passes, but the epoch moves two ticks: the block is old by the epoch alone
    hub.epoch.fetch_max(e0 + 2, Ordering::Relaxed);
    tap.row_any(*rows[1].0, rows[1].1);
    assert_eq!(lock(&hub.st).rows, 2, "the block went out by the epoch");
    // the epoch stays far ahead of the clock: a new block is aged from the epoch it saw
    hub.epoch.fetch_max(e0 + 1_000_000, Ordering::Relaxed);
    tap.row_any(*rows[2].0, rows[2].1);
    tap.row_any(*rows[3].0, rows[3].1);
    assert_eq!(lock(&hub.st).rows, 2, "a young block stays");
    tap.finish();
    hub.end().expect("END");
    assert_eq!(to_file_bytes(&out.bytes()).expect("oracle"), file_bytes(&c));
}

#[test]
fn columns_differing_from_the_header_fail() {
    let mut c = tran_case(false, 2, 5);
    c.points[1].1.nvars = 2;
    c.points[1].0 = store("tran", &["V(out)"], &tran_rows(5, 1));
    let out = Shared::default();
    let hub = Hub::new(out.clone()).expect("hub");
    hub.set_points(vec!["a".into(), "b".into()]);
    feed(&hub, &c, 0).finish();
    feed(&hub, &c, 1).finish();
    let e = hub.end().expect_err("columns differ");
    assert!(e.contains("columns differ"), "{e}");
}

fn test_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("fsrs-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("test dir");
    d
}

/// Held-spill files of this process left in `dir`.
fn held_files(dir: &std::path::Path) -> usize {
    let pre = format!(".fshold-{}-", std::process::id());
    std::fs::read_dir(dir)
        .expect("dir")
        .filter(|e| {
            e.as_ref()
                .is_ok_and(|e| e.file_name().to_string_lossy().starts_with(&pre))
        })
        .count()
}

/// Write `c` through a live `.raw` file hub at `path` (points begun and finished in `order`).
fn raw_file(c: &Case, order: &[usize], path: &std::path::Path, held: Option<usize>) -> Arc<Hub> {
    let hub = Hub::raw_file(path).expect("raw file hub");
    if let Some(m) = held {
        hub.set_held(m);
    }
    if c.points.len() > 1 {
        hub.set_points((0..c.points.len()).map(|k| format!("p={k}")).collect());
    }
    let taps: Vec<PointTap> = order.iter().map(|&k| feed(&hub, c, k)).collect();
    for t in taps {
        t.finish();
    }
    hub
}

/// The UTF-16 header text at the start of a raw (first 4096 code units).
fn head_text(b: &[u8]) -> String {
    let u: Vec<u16> = b
        .chunks_exact(2)
        .take(4096)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&u)
}

#[test]
fn the_live_raw_file_is_the_file_writers_bytes() {
    let dir = test_dir("rawfile");
    let path = dir.join("d.raw");
    for (name, c) in [
        ("tran f32", tran_case(false, 1, 300)),
        ("tran double", tran_case(true, 1, 300)),
        ("tran long", tran_case(false, 1, 70_000)),
        ("tran stepped", tran_case(false, 3, 40)),
        ("ac", ac_case()),
        ("op stepped", op_stepped_case()),
    ] {
        let order: Vec<usize> = (0..c.points.len()).rev().collect();
        // an old raw of an earlier run is replaced
        std::fs::write(&path, b"old raw, longer than nothing").expect("old");
        raw_file(&c, &order, &path, None).end().expect(name);
        assert!(
            std::fs::read(&path).expect(name) == file_bytes(&c),
            "{name}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn held_points_spill_past_the_bound_and_replay_in_order() {
    // ~3 blocks per point (16-byte records); bounds of about one block, one byte, two blocks:
    // the held points' blocks go to spill files, some stay in memory
    let c = tran_case(false, 4, 40_000);
    let want = file_bytes(&c);
    let dir = test_dir("spill");
    let path = dir.join("d.raw");
    for (order, mem) in [
        ([3, 2, 1, 0], 300 << 10),
        ([1, 3, 0, 2], 1),
        ([2, 0, 3, 1], 600 << 10),
    ] {
        let hub = raw_file(&c, &order, &path, Some(mem));
        let spilled = hub.spilled_blocks();
        assert_eq!(
            held_files(&dir),
            0,
            "{order:?}: spill files removed once replayed"
        );
        hub.end().expect("END");
        assert!(spilled > 0, "{order:?}: nothing spilled");
        assert!(std::fs::read(&path).expect("raw") == want, "{order:?}");
    }
    // the stream form spills alike (in the temp dir); its oracle bytes are the file's
    let out = Shared::default();
    let hub = Hub::new(out.clone()).expect("hub");
    hub.set_held(1);
    hub.set_points((0..4).map(|k| format!("p={k}")).collect());
    let taps: Vec<PointTap> = [3, 1, 2, 0].iter().map(|&k| feed(&hub, &c, k)).collect();
    for t in taps {
        t.finish();
    }
    assert!(hub.spilled_blocks() > 0);
    hub.end().expect("END");
    assert!(
        to_file_bytes(&out.bytes()).expect("oracle") == want,
        "stream"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_failed_run_leaves_no_raw_file() {
    let c = tran_case(false, 3, 40_000);
    let dir = test_dir("rawfail");
    let path = dir.join("d.raw");
    std::fs::write(&path, b"old raw").expect("old");
    let hub = Hub::raw_file(&path).expect("hub");
    hub.set_held(1);
    hub.set_points((0..3).map(|k| format!("p={k}")).collect());
    // point 2 held (spilled), point 0 streams and never finishes
    feed(&hub, &c, 2).finish();
    let tap = feed(&hub, &c, 0);
    drop(tap);
    assert!(hub.spilled_blocks() > 0);
    // A live held spill has no name (nothing survives a kill)
    assert_eq!(held_files(&dir), 0, "live held spill named");
    hub.fail(3, "timestep too small");
    assert!(
        !path.exists(),
        "a failed run leaves no raw (not the old one either)"
    );
    drop(hub);
    assert_eq!(held_files(&dir), 0, "spill files removed");
    // ended before its point began: an error, and no raw
    let hub = Hub::raw_file(&path).expect("hub");
    hub.end().expect_err("a point never began");
    assert!(!path.exists(), "a run without a point writes no raw");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_held_spill_that_cannot_be_written_fails_the_run() {
    // disk-full safety the held spill cannot be created (its directory is gone,
    // as a full or failed disk): the stream breaks with the error, `end` fails, no raw is left
    let c = tran_case(false, 3, 40_000);
    let dir = test_dir("heldfail");
    let path = dir.join("d.raw");
    let hub = Hub::raw_file(&path).expect("hub");
    std::fs::remove_dir_all(&dir).expect("rm dir");
    hub.set_held(1);
    hub.set_points((0..3).map(|k| format!("p={k}")).collect());
    feed(&hub, &c, 2).finish();
    assert!(hub.broken(), "the failed held spill breaks the stream");
    let e = hub.error().expect("error");
    assert!(e.contains("reorder spill"), "{e}");
    let e = hub.end().expect_err("the run fails");
    assert!(e.contains("reorder spill"), "{e}");
    assert!(!path.exists(), "no raw left");
}

#[test]
fn a_killed_run_leaves_a_raw_marked_incomplete() {
    let c = tran_case(false, 1, 70_000);
    let dir = test_dir("rawkill");
    let path = dir.join("d.raw");
    let hub = Hub::raw_file(&path).expect("hub");
    let tap = feed(&hub, &c, 0);
    drop(tap);
    // the writer drains what it got; no END (as when the process is killed)
    let _ = hub.close();
    let b = std::fs::read(&path).expect("raw of the killed run");
    let text = head_text(&b);
    assert!(text.contains("\nNo. Points:   incomplete\n"), "{text}");
    // the completed file has the count in the same width (the same layout)
    let full = file_bytes(&c);
    let ft = head_text(&full);
    let at = |t: &str| t.find("No. Points:").expect("field");
    assert_eq!(at(&text), at(&ft));
    assert!(
        ft.contains(&format!("\nNo. Points: {:>12}\n", 70_000)),
        "{ft}"
    );
    assert!(
        b.len() > full.len() / 2,
        "the rows sent before the kill are in the file"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The devices of a step can stand in another order than those of the first one (`enabled=` of an
/// `@` source): every value goes under its own name, whichever point runs first.
#[test]
fn columns_in_another_order_keep_their_names() {
    let names = ["V(a)", "I(R1)", "I(R1)", "I(C1)"];
    let turned = ["V(a)", "I(C1)", "I(R1)", "I(R1)"];
    let shape = |double: bool, complex: bool| RecordShape {
        double,
        complex,
        nvars: 5,
        axis_offset: Some(0.0),
        lead: None,
        complex_rows: complex,
    };
    let n = |v: &[&str]| -> Vec<String> { v.iter().map(ToString::to_string).collect() };
    for (double, complex) in [(false, false), (true, false), (true, true)] {
        // a value names its point, its column and its row
        let value = |k: usize, c: usize, row: usize| (100 * k + 10 * c + row) as f64;
        let records = |order: &[usize]| -> Vec<Vec<f64>> {
            (0..2)
                .map(|row| {
                    let v = order.iter().map(|&c| value(1, c, row));
                    if complex {
                        v.flat_map(|v| [v, -v]).collect()
                    } else {
                        v.collect()
                    }
                })
                .collect()
        };
        let run = |own: &[&str], order: &[usize], late: bool, spill: bool| {
            let out = Shared::default();
            let hub = Hub::new(out.clone()).expect("hub");
            hub.set_points(vec!["a".into(), "b".into()]);
            if spill {
                hub.set_held(1);
            }
            let mut header = tran_case(double, 1, 1).header;
            (header.double, header.complex) = (double, complex);
            header.vars = (std::iter::once("time").chain(names))
                .map(|v| (v.to_string(), var_type(v).to_string()))
                .collect();
            let point = |k: usize, names: &[&str], rows: &[Vec<f64>]| {
                let mut tap = PointTap::new(Arc::clone(&hub), k);
                hub.columns(k, &n(names));
                tap.begin(PointBegin {
                    shape: shape(double, complex),
                    header: (k == 0).then(|| header.clone()),
                });
                rows.iter()
                    .enumerate()
                    .for_each(|(i, r)| tap.row(i as f64, r));
                tap.finish();
            };
            let first = || point(0, &names, &records(&[0, 1, 2, 3]));
            let second = || point(1, own, &records(order));
            if late {
                second();
                assert_eq!(hub.spilled_blocks() > 0, spill);
                first();
            } else {
                first();
                second();
            }
            hub.end()
                .map(|()| to_file_bytes(&out.bytes()).expect("oracle"))
        };
        let want = run(&names, &[0, 1, 2, 3], false, false).expect("the same order");
        for (late, spill) in [(false, false), (true, false), (true, true)] {
            // (the first I(R1) stays the first one)
            let got = run(&turned, &[0, 3, 1, 2], late, spill).expect("another order");
            assert!(got == want, "{double} {complex} {late} {spill}");
            let other = ["V(a)", "I(R1)", "I(R2)", "I(C1)"];
            let e = run(&other, &[0, 1, 2, 3], late, spill).expect_err("another name");
            assert!(e.contains("no column I(R1)"), "{e}");
        }
    }
}

#[test]
fn rows_in_another_order() {
    let n = |v: &[&str]| -> Vec<String> { v.iter().map(ToString::to_string).collect() };
    for (kind, wide) in [("tran", 1), ("ac", 2)] {
        let row = |t: usize, order: [usize; 3]| -> Vec<f64> {
            (order.iter())
                .flat_map(|c| (0..wide).map(move |i| (100 * t + 10 * c + i) as f64))
                .collect()
        };
        let mut s = RowStore::default();
        s.begin(kind, &n(&["b", "c", "a"]));
        (0..5).for_each(|t| s.row(t as f64, &row(t, [1, 2, 0])));
        s.end();
        let got = s.in_order(&n(&["a", "b", "c"])).expect("the same names");
        assert_eq!((got.len(), got.scale()), (5, s.scale()));
        for (t, r) in got.rows().enumerate() {
            assert_eq!(r.to_f64().to_vec(), row(t, [0, 1, 2]), "{kind} {t}");
        }
        assert!(s.in_order(&n(&["a", "b", "d"])).is_err());
        assert!(s.in_order(&n(&["a", "b"])).is_err());
    }
}
