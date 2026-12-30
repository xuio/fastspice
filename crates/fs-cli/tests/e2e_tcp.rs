//! `--hosts tcp://` on loopback (127.0.0.1 only,
//! ports from the OS): a batch on a listening worker writes the outputs, stderr and exit code of
//! the local `--jobs 1` batch in mode A (pinned fingerprints both ways) and mode B (`--no-auth`);
//! a wrong worker fingerprint, an unknown coordinator and a mode mismatch stop the batch with a
//! usage error (exit 2) naming the fingerprints, without a retry; a worker serves several
//! coordinators, and one with eight answers `R_FAIL busy`; a peer without an accepted key never
//! takes a session; a connection cut while a deck runs requeues it. Every TLS key is generated in
//! a temp dir by the test. The workers run in this process (`tcp::serve_listener`); the
//! coordinator is the `fastspice` binary. Normalised as tests/e2e_hosts.rs.
#![cfg(not(target_family = "wasm"))] // no sockets / TLS on wasm32

mod common;
use fs_cli::tcp::{self, ListenAuth, ListenCfg};
use fs_cli::tls::{self, ClientAuth, Identity};
use fs_cli::{remote::WorkerConfig, wire};
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Debug, PartialEq)]
struct Out {
    code: Option<i32>,
    stderr: String,
    files: Vec<(String, String)>,
}

fn norm_raw(b: &[u8]) -> String {
    let u: Vec<u16> = b
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = String::from_utf16_lossy(&u);
    let cut = text.find("Binary:\n").map_or(text.len(), |i| i + 8);
    let head: Vec<&str> = text[..cut]
        .lines()
        .filter(|l| !l.starts_with("Date:"))
        .collect();
    let data = &b[(2 * text[..cut].encode_utf16().count()).min(b.len())..];
    format!(
        "{}\n<{} data bytes {:?}>",
        head.join("\n"),
        data.len(),
        data
    )
}

