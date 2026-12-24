use super::*;
use crate::test_support::{column, compound, request};
use crate::{CellBatch, MeasureAggregator};
use mondrian::ScalarValue;

#[test]
fn planner_is_deterministic_and_separates_unsatisfiable_requests() {
    let first = request("year", 1, vec![ScalarValue::Integer(1997)]);
    let second = request("year", 1, vec![ScalarValue::Integer(1998)]);
    let other = request("gender", 2, vec![ScalarValue::String("F".into())]);
    let mut unsatisfiable = first.clone();
    unsatisfiable.add_constrained_column(column(1, "year", Some(vec![ScalarValue::Integer(1999)])));

    let forward = BatchPlanner::new().plan(vec![
        first.clone(),
        other.clone(),
        unsatisfiable.clone(),
        second.clone(),
    ]);
    let reverse = BatchPlanner::new().plan(vec![second, unsatisfiable, other, first]);
    assert_eq!(forward, reverse);
    assert_eq!(forward.batches.len(), 2);
    assert_eq!(forward.unsatisfiable.len(), 1);
    let mut request_counts = forward
        .batches
        .iter()
        .map(CellBatch::cell_request_count)
        .collect::<Vec<_>>();
    request_counts.sort_unstable();
    assert_eq!(request_counts, vec![1, 2]);
}

#[test]
fn detailed_batch_subsumes_only_safe_wildcard_or_all_values_summaries() {
    let summary = CellBatch::new(request("year", 1, vec![ScalarValue::Integer(1997)])).unwrap();
    let mut detailed_request = request("year", 1, vec![ScalarValue::Integer(1997)]);
    detailed_request.add_constrained_column(column(2, "gender", None));
    let detailed = CellBatch::new(detailed_request.clone()).unwrap();
    assert!(detailed.can_subsume(&summary));
    assert!(!summary.can_subsume(&detailed));

    let mut constrained = detailed;
    constrained.columns[1].column = mondrian_cache::SegmentColumn::new(
        "gender",
        2,
        Some(vec![ScalarValue::String("F".into())]),
    );
    constrained.columns[1].cardinality = Some(2);
    assert!(!constrained.can_subsume(&summary));
    constrained.columns[1].cardinality = Some(1);
    assert!(constrained.can_subsume(&summary));

    let mut different_compound = summary.clone();
    let mut request = different_compound.requests[0].clone();
    compound(&mut request, "x > 0");
    different_compound = CellBatch::new(request).unwrap();
    assert!(!detailed_request_batch().can_subsume(&different_compound));
}

fn detailed_request_batch() -> CellBatch {
    let mut request = request("year", 1, vec![ScalarValue::Integer(1997)]);
    request.add_constrained_column(column(2, "gender", None));
    CellBatch::new(request).unwrap()
}

#[test]
fn composite_grouping_uses_most_detailed_batch_and_separates_distinct() {
    let summary = CellBatch::new(request("year", 1, vec![ScalarValue::Integer(1997)])).unwrap();
    let detailed = detailed_request_batch();
    let mut distinct_request = request("year", 1, vec![ScalarValue::Integer(1997)]);
    distinct_request.measure.aggregator = MeasureAggregator::DistinctCount;
    let distinct = CellBatch::new(distinct_request).unwrap();
    let composites = CompositeBatch::group(&[summary, detailed.clone(), distinct]);
    assert_eq!(composites.len(), 2);
    let grouped = composites
        .iter()
        .find(|composite| composite.detailed == detailed)
        .unwrap();
    assert_eq!(grouped.summaries.len(), 1);
}
