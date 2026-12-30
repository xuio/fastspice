//! The log line that says what a `.hb` solution used: tones, orders and the index vector of every
//! row, which the `.raw` has no place for. Stable text (docs/USER-GUIDE.md 4.8): the Python package
//! and the playground read it.

use super::ac::tag;
use super::set::FreqSet;

fn list<T: ToString>(v: impl IntoIterator<Item = T>) -> String {
    let v: Vec<String> = v.into_iter().map(|x| x.to_string()).collect();
    v.join(" ")
}

impl FreqSet {
    /// `tones 100000000 110000000 Hz, order 15 3, maxorder 9`. A tone reads back to the same bits.
    fn used(&self) -> String {
        format!(
            "tones {} Hz, order {}, maxorder {}",
            list(&self.tones),
            list(&self.order),
            self.maxorder
        )
    }

    /// `.hb: tones ..., lines 0:0 1:-1 ...`: the first name of every row, in the order of the rows.
    pub fn rows_line(&self) -> String {
        let zero = vec![0; self.tones.len()];
        let name = |l: usize| tag(self.lines[l].names.first().unwrap_or(&zero));
        let names = list(self.sorted().into_iter().map(name));
        format!(".hb: {}, lines {names}", self.used())
    }

    /// `.ac hb: tones ...` and `.noise hb: tones ..., input at sideband 1`.
    pub fn sides_line(&self, card: &str, input: Option<&[i32]>) -> String {
        let input = input.map_or(String::new(), |k| format!(", input at sideband {}", tag(k)));
        format!("{card}: {}{input}", self.used())
    }
}
