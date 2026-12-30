//! Loops on the board, `loops = [{ part, area }]`: the same words with the same meaning for the
//! magnetic fields that act on them (`magnetic-field`, `impulse-field`) and for the field they
//! send out (`radiated-emission`). Every key is allowed and checked for each of them; a kind
//! that has no use for one says so in its notes.

use super::keys::{Keys, same};
use super::{Ctx, Refuse};
use crate::study_file::{Data, Node, Problems, Table, fields, number};

pub(super) const FORM: &str = "loops = [{ part = \"L1\", area = 1e-4 }]";

/// One of `loops`.
#[derive(Clone, Debug)]
pub(super) struct Loop {
    /// A part in the loop: its current flows around it, and a voltage stands in series with it.
    pub part: String,
    /// The pin of `part` that the loop passes.
    pub node: String,
    /// Pins of `part`.
    pub pins: usize,
    /// m^2, of one turn.
    pub area: f64,
    /// Negative: wound the other way.
    pub turns: f64,
    /// Degrees between the field and the axis of the loop.
    pub angle: Option<f64>,
    /// Name of the direction it lies in; empty: none given.
    pub axis: String,
    /// Length once around (m).
    pub around: Option<f64>,
}

/// The loops of the test; empty: the plan names none.
pub(super) fn of(c: &Ctx<'_>) -> Result<Vec<Loop>, Refuse> {
    let Some(e) = Keys(c.test).get("loops") else {
        return Ok(Vec::new());
    };
    let list: Vec<&Node> = match &e.value.data {
        Data::List(l) if !l.is_empty() => l.iter().collect(),
        Data::Table(_) => vec![&e.value],
        _ => return Err(Refuse::Plan(format!("loops: need {FORM}"))),
    };
    let mut out: Vec<Loop> = Vec::new();
    for (i, n) in list.iter().enumerate() {
        let what = format!("loops, number {}", i + 1);
        let mut p = Problems::new("");
        let known = ["part", "node", "area", "turns", "angle", "axis", "around"];
        let t = fields(&what, n, &known, &mut p);
        p.check().map_err(|p| Refuse::Plan(p.to_string()))?;
        let t = t.ok_or(Refuse::Plan(format!("{what}: need {FORM}")))?;
        let l = one(c, t).map_err(|m| Refuse::Plan(format!("{what}: {m}")))?;
        if (out.iter()).any(|x| x.part.eq_ignore_ascii_case(&l.part) && same(&x.node, &l.node)) {
            return Err(Refuse::Plan(format!(
                "{what}: {} is there twice; one loop has one area",
                l.part
            )));
        }
        out.push(l);
    }
    Ok(out)
}

fn one(c: &Ctx<'_>, t: &Table) -> Result<Loop, String> {
    let text = |k: &str| match t.get(k).map(|n| &n.data) {
        None => Ok(None),
        Some(Data::Text(s)) if !s.trim().is_empty() => Ok(Some(s.trim().to_string())),
        Some(_) => Err(format!("{k}: need a text in quotes")),
    };
    let num = |k: &str| match t.get(k) {
        None => Ok(None),
        Some(n) => number(n).map(Some).ok_or(format!("{k}: need a number")),
    };
    let part = text("part")?.ok_or("part = \"L1\" is missing: a part of the loop")?;
    let hit = (c.top.parts.iter()).find(|p| p.name.eq_ignore_ascii_case(&part));
    let nodes = &hit
        .ok_or(format!("the deck has no part {part} at the top level"))?
        .nodes;
    let node = match text("node")? {
        Some(n) if nodes.iter().any(|x| same(x, &n)) => n,
        Some(n) => {
            return Err(format!(
                "{part} is not at node {n}, it has {}",
                nodes.join(" ")
            ));
        }
        None if nodes.len() == 2 => nodes[0].clone(),
        None => {
            return Err(format!(
                "node = \"...\" is missing: {part} has the nodes {}, and the loop passes one",
                nodes.join(" ")
            ));
        }
    };
    if nodes.len() == 2 && same(&nodes[0], &nodes[1]) {
        return Err(format!("both ends of {part} are at {node}"));
    }
    let area = num("area")?.ok_or(
        "area is missing: the area of the loop in m2 (over a plane: length x height); there is no \
         default",
    )?;
    if area <= 0.0 {
        return Err("area: must be above 0".into());
    }
    let turns = num("turns")?.unwrap_or(1.0);
    if turns == 0.0 {
        return Err("turns: 0 is no loop (negative: wound the other way)".into());
    }
    let around = num("around")?;
    if around.is_some_and(|a| a <= 0.0) {
        return Err("around: need a length above 0 m, once around the loop".into());
    }
    Ok(Loop {
        part,
        node,
        pins: nodes.len(),
        area,
        turns,
        angle: num("angle")?,
        axis: text("axis")?.unwrap_or_default(),
        around,
    })
}
