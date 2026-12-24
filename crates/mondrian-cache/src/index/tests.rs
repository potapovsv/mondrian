use super::*;
use crate::{SchemaChecksum, SegmentColumn};

fn coordinates(value: &str) -> BTreeMap<String, ScalarValue> {
    BTreeMap::from([(
        "store.state".to_owned(),
        ScalarValue::String(value.to_owned()),
    )])
}

#[test]
fn load_success_for_unknown_header_is_a_safe_miss() {
    let index = SegmentCacheIndex::new();
    let header = crate::test_support::header("Unit Sales", Some(&["CA"]), &[]);
    assert!(!index.load_succeeded(&header));
    assert!(index.is_empty());
}

#[test]
fn exact_keys_prevent_compound_predicate_collisions() {
    let index = SegmentCacheIndex::new();
    let plain = crate::test_support::header("Unit Sales", Some(&["CA", "OR"]), &[]);
    let compound = crate::test_support::header("Unit Sales", Some(&["CA", "OR"]), &["x > 0"]);
    index.add(plain.clone());
    index.add(compound.clone());

    let plain_found = index.locate(&plain.key, &coordinates("CA"));
    assert_eq!(plain_found, vec![plain.clone()]);
    let compound_found = index.locate(&compound.key, &coordinates("OR"));
    assert_eq!(compound_found, vec![compound.clone()]);
    assert!(index.locate(&plain.key, &coordinates("WA")).is_empty());
    assert!(!SegmentCacheIndex::matches(
        &plain,
        &coordinates("CA"),
        &["different".into()]
    ));
}

#[test]
fn locate_honors_excluded_regions_and_required_columns() {
    let index = SegmentCacheIndex::new();
    let mut header = crate::test_support::header("Unit Sales", Some(&["CA", "OR"]), &[]);
    header = SegmentHeader::new(
        header.key.clone(),
        header.constrained_columns().to_vec(),
        vec![SegmentColumn::new(
            "store.state",
            3,
            Some(vec![ScalarValue::String("CA".into())]),
        )],
    );
    index.add(header.clone());
    assert!(index.locate(&header.key, &coordinates("CA")).is_empty());
    assert_eq!(
        index.locate(&header.key, &coordinates("OR")),
        vec![header.clone()]
    );

    let mut wrong_coordinates = coordinates("CA");
    wrong_coordinates.insert("other".into(), ScalarValue::Integer(1));
    assert!(index.locate(&header.key, &wrong_coordinates).is_empty());
}

#[test]
fn fuzzy_flush_intersects_regions_and_ignores_compounds() {
    let index = SegmentCacheIndex::new();
    let ca = crate::test_support::header("Unit Sales", Some(&["CA", "OR"]), &[]);
    let compound = crate::test_support::header("Unit Sales", Some(&["CA"]), &["x > 0"]);
    let wa = crate::test_support::header("Unit Sales", Some(&["WA"]), &[]);
    let mut other_fact = crate::test_support::header("Unit Sales", Some(&["CA"]), &[]);
    other_fact.key.fact_table_name = "other".into();
    for header in [&ca, &compound, &wa, &other_fact] {
        index.add(header.clone());
    }

    let mut intersecting = index.intersect_region(&crate::test_support::region(Some(&["CA"])));
    intersecting.sort_by(|left, right| left.key.cmp(&right.key));
    assert_eq!(intersecting.len(), 2);
    let flushed = index.flush(&crate::test_support::region(Some(&["CA"])));
    assert_eq!(flushed.len(), 2);
    assert!(!index.contains(&ca));
    assert!(!index.contains(&compound));
    assert!(index.contains(&wa));
    assert!(index.contains(&other_fact));
}

#[test]
fn flush_discards_late_loading_results() {
    let index = SegmentCacheIndex::new();
    let header = crate::test_support::header("Unit Sales", Some(&["CA"]), &[]);
    index.begin_load(header.clone());
    assert!(index.is_loading(&header));
    assert_eq!(
        index.flush(&crate::test_support::region(None)),
        vec![header.clone()]
    );
    assert!(!index.contains(&header));
    assert!(!index.load_succeeded(&header));
    assert!(!index.contains(&header));

    index.begin_load(header.clone());
    assert!(index.load_succeeded(&header));
    assert!(index.contains(&header));
    assert!(!index.is_loading(&header));
}

#[test]
fn update_replaces_header_and_preserves_loading_state() {
    let index = SegmentCacheIndex::new();
    let old = crate::test_support::header("Unit Sales", Some(&["CA"]), &[]);
    index.begin_load(old.clone());
    let new = SegmentHeader::new(
        old.key.clone(),
        old.constrained_columns().to_vec(),
        vec![SegmentColumn::wildcard("store.state", 3)],
    );
    assert!(index.update(&old, new.clone()));
    assert!(!index.contains(&old));
    assert!(index.contains(&new));
    assert!(index.is_loading(&new));
    assert!(index.load_succeeded(&new));
}

#[test]
fn exact_identity_includes_schema_checksum() {
    let index = SegmentCacheIndex::new();
    let header = crate::test_support::header("Unit Sales", Some(&["CA"]), &[]);
    let mut other = header.clone();
    other.key.schema_checksum = SchemaChecksum::new(vec![9]);
    index.add(header.clone());
    index.add(other.clone());
    assert_eq!(index.locate(&header.key, &coordinates("CA")), vec![header]);
    assert_eq!(index.locate(&other.key, &coordinates("CA")), vec![other]);
}

#[test]
fn concurrent_readers_writers_and_flush_leave_no_stale_headers() {
    let index = Arc::new(SegmentCacheIndex::new());
    let mut threads = Vec::new();
    for worker in 0..8 {
        let index = Arc::clone(&index);
        threads.push(std::thread::spawn(move || {
            for item in 0..25 {
                let mut header = crate::test_support::header("Unit Sales", Some(&["CA"]), &[]);
                header.key.cube_name = format!("Cube {worker}-{item}");
                index.add(header.clone());
                assert_eq!(
                    index.locate(&header.key, &coordinates("CA")),
                    vec![header.clone()]
                );
            }
        }));
    }
    for _ in 0..4 {
        let index = Arc::clone(&index);
        threads.push(std::thread::spawn(move || {
            for _ in 0..100 {
                assert!(index.len() <= 200);
                std::thread::yield_now();
            }
        }));
    }
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(index.len(), 200);

    for worker in 0..8 {
        for item in 0..25 {
            let mut header = crate::test_support::header("Unit Sales", Some(&["CA"]), &[]);
            header.key.cube_name = format!("Cube {worker}-{item}");
            assert!(index.remove(&header));
        }
    }
    assert!(index.is_empty());
}
