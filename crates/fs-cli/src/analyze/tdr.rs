//! `fastspice analyze sparam --tdr`: the impedance along a line, from the S-parameters at one end of it
//! ([`fs_sparam::tdr`]): arguments, judgement against a target, and the output forms.

use std::fmt::Write as _;

use fs_analysis::json::{Obj, arr, num as jnum, str as js};
use fs_emi::analyze::eng_fmt;
use fs_sparam::NPort;
use fs_sparam::block::DcFrom;
use fs_sparam::tdr::{Place, Profile, at_target, profile};
use fs_spec::{fmax, fmin};

use super::num;
use crate::emc::html::{esc, sig};

/// Speed of light, m/s.
const LIGHT: f64 = 299_792_458.0;

/// `PORT[,rise=S][,target=OHM][,tol=P%][,er=X | ,speed=M/S][,end=S]`; `None`: the default of
/// [`profile`], for the target the reference of the port.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub port: String,
    rise: Option<f64>,
    target: Option<f64>,
    /// Part of the target.
    tol: f64,
    /// Speed on the line, m/s.
    speed: Option<f64>,
    end: Option<f64>,
}

impl Spec {
    pub fn parse(v: &str) -> Result<Spec, String> {
        let mut parts = v.split(',').map(str::trim);
        let port = parts.next().filter(|p| !p.is_empty() && !p.contains('='));
        let port = port.ok_or("need the port first, e.g. 1,target=50,tol=10%")?;
        let (mut rise, mut target, mut tol, mut speed, mut end) = (None, None, 0.1, None, None);
        for p in parts {
            let (name, x) = p.split_once('=').ok_or(format!("{p}: need NAME=VALUE"))?;
            let part = x.strip_suffix('%').filter(|_| name == "tol");
            let v = num(part.unwrap_or(x), name).map_err(|e| e.1)?;
            match name {
                _ if !(v.is_finite() && v > 0.0) => return Err(format!("{p}: need more than 0")),
                "rise" => rise = Some(v),
                "target" => target = Some(v),
                "end" => end = Some(v),
                "tol" if part.is_some() && v < 100.0 => tol = v / 100.0,
                "tol" => return Err(format!("{p}: need percent below 100, e.g. tol=10%")),
                "er" if v >= 1.0 => speed = Some(LIGHT / v.sqrt()),
                "er" => return Err(format!("{p}: a dielectric constant is 1 or more")),
                "speed" if (1e6..3e8).contains(&v) => speed = Some(v),
                "speed" => return Err(format!("{p}: need m/s, e.g. speed=1.5e8")),
                _ => return Err(format!("{p}: need rise, target, tol, er, speed or end")),
            }
        }
        Ok(Spec {
            port: port.into(),
            rise,
            target,
            tol,
            speed,
            end,
        })
    }
}

/// The reading at one port and its judgement.
#[derive(Clone, Debug)]
pub struct Tdr {
    spec: Spec,
    target: f64,
    p: Profile,
    places: Vec<Place>,
}

fn ohm(z: f64) -> String {
    match z {
        z if z.is_infinite() => "open".into(),
        z if z >= 100.0 => format!("{z:.1} ohm"),
        z => format!("{z:.2} ohm"),
    }
}

/// Three digits.
fn time(t: f64) -> String {
    eng_fmt(sig(t, fmax(t, 1e-15)), "s")
}

impl Tdr {
    pub fn new(net: &NPort, spec: &Spec) -> Result<Tdr, String> {
        let &[k] = &super::sparam::parse_ports(&spec.port, net)?[..] else {
            return Err("need one port".into());
        };
        let target = spec.target.unwrap_or(net.z0()[k]);
        let p = at_target(net, k, target).and_then(|net| profile(&net, k, spec.rise, spec.end));
        let p = p.map_err(|e| e.to_string())?;
        Ok(Tdr {
            places: p.places(target, spec.tol * target),
            spec: spec.clone(),
            target,
            p,
        })
    }

    pub fn ok(&self) -> bool {
        self.verdict() == "PASS"
    }

