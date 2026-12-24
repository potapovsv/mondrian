#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum BatchError {
    #[error("request is unsatisfiable")]
    Unsatisfiable,
    #[error("request is incompatible with this batch: {0}")]
    IncompatibleRequest(String),
    #[error("SQL generation error: {0}")]
    Sql(String),
    #[error("cache error: {0}")]
    Cache(String),
    #[error("segment load was canceled")]
    Canceled,
    #[error("segment loader returned no body for header {0:?}")]
    MissingSegment(String),
    #[error("segment load failed: {0}")]
    Load(String),
}

impl From<mondrian_sql::SqlError> for BatchError {
    fn from(error: mondrian_sql::SqlError) -> Self {
        Self::Sql(error.to_string())
    }
}

impl From<mondrian_cache::CacheError> for BatchError {
    fn from(error: mondrian_cache::CacheError) -> Self {
        Self::Cache(error.to_string())
    }
}

pub type Result<T> = std::result::Result<T, BatchError>;
