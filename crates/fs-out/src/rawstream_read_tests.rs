use super::*;
use crate::raw::{RowsPart, write_raw_rows};
use crate::rows::RowStore;
use fs_ir::output::RowSink;

#[path = "rawstream_testenc.rs"]
mod enc;

/// A named mutation of the encoder for the table-driven rejection tests.
type Case<'a> = (&'a str, &'a dyn Fn(&mut enc::Builder, &[u8]));

/// A transient file raw of `runs[i]` rows per `.step` point, `nc` value columns.
fn file_raw(nc: usize, runs: &[usize], double: bool) -> Vec<u8> {
    let cols: Vec<String> = (0..nc).map(|i| format!("V(n{i})")).collect();
    let stores: Vec<RowStore> = runs
        .iter()
        .enumerate()
        .map(|(p, &n)| {
            let mut s = RowStore::new();
            s.begin("tran", &cols);
            for k in 0..n {
                let t = k as f64 * 1e-6;
                let v: Vec<f64> = (0..nc)
                    .map(|i| fs_libm::sin(t * 1e5 + i as f64 + p as f64) * 1.000_000_1)
                    .collect();
                s.row(t, &v);
            }
            s.end();
            s
        })
        .collect();
    let mut vars = vec![("time".to_string(), "time".to_string())];
    vars.extend((0..nc).map(|i| (format!("V(n{i})"), "voltage".to_string())));
    let mut h = RawHeader::for_kind(crate::AnalysisKind::Tran, "t", "d", vars);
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
    out
}

/// A source that returns at most one byte per read (a slow pipe).
struct Trickle<'a>(&'a [u8]);
impl Read for Trickle<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.0.is_empty() || buf.is_empty() {
            return Ok(0);
        }
        buf[0] = self.0[0];
        self.0 = &self.0[1..];
        Ok(1)
    }
}

type Items = (Vec<(u64, String)>, Vec<Vec<u8>>);

fn drain<R: Read>(r: R) -> Result<Items, ReadError> {
    let mut s = RawSource::open(r)?;
    let (mut steps, mut recs) = (Vec::new(), Vec::new());
    while let Some(it) = s.next_item()? {
        match it {
            Item::Step { index, label } => steps.push((index, label.to_string())),
            Item::Record(r) => recs.push(r.to_vec()),
        }
    }
    Ok((steps, recs))
}

fn err<T>(r: Result<T, ReadError>) -> ReadError {
    match r {
        Ok(_) => panic!("expected an error"),
        Err(e) => e,
    }
}

fn is_trunc(e: &ReadError) -> bool {
    matches!(e, ReadError::Truncated(_))
}
fn is_bad(e: &ReadError) -> bool {
    matches!(e, ReadError::Bad(_))
}

/// The stream gives the file raw's records, the STEP frames in order, both forms read from a
/// one-byte-per-read source as from a slice (f32 and double, stepped and not).
#[test]
fn stream_and_file_give_the_same_records() {
    for (nc, runs, double, block) in [
        (3, vec![10], false, 4),
        (2, vec![5, 0, 7], true, 3),
        (4, vec![9, 9], false, 100),
    ] {
        let file = file_raw(nc, &runs, double);
        let labels = ["a=1", "a=2 b=3", ""];
        let st = enc::encode(&file, &runs, &labels, block);
        let (fs, fr) = drain(&file[..]).unwrap();
        let (ss, sr) = drain(&st[..]).unwrap();
        assert!(fs.is_empty());
        assert_eq!(fr, sr);
        assert_eq!(sr.len(), runs.iter().sum::<usize>());
        if runs.len() > 1 {
            let want: Vec<(u64, String)> = (0..runs.len())
                .map(|i| (i as u64, labels[i].to_string()))
                .collect();
            assert_eq!(ss, want);
        } else {
            assert!(ss.is_empty());
        }
        assert_eq!(drain(Trickle(&st)).unwrap(), (ss, sr));
        assert_eq!(drain(Trickle(&file)).unwrap().1, fr);
        let s = RawSource::open(&st[..]).unwrap();
        assert_eq!(s.form, Form::Stream { minor: 0 });
        assert_eq!(s.rec, if double { 8 * (nc + 1) } else { 8 + 4 * nc });
    }
}

/// Every proper prefix of a complete stream (and of a failed one) is TRUNCATED, never a
/// shorter result; the whole stream reads.
#[test]
fn every_cut_is_truncated() {
    let file = file_raw(2, &[3, 2], false);
    let st = enc::encode(&file, &[3, 2], &["x=1", "x=2"], 2);
    assert!(drain(&st[..]).is_ok());
    for cut in 0..st.len() {
        let e = err(drain(&st[..cut]));
        assert!(is_trunc(&e), "cut {cut}: {e}");
    }
    let (mut b, body) = enc::Builder::from_file_raw(&file, 5);
    b.head();
    b.step("x=1");
    b.rows(&body[..2 * b.rec]);
    b.erro(1, "boom");
    let n = b.out.len();
    assert!(matches!(err(drain(&b.out[..])), ReadError::Failed { .. }));
    for cut in 0..n {
        let e = err(drain(&b.out[..cut]));
        assert!(is_trunc(&e), "ERRO cut {cut}: {e}");
    }
}

