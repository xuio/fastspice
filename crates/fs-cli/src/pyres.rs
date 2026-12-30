//! The Python API's multi-host batch (fs-py `run_many(..., hosts=...)`): a worker host's deck
//! process runs [`job::run_job`] (the in-memory job of the local `run_many`) instead of the CLI
//! run and returns its result as the output `deck.fspy` ([`bundle::PY_RESULT_EXT`]), which the
//! coordinator decodes into the same [`JobOutput`] / [`JobError`] a local run gives. The request
//! ([`PyJob`]) travels as the hidden deck-process option [`PY_JOB_FLAG`]; the wire protocol is
//! unchanged (the handshake already requires the same build on every host).
//!
//! Encoding: [`wire::Enc`] fields in declaration order; `&'static str` names (counter names,
//! `.meas` diagnostic keys, failure labels) are interned on decoding. `Failure::partial` is not
//! carried (the Python API does not expose it). The notices are an optional trailing
//! field: bytes that end before it decode to a result without notices.

use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use fs_front::Severity;
use fs_out::fra::FraRun;
use fs_out::meas::eval::PowerTerms;
use fs_out::meas::{FailReason, MeasResult, Num, Stop};
use fs_out::plot::C64;
use fs_out::post::{MeasDiag, MeasPrecision, PointPost};

use crate::bundle;
use crate::job::{
    self, Control, Failure, Finding, FraResult, JobError, JobOutput, JobRequest, Opts, StepResult,
    VecData, VectorSel,
};
use crate::notices::Notice;
use crate::wire::{Dec, Enc};

/// The deck-process option that carries a [`PyJob`] (hex of its encoding).
pub const PY_JOB_FLAG: &str = "--py-job";

/// What a Python job asks for besides the CLI options (`--mode`, `--spec`, `--lib`, ...).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PyJob {
    pub vectors: VectorSel,
    pub log: bool,
    /// Wall-time limit of the deck in seconds (the deck process's clock).
    pub timeout: Option<f64>,
}

impl PyJob {
    pub fn to_arg(&self) -> String {
        let mut e = Enc::default();
        match &self.vectors {
            VectorSel::None => e.u8(0),
            VectorSel::All => e.u8(1),
            VectorSel::Names(n) => e.u8(2).strs(n),
        };
        e.u8(u8::from(self.log));
        opt_f64(&mut e, self.timeout);
        crate::wire::hex(&e.0)
    }

    pub fn from_arg(s: &str) -> Result<PyJob, String> {
        let bad = || format!("{PY_JOB_FLAG}: malformed value");
        let b = unhex(s).ok_or_else(bad)?;
        let mut d = Dec(&b);
        let f = |d: &mut Dec<'_>| -> io::Result<PyJob> {
            let vectors = match d.u8()? {
                0 => VectorSel::None,
                1 => VectorSel::All,
                2 => VectorSel::Names(d.strs()?),
                _ => return Err(inval()),
            };
            let log = d.u8()? != 0;
            let timeout = get_opt_f64(d)?;
            Ok(PyJob {
                vectors,
                log,
                timeout,
            })
        };
        f(&mut d).map_err(|_| bad())
    }
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

fn inval() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "malformed Python job result")
}

/// The deck process of a Python multi-host job: run the deck, write `deck.fspy`; the exit
/// code is the job's (0 or [`JobError::exit_code`]); a result that cannot be written is 4.
pub fn worker_run(deck: &Path, o: &Opts, p: &PyJob) -> i32 {
    let start = Instant::now();
    let deadline = p
        .timeout
        .and_then(|t| Duration::try_from_secs_f64(t).ok())
        .and_then(|t| start.checked_add(t));
    // Without `--no-raw` the `.raw` goes where a CLI deck process writes it (the
    // coordinator fetches it as a CLI batch's)
    let raw = o.write_raw.then(|| match &o.remote {
        Some(x) => x.out("raw"),
        None => deck.with_extension("raw"),
    });
    let req = JobRequest {
        vectors: p.vectors.clone(),
        log: p.log,
        raw,
        fra_old: None,
        from_state: false,
    };
    let ctl = Control {
        deadline,
        cancel: None,
        limit: None,
        noise: None,
    };
    let r = job::run_job(deck, o, &req, ctl);
    let code = match &r {
        Ok(_) => 0,
        Err(e) => e.exit_code(),
    };
    let out = match &o.remote {
        Some(x) => x.out(bundle::PY_RESULT_EXT),
        None => deck.with_extension(bundle::PY_RESULT_EXT),
    };
    match std::fs::write(&out, encode_result(&r)) {
        Ok(()) => code,
        Err(e) => {
            eprintln!("fastspice: {}: {e}", out.display());
            4
        }
    }
}