fn norm_log(b: &[u8], dir: &Path) -> String {
    common::norm_dir(&fs_out::log::decode_log(b), dir)
        .lines()
        .filter(|l| !l.contains("elapsed time") && !l.starts_with("Start Time"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn norm_stats(s: &str) -> String {
    common::norm_walls(s)
}

/// A host or TLS line of the coordinator (kept apart from the deck stderr).
fn is_host_line(l: &str) -> bool {
    l.starts_with("fastspice: --hosts ")
        || l.starts_with("warning: TLS without authentication")
        || l.starts_with("that can reach ")
        || l.starts_with("Use only on a network you trust")
}

/// `fastspice -b <decks> --stats <args>` on fresh copies of `decks` with the coordinator's TLS
/// dir `tls_dir`; the exit code, deck stderr and outputs (normalised), and the host lines.
fn run(tag: &str, decks: &[(&str, &str)], args: &[String], tls_dir: &Path) -> (Out, String) {
    let dir = std::env::temp_dir().join(format!("fs-e2e-tcp-{tag}-{}", common::tmp_tag()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("models")).unwrap();
    std::fs::write(dir.join("models").join("inc.lib"), INC).unwrap();
    let paths: Vec<PathBuf> = decks
        .iter()
        .map(|(n, t)| {
            let p = dir.join(format!("{n}.net"));
            std::fs::write(&p, t).unwrap();
            p
        })
        .collect();
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .args(&paths)
        .arg("--stats")
        .args(args)
        .env(tls::DIR_ENV, tls_dir)
        .output_timeout()
        .expect("run fastspice");
    let all = common::norm_dir(&String::from_utf8_lossy(&o.stderr), &dir);
    let (warn, stderr): (Vec<&str>, Vec<&str>) =
        all.split_inclusive('\n').partition(|l| is_host_line(l));
    let mut files = vec![];
    for (n, _) in decks {
        for ext in ["raw", "log", "stats.json"] {
            let Ok(b) = std::fs::read(dir.join(format!("{n}.{ext}"))) else {
                continue;
            };
            let v = match ext {
                "raw" => norm_raw(&b),
                "log" => norm_log(&b, &dir),
                _ => norm_stats(&String::from_utf8_lossy(&b)),
            };
            files.push((format!("{n}.{ext}"), v));
        }
    }
    std::fs::remove_dir_all(&dir).ok();
    (
        Out {
            code: o.status.code(),
            stderr: stderr.concat(),
            files,
        },
        warn.concat(),
    )
}

fn same(a: &Out, b: &Out, what: &str) {
    assert_eq!(
        a.code, b.code,
        "{what}: exit code\n{}\n{}",
        a.stderr, b.stderr
    );
    assert_eq!(a.stderr, b.stderr, "{what}: stderr");
    assert_eq!(a.files.len(), b.files.len(), "{what}: output files");
    for ((na, va), (nb, vb)) in a.files.iter().zip(&b.files) {
        assert_eq!(na, nb, "{what}");
        assert!(va == vb, "{what}: {na} differs");
    }
}

const INC: &str = "* included model\n.model DX D(Is=2e-14 Rs=5)\n";

const WITH_INC: &str = "* deck with a library include\n\
.lib models/inc.lib\n\
V1 a 0 SIN(0 1 1k)\n\
R1 a b 1k\n\
D1 b 0 DX\n\
.tran 2m\n\
.meas tran vb MAX V(b)\n\
.end\n";

const OP: &str = "* op\nV1 a 0 1\nR1 a b 1k\nR2 b 0 2k\n.op\n.end\n";

const FAILS: &str = "* declined\nV1 a 0 1\nR1 a 0 1k\n.wat_is_this\n.op\n.end\n";

const RC: &str = "* rc step with .meas\n\
V1 in 0 PULSE(0 1 0 1n 1n 5u 10u)\n\
R1 in out {r}\n\
C1 out 0 1n\n\
.step param r 100 4000 300\n\
.tran 20u\n\
.meas tran vmax MAX V(out)\n\
.end\n";

const DECKS: [(&str, &str); 4] = [("inc", WITH_INC), ("rc", RC), ("bad", FAILS), ("op", OP)];

/// Test identities: worker `w`, coordinator `c` (its dir is the coordinator's TLS dir) and an
/// unrelated `x`; plus an empty `authorized` file (the user's own file is never read).
struct Ids {
    t: TempDir,
    w: Arc<Identity>,
    c: Arc<Identity>,
    x: Arc<Identity>,
}

impl Ids {
    fn new(tag: &str) -> Ids {
        let t = TempDir::new(&format!("fs-e2e-tcp-ids-{tag}"));
        let id = |n: &str| Arc::new(tls::load_or_create(&t.path().join(n)).unwrap());
        let (w, c, x) = (id("w"), id("c"), id("x"));
        std::fs::write(t.path().join("authorized"), "# none\n").unwrap();
        Ids { t, w, c, x }
    }
    fn cdir(&self) -> PathBuf {
        self.t.path().join("c")
    }
    fn pinned(&self, allow: &Arc<Identity>) -> ListenAuth {
        ListenAuth::Pinned {
            allow: vec![allow.fp.clone()],
            authorized: Some(self.t.path().join("authorized")),
        }
    }
    fn wc(&self, n: &str) -> WorkerConfig {
        WorkerConfig {
            cache: self.t.path().join(format!("cache-{n}")),
            slots: 2,
            heavy_cap: 1,
            mem: 4 << 30,
            exe: fs_spec::bin_exe!("fastspice"),
            cache_max: fs_cli::remote::DEFAULT_CACHE_MAX,
            qos: fs_cli::qos::Class::Default,
        }
    }
}

/// A listening worker on 127.0.0.1:0 in this process; its port.
fn worker(ids: &Ids, auth: ListenAuth, n: &str) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let cfg = ListenCfg {
        addr: format!("127.0.0.1:{port}"),
        auth,
        worker: ids.wc(n),
    };
    let me = Arc::clone(&ids.w);
    std::thread::spawn(move || {
        let _ = tcp::serve_listener(l, &cfg, me);
    });
    port
}

fn hosts(list: &[String]) -> Vec<String> {
    vec!["--hosts".into(), list.join(",")]
}

#[test]
fn modes_a_and_b_are_the_local_batch() {
    let ids = Ids::new("ab");
    let (one, w) = run("one", &DECKS, &[], &ids.cdir());
    assert!(w.is_empty(), "{w}");
    assert_eq!(one.code, Some(3), "{}", one.stderr);
    let pa = worker(&ids, ids.pinned(&ids.c), "a");
    let h = hosts(&[format!("tcp://127.0.0.1:{pa}?fp={}&jobs=2", ids.w.fp)]);
    // cold cache, then warm
    for round in ["cold", "warm"] {
        let (par, w) = run(&format!("a-{round}"), &DECKS, &h, &ids.cdir());
        // only the host's speed line and its end line
        let other: Vec<&str> = w
            .lines()
            .filter(|l| !l.contains(" slot(s), speed ") && !l.contains(" s wall summed, "))
            .collect();
        assert!(other.is_empty(), "mode A {round}: {w}");
        assert_eq!(w.lines().count(), 2, "mode A {round}: {w}");
        same(&one, &par, &format!("mode A {round}"));
    }
    let pb = worker(&ids, ListenAuth::NoAuth, "b");
    let h = hosts(&[format!("tcp://127.0.0.1:{pb}?auth=none&jobs=2")]);
    let (par, w) = run("b", &DECKS, &h, &ids.cdir());
    same(&one, &par, "mode B");
    assert!(w.contains("TLS without authentication"), "{w}");
    assert!(!w.contains("TLS refused"), "{w}");
}

#[test]
fn tls_refusals_are_usage_errors() {
    let ids = Ids::new("refuse");
    let pa = worker(&ids, ids.pinned(&ids.c), "a");
    let pn = worker(&ids, ids.pinned(&ids.x), "n");
    let pb = worker(&ids, ListenAuth::NoAuth, "b");
    let (w, c, x) = (ids.w.fp.as_str(), ids.c.fp.as_str(), ids.x.fp.as_str());
    let cases: [(&str, String, Vec<&str>); 4] = [
        (
            "wrong-fp",
            format!("tcp://127.0.0.1:{pa}?fp={x}"),
            vec![w, x],
        ),
        (
            "not-allowed",
            format!("tcp://127.0.0.1:{pn}?fp={w}"),
            vec![c, w, "--allow"],
        ),
        (
            "a-vs-b",
            format!("tcp://127.0.0.1:{pb}?fp={w}"),
            vec!["mode mismatch"],
        ),
        (
            "b-vs-a",
            format!("tcp://127.0.0.1:{pa}?auth=none"),
            vec!["mode mismatch"],
        ),
    ];
    for (tag, host, want) in cases {
        let (o, warn) = run(tag, &DECKS[3..], &hosts(&[host]), &ids.cdir());
        assert_eq!(o.code, Some(2), "{tag}: {warn}\n{}", o.stderr);
        // one refusal: never retried
        assert_eq!(warn.matches("TLS refused").count(), 1, "{tag}: {warn}");
        for s in want {
            assert!(warn.contains(s), "{tag}: {s:?} missing in {warn}");
        }
    }
}

/// Two coordinators at once on one worker: each gets its own results, nobody is told "busy".
#[test]
fn two_coordinators_share_a_worker() {
    let ids = Ids::new("two");
    let p = worker(&ids, ids.pinned(&ids.c), "a");
    let h = hosts(&[format!("tcp://127.0.0.1:{p}?fp={}", ids.w.fp)]);
    let (one, _) = run("two-one", &DECKS, &[], &ids.cdir());
    std::thread::scope(|s| {
        let both = ["two-a", "two-b"].map(|t| s.spawn(|| run(t, &DECKS, &h, &ids.cdir())));
        for t in both {
            let (par, w) = t.join().unwrap();
            same(&one, &par, "one of two coordinators");
            assert!(!w.contains("busy"), "{w}");
        }
    });
}

#[test]
fn busy_worker_says_busy() {
    let ids = Ids::new("busy");
    let p = worker(&ids, ids.pinned(&ids.c), "a");
    let auth = ClientAuth::Pinned {
        fp: ids.w.fp.clone(),
        me: Arc::clone(&ids.c),
    };
    let dial = || {
        tls::connect(
            TcpStream::connect(("127.0.0.1", p)).unwrap(),
            &auth,
            Duration::from_secs(10),
        )
        .unwrap()
    };
    // eight coordinators hold a session each; one more is told so
    let _held: Vec<_> = (0..8).map(|_| dial()).collect();
    let mut second = dial();
    let (kind, len) = wire::read_head(&mut second.from).unwrap().unwrap();
    assert_eq!(kind, wire::R_FAIL);
    let msg = wire::read_payload(&mut second.from, len).unwrap();
    assert!(wire::Dec(&msg).str().unwrap().starts_with("busy"));
    // a batch with that worker and a local host: the busy host backs off, the decks run locally
    let (one, _) = run("busy-one", &DECKS, &[], &ids.cdir());
    let cache = ids.t.path().join("cache-local");
    let h = hosts(&[
        format!("tcp://127.0.0.1:{p}?fp={}", ids.w.fp),
        format!("local?jobs=2&cache={}", cache.display()),
    ]);
    let (par, w) = run("busy", &DECKS, &h, &ids.cdir());
    same(&one, &par, "busy worker + local");
    assert!(w.contains("busy"), "{w}");
    assert!(!w.contains("TLS refused"), "{w}");
}

/// Only a finished handshake takes a session of the worker. Peers that connect and stay
/// silent, or start a TLS record and stop, and a coordinator that is not allowed do not keep an
/// allowed one out; with all sessions held the next allowed one is still told "busy", and a
/// session is free again when it ends.
#[test]
fn unauthenticated_peers_do_not_block_the_worker() {
    use std::io::Write as _;
    let ids = Ids::new("silent");
    let p = worker(&ids, ids.pinned(&ids.c), "a");
    let mut silent = Vec::new();
    for i in 0..4 {
        let mut s = TcpStream::connect(("127.0.0.1", p)).unwrap();
        if i % 2 == 1 {
            s.write_all(&[0x16, 3, 1, 2, 0]).unwrap();
        }
        silent.push(s);
    }
    let auth = |me: &Arc<Identity>| ClientAuth::Pinned {
        fp: ids.w.fp.clone(),
        me: Arc::clone(me),
    };
    let dial = |me: &Arc<Identity>| {
        tls::connect(
            TcpStream::connect(("127.0.0.1", p)).unwrap(),
            &auth(me),
            Duration::from_secs(10),
        )
    };
    // the worker has accepted the silent peers (it takes connections in order): the refusal of
    // a later one has come back
    let e = dial(&ids.x).err().expect("not allowed");
    assert!(tls::refusal(&e).is_some(), "{e}");
    let (one, _) = run("silent-one", &DECKS, &[], &ids.cdir());
    let h = hosts(&[format!("tcp://127.0.0.1:{p}?fp={}&jobs=2", ids.w.fp)]);
    let (par, w) = run("silent", &DECKS, &h, &ids.cdir());
    assert!(!w.contains("busy"), "{w}");
    same(&one, &par, "worker with silent peers");
    // all sessions held: the next allowed coordinator is refused, a not allowed one changes nothing
    let busy = |sp: &mut tls::Split| {
        let (kind, len) = wire::read_head(&mut sp.from).unwrap().unwrap();
        assert_eq!(kind, wire::R_FAIL);
        let msg = wire::read_payload(&mut sp.from, len).unwrap();
        assert!(wire::Dec(&msg).str().unwrap().starts_with("busy"));
    };
    let held: Vec<_> = (0..8).map(|_| dial(&ids.c).unwrap()).collect();
    busy(&mut dial(&ids.c).unwrap());
    let e = dial(&ids.x).err().expect("not allowed");
    assert!(tls::refusal(&e).is_some(), "{e}");
    busy(&mut dial(&ids.c).unwrap());
    // free again once they have ended (the batch retries a "busy" that it may still get in that
    // moment)
    drop(held);
    let (par, _) = run("silent-after", &DECKS, &h, &ids.cdir());
    same(&one, &par, "after the held sessions ended");
    drop(silent);
}

/// A worker that cuts its first connection when the first `RUN` arrives (a deck is in flight).
fn cutting_worker(ids: &Ids) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (me, allow, wc) = (Arc::clone(&ids.w), vec![ids.c.fp.clone()], ids.wc("cut"));
    let cut = Arc::new(AtomicBool::new(false));
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(s) = s else { continue };
            let Ok(sp) = tls::accept(s, Some(allow.clone()), &me, wire::DEAD_AFTER) else {
                continue;
            };
            let (wc, cut) = (wc.clone(), Arc::clone(&cut));
            std::thread::spawn(move || {
                let tls::Split {
                    to,
                    mut from,
                    mut kill,
                    ..
                } = sp;
                let (pr, mut pw) = std::io::pipe().unwrap();
                std::thread::spawn(move || {
                    while let Ok(Some((k, len))) = wire::read_head(&mut from) {
                        let Ok(p) = wire::read_payload(&mut from, len) else {
                            break;
                        };
                        if k == wire::RUN && !cut.swap(true, Ordering::SeqCst) {
                            kill();
                            break;
                        }
                        if wire::write_frame(&mut pw, k, &p).is_err() {
                            break;
                        }
                    }
                });
                let _ = fs_cli::remote::serve(pr, to, wc);
            });
        }
    });
    port
}

