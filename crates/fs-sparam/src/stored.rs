//! Fitted models as bytes: the model file `.fsmodel`, and the entries of the model cache.
//!
//! **Format** (all numbers little endian, `f64` as their bits, so a model is the same bits on every
//! platform):
//!
//! ```text
//! "FSMODEL\n"  u32 FORMAT  u32 kind  u64 length  <length bytes>  SHA-256 of everything before
//! ```
//!
//! Kinds: 1 a model of S-parameter data ([`Fit`]), 2 the reason why there is none, 3 the model of a
//! lossy line or the reason why there is none. Only kind 1 is a model file; 2 and 3 are for the
//! cache. A list is its length (u64) and its items, a text a list of UTF-8 bytes. Format 1 (up to 1.1.0) had
//! no noise data; such files are still read.
//!
//! **Untrusted input.** Nothing is allocated before its length was compared with the bytes that are
//! left. Every number must be finite, every size must fit the others, every pole must be stable, and
//! texts have no control characters. Whether a model is passive is not checked here.
//!
//! **Cache.** [`kept`] asks a [`Disk`] that a program may have set ([`set_disk`]); without one (the
//! browser, a library caller) every fit is computed. The key holds all bits the result depends on
//! and `FIT_CODE`, a hash of the source of the fit (`build.rs`). Entries that cannot be read count
//! as missing.

use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use fs_spec::sha256::Sha256;

use crate::delay;
use crate::delay::Correction;
use crate::model::Model;
use crate::rational::{Rational, order};
use crate::{C64, Error, NPort, NoisePoint, convert, work};

const MAGIC: &[u8; 8] = b"FSMODEL\n";
/// Version of the layout. A reader refuses newer ones.
/// 1: without [`Fit::noise`].
pub const FORMAT: u32 = 2;
const HEAD: usize = 8 + 4 + 4 + 8;
const SUM: usize = 32;

const FIT: u32 = 1;
const REFUSAL: u32 = 2;
const LINE: u32 = 3;

/// Most ports and states of a model, most lines of text and characters of one.
const PORTS: usize = 1024;
const STATES: usize = 1 << 20;
const TEXTS: usize = 256;
const LETTERS: usize = 4000;
/// Points of [`Fit::sample`].
const SAMPLES: usize = 201;

/// The time-domain model of S-parameter data.
#[derive(Clone, Debug, PartialEq)]
pub enum Form {
    Poles(Model),
    /// A uniform line; `ports` = the ports of the data in the order of the model.
    Delay {
        model: delay::Model,
        ports: Vec<usize>,
    },
}

/// A model with everything a run says about it.
#[derive(Clone, Debug, PartialEq)]
pub struct Fit {
    pub form: Form,
    /// Reference resistance per port of the data, ohm.
    pub z0: Vec<f64>,
    /// `S(0)` of the model, row by row, ports as in the data.
    pub s0: Vec<f64>,
    /// First frequency above 0 and last one of the data (Hz), number of points above 0 Hz.
    pub band: (f64, f64),
    pub points: usize,
    /// Largest error of an entry of S against the data.
    pub error: f64,
    /// Checked and, if needed, made passive; `false` = data with gain.
    pub passive: bool,
    /// The noise parameters of the data, which every noise analysis with the model uses (without
    /// them a cold part got the noise of the temperature of the deck); `None`: not known, as in the entries of
    /// the cache and in files of format 1.
    pub noise: Option<Vec<NoisePoint>>,
    /// Digest of the data ([`data_digest`]) and what was asked for, as on the card.
    pub source: [u8; 32],
    pub options: String,
    /// Lines for the log, and warnings.
    pub log: Vec<String>,
    pub warnings: Vec<String>,
    /// It came out of the cache. Not part of the bytes.
    pub cached: bool,
    /// What was said before a long fit. Not part of the bytes: it is about the run that fitted.
    pub long: Option<String>,
}

impl Fit {
    pub fn ports(&self) -> usize {
        self.z0.len()
    }

    /// S of the model at `f` (Hz), row by row, ports as in the data; S(0) exactly at 0.
    pub fn eval(&self, f: f64) -> Vec<C64> {
        if f == 0.0 {
            return self.s0.iter().map(|x| C64::new(*x, 0.0)).collect();
        }
        match &self.form {
            Form::Poles(m) => m.eval(f),
            // with one reference for all ports, as it was fitted, then with those of the data
            Form::Delay { model, ports } => {
                let (w, r0) = (std::f64::consts::TAU * f, self.z0[0]);
                let s = delay::file::eval(model, ports, w, r0);
                convert::renormalize_matrix(&s, None, &vec![r0; ports.len()], &self.z0).0
            }
        }
    }

