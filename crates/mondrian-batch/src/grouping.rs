use crate::{BatchError, CellBatch, RequestColumn, Result};
use mondrian::ScalarValue;
use mondrian_cache::{ColumnBitKey, SegmentHeader};
use mondrian_sql::{SqlDialect, SqlQuery};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GroupingSet {
    pub batch: CellBatch,
}

impl GroupingSet {
    pub fn new(batch: CellBatch) -> Self {
        Self { batch }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GroupingSetsList {
    groups: Vec<GroupingSet>,
}

impl GroupingSetsList {
    pub fn new(groups: Vec<GroupingSet>) -> Self {
        Self { groups }
    }

    pub fn from_batch(batch: CellBatch) -> Self {
        Self::new(vec![GroupingSet::new(batch)])
    }

    pub fn groups(&self) -> &[GroupingSet] {
        &self.groups
    }

    pub fn use_grouping_sets(&self) -> bool {
        self.groups.len() > 1
    }

    pub fn default_group(&self) -> Option<&GroupingSet> {
        self.groups.first()
    }

    pub fn rollup_groups(&self) -> &[GroupingSet] {
        self.groups.get(1..).unwrap_or(&[])
    }

    pub fn default_columns(&self) -> &[RequestColumn] {
        self.default_group()
            .map(|group| group.batch.columns.as_slice())
            .unwrap_or(&[])
    }

    pub fn rollup_columns(&self) -> Vec<RequestColumn> {
        if !self.use_grouping_sets() {
            return Vec::new();
        }
        let mut rollup = BTreeMap::new();
        for column in self.default_columns() {
            if self.groups.iter().skip(1).any(|group| {
                !group
                    .batch
                    .columns
                    .iter()
                    .any(|candidate| candidate.bit_position == column.bit_position)
            }) {
                rollup.insert(column.bit_position, column.clone());
            }
        }
        rollup.into_values().collect()
    }

    pub fn rollup_bit_keys(&self) -> Vec<ColumnBitKey> {
        if self.groups.is_empty() {
            return Vec::new();
        }
        if !self.use_grouping_sets() {
            return vec![ColumnBitKey::default()];
        }
        let rollup = self.rollup_columns();
        self.groups
            .iter()
            .map(|group| {
                ColumnBitKey::from_ordinals(rollup.iter().enumerate().filter_map(
                    |(index, column)| {
                        (!group
                            .batch
                            .columns
                            .iter()
                            .any(|candidate| candidate.bit_position == column.bit_position))
                        .then_some(index as u32)
                    },
                ))
            })
            .collect()
    }

    pub fn find_grouping_function_index(&self, column_index: usize) -> Option<usize> {
        let column = self.default_columns().get(column_index)?;
        self.rollup_columns()
            .iter()
            .position(|rollup| rollup.bit_position == column.bit_position)
    }

    pub fn segment_headers(&self) -> Vec<SegmentHeader> {
        self.groups
            .iter()
            .flat_map(|group| group.batch.segment_headers())
            .collect()
    }

    pub fn to_sql(
        &self,
        dialect: &dyn SqlDialect,
        source: &SegmentQuery,
        formatted: bool,
    ) -> Result<SqlLoadPlan> {
        if self.groups.is_empty() {
            return Ok(SqlLoadPlan {
                statements: Vec::new(),
                uses_grouping_sets: false,
                headers: Vec::new(),
            });
        }
        let use_grouping_sets = self.use_grouping_sets() && dialect.supports_grouping_sets();
        let statements = if use_grouping_sets {
            vec![self.build_query(
                self.default_group().expect("nonempty groups"),
                dialect,
                source,
                formatted,
                true,
            )?]
        } else {
            self.groups
                .iter()
                .map(|group| self.build_query(group, dialect, source, formatted, false))
                .collect::<Result<Vec<_>>>()?
        };
        Ok(SqlLoadPlan {
            statements,
            uses_grouping_sets: use_grouping_sets,
            headers: self.segment_headers(),
        })
    }

    fn build_query(
        &self,
        group: &GroupingSet,
        dialect: &dyn SqlDialect,
        source: &SegmentQuery,
        formatted: bool,
        use_grouping_sets: bool,
    ) -> Result<String> {
        let mut query = SqlQuery::with_formatting(dialect, formatted);
        for column in &group.batch.columns {
            query.add_select(column.sql_expression.clone())?;
        }
        for (index, measure) in group.batch.measures.iter().enumerate() {
            query.add_select_as(measure.aggregate_expression(), &format!("m{index}"))?;
        }
        source.add_from(&mut query)?;
        for predicate in &source.join_predicates {
            query.add_where(predicate.clone())?;
        }
        for predicate in group.batch.compound_predicates.values() {
            query.add_where(predicate.clone())?;
        }
        for column in &group.batch.columns {
            if let Some(predicate) = column_predicate(dialect, column)? {
                query.add_where(predicate)?;
            }
        }
        if use_grouping_sets {
            for grouping_set in &self.groups {
                query.add_grouping_set(
                    grouping_set
                        .batch
                        .columns
                        .iter()
                        .map(|column| column.sql_expression.clone()),
                )?;
            }
            for column in self.rollup_columns() {
                query.add_grouping_function(column.sql_expression)?;
            }
        } else {
            for column in &group.batch.columns {
                query.add_group_by(column.sql_expression.clone())?;
            }
        }
        query.to_sql().map_err(BatchError::from)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueryRelation {
    pub schema: Option<String>,
    pub name: String,
    pub alias: String,
}

impl QueryRelation {
    pub fn new(name: impl Into<String>, alias: impl Into<String>) -> Self {
        Self {
            schema: None,
            name: name.into(),
            alias: alias.into(),
        }
    }

    pub fn with_schema(mut self, schema: impl Into<String>) -> Self {
        self.schema = Some(schema.into());
        self
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SegmentQuery {
    pub fact: QueryRelation,
    pub relations: Vec<QueryRelation>,
    pub join_predicates: Vec<String>,
}

impl SegmentQuery {
    pub fn new(fact: QueryRelation) -> Self {
        Self {
            fact,
            relations: Vec::new(),
            join_predicates: Vec::new(),
        }
    }

    fn add_from(&self, query: &mut SqlQuery<'_>) -> Result<()> {
        query.add_from_table(
            self.fact.schema.as_deref(),
            &self.fact.name,
            Some(&self.fact.alias),
            true,
        )?;
        for relation in &self.relations {
            query.add_from_table(
                relation.schema.as_deref(),
                &relation.name,
                Some(&relation.alias),
                true,
            )?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SqlLoadPlan {
    pub statements: Vec<String>,
    pub uses_grouping_sets: bool,
    pub headers: Vec<SegmentHeader>,
}

fn column_predicate(dialect: &dyn SqlDialect, column: &RequestColumn) -> Result<Option<String>> {
    let Some(values) = column.column.values() else {
        return Ok(None);
    };
    if values.is_empty() {
        return Ok(Some("1 = 0".into()));
    }
    let expression = &column.sql_expression;
    if values.len() == 1 {
        return Ok(Some(if values[0].is_null() {
            format!("{expression} IS NULL")
        } else {
            format!("{expression} = {}", literal(dialect, &values[0])?)
        }));
    }
    let non_null = values
        .iter()
        .filter(|value| !value.is_null())
        .map(|value| literal(dialect, value))
        .collect::<Result<Vec<_>>>()?;
    let has_null = values.iter().any(|value| value.is_null());
    let mut predicates = Vec::new();
    if !non_null.is_empty() {
        predicates.push(format!("{expression} IN ({})", non_null.join(", ")));
    }
    if has_null {
        predicates.push(format!("{expression} IS NULL"));
    }
    Ok(Some(if predicates.len() == 1 {
        predicates.remove(0)
    } else {
        format!("({})", predicates.join(" OR "))
    }))
}

fn literal(dialect: &dyn SqlDialect, value: &ScalarValue) -> Result<String> {
    match value {
        ScalarValue::Null => Ok("NULL".into()),
        ScalarValue::Boolean(value) => dialect
            .quote_boolean_literal(&value.to_string())
            .map_err(Into::into),
        ScalarValue::Integer(value) => dialect
            .quote_numeric_literal(&value.to_string())
            .map_err(Into::into),
        ScalarValue::Number(value) => dialect
            .quote_numeric_literal(&value.to_string())
            .map_err(Into::into),
        ScalarValue::NonFinite(value) => {
            Err(BatchError::Sql(format!("{value} is not a SQL literal")))
        }
        ScalarValue::String(value) => Ok(dialect.quote_string_literal(value)),
    }
}

#[cfg(test)]
mod tests;
