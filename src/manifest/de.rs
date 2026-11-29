//! Deserialization helpers shared by the config types.
//!
//! Errors raised while a value is being deserialized pick up that value's
//! span from the TOML deserializer, which is what lets the loader point at
//! the exact key or value that is wrong.

use std::fmt;
use std::marker::PhantomData;
use std::str::FromStr;

use serde::de::{self, DeserializeSeed, Deserializer, SeqAccess, Visitor};

/// Deserializes a TOML string through [`FromStr`].
///
/// `expecting` finishes the sentence "expected …" when the value is not a
/// string at all.
pub(crate) fn from_str<'de, D, T>(deserializer: D, expecting: &'static str) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: FromStr,
    T::Err: fmt::Display,
{
    struct FromStrVisitor<T> {
        expecting: &'static str,
        marker: PhantomData<T>,
    }

    impl<T> Visitor<'_> for FromStrVisitor<T>
    where
        T: FromStr,
        T::Err: fmt::Display,
    {
        type Value = T;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.expecting)
        }

        fn visit_str<E: de::Error>(self, value: &str) -> Result<T, E> {
            value.parse().map_err(E::custom)
        }
    }

    deserializer.deserialize_str(FromStrVisitor {
        expecting,
        marker: PhantomData,
    })
}

/// Deserializes a TOML array into a `Vec`, with a readable "expected …".
pub(crate) fn seq<'de, D, T>(deserializer: D, expecting: &'static str) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: de::Deserialize<'de>,
{
    struct SeqVisitor<T> {
        expecting: &'static str,
        marker: PhantomData<T>,
    }

    impl<'de, T: de::Deserialize<'de>> Visitor<'de> for SeqVisitor<T> {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.expecting)
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0));
            while let Some(item) = seq.next_element()? {
                items.push(item);
            }
            Ok(items)
        }
    }

    deserializer.deserialize_seq(SeqVisitor {
        expecting,
        marker: PhantomData,
    })
}

/// Deserializes a key into one of a fixed set of names.
///
/// An unknown key fails with "unknown `what` `key`, expected one of …".
pub(crate) fn keyword<'de, D, T>(
    deserializer: D,
    what: &'static str,
    known: &'static [(&'static str, T)],
) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Copy + 'static,
{
    struct KeywordVisitor<T: 'static> {
        what: &'static str,
        known: &'static [(&'static str, T)],
    }

    impl<T: Copy> Visitor<'_> for KeywordVisitor<T> {
        type Value = T;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "one of {}", one_of(self.known))
        }

        fn visit_str<E: de::Error>(self, value: &str) -> Result<T, E> {
            match self.known.iter().find(|(name, _)| *name == value) {
                Some((_, keyword)) => Ok(*keyword),
                None => Err(E::custom(format_args!(
                    "unknown {} `{value}`, expected one of {}",
                    self.what,
                    one_of(self.known)
                ))),
            }
        }
    }

    deserializer.deserialize_str(KeywordVisitor { what, known })
}

fn one_of<T>(known: &[(&'static str, T)]) -> String {
    let names: Vec<String> = known.iter().map(|(name, _)| format!("`{name}`")).collect();
    names.join(", ")
}

/// A key seed that always fails, used to reject a key that should not be
/// there while keeping the error pointed at that key.
pub(crate) struct ExtraKey(pub &'static str);

impl<'de> DeserializeSeed<'de> for ExtraKey {
    type Value = std::convert::Infallible;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct ExtraKeyVisitor(&'static str);

        impl Visitor<'_> for ExtraKeyVisitor {
            type Value = std::convert::Infallible;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("no more keys")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Err(E::custom(format_args!(
                    "{}, found extra key `{value}`",
                    self.0
                )))
            }
        }

        deserializer.deserialize_str(ExtraKeyVisitor(self.0))
    }
}

/// Implements `Serialize`, `Deserialize` and `JsonSchema` for a type that is
/// written as a TOML string and already implements `FromStr` and `Display`.
macro_rules! string_value {
    ($ty:ident, expecting = $expecting:literal, schema = $schema:tt $(,)?) => {
        impl serde::Serialize for $ty {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> serde::Deserialize<'de> for $ty {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                $crate::manifest::de::from_str(deserializer, $expecting)
            }
        }

        impl schemars::JsonSchema for $ty {
            fn schema_name() -> std::borrow::Cow<'static, str> {
                std::borrow::Cow::Borrowed(stringify!($ty))
            }

            fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
                schemars::json_schema!($schema)
            }
        }
    };
}

pub(crate) use string_value;
