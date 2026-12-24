use crate::header::{SegmentColumn, scalar_key};
use crate::{CacheError, Result};
use mondrian::ScalarValue;
use rust_decimal::Decimal;
use std::collections::BTreeMap;
use std::fmt::Debug;

#[derive(Clone, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CellKey(Vec<usize>);

impl CellKey {
    pub fn new(ordinals: impl Into<Vec<usize>>) -> Self {
        Self(ordinals.into())
    }

    pub fn ordinals(&self) -> &[usize] {
        &self.0
    }

    pub fn offset(&self, axis_lengths: &[usize]) -> Result<usize> {
        if self.0.len() != axis_lengths.len() {
            return Err(CacheError::CoordinateRank {
                expected: axis_lengths.len(),
                actual: self.0.len(),
            });
        }
        let mut offset = 0_usize;
        for (axis, (&ordinal, &axis_len)) in self.0.iter().zip(axis_lengths).enumerate() {
            if ordinal >= axis_len {
                return Err(CacheError::CoordinateOutOfRange {
                    axis,
                    ordinal,
                    axis_len,
                });
            }
            offset = offset
                .checked_mul(axis_len)
                .and_then(|value| value.checked_add(ordinal))
                .ok_or(CacheError::CoordinateOverflow)?;
        }
        Ok(offset)
    }

    pub fn from_offset(mut offset: usize, axis_lengths: &[usize]) -> Result<Self> {
        let size = cell_count(axis_lengths)?;
        if offset >= size {
            return Err(CacheError::OffsetOutOfRange { offset, len: size });
        }
        let mut ordinals = vec![0; axis_lengths.len()];
        for axis in (0..axis_lengths.len()).rev() {
            let axis_len = axis_lengths[axis];
            ordinals[axis] = offset % axis_len;
            offset /= axis_len;
        }
        Ok(Self(ordinals))
    }
}

#[derive(Clone, Debug)]
pub struct SegmentAxis {
    column_expression: Option<String>,
    predicate_values: Option<Vec<ScalarValue>>,
    values: Vec<ScalarValue>,
    has_null: bool,
}

impl SegmentAxis {
    pub fn new(values: Vec<ScalarValue>, has_null: bool) -> Self {
        let values = canonical_axis_values(values);
        Self {
            column_expression: None,
            predicate_values: None,
            values,
            has_null,
        }
    }

    pub fn with_constraint(mut self, column: &SegmentColumn) -> Self {
        self.column_expression = Some(column.column_expression().to_owned());
        self.predicate_values = column.values().map(<[ScalarValue]>::to_vec);
        self
    }

    pub fn column_expression(&self) -> Option<&str> {
        self.column_expression.as_deref()
    }

    pub fn values(&self) -> &[ScalarValue] {
        &self.values
    }

    pub fn has_null(&self) -> bool {
        self.has_null
    }

    pub fn len(&self) -> usize {
        self.values.len() + usize::from(self.has_null)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn offset_of(&self, key: &ScalarValue) -> Option<usize> {
        if key.is_null() {
            return self.has_null.then_some(self.values.len());
        }
        self.values
            .binary_search_by(|probe| scalar_key(probe).cmp(&scalar_key(key)))
            .ok()
    }

    pub fn would_contain(&self, key: &ScalarValue) -> bool {
        self.predicate_values.as_ref().is_none_or(|values| {
            if key.is_null() {
                self.has_null || values.iter().any(ScalarValue::is_null)
            } else {
                values
                    .binary_search_by(|probe| scalar_key(probe).cmp(&scalar_key(key)))
                    .is_ok()
            }
        })
    }
}

fn canonical_axis_values(mut values: Vec<ScalarValue>) -> Vec<ScalarValue> {
    values.retain(|value| !value.is_null());
    values.sort_by_key(scalar_key);
    values.dedup_by(|left, right| scalar_key(left) == scalar_key(right));
    values
}

pub trait SegmentBody: Debug + Send + Sync {
    fn axes(&self) -> &[SegmentAxis];
    fn size(&self) -> usize;
    fn effective_size(&self) -> usize;
    fn value_at(&self, coordinates: &CellKey) -> Result<ScalarValue>;
    fn value_map(&self) -> BTreeMap<CellKey, ScalarValue>;

