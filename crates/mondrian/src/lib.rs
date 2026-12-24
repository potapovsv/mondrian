mod result;
mod value;

pub use result::{Axis, AxisOrdinal, Cell, Member, Position, QueryResult};
pub use value::{NonFinite, ScalarValue};

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("schema error: {0}")]
    Schema(String),
    #[error("MDX parse error at {line}:{column}: {message}")]
    Parse {
        message: String,
        line: usize,
        column: usize,
    },
    #[error("MDX validation error: {0}")]
    Validation(String),
    #[error("database error: {0}")]
    Database(String),
    #[error("query canceled")]
    Canceled,
    #[error("query timed out")]
    Timeout,
    #[error("query result limit exceeded: {0}")]
    ResultLimit(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("XML error: {0}")]
    Xml(String),
    #[error("unsupported operation: {0}")]
    Unsupported(String),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug)]
pub struct ConnectionConfig {
    pub database_url: String,
    pub catalog: PathBuf,
    pub role: Option<String>,
}

impl ConnectionConfig {
    pub fn new(database_url: impl Into<String>, catalog: impl Into<PathBuf>) -> Self {
        Self {
            database_url: database_url.into(),
            catalog: catalog.into(),
            role: None,
        }
    }

    pub fn with_role(mut self, role: impl Into<String>) -> Self {
        self.role = Some(role.into());
        self
    }
}