/// An unknown frame with the optional flag is skipped (and counted in END's frames); one
/// without it is UNSUPPORTED; another major version is UNSUPPORTED, a later minor reads, and
/// trailing payload bytes of known frames are ignored.
#[test]
fn version_and_unknown_frames() {
    let file = file_raw(2, &[4], true);
    let (fr, recs) = drain(&file[..]).unwrap();
    assert!(fr.is_empty());
    let build = |extra: &dyn Fn(&mut enc::Builder)| {
        let (mut b, body) = enc::Builder::from_file_raw(&file, 4);
        b.head();
        b.rows(&body[..2 * b.rec]);
        extra(&mut b);
        b.rows(&body[2 * b.rec..]);
        b.end(false);
        b.out
    };
    let st = build(&|b| b.push(b"PROG", FLAG_OPTIONAL, &[7u8; 40]));
    assert_eq!(drain(&st[..]).unwrap().1, recs);
    let st = build(&|b| b.push(b"PROG", FLAG_OPTIONAL | 0x80, &[]));
    assert_eq!(drain(&st[..]).unwrap().1, recs);
    let st = build(&|b| b.push(b"PROG", 0, &[7u8; 40]));
    assert!(matches!(err(drain(&st[..])), ReadError::Unsupported(_)));
    // major 2 refused, minor 5 read
    let mut st = enc::encode(&file, &[4], &[], 3);
    st[8] = 2;
    assert!(matches!(err(drain(&st[..])), ReadError::Unsupported(_)));
    st[8] = 1;
    st[10] = 5;
    let s = RawSource::open(&st[..]).unwrap();
    assert_eq!(s.form, Form::Stream { minor: 5 });
    assert_eq!(drain(&st[..]).unwrap().1, recs);
    // trailing payload bytes of ROWS (beyond its n records) and of END are ignored
    let (mut b, body) = enc::Builder::from_file_raw(&file, 4);
    b.head();
    let mut p = Vec::new();
    p.extend_from_slice(&0u64.to_le_bytes());
    p.extend_from_slice(&4u32.to_le_bytes());
    p.extend_from_slice(&0u32.to_le_bytes());
    p.extend_from_slice(&body);
    p.extend_from_slice(&[9u8; 13]);
    b.push(b"ROWS", 0, &p);
    b.rows = 4;
    let mut e = b.end_payload(false);
    e.extend_from_slice(&[1u8; 8]);
    b.push(b"END\0", 0, &e);
    assert_eq!(drain(&b.out[..]).unwrap().1, recs);
}

/// END counts must match what was read; nothing may follow the terminal frame.
#[test]
fn end_checks() {
    let file = file_raw(1, &[2, 3], false);
    for field in 0..4 {
        let (mut b, body) = enc::Builder::from_file_raw(&file, 5);
        b.head();
        b.step("");
        b.rows(&body[..2 * b.rec]);
        b.step("");
        b.rows(&body[2 * b.rec..]);
        let mut p = b.end_payload(true);
        p[8 * field] ^= 1;
        b.push(b"END\0", 0, &p);
        let e = err(drain(&b.out[..]));
        assert!(is_bad(&e), "field {field}: {e}");
    }
    let mut st = enc::encode(&file, &[2, 3], &[], 10);
    assert!(drain(&st[..]).is_ok());
    st.push(0);
    assert!(is_bad(&err(drain(&st[..]))));
}