fn intern(s: String) -> &'static str {
    static SET: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut g = SET
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(x) = g.get(s.as_str()) {
        return x;
    }
    let x: &'static str = Box::leak(s.into_boxed_str());
    g.insert(x);
    x
}

fn opt_f64(e: &mut Enc, v: Option<f64>) {
    match v {
        Some(x) => e.u8(1).f64(x),
        None => e.u8(0),
    };
}
fn get_opt_f64(d: &mut Dec<'_>) -> io::Result<Option<f64>> {
    Ok(if d.u8()? != 0 { Some(d.f64()?) } else { None })
}
fn opt_str(e: &mut Enc, v: Option<&str>) {
    match v {
        Some(x) => e.u8(1).str(x),
        None => e.u8(0),
    };
}
fn get_opt_str(d: &mut Dec<'_>) -> io::Result<Option<String>> {
    Ok(if d.u8()? != 0 { Some(d.str()?) } else { None })
}
fn len(d: &mut Dec<'_>) -> io::Result<usize> {
    let n = d.u64()?;
    // every element takes at least one byte
    if n > d.rest() as u64 {
        return Err(inval());
    }
    Ok(n as usize)
}

fn sev(s: Severity) -> u8 {
    match s {
        Severity::Note => 0,
        Severity::Warning => 1,
        Severity::Unsupported => 2,
        Severity::Error => 3,
        Severity::Notice => 4,
    }
}
fn get_sev(d: &mut Dec<'_>) -> io::Result<Severity> {
    Ok(match d.u8()? {
        0 => Severity::Note,
        1 => Severity::Warning,
        2 => Severity::Unsupported,
        3 => Severity::Error,
        4 => Severity::Notice,
        _ => return Err(inval()),
    })
}

fn findings(e: &mut Enc, f: &[Finding]) {
    e.u64(f.len() as u64);
    for x in f {
        e.str(&x.key).u8(sev(x.severity));
        opt_str(e, x.loc.as_deref());
        e.str(&x.message).str(&x.text);
    }
}
fn get_findings(d: &mut Dec<'_>) -> io::Result<Vec<Finding>> {
    let n = len(d)?;
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        v.push(Finding {
            key: d.str()?,
            severity: get_sev(d)?,
            loc: get_opt_str(d)?,
            message: d.str()?,
            text: d.str()?,
        });
    }
    Ok(v)
}

fn notices(e: &mut Enc, v: &[Notice]) {
    e.u64(v.len() as u64);
    for n in v {
        e.str(&n.kind).u8(u8::from(n.warning));
        match n.step {
            Some(k) => e.u8(1).u64(k as u64),
            None => e.u8(0),
        };
        opt_f64(e, n.t);
        e.u64(n.count).str(&n.message);
    }
}
/// The trailing notices; none when the bytes end here (a result written without them).
fn get_notices(d: &mut Dec<'_>) -> io::Result<Vec<Notice>> {
    if d.rest() == 0 {
        return Ok(Vec::new());
    }
    let n = len(d)?;
    (0..n)
        .map(|_| {
            Ok(Notice {
                kind: d.str()?,
                warning: d.u8()? != 0,
                step: match d.u8()? {
                    0 => None,
                    _ => Some(usize::try_from(d.u64()?).map_err(|_| inval())?),
                },
                t: get_opt_f64(d)?,
                count: d.u64()?,
                message: d.str()?,
            })
        })
        .collect()
}

