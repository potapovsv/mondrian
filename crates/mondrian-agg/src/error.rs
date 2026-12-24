#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum AggError {
    #[error("aggregate XML error: {0}")]
    Xml(String),
    #[error("invalid aggregate rule: {0}")]
    InvalidRule(String),
    #[error("invalid aggregate definition: {0}")]
    InvalidDefinition(String),
    #[error("invalid regular expression {pattern:?}: {message}")]
    InvalidRegex { pattern: String, message: String },
    #[error("unknown aggregate rule {0:?}")]
    UnknownRule(String),
    #[error("cube {0:?} was not found")]
    MissingCube(String),
    #[error("cube {cube:?} uses unsupported fact relation {relation}")]
    UnsupportedFactRelation { cube: String, relation: String },
}

pub type Result<T> = std::result::Result<T, AggError>;
