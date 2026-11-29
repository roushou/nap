//! Sizes written as strings like `"30GiB"` or `"500MB"`.

use std::fmt;
use std::str::FromStr;

use super::de::string_value;

/// A number of bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Bytes(u64);

/// Why a string is not an acceptable size.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("expected a size like `30GiB` or `500MB`, found `{0}`")]
pub struct BytesError(String);

/// The units a size can be written in. Binary units come first, so that a
/// size that is exact in both families is displayed in the binary one.
const UNITS: [(&str, u64); 9] = [
    ("TiB", 1 << 40),
    ("GiB", 1 << 30),
    ("MiB", 1 << 20),
    ("KiB", 1 << 10),
    ("TB", 1_000_000_000_000),
    ("GB", 1_000_000_000),
    ("MB", 1_000_000),
    ("KB", 1_000),
    ("B", 1),
];

impl Bytes {
    /// A size of `bytes` bytes.
    pub fn new(bytes: u64) -> Self {
        Self(bytes)
    }

    /// The size in bytes.
    #[cfg(test)]
    pub fn get(self) -> u64 {
        self.0
    }

    /// The size rounded for reading, in binary units with one decimal:
    /// `29.2GiB`. Not accepted back as input; use `Display` for that.
    pub fn approximately(self) -> String {
        let (unit, per_unit) = UNITS
            .iter()
            .take(4)
            .find(|(_, per_unit)| self.0 >= *per_unit)
            .copied()
            .unwrap_or(("B", 1));
        if per_unit == 1 {
            return format!("{}B", self.0);
        }
        // Integer arithmetic in tenths: floating point is not needed and
        // rounding down never overstates a size.
        let tenths = u128::from(self.0) * 10 / u128::from(per_unit);
        format!("{}.{}{unit}", tenths / 10, tenths % 10)
    }
}

impl FromStr for Bytes {
    type Err = BytesError;

    /// Parses a whole number directly followed by a unit: `B`, the decimal
    /// `KB`, `MB`, `GB`, `TB`, or the binary `KiB`, `MiB`, `GiB`, `TiB`.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || BytesError(text.to_owned());
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        let (number, unit) = text.split_at_checked(digits).ok_or_else(invalid)?;
        let number: u64 = number.parse().map_err(|_| invalid())?;
        let (_, per_unit) = UNITS
            .iter()
            .find(|(name, _)| *name == unit)
            .ok_or_else(invalid)?;
        number.checked_mul(*per_unit).map(Self).ok_or_else(invalid)
    }
}

impl fmt::Display for Bytes {
    /// Writes the size exactly, in the largest unit that divides it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 == 0 {
            return f.write_str("0B");
        }
        let exact = UNITS
            .iter()
            .filter(|(_, per_unit)| self.0.is_multiple_of(*per_unit));
        let (unit, per_unit) = exact
            .min_by_key(|(_, per_unit)| self.0 / per_unit)
            .copied()
            .unwrap_or(("B", 1));
        write!(f, "{}{unit}", self.0 / per_unit)
    }
}

string_value!(
    Bytes,
    expecting = "a size like `30GiB`",
    schema = {
        "type": "string",
        "description": "A size: a whole number and a unit. `B`, decimal `KB`, `MB`, `GB`, `TB`, or binary `KiB`, `MiB`, `GiB`, `TiB`.",
        "pattern": "^[0-9]+(B|KB|MB|GB|TB|KiB|MiB|GiB|TiB)$",
        "examples": ["30GiB", "500MB"],
    },
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::test_util::{reject, round_trip};

    fn bytes(text: &str) -> u64 {
        text.parse::<Bytes>().unwrap().get()
    }

    #[test]
    fn parses_every_unit() {
        assert_eq!(bytes("0B"), 0);
        assert_eq!(bytes("512B"), 512);
        assert_eq!(bytes("3KB"), 3_000);
        assert_eq!(bytes("500MB"), 500_000_000);
        assert_eq!(bytes("2GB"), 2_000_000_000);
        assert_eq!(bytes("1TB"), 1_000_000_000_000);
        assert_eq!(bytes("3KiB"), 3 * 1024);
        assert_eq!(bytes("16MiB"), 16 * 1024 * 1024);
        assert_eq!(bytes("30GiB"), 30 * 1024 * 1024 * 1024);
        assert_eq!(bytes("2TiB"), 2 * 1024 * 1024 * 1024 * 1024);
    }

    #[test]
    fn displays_exactly_in_the_largest_fitting_unit_and_round_trips() {
        for (written, displayed) in [
            ("30GiB", "30GiB"),
            ("500MB", "500MB"),
            ("1024KiB", "1MiB"),
            ("1000KB", "1MB"),
            ("1536MiB", "1536MiB"),
            ("1025B", "1025B"),
            ("0B", "0B"),
            ("0GiB", "0B"),
        ] {
            let size: Bytes = written.parse().unwrap();
            assert_eq!(size.to_string(), displayed);
            assert_eq!(displayed.parse::<Bytes>().unwrap(), size);
            round_trip(&size);
        }
    }

    #[test]
    fn approximates_for_reading() {
        for (bytes, expected) in [
            (0, "0B"),
            (1023, "1023B"),
            (1024, "1.0KiB"),
            (1536, "1.5KiB"),
            (31_384_610_816, "29.2GiB"),
            (30 * (1 << 30), "30.0GiB"),
            (u64::MAX, "16777215.9TiB"),
        ] {
            assert_eq!(Bytes::new(bytes).approximately(), expected);
        }
    }

    #[test]
    fn rejects_anything_but_a_number_and_a_unit() {
        for bad in [
            "",
            "30",
            "GiB",
            "30 GiB",
            "30gib",
            "30GIB",
            "30G",
            "30Gb",
            "1.5GiB",
            "-1GiB",
            "30GiB ",
            "30 gigs",
            "10m",
            "99999999999TiB",
            "٣GiB",
        ] {
            assert_eq!(
                reject::<Bytes>(&format!("{bad:?}")),
                format!("expected a size like `30GiB` or `500MB`, found `{bad}`"),
            );
        }
    }

    #[test]
    fn rejects_non_strings() {
        assert_eq!(
            reject::<Bytes>("30"),
            "invalid type: integer `30`, expected a size like `30GiB`"
        );
    }
}
