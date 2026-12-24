use super::*;
use crate::test_support::{column, context, measure, request};
use mondrian::ScalarValue;
use mondrian_cache::SegmentColumn;

#[test]
fn contradictory_constraints_make_request_unsatisfiable() {
    let mut request = CellRequest::new(measure("Unit Sales", 100), context());
    request.add_constrained_column(RequestColumn::new(
        1,
        SegmentColumn::new("year", 2, Some(vec![ScalarValue::Integer(1997)])),
        "year",
    ));
    request.add_constrained_column(RequestColumn::new(
        1,
        SegmentColumn::new("year", 2, Some(vec![ScalarValue::Integer(1998)])),
        "year",
    ));
    assert!(request.is_unsatisfiable());
    assert!(matches!(
        CellBatch::new(request),
        Err(BatchError::Unsatisfiable)
    ));
}

#[test]
fn wildcard_can_be_refined_but_different_values_cannot() {
    let mut request = CellRequest::new(measure("Unit Sales", 100), context());
    request.add_constrained_column(RequestColumn::new(
        1,
        SegmentColumn::wildcard("year", 2),
        "year",
    ));
    request.add_constrained_column(RequestColumn::new(
        1,
        SegmentColumn::new("year", 2, Some(vec![ScalarValue::Null])),
        "year",
    ));
    assert!(!request.is_unsatisfiable());
    assert_eq!(
        request.columns()[0].column.values().unwrap(),
        &[ScalarValue::Null]
    );
    request.add_constrained_column(RequestColumn::new(
        1,
        SegmentColumn::new("year", 2, Some(vec![ScalarValue::Integer(1997)])),
        "year",
    ));
    assert!(request.is_unsatisfiable());
}

#[test]
fn compatible_requests_coalesce_values_measures_and_duplicates() {
    let first = request("year", 1, vec![ScalarValue::Integer(1997)]);
    let second = request("year", 1, vec![ScalarValue::Integer(1998)]);
    let mut batch = CellBatch::new(first.clone()).unwrap();
    assert!(batch.try_add(second));
    assert!(batch.try_add(first));
    assert_eq!(batch.cell_request_count(), 2);
    assert_eq!(batch.columns[0].column.values().unwrap().len(), 2);

    let mut other_measure = request("year", 1, vec![ScalarValue::Integer(1998)]);
    other_measure.measure = Measure::new("Store Sales", 101, "store_sales", MeasureAggregator::Sum);
    assert!(batch.try_add(other_measure));
    assert_eq!(batch.measures.len(), 2);
    assert_eq!(batch.segment_headers().len(), 2);
}

#[test]
fn incompatible_grain_compounds_and_distinct_measures_do_not_merge() {
    let first = request("year", 1, vec![ScalarValue::Integer(1997)]);
    let mut batch = CellBatch::new(first.clone()).unwrap();
    let mut different_grain = request("year", 1, vec![ScalarValue::Integer(1997)]);
    different_grain.add_constrained_column(column(
        2,
        "gender",
        Some(vec![ScalarValue::String("F".into())]),
    ));
    assert!(!batch.try_add(different_grain));

    let mut different_compound = first.clone();
    different_compound.add_compound_predicate(ColumnBitKey::from_ordinals([1]), "x > 0");
    assert!(!batch.try_add(different_compound));

    let mut distinct = first;
    distinct.measure.aggregator = MeasureAggregator::DistinctCount;
    assert!(!batch.try_add(distinct));
}
