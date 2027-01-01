//! Numbers taken from EMC standards, one file per standard: single values with edition and
//! clause, no copied text. Every file lists what does not come from the text: a constant whose
//! name ends in `_UNCONFIRMED` was written from general knowledge and has not been compared with
//! it, one that ends in `_ESTIMATE` is from secondary sources (its test never says PASS or FAIL),
//! one that ends in `_OWN` is our own choice where the text gives no value. [`unconfirmed`]
//! collects them; a circuit that uses one says so in its text, and
//! `release_check_no_unconfirmed_numbers` (fs-cli) keeps the first kind out of a release.

pub mod cispr16_1_1;
pub mod cispr16_1_2;
pub mod cispr16_2_3;
pub mod iec60990;
pub mod iec61000_3_3;
pub mod iec61000_4_11;
pub mod iec61000_4_12;
pub mod iec61000_4_15;
pub mod iec61000_4_16;
pub mod iec61000_4_18;
pub mod iec61000_4_19;
pub mod iec61000_4_2;
pub mod iec61000_4_29;
pub mod iec61000_4_3;
pub mod iec61000_4_4;
pub mod iec61000_4_5;
pub mod iec61000_4_6;
pub mod iec61000_4_8;
pub mod iec61000_4_9;
pub mod product;

/// A number that is not from the text of its standard: not compared yet, an estimate, or our own
/// choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unconfirmed {
    /// The constant's name.
    pub name: &'static str,
    pub standard: &'static str,
    /// What it is, in words.
    pub what: &'static str,
}

impl Unconfirmed {
    /// Our own choice: the text gives no value for it.
    pub fn own(&self) -> bool {
        self.name.ends_with("_OWN")
    }
    /// From secondary sources; what uses it is an estimate.
    pub fn estimate(&self) -> bool {
        self.name.ends_with("_ESTIMATE")
    }
    /// Neither of the two: it keeps a release from passing its tests.
    pub fn open(&self) -> bool {
        !self.own() && !self.estimate()
    }
    /// The sentence for a report.
    pub fn say(&self) -> String {
        let kind = if self.own() {
            return format!(
                "own choice, {} gives no value: {}",
                self.standard, self.what
            );
        } else if self.estimate() {
            "estimate, from secondary sources, not"
        } else {
            "UNCONFIRMED, not yet"
        };
        format!(
            "{kind} compared with the text of {}: {}",
            self.standard, self.what
        )
    }
}

/// Every unconfirmed number, estimate and own choice of the crate, in file order.
pub fn unconfirmed() -> Vec<Unconfirmed> {
    [
        cispr16_1_2::UNCONFIRMED,
        iec61000_4_4::UNCONFIRMED,
        iec61000_4_5::UNCONFIRMED,
        iec61000_4_6::UNCONFIRMED,
        iec61000_4_12::UNCONFIRMED,
        iec61000_4_29::UNCONFIRMED,
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    /// An estimate and an own choice may be in a release, everything else may not.
    #[test]
    fn kinds() {
        for (name, open, says) in [
            ("X_UNCONFIRMED", true, "UNCONFIRMED, not yet compared"),
            ("X", true, "UNCONFIRMED, not yet compared"),
            ("X_ESTIMATE", false, "estimate, from secondary sources"),
            ("X_OWN", false, "own choice"),
        ] {
            let u = super::Unconfirmed {
                name,
                standard: "S",
                what: "w",
            };
            assert_eq!(u.open(), open, "{name}");
            assert!(u.say().starts_with(says), "{}", u.say());
        }
    }

    /// Every constant with the name of one of the three kinds is in the list of its file, and the
    /// reverse.
    #[test]
    fn list_and_constants_agree() {
        let src = [
            include_str!("cispr16_1_1.rs"),
            include_str!("../detect_tests.rs"),
            include_str!("cispr16_1_2.rs"),
            include_str!("cispr16_2_3.rs"),
            include_str!("iec61000_4_2.rs"),
            include_str!("iec61000_4_3.rs"),
            include_str!("iec61000_4_4.rs"),
            include_str!("iec61000_4_5.rs"),
            include_str!("iec61000_4_6.rs"),
            include_str!("iec61000_4_12.rs"),
            include_str!("iec61000_4_18.rs"),
            include_str!("iec61000_4_15.rs"),
            include_str!("iec61000_4_16.rs"),
            include_str!("iec61000_4_19.rs"),
            include_str!("iec61000_3_3.rs"),
            include_str!("iec61000_4_11.rs"),
            include_str!("iec61000_4_29.rs"),
            include_str!("iec61000_4_8.rs"),
            include_str!("iec61000_4_9.rs"),
        ]
        .concat();
        let mut in_code: Vec<&str> = src
            .lines()
            .filter_map(|l| l.trim().strip_prefix("pub const ")?.split(':').next())
            .filter(|n| {
                ["_UNCONFIRMED", "_ESTIMATE", "_OWN"]
                    .iter()
                    .any(|k| n.ends_with(k))
            })
            .collect();
        let list = super::unconfirmed();
        let mut listed: Vec<&str> = list.iter().map(|u| u.name).collect();
        in_code.sort_unstable();
        listed.sort_unstable();
        assert_eq!(in_code, listed);
    }
}