    fn is_empty(&self) -> bool {
        self.size() == 0
    }

    fn axis_lengths(&self) -> Vec<usize> {
        self.axes().iter().map(SegmentAxis::len).collect()
    }
}

#[derive(Clone, Debug)]
pub struct DenseDoubleSegmentBody {
    values: Vec<f64>,
    null_values: Vec<bool>,
    axes: Vec<SegmentAxis>,
}

impl DenseDoubleSegmentBody {
    pub fn new(values: Vec<f64>, null_values: Vec<bool>, axes: Vec<SegmentAxis>) -> Result<Self> {
        validate_dense_shape(&values, &null_values, &axes)?;
        for (index, value) in values.iter().enumerate() {
            if !value.is_finite() {
                return Err(CacheError::NonFiniteDouble { index });
            }
        }
        Ok(Self {
            values,
            null_values,
            axes,
        })
    }

    pub fn from_options(values: Vec<Option<f64>>, axes: Vec<SegmentAxis>) -> Result<Self> {
        let null_values = values.iter().map(Option::is_none).collect();
        let values = values.into_iter().map(Option::unwrap_or_default).collect();
        Self::new(values, null_values, axes)
    }

    pub fn values(&self) -> &[f64] {
        &self.values
    }

    pub fn null_value_indicators(&self) -> &[bool] {
        &self.null_values
    }

    pub fn get_value(&self, offset: usize) -> Result<ScalarValue> {
        let Some(value) = self.values.get(offset) else {
            return Err(CacheError::OffsetOutOfRange {
                offset,
                len: self.values.len(),
            });
        };
        if self.null_values[offset] {
            Ok(ScalarValue::Null)
        } else {
            let decimal = Decimal::from_f64_retain(*value)
                .ok_or(CacheError::NonFiniteDouble { index: offset })?;
            Ok(ScalarValue::Number(decimal))
        }
    }
}

impl SegmentBody for DenseDoubleSegmentBody {
    fn axes(&self) -> &[SegmentAxis] {
        &self.axes
    }

    fn size(&self) -> usize {
        self.values.len()
    }

    fn effective_size(&self) -> usize {
        self.values.len() - null_count(&self.null_values)
    }

    fn value_at(&self, coordinates: &CellKey) -> Result<ScalarValue> {
        let offset = coordinates.offset(&self.axis_lengths())?;
        self.get_value(offset)
    }

    fn value_map(&self) -> BTreeMap<CellKey, ScalarValue> {
        dense_value_map(&self.axes, self.values.len(), |offset| {
            self.get_value(offset)
        })
    }
}

#[derive(Clone, Debug)]
pub struct DenseIntSegmentBody {
    values: Vec<i32>,
    null_values: Vec<bool>,
    axes: Vec<SegmentAxis>,
}

impl DenseIntSegmentBody {
    pub fn new(values: Vec<i32>, null_values: Vec<bool>, axes: Vec<SegmentAxis>) -> Result<Self> {
        validate_dense_shape(&values, &null_values, &axes)?;
        Ok(Self {
            values,
            null_values,
            axes,
        })
    }

    pub fn from_options(values: Vec<Option<i32>>, axes: Vec<SegmentAxis>) -> Result<Self> {
        let null_values = values.iter().map(Option::is_none).collect();
        let values = values.into_iter().map(Option::unwrap_or_default).collect();
        Self::new(values, null_values, axes)
    }

    pub fn values(&self) -> &[i32] {
        &self.values
    }

    pub fn null_value_indicators(&self) -> &[bool] {
        &self.null_values
    }

    pub fn get_value(&self, offset: usize) -> Result<ScalarValue> {
        let Some(value) = self.values.get(offset) else {
            return Err(CacheError::OffsetOutOfRange {
                offset,
                len: self.values.len(),
            });
        };
        if self.null_values[offset] {
            Ok(ScalarValue::Null)
        } else {
            Ok(ScalarValue::Integer(i64::from(*value)))
        }
    }
}

impl SegmentBody for DenseIntSegmentBody {
    fn axes(&self) -> &[SegmentAxis] {
        &self.axes
    }

