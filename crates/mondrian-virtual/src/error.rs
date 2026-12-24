use thiserror::Error;

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum VirtualError {
    #[error("invalid virtual cube XML: {0}")]
    Xml(String),
    #[error("unknown virtual cube `{0}`")]
    UnknownVirtualCube(String),
    #[error("unknown base cube `{0}`")]
    UnknownBaseCube(String),
    #[error("unknown dimension `{dimension}` in virtual cube `{cube}`")]
    MissingDimension { cube: String, dimension: String },
    #[error("dimension `{dimension}` is ambiguous in virtual cube `{cube}`; specify cubeName")]
    AmbiguousDimension { cube: String, dimension: String },
    #[error("unknown measure `{measure}` in base cube `{cube}`")]
    MissingMeasure { cube: String, measure: String },
    #[error("measure `{measure}` is ambiguous in virtual cube `{cube}`")]
    AmbiguousMeasure { cube: String, measure: String },
    #[error("unknown default measure `{measure}` in virtual cube `{cube}`")]
    MissingDefaultMeasure { cube: String, measure: String },
    #[error("calculated measure dependency cycle: {0}")]
    CalculatedMeasureCycle(String),
    #[error("measure `{measure}` in base cube `{cube}` uses an unsupported SQL expression")]
    UnsupportedMeasureExpression { cube: String, measure: String },
    #[error("dimension `{dimension}` is non-conforming for base cubes: {cubes}")]
    NonConformingDimension { dimension: String, cubes: String },
    #[error("base cubes {cubes} have no common conforming dimension keys for a merge")]
    NonConformingJoin { cubes: String },
    #[error("invalid virtual cube definition: {0}")]
    InvalidDefinition(String),
}