#[test]
fn disconnect_mid_run_requeues() {
    let ids = Ids::new("cut");
    let (one, _) = run("cut-one", &DECKS, &[], &ids.cdir());
    let p = cutting_worker(&ids);
    let h = hosts(&[format!("tcp://127.0.0.1:{p}?fp={}&jobs=2", ids.w.fp)]);
    let (par, w) = run("cut", &DECKS, &h, &ids.cdir());
    same(&one, &par, "connection cut during a RUN");
    assert!(
        w.contains("connection lost") || w.contains("the worker ended"),
        "{w}"
    );
    assert!(!w.contains("TLS refused"), "{w}");
}

/// Before the fix, `local` plus a tcp host nothing listens on ran every deck locally
/// with no word about the dead host. Now the batch still ends as the local one (same outputs
/// and exit code), the host is warned about by name with the error, and the end-of-run summary
/// lists it as having done no work.
#[test]
fn unreachable_tcp_host_is_named() {
    let ids = Ids::new("dead");
    let (one, _) = run("dead-one", &DECKS, &[], &ids.cdir());
    // a port that was free a moment ago: connecting is refused
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let cache = ids.t.path().join("cache-dead");
    let h = hosts(&[
        format!("local?jobs=1&cache={}", cache.display()),
        format!("tcp://127.0.0.1:{port}?auth=none"),
    ]);
    let (par, w) = run("dead", &DECKS, &h, &ids.cdir());
    same(&one, &par, "local + unreachable tcp host");
    assert_eq!(par.code, one.code, "{}", par.stderr);
    let name = format!("127.0.0.1:{port}");
    assert!(
        w.lines()
            .any(|l| l.starts_with(&format!("fastspice: --hosts {name}: "))),
        "no warning naming the host:\n{w}"
    );
    let s: Vec<&str> = w
        .lines()
        .filter(|l| l.starts_with("fastspice: --hosts summary: "))
        .collect();
    assert_eq!(s.len(), 1, "{w}");
    assert!(
        s[0].contains("1 host(s) did no work: ") && s[0].contains(&format!("{name} (")),
        "{}",
        s[0]
    );
}
