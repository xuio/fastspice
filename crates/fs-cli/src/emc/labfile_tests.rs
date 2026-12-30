//! Files written by hand after the manuals of the makers, and what people type themselves.

use super::*;

fn ok(text: &str, h: &Hints) -> LabTable {
    read(text.as_bytes(), "f", h).unwrap_or_else(|e| panic!("{e}\n{text}"))
}

fn no(text: &str, h: &Hints) -> String {
    read(text.as_bytes(), "f", h).expect_err(text)
}

fn none() -> Hints {
    Hints::default()
}

/// What a file has to say when it says nothing.
fn all() -> Hints {
    Hints {
        unit: Some("dBuV".into()),
        detector: Some(Detector::Peak),
        frequency: Some("MHz".into()),
        ..none()
    }
}

/// The trace export of a Rohde & Schwarz receiver (manual, "Structure of the ASCII file").
const TRACE: &str = "Type;OWN 1;\nVersion;1.00;\nDate;29.Dec 2026;\nMode;Receiver;\n\
    Start;150000.000000;Hz\nStop;30000000.000000;Hz\nx-Axis;LOG;\nDetector;AVERAGE;\nScan Count;1;\n\
    Transducer;NET1;\nScan 1:\nStart;150000.000000;Hz\nStep;4000.000000;Hz\nRBW;9000.000000;Hz\n\
    Meas Time;0.001000;s\nPreamp;0.000000;dB\nTrace 1:\nTrace Mode;CLR/WRITE;\nx-Unit;Hz;\n\
    y-Unit;dB\u{b5}V;\nValues;4;\n150000.000000;15.604355;\n154000.000000;13.236252;\n\
    158000.000000;-1.907021;\n162000.000000;12.5;\n";

