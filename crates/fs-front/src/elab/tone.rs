//! `TONE(freq v=peak | dbm=power [z=ohm] [ph=degrees] [am=depth fam=freq])` on V and I sources
//! sine tones that add up, with the level as a power and amplitude modulation as words.
//! fastspice's own: LTspice stops at the word. All of it becomes one sum of sines from t = 0
//! (`WaveKind::Tones`), so `.tran` and `.hb` read the same waveform.
//!
//! - `dbm`: the power that the resistance `z` takes at the source's terminals. A voltage source
//!   with the series resistance `Rser` then has the peak value `sqrt(2 P z) (z + Rser) / z`, with
//!   `z = Rser` (the default) that is the available power; a current source `sqrt(2 P / z)`.
//! - AM: `A (1 + d sin(2 pi fm t)) sin(2 pi f t + p)` = the carrier and two tones of `d A / 2`:
//!   `sin a sin b = (cos(a - b) - cos(a + b)) / 2`. `A` is the unmodulated carrier.

use super::*;

const LEVEL_KEY: &str = "fs:src:tone:level";

/// Six digits, as one would write them.
fn short(x: f64) -> String {
    let t = format!("{x:.5e}");
    t.parse::<f64>().map_or(t, |x| x.to_string())
}

/// 10^(dBm / 10) mW in W.
fn watt(dbm: f64) -> f64 {
    1e-3 * fs_libm::pow(10.0, dbm / 10.0)
}

impl Elab<'_> {
    /// The waveform of all `TONE` words of source `name`; the mean value (first value) is 0.
    pub(super) fn tones(
        &mut self,
        name: &str,
        letter: char,
        words: &[String],
        rser: Option<&Value>,
        env: usize,
    ) -> Result<Wave, LErr> {
        self.diags.feature("fs:src:tone");
        let rser = match rser {
            None => Some(0.0),
            Some(Value::Num(r)) => Some(*r),
            Some(_) => None,
        };
        let mut args = vec![0.0];
        let mut from = Vec::new();
        let mut levels = Vec::new();
        for w in words {
            levels.extend(self.tone(name, letter, w, rser, env, &mut args, &mut from)?);
        }
        // one line per source, also with `.step`
        let head = format!("{name}: peak value from dbm=");
        let said = |d: &crate::Diagnostic| d.key == LEVEL_KEY && d.message.starts_with(&head);
        if !levels.is_empty() && !self.diags.list.iter().any(said) {
            let at = if self.stepped {
                " (first .step point)"
            } else {
                ""
            };
            self.diags.push(
                Severity::Notice,
                LEVEL_KEY,
                self.cur_loc,
                format!("{head}{at}: {}", levels.join(", ")),
            );
        }
        Ok(Wave {
            kind: WaveKind::Tones,
            args,
            ncycles: None,
            pwl: from,
            pwl_repeat: None,
            samples: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn tone(
        &mut self,
        name: &str,
        letter: char,
        text: &str,
        rser: Option<f64>,
        env: usize,
        out: &mut Vec<f64>,
        from: &mut Vec<(f64, f64)>,
    ) -> Result<Option<String>, LErr> {
        let bad = |m: String| err("syntax:src:tone", format!("{name}: TONE({text}): {m}"));
        let level = if letter == 'v' { "v" } else { "i" };
        let keys = [level, "dbm", "z", "ph", "am", "fam"];
        let mut freq = None;
        let mut given: [Option<f64>; 6] = [None; 6];
        for a in split_args(text) {
            let (slot, v) = match kv(&a) {
                None if freq.is_none() => (&mut freq, a.as_str()),
                None => {
                    return Err(bad(format!(
                        "{a}: only the frequency stands without a name, then {level}= or dbm=, z=, \
                         ph=, am=, fam="
                    )));
                }
                Some((k, v)) => {
                    let Some(i) = keys.iter().position(|x| k.eq_ignore_ascii_case(x)) else {
                        return Err(bad(format!(
                            "{k}= is not known here; known are {level}=, dbm=, z=, ph=, am=, fam="
                        )));
                    };
                    (&mut given[i], v)
                }
            };
            if slot.is_some() {
                return Err(bad(format!("{a}: given twice")));
            }
            let x = self.eval_wave_num(v, env)?;
            if !x.is_finite() {
                return Err(bad(format!("{a} is not a finite number")));
            }
            *slot = Some(x);
        }
        let [peak, dbm, z, ph, am, fam] = given;
        let Some(f) = freq else {
            return Err(bad("the frequency is missing".into()));
        };
        if f <= 0.0 {
            return Err(bad("the frequency must be above 0".into()));
        }
        if z.is_some() && dbm.is_none() {
            return Err(bad(format!("z= belongs to dbm=, {level}= does not use it")));
        }
        let mut said = None;
        let a = match (peak, dbm) {
            (Some(a), None) => a,
            (None, Some(level)) => {
                let Some(rser) = rser else {
                    return Err(bad("dbm= needs a plain number as Rser=".into()));
                };
                let Some(z) = z.or((rser > 0.0).then_some(rser)) else {
                    return Err(bad(
                        "dbm= needs the resistance the power goes to: z=50, or Rser=50 on the \
                         source"
                            .into(),
                    ));
                };
                if z <= 0.0 {
                    return Err(bad("z= must be above 0".into()));
                }
                let p = watt(level);
                let (a, unit) = if letter == 'v' {
                    (fs_libm::sqrt(2.0 * p * z) * ((z + rser) / z), "V")
                } else {
                    (fs_libm::sqrt(2.0 * p / z), "A")
                };
                said = Some(format!(
                    "{} dBm into {} ohm = {} {unit}",
                    short(level),
                    short(z),
                    short(a)
                ));
                a
            }
            _ => {
                return Err(bad(format!(
                    "the level is missing: either {level}= or dbm="
                )));
            }
        };
        let ph = ph.unwrap_or(0.0);
        out.extend([a, f, ph]);
        from.push((f, 0.0));
        match (am, fam) {
            (None, None) => {}
            (Some(d), Some(fm)) => {
                if !(0.0..=1.0).contains(&d) {
                    return Err(bad("am= is the depth, 0 to 1 (80 % = 0.8)".into()));
                }
                if !(fm > 0.0 && fm < f) {
                    return Err(bad("fam= must be above 0 and below the carrier".into()));
                }
                if d != 0.0 {
                    // d A / 2 cos(x) = d A / 2 sin(x + 90 deg), -cos(x) = sin(x - 90 deg)
                    out.extend([0.5 * d * a, f - fm, ph + 90.0]);
                    out.extend([0.5 * d * a, f + fm, ph - 90.0]);
                    from.extend([(f, -fm), (f, fm)]);
                }
            }
            _ => return Err(bad("AM needs both am= and fam=".into())),
        }
        Ok(said)
    }
}
