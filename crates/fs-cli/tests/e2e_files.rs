//! Files that a deck names: `.step ... file=`, `.savebias`, `.loadbias`, `wavefile=`, `.wave`.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A directory of its own with the files of one test.
struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-e2e-files-{name}-{}", common::tmp_tag()));
        std::fs::create_dir_all(d.join("sub")).unwrap();
        Dir(d)
    }
    fn put(&self, name: &str, bytes: impl AsRef<[u8]>) -> &Dir {
        std::fs::write(self.0.join(name), bytes).unwrap();
        self
    }
    /// Runs `deck` (its cards without title and `.end`): exit code, stderr, log.
    fn run(&self, deck: &str, args: &[&str]) -> (i32, String, String) {
        self.put("t.net", format!("* t\n{deck}\n.end\n"));
        let deck: &Path = &self.0.join("t.net");
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("-b")
            .args(args)
            .arg(deck)
            .output_timeout()
            .expect("spawn fastspice");
        let log = std::fs::read(deck.with_extension("log")).unwrap_or_default();
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stderr).into_owned(),
            fs_out::log::decode_log(&log),
        )
    }
    fn ok(&self, deck: &str, args: &[&str]) -> String {
        let (code, err, log) = self.run(deck, args);
        assert_eq!(code, 0, "{err}\n{log}");
        log
    }
    fn get(&self, name: &str) -> String {
        let b = std::fs::read(self.0.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        String::from_utf8(b).unwrap()
    }
    fn has(&self, name: &str) -> bool {
        self.0.join(name).exists()
    }
}

/// The value of `V(node)` in a bias file.
fn v(text: &str, node: &str) -> f64 {
    let at = text.find(&format!(" V({node})=")).expect(node) + node.len() + 5;
    let end = text[at..].find([' ', '\n']).unwrap();
    text[at..at + end].parse().unwrap()
}

/// The `.step` lines and `.meas` rows of a log.
fn steps(log: &str) -> Vec<String> {
    (log.lines().map(str::trim))
        .filter(|l| l.starts_with(".step") || l.starts_with(|c: char| c.is_ascii_digit()))
        .map(String::from)
        .collect()
}

const DIVIDER: &str =
    ".param r=1k p=1\nV1 a 0 {p}\nR0 a b 1k\nR1 b 0 {r}\n.op\n.meas op vb FIND V(b)";

#[test]
fn step_values_from_a_file_run_like_a_list() {
    let d = Dir::new("step");
    d.put(
        "v.txt",
        "* load\r\n3k, 1k ; two on a line\r\n\r\n2k 1k\r\n+ 1.5Meg\r\n",
    );
    d.put("sub/v.txt", "7 8")
        .put("sub/s.inc", ".step param r file=v.txt\n");
    let list = d.ok(
        &format!("{DIVIDER}\n.step param r list 3k 1k 2k 1k 1.5Meg"),
        &[],
    );
    let list = steps(&list);
    assert_eq!(
        list.iter().filter(|l| l.starts_with(".step")).count(),
        4,
        "{list:?}"
    );
    for card in [
        "r file=v.txt",
        "r file = v.txt",
        "r FILE \"v.txt\"",
        "r file=V.TXT",
    ] {
        let log = d.ok(&format!("{DIVIDER}\n.step param {card}"), &["--jobs", "2"]);
        assert_eq!(steps(&log), list, "{card}");
    }
    // the file is looked for beside the file of the card first
    let log = d.ok(&format!("{DIVIDER}\n.include sub/s.inc"), &[]);
    let want = d.ok(&format!("{DIVIDER}\n.step param r list 7 8"), &[]);
    assert_eq!(steps(&log), steps(&want));
    // rising and each value once also on a second card, where a falling `list` runs down
    // (LTspice 26.2.1)
    let two = |v: &str| format!("{DIVIDER}\n.step param p list 1 2\n.step param r {v}");
    d.put("down.txt", "3k\n2k\n1k\n2k\n");
    let log = d.ok(&two("file=down.txt"), &[]);
    assert_eq!(steps(&log), steps(&d.ok(&two("list 1k 2k 3k"), &[])));
    d.put("my v.txt", "2k 1k");
    let log = d.ok(&two("file=\"my v.txt\""), &[]);
    assert_eq!(steps(&log), steps(&d.ok(&two("list 1k 2k"), &[])));
    let log = d.ok(
        ".step temp file=down.txt\nR1 a 0 1k\nI1 0 a 1\n.op"
            .replace("down", "sub/v")
            .as_str(),
        &[],
    );
    assert_eq!(steps(&log).len(), 2, "{log}");
}