    fn size(&self) -> usize {
        self.values.len()
    }

    fn effective_size(&self) -> usize {
        self.values.len() - null_count(&self.null_values)
    }

    fn value_at(&self, coordinates: &CellKey) -> Result<ScalarValue> {
        let offset = coordinates.offset(&self.axis_lengths())?;
        self.get_value(offset)
    }

    fn value_map(&self) -> BTreeMap<CellKey, ScalarValue> {
        dense_value_map(&self.axes, self.values.len(), |offset| {
            self.get_value(offset)
        })
    }
}

#[derive(Clone, Debug)]
pub struct SparseSegmentBody {
    values: BTreeMap<CellKey, ScalarValue>,
    axes: Vec<SegmentAxis>,
}

impl SparseSegmentBody {
    pub fn new(values: BTreeMap<CellKey, ScalarValue>, axes: Vec<SegmentAxis>) -> Result<Self> {
        let axis_lengths = axes.iter().map(SegmentAxis::len).collect::<Vec<_>>();
        for key in values.keys() {
            key.offset(&axis_lengths)?;
        }
        Ok(Self { values, axes })
    }

    pub fn get(&self, coordinates: &CellKey) -> Result<Option<ScalarValue>> {
        coordinates.offset(&self.axis_lengths())?;
        Ok(self.values.get(coordinates).cloned())
    }
}

impl SegmentBody for SparseSegmentBody {
    fn axes(&self) -> &[SegmentAxis] {
        &self.axes
    }

    fn size(&self) -> usize {
        self.values.len()
    }

    fn effective_size(&self) -> usize {
        self.values
            .values()
            .filter(|value| !value.is_null())
            .count()
    }

    fn value_at(&self, coordinates: &CellKey) -> Result<ScalarValue> {
        Ok(self.get(coordinates)?.unwrap_or(ScalarValue::Null))
    }

    fn value_map(&self) -> BTreeMap<CellKey, ScalarValue> {
        self.values.clone()
    }
}

fn validate_dense_shape<T: Copy + Default + PartialEq>(
    values: &[T],
    null_values: &[bool],
    axes: &[SegmentAxis],
) -> Result<()> {
    if values.len() != null_values.len() {
        return Err(CacheError::NullBitmapLength {
            expected: values.len(),
            actual: null_values.len(),
        });
    }
    if !axes.is_empty() {
        let expected = cell_count(&axes.iter().map(SegmentAxis::len).collect::<Vec<_>>())?;
        if values.len() != expected {
            return Err(CacheError::AxisSizeMismatch {
                expected,
                actual: values.len(),
            });
        }
    }
    for (index, is_null) in null_values.iter().copied().enumerate() {
        if is_null && values[index] != T::default() {
            return Err(CacheError::NullValueNotZero { index });
        }
    }
    Ok(())
}

fn cell_count(axis_lengths: &[usize]) -> Result<usize> {
    if axis_lengths.is_empty() {
        return Ok(1);
    }
    axis_lengths.iter().try_fold(1_usize, |size, axis_len| {
        size.checked_mul(*axis_len)
            .ok_or(CacheError::CoordinateOverflow)
    })
}

fn null_count(null_values: &[bool]) -> usize {
    null_values.iter().filter(|value| **value).count()
}

fn dense_value_map(
    axes: &[SegmentAxis],
    size: usize,
    get_value: impl Fn(usize) -> Result<ScalarValue>,
) -> BTreeMap<CellKey, ScalarValue> {
    let axis_lengths = axes.iter().map(SegmentAxis::len).collect::<Vec<_>>();
    let mut map = BTreeMap::new();
    for offset in 0..size {
        let key = if axis_lengths.is_empty() {
            if size == 1 {
                CellKey::new(Vec::new())
            } else {
                CellKey::new(vec![offset])
            }
        } else {
            CellKey::from_offset(offset, &axis_lengths).expect("validated dense body shape")
        };
        let Ok(value) = get_value(offset) else {
            continue;
        };
        if !value.is_null() {
            map.insert(key, value);
        }
    }
    map
}

#[cfg(test)]
mod tests;
