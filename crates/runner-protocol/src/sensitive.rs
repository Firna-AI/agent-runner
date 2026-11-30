//! Wire data that must not appear in debug output.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::{Map, Value};

use crate::error::Error;
use crate::wire::MAX_SAFE_INTEGER;

/// A token, secret value, or credential-bearing configuration string.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SensitiveString(String);

impl SensitiveString {
    /// Wrap the original wire value.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Borrow the value for an authorized operation.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SensitiveString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[redacted]")
    }
}

/// An opaque object whose schema belongs to an adopter or tool author.
#[derive(Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct JsonObject(Map<String, Value>);

impl JsonObject {
    /// Wrap opaque fields, checking that each integer is in the safe range.
    pub fn new(fields: Map<String, Value>) -> Result<Self, Error> {
        fields.values().try_for_each(validate_integers)?;
        Ok(Self(fields))
    }

    /// Borrow the fields for the extension or backend tool.
    pub fn fields(&self) -> &Map<String, Value> {
        &self.0
    }
}

impl<'de> Deserialize<'de> for JsonObject {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(Map::deserialize(deserializer)?).map_err(de::Error::custom)
    }
}

fn validate_integers(value: &Value) -> Result<(), Error> {
    match value {
        Value::Number(number)
            if number.as_u64().is_some_and(|n| n > MAX_SAFE_INTEGER)
                || number
                    .as_i64()
                    .is_some_and(|n| n.unsigned_abs() > MAX_SAFE_INTEGER) =>
        {
            Err(Error::InvalidNumber {
                kind: "opaque integer",
            })
        }
        Value::Array(items) => items.iter().try_for_each(validate_integers),
        Value::Object(fields) => fields.values().try_for_each(validate_integers),
        _ => Ok(()),
    }
}

impl fmt::Debug for JsonObject {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[redacted]")
    }
}