fn f64s(e: &mut Enc, v: &[f64]) {
    e.u64(v.len() as u64);
    for &x in v {
        e.f64(x);
    }
}
fn get_f64s(d: &mut Dec<'_>) -> io::Result<Vec<f64>> {
    let n = len(d)?;
    (0..n).map(|_| d.f64()).collect()
}

fn meas(e: &mut Enc, m: &MeasResult) {
    e.str(&m.name);
    match &m.value {
        Ok(Num::R(x)) => e.u8(0).f64(*x),
        Ok(Num::C(z)) => e.u8(1).f64(z.re).f64(z.im),
        Err(Stop::Error(s)) => e.u8(2).str(s),
        Err(Stop::Fail(r)) => {
            e.u8(3);
            match r {
                FailReason::NoCrossing => e.u8(0),
                FailReason::CountNotReached => e.u8(1),
                FailReason::OutOfRange => e.u8(2),
                FailReason::Interval => e.u8(3),
                FailReason::Dependent(s) => e.u8(4).str(s),
                FailReason::Syntax(s) => e.u8(5).str(s),
                FailReason::NoVector(s) => e.u8(6).str(s),
            }
        }
    };
    opt_f64(e, m.at);
    opt_f64(e, m.from);
    opt_f64(e, m.to);
    f64s(e, &m.decided);
    f64s(e, &m.parts);
}
fn get_meas(d: &mut Dec<'_>) -> io::Result<MeasResult> {
    let name = d.str()?;
    let value = match d.u8()? {
        0 => Ok(Num::R(d.f64()?)),
        1 => Ok(Num::C(C64 {
            re: d.f64()?,
            im: d.f64()?,
        })),
        2 => Err(Stop::Error(d.str()?)),
        3 => Err(Stop::Fail(match d.u8()? {
            0 => FailReason::NoCrossing,
            1 => FailReason::CountNotReached,
            2 => FailReason::OutOfRange,
            3 => FailReason::Interval,
            4 => FailReason::Dependent(d.str()?),
            5 => FailReason::Syntax(d.str()?),
            6 => FailReason::NoVector(d.str()?),
            _ => return Err(inval()),
        })),
        _ => return Err(inval()),
    };
    Ok(MeasResult {
        name,
        value,
        at: get_opt_f64(d)?,
        from: get_opt_f64(d)?,
        to: get_opt_f64(d)?,
        decided: get_f64s(d)?,
        parts: get_f64s(d)?,
    })
}

/// A point's measurements as bytes (`steppool`: a point worker's result without its rows).
pub(crate) fn post_bytes(p: &PointPost) -> Vec<u8> {
    let mut e = Enc(Vec::new());
    e.u64(p.results.len() as u64);
    p.results.iter().for_each(|m| meas(&mut e, m));
    e.strs(&p.notices).strs(&p.fourier);
    opt_f64(&mut e, p.saved.map(|s| s.0));
    opt_f64(&mut e, p.saved.map(|s| s.1));
    e.0
}
pub(crate) fn post_from(b: &[u8]) -> io::Result<PointPost> {
    let mut d = Dec(b);
    let n = len(&mut d)?;
    let p = PointPost {
        results: (0..n)
            .map(|_| get_meas(&mut d))
            .collect::<io::Result<_>>()?,
        notices: d.strs()?,
        fourier: d.strs()?,
        saved: get_opt_f64(&mut d)?.zip(get_opt_f64(&mut d)?),
    };
    if d.rest() != 0 {
        return Err(inval());
    }
    Ok(p)
}

fn vecdata(e: &mut Enc, v: &VecData) {
    let mut b = Vec::new();
    let tag = match v {
        VecData::F64(x) => {
            b.extend(x.iter().flat_map(|v| v.to_le_bytes()));
            0
        }
        VecData::F32(x) => {
            b.extend(x.iter().flat_map(|v| v.to_le_bytes()));
            1
        }
        VecData::Complex(x) => {
            b.extend(
                x.iter()
                    .flat_map(|(r, i)| r.to_le_bytes().into_iter().chain(i.to_le_bytes())),
            );
            2
        }
    };
    e.u8(tag).bytes(&b);
}
fn get_vecdata(d: &mut Dec<'_>) -> io::Result<VecData> {
    let tag = d.u8()?;
    let b = d.bytes()?;
    let f8 = |c: &[u8]| f64::from_le_bytes(c.try_into().expect("8 bytes"));
    Ok(match tag {
        0 if b.len() % 8 == 0 => VecData::F64(b.chunks_exact(8).map(f8).collect()),
        1 if b.len() % 4 == 0 => VecData::F32(
            b.chunks_exact(4)
                .map(|c| f32::from_le_bytes(c.try_into().expect("4 bytes")))
                .collect(),
        ),
        2 if b.len() % 16 == 0 => VecData::Complex(
            b.chunks_exact(16)
                .map(|c| (f8(&c[..8]), f8(&c[8..])))
                .collect(),
        ),
        _ => return Err(inval()),
    })
}

