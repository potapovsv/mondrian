use super::*;
use crate::{CellKey, SegmentBody};
use mondrian::ScalarValue;

fn cached_value(body: &Arc<dyn SegmentBody>) -> ScalarValue {
    body.value_at(&CellKey::new(Vec::new())).unwrap()
}

#[tokio::test]
async fn memory_cache_hit_miss_remove_and_tear_down() {
    let cache = MemorySegmentCache::default();
    let header = crate::test_support::header("Unit Sales", Some(&["CA"]), &[]);
    assert!(cache.get(&header).await.is_none());
    assert!(cache.is_empty().await);
    assert!(cache.supports_rich_index());

    let body = crate::test_support::body(42);
    assert!(cache.put(header.clone(), Arc::clone(&body)).await);
    assert!(cache.contains(&header).await);
    assert_eq!(cache.len().await, 1);
    let cached = cache.get(&header).await.unwrap();
    assert!(Arc::ptr_eq(&cached, &body));
    assert_eq!(cached_value(&cached), ScalarValue::Integer(42));
    assert_eq!(cache.get_segment_headers().await, vec![header.clone()]);

    assert!(cache.remove(&header).await);
    assert!(!cache.remove(&header).await);
    assert!(cache.get(&header).await.is_none());
    cache.put(header.clone(), body).await;
    cache.tear_down().await;
    assert!(cache.is_empty().await);
}

#[tokio::test]
async fn bounded_cache_evicts_oldest_and_replacement_does_not_evict() {
    let cache = MemorySegmentCache::new(1);
    let first = crate::test_support::header("First", Some(&["CA"]), &[]);
    let second = crate::test_support::header("Second", Some(&["CA"]), &[]);
    cache.put(first.clone(), crate::test_support::body(1)).await;
    cache
        .put(second.clone(), crate::test_support::body(2))
        .await;
    assert_eq!(cache.len().await, 1);
    assert!(cache.get(&first).await.is_none());
    assert_eq!(
        cached_value(&cache.get(&second).await.unwrap()),
        ScalarValue::Integer(2)
    );

    cache
        .put(second.clone(), crate::test_support::body(3))
        .await;
    assert_eq!(cache.len().await, 1);
    assert_eq!(
        cached_value(&cache.get(&second).await.unwrap()),
        ScalarValue::Integer(3)
    );

    let disabled = MemorySegmentCache::new(0);
    assert!(
        !disabled
            .put(first.clone(), crate::test_support::body(1))
            .await
    );
    assert!(disabled.get(&first).await.is_none());
}

#[tokio::test]
async fn flush_removes_intersections_across_compound_predicates_only() {
    let cache = MemorySegmentCache::default();
    let ca = crate::test_support::header("Unit Sales", Some(&["CA", "OR"]), &[]);
    let wa = crate::test_support::header("Unit Sales", Some(&["WA"]), &[]);
    let compound = crate::test_support::header("Unit Sales", Some(&["CA"]), &["x > 0"]);
    let mut other_cube = crate::test_support::header("Unit Sales", Some(&["CA"]), &[]);
    other_cube.key.cube_name = "Other".into();
    for header in [&ca, &wa, &compound, &other_cube] {
        cache
            .put(header.clone(), crate::test_support::body(1))
            .await;
    }

    assert_eq!(
        cache
            .flush(&crate::test_support::region(Some(&["CA"])))
            .await,
        2
    );
    assert!(cache.get(&ca).await.is_none());
    assert!(cache.get(&compound).await.is_none());
    assert!(cache.get(&wa).await.is_some());
    assert!(cache.get(&other_cube).await.is_some());

    assert_eq!(cache.flush(&crate::test_support::region(None)).await, 1);
    assert!(cache.get(&wa).await.is_none());
    assert!(cache.get(&other_cube).await.is_some());
}

#[tokio::test]
async fn no_stale_value_is_visible_after_flush() {
    let cache = MemorySegmentCache::default();
    let header = crate::test_support::header("Unit Sales", Some(&["CA"]), &[]);
    cache
        .put(header.clone(), crate::test_support::body(10))
        .await;
    assert_eq!(cache.flush(&crate::test_support::region(None)).await, 1);
    assert!(cache.get(&header).await.is_none());

    cache
        .put(header.clone(), crate::test_support::body(20))
        .await;
    assert_eq!(
        cached_value(&cache.get(&header).await.unwrap()),
        ScalarValue::Integer(20)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn parallel_readers_and_writers_observe_consistent_entries() {
    let cache = Arc::new(MemorySegmentCache::default());
    let stable = crate::test_support::header("Stable", Some(&["CA"]), &[]);
    cache
        .put(stable.clone(), crate::test_support::body(7))
        .await;
    let mut tasks = Vec::new();

    for worker in 0..4 {
        let cache = Arc::clone(&cache);
        tasks.push(tokio::spawn(async move {
            for item in 0..25 {
                let header = crate::test_support::header(
                    &format!("Unit Sales {worker}-{item}"),
                    Some(&["CA"]),
                    &[],
                );
                // Use the common measure so the final region flush covers every write.
                let mut header = header;
                header.key.measure_name = "Unit Sales".into();
                header.key.cube_name = format!("Cube {worker}-{item}");
                // Distinct cubes retain distinct exact keys without collisions.
                cache
                    .put(header.clone(), crate::test_support::body(item))
                    .await;
                assert!(cache.get(&header).await.is_some());
            }
        }));
    }
    for _ in 0..4 {
        let cache = Arc::clone(&cache);
        let stable = stable.clone();
        tasks.push(tokio::spawn(async move {
            for _ in 0..100 {
                let value = cache.get(&stable).await.expect("stable entry");
                assert_eq!(cached_value(&value), ScalarValue::Integer(7));
                tokio::task::yield_now().await;
            }
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    assert_eq!(cache.len().await, 101);

    let stable_flush = FlushRegion::new(
        "FoodMart",
        stable.key.schema_checksum.clone(),
        "Sales",
        "Stable",
        "sales_fact",
        Vec::new(),
    );
    cache.flush(&stable_flush).await;
    for worker in 0..4 {
        for item in 0..25 {
            let mut header = crate::test_support::header("Unit Sales", Some(&["CA"]), &[]);
            header.key.cube_name = format!("Cube {worker}-{item}");
            cache.remove(&header).await;
        }
    }
    assert!(cache.is_empty().await);
}
