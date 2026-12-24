use super::*;

fn string(value: &str) -> ScalarValue {
    ScalarValue::String(value.to_owned())
}

#[test]
fn segment_column_canonicalizes_merges_and_checks_expressions() {
    let left = SegmentColumn::new(
        "state",
        4,
        Some(vec![string("OR"), string("CA"), string("CA")]),
    );
    assert_eq!(left.values().unwrap(), &[string("CA"), string("OR")]);
    let right = SegmentColumn::new("state", 99, Some(vec![string("WA")]));
    let merged = left.merge(&right).unwrap();
    assert_eq!(
        merged.values().unwrap(),
        &[string("CA"), string("OR"), string("WA")]
    );
    assert_eq!(merged.value_count(), 4);
    assert!(merged.intersects(&right));
    assert!(!left.intersects(&right));

    let wildcard = SegmentColumn::wildcard("state", 4);
    assert!(wildcard.merge(&left).unwrap().is_wildcard());
    assert!(wildcard.contains(&string("anything")));
    assert!(matches!(
        left.merge(&SegmentColumn::wildcard("other", 4)),
        Err(CacheError::ColumnMismatch { .. })
    ));
}

#[test]
fn wildcard_column_equality_still_includes_its_expression() {
    assert_ne!(
        SegmentColumn::wildcard("a", -1),
        SegmentColumn::wildcard("b", -1)
    );
}

#[test]
fn header_keys_are_order_independent_but_include_all_identity_fields() {
    let first = crate::test_support::header("Unit Sales", Some(&["CA"]), &[]);
    let second = SegmentHeader::new(
        first.key.clone(),
        first.constrained_columns().to_vec(),
        Vec::new(),
    );
    assert_eq!(first, second);

    let different_value_count = SegmentHeader::new(
        first.key.clone(),
        vec![SegmentColumn::new(
            "store.state",
            99,
            Some(vec![string("CA")]),
        )],
        Vec::new(),
    );
    assert_eq!(first, different_value_count);

    let compounds = crate::test_support::header("Unit Sales", Some(&["CA"]), &["x > 1"]);
    assert_ne!(first, compounds);
    let mut different_checksum = first.clone();
    different_checksum.key.schema_checksum = SchemaChecksum::new(vec![9]);
    assert_ne!(first, different_checksum);
    let mut different_fact = first.clone();
    different_fact.key.fact_table_name = "other_fact".into();
    assert_ne!(first, different_fact);
    let mut different_bitkey = first.clone();
    different_bitkey.key.constrained_columns_bit_key = ColumnBitKey::from_ordinals([9]);
    assert_ne!(first, different_bitkey);
}

#[test]
fn overrides_and_exclusions_follow_header_flush_semantics() {
    let header = SegmentHeader::new(
        crate::test_support::key("Unit Sales", &["compound"]),
        vec![SegmentColumn::new(
            "state",
            4,
            Some(vec![string("CA"), string("OR")]),
        )],
        Vec::new(),
    );
    let flush = SegmentColumn::new("state", 4, Some(vec![string("CA")]));
    assert!(header.can_constrain(std::slice::from_ref(&flush)));
    let constrained = header.constrain(std::slice::from_ref(&flush)).unwrap();
    assert_eq!(constrained.excluded_regions(), std::slice::from_ref(&flush));
    assert!(
        constrained.can_constrain(&[SegmentColumn::new("state", 4, Some(vec![string("OR")]),)])
    );

    let overridden = constrained.with_overrides(&[SegmentColumn::wildcard("state", 4)]);
    assert!(
        overridden
            .constrained_column("state")
            .unwrap()
            .is_wildcard()
    );
    assert!(overridden.key.compound_predicates.is_empty());
    assert!(overridden.excluded_regions().is_empty());

    assert!(!header.can_constrain(&[SegmentColumn::new(
        "state",
        4,
        Some(vec![string("CA"), string("OR")]),
    )]));
    assert!(!header.can_constrain(&[SegmentColumn::wildcard("state", 4)]));
    assert!(!header.can_constrain(&[SegmentColumn::wildcard("other", 4)]));
}

#[test]
fn bit_keys_cover_word_boundaries_and_supersets() {
    let key = ColumnBitKey::from_ordinals([0, 63, 64, 130]);
    assert_eq!(key.len(), 4);
    assert!(key.contains(0));
    assert!(key.contains(63));
    assert!(key.contains(64));
    assert!(key.contains(130));
    assert!(!key.contains(65));
    assert!(key.is_superset_of(&ColumnBitKey::from_ordinals([63, 64])));
    assert!(!ColumnBitKey::from_ordinals([63]).is_superset_of(&key));
}