#[test]
fn a_bad_step_file_ends_the_run() {
    let d = Dir::new("stepbad");
    d.put("empty.txt", "* nothing\n\n")
        .put("word.txt", "1k\n2k\n{3*r}\n")
        .put("gap.txt", "1k\n2k,,3k\n")
        .put("my v.txt", "1k 2k");
    for (card, want) in [
        ("file=empty.txt", "empty.txt has no values"),
        (
            "file=word.txt",
            "word.txt, line 3: \"{3*r}\" is not a number",
        ),
        ("file=gone.txt", "gone.txt: file not found"),
        (
            "file=gap.txt",
            "gap.txt, line 2: a value is missing at a comma",
        ),
        ("file=my v.txt", "needs quotes: file=\"my v.txt\""),
        ("lin file=word.txt", "takes no lin, dec or oct"),
    ] {
        let (code, err, _) = d.run(&format!("{DIVIDER}\n.step param r {card}"), &[]);
        assert_ne!(code, 0, "{card}");
        assert!(err.contains(want), "{card}: {err}");
    }
}

#[test]
fn savebias_writes_the_operating_point() {
    let d = Dir::new("bias");
    let deck = "V1 a 0 6\nR1 a b 1k\nX1 b c s\nR2 c 0 1k\nR3 a d 1k\nR4 d 0 2k\n\
                .subckt s p q\nR1 p m 500\nR2 m q 500\n.ends\n.savebias b.nds internal\n";
    let want = "* .SAVEBIAS from circuit: * t\n\n.nodeset V(a)=6 V(b)=4 V(c)=2 V(d)=4 V(1:m)=3\n";
    for card in [".op", ".ac dec 1 1 10", ".tran 1u", ".tf V(b) V1"] {
        std::fs::remove_file(d.0.join("b.nds")).ok();
        d.ok(&format!("{deck}{card}"), &[]);
        assert_eq!(d.get("b.nds"), want, "{card}");
    }
    // six names: a second line; the name in quotes, in a folder
    d.ok(
        &format!("{deck}R5 d e 1k\n.savebias \"sub\\b.nds\"\n.op"),
        &[],
    );
    assert!(
        d.get("sub/b.nds").contains("\n+ V(1:m)=3\n"),
        "{}",
        d.get("sub/b.nds")
    );
}

/// `V(b) = 1 - exp(-t/1ms)` at the first point from `time=` on.
#[test]
fn savebias_in_a_transient() {
    let d = Dir::new("biastran");
    let rc = "V1 a 0 PULSE(0 1 0 1n 1n 1 2)\nR1 a b 1k\nC1 b 0 1u\n.tran 0 5m 0 10u\n";
    d.ok(
        &format!(
            "{rc}.savebias t0.nds time=0\n.savebias t1.nds time=1.5m\n\
             .savebias t2.nds time=1.5m repeat\n.savebias t3.nds time=6m"
        ),
        &[],
    );
    assert_eq!(v(&d.get("t0.nds"), "b"), 0.0);
    for (f, want) in [("t1.nds", 1.5e-3), ("t2.nds", 4.5e-3)] {
        let s = d.get(f);
        let t = s.split("* time=").nth(1).expect(&s);
        let t: f64 = t.lines().next().unwrap().parse().unwrap();
        assert!((want..want + 11e-6).contains(&t), "{s}");
        // (six digits of the time, 1n edge)
        let e = 1.0 - fs_libm::exp(-t / 1e-3);
        assert!((v(&s, "b") - e).abs() < 1e-4, "{s}: {e}");
    }
    assert!(!d.has("t3.nds"));
    let (_, err, log) = d.run(&format!("{rc}.savebias t3.nds time=6m"), &[]);
    let line = "NOTICE: .savebias t3.nds: no file is written: the run has no time point from time=";
    assert!(err.contains(line) && log.contains(line), "{err}");
    // no operating point with uic
    let (_, err, _) = d.run(
        &format!("{rc}.savebias u.nds").replace("0 10u", "0 10u uic"),
        &[],
    );
    assert!(err.contains("the run has no operating point"), "{err}");
    assert!(!d.has("u.nds"));
}

