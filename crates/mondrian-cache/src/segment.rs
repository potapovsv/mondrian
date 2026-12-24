use crate::{CacheError, CellKey, Result, SegmentBody, SegmentHeader};
use mondrian::ScalarValue;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct Segment {
    header: Arc<SegmentHeader>,
    data: Arc<dyn SegmentBody>,
}

impl Segment {
    pub fn new(header: SegmentHeader, data: Arc<dyn SegmentBody>) -> Self {
        Self {
            header: Arc::new(header),
            data,
        }
    }

    pub fn from_shared(header: Arc<SegmentHeader>, data: Arc<dyn SegmentBody>) -> Self {
        Self { header, data }
    }

    pub fn header(&self) -> &SegmentHeader {
        &self.header
    }

    pub fn shared_header(&self) -> Arc<SegmentHeader> {
        Arc::clone(&self.header)
    }

    pub fn data(&self) -> Arc<dyn SegmentBody> {
        Arc::clone(&self.data)
    }

    pub fn cell_value(&self, coordinates: &CellKey) -> Result<ScalarValue> {
        self.data.value_at(coordinates)
    }

    pub fn value_for_keys(&self, keys: &[ScalarValue]) -> Result<Option<ScalarValue>> {
        let axes = self.data.axes();
        if keys.len() != axes.len() {
            return Err(CacheError::CoordinateRank {
                expected: axes.len(),
                actual: keys.len(),
            });
        }
        for excluded in self.header.excluded_regions() {
            for (axis, key) in axes.iter().zip(keys) {
                if axis.column_expression() == Some(excluded.column_expression())
                    && excluded.contains(key)
                {
                    return Ok(None);
                }
            }
        }

        let mut missed = false;
        let mut ordinals = Vec::with_capacity(axes.len());
        for (axis, key) in axes.iter().zip(keys) {
            if let Some(offset) = axis.offset_of(key) {
                ordinals.push(offset);
            } else if axis.would_contain(key) {
                missed = true;
                ordinals.push(0);
            } else {
                return Ok(None);
            }
        }
        if missed {
            Ok(Some(ScalarValue::Null))
        } else {
            self.data.value_at(&CellKey::new(ordinals)).map(Some)
        }
    }
}

#[cfg(test)]
mod tests;
