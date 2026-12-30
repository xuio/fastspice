//! The cable of a port, `cable = { length, board, height, drop, radius, end, pair, screen }`: one
//! table for `radiated-emission`, `disturbance-power` and `radiated-rf`. Every key is allowed and
//! checked for each of them, and a default is the same for all: `height` and `radius` have one
//! (and the notes say when it is used), `length` and `board` have none, because they decide the
//! result.

use fs_emi::radiate::{self, FarEnd, Site};

use super::Refuse;
use super::keys::Numbers;
use crate::emc::plan::Port;
use crate::study_file::{Data, number};

/// Above the ground plane, m: the table of a radiated test, and the clamp.
const HEIGHT: f64 = 0.8;
/// Of the whole cable, m.
const RADIUS: f64 = 1e-3;
/// Impedance of a wire and the return inside, ohm.
const PAIR: f64 = 100.0;

pub(super) struct Cable {
    what: String,
    length: Option<f64>,
    board: Option<f64>,
    pub height: f64,
    pub radius: f64,
    drop: Option<f64>,
    pub end: FarEnd,
    pub pair: f64,
    /// The return is a screen around the wires.
    pub screen: bool,
    /// The keys that are not in the plan and have a default.
    defaults: Vec<String>,
}

impl Cable {
    /// `None`: the port has none.
    pub fn of(port: &Port) -> Result<Option<Cable>, Refuse> {
        let Some(n) = port.key("cable") else {
            return Ok(None);
        };
        let known = [
            "length", "board", "height", "drop", "radius", "end", "pair", "screen",
        ];
        let t = Numbers::new(format!("[port.{}] cable", port.name), n, &known)?;
        let wrong = |k: &str, need: &str| Refuse::Plan(format!("{}.{k}: need {need}", t.what));
        let size = |k: &str| match t.get(k)? {
            Some(v) if v <= 0.0 => Err(wrong(k, "a length above 0 m")),
            v => Ok(v),
        };
        let end = match t.table.get("end").map(|n| (&n.data, number(n))) {
            None => FarEnd::Open,
            Some((Data::Text(s), _)) if s.trim() == "open" => FarEnd::Open,
            Some((Data::Text(s), _)) if s.trim() == "ground" => FarEnd::Ground(0.0),
            Some((_, Some(r))) if r >= 0.0 => FarEnd::Ground(r),
            Some(_) => {
                let need = "\"open\", \"ground\" or the ohms to the ground plane";
                return Err(wrong("end", need));
            }
        };
        let drop = match t.get("drop")? {
            Some(v) if v < 0.0 => return Err(wrong("drop", "a length of 0 m or more")),
            v => v,
        };
        let screen = match t.table.get("screen").map(|n| &n.data) {
            None => false,
            Some(Data::Bool(b)) => *b,
            Some(_) => return Err(wrong("screen", "true or false")),
        };
        let pair = t.get("pair")?.unwrap_or(PAIR);
        if !(10.0..=1000.0).contains(&pair) {
            return Err(wrong("pair", "10 to 1000 ohm"));
        }
        let (h, a) = (size("height")?, size("radius")?);
        let mut defaults = Vec::new();
        if h.is_none() {
            defaults.push(format!("height = {HEIGHT}"));
        }
        if a.is_none() {
            defaults.push(format!("radius = {RADIUS}"));
        }
        let (height, radius) = (h.unwrap_or(HEIGHT), a.unwrap_or(RADIUS));
        if height < 2.0 * radius {
            return Err(wrong("height", "more than twice the radius"));
        }
        Ok(Some(Cable {
            length: size("length")?,
            board: size("board")?,
            height,
            radius,
            drop,
            end,
            pair,
            screen,
            defaults,
            what: t.what,
        }))
    }

    /// Board and cable as the antenna.
    pub fn antenna(&self, site: Site) -> Result<radiate::Cable, Refuse> {
        let missing = |k: &str, why: &str| {
            let what = &self.what;
            Refuse::Plan(format!("{what}.{k} is missing: {why}"))
        };
        let c = radiate::Cable {
            board: self.board.ok_or_else(|| {
                missing(
                    "board",
                    "the length of the board behind the connector, in m; it decides the result",
                )
            })?,
            length: (self.length)
                .ok_or_else(|| missing("length", "the length of the cable outside, in m"))?,
            height: self.height,
            drop: self.drop.unwrap_or(match self.end {
                FarEnd::Open => 0.0,
                FarEnd::Ground(_) => self.height,
            }),
            radius: self.radius,
            end: self.end,
        };
        (c.check(site)).map_err(|m| Refuse::Plan(format!("{}: {m}", self.what)))?;
        Ok(c)
    }

    /// Says which numbers are not from the plan.
    pub fn note(&self, notes: &mut Vec<String>) {
        if !self.defaults.is_empty() {
            notes.push(format!(
                "{}: {} (m) is the default, not a number of the plan",
                self.what,
                self.defaults.join(", ")
            ));
        }
    }
}