#[test]
fn savebias_picks_a_point() {
    let d = Dir::new("biasstep");
    let cards = ".savebias last.nds\n.savebias two.nds step=2\n.savebias gone.nds step=9";
    for jobs in ["1", "2"] {
        for f in ["last.nds", "two.nds"] {
            std::fs::remove_file(d.0.join(f)).ok();
        }
        let deck = format!("{DIVIDER}\n.step param r list 1k 2k 3k 4k\n{cards}");
        let log = d.ok(&deck, &["--jobs", jobs]);
        assert_eq!(v(&d.get("last.nds"), "b"), 0.8);
        assert_eq!(v(&d.get("two.nds"), "b"), 0.75);
        assert!(d.get("two.nds").contains("* step=2\n"));
        assert!(log.contains("gone.nds: no file is written: the deck has no such point"));
        assert!(!d.has("gone.nds"));
    }
    // .dc: the first point, or the one nearest to DC1= and DC2=
    let dc = "V1 a 0 1\nV2 b 0 1\nR1 a c 1k\nR2 b c 1k\n.dc V1 0 4 1 V2 10 30 10\n";
    d.ok(
        &format!("{dc}.savebias f.nds\n.savebias g.nds DC1=2.9 DC2=22\n.savebias h.nds DC1=9"),
        &["--jobs", "2"],
    );
    assert_eq!(v(&d.get("f.nds"), "c"), 5.0);
    assert_eq!(v(&d.get("g.nds"), "c"), 11.5);
    assert!(!d.has("h.nds"));
    let t = "R1 a 0 1k tc=0.01\nI1 0 a 1m\n.op\n.temp 27 127\n.savebias t.nds temp=27";
    d.ok(t, &[]);
    assert_eq!(v(&d.get("t.nds"), "a"), 1.0);
    assert!(d.get("t.nds").contains("* temp=300.15\n"));
}

/// A latch keeps the state of the file; what does not belong here is counted.
#[test]
fn loadbias_reads_a_saved_state_back() {
    let d = Dir::new("latch");
    let latch = "Vd d 0 5\nRa d x 10k\nRb d y 10k\nM1 x y 0 0 n\nM2 y x 0 0 n\n\
                 .model n NMOS(vto=1 kp=1m)\n.op\n";
    let vx = |log: &str| -> f64 {
        let l = log.lines().find(|l| l.starts_with("V(x)")).expect(log);
        l.split_whitespace().nth(1).unwrap().parse().unwrap()
    };
    let up = d.ok(
        &format!("{latch}.nodeset V(x)=5 V(y)=0\n.savebias up.nds"),
        &[],
    );
    assert!(vx(&up) > 4.9, "{up}");
    assert!((vx(&d.ok(latch, &[])) - 1.8).abs() < 1e-3);
    let same = d.ok(&format!("{latch}.loadbias up.nds"), &[]);
    assert_eq!(vx(&same), vx(&up));
    assert!(!same.contains("names are nodes"), "{same}");
    // a card pair on one file: the start of the next run
    let both = format!("{latch}.loadbias up.nds\n.savebias up.nds");
    d.ok(&both, &[]);
    assert_eq!(vx(&d.ok(&both, &[])), vx(&up));
    // LTspice's own file: UTF-16 without a mark, nodes inside of its devices
    let lt = "* .SAVEBIAS from circuit: * t\n\n.nodeset V(d)=5 V(x)=0.1 V(y)=5 V(zz)=1 \
              V(m1#int1)=2\n";
    let bytes: Vec<u8> = lt.encode_utf16().flat_map(u16::to_le_bytes).collect();
    d.put("lt.nds", bytes);
    let log = d.ok(&format!("{latch}.loadbias lt.nds"), &[]);
    assert!(vx(&log) < 0.2, "{log}");
    let line = "lt.nds: 3 of 4 names are nodes of this circuit, left out: zz";
    assert!(log.contains(line), "{log}");
}

#[test]
fn savebias_never_takes_another_file() {
    let d = Dir::new("biasbad");
    d.put("data.txt", "1 2 3\n").put("sub/v.txt", "1 2 3\n");
    let op = "V1 a 0 1\nR1 a 0 1k\n.op\n";
    for (card, want) in [
        (
            ".savebias data.txt",
            "exists and is no .savebias file: it would be overwritten",
        ),
        (
            ".param r=1\n.step param r file=\"sub\\v.txt\"\n.savebias \"sub\\v.txt\"",
            "exists and is no .savebias file: it would be overwritten",
        ),
        (
            ".savebias t.net",
            "exists and is no .savebias file: it would be overwritten",
        ),
        (
            ".savebias b.nds\n.savebias ./b.nds time=1",
            "is written by two cards",
        ),
        (".savebias", ".savebias without a file"),
        (".savebias b.nds fast", "unknown word fast"),
        (".savebias b.nds repeat", "repeat needs time="),
        (".savebias b.nds step=1.5", "counted from 0"),
    ] {
        let (code, err, _) = d.run(&format!("{op}{card}"), &[]);
        assert_ne!(code, 0, "{card}");
        assert!(err.contains(want), "{card}: {err}");
    }
    assert_eq!(d.get("data.txt"), "1 2 3\n");
    assert!(!d.has("b.nds"));
}

