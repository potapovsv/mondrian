use crate::{CacheError, Result};
use mondrian::ScalarValue;
use std::collections::BTreeMap;
use std::fmt;
use std::hash::{Hash, Hasher};

#[derive(Clone, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SchemaChecksum(Vec<u8>);

impl SchemaChecksum {
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Self(bytes.into())
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Display for SchemaChecksum {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in &self.0 {
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ColumnBitKey(Vec<u64>);

impl ColumnBitKey {
    pub fn from_ordinals(ordinals: impl IntoIterator<Item = u32>) -> Self {
        let mut words = Vec::new();
        for ordinal in ordinals {
            let word = (ordinal / 64) as usize;
            if words.len() <= word {
                words.resize(word + 1, 0);
            }
            words[word] |= 1_u64 << (ordinal % 64);
        }
        while words.last() == Some(&0) {
            words.pop();
        }
        Self(words)
    }

    pub fn contains(&self, ordinal: u32) -> bool {
        let word = (ordinal / 64) as usize;
        self.0
            .get(word)
            .is_some_and(|value| value & (1_u64 << (ordinal % 64)) != 0)
    }

    pub fn is_superset_of(&self, other: &Self) -> bool {
        other.0.iter().enumerate().all(|(index, word)| {
            let available = self.0.get(index).copied().unwrap_or(0);
            available & word == *word
        })
    }

    pub fn len(&self) -> usize {
        self.0.iter().map(|word| word.count_ones() as usize).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum ScalarKey {
    Null,
    Boolean(bool),
    Integer(i64),
    Number(String),
    String(String),
}

pub(crate) fn scalar_key(value: &ScalarValue) -> ScalarKey {
    match value {
        ScalarValue::Null => ScalarKey::Null,
        ScalarValue::Boolean(value) => ScalarKey::Boolean(*value),
        ScalarValue::Integer(value) => ScalarKey::Integer(*value),
        ScalarValue::Number(value) => ScalarKey::Number(value.normalize().to_string()),
        ScalarValue::NonFinite(value) => ScalarKey::Number(value.to_string()),
        ScalarValue::String(value) => ScalarKey::String(value.clone()),
    }
}

#[derive(Clone, Debug)]
pub struct SegmentColumn {
    column_expression: String,
    value_count: i64,
    values: Option<Vec<ScalarValue>>,
}

impl SegmentColumn {
    pub fn new(
        column_expression: impl Into<String>,
        value_count: i64,
        values: Option<Vec<ScalarValue>>,
    ) -> Self {
        Self {
            column_expression: column_expression.into(),
            value_count,
            values: values.map(canonical_values),
        }
    }

    pub fn wildcard(column_expression: impl Into<String>, value_count: i64) -> Self {
        Self::new(column_expression, value_count, None)
    }

    pub fn column_expression(&self) -> &str {
        &self.column_expression
    }

    pub fn value_count(&self) -> i64 {
        self.value_count
    }

    pub fn values(&self) -> Option<&[ScalarValue]> {
        self.values.as_deref()
    }

    pub fn is_wildcard(&self) -> bool {
        self.values.is_none()
    }

    pub fn contains(&self, value: &ScalarValue) -> bool {
        self.values.as_ref().is_none_or(|values| {
            values
                .binary_search_by(|probe| scalar_key(probe).cmp(&scalar_key(value)))
                .is_ok()
        })
    }

    pub fn merge(&self, other: &Self) -> Result<Self> {
        if self.column_expression != other.column_expression {
            return Err(CacheError::ColumnMismatch {
                expected: self.column_expression.clone(),
                actual: other.column_expression.clone(),
            });
        }
        let values = match (&self.values, &other.values) {
            (None, _) | (_, None) => None,
            (Some(left), Some(right)) => Some(canonical_values(
                left.iter().chain(right.iter()).cloned().collect(),
            )),
        };
        Ok(Self::new(
            self.column_expression.clone(),
            self.value_count,
            values,
        ))
    }

    pub fn intersects(&self, other: &Self) -> bool {
        match (&self.values, &other.values) {
            (None, _) | (_, None) => true,
            (Some(left), Some(right)) => left.iter().any(|value| {
                right
                    .binary_search_by(|probe| scalar_key(probe).cmp(&scalar_key(value)))
                    .is_ok()
            }),
        }
    }
}

impl PartialEq for SegmentColumn {
    fn eq(&self, other: &Self) -> bool {
        self.column_expression == other.column_expression
            && match (&self.values, &other.values) {
                (None, None) => true,
                (Some(left), Some(right)) => {
                    left.len() == right.len()
                        && left
                            .iter()
                            .zip(right)
                            .all(|(left, right)| scalar_key(left) == scalar_key(right))
                }
                _ => false,
            }
    }
}

impl Eq for SegmentColumn {}

impl Hash for SegmentColumn {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.column_expression.hash(state);
        match &self.values {
            None => state.write_u8(0),
            Some(values) => {
                state.write_u8(1);
                values.len().hash(state);
                for value in values {
                    scalar_key(value).hash(state);
                }
            }
        }
    }
}

fn compare_values(
    left: &Option<Vec<ScalarValue>>,
    right: &Option<Vec<ScalarValue>>,
) -> std::cmp::Ordering {
    match (left, right) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Less,
        (Some(_), None) => std::cmp::Ordering::Greater,
        (Some(left), Some(right)) => left
            .iter()
            .map(scalar_key)
            .cmp(right.iter().map(scalar_key)),
    }
}

fn canonical_values(mut values: Vec<ScalarValue>) -> Vec<ScalarValue> {
    values.sort_by_key(scalar_key);
    values.dedup_by(|left, right| scalar_key(left) == scalar_key(right));
    values
}

#[derive(Clone, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SegmentKey {
    pub schema_name: String,
    pub schema_checksum: SchemaChecksum,
    pub cube_name: String,
    pub measure_name: String,
    pub fact_table_name: String,
    pub constrained_columns_bit_key: ColumnBitKey,
    pub compound_predicates: Vec<String>,
}

impl SegmentKey {
    pub fn new(
        schema_name: impl Into<String>,
        schema_checksum: SchemaChecksum,
        cube_name: impl Into<String>,
        measure_name: impl Into<String>,
        fact_table_name: impl Into<String>,
        constrained_columns_bit_key: ColumnBitKey,
        compound_predicates: Vec<String>,
    ) -> Self {
        Self {
            schema_name: schema_name.into(),
            schema_checksum,
            cube_name: cube_name.into(),
            measure_name: measure_name.into(),
            fact_table_name: fact_table_name.into(),
            constrained_columns_bit_key,
            compound_predicates,
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct SegmentHeader {
    pub key: SegmentKey,
    constrained_columns: Vec<SegmentColumn>,
    excluded_regions: Vec<SegmentColumn>,
}

impl SegmentHeader {
    pub fn new(
        key: SegmentKey,
        mut constrained_columns: Vec<SegmentColumn>,
        mut excluded_regions: Vec<SegmentColumn>,
    ) -> Self {
        constrained_columns.sort_by(|left, right| {
            left.column_expression
                .cmp(&right.column_expression)
                .then_with(|| compare_values(&left.values, &right.values))
        });
        excluded_regions.sort_by(|left, right| {
            left.column_expression
                .cmp(&right.column_expression)
                .then_with(|| compare_values(&left.values, &right.values))
        });
        Self {
            key,
            constrained_columns,
            excluded_regions,
        }
    }

    pub fn arity(&self) -> usize {
        self.constrained_columns.len()
    }

    pub fn constrained_columns(&self) -> &[SegmentColumn] {
        &self.constrained_columns
    }

    pub fn excluded_regions(&self) -> &[SegmentColumn] {
        &self.excluded_regions
    }

    pub fn constrained_column(&self, expression: &str) -> Option<&SegmentColumn> {
        self.constrained_columns
            .iter()
            .find(|column| column.column_expression == expression)
    }

    pub fn excluded_region(&self, expression: &str) -> Option<&SegmentColumn> {
        self.excluded_regions
            .iter()
            .find(|column| column.column_expression == expression)
    }

    pub fn with_overrides(&self, overrides: &[SegmentColumn]) -> Self {
        let mut columns = self
            .constrained_columns
            .iter()
            .map(|column| (column.column_expression.clone(), column.clone()))
            .collect::<BTreeMap<_, _>>();
        for column in overrides {
            columns.insert(column.column_expression.clone(), column.clone());
        }
        let mut key = self.key.clone();
        key.compound_predicates.clear();
        Self::new(key, columns.into_values().collect(), Vec::new())
    }

    pub fn can_constrain(&self, region: &[SegmentColumn]) -> bool {
        let mut found = false;
        for flushed in region {
            let Some(actual) = self.constrained_column(flushed.column_expression()) else {
                continue;
            };
            if flushed.is_wildcard()
                || self
                    .excluded_region(flushed.column_expression())
                    .is_some_and(|excluded| excluded.is_wildcard())
                || (!actual.is_wildcard() && actual.values == flushed.values)
            {
                return false;
            }
            found = true;
        }
        found
    }

    pub fn constrain(&self, region: &[SegmentColumn]) -> Option<Self> {
        let mut exclusions = self
            .excluded_regions
            .iter()
            .map(|column| (column.column_expression.clone(), column.clone()))
            .collect::<BTreeMap<_, _>>();
        for column in region {
            if self
                .constrained_column(column.column_expression())
                .is_none()
            {
                continue;
            }
            if let Some(existing) = exclusions.get(column.column_expression()) {
                let merged = existing.merge(column).ok()?;
                exclusions.insert(column.column_expression.clone(), merged);
            } else {
                exclusions.insert(column.column_expression.clone(), column.clone());
            }
        }
        if exclusions.is_empty() {
            None
        } else {
            Some(Self::new(
                self.key.clone(),
                self.constrained_columns.clone(),
                exclusions.into_values().collect(),
            ))
        }
    }
}

#[cfg(test)]
mod tests;
