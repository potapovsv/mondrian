mod dialect;
mod query;

pub use dialect::*;
pub use query::SqlQuery;

use std::fmt;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SqlError {
    EmptyIdentifier,
    InvalidIdentifier(String),
    InvalidIdentifierQuote,
    EmptyExpression(&'static str),
    InvalidInlineData(String),
    InvalidLiteral {
        kind: &'static str,
        value: String,
    },
    DuplicateAlias(String),
    MissingFromAlias,
    Unsupported {
        dialect: &'static str,
        feature: &'static str,
    },
}

impl fmt::Display for SqlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyIdentifier => f.write_str("SQL identifier must not be empty"),
            Self::InvalidIdentifier(value) => {
                write!(f, "SQL identifier contains a NUL character: {value:?}")
            }
            Self::InvalidIdentifierQuote => {
                f.write_str("identifier quote delimiters must not be empty")
            }
            Self::EmptyExpression(clause) => {
                write!(f, "SQL expression in {clause} must not be empty")
            }
            Self::InvalidInlineData(message) => write!(f, "invalid inline dataset: {message}"),
            Self::InvalidLiteral { kind, value } => {
                write!(f, "illegal {kind} literal: {value}")
            }
            Self::DuplicateAlias(alias) => {
                write!(f, "query already contains alias {alias:?}")
            }
            Self::MissingFromAlias => {
                f.write_str("this dialect requires an alias for a FROM subquery")
            }
            Self::Unsupported { dialect, feature } => {
                write!(f, "dialect {dialect} does not support {feature}")
            }
        }
    }
}

impl std::error::Error for SqlError {}

pub type Result<T> = std::result::Result<T, SqlError>;