fn step(e: &mut Enc, s: &StepResult) {
    e.u64(s.values.len() as u64);
    for (n, v) in &s.values {
        e.str(n).f64(*v);
    }
    e.u64(s.counters.len() as u64);
    for (n, v) in &s.counters {
        e.str(n).u64(*v);
    }
    e.str(&s.summary);
    e.u64(s.meas.len() as u64);
    for m in &s.meas {
        meas(e, m);
    }
    e.u64(s.vectors.len() as u64);
    for (n, v) in &s.vectors {
        e.str(n);
        vecdata(e, v);
    }
    e.strs(&s.missing).strs(&s.messages);
    e.u64(s.fra.len() as u64);
    for r in &s.fra {
        e.str(&r.name).u8(u8::from(r.zm));
        opt_str(e, r.intnode.as_deref());
        let run = FraRun {
            outs: vec![r.out.clone()],
            skipped: vec![],
        };
        f64s(e, &run.encode());
    }
}
fn get_step(d: &mut Dec<'_>) -> io::Result<StepResult> {
    let n = len(d)?;
    let values = (0..n)
        .map(|_| Ok((d.str()?, d.f64()?)))
        .collect::<io::Result<_>>()?;
    let n = len(d)?;
    let counters = (0..n)
        .map(|_| Ok((intern(d.str()?), d.u64()?)))
        .collect::<io::Result<_>>()?;
    let summary = d.str()?;
    let n = len(d)?;
    let meas = (0..n).map(|_| get_meas(d)).collect::<io::Result<_>>()?;
    let n = len(d)?;
    let vectors = (0..n)
        .map(|_| Ok((d.str()?, get_vecdata(d)?)))
        .collect::<io::Result<_>>()?;
    let missing = d.strs()?;
    let messages = d.strs()?;
    let n = len(d)?;
    let fra = (0..n)
        .map(|_| {
            Ok(FraResult {
                name: d.str()?,
                zm: d.u8()? != 0,
                intnode: get_opt_str(d)?,
                out: FraRun::decode(&get_f64s(d)?, vec![])
                    .and_then(|mut r| r.outs.pop())
                    .ok_or_else(inval)?,
            })
        })
        .collect::<io::Result<_>>()?;
    Ok(StepResult {
        values,
        counters,
        summary,
        meas,
        vectors,
        missing,
        messages,
        fra,
        // not in the file: only library callers read them, from their own runs
        ahead: Vec::new(),
        state: None,
        period: None,
    })
}

/// The bytes of a job result (`deck.fspy`).
pub fn encode_result(r: &Result<JobOutput, JobError>) -> Vec<u8> {
    let mut e = Enc::default();
    match r {
        Ok(o) => {
            e.u8(0);
            e.u64(o.steps.len() as u64);
            for s in &o.steps {
                step(&mut e, s);
            }
            e.u8(u8::from(o.stepped));
            findings(&mut e, &o.warnings);
            e.u64(o.meas_diags.len() as u64);
            for g in &o.meas_diags {
                e.str(g.key).str(&g.card).str(&g.message);
            }
            e.u8(u8::from(o.raw_double));
            e.u8(match o.meas_precision {
                MeasPrecision::Double => 0,
                MeasPrecision::Float32 => 1,
            });
            e.f64(o.tstart);
            opt_str(&mut e, o.log.as_deref());
            e.f64(o.wall_s);
            e.u64(o.powers.len() as u64);
            for (n, terms) in &o.powers {
                e.str(n).u64(terms.len() as u64);
                for (v, i, sign) in terms {
                    e.str(v).str(i).f64(*sign);
                }
            }
            notices(&mut e, &o.notices);
        }
        Err(x) => {
            e.u8(1);
            match x {
                JobError::Usage(m) => e.u8(0).str(m),
                JobError::Io(m) => e.u8(1).str(m),
                JobError::Declined(f) => {
                    e.u8(2);
                    findings(&mut e, f);
                    &mut e
                }
                JobError::Failed(f) => {
                    e.u8(3).str(f.label).str(&f.message);
                    notices(&mut e, &f.notices);
                    &mut e
                }
                JobError::Mismatch(m) => e.u8(4).str(m),
                JobError::Unavailable(m) => e.u8(5).str(m),
                JobError::Internal(m) => e.u8(6).str(m),
                JobError::Timeout(m) => e.u8(7).str(m),
                JobError::Cancelled => e.u8(8),
            };
        }
    }
    e.0
}

