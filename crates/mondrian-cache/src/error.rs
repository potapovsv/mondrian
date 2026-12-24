#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum CacheError {
    #[error("coordinate rank {actual} does not match expected rank {expected}")]
    CoordinateRank { expected: usize, actual: usize },
    #[error("coordinate {ordinal} is outside axis {axis} with length {axis_len}")]
    CoordinateOutOfRange {
        axis: usize,
        ordinal: usize,
        axis_len: usize,
    },
    #[error("cell offset {offset} is outside a body with length {len}")]
    OffsetOutOfRange { offset: usize, len: usize },
    #[error("axis shape requires {expected} values, but received {actual}")]
    AxisSizeMismatch { expected: usize, actual: usize },
    #[error("null bitmap has length {actual}, expected {expected}")]
    NullBitmapLength { expected: usize, actual: usize },
    #[error("null value at index {index} must have a zero placeholder")]
    NullValueNotZero { index: usize },
    #[error("double value at index {index} is not finite")]
    NonFiniteDouble { index: usize },
    #[error("axis cell count overflow")]
    CoordinateOverflow,
    #[error("column expression {actual:?} does not match {expected:?}")]
    ColumnMismatch { expected: String, actual: String },
}

pub type Result<T> = std::result::Result<T, CacheError>;
