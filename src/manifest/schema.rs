//! JSON Schema for the config, generated from the Rust types.

use super::rule::Config;

/// The JSON Schema of a Nap config file, for editors (through Taplo) and
/// anything else that wants to validate or complete a config.
pub fn schema() -> schemars::Schema {
    schemars::schema_for!(Config)
}
