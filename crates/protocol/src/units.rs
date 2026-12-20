//! Numbers with a unit and a range: counts, times, timeouts and measured values.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The largest integer that the contract sends as a JSON number: 2^53 − 1.
///
/// JavaScript stores every number as a 64-bit float, which is exact only up to this value.
pub const MAX_JSON_INTEGER: u64 = (1 << 53) - 1;

/// The value is not valid for its type.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidNumberError {
    /// An integer is outside the range of its type.
    #[error("{type_name} must be from {min} to {max}")]
    OutOfRange {
        /// The name of the type that refused the value.
        type_name: &'static str,
        /// The smallest valid value.
        min: u64,
        /// The largest valid value.
        max: u64,
    },
    /// A time is not a canonical decimal string in the range of its type.
    #[error("{0} must be a decimal string in range, without a plus sign or extra zeros")]
    InvalidTime(&'static str),
    /// A measured value is infinite or not a number.
    #[error("a measured value must be finite")]
    NotFinite,
}

/// Defines an integer type with a range that construction and decode both check.
macro_rules! integer_type {
    ($(#[$doc:meta])* $name:ident, $min:expr, $max:expr) => {
        $(#[$doc])*
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[cfg_attr(test, derive(specta::Type), specta(type = specta_typescript::Number))]
        #[serde(try_from = "u64")]
        pub struct $name(u64);

        impl $name {
            /// The smallest valid value.
            pub const MIN: Self = Self($min);
            /// The largest valid value.
            pub const MAX: Self = Self($max);

            /// Checks `value` and wraps it.
            ///
            /// # Errors
            ///
            /// Returns an error when `value` is not from `MIN` to `MAX`.
            pub fn new(value: u64) -> Result<Self, InvalidNumberError> {
                let valid = (Self::MIN.0..=Self::MAX.0).contains(&value);
                valid.then_some(Self(value)).ok_or(InvalidNumberError::OutOfRange {
                    type_name: stringify!($name),
                    min: $min,
                    max: $max,
                })
            }

            /// Returns the integer.
            pub const fn get(self) -> u64 {
                self.0
            }
        }

        impl TryFrom<u64> for $name {
            type Error = InvalidNumberError;

            fn try_from(value: u64) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }
    };
}
// Lets the other modules of this crate use the macro through its path.
pub(crate) use integer_type;

integer_type!(
    /// A number of things, or the weight of a sample.
    Count,
    0,
    MAX_JSON_INTEGER
);
integer_type!(
    /// A duration or an offset in nanoseconds. The maximum is approximately 104 days.
    RelativeNanos,
    0,
    MAX_JSON_INTEGER
);
integer_type!(
    /// A position in the UI, in microseconds from the start of the time axis.
    RelativeMicros,
    0,
    MAX_JSON_INTEGER
);
integer_type!(
    /// Counts the processes that one target had. A restart starts a new generation.
    TargetGeneration,
    1,
    MAX_JSON_INTEGER
);
integer_type!(
    /// The time in milliseconds that a receiver has to answer, from the moment it has the frame.
    ///
    /// It is relative because the clocks of two processes can differ. The maximum is ten minutes.
    TimeoutMillis,
    1,
    600_000
);

impl From<TimeoutMillis> for Duration {
    fn from(timeout: TimeoutMillis) -> Self {
        Self::from_millis(timeout.get())
    }
}

/// Defines an absolute time that JSON carries as a decimal string of nanoseconds.
macro_rules! time_type {
    ($(#[$doc:meta])* $name:ident, $min:expr) => {
        $(#[$doc])*
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[cfg_attr(test, derive(specta::Type))]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(i64);

        impl $name {
            /// Checks `nanos` and wraps it.
            ///
            /// # Errors
            ///
            /// Returns an error when the clock cannot have this value.
            pub fn new(nanos: i64) -> Result<Self, InvalidNumberError> {
                let valid = ($min..=i64::MAX).contains(&nanos);
                let error = InvalidNumberError::InvalidTime(stringify!($name));
                valid.then_some(Self(nanos)).ok_or(error)
            }

            /// Returns the nanoseconds.
            pub const fn get(self) -> i64 {
                self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = InvalidNumberError;

            fn try_from(text: String) -> Result<Self, Self::Error> {
                // `parse` accepts "+1", "01" and "-0". Only the canonical text survives a second
                // conversion without a change.
                let nanos = text.parse().ok().filter(|nanos: &i64| nanos.to_string() == text);
                let error = InvalidNumberError::InvalidTime(stringify!($name));
                nanos.ok_or(error).and_then(Self::new)
            }
        }

        impl From<$name> for String {
            fn from(time: $name) -> Self {
                time.0.to_string()
            }
        }
    };
}

time_type!(
    /// Nanoseconds since the Unix epoch. Use it to align sources, never to measure a duration.
    UtcNanos,
    i64::MIN
);
time_type!(
    /// Nanoseconds on the monotonic clock of one machine since its boot.
    MonotonicNanos,
    0
);

impl MonotonicNanos {
    /// Returns the time that is `offset` later, or `None` when the clock cannot have that value.
    pub fn checked_add(self, offset: RelativeNanos) -> Option<Self> {
        self.0.checked_add_unsigned(offset.get()).map(Self)
    }
}

/// A measured value. It is never infinite and never NaN, because JSON has neither.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(try_from = "f64")]
pub struct FiniteValue(f64);

impl FiniteValue {
    /// Checks `value` and wraps it.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidNumberError::NotFinite`] for NaN and for an infinity.
    pub fn new(value: f64) -> Result<Self, InvalidNumberError> {
        let valid = value.is_finite();
        valid
            .then_some(Self(value))
            .ok_or(InvalidNumberError::NotFinite)
    }

    /// Returns the value.
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl TryFrom<f64> for FiniteValue {
    type Error = InvalidNumberError;

    fn try_from(value: f64) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

/// The unit of a measured value or of a sample weight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    /// A number of things.
    Count,
    /// A number of things in each second.
    CountPerSecond,
    /// Bytes.
    Bytes,
    /// Bytes in each second.
    BytesPerSecond,
    /// Processor cores. The value 1.0 is one full core over the interval.
    Cores,
    /// Parts of 100.
    Percent,
    /// Milliseconds.
    Milliseconds,
    /// Nanoseconds.
    Nanoseconds,
}
