//! A wall-clock time of day written as `"HH:MM"`.

use std::fmt;
use std::str::FromStr;

use super::de::string_value;

/// A local time of day, to the minute, on a 24-hour clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimeOfDay {
    hour: u8,
    minute: u8,
}

/// Why a string is not an acceptable time of day.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("expected a 24-hour time of day like `03:00` or `18:30`, found `{0}`")]
pub struct TimeOfDayError(String);

impl TimeOfDay {
    /// Hour of the day, `0..=23`.
    pub fn hour(self) -> u8 {
        self.hour
    }

    /// Minute of the hour, `0..=59`.
    pub fn minute(self) -> u8 {
        self.minute
    }
}

impl FromStr for TimeOfDay {
    type Err = TimeOfDayError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let error = || TimeOfDayError(text.to_owned());
        let two_digits = |part: &str| -> Option<u8> {
            match part.as_bytes() {
                [tens @ b'0'..=b'9', ones @ b'0'..=b'9'] => {
                    Some((tens - b'0') * 10 + (ones - b'0'))
                }
                _ => None,
            }
        };

        let (hour, minute) = text.split_once(':').ok_or_else(error)?;
        let hour = two_digits(hour)
            .filter(|hour| *hour < 24)
            .ok_or_else(error)?;
        let minute = two_digits(minute)
            .filter(|minute| *minute < 60)
            .ok_or_else(error)?;
        Ok(Self { hour, minute })
    }
}

impl fmt::Display for TimeOfDay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

string_value!(
    TimeOfDay,
    expecting = "a 24-hour time of day like `03:00`",
    schema = {
        "type": "string",
        "description": "A local time of day on a 24-hour clock, written `HH:MM`.",
        "pattern": "^([01][0-9]|2[0-3]):[0-5][0-9]$",
        "examples": ["03:00", "18:30"],
    },
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::test_util::{reject, round_trip};

    #[test]
    fn parses_and_round_trips() {
        let time: TimeOfDay = "03:00".parse().unwrap();
        assert_eq!((time.hour(), time.minute()), (3, 0));
        round_trip(&time);
        round_trip(&"23:59".parse::<TimeOfDay>().unwrap());
        round_trip(&"00:00".parse::<TimeOfDay>().unwrap());
    }

    #[test]
    fn rejects_other_spellings() {
        for bad in [
            "3:00", "3am", "24:00", "12:60", "12:30:00", "12-30", "", "1२:00",
        ] {
            assert_eq!(
                reject::<TimeOfDay>(&format!("{bad:?}")),
                format!("expected a 24-hour time of day like `03:00` or `18:30`, found `{bad}`"),
            );
        }
    }

    #[test]
    fn rejects_non_strings() {
        assert_eq!(
            reject::<TimeOfDay>("3"),
            "invalid type: integer `3`, expected a 24-hour time of day like `03:00`"
        );
    }
}
