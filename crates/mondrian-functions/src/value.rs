use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use mondrian::ScalarValue;
use rust_decimal::Decimal;

#[derive(Clone, Debug, PartialEq)]
pub enum FunctionValue {
    Scalar(ScalarValue),
    Date(NaiveDate),
    Time(NaiveTime),
    DateTime(NaiveDateTime),
    List(Vec<FunctionValue>),
}

impl FunctionValue {
    pub fn null() -> Self {
        Self::Scalar(ScalarValue::Null)
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Self::Scalar(ScalarValue::Null))
    }

    pub fn number(value: Decimal) -> Self {
        Self::Scalar(ScalarValue::Number(value))
    }

    pub fn from_f64(value: f64) -> Result<Self> {
        Decimal::from_f64_retain(value)
            .map(Self::number)
            .ok_or(EvalError::NonFiniteNumber)
    }

    pub fn integer(value: i64) -> Self {
        Self::Scalar(ScalarValue::Integer(value))
    }

    pub fn boolean(value: bool) -> Self {
        Self::Scalar(ScalarValue::Boolean(value))
    }

    pub fn string(value: impl Into<String>) -> Self {
        Self::Scalar(ScalarValue::String(value.into()))
    }

    pub fn as_f64(&self) -> Result<f64> {
        match self {
            Self::Scalar(value) => value.as_f64().ok_or_else(|| EvalError::TypeMismatch {
                expected: "number",
                actual: format!("{value:?}"),
            }),
            _ => Err(EvalError::TypeMismatch {
                expected: "number",
                actual: format!("{self:?}"),
            }),
        }
    }

    pub fn as_i64(&self) -> Result<i64> {
        let value = self.as_f64()?;
        if value.is_finite() && value >= i64::MIN as f64 && value <= i64::MAX as f64 {
            Ok(value as i64)
        } else {
            Err(EvalError::InvalidArgument(
                "integer value is out of range".into(),
            ))
        }
    }

    pub fn as_str(&self) -> Result<String> {
        match self {
            Self::Scalar(ScalarValue::String(value)) => Ok(value.clone()),
            Self::Scalar(value) => Ok(value.to_string()),
            Self::Date(value) => Ok(value.format("%Y-%m-%d").to_string()),
            Self::Time(value) => Ok(value.format("%H:%M:%S").to_string()),
            Self::DateTime(value) => Ok(value.format("%Y-%m-%d %H:%M:%S").to_string()),
            Self::List(_) => Err(EvalError::TypeMismatch {
                expected: "scalar",
                actual: "list".into(),
            }),
        }
    }

    pub fn as_bool(&self) -> Result<bool> {
        match self {
            Self::Scalar(ScalarValue::Boolean(value)) => Ok(*value),
            Self::Scalar(ScalarValue::Null) => Ok(false),
            Self::Scalar(value) => Ok(value.as_f64().is_some_and(|value| value != 0.0)),
            _ => Err(EvalError::TypeMismatch {
                expected: "boolean",
                actual: format!("{self:?}"),
            }),
        }
    }

    pub fn as_datetime(&self) -> Result<NaiveDateTime> {
        match self {
            Self::DateTime(value) => Ok(*value),
            Self::Date(value) => Ok(value.and_hms_opt(0, 0, 0).expect("midnight is valid")),
            Self::Time(value) => Ok(NaiveDate::from_ymd_opt(1899, 12, 30)
                .expect("valid epoch")
                .and_time(*value)),
            Self::Scalar(ScalarValue::String(value)) => parse_datetime(value),
            _ => Err(EvalError::TypeMismatch {
                expected: "date/time",
                actual: format!("{self:?}"),
            }),
        }
    }
}

impl From<ScalarValue> for FunctionValue {
    fn from(value: ScalarValue) -> Self {
        Self::Scalar(value)
    }
}

impl From<Decimal> for FunctionValue {
    fn from(value: Decimal) -> Self {
        Self::number(value)
    }
}

impl From<NaiveDateTime> for FunctionValue {
    fn from(value: NaiveDateTime) -> Self {
        Self::DateTime(value)
    }
}

fn parse_datetime(value: &str) -> Result<NaiveDateTime> {
    for format in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M", "%m/%d/%Y %H:%M:%S"] {
        if let Ok(value) = NaiveDateTime::parse_from_str(value, format) {
            return Ok(value);
        }
    }
    for format in ["%Y-%m-%d", "%m/%d/%Y", "%m/%d/%y"] {
        if let Ok(value) = NaiveDate::parse_from_str(value, format) {
            return Ok(value.and_hms_opt(0, 0, 0).expect("midnight is valid"));
        }
    }
    Err(EvalError::InvalidArgument(format!(
        "invalid date {value:?}"
    )))
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum EvalError {
    #[error("unknown function {0:?}")]
    UnknownFunction(String),
    #[error("function {name:?} expects {min}..{max:?} arguments, got {actual}")]
    Arity {
        name: String,
        min: usize,
        max: Option<usize>,
        actual: usize,
    },
    #[error("expected {expected}, got {actual}")]
    TypeMismatch {
        expected: &'static str,
        actual: String,
    },
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("function {0:?} is already registered")]
    DuplicateFunction(String),
    #[error("numeric result is not finite")]
    NonFiniteNumber,
    #[error("invalid format string: {0}")]
    InvalidFormat(String),
}

pub type Result<T> = std::result::Result<T, EvalError>;