/// A deck of another computer names a folder that is not here.
#[test]
fn a_missing_folder_is_a_warning() {
    let d = Dir::new("folder");
    let deck = "V1 a 0 1\nR1 a 0 1k\n.tran 1m\n.meas tran x MAX V(a)\n";
    for card in [
        ".savebias C:\\Users\\me\\bias.txt",
        ".wave \"no\\o.wav\" 16 8k V(a)",
    ] {
        let (code, err, log) = d.run(&format!("{deck}{card}\n.savebias b.nds"), &[]);
        assert_eq!(code, 0, "{err}");
        for t in [&err, &log] {
            let n = t.matches("no file is written: its folder does not exist");
            assert_eq!(n.count(), 1, "{t}");
        }
        assert!(log.contains("x: MAX(v(a))=1"), "{log}");
        assert!(d.get("b.nds").contains("V(a)=1"));
    }
}

/// `.dc temp` runs its points one by one; each can have a file.
#[test]
fn savebias_of_every_temperature_of_a_dc_sweep() {
    let d = Dir::new("biasdct");
    let log = d.ok(
        "V1 a 0 {1+temp/100}\nR1 a 0 1k\n.dc temp 0 50 25\n.savebias t0.nds DC1=0\n\
         .savebias t1.nds DC1=25\n.savebias t2.nds DC1=50\n.wave o.wav 16 8k V(a)\n\
         .savebias t3.nds temp=50\n.savebias t4.nds temp=30\n.savebias no.nds temp=50 DC1=0",
        &[],
    );
    // temp= picks the temperature as DC1= does; two that differ have no point
    for (f, want) in [("t3", "V(a)=1.5\n"), ("t4", "V(a)=1.25\n")] {
        assert!(d.get(&format!("{f}.nds")).ends_with(want), "{f}");
    }
    assert!(
        log.contains("no.nds: no file is written") && !d.has("no.nds"),
        "{log}"
    );
    for (f, want) in [
        ("t0", "V(a)=1\n"),
        ("t1", "V(a)=1.25\n"),
        ("t2", "V(a)=1.5\n"),
    ] {
        assert!(d.get(&format!("{f}.nds")).ends_with(want), "{f}");
    }
    assert!(
        log.contains("only a .tran has one") && !d.has("o.wav"),
        "{log}"
    );
}

/// A sound file with `head` = coding, channels, rate, bits.
fn sound(head: (u16, u16, u32, u16), data: &[u8]) -> Vec<u8> {
    let (code, ch, rate, bits) = head;
    let align = ch * bits.div_ceil(8);
    let mut b = b"RIFF".to_vec();
    b.extend((36 + data.len() as u32).to_le_bytes());
    b.extend(b"WAVEfmt \x10\0\0\0");
    b.extend([code.to_le_bytes(), ch.to_le_bytes()].concat());
    b.extend(rate.to_le_bytes());
    b.extend((rate * u32::from(align)).to_le_bytes());
    b.extend([align.to_le_bytes(), bits.to_le_bytes()].concat());
    b.extend(b"data");
    b.extend((data.len() as u32).to_le_bytes());
    b.extend(data);
    b
}

