//! Goals and the ranking of designs: limits first, then the objective.

use std::cmp::Ordering;

/// What is wanted of a measured value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Want {
    /// `min <= value <= max`. `scale` = the size of one unit of violation; without it |limit|,
    /// for a range half its width.
    Limits {
        min: Option<f64>,
        max: Option<f64>,
        scale: Option<f64>,
    },
    Minimize,
    Maximize,
}

/// One checked goal.
#[derive(Clone, Debug)]
pub struct Goal {
    pub name: String,
    pub want: Want,
    /// The scale in use; 1 for an objective.
    pub scale: f64,
}

impl Goal {
    /// How far `v` lies outside the limits (negative = inside), or the objective as a value to
    /// minimize. The largest one over the operating conditions is the worst.
    pub(super) fn cost(&self, v: f64) -> f64 {
        match self.want {
            Want::Limits { min, max, .. } => {
                let low = min.map_or(f64::NEG_INFINITY, |m| m - v);
                let high = max.map_or(f64::NEG_INFINITY, |m| v - m);
                if low > high { low } else { high }
            }
            Want::Minimize => v,
            Want::Maximize => -v,
        }
    }

    pub fn is_limit(&self) -> bool {
        matches!(self.want, Want::Limits { .. })
    }
}

/// The goals of a search: at least one, at most one objective.
#[derive(Clone, Debug)]
pub struct Goals(Vec<Goal>);

/// A design's result for one goal, the worst over the operating conditions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reached {
    /// The worst value; `None` = no condition gave one.
    pub value: Option<f64>,
    /// The condition (index) it belongs to, the first one of equal ones.
    pub condition: usize,
    /// Distance to the nearest limit in units of the scale, negative = missed; `None` for an
    /// objective or without a value.
    pub margin: Option<f64>,
    /// Number of conditions without a value.
    pub missing: usize,
}

/// Rank of a design; smaller is better. Equal scores are ordered by the lower design number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Score {
    /// 0 = all limits met, 1 = a limit missed, 2 = a value is missing.
    pub class: u8,
    /// Number of missing values, over all goals and conditions.
    pub missing: u32,
    /// Class 0: the objective, turned round for "maximize". Else the sum of (violation /
    /// scale)^2 over the goals that have a value.
    pub key: f64,
}

impl Score {
    /// Without any result.
    pub(super) const NONE: Score = Score {
        class: 2,
        missing: u32::MAX,
        key: f64::INFINITY,
    };
}

impl Eq for Score {}

impl PartialOrd for Score {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

impl Ord for Score {
    fn cmp(&self, o: &Self) -> Ordering {
        self.class
            .cmp(&o.class)
            .then(self.missing.cmp(&o.missing))
            .then(self.key.total_cmp(&o.key))
    }
}

impl Goals {
    pub fn new(goals: &[(String, Want)]) -> Result<Goals, String> {
        if goals.is_empty() {
            return Err("no goal: give at least one limit or an objective".into());
        }
        let mut out: Vec<Goal> = vec![];
        for (name, want) in goals {
            let err = |m: &str| Err(format!("goal {name}: {m}"));
            let mut scale = 1.0;
            if let Want::Limits { min, max, scale: s } = want {
                if [min, max, s].into_iter().flatten().any(|v| !v.is_finite()) {
                    return err("limits and scale must be finite numbers");
                }
                let own = match (min, max) {
                    (None, None) => return err("give min, max or both"),
                    (Some(a), Some(b)) if a > b => return err("min is larger than max"),
                    (Some(a), Some(b)) => 0.5 * (b - a),
                    (Some(a), None) | (None, Some(a)) => a.abs(),
                };
                scale = s.unwrap_or(own);
                if s.is_some_and(|s| s <= 0.0) {
                    return err("scale must be larger than 0");
                }
                if scale == 0.0 {
                    return err(
                        "a limit of 0 (or min = max) has no size of its own: add scale = how far \
                         outside counts as clearly wrong",
                    );
                }
            } else if let Some(o) = out.iter().find(|g| !g.is_limit()) {
                return Err(format!(
                    "goals {} and {name}: only one goal can be minimized or maximized, give the \
                     others limits",
                    o.name
                ));
            }
            out.push(Goal {
                name: name.clone(),
                want: *want,
                scale,
            });
        }
        Ok(Goals(out))
    }

    pub fn goals(&self) -> &[Goal] {
        &self.0
    }

    /// No objective: every design that meets the limits is as good as any other.
    pub fn limits_only(&self) -> bool {
        self.0.iter().all(Goal::is_limit)
    }

    /// Rank a design. `values[condition][goal]`; `None` or a value that is not finite counts
    /// as missing, a condition whose run failed is a row of `None`.
    pub fn judge(&self, values: &[Vec<Option<f64>>]) -> (Score, Vec<Reached>) {
        let mut score = Score {
            class: 0,
            missing: u32::from(values.is_empty()),
            key: 0.0,
        };
        let mut objective = 0.0;
        let mut all = vec![];
        for (i, g) in self.0.iter().enumerate() {
            let mut worst: Option<(f64, f64, usize)> = None;
            let mut missing = 0;
            for (c, row) in values.iter().enumerate() {
                match row.get(i).copied().flatten().filter(|v| v.is_finite()) {
                    Some(v) => {
                        let cost = g.cost(v);
                        if worst.is_none_or(|w| cost > w.0) {
                            worst = Some((cost, v, c));
                        }
                    }
                    None => missing += 1,
                }
            }
            score.missing += missing as u32;
            let mut margin = None;
            if let Some((cost, ..)) = worst {
                if g.is_limit() {
                    let d = cost / g.scale;
                    margin = Some(-d);
                    if cost > 0.0 {
                        score.class = 1;
                        score.key += d * d;
                    }
                } else {
                    objective = cost;
                }
            }
            all.push(Reached {
                value: worst.map(|w| w.1),
                condition: worst.map_or(0, |w| w.2),
                margin,
                missing,
            });
        }
        if score.missing > 0 {
            score.class = 2;
        } else if score.class == 0 {
            score.key = objective;
        }
        score.key += 0.0; // no negative zero in the order
        (score, all)
    }
}