    /// Order of the poles, or of the filters P/A/C of a line.
    pub fn order(&self) -> String {
        match &self.form {
            Form::Poles(m) => m.s.order().to_string(),
            Form::Delay { model, .. } => {
                let sum = |r: &[Rational]| r.iter().map(Rational::order).sum::<usize>();
                format!("{}/{}/{}", model.p.order(), sum(&model.a), sum(&model.c))
            }
        }
    }

    /// Samples of the model: 0, then [`SAMPLES`] frequencies over its band.
    pub fn sample(&self) -> Result<NPort, Error> {
        let mut f = vec![0.0];
        crate::rational::log_grid(self.band.0, self.band.1, SAMPLES, &mut f);
        f.dedup();
        let s = f.iter().flat_map(|f| self.eval(*f)).collect();
        NPort::new(f, self.z0.clone(), s)
    }
}

/// SHA-256 of S-parameter data: number of ports, frequencies, references, values, as their bits.
pub fn data_digest(f: &[f64], z0: &[f64], s: impl Iterator<Item = (f64, f64)>) -> [u8; 32] {
    let mut h = Sha256::default();
    h.update(&(z0.len() as u64).to_le_bytes());
    let mut block = Vec::with_capacity(4096 + 16);
    let all = f.iter().chain(z0).copied();
    for v in all.chain(s.flat_map(|(re, im)| [re, im])) {
        block.extend(v.to_bits().to_le_bytes());
        if block.len() >= 4096 {
            h.update(&block);
            block.clear();
        }
    }
    h.update(&block);
    h.finish()
}

// ------------------------------------------------------------------ writing

#[derive(Default)]
struct Out(Vec<u8>);

impl Out {
    fn int(&mut self, v: usize) {
        self.0.extend((v as u64).to_le_bytes());
    }
    fn num(&mut self, v: f64) {
        self.0.extend(v.to_bits().to_le_bytes());
    }
    fn nums(&mut self, v: &[f64]) {
        self.int(v.len());
        v.iter().for_each(|v| self.num(*v));
    }
    fn text(&mut self, t: &str) {
        // what a reader would refuse is not written
        let t: String = (t.chars().take(LETTERS))
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        self.int(t.len());
        self.0.extend(t.as_bytes());
    }
    fn texts(&mut self, v: &[String]) {
        let n = if v.len() < TEXTS { v.len() } else { TEXTS };
        self.int(n);
        v[..n].iter().for_each(|t| self.text(t));
    }
    fn rational(&mut self, r: &Rational) {
        self.int(r.poles.len());
        for p in &r.poles {
            self.num(p.re);
            self.num(p.im);
        }
        self.nums(&r.coef);
        self.nums(&r.d);
    }
    fn delay(&mut self, m: &delay::Model) {
        self.int(m.n);
        self.nums(&m.w);
        self.nums(&m.w_inv);
        self.nums(&m.delays);
        self.rational(&m.p);
        m.a.iter().chain(&m.c).for_each(|r| self.rational(r));
    }
    fn seal(self, kind: u32) -> Vec<u8> {
        let mut v = Vec::with_capacity(HEAD + self.0.len() + SUM);
        v.extend(MAGIC);
        v.extend(FORMAT.to_le_bytes());
        v.extend(kind.to_le_bytes());
        v.extend((self.0.len() as u64).to_le_bytes());
        v.extend(self.0);
        let sum = fs_spec::sha256::sha256(&v);
        v.extend(sum);
        v
    }
}

/// The bytes of a model, or of the reason why there is none.
pub fn encode(r: &Result<Fit, String>) -> Vec<u8> {
    let mut o = Out::default();
    let m = match r {
        Ok(m) => m,
        Err(why) => {
            o.text(why);
            return o.seal(REFUSAL);
        }
    };
    o.0.extend(m.source);
    o.text(&m.options);
    o.nums(&m.z0);
    o.nums(&m.s0);
    o.num(m.band.0);
    o.num(m.band.1);
    o.int(m.points);
    o.num(m.error);
    o.int(usize::from(m.passive));
    o.texts(&m.log);
    o.texts(&m.warnings);
    match &m.form {
        Form::Poles(p) => {
            o.int(0);
            o.int(usize::from(p.reciprocal));
            o.rational(&p.s);
        }
        Form::Delay { model, ports } => {
            o.int(1);
            o.int(ports.len());
            ports.iter().for_each(|p| o.int(*p));
            o.delay(model);
        }
    }
    o.int(usize::from(m.noise.is_some()));
    if let Some(noise) = &m.noise {
        o.int(noise.len());
        for p in noise {
            for v in [p.f, p.nfmin_db, p.gopt.re, p.gopt.im, p.rn] {
                o.num(v);
            }
        }
    }
    o.seal(FIT)
}