fn le16(v: &[i16]) -> Vec<u8> {
    v.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// The value of a `.meas` line.
fn meas(log: &str, name: &str) -> f64 {
    let head = format!("{name}: ");
    let l = log.lines().find(|l| l.starts_with(&head)).expect(log);
    let v = l.split_once('=').unwrap().1;
    v.split_whitespace().next().unwrap().parse().unwrap()
}

#[test]
fn wavefile_plays_a_channel() {
    let d = Dir::new("wavin");
    // left: one sample of 0.5 among zeros; right: a ramp
    let codes = [
        0, 0, 0, 1000, 16384, 2000, 0, 3000, 0, 4000, 0, 5000, 0, 6000, 0, 7000, 0, -8192,
    ];
    d.put("s.wav", sound((1, 2, 1000, 16), &le16(&codes)));
    d.put("sub/s.wav", sound((1, 1, 1000, 16), &le16(&[8192, 0])));
    let m = "R1 a 0 1k\n.tran 0 20m\n.meas top MAX V(a)\n.meas at FIND V(a) AT 2.25m\n\
             .meas mid FIND V(a) AT 2.5m\n.meas end FIND V(a) AT 19m";
    for src in [
        "wavefile=\"s.wav\"",
        "wavefile=s.wav chan=0",
        "WAVEFILE s.wav chan 0",
        "wavefile=S.WAV Rser=0",
    ] {
        let log = d.ok(&format!("V1 a 0 {src}\n{m}"), &[]);
        // a wide step would jump over the sample
        assert_eq!(meas(&log, "top"), 0.5, "{src}");
        assert_eq!(meas(&log, "at"), 0.375, "{src}");
        assert_eq!(meas(&log, "end"), 0.0, "{src}");
    }
    let c = ".param c=1\nI1 0 a wavefile=s.wav chan={c}\nR1 a 0 1\n.tran 0 20m\n\
             .meas mid FIND V(a) AT 2.5m\n.meas end FIND V(a) AT 19m";
    let log = d.ok(c, &[]);
    assert!((meas(&log, "mid") - 2500.0 / 32768.0).abs() < 1e-7, "{log}");
    assert_eq!(meas(&log, "end"), -0.25);
    // as LTspice: a channel too far is the last one, and says so
    let far = d.ok(&c.replace("c=1", "c=2"), &[]);
    assert_eq!(meas(&far, "end"), -0.25);
    let line = "s.wav has no channel 2, its last one is 1";
    assert!(far.contains(line), "{far}");
    // the operating point: the first sample, or the DC value; the file beside an included one
    d.put("sub/x.inc", "V1 a 0 wavefile=s.wav\n");
    let op = |src: &str| {
        let log = d.ok(&format!("{src}\nR1 a 0 1k\n.op"), &[]);
        let l = log
            .lines()
            .find(|l| l.starts_with("V(a)"))
            .unwrap()
            .to_string();
        l.split_whitespace().nth(1).unwrap().parse::<f64>().unwrap()
    };
    assert_eq!(op(".include sub/x.inc"), 0.25);
    assert_eq!(op("V1 a 0 3 wavefile=sub/s.wav"), 3.0);
}

#[test]
fn a_wavefile_that_cannot_be_played_ends_the_run() {
    let d = Dir::new("wavbad");
    let good = sound((1, 1, 1000, 16), &le16(&[0, 1, 2, 3]));
    d.put("cut.wav", &good[..47])
        .put("text.wav", "no sound in here, only words")
        .put("alaw.wav", sound((6, 1, 1000, 8), &[1, 2]))
        .put("good.wav", &good);
    for (src, want) in [
        (
            "wavefile=cut.wav",
            "cut.wav: byte 40: 8 bytes announced, 3 are there (cut off?)",
        ),
        ("wavefile=text.wav", "byte 0: this is no RIFF/WAVE file"),
        ("wavefile=alaw.wav", "byte 20: coding 6 is not supported"),
        ("wavefile=gone.wav", "gone.wav: file not found"),
        ("wavefile=good.wav chan=0.5", "a channel is a whole number"),
        ("SINE(0 1 1k) wavefile=good.wav", "beside another waveform"),
        ("1 chan=2", "chan"),
        ("wavefile=good.wav td=1m", "td"),
    ] {
        let (code, err, _) = d.run(&format!("V1 a 0 {src}\nR1 a 0 1k\n.tran 1m"), &[]);
        assert_ne!(code, 0, "{src}");
        assert!(err.contains(want), "{src}: {err}");
    }
}

/// V(a) rises by 1 V in 1 ms, V(b) falls by 2 V.
const RAMPS: &str = "V1 a 0 PWL(0 0 1m 1)\nV2 b 0 PWL(0 1 1m -1)\nR1 a 0 1k\nR2 b 0 1k\n";

#[test]
fn wave_writes_samples() {
    let d = Dir::new("wavout");
    let bytes = |n: &str| std::fs::read(d.0.join(n)).unwrap();
    let card = ".save V(a)\n.wave o.wav 16 5k V(a) v( B ) I(R1)\n.wave p.wav {8} 2000.4 V(b)\n";
    let log = d.ok(&format!("{RAMPS}{card}.tran 1m"), &[]);
    let c = |v: f64| (32767.0 * v).round() as i16;
    let want = [
        [0.0, 1.0, 0.0],
        [0.2, 0.6, 0.2e-3],
        [0.4, 0.2, 0.4e-3],
        [0.6, -0.2, 0.6e-3],
        [0.8, -0.6, 0.8e-3],
        [1.0, -1.0, 1e-3],
    ];
    let data = le16(&want.concat().into_iter().map(c).collect::<Vec<_>>());
    assert_eq!(bytes("o.wav"), sound((1, 3, 5000, 16), &data));
    assert_eq!(bytes("p.wav"), sound((1, 1, 2000, 8), &[255, 128, 1]));
    assert!(!log.contains("WARNING"), "{log}");
    // from tstart on; what it wrote is read back
    d.ok(
        &format!("{RAMPS}.wave o.wav 24 4k V(a)\n.tran 0 1m 0.5m"),
        &[],
    );
    let w = bytes("o.wav");
    assert_eq!(w.len(), 44 + 9);
    assert_eq!(w[44..47], [0xff, 0xff, 0x3f]);
    let log = d.ok(
        "V1 a 0 wavefile=o.wav\nR1 a 0 1k\n.tran 1m\n.meas at FIND V(a) AT 0.25m",
        &[],
    );
    assert!((meas(&log, "at") - 0.75).abs() < 1e-6);
    // the last step, whichever process has it
    let step = "V1 a 0 {g}\nR1 a 0 1k\n.step param g list 0.1 0.25 0.5\n.wave s.wav 16 1k V(a)\n\
                .tran 1m";
    for jobs in ["1", "3"] {
        d.ok(step, &["--jobs", jobs]);
        assert_eq!(
            bytes("s.wav"),
            sound((1, 1, 1000, 16), &le16(&[16384, 16384]))
        );
    }
    // too loud: cut, and said
    let (code, err, log) = d.run(
        "V1 a 0 PWL(0 0 1m 4)\nR1 a 0 1k\n.wave o.wav 16 4k V(a)\n.tran 1m",
        &[],
    );
    assert_eq!(code, 0, "{err}");
    let line = "WARNING: .wave o.wav: 3 samples lie beyond +-1 V or +-1 A and are cut there (the \
                largest is 4)";
    assert!(log.contains(line) && err.contains(line), "{err}{log}");
    assert_eq!(bytes("o.wav")[44..], le16(&[0, 32767, 32767, 32767, 32767]));
}

#[test]
fn wave_refuses_what_it_cannot_write() {
    let d = Dir::new("wavno");
    d.put("t.txt", "text")
        .put("in.wav", sound((1, 1, 1000, 16), &le16(&[0, 1])))
        .put("sub/in.wav", sound((1, 1, 1000, 16), &le16(&[0, 1])));
    for (card, want) in [
        (".wave", ".wave without a file"),
        (".wave o.wav 16 8k", "o.wav has no trace"),
        (".wave o.wav 33 8k V(a)", "a whole number from 1 to 32"),
        (".wave o.wav 16 0 V(a)", "samples per second"),
        (".wave o.wav 16 8k V(a,b)", "only single traces"),
        (".wave o.wav 16 8k V(a)*0.5", "only single traces"),
        (".wave o.wav 16 8k V(zz)", "there is no trace v(zz)"),
        (".wave t.txt 16 8k V(a)", "exists and is no .wave file"),
        (".wave o.wav 32 4g V(a) V(b)", "more than 4 GB"),
        (
            "V3 c 0 wavefile=in.wav\nR3 c 0 1\n.wave ./in.wav 16 8k V(a)",
            "is the file of a wavefile= source",
        ),
        // LTspice's separator; another case of the name
        (
            "V3 c 0 wavefile=\"sub\\in.wav\"\nR3 c 0 1\n.wave \"sub\\in.wav\" 16 8k V(a)",
            "is the file of a wavefile= source",
        ),
        (
            "V3 c 0 wavefile=IN.wav\nR3 c 0 1\n.wave IN.wav 16 8k V(a)",
            "is the file of a wavefile= source",
        ),
    ] {
        let (code, err, _) = d.run(&format!("{RAMPS}{card}\n.tran 1"), &[]);
        assert_ne!(code, 0, "{card}");
        assert!(err.contains(want), "{card}: {err}");
    }
    assert!(!d.has("o.wav"));
    let log = d.ok(&format!("{RAMPS}.wave o.wav 16 8k V(a)\n.op"), &[]);
    assert!(
        log.contains("NOTICE: .wave o.wav: no file is written"),
        "{log}"
    );
}
