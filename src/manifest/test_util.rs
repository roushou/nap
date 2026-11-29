//! Helpers for unit tests of single config values.

use std::fmt::Debug;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Wrapper<T> {
    value: T,
}

/// Serializes `value` to TOML and back, asserting nothing changed.
pub(crate) fn round_trip<T>(value: &T)
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let text = toml::to_string(&Wrapper { value }).expect("value serializes to TOML");
    let back: Wrapper<T> = toml::from_str(&text).expect("serialized value loads again");
    assert_eq!(&back.value, value, "round trip through:\n{text}");
}

/// Deserializes the TOML value `literal`, which must fail, and returns the
/// error message.
pub(crate) fn reject<T: DeserializeOwned + Debug>(literal: &str) -> String {
    let text = format!("value = {literal}");
    match toml::from_str::<Wrapper<T>>(&text) {
        Ok(wrapper) => panic!(
            "`{literal}` should be rejected, but loaded as {:?}",
            wrapper.value
        ),
        Err(error) => error.message().to_owned(),
    }
}

/// Deserializes the TOML value `literal`, which must succeed.
pub(crate) fn accept<T: DeserializeOwned>(literal: &str) -> T {
    let text = format!("value = {literal}");
    match toml::from_str::<Wrapper<T>>(&text) {
        Ok(wrapper) => wrapper.value,
        Err(error) => panic!("`{literal}` should load, but failed with: {error}"),
    }
}