// ------------------------------------------------------------------ reading

/// The bytes that are left.
struct In<'a>(&'a [u8]);

type Read<T> = Result<T, Error>;

fn damaged<T>(what: &str) -> Read<T> {
    Err(Error::new(format!("damaged model file: {what}")))
}

impl In<'_> {
    fn bytes(&mut self, n: usize) -> Read<&[u8]> {
        if n > self.0.len() {
            return damaged("it ends too early");
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn eight(&mut self) -> Read<[u8; 8]> {
        let mut v = [0; 8];
        v.copy_from_slice(self.bytes(8)?);
        Ok(v)
    }
    /// An integer up to `most`.
    fn int(&mut self, most: usize) -> Read<usize> {
        match usize::try_from(u64::from_le_bytes(self.eight()?)) {
            Ok(v) if v <= most => Ok(v),
            _ => damaged("a size is out of range"),
        }
    }
    fn any(&mut self) -> Read<f64> {
        Ok(f64::from_bits(u64::from_le_bytes(self.eight()?)))
    }
    fn num(&mut self) -> Read<f64> {
        let v = self.any()?;
        if v.is_finite() {
            Ok(v)
        } else {
            damaged("a value is not finite")
        }
    }
    /// A list of any numbers.
    fn list(&mut self) -> Read<Vec<f64>> {
        let n = self.int(self.0.len() / 8)?;
        (0..n).map(|_| self.any()).collect()
    }
    /// `n` finite numbers.
    fn nums(&mut self, n: usize) -> Read<Vec<f64>> {
        let v = self.list()?;
        if v.len() != n {
            return damaged("a list has the wrong length");
        }
        if !v.iter().all(|x| x.is_finite()) {
            return damaged("a value is not finite");
        }
        Ok(v)
    }
    fn text(&mut self) -> Read<String> {
        let n = self.int(4 * LETTERS)?;
        match std::str::from_utf8(self.bytes(n)?) {
            Ok(t) if !t.chars().any(char::is_control) => Ok(t.to_string()),
            _ => damaged("a text is not plain text"),
        }
    }
    fn texts(&mut self) -> Read<Vec<String>> {
        let n = self.int(TEXTS)?;
        (0..n).map(|_| self.text()).collect()
    }
    /// `m` functions with common stable poles.
    fn rational(&mut self, m: usize) -> Read<Rational> {
        let n = self.int(self.0.len() / 16)?;
        let mut poles = Vec::with_capacity(n);
        for _ in 0..n {
            let p = C64::new(self.num()?, self.num()?);
            if !(p.re < 0.0 && p.im >= 0.0) {
                return damaged("a pole is not stable");
            }
            poles.push(p);
        }
        let states = order(&poles);
        if states > STATES {
            return damaged("too many poles");
        }
        let coef = self.nums(states * m)?;
        let d = self.nums(m)?;
        Ok(Rational { poles, coef, d })
    }
    fn delay(&mut self) -> Read<delay::Model> {
        let n = self.int(PORTS)?;
        let nn = n * n;
        let (w, w_inv) = (self.nums(nn)?, self.nums(nn)?);
        let delays = self.list()?;
        let rising = delays.windows(2).all(|t| t[0] < t[1]);
        let good = delays.iter().all(|t| t.is_finite() && *t >= 0.0);
        // 0 = no delay, and then it is the only one
        if n == 0 || delays.is_empty() || delays.len() > PORTS || !rising || !good {
            return damaged("the delays are not valid");
        }
        if delays[0] == 0.0 && delays.len() > 1 {
            return damaged("the delays are not valid");
        }
        let p = self.rational(nn)?;
        let mut more =
            || -> Read<Vec<Rational>> { (0..delays.len()).map(|_| self.rational(nn)).collect() };
        let (a, c) = (more()?, more()?);
        Ok(delay::Model {
            n,
            w,
            w_inv,
            delays,
            p,
            a,
            c,
        })
    }
    fn end(&self) -> Read<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            damaged("there is more than the model")
        }
    }
}

