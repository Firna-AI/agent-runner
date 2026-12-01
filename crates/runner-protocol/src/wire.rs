//! Numbers and boolean discriminators shared by the wire shapes.

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::error::Error;

/// The largest integer that the protocol carries without loss of precision.
pub const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// A nonnegative JSON integer in the protocol's safe range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u64")]
pub struct Count(u64);

impl Count {
    /// The first cursor or an empty count.
    pub const ZERO: Self = Self(0);

    /// Validate a count.
    pub const fn new(value: u64) -> Result<Self, Error> {
        if value <= MAX_SAFE_INTEGER {
            Ok(Self(value))
        } else {
            Err(Error::InvalidNumber { kind: "count" })
        }
    }

    /// Get the integer.
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl TryFrom<u64> for Count {
    type Error = Error;

    fn try_from(value: u64) -> Result<Self, Error> {
        Self::new(value)
    }
}

impl TryFrom<usize> for Count {
    type Error = Error;

    fn try_from(value: usize) -> Result<Self, Error> {
        let Ok(value) = u64::try_from(value) else {
            return Err(Error::InvalidNumber { kind: "count" });
        };
        Self::new(value)
    }
}

/// A one-based position or count, including event numbers and report revisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u64")]
pub struct PositiveCount(u64);

impl PositiveCount {
    /// The first position.
    pub const ONE: Self = Self(1);

    /// Validate a positive count.
    pub const fn new(value: u64) -> Result<Self, Error> {
        if value > 0 && value <= MAX_SAFE_INTEGER {
            Ok(Self(value))
        } else {
            Err(Error::InvalidNumber {
                kind: "positive count",
            })
        }
    }

    /// Get the integer.
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Compute the next position without exceeding the wire range.
    pub const fn next(self) -> Result<Self, Error> {
        Self::new(self.0 + 1)
    }
}

impl TryFrom<u64> for PositiveCount {
    type Error = Error;

    fn try_from(value: u64) -> Result<Self, Error> {
        Self::new(value)
    }
}

/// Unix milliseconds in the protocol's safe integer range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "i64")]
pub struct Timestamp(i64);

impl Timestamp {
    /// Validate Unix milliseconds.
    pub const fn from_millis(value: i64) -> Result<Self, Error> {
        if value.unsigned_abs() <= MAX_SAFE_INTEGER {
            Ok(Self(value))
        } else {
            Err(Error::InvalidNumber { kind: "timestamp" })
        }
    }

    /// Get the Unix milliseconds.
    pub const fn as_millis(self) -> i64 {
        self.0
    }
}

impl TryFrom<i64> for Timestamp {
    type Error = Error;

    fn try_from(value: i64) -> Result<Self, Error> {
        Self::from_millis(value)
    }
}

/// A literal boolean, useful when a reply uses a boolean discriminator.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WireBool<const VALUE: bool>;

impl<const VALUE: bool> Serialize for WireBool<VALUE> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(VALUE)
    }
}

impl<'de, const VALUE: bool> Deserialize<'de> for WireBool<VALUE> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if bool::deserialize(deserializer)? == VALUE {
            Ok(Self)
        } else {
            Err(de::Error::custom("unexpected boolean discriminator"))
        }
    }
}

/// The literal value `true`.
pub type True = WireBool<true>;

/// The literal value `false`.
pub type False = WireBool<false>;

/// Decode an explicitly nullable field. A missing field is still an error.
pub(crate) fn nullable<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(deserializer)
}
