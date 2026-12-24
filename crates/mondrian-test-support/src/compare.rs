use crate::fixture::{CanonicalValue, ExpectedAxis, ExpectedResult};
use mondrian::{Axis, AxisOrdinal, QueryResult, ScalarValue};
use rust_decimal::Decimal;
use std::collections::BTreeMap;
use std::fmt;
use thiserror::Error;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComparisonOptions {
    pub numeric_tolerance: Decimal,
    pub compare_formatted_values: bool,
    pub member_unique_name_aliases: BTreeMap<String, String>,
    pub dimension_unique_name_aliases: BTreeMap<String, String>,
    pub allow_implicit_slicer_defaults: bool,
}

impl Default for ComparisonOptions {
    fn default() -> Self {
        Self {
            numeric_tolerance: Decimal::new(1, 3),
            compare_formatted_values: false,
            member_unique_name_aliases: BTreeMap::new(),
            dimension_unique_name_aliases: BTreeMap::new(),
            allow_implicit_slicer_defaults: true,
        }
    }
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("{path}: expected {expected}, actual {actual}")]
pub struct ComparisonError {
    pub path: String,
    pub expected: String,
    pub actual: String,
}

impl ComparisonError {
    fn new(
        path: impl Into<String>,
        expected: impl Into<String>,
        actual: impl Into<String>,
    ) -> Self {
        Self {
            path: path.into(),
            expected: expected.into(),
            actual: actual.into(),
        }
    }
}

pub fn canonicalize_scalar_value(value: &ScalarValue) -> CanonicalValue {
    match value {
        ScalarValue::Null => CanonicalValue::Null,
        ScalarValue::Boolean(value) => CanonicalValue::String(value.to_string()),
        ScalarValue::Integer(value) => CanonicalValue::Number(Decimal::from(*value)),
        ScalarValue::Number(value) => CanonicalValue::Number(*value),
        ScalarValue::NonFinite(value) => CanonicalValue::String(value.to_string()),
        ScalarValue::String(value) => CanonicalValue::String(value.clone()),
    }
}

pub fn compare_result(
    expected: &ExpectedResult,
    actual: &QueryResult,
) -> Result<(), ComparisonError> {
    compare_result_with_options(expected, actual, &ComparisonOptions::default())
}

pub fn compare_result_with_options(
    expected: &ExpectedResult,
    actual: &QueryResult,
    options: &ComparisonOptions,
) -> Result<(), ComparisonError> {
    if options.numeric_tolerance < Decimal::ZERO {
        return Err(ComparisonError::new(
            "comparison_options.numeric_tolerance",
            "a non-negative decimal",
            options.numeric_tolerance.to_string(),
        ));
    }

    compare_slicer(expected.slicer.as_ref(), actual.slicer.as_ref(), options)?;

    let expected_axis_count = if expected.rows.is_some() {
        2
    } else if expected.columns.is_some() {
        1
    } else {
        0
    };
    if actual.axes.len() != expected_axis_count {
        return Err(ComparisonError::new(
            "axes.len",
            expected_axis_count.to_string(),
            actual.axes.len().to_string(),
        ));
    }
    if expected.rows.is_some() && expected.columns.is_none() {
        return Err(ComparisonError::new(
            "columns",
            "an axis when rows are present",
            "missing",
        ));
    }
    if let Some(columns) = &expected.columns {
        compare_axis_ordinal("columns", 0, &actual.axes[0])?;
        compare_axis("columns", columns, &actual.axes[0], options)?;
    }
    if let Some(rows) = &expected.rows {
        compare_axis_ordinal("rows", 1, &actual.axes[1])?;
        compare_axis("rows", rows, &actual.axes[1], options)?;
    }

    compare_data(expected, actual, options)
}

