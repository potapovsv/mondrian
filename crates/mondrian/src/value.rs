use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::fmt::{Display, Formatter};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ScalarValue {
    Null,
    Boolean(bool),
    Integer(i64),
    Number(Decimal),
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
