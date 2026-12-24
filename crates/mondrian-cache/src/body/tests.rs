use super::*;

fn int(value: i64) -> ScalarValue {
    ScalarValue::Integer(value)
}

fn number(value: &str) -> ScalarValue {
    ScalarValue::Number(value.parse().unwrap())
}

fn axes(has_null: bool) -> Vec<SegmentAxis> {
    vec![
        SegmentAxis::new(vec![int(1), int(2)], false),
        SegmentAxis::new(vec![int(3)], has_null),
    ]
}

#[test]
fn dense_int_values_nulls_and_sizes_match_java() {
    let body = DenseIntSegmentBody::from_options(vec![Some(1), None, Some(2)], Vec::new()).unwrap();
    assert_eq!(body.get_value(0).unwrap(), int(1));
    assert_eq!(body.get_value(1).unwrap(), ScalarValue::Null);
    assert_eq!(body.get_value(2).unwrap(), int(2));
    assert_eq!(body.size(), 3);
    assert_eq!(body.effective_size(), 2);
    assert_eq!(body.value_map().len(), 2);

    let only_nulls = DenseIntSegmentBody::from_options(vec![None, None], Vec::new()).unwrap();
    assert_eq!(only_nulls.size(), 2);
    assert_eq!(only_nulls.effective_size(), 0);
    assert!(only_nulls.value_map().is_empty());
}

#[test]
fn dense_double_values_nulls_and_sizes_match_java() {
    let body = DenseDoubleSegmentBody::from_options(vec![Some(1.5), None, Some(2.25)], Vec::new())
        .unwrap();
    assert_eq!(body.get_value(0).unwrap(), number("1.5"));
    assert_eq!(body.get_value(1).unwrap(), ScalarValue::Null);
    assert_eq!(body.get_value(2).unwrap(), number("2.25"));
    assert_eq!(body.size(), 3);
    assert_eq!(body.effective_size(), 2);
    assert!(DenseDoubleSegmentBody::from_options(vec![Some(f64::NAN)], Vec::new()).is_err());
}

#[test]
fn dense_value_map_uses_row_major_coordinates_and_skips_null_cells() {
    let body =
        DenseIntSegmentBody::from_options(vec![Some(10), None, Some(30), Some(40)], axes(true))
            .unwrap();
    let map = body.value_map();
    assert_eq!(map.len(), 3);
    assert_eq!(map[&CellKey::new(vec![0, 0])], int(10));
    assert_eq!(map[&CellKey::new(vec![1, 0])], int(30));
    assert_eq!(map[&CellKey::new(vec![1, 1])], int(40));
    assert_eq!(
        body.value_at(&CellKey::new(vec![0, 1])).unwrap(),
        ScalarValue::Null
    );
}

#[test]
fn dense_bodies_validate_shapes_null_placeholders_and_ranges() {
    assert!(matches!(
        DenseIntSegmentBody::new(vec![1], vec![false, false], Vec::new()),
        Err(CacheError::NullBitmapLength { .. })
    ));
    assert!(matches!(
        DenseIntSegmentBody::new(vec![1], vec![true], Vec::new()),
        Err(CacheError::NullValueNotZero { index: 0 })
    ));
    assert!(matches!(
        DenseIntSegmentBody::new(vec![1], vec![false], axes(false)),
        Err(CacheError::AxisSizeMismatch { .. })
    ));

    let body = DenseIntSegmentBody::from_options(vec![Some(1), Some(2)], axes(false)).unwrap();
    assert_eq!(body.value_at(&CellKey::new(vec![1, 0])).unwrap(), int(2));
    assert!(matches!(
        body.value_at(&CellKey::new(vec![0])),
        Err(CacheError::CoordinateRank { .. })
    ));
    assert!(matches!(
        body.value_at(&CellKey::new(vec![2, 0])),
        Err(CacheError::CoordinateOutOfRange { axis: 0, .. })
    ));
    assert!(matches!(
        body.get_value(2),
        Err(CacheError::OffsetOutOfRange { .. })
    ));
}

#[test]
fn sparse_body_distinguishes_missing_cells_and_checks_coordinates() {
    let mut values = BTreeMap::new();
    values.insert(CellKey::new(vec![0, 0]), int(10));
    values.insert(CellKey::new(vec![1, 0]), ScalarValue::Null);
    let body = SparseSegmentBody::new(values, axes(false)).unwrap();
    assert_eq!(body.value_at(&CellKey::new(vec![0, 0])).unwrap(), int(10));
    assert_eq!(
        body.get(&CellKey::new(vec![1, 0])).unwrap(),
        Some(ScalarValue::Null)
    );
    assert_eq!(
        body.get(&CellKey::new(vec![0, 1])),
        Err(CacheError::CoordinateOutOfRange {
            axis: 1,
            ordinal: 1,
            axis_len: 1,
        })
    );
    assert_eq!(body.size(), 2);
    assert_eq!(body.effective_size(), 1);
    assert!(matches!(
        SparseSegmentBody::new(
            BTreeMap::from([(CellKey::new(vec![2, 0]), int(1))]),
            axes(false),
        ),
        Err(CacheError::CoordinateOutOfRange { .. })
    ));
}

#[test]
fn cell_key_offsets_are_checked_and_reversible() {
    let lengths = [2, 5, 10];
    let key = CellKey::new(vec![1, 3, 4]);
    assert_eq!(key.offset(&lengths).unwrap(), 84);
    assert_eq!(CellKey::from_offset(84, &lengths).unwrap(), key);
    assert!(CellKey::from_offset(100, &lengths).is_err());
    assert_eq!(CellKey::new(Vec::new()).offset(&[]).unwrap(), 0);
}

#[test]
fn segment_axis_canonicalizes_values_and_handles_null_ordinals() {
    let axis = SegmentAxis::new(vec![int(2), int(1), int(2), ScalarValue::Null], true);
    assert_eq!(axis.values(), &[int(1), int(2)]);
    assert_eq!(axis.len(), 3);
    assert_eq!(axis.offset_of(&int(2)), Some(1));
    assert_eq!(axis.offset_of(&ScalarValue::Null), Some(2));
    assert!(axis.would_contain(&int(999)));

    let constrained = axis.with_constraint(&SegmentColumn::new("x", 2, Some(vec![int(1), int(2)])));
    assert!(!constrained.would_contain(&int(999)));
}
