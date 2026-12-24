use super::SqlDialect;
use crate::{Result, SqlError};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Datatype {
    String,
    Numeric,
    Integer,
    Boolean,
    Date,
    Time,
    Timestamp,
}

impl Datatype {
    fn quote<D: SqlDialect + ?Sized>(self, dialect: &D, value: Option<&str>) -> Result<String> {
        match value {
            None => Ok("null".to_owned()),
            Some(value) => match self {
                Self::String => Ok(dialect.quote_string_literal(value)),
                Self::Numeric | Self::Integer => dialect.quote_numeric_literal(value),
                Self::Boolean => dialect.quote_boolean_literal(value),
                Self::Date => dialect.quote_date_literal(value),
                Self::Time => dialect.quote_time_literal(value),
                Self::Timestamp => dialect.quote_timestamp_literal(value),
            },
        }
    }
}

pub(crate) fn generate_ansi<D: SqlDialect + ?Sized>(
    dialect: &D,
    column_names: &[&str],
    column_types: &[Datatype],
    rows: &[Vec<Option<String>>],
    cast_strings: bool,
) -> Result<String> {
    validate_shape(column_names, column_types, rows)?;
    let mut rendered_rows = Vec::with_capacity(rows.len());
    for row in rows {
        let mut values = Vec::with_capacity(row.len());
        for (column, value) in row.iter().enumerate() {
            let datatype = column_types[column];
            let sql_type = guess_sql_type(datatype, rows, column);
            let rendered = match (value.as_deref(), datatype, cast_strings) {
                (None, _, _) => format!("CAST(NULL AS {sql_type})"),
                (Some(value), Datatype::String, true) => format!(
                    "CAST({} AS {sql_type})",
                    datatype.quote(dialect, Some(value))?
                ),
                _ => datatype.quote(dialect, value.as_deref())?,
            };
            values.push(rendered);
        }
        rendered_rows.push(format!("({})", values.join(", ")));
    }

    let columns = column_names
        .iter()
        .map(|name| dialect.quote_identifier(name))
        .collect::<Result<Vec<_>>>()?;
    Ok(format!(
        "SELECT * FROM (VALUES {}) AS {} ({})",
        rendered_rows.join(", "),
        dialect.quote_identifier("t")?,
        columns.join(", ")
    ))
}

pub(crate) fn generate_generic<D: SqlDialect + ?Sized>(
    dialect: &D,
    column_names: &[&str],
    column_types: &[Datatype],
    rows: &[Vec<Option<String>>],
    from_clause: Option<&str>,
    cast_strings: bool,
) -> Result<String> {
    validate_shape(column_names, column_types, rows)?;
    let columns = column_names
        .iter()
        .map(|name| dialect.quote_identifier(name))
        .collect::<Result<Vec<_>>>()?;
    let mut rendered_rows = Vec::with_capacity(rows.len());
    for row in rows {
        let mut values = Vec::with_capacity(row.len());
        for (column, value) in row.iter().enumerate() {
            let datatype = column_types[column];
            let rendered = datatype.quote(dialect, value.as_deref())?;
            let rendered = if cast_strings && datatype == Datatype::String {
                format!(
                    "CAST({rendered} AS VARCHAR({}))",
                    max_string_length(rows, column)
                )
            } else {
                rendered
            };
            let alias_separator = if dialect.allows_as() { " as " } else { " " };
            values.push(format!("{rendered}{alias_separator}{}", columns[column]));
        }
        let mut rendered_row = format!("select {}", values.join(", "));
        if let Some(from_clause) = from_clause {
            rendered_row.push_str(from_clause);
        }
        rendered_rows.push(rendered_row);
    }
    Ok(rendered_rows.join(" union all "))
}

fn validate_shape(
    column_names: &[&str],
    column_types: &[Datatype],
    rows: &[Vec<Option<String>>],
) -> Result<()> {
    if column_names.is_empty() || rows.is_empty() {
        return Err(SqlError::EmptyExpression("inline dataset"));
    }
    if column_names.len() != column_types.len() {
        return Err(SqlError::InvalidInlineData(format!(
            "column name count {} does not match type count {}",
            column_names.len(),
            column_types.len()
        )));
    }
    for (index, row) in rows.iter().enumerate() {
        if row.len() != column_names.len() {
            return Err(SqlError::InvalidInlineData(format!(
                "row {index} has {} values, expected {}",
                row.len(),
                column_names.len()
            )));
        }
    }
    Ok(())
}

fn guess_sql_type(datatype: Datatype, rows: &[Vec<Option<String>>], column: usize) -> String {
    if datatype == Datatype::String {
        format!("VARCHAR({})", max_string_length(rows, column))
    } else {
        "INTEGER".to_owned()
    }
}

fn max_string_length(rows: &[Vec<Option<String>>], column: usize) -> usize {
    rows.iter()
        .filter_map(|row| row[column].as_deref())
        .map(|value| value.chars().count())
        .max()
        .unwrap_or(1)
        .max(1)
}