/// Does this look like a model file?
pub fn is_model(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
}

/// Format, kind and content.
fn open(bytes: &[u8]) -> Read<(u32, u32, In<'_>)> {
    if !is_model(bytes) {
        return Err(Error::new("this is no model file of fastspice"));
    }
    if bytes.len() < HEAD + SUM {
        return damaged("it ends too early");
    }
    let word = |k: usize| u32::from_le_bytes([bytes[k], bytes[k + 1], bytes[k + 2], bytes[k + 3]]);
    let format = word(8);
    if format > FORMAT {
        return Err(Error::new(format!(
            "the model file has format {format}, this version of fastspice reads up to {FORMAT}: \
             use a newer version, or make the model again from its S-parameter file"
        )));
    }
    let (all, sum) = bytes.split_at(bytes.len() - SUM);
    if fs_spec::sha256::sha256(all) != *sum {
        return damaged("its checksum is wrong");
    }
    let mut rest = In(&all[16..]);
    let n = rest.int(usize::MAX)?;
    if format == 0 || n != rest.0.len() {
        return damaged("its length is wrong");
    }
    Ok((format, word(12), rest))
}

fn noise(i: &mut In, ports: usize) -> Read<Vec<NoisePoint>> {
    let n = i.int(i.0.len() / 40)?;
    let mut v: Vec<NoisePoint> = Vec::with_capacity(n);
    for _ in 0..n {
        let p = NoisePoint {
            f: i.num()?,
            nfmin_db: i.num()?,
            gopt: C64::new(i.num()?, i.num()?),
            rn: i.num()?,
        };
        if !(p.f >= 0.0) || v.last().is_some_and(|q| q.f >= p.f) {
            return damaged("the frequencies of the noise data do not rise");
        }
        v.push(p);
    }
    if n > 0 && ports != 2 {
        return damaged("noise data without two ports");
    }
    Ok(v)
}

fn fit(format: u32, i: &mut In) -> Read<Fit> {
    let mut source = [0; 32];
    source.copy_from_slice(i.bytes(32)?);
    let options = i.text()?;
    let z0 = i.list()?;
    let n = z0.len();
    if n == 0 || n > PORTS || !z0.iter().all(|z| z.is_finite() && *z > 0.0) {
        return damaged("the reference resistances are not valid");
    }
    let s0 = i.nums(n * n)?;
    let band = (i.num()?, i.num()?);
    let points = i.int(usize::MAX)?;
    let error = i.num()?;
    let passive = i.int(1)? == 1;
    if !(band.0 > 0.0 && band.1 >= band.0 && error >= 0.0) {
        return damaged("the band is not valid");
    }
    let (log, warnings) = (i.texts()?, i.texts()?);
    let form = match i.int(1)? {
        0 => {
            let reciprocal = i.int(1)? == 1;
            let s = i.rational(n * n)?;
            Form::Poles(Model {
                z0: z0.clone(),
                s,
                s0: s0.clone(),
                reciprocal,
            })
        }
        _ => {
            if i.int(PORTS)? != n {
                return damaged("the ports are not valid");
            }
            let ports: Vec<usize> = (0..n).map(|_| i.int(n - 1)).collect::<Read<_>>()?;
            let model = i.delay()?;
            let each = (0..n).all(|p| ports.contains(&p));
            if !each || 2 * model.n != n {
                return damaged("the ports are not valid");
            }
            Form::Delay { model, ports }
        }
    };
    let noise = if format > 1 && i.int(1)? == 1 {
        Some(noise(i, n)?)
    } else {
        None
    };
    i.end()?;
    Ok(Fit {
        form,
        z0,
        s0,
        band,
        points,
        error,
        passive,
        noise,
        source,
        options,
        log,
        warnings,
        cached: false,
        long: None,
    })
}

/// The model in a file.
pub fn decode(bytes: &[u8]) -> Result<Fit, Error> {
    match open(bytes)? {
        (format, FIT, mut i) => fit(format, &mut i),
        _ => damaged("it holds no model of S-parameter data"),
    }
}