fn compare_slicer(
    expected: Option<&ExpectedAxis>,
    actual: Option<&Axis>,
    options: &ComparisonOptions,
) -> Result<(), ComparisonError> {
    if !options.allow_implicit_slicer_defaults {
        return compare_optional_axis("slicer", expected, actual, options);
    }
    let Some(expected) = expected else {
        return match actual {
            None => Ok(()),
            Some(axis)
                if axis
                    .positions
                    .iter()
                    .all(|position| position.members.is_empty()) =>
            {
                Ok(())
            }
            Some(axis) => Err(ComparisonError::new(
                "slicer",
                "missing",
                format!("present with {} positions", axis.positions.len()),
            )),
        };
    };
    let Some(actual) = actual else {
        return Ok(());
    };
    if expected.tuples.len() != 1 || actual.positions.len() != 1 {
        return Err(ComparisonError::new(
            "slicer.tuples.len",
            "one expected and actual tuple",
            format!(
                "{} expected, {} actual",
                expected.tuples.len(),
                actual.positions.len()
            ),
        ));
    }
    let expected_members = &expected.tuples[0].members;
    for (index, member) in actual.positions[0].members.iter().enumerate() {
        if !expected_members.iter().any(|expected| {
            unique_name_matches(
                expected,
                &member.unique_name,
                &options.member_unique_name_aliases,
            )
        }) {
            return Err(ComparisonError::new(
                format!("slicer.tuples[0].members[{index}]"),
                "a member present in the expected slicer",
                member.unique_name.clone(),
            ));
        }
    }
    Ok(())
}

fn compare_optional_axis(
    name: &str,
    expected: Option<&ExpectedAxis>,
    actual: Option<&Axis>,
    options: &ComparisonOptions,
) -> Result<(), ComparisonError> {
    match (expected, actual) {
        (Some(expected), Some(actual)) => compare_axis(name, expected, actual, options),
        (None, None) => Ok(()),
        (Some(_), None) => Err(ComparisonError::new(name, "present", "missing")),
        (None, Some(actual)) => Err(ComparisonError::new(
            name,
            "missing",
            format!("present with {} positions", actual.positions.len()),
        )),
    }
}

fn compare_axis_ordinal(name: &str, expected: usize, actual: &Axis) -> Result<(), ComparisonError> {
    let actual_number = actual.ordinal.number();
    if actual_number == expected {
        return Ok(());
    }
    Err(ComparisonError::new(
        format!("{name}.ordinal"),
        AxisOrdinal::from_number(expected).name(),
        actual.ordinal.name(),
    ))
}

fn compare_axis(
    name: &str,
    expected: &ExpectedAxis,
    actual: &Axis,
    options: &ComparisonOptions,
) -> Result<(), ComparisonError> {
    if expected.tuples.len() != actual.positions.len() {
        return Err(ComparisonError::new(
            format!("{name}.tuples.len"),
            expected.tuples.len().to_string(),
            actual.positions.len().to_string(),
        ));
    }
    for (tuple_index, (expected_tuple, actual_position)) in
        expected.tuples.iter().zip(&actual.positions).enumerate()
    {
        if expected_tuple.members.len() != actual_position.members.len() {
            return Err(ComparisonError::new(
                format!("{name}.tuples[{tuple_index}].members.len"),
                expected_tuple.members.len().to_string(),
                actual_position.members.len().to_string(),
            ));
        }
        for (member_index, (expected_member, actual_member)) in expected_tuple
            .members
            .iter()
            .zip(&actual_position.members)
            .enumerate()
        {
            let path = format!("{name}.tuples[{tuple_index}].members[{member_index}]");
            if !unique_name_matches(
                expected_member,
                &actual_member.unique_name,
                &options.member_unique_name_aliases,
            ) {
                return Err(ComparisonError::new(
                    format!("{path}.unique_name"),
                    expected_member.clone(),
                    actual_member.unique_name.clone(),
                ));
            }
            if let Some(expected_dimension) = expected.dimensions.get(member_index) {
                if !dimension_name_matches(
                    expected_dimension,
                    &actual_member.dimension,
                    &options.dimension_unique_name_aliases,
                ) {
                    return Err(ComparisonError::new(
                        format!("{path}.dimension"),
                        expected_dimension.clone(),
                        actual_member.dimension.clone(),
                    ));
                }
            }
        }
        if expected_tuple.members.len() != expected.dimensions.len() {
            return Err(ComparisonError::new(
                format!("{name}.tuples[{tuple_index}].members.len"),
                format!("{} (the axis dimension count)", expected.dimensions.len()),
                expected_tuple.members.len().to_string(),
            ));
        }
    }
    Ok(())
}