    /// No PASS where a warning says that the data is poor, or where the tolerance is nearer than 5 times
    /// [`Tdr::doubt`]: test files that were off by more than that, and by 0.5 ohm, all had a warning.
    fn verdict(&self) -> &'static str {
        let near = self.spec.tol * self.target - 5.0 * self.doubt();
        match self.places.is_empty() {
            false => "FAIL",
            true if !self.notices().is_empty() => "UNDECIDED",
            true if !self.p.places(self.target, near).is_empty() => "UNDECIDED",
            true => "PASS",
        }
    }

    /// The reading is off by at least this much at the target, ohm: no bound.
    fn doubt(&self) -> f64 {
        2.0 * self.target * self.p.doubt
    }

    /// What makes the reading doubtful.
    pub fn notices(&self) -> Vec<String> {
        let (p, mut out) = (&self.p, Vec::new());
        if self.doubt() > 0.5 * self.spec.tol * self.target {
            out.push(format!(
                "the reading is off by at least about {}: so much comes back in this data before the edge \
                 arrives. S at 0 Hz is wrong or not known, the frequency steps are too large, or the phase \
                 has errors",
                ohm(self.doubt())
            ));
        }
        if let Some((e, f)) = p.coarse {
            out.push(format!(
                "the points are too far apart near {}: S is off by up to {e:.1e} between them",
                eng_fmt(f, "Hz")
            ));
        }
        if p.unfinished {
            out.push(format!(
                "the impedance still changes at {}, the latest time that the frequency steps of the data \
                 can tell: what comes later is not seen and disturbs the reading",
                eng_fmt(p.reach, "s")
            ));
        }
        let head = format!("WARNING: --tdr {}: ", self.spec.port);
        out.iter().map(|n| format!("{head}{n}")).collect()
    }

    /// Where S at 0 Hz comes from.
    fn dc(&self) -> &'static str {
        match self.p.dc {
            DcFrom::Row | DcFrom::User => "from the data",
            DcFrom::LowEnd => "not in the data, continued from the lowest points",
            DcFrom::Likely(_) => "not in the data nor clear from it, the most likely value is used",
        }
    }

    /// `512 ps`, with a speed `512 ps (38.40 mm)`: there and back, one way.
    fn at(&self, t: f64) -> String {
        let mm = self
            .spec
            .speed
            .map(|v| format!(" ({:.2} mm)", 500.0 * v * t));
        time(t) + &mm.unwrap_or_default()
    }

    /// The report: heading, verdict, places, and what the reading rests on.
    pub fn lines(&self) -> Vec<String> {
        let (p, tol) = (&self.p, 100.0 * self.spec.tol);
        let head = format!("impedance from port {}, target", self.spec.port);
        let last = self.at(p.t[p.t.len() - 1]);
        let mut out = vec![
            format!(
                "{head} {} +-{} %",
                ohm(self.target),
                (tol * 1e6).round() / 1e6
            ),
            match (self.verdict(), self.places.len()) {
                ("PASS", _) => format!("PASS: inside the tolerance up to {last}"),
                (v, 0) => format!(
                    "{v}: nothing outside up to {last}, but the data is too poor for a PASS"
                ),
                (v, n) => format!("{v}: outside the tolerance at {n} place(s) up to {last}"),
            },
        ];
        out.extend(self.places.iter().map(|q| {
            let (from, to, at) = (self.at(q.from), self.at(q.to), self.at(q.at));
            format!("  {from} to {to}: {} at {at}", ohm(q.ohm))
        }));
        let (rise, finest) = (time(p.rise), time(p.finest));
        let (lo, hi) = (eng_fmt(p.band[0], "Hz"), eng_fmt(p.band[1], "Hz"));
        let way = self
            .spec
            .speed
            .map(|v| format!(", distances one way at {v:.4e} m/s"));
        out.extend([
            format!(
                "edge {rise} (10 to 90 %), the data from {lo} allows {finest}; used up to {hi}"
            ),
            format!(
                "a stretch shorter than {} shows less than 80 % of its deviation",
                self.at(p.rise)
            ),
            format!(
                "S at 0 Hz: {}; uncertainty at least +-{}",
                self.dc(),
                ohm(self.doubt())
            ),
            format!("times are there and back{}", way.unwrap_or_default()),
        ]);
        out
    }

    pub fn json(&self) -> String {
        let (p, speed) = (&self.p, self.spec.speed);
        let places = self.places.iter().map(|q| {
            let o = (Obj::new().num("from_s", q.from).num("to_s", q.to)).num("at_s", q.at);
            o.num("ohm", q.ohm).finish()
        });
        let list = |v: &[f64]| arr(v.iter().map(|x| jnum(*x)));
        let z: Vec<f64> = (0..p.t.len()).map(|k| p.ohm(k)).collect();
        let mut data = Obj::new().raw("t_s", list(&p.t)).raw("ohm", list(&z));
        if let Some(v) = speed {
            data = data.raw("distance_m", arr(p.t.iter().map(|t| jnum(0.5 * v * t))));
        }
        (Obj::new().str("port", &self.spec.port))
            .num("target", self.target)
            .num("tolerance", self.spec.tol)
            .num("rise_s", p.rise)
            .num("shortest_rise_s", p.finest)
            .raw("band_hz", list(&p.band))
            .num("reach_s", p.reach)
            .opt("speed", speed)
            .str("s_at_0_hz", self.dc())
            .num("uncertainty_ohm", self.doubt())
            .str("verdict", self.verdict())
            .bool("ok", self.ok())
            .raw("places", arr(places))
            .raw("data", data.finish())
            .raw("notices", arr(self.notices().iter().map(|n| js(n))))
            .finish()
    }

    /// The picture and the report as a part of a page.
    pub fn html(&self, o: &mut String) {
        const W: f64 = 720.0;
        const H: f64 = 260.0;
        const LEFT: f64 = 64.0;
        const BOTTOM: f64 = 236.0;
        let (p, z0, tol) = (&self.p, self.target, self.spec.tol * self.target);
        // an open or a short is cut at three times and a third of the target
        let z = |k: usize| fmin(fmax(p.ohm(k), z0 / 3.0), 3.0 * z0);
        let n = p.t.len();
        let lo = 0.98 * (0..n).fold(z0 - 1.5 * tol, |m, k| fmin(m, z(k)));
        let hi = 1.02 * (0..n).fold(z0 + 1.5 * tol, |m, k| fmax(m, z(k)));
        let (t0, t1) = (p.t[0], p.t[n - 1]);
        let x = |t: f64| LEFT + (t - t0) / (t1 - t0) * (W - LEFT);
        let y = |z: f64| (hi - z) / (hi - lo) * BOTTOM;
        let lines = self.lines();
        let _ = write!(
            o,
            "<h2>{0}</h2><svg viewBox=\"0 0 {W} {H}\" role=\"img\" aria-label=\"{0}\">",
            esc(&lines[0])
        );
        for (class, v) in [
            ("limit", z0 - tol),
            ("grid", z0),
            ("limit", z0 + tol),
            ("grid", lo),
            ("grid", hi),
        ] {
            let (a, b) = (y(v), (y(v) + 4.0).clamp(10.0, BOTTOM));
            let _ = write!(
                o,
                "<line class=\"{class}\" x1=\"{LEFT}\" x2=\"{W}\" y1=\"{a:.1}\" y2=\"{a:.1}\"/>\
                 <text x=\"58\" y=\"{b:.1}\" text-anchor=\"end\">{v:.1} ohm</text>"
            );
        }
        for k in 0..4 {
            let t = t1 * f64::from(k) / 4.0;
            let _ = write!(
                o,
                "<line class=\"grid\" x1=\"{0:.1}\" x2=\"{0:.1}\" y1=\"0\" y2=\"{BOTTOM}\"/>\
                 <text x=\"{0:.1}\" y=\"254\">{1}</text>",
                x(t),
                self.at(t)
            );
        }
        o.push_str("<polyline class=\"own\" points=\"");
        for k in 0..n {
            let _ = write!(o, "{:.1},{:.1} ", x(p.t[k]), y(z(k)));
        }
        o.push_str("\"/></svg><ul>");
        for l in lines[1..].iter().chain(&self.notices()) {
            let _ = write!(o, "<li>{}</li>", esc(l));
        }
        o.push_str("</ul>");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments() {
        let s = Spec::parse("d1, rise=50p,target=100,tol=7%,er=4,end=2n").unwrap();
        assert_eq!((&s.port[..], s.target), ("d1", Some(100.0)));
        assert!((s.tol - 0.07).abs() < 1e-15 && (s.speed.unwrap() - LIGHT / 2.0).abs() < 1.0);
        assert!((s.rise.unwrap() - 50e-12).abs() < 1e-24 && (s.end.unwrap() - 2e-9).abs() < 1e-22);
        for (bad, says) in [
            ("", "port first"),
            ("target=50", "port first"),
            ("1,50", "NAME=VALUE"),
            ("1,foo=1", "need rise, target"),
            ("1,tol=10", "need percent"),
            ("1,tol=100%", "below 100"),
            ("1,rise=-5p", "more than 0"),
            ("1,er=0.5", "1 or more"),
            ("1,speed=0.5", "m/s"),
        ] {
            let e = Spec::parse(bad).unwrap_err();
            assert!(e.contains(says), "{bad}: {e}");
        }
    }
}