/// An entry of the cache: a model or the reason why there is none. `cached`: what the log says about it.
pub fn decode_entry(bytes: &[u8], cached: bool) -> Result<Result<Fit, String>, Error> {
    match open(bytes)? {
        (format, FIT, mut i) => fit(format, &mut i).map(|mut m| {
            m.cached = cached;
            Ok(m)
        }),
        (_, REFUSAL, mut i) => {
            let why = i.text()?;
            i.end()?;
            Ok(Err(why))
        }
        _ => damaged("it holds something else"),
    }
}

// ------------------------------------------------------------------ lossy lines

/// The result of a fit of a lossy line.
pub type LineFit = Result<(delay::Model, delay::Report), delay::Error>;

/// The bytes of a line's model with two numbers of the caller, or of its error.
pub fn encode_line(r: &LineFit, extra: (f64, usize)) -> Vec<u8> {
    let mut o = Out::default();
    o.num(extra.0);
    o.int(extra.1);
    match r {
        Ok((m, r)) => {
            o.int(0);
            o.delay(m);
            o.num(r.error);
            o.num(r.at);
            o.int(r.modes.len());
            for (a, b) in &r.modes {
                o.num(*a);
                o.num(*b);
            }
            o.num(r.band.0);
            o.num(r.band.1);
            let c = &r.passivity;
            o.num(c.before);
            o.num(c.after);
            o.int(c.rounds);
            o.int(usize::from(c.passive));
            o.int(r.fits);
        }
        Err(delay::Error::Data) => o.int(1),
        Err(delay::Error::Modes(w)) => {
            o.int(2);
            o.num(*w);
        }
        Err(delay::Error::Enough) => o.int(3),
    }
    o.seal(LINE)
}

/// See [`encode_line`].
pub fn decode_line(bytes: &[u8]) -> Result<(LineFit, (f64, usize)), Error> {
    let (_, LINE, mut i) = open(bytes)? else {
        return damaged("it holds something else");
    };
    let extra = (i.any()?, i.int(usize::MAX)?);
    let r = match i.int(3)? {
        0 => {
            let model = i.delay()?;
            // a refused error or a model that is not passive may hold any number
            let (error, at) = (i.any()?, i.any()?);
            let n = i.int(PORTS)?;
            let modes: Vec<(f64, f64)> = (0..n)
                .map(|_| Ok((i.any()?, i.any()?)))
                .collect::<Read<_>>()?;
            let band = (i.any()?, i.any()?);
            let (before, after) = (i.any()?, i.any()?);
            let passivity = Correction {
                before,
                after,
                rounds: i.int(usize::MAX)?,
                passive: i.int(1)? == 1,
            };
            let fits = i.int(usize::MAX)?;
            Ok((
                model,
                delay::Report {
                    error,
                    at,
                    modes,
                    band,
                    passivity,
                    fits,
                },
            ))
        }
        1 => Err(delay::Error::Data),
        2 => Err(delay::Error::Modes(i.any()?)),
        _ => Err(delay::Error::Enough),
    };
    i.end()?;
    Ok((r, extra))
}

// ------------------------------------------------------------------ the cache

/// What the log says about a model out of the cache.
pub const CACHED: &str = "not fitted now: taken from the model cache";

/// The key of an entry.
pub type Key = [u8; 32];

/// Where a program keeps fits between runs. No method may fail or panic: a cache that does not work
/// is an empty one.
pub trait Disk: Send + Sync {
    fn get(&self, key: &Key) -> Option<Vec<u8>>;
    fn put(&self, key: &Key, bytes: &[u8]);
    /// Waits while another process computes this entry (`wait` is called again and again and may
    /// unwind), and tells others to wait until the guard is dropped. The flag: it had to wait.
    fn claim(&self, key: &Key, wait: &dyn Fn()) -> (Option<Box<dyn Any>>, bool);
}

static DISK: OnceLock<Box<dyn Disk>> = OnceLock::new();

/// Sets the cache of this process; the first call counts.
pub fn set_disk(d: Box<dyn Disk>) {
    let _ = DISK.set(d);
}

/// A fit that this process hands to its workers, so that none of them fits again: without a cache they
/// have no other way to it.
#[derive(Clone)]
pub struct Handed {
    pub key: Key,
    /// It came out of the cache; the log of a worker says the same as the one of a run without.
    pub cached: bool,
    pub bytes: Arc<[u8]>,
}

/// Is this process one that has workers?
static HANDS: AtomicBool = AtomicBool::new(false);
static HANDED: Mutex<Vec<Handed>> = Mutex::new(Vec::new());

/// Fits of this process that came from nowhere else.
static MADE: AtomicUsize = AtomicUsize::new(0);

