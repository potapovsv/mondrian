use super::*;
use crate::{DenseIntSegmentBody, SegmentAxis, SegmentColumn};

fn string(value: &str) -> ScalarValue {
    ScalarValue::String(value.to_owned())
}

fn segment(excluded: Vec<SegmentColumn>) -> (Segment, Arc<dyn SegmentBody>) {
    let state = SegmentColumn::new("state", 3, Some(vec![string("CA"), string("OR")]));
    let year = SegmentColumn::wildcard("year", -1);
    let header = SegmentHeader::new(
        crate::test_support::key("Unit Sales", &[]),
        vec![state.clone(), year.clone()],
        excluded,
    );
    let axes = vec![
        SegmentAxis::new(vec![string("CA"), string("OR")], false).with_constraint(&state),
        SegmentAxis::new(vec![ScalarValue::Integer(1997)], false).with_constraint(&year),
    ];
    let data: Arc<dyn SegmentBody> =
        Arc::new(DenseIntSegmentBody::new(vec![10, 20], vec![false, false], axes).unwrap());
    (Segment::new(header, Arc::clone(&data)), data)
}

#[test]
fn segment_shares_immutable_header_and_data() {
    let (segment, data) = segment(Vec::new());
    assert!(Arc::ptr_eq(&segment.data(), &data));
    let cloned = segment.clone();
    assert!(Arc::ptr_eq(&segment.data(), &cloned.data()));
    assert!(Arc::ptr_eq(
        &segment.shared_header(),
        &cloned.shared_header()
    ));
    assert_eq!(
        segment.cell_value(&CellKey::new(vec![1, 0])).unwrap(),
        ScalarValue::Integer(20)
    );
}

#[test]
fn key_lookup_distinguishes_values_nulls_and_outside_segment() {
    let (segment, _) = segment(Vec::new());
    assert_eq!(
        segment
            .value_for_keys(&[string("CA"), ScalarValue::Integer(1997)])
            .unwrap(),
        Some(ScalarValue::Integer(10))
    );
    assert_eq!(
        segment
            .value_for_keys(&[string("OR"), ScalarValue::Integer(1997)])
            .unwrap(),
        Some(ScalarValue::Integer(20))
    );
    assert_eq!(
        segment
            .value_for_keys(&[string("WA"), ScalarValue::Integer(1997)])
            .unwrap(),
        None
    );
    assert_eq!(
        segment
            .value_for_keys(&[string("CA"), ScalarValue::Integer(1998)])
            .unwrap(),
        Some(ScalarValue::Null)
    );
    assert!(segment.value_for_keys(&[string("CA")]).is_err());
}

#[test]
fn excluded_regions_are_not_returned_as_cached_values() {
    let excluded = SegmentColumn::new("state", 3, Some(vec![string("CA")]));
    let (segment, _) = segment(vec![excluded]);
    assert_eq!(
        segment
            .value_for_keys(&[string("CA"), ScalarValue::Integer(1997)])
            .unwrap(),
        None
    );
    assert_eq!(
        segment
            .value_for_keys(&[string("OR"), ScalarValue::Integer(1997)])
            .unwrap(),
        Some(ScalarValue::Integer(20))
    );
}
