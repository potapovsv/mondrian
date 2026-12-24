use std::path::PathBuf;
use thiserror::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueSource {
    Properties,
    Override,
    Environment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagnosticKind {
    UnknownProperty,
    InvalidValue,
    MalformedProperties,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigDiagnostic {
    pub kind: DiagnosticKind,
    pub source: Option<ValueSource>,
    pub path: Option<String>,
    pub line: Option<usize>,
    pub message: String,
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("configuration XML error: {0}")]
    Xml(String),
    #[error("failed to read configuration {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("unknown Mondrian property `{0}`")]
    UnknownProperty(String),
    #[error("property `{path}` expects {expected}, found {actual}")]
    TypeMismatch {
        path: String,
        expected: &'static str,
        actual: &'static str,
    },
    #[error("property `{path}` has no value")]
    MissingValue { path: String },
}