#[test]
fn receiver_trace_with_point_and_comma() {
    let t = ok(TRACE, &none());
    assert_eq!(t.points.len(), 4);
    assert_eq!(t.points[2], (158000.0, -1.907021));
    assert_eq!(
        (t.unit, t.detector, t.rbw),
        ("dBuV", Detector::Average, Some(9e3))
    );
    let said = t.said.join("\n");
    assert!(
        said.contains("decimal point") && said.contains("\"NET1\""),
        "{said}"
    );
    let comma = TRACE.replace("1.00;", "1,00;").replace("000000", "000,000");
    let comma = comma
        .replace(".000,000", ",000000")
        .replace("15.60", "15,60");
    let comma = comma
        .replace("13.23", "13,23")
        .replace("-1.90", "-1,90")
        .replace("12.5", "12,5");
    let u = ok(&comma, &none());
    assert_eq!((u.points, u.rbw), (t.points, t.rbw), "{comma}");
    // one byte for the micro sign, as older instruments write it; UTF-16 of a PC program
    let old: Vec<u8> = TRACE.chars().map(|c| c as u8).collect();
    assert_eq!(read(&old, "f", &none()).unwrap().unit, "dBuV");
    let wide: Vec<u8> = [0xff, 0xfe]
        .into_iter()
        .chain(TRACE.encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    assert_eq!(read(&wide, "f", &none()).unwrap().points.len(), 4);
}

/// Final results: number of the trace, frequency, level, margin, phase, protective earth.
#[test]
fn receiver_final_results() {
    let f = "Type;OWN 1;\nMode;Receiver;\nStart;150000;Hz\nTRACE 1 FINAL:\nTrace Mode;CLR/WRITE;\n\
        Final Detector, QUASI PEAK;\nx-Unit;Hz;\ny-Unit;dBuV;\nFinal Meas Time;1.000000;s\n\
        Margin;6.000000;s\nValues;3;\n2;154000.000000;81.638535;15.638535;N;GND\n\
        1;1018000.000000;58.689873;-1.310127;L1;GND\n1;158000.000000;86.563789;7.563789;N;GND\n";
    let t = ok(f, &none());
    assert_eq!(t.points[1], (158000.0, 86.563789));
    assert_eq!((t.unit, t.detector), ("dBuV", Detector::Quasi));
}

#[test]
fn two_traces_and_auto_peak() {
    let two = format!(
        "{TRACE}Trace 2:\nTrace Mode;MAX HOLD;\nDetector;MAX PEAK;\nx-Unit;Hz;\ny-Unit;dBuV;\nValues;3;\n1e6;30.5;\n2e6;31.5;\n3e6;32;\n"
    );
    let e = no(&two, &none());
    assert!(e.contains("2 tables") && e.contains("MAX PEAK"), "{e}");
    let h = Hints {
        trace: Some(2),
        ..none()
    };
    assert_eq!(ok(&two, &h).points[0], (1e6, 30.5));
    let h = Hints {
        detector: Some(Detector::Peak),
        ..none()
    };
    assert_eq!(ok(&two, &h).points[0], (1e6, 30.5));
    // the analyzer gives the highest and the lowest value of a point, in dBm
    let a = "Mode;Spectrum;\nDetector;AUTOPEAK;\nTrace 1:;;\nx-Unit;Hz;\ny-Unit;dBm;\nValues;3;\n\
             10000;-10.3;-15.7\n10180;-11.5;-16.9\n10360;-12.0;-17.4\n";
    assert!(no(a, &none()).contains("impedance = 50"));
    let t = ok(
        a,
        &Hints {
            impedance: Some(50.0),
            ..none()
        },
    );
    assert!((t.points[0].1 - (106.9897 - 10.3)).abs() < 1e-3 && t.unit == "dBuV");
    assert!(t.said.join(" ").contains("106.99 dB added"), "{:?}", t.said);
    assert!(
        ok(&format!("Input Impedance;50;Ohm\n{a}"), &none())
            .said
            .join(" ")
            .contains("from the file")
    );
}

/// The columns of the result tables in reports: order and names differ.
#[test]
fn result_tables_of_test_software() {
    let f = "Final_Result\n\nFrequency (MHz)\tQuasiPeak (dB\u{b5}V)\tCAverage (dB\u{b5}V)\tLimit (dB\u{b5}V)\tMargin (dB)\t\
        Meas. Time (ms)\tBandwidth (kHz)\tLine\tCorr. (dB)\n\
        0.150000\t45.30\t---\t66.00\t20.70\t15 000.0\t9.000\tL1\t19.9\n\
        0.154500\t---\t30.10\t55.75\t25.65\t15 000.0\t9.000\tN\t19.9\n\
        4.686000\t29.90\t---\t56.00\t26.10\t15 000.0\t9.000\tL1\t19.9\n\
        7.100000\t28.00\t---\t60.00\t32.00\t15 000.0\t9.000\tL1\t19.9\n\nRemark: end\n";
    let e = no(f, &none());
    assert!(
        e.contains("\"QuasiPeak") && e.contains("\"CAverage") && !e.contains("Limit"),
        "{e}"
    );
    let h = Hints {
        detector: Some(Detector::Quasi),
        ..none()
    };
    let t = ok(f, &h);
    assert_eq!(t.points, [(0.15e6, 45.3), (4.686e6, 29.9), (7.1e6, 28.0)]);
    assert!(t.said.join(" ").contains("Corr. (dB)"), "{:?}", t.said);
    let h = Hints {
        column: Some("caverage".into()),
        ..none()
    };
    assert!(no(f, &h).contains("fewer than 3"));
}

/// Metadata, `DATA`, pairs.
#[test]
fn metadata_and_data() {
    let f = "Trace\nOwn 1\nTrace Type,MaxHold\nDetector,Average\nX Axis Unit,Hz\nY Axis Unit,dBuV\n\
             Number of Points,3\nStart Frequency,150000\nStop Frequency,450000\nRBW,9000\nDATA\n\
             150000,45.25\n300000,38.5\n450000,30\n";
    let t = ok(f, &none());
    assert_eq!((t.points[1], t.detector), ((3e5, 38.5), Detector::Average));
}

/// Every separator with every decimal sign that goes with it, every unit of the frequency.
#[test]
fn any_table() {
    let rows = [(0.15, 45.5), (1.25, -3.25), (30.0, 38.0)];
    for (sep, comma) in [
        (";", false),
        (";", true),
        ("\t", false),
        ("\t", true),
        ("  ", false),
        (" ", true),
        (",", false),
        (" ; ", true),
    ] {
        for (unit, k) in [("Hz", 1e6), ("kHz", 1e3), ("MHz", 1.0), ("GHz", 1e-3)] {
            let n = |v: f64| match comma {
                true => format!("{v}").replace('.', ","),
                false => format!("{v}"),
            };
            for form in 0..4 {
                let mut f = String::from("my scan\n");
                if form == 0 {
                    f += &format!("Frequency ({unit}){sep}Peak (dBuV)\n");
                } else if form == 1 {
                    f += &format!("Freq{sep}Peak\n{unit}{sep}dBuV\n");
                } else if form == 2 {
                    f += "Detector: Peak\nUnit: dBuV\n";
                }
                for (a, b) in rows {
                    f += &match form {
                        2 => format!("{}{sep}{unit}{sep}{}\n", n(a * k), n(b)),
                        3 => format!("{} {unit}{sep}{} dBuV\n", n(a * k), n(b)),
                        _ => format!("{}{sep}{}\n", n(a * k), n(b)),
                    };
                }
                f += "end of the file, printed 2026\n";
                let h = Hints {
                    detector: Some(Detector::Peak),
                    ..none()
                };
                let t = ok(&f, &h);
                for (p, r) in t.points.iter().zip(rows) {
                    assert!(
                        (p.0 / (r.0 * 1e6) - 1.0).abs() < 1e-12 && p.1 == r.1,
                        "{p:?} {r:?}\n{f}"
                    );
                }
                assert_eq!((t.points.len(), t.unit), (3, "dBuV"));
            }
        }
    }
}

#[test]
fn what_is_not_said_is_asked() {
    let f = "0.15;45.5\n1.2;40\n30;38.1\n";
    assert!(no(f, &none()).contains("frequency = "));
    let mut h = all();
    assert_eq!(ok(f, &h).points[0], (0.15e6, 45.5));
    h.unit = None;
    assert!(no(f, &h).contains("unit = "));
    let mut h = all();
    h.detector = None;
    assert!(no(f, &h).contains("detector = "));
    assert!(no(&format!("Detector;RMS\n{f}"), &h).contains("only peak"));
    // the comma can be both
    let c = "150,000;45\n160,000;46\n170,000;47\n";
    assert!(no(c, &all()).contains("decimal = "));
    let mut h = all();
    h.decimal = Some(',');
    assert_eq!(ok(c, &h).points[0].0, 150e6);
    h.decimal = Some('.');
    h.frequency = Some("Hz".into());
    assert_eq!(ok(c, &h).points[0].0, 150e3);
    assert!(no("0,15,45,3\n0,16,44,1\n0,17,43,2\n", &all()).contains("semicolon"));
    // several levels
    let s = "1;40.5;30.5\n2;41;31\n3;42;32\n";
    assert!(no(s, &all()).contains("column = "));
    let mut h = all();
    h.column = Some("3".into());
    assert_eq!(ok(s, &h).points[0].1, 30.5);
}

#[test]
fn refused_and_broken() {
    for (b, what) in [
        (&b"%PDF-1.7 abc"[..], "PDF"),
        (b"PK\x03\x04zzzz", "spreadsheet"),
        (b"a\0b\0\x01\x02", "binary"),
        (b"", "no table"),
        (b"hello\nworld 5\n", "no table"),
    ] {
        let e = read(b, "f", &none()).unwrap_err();
        assert!(e.contains(what), "{e}");
    }
    assert!(
        read(&vec![b' '; MOST_BYTES + 1], "f", &none())
            .unwrap_err()
            .contains("larger")
    );
    let rows = "1;40.5\n2;41\n3;42\n";
    for (f, line) in [
        (format!("{rows}4;4x\n{rows}"), "line 4"),
        (format!("{rows}4\n"), "line 4"),
        (format!("{rows}5;999\n6;1\n7;1\n"), "line 4"),
        ("1;40.5\n-2;41\n3;42\n".into(), "line 2"),
    ] {
        let e = no(&f, &all());
        assert!(e.contains(line), "{e}");
    }
}

/// Cut, doubled and changed bytes: an answer or a message, never a panic.
#[test]
fn mutated_files() {
    let mut x = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = |n: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % n as u64) as usize
    };
    let texts = [
        TRACE,
        "Frequency (MHz)\tQuasiPeak (dB\u{b5}V)\n0,15\t45,3\n1,2 MHz\t---\n3\t4\n5\t6\n",
        "# f level\n1 2 3\n4 5 6\n7 8 9\n",
    ];
    let signs = b";,\t .-+eE0159\n\"(\xb5\xffzH";
    for i in 0..1500 {
        let mut b = texts[i % 3].as_bytes().to_vec();
        for _ in 0..=next(6) {
            let at = next(b.len().max(1));
            match next(4) {
                _ if b.is_empty() => b.push(b'1'),
                0 => b[at] = signs[next(signs.len())],
                1 => b.insert(at, signs[next(signs.len())]),
                2 => {
                    b.remove(at);
                }
                _ => b.truncate(at.max(1)),
            }
        }
        for h in [
            none(),
            all(),
            Hints {
                column: Some("2".into()),
                decimal: Some(','),
                trace: Some(1),
                ..all()
            },
        ] {
            if let Ok(t) = read(&b, "f", &h) {
                assert!(t.points.iter().all(|p| p.0 > 0.0 && p.1.is_finite()));
            }
        }
    }
}