fn get_powers(d: &mut Dec<'_>) -> io::Result<Vec<(String, PowerTerms)>> {
    let n = len(d)?;
    (0..n)
        .map(|_| {
            let name = d.str()?;
            let n = len(d)?;
            let terms = (0..n)
                .map(|_| Ok((d.str()?, d.str()?, d.f64()?)))
                .collect::<io::Result<_>>()?;
            Ok((name, terms))
        })
        .collect()
}

/// [`encode_result`] back.
pub fn decode_result(b: &[u8]) -> io::Result<Result<JobOutput, JobError>> {
    let mut d = Dec(b);
    let d = &mut d;
    let r = match d.u8()? {
        0 => {
            let n = len(d)?;
            let steps = (0..n).map(|_| get_step(d)).collect::<io::Result<_>>()?;
            let stepped = d.u8()? != 0;
            let warnings = get_findings(d)?;
            let n = len(d)?;
            let meas_diags = (0..n)
                .map(|_| {
                    Ok(MeasDiag {
                        key: intern(d.str()?),
                        card: d.str()?,
                        message: d.str()?,
                    })
                })
                .collect::<io::Result<_>>()?;
            let raw_double = d.u8()? != 0;
            let meas_precision = match d.u8()? {
                0 => MeasPrecision::Double,
                1 => MeasPrecision::Float32,
                _ => return Err(inval()),
            };
            Ok(JobOutput {
                steps,
                stepped,
                warnings,
                meas_diags,
                raw_double,
                meas_precision,
                tstart: d.f64()?,
                log: get_opt_str(d)?,
                wall_s: d.f64()?,
                powers: get_powers(d)?,
                notices: get_notices(d)?,
            })
        }
        1 => Err(match d.u8()? {
            0 => JobError::Usage(d.str()?),
            1 => JobError::Io(d.str()?),
            2 => JobError::Declined(get_findings(d)?),
            3 => JobError::Failed(Failure {
                label: intern(d.str()?),
                message: d.str()?,
                partial: Default::default(),
                notices: get_notices(d)?,
            }),
            4 => JobError::Mismatch(d.str()?),
            5 => JobError::Unavailable(d.str()?),
            6 => JobError::Internal(d.str()?),
            7 => JobError::Timeout(d.str()?),
            8 => JobError::Cancelled,
            _ => return Err(inval()),
        }),
        _ => return Err(inval()),
    };
    if d.rest() != 0 {
        return Err(inval());
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn py_job_arg_roundtrip() {
        for p in [
            PyJob::default(),
            PyJob {
                vectors: VectorSel::Names(vec!["time".into(), "V(out)".into()]),
                log: true,
                timeout: Some(2.5),
            },
            PyJob {
                vectors: VectorSel::All,
                log: false,
                timeout: None,
            },
        ] {
            assert_eq!(PyJob::from_arg(&p.to_arg()).unwrap(), p);
        }
        assert!(PyJob::from_arg("zz").is_err());
    }

    #[test]
    fn result_roundtrip() {
        let o = JobOutput {
            steps: vec![StepResult {
                values: vec![("r".into(), 1e3)],
                counters: vec![("newton_iterations", 7)],
                summary: "ok".into(),
                meas: vec![
                    MeasResult {
                        name: "a".into(),
                        value: Ok(Num::R(1.5)),
                        at: Some(1.0),
                        from: None,
                        to: None,
                        decided: vec![0.5],
                        parts: vec![],
                    },
                    MeasResult {
                        name: "b".into(),
                        value: Err(Stop::Fail(FailReason::NoVector("v(x)".into()))),
                        at: None,
                        from: Some(0.0),
                        to: Some(1.0),
                        decided: vec![],
                        parts: vec![],
                    },
                ],
                vectors: vec![
                    ("time".into(), VecData::F64(vec![0.0, 1e-9])),
                    ("V(out)".into(), VecData::F32(vec![1.0, 2.0])),
                    ("V(ac)".into(), VecData::Complex(vec![(1.0, -2.0)])),
                ],
                missing: vec!["V(nope)".into()],
                messages: vec!["msg".into()],
                fra: vec![FraResult {
                    name: "1".into(),
                    zm: false,
                    intnode: Some("n2".into()),
                    out: fs_out::fra::FraOut {
                        points: vec![(1e3, (1.0, -2.0), 0.01, Some((3.0, 4.0)))],
                        margins: Some(fs_spec::fra::Margins::NoCrossover),
                        end: 1e-3,
                    },
                }],
                ahead: Vec::new(),
                state: None,
                period: None,
            }],
            stepped: true,
            warnings: vec![Finding {
                key: "k".into(),
                severity: Severity::Warning,
                loc: Some("x.net:3".into()),
                message: "m".into(),
                text: "t".into(),
            }],
            meas_diags: vec![MeasDiag {
                key: "meas:syntax",
                card: ".meas x".into(),
                message: "bad".into(),
            }],
            raw_double: false,
            meas_precision: MeasPrecision::Float32,
            tstart: 0.0,
            log: Some("log".into()),
            wall_s: 0.25,
            powers: vec![("r1".into(), vec![("v(a)".into(), "i(r1)".into(), -1.0)])],
            notices: vec![
                Notice {
                    kind: "G16".into(),
                    warning: false,
                    step: Some(3),
                    t: Some(1.5e-3),
                    count: 24,
                    message: "NOTICE: G16 long".into(),
                },
                Notice {
                    kind: "other".into(),
                    warning: true,
                    step: None,
                    t: None,
                    count: 1,
                    message: "WARNING: x".into(),
                },
            ],
        };
        let back = decode_result(&encode_result(&Ok(o.clone())))
            .unwrap()
            .unwrap();
        assert_eq!(format!("{o:?}"), format!("{back:?}"));
        for e in [
            JobError::Declined(o.warnings.clone()),
            JobError::Failed(Failure {
                label: "timestep too small",
                message: "m".into(),
                partial: Default::default(),
                notices: o.notices.clone(),
            }),
            JobError::Timeout("t".into()),
            JobError::Cancelled,
        ] {
            let back = decode_result(&encode_result(&Err(e.clone())))
                .unwrap()
                .unwrap_err();
            assert_eq!(format!("{e:?}"), format!("{back:?}"));
        }
        assert!(decode_result(&[0, 9]).is_err());

        // bytes without the trailing notices (written before) still decode; a cut inside
        // them does not
        let mut tail = Enc::default();
        notices(&mut tail, &o.notices);
        let failed = JobError::Failed(Failure {
            label: "timestep too small",
            message: "m".into(),
            partial: Default::default(),
            notices: o.notices.clone(),
        });
        for r in [Ok(o), Err(failed)] {
            let b = encode_result(&r);
            let old = b.strip_suffix(&tail.0[..]).expect("notices are last");
            let back = match (decode_result(old).unwrap(), &r) {
                (Ok(x), Ok(o)) => {
                    assert_eq!(x.wall_s, o.wall_s);
                    x.notices
                }
                (Err(JobError::Failed(f)), Err(_)) => {
                    assert_eq!(f.message, "m");
                    f.notices
                }
                _ => panic!("other result"),
            };
            assert!(back.is_empty());
            assert!(decode_result(&b[..b.len() - 1]).is_err());
        }
    }
}