pub fn made() -> usize {
    MADE.load(Ordering::Relaxed)
}

/// From now on every fit is kept for [`handed`].
pub fn hand_over() {
    HANDS.store(true, Ordering::Relaxed);
}

/// The fits so far but for the first `from`, in a fixed order.
pub fn handed(from: usize) -> Vec<Handed> {
    let all = HANDED.lock().unwrap_or_else(|e| e.into_inner());
    all.get(from..).map_or(Vec::new(), <[Handed]>::to_vec)
}

/// The number of fits [`handed`] knows.
pub fn handed_count() -> usize {
    HANDED.lock().unwrap_or_else(|e| e.into_inner()).len()
}

/// Has this process a cache? Then its workers have the same one.
pub fn has_disk() -> bool {
    DISK.get().is_some()
}

/// Most bytes of all fits that are kept for workers: many runs can each have a line of their own.
const MOST_HANDED: usize = 64 << 20;

/// Is there room for a fit? The first one always has it.
fn fits_in(all: &[Handed], bytes: usize) -> bool {
    let used: usize = all.iter().map(|h| h.bytes.len()).sum();
    all.is_empty() || used + bytes <= MOST_HANDED
}

/// Takes a fit from another process: a worker from the one that started it, or that one from a worker.
pub fn take_over(h: Handed) {
    let mut all = HANDED.lock().unwrap_or_else(|e| e.into_inner());
    if all.iter().all(|x| x.key != h.key) && fits_in(&all, h.bytes.len()) {
        all.push(h);
    }
}

/// Shorter fits are not worth a file.
const WORTH: Duration = Duration::from_millis(20);

/// The versions of the crates a fit is computed with. In an install from crates.io `FIT_CODE` sees the
/// sources of this crate alone, and cargo may put other versions beside it.
fn versions() -> String {
    let own = env!("CARGO_PKG_VERSION");
    format!("{own} {} {}", fs_libm::VERSION, fs_lu::VERSION)
}

/// The key for `bits` in the name space `what`.
fn key(what: &str, bits: &[u64]) -> Key {
    let mut h = Sha256::default();
    let head = format!("{what} {FORMAT} {} {}\n", env!("FIT_CODE"), versions());
    h.update(head.as_bytes());
    for part in bits.chunks(512) {
        let part: Vec<u8> = part.iter().flat_map(|b| b.to_le_bytes()).collect();
        h.update(&part);
    }
    h.finish()
}

/// The result of `make` out of the cache, if there is one. `bits` = everything it depends on, `what` = the
/// kind of fit and the version of the crate that asks: `make` is its code. `decode` also gets whether it is out of
/// the cache; a fit taken over from another process may not be.
pub fn kept<T>(
    what: &str,
    bits: &[u64],
    decode: impl Fn(&[u8], bool) -> Result<T, Error>,
    encode: impl Fn(&T) -> Vec<u8>,
    make: impl FnOnce() -> T,
) -> T {
    let make = || {
        MADE.fetch_add(1, Ordering::Relaxed);
        make()
    };
    let key = key(what, bits);
    let known = {
        let all = HANDED.lock().unwrap_or_else(|e| e.into_inner());
        all.iter().find(|h| h.key == key).cloned()
    };
    if let Some(v) = known.and_then(|h| decode(&h.bytes, h.cached).ok()) {
        return v;
    }
    let hand = |cached: bool, bytes: Vec<u8>| {
        if HANDS.load(Ordering::Relaxed) {
            let bytes = bytes.into();
            take_over(Handed { key, cached, bytes });
        }
    };
    let Some(disk) = DISK.get() else {
        let start = Instant::now();
        let v = make();
        if HANDS.load(Ordering::Relaxed) && start.elapsed() >= WORTH {
            hand(false, encode(&v));
        }
        return v;
    };
    let look = || {
        let b = disk.get(&key)?;
        let v = decode(&b, true).ok()?;
        hand(true, b);
        Some(v)
    };
    if let Some(v) = look() {
        return v;
    }
    let (_guard, waited) = disk.claim(&key, &|| {
        let _ = work::stopped();
    });
    if waited && let Some(v) = look() {
        return v;
    }
    let start = Instant::now();
    let v = make();
    if start.elapsed() >= WORTH {
        let b = encode(&v);
        disk.put(&key, &b);
        hand(false, b);
    }
    v
}

#[cfg(test)]
#[path = "stored_tests.rs"]
mod tests;
