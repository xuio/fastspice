use super::*;
use std::sync::Mutex;

fn rational(m: usize) -> Rational {
    // one real pole and one pair: three states
    Rational {
        poles: vec![C64::new(-1e9, 0.0), C64::new(-2e8, 3e10)],
        coef: (0..3 * m).map(|k| 1e8 / (k as f64 + 3.0)).collect(),
        d: (0..m).map(|k| 0.1 * k as f64).collect(),
    }
}

fn poles() -> Fit {
    let s0 = vec![0.0, 1.0, 1.0, -0.0];
    Fit {
        form: Form::Poles(Model {
            z0: vec![50.0, 75.0],
            s: rational(4),
            s0: s0.clone(),
            reciprocal: true,
        }),
        z0: vec![50.0, 75.0],
        s0,
        band: (1e6, 2e10),
        points: 400,
        error: 1.25e-4,
        passive: true,
        noise: Some(
            [1e6, 3e9]
                .map(|f| NoisePoint {
                    f,
                    nfmin_db: 0.4,
                    gopt: C64::new(0.3, -0.1),
                    rn: 12.5,
                })
                .to_vec(),
        ),
        source: [7; 32],
        options: "S(0) from the data".into(),
        log: vec!["order 3, µ".into(), String::new()],
        warnings: vec![],
        cached: false,
        long: None,
    }
}

fn line() -> delay::Model {
    delay::Model {
        n: 1,
        w: vec![7.0],
        w_inv: vec![1.0 / 7.0],
        delays: vec![1e-9],
        p: rational(1),
        a: vec![rational(1)],
        c: vec![Rational {
            poles: vec![],
            coef: vec![],
            d: vec![0.0],
        }],
    }
}

fn delayed() -> Fit {
    Fit {
        form: Form::Delay {
            model: line(),
            ports: vec![1, 0],
        },
        ..poles()
    }
}

/// The checksum of changed bytes, so that the checks behind it are reached.
fn sealed(mut v: Vec<u8>) -> Vec<u8> {
    let n = v.len() - SUM;
    let sum = fs_spec::sha256::sha256(&v[..n]);
    v[n..].copy_from_slice(&sum);
    v
}

#[test]
fn models_come_back_bit_for_bit() {
    let none = Fit {
        noise: None,
        ..poles()
    };
    for m in [poles(), delayed(), none] {
        let b = encode(&Ok(m.clone()));
        assert!(is_model(&b));
        let back = decode(&b).unwrap();
        assert_eq!(back, m);
        // -0.0 == 0.0 for `==`, the bytes tell them apart
        assert_eq!(encode(&Ok(back)), b);
        assert!(decode_entry(&b, true).unwrap().unwrap().cached);
    }
    let no = encode(&Err("too large\n".into()));
    assert_eq!(decode_entry(&no, true).unwrap(), Err("too large ".into()));
    assert!(decode(&no).is_err());
}

#[test]
fn lines_come_back_bit_for_bit() {
    let report = delay::Report {
        error: 1e-3,
        at: 2e10,
        modes: vec![(0.1, 1e-9)],
        band: (1e6, 2e10),
        passivity: Correction {
            before: 1.0 + 1e-3,
            after: f64::NAN,
            rounds: 3,
            passive: true,
        },
        fits: 2,
    };
    let all: [LineFit; 4] = [
        Ok((line(), report)),
        Err(delay::Error::Data),
        Err(delay::Error::Modes(3e9)),
        Err(delay::Error::Enough),
    ];
    for r in all {
        let b = encode_line(&r, (1.5e9, 4));
        let (back, extra) = decode_line(&b).unwrap();
        assert_eq!(
            format!("{back:?} {extra:?}"),
            format!("{r:?} (1500000000.0, 4)")
        );
        assert_eq!(encode_line(&back, extra), b);
        assert!(decode(&b).is_err() && decode_entry(&b, true).is_err());
    }
}

#[test]
fn damaged_files_are_refused() {
    for m in [poles(), delayed()] {
        let good = encode(&Ok(m));
        for k in 0..good.len() {
            assert!(decode(&good[..k]).is_err(), "cut at {k}");
            let mut v = good.clone();
            v[k] ^= 0x41;
            assert!(decode(&v).is_err(), "changed at {k}");
            // with a right checksum: any answer, but no panic and no huge allocation
            let _ = decode(&sealed(v.clone()));
            v[k] = 0xff;
            let _ = decode(&sealed(v));
        }
    }
}

