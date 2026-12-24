use crate::{BatchError, Result};
use mondrian_cache::{ColumnBitKey, SchemaChecksum, SegmentColumn, SegmentHeader, SegmentKey};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MeasureAggregator {
    Sum,
    Average,
    Count,
    Minimum,
    Maximum,
    DistinctCount,
}

impl MeasureAggregator {
    pub fn is_distinct(self) -> bool {
        self == Self::DistinctCount
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Measure {
    pub name: String,
    pub bit_position: u32,
    pub expression: String,
    pub aggregator: MeasureAggregator,
    pub is_sql_expression: bool,
}

impl Measure {
    pub fn new(
        name: impl Into<String>,
        bit_position: u32,
        expression: impl Into<String>,
        aggregator: MeasureAggregator,
    ) -> Self {
        Self {
            name: name.into(),
            bit_position,
            expression: expression.into(),
            aggregator,
            is_sql_expression: false,
        }
    }

    pub fn sql_expression(mut self) -> Self {
        self.is_sql_expression = true;
        self
    }

    pub fn aggregate_expression(&self) -> String {
        match self.aggregator {
            MeasureAggregator::Sum => format!("sum({})", self.expression),
            MeasureAggregator::Average => format!("avg({})", self.expression),
            MeasureAggregator::Count => format!("count({})", self.expression),
            MeasureAggregator::Minimum => format!("min({})", self.expression),
            MeasureAggregator::Maximum => format!("max({})", self.expression),
            MeasureAggregator::DistinctCount => {
                format!("count(distinct {})", self.expression)
            }
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct BatchContext {
    pub schema_name: String,
    pub schema_checksum: SchemaChecksum,
    pub cube_name: String,
    pub fact_table_name: String,
    pub aggregation_name: Option<String>,
    pub closure_columns: ColumnBitKey,
}

impl BatchContext {
    pub fn new(
        schema_name: impl Into<String>,
        schema_checksum: SchemaChecksum,
        cube_name: impl Into<String>,
        fact_table_name: impl Into<String>,
    ) -> Self {
        Self {
            schema_name: schema_name.into(),
            schema_checksum,
            cube_name: cube_name.into(),
            fact_table_name: fact_table_name.into(),
            aggregation_name: None,
            closure_columns: ColumnBitKey::default(),
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct RequestColumn {
    pub bit_position: u32,
    pub column: SegmentColumn,
    pub sql_expression: String,
    pub cardinality: Option<usize>,
}

impl RequestColumn {
    pub fn new(
        bit_position: u32,
        column: SegmentColumn,
        sql_expression: impl Into<String>,
    ) -> Self {
        Self {
            bit_position,
            column,
            sql_expression: sql_expression.into(),
            cardinality: None,
        }
    }

    pub fn with_cardinality(mut self, cardinality: usize) -> Self {
        self.cardinality = Some(cardinality);
        self
    }

    pub fn has_all_values(&self) -> bool {
        self.column.is_wildcard()
            || self
                .column
                .values()
                .is_some_and(|values| self.cardinality == Some(values.len()))
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct CellRequest {
    pub measure: Measure,
    pub context: BatchContext,
    pub extended_context: bool,
    pub drill_through: bool,
    columns: Vec<RequestColumn>,
    compound_predicates: BTreeMap<ColumnBitKey, String>,
    unsatisfiable: bool,
}

impl CellRequest {
    pub fn new(measure: Measure, context: BatchContext) -> Self {
        Self {
            measure,
            context,
            extended_context: false,
            drill_through: false,
            columns: Vec::new(),
            compound_predicates: BTreeMap::new(),
            unsatisfiable: false,
        }
    }

    pub fn add_constrained_column(&mut self, column: RequestColumn) {
        if let Some(index) = self
            .columns
            .iter()
            .position(|existing| existing.bit_position == column.bit_position)
        {
            let existing = &mut self.columns[index];
            if existing.column.is_wildcard() && !column.column.is_wildcard() {
                *existing = column;
            } else if !(column.column.is_wildcard() || existing.column == column.column) {
                self.unsatisfiable = true;
                existing.column = SegmentColumn::wildcard(
                    existing.column.column_expression(),
                    existing.column.value_count(),
                );
            }
        } else {
            self.columns.push(column);
            self.columns.sort_by_key(|column| column.bit_position);
        }
    }

    pub fn add_compound_predicate(&mut self, columns: ColumnBitKey, predicate: impl Into<String>) {
        self.compound_predicates.insert(columns, predicate.into());
    }

    pub fn columns(&self) -> &[RequestColumn] {
        &self.columns
    }

    pub fn compound_predicates(&self) -> &BTreeMap<ColumnBitKey, String> {
        &self.compound_predicates
    }

    pub fn compound_predicate_strings(&self) -> Vec<String> {
        self.compound_predicates.values().cloned().collect()
    }

    pub fn is_unsatisfiable(&self) -> bool {
        self.unsatisfiable
    }

    pub fn column_bit_key(&self) -> ColumnBitKey {
        ColumnBitKey::from_ordinals(self.columns.iter().map(|column| column.bit_position))
    }

    pub fn segment_header(&self) -> SegmentHeader {
        SegmentHeader::new(
            SegmentKey::new(
                self.context.schema_name.clone(),
                self.context.schema_checksum.clone(),
                self.context.cube_name.clone(),
                self.measure.name.clone(),
                self.context.fact_table_name.clone(),
                self.column_bit_key(),
                self.compound_predicate_strings(),
            ),
            self.columns
                .iter()
                .map(|column| column.column.clone())
                .collect(),
            Vec::new(),
        )
    }

    pub fn sort_key(&self) -> String {
        format!("{:?}", self)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CellBatch {
    pub context: BatchContext,
    pub columns: Vec<RequestColumn>,
    pub measures: Vec<Measure>,
    pub compound_predicates: BTreeMap<ColumnBitKey, String>,
    pub requests: Vec<CellRequest>,
}

impl CellBatch {
    pub fn new(request: CellRequest) -> Result<Self> {
        if request.is_unsatisfiable() {
            return Err(BatchError::Unsatisfiable);
        }
        Ok(Self {
            context: request.context.clone(),
            columns: request.columns.clone(),
            measures: vec![request.measure.clone()],
            compound_predicates: request.compound_predicates.clone(),
            requests: vec![request],
        })
    }

    pub fn try_add(&mut self, request: CellRequest) -> bool {
        if request.is_unsatisfiable()
            || request.context != self.context
            || request.extended_context
            || request.drill_through
            || self
                .requests
                .first()
                .is_some_and(|existing| existing.extended_context || existing.drill_through)
            || self
                .columns
                .iter()
                .map(|column| column.bit_position)
                .collect::<Vec<_>>()
                != request
                    .columns
                    .iter()
                    .map(|column| column.bit_position)
                    .collect::<Vec<_>>()
            || self.compound_predicates != request.compound_predicates
        {
            return false;
        }
        if self.requests.contains(&request) {
            return true;
        }
        let has_distinct = self
            .measures
            .iter()
            .any(|measure| measure.aggregator.is_distinct())
            || request.measure.aggregator.is_distinct();
        if has_distinct {
            return false;
        }
        for (index, column) in request.columns.iter().enumerate() {
            if self.columns[index].column.merge(&column.column).is_err() {
                return false;
            }
        }
        for (index, column) in request.columns.iter().enumerate() {
            self.columns[index].column = self.columns[index]
                .column
                .merge(&column.column)
                .expect("column compatibility checked");
        }
        if !self.measures.contains(&request.measure) {
            self.measures.push(request.measure.clone());
            self.measures.sort_by_key(|measure| measure.bit_position);
        }
        self.requests.push(request);
        self.requests.sort_by_key(CellRequest::sort_key);
        true
    }

    pub fn cell_request_count(&self) -> usize {
        self.requests.len()
    }

    pub fn has_distinct_measure(&self) -> bool {
        self.measures
            .iter()
            .any(|measure| measure.aggregator.is_distinct())
    }

    pub fn column_bit_key(&self) -> ColumnBitKey {
        ColumnBitKey::from_ordinals(self.columns.iter().map(|column| column.bit_position))
    }

    pub fn segment_headers(&self) -> Vec<SegmentHeader> {
        self.measures
            .iter()
            .map(|measure| {
                SegmentHeader::new(
                    SegmentKey::new(
                        self.context.schema_name.clone(),
                        self.context.schema_checksum.clone(),
                        self.context.cube_name.clone(),
                        measure.name.clone(),
                        self.context.fact_table_name.clone(),
                        self.column_bit_key(),
                        self.compound_predicates.values().cloned().collect(),
                    ),
                    self.columns
                        .iter()
                        .map(|column| column.column.clone())
                        .collect(),
                    Vec::new(),
                )
            })
            .collect()
    }

    pub fn sort_key(&self) -> String {
        format!("{:?}", self)
    }

    pub fn can_subsume(&self, other: &Self) -> bool {
        if self.context != other.context
            || self.measures != other.measures
            || self.has_distinct_measure()
            || other.has_distinct_measure()
            || self.compound_predicates != other.compound_predicates
        {
            return false;
        }
        let self_bits = self.column_bit_key();
        if !self_bits.is_superset_of(&other.column_bit_key()) {
            return false;
        }
        for column in &self.columns {
            if let Some(other_column) = other
                .columns
                .iter()
                .find(|other| other.bit_position == column.bit_position)
            {
                if column.column != other_column.column {
                    return false;
                }
            } else if !column.has_all_values() {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests;