/// HEAD fields are checked against the header text; ordering rules of STEP and ROWS.
#[test]
fn head_and_order_checks() {
    let file = file_raw(2, &[3], false);
    let one = |f: &dyn Fn(&mut enc::Builder, &[u8])| {
        let (mut b, body) = enc::Builder::from_file_raw(&file, 3);
        f(&mut b, &body);
        drain(&b.out[..])
    };
    let full = |b: &mut enc::Builder, body: &[u8]| {
        b.head();
        b.rows(body);
        b.end(false);
    };
    assert!(one(&full).is_ok());
    for (what, fix) in [
        (
            "nvars",
            &(|b: &mut enc::Builder| b.nvars += 1) as &dyn Fn(&mut enc::Builder),
        ),
        ("form", &|b: &mut enc::Builder| b.form = 1),
        ("header end", &|b: &mut enc::Builder| {
            b.header.truncate(b.header.len() - 2)
        }),
    ] {
        let e = err(one(&|b, body| {
            fix(b);
            full(b, body)
        }));
        assert!(is_bad(&e), "{what}: {e}");
    }
    // a wrong record length: patch the HEAD field in place
    let mut st = enc::encode(&file, &[3], &[], 3);
    st[16 + 16 + 4] ^= 4;
    assert!(is_bad(&err(drain(&st[..]))));
    // rows out of order, empty ROWS, STEP in an unstepped run, a second HEAD, a payload above
    // the bound, a first frame that is not HEAD
    let cases: [Case; 6] = [
        ("gap", &|b, body| {
            b.head();
            b.rows = 1;
            b.rows(body);
            b.end(false);
        }),
        ("empty rows", &|b, _| {
            b.head();
            let mut p = 0u64.to_le_bytes().to_vec();
            p.extend_from_slice(&[0u8; 8]);
            b.push(b"ROWS", 0, &p);
        }),
        ("step unstepped", &|b, body| {
            b.head();
            b.step("");
            b.rows(body);
            b.end(false);
        }),
        ("two heads", &|b, _| {
            b.head();
            b.head();
        }),
        ("huge", &|b, _| {
            b.head();
            b.out.extend_from_slice(b"ROWS");
            b.out.extend_from_slice(&0u32.to_le_bytes());
            b.out.extend_from_slice(&((256u64 << 20) + 1).to_le_bytes());
        }),
        ("no head", &|b, body| b.rows(body)),
    ];
    for (what, f) in cases {
        let e = err(one(f));
        assert!(is_bad(&e), "{what}: {e}");
    }
    // stepped: ROWS before the first STEP, a STEP index or first row out of order
    let file = file_raw(1, &[2, 2], false);
    let two = |f: &dyn Fn(&mut enc::Builder, &[u8])| {
        let (mut b, body) = enc::Builder::from_file_raw(&file, 4);
        b.head();
        f(&mut b, &body);
        drain(&b.out[..])
    };
    let cases: [Case; 3] = [
        ("rows first", &|b, body| b.rows(&body[..b.rec])),
        ("step index", &|b, _| {
            b.steps = 1;
            b.step("")
        }),
        ("step first row", &|b, _| {
            b.rows = 2;
            b.step("")
        }),
    ];
    for (what, f) in cases {
        let e = err(two(f));
        assert!(is_bad(&e), "{what}: {e}");
    }
}

/// ERRO is a failure with the exit code and message, never a result; its row count is
/// checked against the rows read.
#[test]
fn erro_is_a_failure() {
    let file = file_raw(1, &[4], false);
    let (mut b, body) = enc::Builder::from_file_raw(&file, 4);
    b.head();
    b.rows(&body[..2 * b.rec]);
    b.erro(7, "Error: timestep too small");
    match err(drain(&b.out[..])) {
        ReadError::Failed {
            code,
            rows,
            message,
            note,
        } => {
            assert_eq!((code, rows), (7, 2));
            assert_eq!(message, "Error: timestep too small");
            assert!(note.is_empty(), "{note}");
        }
        e => panic!("{e}"),
    }
    b.rows = 3;
    b.erro(-2, "x");
    // a second terminal frame after ERRO: still the failure, with a note
    match err(drain(&b.out[..])) {
        ReadError::Failed { code, note, .. } => {
            assert_eq!(code, 7);
            assert!(note.contains("after the ERRO"), "{note}");
        }
        e => panic!("{e}"),
    }
    let (mut b, _) = enc::Builder::from_file_raw(&file, 4);
    b.head();
    b.rows = 1;
    b.erro(1, "m");
    match err(drain(&b.out[..])) {
        ReadError::Failed { note, .. } => assert!(note.contains("1 rows sent"), "{note}"),
        e => panic!("{e}"),
    }
}

/// A run that fails before its header sends a lone `ERRO` in place of `HEAD` (`Hub::fail`
/// before `HEAD`): the failure with its code and message, not a format error.
#[test]
fn a_lone_erro_is_a_failure() {
    let file = file_raw(1, &[4], false);
    let (mut b, _) = enc::Builder::from_file_raw(&file, 4);
    b.erro(2, "Error: cannot open the deck");
    match err(RawSource::open(&b.out[..])) {
        ReadError::Failed {
            code,
            rows,
            message,
            note,
        } => {
            assert_eq!((code, rows), (2, 0));
            assert_eq!(message, "Error: cannot open the deck");
            assert!(note.is_empty(), "{note}");
        }
        e => panic!("{e}"),
    }
    // a lone ERRO that claims rows, or with bytes after it: still the failure, with a note
    let (mut b, _) = enc::Builder::from_file_raw(&file, 4);
    b.rows = 3;
    b.erro(1, "m");
    b.erro(1, "m");
    match err(RawSource::open(&b.out[..])) {
        ReadError::Failed { code, note, .. } => {
            assert_eq!(code, 1);
            assert!(note.contains("3 rows sent, 0 were read"), "{note}");
            assert!(note.contains("after the ERRO"), "{note}");
        }
        e => panic!("{e}"),
    }
    // a lone ERRO cut inside its payload is truncated
    let (mut b, _) = enc::Builder::from_file_raw(&file, 4);
    b.erro(2, "x");
    let cut = b.out.len() - 1;
    assert!(is_trunc(&err(RawSource::open(&b.out[..cut]))));
}