#[test]
fn wrong_content_is_named() {
    let why = |m: Fit| decode(&encode(&Ok(m))).unwrap_err().msg;
    let with = |f: &dyn Fn(&mut Model)| {
        let mut m = poles();
        let Form::Poles(p) = &mut m.form else {
            unreachable!()
        };
        f(p);
        m
    };
    assert!(why(with(&|p| p.s.poles[0].re = 1.0)).contains("not stable"));
    assert!(why(with(&|p| p.s.coef[2] = f64::NAN)).contains("not finite"));
    assert!(why(with(&|p| p.s.coef.truncate(11))).contains("wrong length"));
    let z0 = vec![50.0, -1.0];
    assert!(why(Fit { z0, ..poles() }).contains("reference"));
    let mut twice = delayed();
    if let Form::Delay { ports, .. } = &mut twice.form {
        *ports = vec![0, 0];
    }
    assert!(why(twice).contains("ports"));
    let mut back = poles();
    if let Some(n) = &mut back.noise {
        n[1].f = 1e5;
    }
    assert!(why(back).contains("do not rise"));
    // format 1 ends before the noise data
    let mut old = encode(&Ok(Fit {
        noise: None,
        ..poles()
    }));
    old.drain(old.len() - SUM - 8..old.len() - SUM);
    old[8] = 1;
    let n = (old.len() - HEAD - SUM) as u64;
    old[16..24].copy_from_slice(&n.to_le_bytes());
    let old = decode(&sealed(old)).unwrap();
    assert!(old.noise.is_none() && old.s0 == poles().s0);
    let mut newer = encode(&Ok(poles()));
    newer[8] = FORMAT as u8 + 1;
    assert!(decode(&sealed(newer)).unwrap_err().msg.contains("newer"));
    assert!(
        decode(b"# HZ S RI R 50")
            .unwrap_err()
            .msg
            .contains("no model file")
    );
}

#[test]
fn a_line_is_seen_with_the_references_of_its_ports() {
    let one = Fit {
        z0: vec![50.0, 50.0],
        ..delayed()
    };
    for f in [1e7, 3e9] {
        let want = convert::renormalize_matrix(&one.eval(f), None, &one.z0, &[50.0, 75.0]).0;
        assert_eq!(delayed().eval(f), want);
        assert_ne!(one.eval(f), want);
    }
}

#[test]
fn key_holds_every_bit() {
    let k = key("snp", &[1, 2, 3]);
    assert_ne!(k, key("snp", &[1, 2, 4]));
    assert_ne!(k, key("line", &[1, 2, 3]));
    assert_eq!(k, key("snp", &[1, 2, 3]));
}

/// A disk in memory whose first entry is damaged.
struct Shelf(Mutex<Vec<(Key, Vec<u8>)>>);

impl Disk for &'static Shelf {
    fn get(&self, key: &Key) -> Option<Vec<u8>> {
        let all = self.0.lock().unwrap();
        all.iter().rev().find(|e| e.0 == *key).map(|e| e.1.clone())
    }
    fn put(&self, key: &Key, bytes: &[u8]) {
        self.0.lock().unwrap().push((*key, bytes.to_vec()));
    }
    fn claim(&self, _: &Key, wait: &dyn Fn()) -> (Option<Box<dyn Any>>, bool) {
        wait();
        (None, false)
    }
}

#[test]
fn a_damaged_entry_is_a_new_fit() {
    static SHELF: Shelf = Shelf(Mutex::new(Vec::new()));
    set_disk(Box::new(&SHELF));
    let slow = || {
        std::thread::sleep(2 * WORTH);
        Ok(poles())
    };
    let ask = |make: &dyn Fn() -> Result<Fit, String>| {
        kept("test", &[1], decode_entry, encode, make).unwrap()
    };
    Disk::put(&&SHELF, &key("test", &[1]), b"FSMODEL\nnothing");
    assert!(!ask(&slow).cached);
    let again = ask(&|| unreachable!());
    assert!(again.cached);
    assert_eq!(encode(&Ok(again)), encode(&Ok(poles())));
    // a short fit is not worth a file
    let n = SHELF.0.lock().unwrap().len();
    assert!(kept("test", &[2], decode_entry, encode, || Ok(poles())).is_ok());
    assert_eq!(SHELF.0.lock().unwrap().len(), n);
    // from here on this process keeps its fits for its workers
    a_fit_taken_over_is_not_made_again();
}

/// What a process with workers hands over is the same model, says the same about the cache, and is not fitted again.
fn a_fit_taken_over_is_not_made_again() {
    let slow = || {
        std::thread::sleep(2 * WORTH);
        Ok(poles())
    };
    hand_over();
    let from = handed(0).len();
    let n = made();
    let m = kept("hand", &[7], decode_entry, encode, slow).unwrap();
    assert_eq!(made(), n + 1);
    let k = key("hand", &[7]);
    let h = handed(from).into_iter().find(|h| h.key == k);
    let h = h.expect("handed over");
    assert!(!m.cached && !h.cached && h.bytes[..] == encode(&Ok(poles()))[..]);
    // as a worker gets it
    for (n, cached) in [(8, false), (9, true)] {
        let key = key("hand", &[n]);
        take_over(Handed {
            key,
            cached,
            ..h.clone()
        });
        let m = kept("hand", &[n], decode_entry, encode, || unreachable!()).unwrap();
        assert_eq!(m.cached, cached);
    }
    // a damaged one is a new fit
    let (key, bytes) = (key("hand", &[10]), b"FSMODEL\nnothing"[..].into());
    take_over(Handed {
        key,
        cached: false,
        bytes,
    });
    assert!(kept("hand", &[10], decode_entry, encode, || Ok(poles())).is_ok());
}