fn unique_name_matches(expected: &str, actual: &str, aliases: &BTreeMap<String, String>) -> bool {
    expected == actual || aliases.get(expected).is_some_and(|alias| alias == actual)
}

fn dimension_name_matches(
    expected: &str,
    actual: &str,
    aliases: &BTreeMap<String, String>,
) -> bool {
    unique_name_matches(expected, actual, aliases)
        || expected
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'))
            == Some(actual)
}

fn compare_data(
    expected: &ExpectedResult,
    actual: &QueryResult,
    options: &ComparisonOptions,
) -> Result<(), ComparisonError> {
    let actual_rows = match actual.axes.len() {
        0 | 1 => 1,
        2 => actual.axes[1].positions.len(),
        _ => unreachable!("axis count was checked"),
    };
    if expected.data.len() != actual_rows {
        return Err(ComparisonError::new(
            "data.rows.len",
            expected.data.len().to_string(),
            actual_rows.to_string(),
        ));
    }
    let actual_columns = actual.axes.first().map_or(1, |axis| axis.positions.len());
    for (row_index, row) in expected.data.iter().enumerate() {
        if row.cells.len() != actual_columns {
            return Err(ComparisonError::new(
                format!("data[{row_index}].cells.len"),
                row.cells.len().to_string(),
                actual_columns.to_string(),
            ));
        }
    }

    let expected_cell_count = expected
        .data
        .iter()
        .map(|row| row.cells.len())
        .sum::<usize>();
    if actual.cells.len() != expected_cell_count {
        return Err(ComparisonError::new(
            "cells.len",
            expected_cell_count.to_string(),
            actual.cells.len().to_string(),
        ));
    }

    let mut ordinal = 0;
    for (row_index, row) in expected.data.iter().enumerate() {
        for (column_index, expected_cell) in row.cells.iter().enumerate() {
            let actual_cell = &actual.cells[ordinal];
            let coordinates = match actual.axes.len() {
                0 => Vec::new(),
                1 => vec![column_index],
                2 => vec![column_index, row_index],
                _ => unreachable!("axis count was checked"),
            };
            let path = format!(
                "cells[{ordinal}] (coordinates [{}])",
                coordinates
                    .iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            if actual_cell.ordinal != ordinal {
                return Err(ComparisonError::new(
                    format!("{path}.ordinal"),
                    ordinal.to_string(),
                    actual_cell.ordinal.to_string(),
                ));
            }
            let actual_value = canonicalize_scalar_value(&actual_cell.value);
            compare_value(
                format!("{path}.value"),
                &expected_cell.value,
                &actual_value,
                options.numeric_tolerance,
            )?;
            if options.compare_formatted_values {
                let expected_formatted = expected_cell.formatted_value.trim();
                let actual_formatted = actual_cell.formatted_value.trim();
                if expected_formatted != actual_formatted {
                    return Err(ComparisonError::new(
                        format!("{path}.formatted_value"),
                        format!("{expected_formatted:?}"),
                        format!("{actual_formatted:?}"),
                    ));
                }
            }
            ordinal += 1;
        }
    }
    Ok(())
}

fn compare_value(
    path: String,
    expected: &CanonicalValue,
    actual: &CanonicalValue,
    tolerance: Decimal,
) -> Result<(), ComparisonError> {
    match (expected, actual) {
        (CanonicalValue::Null, CanonicalValue::Null) => Ok(()),
        (CanonicalValue::Number(expected), CanonicalValue::Number(actual)) => {
            if (*expected - *actual).abs() <= tolerance {
                Ok(())
            } else {
                Err(ComparisonError::new(
                    path,
                    format!("{expected} ± {tolerance}"),
                    actual.to_string(),
                ))
            }
        }
        (CanonicalValue::String(expected), CanonicalValue::String(actual))
            if expected == actual =>
        {
            Ok(())
        }
        _ => Err(ComparisonError::new(
            path,
            DisplayValue(expected).to_string(),
            DisplayValue(actual).to_string(),
        )),
    }
}

struct DisplayValue<'a>(&'a CanonicalValue);

