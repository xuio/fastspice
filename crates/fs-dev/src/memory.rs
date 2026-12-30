//! What a device group remembers between two time points, for the saved state of a transient
//! (`.tran ... save`).
//!
//! Every group answers [`crate::api::Group::memory`]; there is no default, so a new kind cannot be
//! forgotten without a word. The core saves the state slots of every group; what a group keeps in
//! its own fields goes through [`Pack`] and [`Unpack`], one list of words per instance.

/// Where a group's memory lies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Memory {
    /// It remembers nothing. The core checks that it declared no state slots.
    Nothing,
    /// All of it lies in the state slots it declared.
    States,
    /// It keeps memory of its own as well: `memory_save` and `memory_load`.
    Own,
    /// Its state cannot be saved; the reason, for the message.
    Refused(&'static str),
}

/// A delay that reaches further back than the waves in the saved state.
pub const SHORT: &str = "its delay is longer than in the circuit that was saved, and the waves of \
                         the time before are not kept: give the longest delay in the settling run";

/// The words of one instance, in the order written.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pack(pub Vec<u64>);

impl Pack {
    pub fn u(&mut self, v: u64) -> &mut Self {
        self.0.push(v);
        self
    }
    pub fn f(&mut self, v: f64) -> &mut Self {
        self.u(v.to_bits())
    }
    pub fn b(&mut self, v: bool) -> &mut Self {
        self.u(u64::from(v))
    }
    pub fn fs(&mut self, v: &[f64]) -> &mut Self {
        self.u(v.len() as u64);
        self.0.extend(v.iter().map(|x| x.to_bits()));
        self
    }
    pub fn of(&mut self, v: Option<f64>) -> &mut Self {
        self.b(v.is_some()).f(v.unwrap_or(0.0))
    }
}

/// Reads the words of a [`Pack`] in the same order. A list that does not fit is an error, never a
/// guess.
#[derive(Debug)]
pub struct Unpack<'a> {
    words: &'a [u64],
}

impl<'a> Unpack<'a> {
    pub fn new(words: &'a [u64]) -> Self {
        Unpack { words }
    }
    pub fn u(&mut self) -> Result<u64, String> {
        let (&w, rest) = (self.words.split_first()).ok_or("the saved memory is too short")?;
        self.words = rest;
        Ok(w)
    }
    pub fn f(&mut self) -> Result<f64, String> {
        self.u().map(f64::from_bits)
    }
    pub fn b(&mut self) -> Result<bool, String> {
        match self.u()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("a yes/no value of the saved memory is neither".into()),
        }
    }
    /// A length, at most what is left (a damaged one must not allocate).
    pub fn count(&mut self) -> Result<usize, String> {
        let n = self.u()?;
        usize::try_from(n)
            .ok()
            .filter(|&n| n <= self.words.len())
            .ok_or_else(|| "a length in the saved memory is too large".into())
    }
    pub fn fs(&mut self) -> Result<Vec<f64>, String> {
        let n = self.count()?;
        (0..n).map(|_| self.f()).collect()
    }
    pub fn of(&mut self) -> Result<Option<f64>, String> {
        let (some, v) = (self.b()?, self.f()?);
        Ok(some.then_some(v))
    }
    /// All words must have been read.
    pub fn end(&self) -> Result<(), String> {
        if self.words.is_empty() {
            Ok(())
        } else {
            Err("the saved memory is too long".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_come_back_and_misfits_are_errors() {
        let mut p = Pack::default();
        p.f(-0.0)
            .b(true)
            .fs(&[1.5, f64::INFINITY])
            .of(None)
            .of(Some(2.0));
        let mut u = Unpack::new(&p.0);
        assert_eq!(u.f().unwrap().to_bits(), (-0.0f64).to_bits());
        assert!(u.b().unwrap());
        assert_eq!(u.fs().unwrap(), [1.5, f64::INFINITY]);
        assert_eq!((u.of().unwrap(), u.of().unwrap()), (None, Some(2.0)));
        assert!(u.end().is_ok() && u.u().is_err());
        assert!(Unpack::new(&[7]).b().is_err());
        assert!(Unpack::new(&[1 << 60, 0]).fs().is_err());
        assert!(Unpack::new(&[1]).end().is_err());
    }
}
