use std::fmt::Write;

use super::*;
use crate::{Deck, load};

struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-library-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(canonical(&d))
    }

    fn put(&self, name: &str, text: impl AsRef<[u8]>) -> PathBuf {
        let p = self.0.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn opts(text: &str, dialect: Option<Dialect>, library: Option<&Library>) -> FrontOptions {
    FrontOptions {
        swaps: Swaps {
            text: Some(text.as_bytes().into()),
            ..Swaps::default()
        },
        dialect,
        library: library.cloned(),
        ..FrontOptions::default()
    }
}

/// All of a deck: `Debug` of an `f64` names its bits, but for the payload of a NaN.
fn all(d: std::io::Result<Deck>) -> String {
    match d {
        Ok(d) => format!("{d:#?}"),
        Err(e) => format!("{e}"),
    }
}

/// The deck `cards` at `path` behind the library, and with its cards written out as the first: all
/// of it must be the same, and the files that the loader says it read. Else: the first difference.
fn differs(path: &Path, cards: &str, dialect: Option<Dialect>, l: &Library) -> Option<String> {
    let first = l.cards();
    // as many lines
    let blank = "*\n".repeat(l.0.files.len());
    let fresh = opts(&format!("* t\n{first}{cards}"), dialect, None);
    let kept = opts(&format!("* t\n{blank}{cards}"), dialect, Some(l));
    let (a, b) = (all(load(path, &fresh)), all(load(path, &kept)));
    if a != b {
        let at = a.lines().zip(b.lines()).find(|(a, b)| a != b);
        return Some(format!("{at:#?}"));
    }
    let read = |o| crate::files_read(path, o).ok();
    (read(&fresh) != read(&kept)).then(|| "other files read".into())
}

fn same(what: &str, path: &Path, cards: &str, dialect: Option<Dialect>, l: &Library) -> Deck {
    if let Some(at) = differs(path, cards, dialect, l) {
        panic!("{what}: {at}\n{}{cards}", l.cards());
    }
    load(path, &opts(&format!("* t\n{cards}"), dialect, Some(l))).unwrap()
}

/// `files`, the first `n` of them a library; `alone`: circuits go on from it.
fn case(what: &str, files: &[(&str, &str)], n: usize, cards: &str, alone: bool) -> Deck {
    let d = Dir::new(what);
    let paths: Vec<PathBuf> = files.iter().map(|(name, text)| d.put(name, text)).collect();
    let l = Library::read_all(&paths[..n]).unwrap();
    assert_eq!(l.0.alone, alone, "{what}");
    same(what, &d.0.join("deck.cir"), cards, None, &l)
}

const PARTS: &str = "* parts\n.param rlib=2k\n.func twice(x) {2*x}\n.model dx d(is=1e-14)\n\
    .subckt div a b params: r=1k\n.model dx d(is=2e-14)\nR1 a b {r}\nR2 b 0 {twice(rlib)}\n\
    D1 b 0 dx\n.ends\n.subckt pair a b\nX1 a b div r=3k\n.ends\n";
const END: &str = "V1 in 0 1\nX1 in out pair\nD1 out 0 dx\n.op\n.end\n";

#[test]
fn definitions_behind_the_library() {
    let f = [("p.lib", PARTS)];
    let d = case("plain", &f, 1, END, true);
    assert!(!d.has_errors(), "{}", d.render_diagnostics());
    assert_eq!(d.files.len(), 2);
    for (k, (card, key)) in [
        (".param r=5 z={rlib*2}\nR9 in 0 {z+r}", ""),
        (".model dx d(is=5e-14)", "lt:model:duplicate"),
        (".model dx sw(ron=1)", ""),
        (".subckt pair a b\nR1 a b 7\n.ends", "lt:subckt:duplicate"),
        (".param rlib=9", "lt:param:duplicate"),
        (".param twice=9", "lt:func:duplicate"),
        (".func twice(x) {3*x}", "lt:func:duplicate"),
        (".include p.lib", "lt:param:duplicate"),
        (".subckt s a b\n.include p.lib\nX1 a b pair\n.ends", ""),
        (".step param q 1 3 1\nR9 in 0 {q}", ""),
        (".param q={mc(1,0.1)}\n.step param s 1 3 1\nR9 in 0 {q}", ""),
        ("X9 in 0 nope", "lt:elem:X:unresolved"),
    ]
    .iter()
    .enumerate()
    {
        let d = case(
            &format!("behind{k}"),
            &f,
            1,
            &format!("{card}\n{END}"),
            true,
        );
        let has = d.diagnostics.iter().any(|d| d.key == *key);
        assert_eq!(has, !key.is_empty(), "{card}: {}", d.render_diagnostics());
    }
    // ngspice reads every file its own way
    case("control", &f, 1, &format!(".control\n.endc\n{END}"), true);
    // two of them, and the last member of a binned set that fits
    let q = (
        "q.lib",
        ".model dx d(is=3e-14)\n.subckt q a\nD1 a 0 dx\n.ends\n",
    );
    case("two", &[f[0], q], 2, &format!("X9 in q\n{END}"), true);
    case(
        "two-turned",
        &[q, f[0]],
        2,
        &format!("X9 in q\n{END}"),
        true,
    );
    case("same-twice", &[f[0], f[0]], 2, END, true);
    let bin = |k: u32, v: &str| {
        format!(".model n.{k} nmos(level=14 version=4.5 lmin=0 lmax=1 wmin=0 wmax=1 vth0={v})\n")
    };
    let mos = "M1 d g 0 0 n L=1u W=1u\nVd d 0 1\nVg g 0 1\n.op\n.end\n";
    let lib = bin(2, "0.4") + &bin(3, "0.5");
    let d = case("bins", &[("b.lib", &lib)], 1, &(bin(4, "0.6") + mos), true);
    assert!(!d.has_errors(), "{}", d.render_diagnostics());
}

#[test]
fn sections_nested_and_missing_files() {
    let corners = ".lib tt\n.param k=1\n.include sub/n.inc\n.endl\n.lib ss\n.param k=2\n.include sub/n.inc\n.endl\n";
    let d = Dir::new("sections");
    let c = d.put("c.lib", corners);
    d.put(
        "sub/n.inc",
        ".model dn d(is={k*1e-14})\n.include deep.inc\n",
    );
    d.put(
        "sub/deep.inc",
        ".subckt pair a b\nR1 a b {k}\n.ends\n.model dx d\n",
    );
    let deck = d.0.join("deck.cir");
    for s in ["tt", "SS", "none"] {
        let l = Library::read_section(&c, s).unwrap();
        assert!(l.0.alone);
        let r = same(s, &deck, END, None, &l);
        assert_eq!(r.has_errors(), s == "none", "{}", r.render_diagnostics());
        let again = format!(".lib 'c.lib' tt\n.include sub/n.inc\n{END}");
        same(s, &deck, &again, None, &l);
    }
    // a section header without a section is an include that is not there
    let l = Library::read(&c).unwrap();
    assert!(!l.0.alone);
    same("no-section", &deck, END, None, &l);
    // found from the folder of the deck only, missing, in a circle, the deck itself
    let far = [("lib/a.lib", ".include b.lib\n"), ("b.lib", PARTS)];
    let r = case("far", &far, 1, END, false);
    assert!(!r.has_errors(), "{}", r.render_diagnostics());
    for (k, target) in ["gone.lib", "a.lib", "b.lib"].iter().enumerate() {
        let a = format!(".include {target}\n{PARTS}");
        let f = [("a.lib", &*a), ("b.lib", ".include a.lib\n")];
        let r = case(&format!("bad{k}"), &f, 1, END, k > 0);
        assert!(r.has_errors());
    }
    let a = d.put("a.lib", ".include self.cir\n");
    let deck = d.put("self.cir", PARTS);
    same("itself", &deck, END, None, &Library::read(a).unwrap());
    let e = Library::read(d.0.join("gone.lib")).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
    assert!(e.to_string().contains("gone.lib"), "{e}");
    assert!(Library::read(&d.0).is_err());
}

#[test]
fn what_else_stands_in_a_library() {
    let go = |what: &str, lib: &str, alone| {
        case(
            what,
            &[("x.lib", &format!("{PARTS}{lib}"))],
            1,
            &format!("R7 out 0 1k\n{END}"),
            alone,
        )
    };
    let top = "R5 out 0 2k\n.ic V(out)=1\n.options reltol=1e-4\n.global vdd\n.save V(out)\n.temp 50\n\
               .param lim=1 chk={ERROR(lim>2, \"no\")}\n.step param s 1 2 1\n.meas op m max V(out)\n.tran 1\n";
    go("cards", top, true);
    go(
        "broken",
        ".model\n.subckt\n.param\n.func f\n.wrong x\nQ1\n+\n.ends\n.subckt open a\nR1 a 0 1\n",
        true,
    );
    go(
        "doubled",
        ".model dx d\n.subckt pair a b\n.ends\n.param rlib=1\n",
        true,
    );
    go(
        "random",
        ".param mm={mc(1,0.1)}\n.model dr d(is={mc(1,0.1)})\n",
        true,
    );
    go("wave", "V5 q 0 wavefile=x.wav\n", false);
    go("machine", ".machine\n.state a 0\n.endmachine\n", true);
    go("sx-cards", ".graph x\n.var a=1\n", true);
    go(
        "cadence",
        ".subckt e a\n$CDNENCSTART\nxx\n$CDNENCFINISH\n.ends\n$CDNENCSTART\nxx\n$CDNENCFINISH\n",
        true,
    );
    let ps = "* PSpice\n.model db D_X\n+ (is=1)\n.model m D\n(is=1e-14)\n.subckt pair a b\nR1 a b 1\nD1 b 0 dbreak\n.ends\n.model dx d\n";
    let f = [("x.lib", ps)];
    let has = |d: Deck| d.diagnostics.iter().any(|d| d.key == "ps:stdlib:dbreak");
    assert!(has(case("pspice", &f, 1, END, true)));
    assert!(!has(case(
        "pspice-own",
        &f,
        1,
        &format!(".model dbreak d(is=1)\n{END}"),
        true
    )));
    let sx = "*?@ Start SIMPLIS\n.subckt pair a b vars: q=1\nR1 a b {q}\n.ends\n.model dx d\n";
    // the path on the card counts for the dialect of the circuit
    let d = Dir::new("dialect");
    let l = Library::read(d.put("my_pspice.lib", PARTS)).unwrap();
    let r = same("dialect", &d.0.join("deck.cir"), END, None, &l);
    assert!(
        r.features.contains_key("ps:dot:include"),
        "{:?}",
        r.features
    );
    case("simetrix", &[("x.lib", sx)], 1, END, true);
    case("empty", &[("x.lib", "")], 1, END, true);
    // (its message names the line of the card, which the circuit does not have)
    let d = Dir::new("binary");
    let l = Library::read(d.put("x.lib", "<Binary File>\n\n\u{1a}xx")).unwrap();
    let r = load(
        &d.0.join("deck.cir"),
        &opts(&format!("* t\n{END}"), None, Some(&l)),
    )
    .unwrap();
    assert!(r.diagnostics.iter().any(|d| d.key == "lt:enc:binary"));
}

#[test]
fn a_library_does_not_change() {
    let d = Dir::new("change");
    let l = Library::read(d.put("p.lib", PARTS)).unwrap();
    let deck = d.0.join("deck.cir");
    let run = || all(load(&deck, &opts(&format!("* t\n{END}"), None, Some(&l))));
    let old = run();
    d.put("p.lib", PARTS.replace("2k", "4k"));
    assert_eq!(run(), old);
    std::fs::remove_file(d.0.join("p.lib")).unwrap();
    assert_eq!(run(), old);
}

fn decks(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(dir).unwrap().flatten();
    let mut v: Vec<PathBuf> = entries.map(|e| e.path()).collect();
    v.sort();
    for p in v {
        if p.is_dir() {
            decks(&p, out);
        } else if (p.extension()).is_some_and(|e| ["net", "cir", "sp"].iter().any(|x| e == *x)) {
            out.push(p);
        }
    }
}

/// Every public deck with its definitions moved to a library: all of them, every second one, and
/// all of them with a copy left in the deck; as a deck of LTspice, PSpice and ngspice, with a
/// library of LTspice and PSpice. And every file that a deck includes, in front of that deck.
#[test]
fn public_decks() {
    let d = Dir::new("public");
    let mut paths = Vec::new();
    decks(
        &fs_spec::manifest_dir!().join("../../tests/decks"),
        &mut paths,
    );
    let (mut moved, mut runs, mut kept, mut with_files) = (0, 0, 0, 0);
    let mut bad: Vec<String> = Vec::new();
    for (n, p) in paths.iter().enumerate() {
        let raw = std::fs::read(p).unwrap();
        let text = source::decode(&raw).0.into_owned();
        if crate::asc::is_sheet(&text) || source::is_lt_binary(&raw) {
            continue;
        }
        let what = p.display().to_string();
        // blocks of cards: a subcircuit is one
        let (mut blocks, mut depth): (Vec<(bool, String)>, i32) = (Vec::new(), 0);
        for c in &source::split(&text, true).cards {
            let w = c
                .text
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_lowercase();
            if w == ".end" {
                break;
            }
            let def = [".subckt", ".model", ".param", ".func"].contains(&&*w);
            match blocks.last_mut() {
                Some(b) if depth > 0 => b.1 += &format!("{}\n", c.text),
                _ => blocks.push((def, format!("{}\n", c.text))),
            }
            depth += i32::from(w == ".subckt") - i32::from(w == ".ends" && depth > 0);
        }
        let deck: String = blocks.iter().map(|b| b.1.as_str()).collect();
        if let Ok(r) = load(p, &opts(&format!("* t\n{deck}"), None, None)) {
            with_files += usize::from(r.files.len() > 1);
            for f in &r.files[1..] {
                let Ok(l) = Library::read(f) else { continue };
                // the message about an encrypted file has the line of the card
                if l.0.lib.encrypted_files.is_empty() {
                    bad.extend(differs(p, &deck, None, &l).map(|e| format!("{what}: {e}")));
                }
            }
        }
        if !blocks.iter().any(|b| b.0) {
            continue;
        }
        moved += 1;
        let (ps, ng) = (Some(Dialect::PSpice), Some(Dialect::Ngspice));
        let ways = [
            (0, None, ""),
            (1, None, ""),
            (2, None, ""),
            (0, ps, ""),
            (1, None, "* PSpice\n"),
            (0, ng, ""),
        ];
        for (way, dialect, head) in ways {
            let (mut lib, mut rest) = (String::from(head), String::new());
            for (k, (def, b)) in blocks.iter().enumerate() {
                let to_lib = *def && (way != 1 || k % 2 == 0);
                if to_lib {
                    lib += b;
                }
                if !to_lib || way == 2 {
                    rest += b;
                }
            }
            let file = d.put(&format!("{n}.lib"), &lib);
            let l = Library::read(&file).unwrap();
            let e = differs(p, &rest, dialect, &l);
            bad.extend(e.map(|e| format!("{what} way {way} {dialect:?} {head}: {e}")));
            kept += usize::from(l.0.alone && dialect != ng);
            runs += 1;
        }
    }
    println!(
        "{} decks, {with_files} with files, {moved} with definitions: {runs} variants, {kept} from a kept state",
        paths.len()
    );
    assert!(
        bad.is_empty(),
        "{} differ: {}",
        bad.len(),
        bad[..bad.len().min(6)].join("\n")
    );
    assert!(with_files > 50 && moved > 500 && kept * 5 > runs * 4 - runs / 5);
}

#[test]
fn many_parts_from_six_threads() {
    let mut s = String::from("* made-up parts\n");
    for k in 0..3000 {
        writeln!(
            s,
            ".subckt part{k} d g s\nM1 d g s s m\nR1 g s {}\n.model m vdmos(vto={} kp={} rd=1m rs=1m cgs=1n is=1e-12)\n.ends part{k}",
            1000 + k,
            1.0 + f64::from(k) * 1e-3,
            5 + k % 40
        )
        .unwrap();
    }
    let d = Dir::new("threads");
    let l = Library::read(d.put("parts.lib", s)).unwrap();
    assert!(l.0.alone && l.0.lib.not_random == (3001, 3000));
    let path = d.0.join("deck.cir");
    std::thread::scope(|s| {
        for t in 0..6u32 {
            let (l, path) = (&l, &path);
            s.spawn(move || {
                let mut seed = u64::from(t) + 1;
                for k in 0..500 {
                    seed =
                        (seed.wrapping_mul(6364136223846793005)).wrapping_add(1442695040888963407);
                    let part = ((seed >> 33) % 3000) as u32;
                    let cards =
                        format!("Vd d 0 1\nVg g 0 3\nX1 d g 0 part{part}\n.dc Vg 0 3 1\n.end\n");
                    // a fresh read takes most of the time: every sixth
                    let got = if k % 6 == t {
                        same(&format!("part{part}"), path, &cards, None, l)
                    } else {
                        load(path, &opts(&format!("* t\n{cards}"), None, Some(l))).unwrap()
                    };
                    assert!(!got.has_errors(), "{}", got.render_diagnostics());
                    let vto = format!("{:?}", 1.0 + f64::from(part) * 1e-3);
                    let c = format!("{:?}", got.circuits[0].models);
                    assert!(c.contains(&vto), "part{part}: {vto} in {c}");
                }
            });
        }
    });
}