impl fmt::Display for DisplayValue<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            CanonicalValue::Null => formatter.write_str("null"),
            CanonicalValue::Number(number) => write!(formatter, "number {number}"),
            CanonicalValue::String(string) => write!(formatter, "string {string:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{ExpectedCell, ExpectedRow, ExpectedTuple};
    use mondrian::{Cell, Member, Position};
    use std::collections::BTreeMap;
    use std::str::FromStr;

    #[test]
    fn matches_ordered_axes_null_numbers_and_strings() {
        let expected = sample_expected();
        let mut actual = actual_from_expected(&expected);
        actual.cells[0].value = ScalarValue::Integer(1);
        actual.cells[3].value = ScalarValue::Number(Decimal::from_str("2.5005").unwrap());

        compare_result(&expected, &actual).unwrap();
    }

    #[test]
    fn reports_axis_and_member_order_mismatches() {
        let expected = sample_expected();
        let mut actual = actual_from_expected(&expected);
        actual.axes[0].ordinal = AxisOrdinal::Rows;
        let error = compare_result(&expected, &actual).unwrap_err();
        assert_eq!(error.path, "columns.ordinal");

        let mut actual = actual_from_expected(&expected);
        actual.axes[0].positions.swap(0, 1);
        let error = compare_result(&expected, &actual).unwrap_err();
        assert_eq!(error.path, "columns.tuples[0].members[0].unique_name");
        assert!(error.to_string().contains("[Measures].[A]"));
        assert!(error.to_string().contains("[Measures].[B]"));
    }

    #[test]
    fn distinguishes_null_numeric_and_string_mismatches() {
        let expected = sample_expected();

        let mut actual = actual_from_expected(&expected);
        actual.cells[0].value = ScalarValue::Null;
        let error = compare_result(&expected, &actual).unwrap_err();
        assert!(error.path.starts_with("cells[0] (coordinates [0, 0])"));
        assert!(error.to_string().contains("actual null"));

        let mut actual = actual_from_expected(&expected);
        actual.cells[1].value = ScalarValue::Integer(7);
        let error = compare_result(&expected, &actual).unwrap_err();
        assert!(error.to_string().contains("expected null"));
        assert!(error.to_string().contains("actual number 7"));

        let mut actual = actual_from_expected(&expected);
        actual.cells[0].value = ScalarValue::String("1.0".to_owned());
        let error = compare_result(&expected, &actual).unwrap_err();
        assert!(error.to_string().contains("expected number 1.0"));
        assert!(error.to_string().contains("actual string \"1.0\""));

        let mut actual = actual_from_expected(&expected);
        actual.cells[2].value = ScalarValue::String("ABC".to_owned());
        let error = compare_result(&expected, &actual).unwrap_err();
        assert!(error.path.starts_with("cells[2] (coordinates [0, 1])"));
    }

    #[test]
    fn reports_numeric_tolerance_cell_order_and_count() {
        let expected = sample_expected();
        let mut actual = actual_from_expected(&expected);
        actual.cells[3].value = ScalarValue::Number(Decimal::from_str("2.502").unwrap());
        let error = compare_result(&expected, &actual).unwrap_err();
        assert!(error.expected.contains("± 0.001"));
        assert_eq!(error.actual, "2.502");

        let mut actual = actual_from_expected(&expected);
        actual.cells.swap(0, 1);
        let error = compare_result(&expected, &actual).unwrap_err();
        assert!(error.path.ends_with(".ordinal"));

        let mut actual = actual_from_expected(&expected);
        actual.cells.pop();
        let error = compare_result(&expected, &actual).unwrap_err();
        assert_eq!(error.path, "cells.len");
        assert_eq!(error.expected, "4");
        assert_eq!(error.actual, "3");
    }

    #[test]
    fn formatted_value_comparison_is_explicit() {
        let expected = sample_expected();
        let actual = actual_from_expected(&expected);
        compare_result(&expected, &actual).unwrap();

        let options = ComparisonOptions {
            compare_formatted_values: true,
            ..ComparisonOptions::default()
        };
        let error = compare_result_with_options(&expected, &actual, &options).unwrap_err();
        assert!(error.path.ends_with(".formatted_value"));

        let mut actual = actual_from_expected(&expected);
        for (cell, expected_row) in actual.cells.iter_mut().zip(
            expected
                .data
                .iter()
                .flat_map(|row| &row.cells)
                .collect::<Vec<_>>(),
        ) {
            cell.formatted_value = expected_row.formatted_value.clone();
        }
        compare_result_with_options(&expected, &actual, &options).unwrap();
    }

    fn sample_expected() -> ExpectedResult {
        ExpectedResult {
            slicer: None,
            columns: Some(ExpectedAxis {
                dimensions: vec!["[Measures]".to_owned()],
                tuples: vec![tuple(&["[Measures].[A]"]), tuple(&["[Measures].[B]"])],
            }),
            rows: Some(ExpectedAxis {
                dimensions: vec!["[Time]".to_owned()],
                tuples: vec![tuple(&["[Time].[1997]"]), tuple(&["[Time].[1998]"])],
            }),
            data: vec![
                ExpectedRow {
                    cells: vec![cell("1.0"), cell("#Missing")],
                },
                ExpectedRow {
                    cells: vec![cell("abc"), cell("2.5")],
                },
            ],
        }
    }

    fn actual_from_expected(expected: &ExpectedResult) -> QueryResult {
        let axes = [&expected.columns, &expected.rows]
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(ordinal, axis)| Axis {
                ordinal: AxisOrdinal::from_number(ordinal),
                positions: axis
                    .tuples
                    .iter()
                    .map(|tuple| Position {
                        members: tuple
                            .members
                            .iter()
                            .enumerate()
                            .map(|(index, name)| Member {
                                unique_name: name.clone(),
                                caption: name.clone(),
                                dimension: axis.dimensions[index].clone(),
                                hierarchy: axis.dimensions[index].clone(),
                                level: "level".to_owned(),
                            })
                            .collect(),
                    })
                    .collect(),
            })
            .collect();
        let cells = expected
            .data
            .iter()
            .flat_map(|row| &row.cells)
            .enumerate()
            .map(|(ordinal, cell)| Cell {
                ordinal,
                value: match &cell.value {
                    CanonicalValue::Null => ScalarValue::Null,
                    CanonicalValue::Number(number) => ScalarValue::Number(*number),
                    CanonicalValue::String(string) => ScalarValue::String(string.clone()),
                },
                formatted_value: format!("display {ordinal}"),
                properties: BTreeMap::new(),
            })
            .collect();
        QueryResult {
            axes,
            slicer: None,
            cells,
        }
    }

    fn tuple(members: &[&str]) -> ExpectedTuple {
        ExpectedTuple {
            members: members.iter().map(|member| (*member).to_owned()).collect(),
        }
    }

    fn cell(text: &str) -> ExpectedCell {
        let value = match text {
            "#Missing" => CanonicalValue::Null,
            "abc" => CanonicalValue::String(text.to_owned()),
            _ => CanonicalValue::Number(Decimal::from_str(text).unwrap()),
        };
        ExpectedCell {
            value,
            formatted_value: text.to_owned(),
        }
    }
}
