use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::fmt::{Display, Formatter};

/// A numeric result that has no decimal representation, such as `1 / 0`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum NonFinite {
    Infinity,
    #[serde(rename = "-Infinity")]
    NegativeInfinity,
    NaN,
}

impl NonFinite {
    /// Returns `None` for a finite value.
    pub fn from_f64(value: f64) -> Option<Self> {
        if value.is_nan() {
            Some(Self::NaN)
        } else if value == f64::INFINITY {
            Some(Self::Infinity)
        } else if value == f64::NEG_INFINITY {
            Some(Self::NegativeInfinity)
        } else {
            None
        }
    }

    pub fn as_f64(self) -> f64 {
        match self {
            Self::Infinity => f64::INFINITY,
            Self::NegativeInfinity => f64::NEG_INFINITY,
            Self::NaN => f64::NAN,
        }
    }
}

/// Uses the same text as Java `Double.toString`.
impl Display for NonFinite {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Infinity => "Infinity",
            Self::NegativeInfinity => "-Infinity",
            Self::NaN => "NaN",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ScalarValue {
    Null,
    Boolean(bool),
    Integer(i64),
    Number(Decimal),
    /// JSON has no such numbers, so the value is written as text and read back as a string.
    #[serde(skip_deserializing)]
    NonFinite(NonFinite),
    String(String),
}

impl ScalarValue {
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Null => None,
            Self::Boolean(value) => Some(u8::from(*value).into()),
            Self::Integer(value) => Some(*value as f64),
            Self::Number(value) => value.to_string().parse().ok(),
            Self::NonFinite(value) => Some(value.as_f64()),
            Self::String(value) => value.parse().ok(),
        }
    }
}

impl Display for ScalarValue {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Null => Ok(()),
            Self::Boolean(value) => Display::fmt(value, formatter),
            Self::Integer(value) => Display::fmt(value, formatter),
            Self::Number(value) => Display::fmt(value, formatter),
            Self::NonFinite(value) => Display::fmt(value, formatter),
            Self::String(value) => Display::fmt(value, formatter),
        }
    }
}

impl From<String> for ScalarValue {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<i64> for ScalarValue {
    fn from(value: i64) -> Self {
        Self::Integer(value)
    }
}

impl From<Decimal> for ScalarValue {
    fn from(value: Decimal) -> Self {
        Self::Number(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_finite_values_are_written_as_text() {
        for (value, text) in [
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
            (f64::NAN, "NaN"),
        ] {
            let value = ScalarValue::NonFinite(NonFinite::from_f64(value).unwrap());
            assert_eq!(value.to_string(), text);
            assert_eq!(
                serde_json::to_string(&value).unwrap(),
                format!("\"{text}\"")
            );
        }
        assert_eq!(NonFinite::from_f64(1.0), None);
    }
}
