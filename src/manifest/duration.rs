//! Durations written as strings like `"6h"` or `"1h 30m"`.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use super::de::string_value;

/// Why a string is not an acceptable duration.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DurationError {
    /// The string is not a duration at all, or uses an unknown unit.
    #[error("expected a duration like `6h` or `1h 30m`, found `{0}`")]
    Invalid(String),
    /// The duration parses but is zero.
    #[error("expected a duration greater than zero, found `{0}`")]
    Zero(String),
}

/// Parses one or more `<number><unit>` parts, optionally separated by spaces.
///
/// Deliberately stricter than `humantime`: one spelling per unit, and no
/// months or years, whose length a scheduler cannot pin down.
fn parse(text: &str) -> Result<Duration, DurationError> {
    let invalid = || DurationError::Invalid(text.to_owned());

    let mut total_seconds: u64 = 0;
    let mut rest = text;
    loop {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let (number, after_number) = rest.split_at_checked(digits).ok_or_else(invalid)?;
        let number: u64 = number.parse().map_err(|_| invalid())?;

        let mut after_unit = after_number.chars();
        let seconds_per_unit = match after_unit.next() {
            Some('s') => 1,
            Some('m') => 60,
            Some('h') => 60 * 60,
            Some('d') => 24 * 60 * 60,
            Some('w') => 7 * 24 * 60 * 60,
            _ => return Err(invalid()),
        };
        total_seconds = number
            .checked_mul(seconds_per_unit)
            .and_then(|seconds| total_seconds.checked_add(seconds))
            .ok_or_else(invalid)?;

        rest = after_unit.as_str();
        if rest.is_empty() {
            break;
        }
        rest = rest.trim_start_matches(' ');
    }

    if total_seconds == 0 {
        return Err(DurationError::Zero(text.to_owned()));
    }
    Ok(Duration::from_secs(total_seconds))
}

/// Writes a duration the way [`parse`] reads it, e.g. `1d 6h`.
fn format(duration: Duration, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let mut seconds = duration.as_secs();
    let mut first = true;
    for (unit, seconds_per_unit) in [('d', 24 * 60 * 60), ('h', 60 * 60), ('m', 60), ('s', 1)] {
        let count = seconds / seconds_per_unit;
        seconds %= seconds_per_unit;
        if count == 0 {
            continue;
        }
        if !first {
            f.write_str(" ")?;
        }
        write!(f, "{count}{unit}")?;
        first = false;
    }
    Ok(())
}

macro_rules! duration_type {
    ($(#[$doc:meta])* $name:ident, $description:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(Duration);

        impl FromStr for $name {
            type Err = DurationError;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                parse(text).map(Self)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                format(self.0, f)
            }
        }

        string_value!(
            $name,
            expecting = "a duration like `6h`",
            schema = {
                "type": "string",
                "description": $description,
                "pattern": "^[0-9]+[smhdw]( *[0-9]+[smhdw])*$",
                "examples": ["30m", "6h", "1h 30m", "7d"],
            },
        );
    };
}

duration_type!(
    /// How long to wait between runs of an `every` trigger.
    Interval,
    "A duration greater than zero: a whole number and a unit (`s`, `m`, `h`, `d` or `w`), optionally several in a row, like `1h 30m`."
);

duration_type!(
    /// How long an action may run before Nap stops it.
    Timeout,
    "A duration greater than zero: a whole number and a unit (`s`, `m`, `h`, `d` or `w`), optionally several in a row, like `1h 30m`."
);

duration_type!(
    /// How long ago something was last modified.
    Age,
    "A duration greater than zero: a whole number and a unit (`s`, `m`, `h`, `d` or `w`), optionally several in a row, like `1h 30m`."
);

duration_type!(
    /// How long a request for confirmation waits for an answer.
    Within,
    "A duration greater than zero: a whole number and a unit (`s`, `m`, `h`, `d` or `w`), optionally several in a row, like `1h 30m`."
);

impl Interval {
    /// The underlying duration. Never zero.
    pub fn get(self) -> Duration {
        self.0
    }
}

impl Timeout {
    /// The underlying duration. Never zero.
    pub fn get(self) -> Duration {
        self.0
    }
}

impl Within {
    /// The underlying duration. Never zero.
    pub fn get(self) -> Duration {
        self.0
    }
}

impl Age {
    /// An age of `duration`.
    pub fn new(duration: Duration) -> Self {
        Self(duration)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::test_util::{reject, round_trip};

    fn seconds(text: &str) -> u64 {
        text.parse::<Interval>().unwrap().get().as_secs()
    }

    #[test]
    fn parses_every_unit() {
        assert_eq!(seconds("45s"), 45);
        assert_eq!(seconds("30m"), 30 * 60);
        assert_eq!(seconds("6h"), 6 * 3600);
        assert_eq!(seconds("7d"), 7 * 86_400);
        assert_eq!(seconds("2w"), 14 * 86_400);
        assert_eq!(
            "30m".parse::<Timeout>().unwrap().get(),
            Duration::from_secs(1800)
        );
    }

    #[test]
    fn parses_several_parts() {
        assert_eq!(seconds("1h 30m"), 5400);
        assert_eq!(seconds("1h30m"), 5400);
        assert_eq!(seconds("1h   30m 15s"), 5415);
        assert_eq!(seconds("0h 5m"), 300);
        assert_eq!(seconds("30m 30m"), 3600);
    }

    #[test]
    fn displays_in_the_largest_units_and_round_trips() {
        for (written, displayed) in [
            ("6h", "6h"),
            ("90m", "1h 30m"),
            ("1w", "7d"),
            ("36h", "1d 12h"),
            ("3661s", "1h 1m 1s"),
        ] {
            let interval: Interval = written.parse().unwrap();
            assert_eq!(interval.to_string(), displayed);
            assert_eq!(displayed.parse::<Interval>().unwrap(), interval);
            round_trip(&interval);
            round_trip(&written.parse::<Timeout>().unwrap());
        }
    }

    #[test]
    fn rejects_anything_but_number_unit_parts() {
        for bad in [
            "",
            " ",
            "6",
            "h",
            "6 hours",
            "6hours",
            "6 h",
            " 6h",
            "6h ",
            "6H",
            "1.5h",
            "-6h",
            "+6h",
            "6h,30m",
            "1M",
            "1y",
            "500ms",
            "6 fortnights",
            "soon",
            "٦h",
            "99999999999999999999h",
            "18446744073709551615w",
        ] {
            assert_eq!(
                reject::<Interval>(&format!("{bad:?}")),
                format!("expected a duration like `6h` or `1h 30m`, found `{bad}`"),
            );
        }
    }

    #[test]
    fn rejects_zero() {
        for bad in ["0s", "0h 0m"] {
            assert_eq!(
                reject::<Timeout>(&format!("{bad:?}")),
                format!("expected a duration greater than zero, found `{bad}`"),
            );
        }
    }

    #[test]
    fn rejects_non_strings() {
        assert_eq!(
            reject::<Interval>("6"),
            "invalid type: integer `6`, expected a duration like `6h`"
        );
    }
}
