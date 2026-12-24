use super::*;
use crate::test_support::{body, request};
use async_trait::async_trait;
use mondrian::ScalarValue;
use mondrian_cache::MemorySegmentCache;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

struct TestLoader {
    calls: AtomicUsize,
    pending: AtomicBool,
    started: tokio::sync::Notify,
}

impl TestLoader {
    fn new(pending: bool) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            pending: AtomicBool::new(pending),
            started: tokio::sync::Notify::new(),
        }
    }
}

#[async_trait]
impl SegmentLoader for TestLoader {
    async fn load(
        &self,
        request: SegmentLoadRequest,
        _cancellation: CancellationToken,
    ) -> Result<Vec<Segment>> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        self.started.notify_one();
        if self.pending.load(Ordering::Acquire) {
            std::future::pending::<()>().await;
        } else {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(request
            .headers
            .into_iter()
            .enumerate()
            .map(|(index, header)| Segment::new(header, body(index as i32 + 1)))
            .collect())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_same_request_performs_one_load_and_pins_result() {
    let cache = Arc::new(MemorySegmentCache::default());
    let loader = Arc::new(TestLoader::new(false));
    let coordinator = Arc::new(BatchCoordinator::new(cache, loader.clone()));
    let request = request("year", 1, vec![ScalarValue::Integer(1997)]);
    let mut tasks = Vec::new();
    for _ in 0..16 {
        let coordinator = Arc::clone(&coordinator);
        let request = request.clone();
        tasks.push(tokio::spawn(async move {
            let pins = PinSet::new();
            let body = coordinator
                .fetch(request, &pins, CancellationToken::new())
                .await
                .unwrap();
            assert_eq!(pins.len(), 1);
            body
        }));
    }
    let mut bodies = Vec::new();
    for task in tasks {
        bodies.push(task.await.unwrap());
    }
    assert_eq!(loader.calls.load(Ordering::Acquire), 1);
    for body in &bodies[1..] {
        assert!(Arc::ptr_eq(&bodies[0], body));
    }

    let pins = PinSet::new();
    coordinator
        .fetch(request, &pins, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(loader.calls.load(Ordering::Acquire), 1);
    assert_eq!(pins.len(), 1);
}

#[tokio::test]
async fn cancellation_cancels_loader_and_allows_later_retry() {
    let cache = Arc::new(MemorySegmentCache::default());
    let loader = Arc::new(TestLoader::new(true));
    let coordinator = Arc::new(BatchCoordinator::new(cache, loader.clone()));
    let request = request("year", 1, vec![ScalarValue::Integer(1997)]);
    let cancellation = CancellationToken::new();
    let task = {
        let coordinator = Arc::clone(&coordinator);
        let request = request.clone();
        let cancellation = cancellation.clone();
        tokio::spawn(async move {
            coordinator
                .fetch(request, &PinSet::new(), cancellation)
                .await
        })
    };
    loader.started.notified().await;
    cancellation.cancel();
    assert!(matches!(task.await.unwrap(), Err(BatchError::Canceled)));
    for _ in 0..20 {
        if coordinator.in_flight_len() == 0 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(coordinator.in_flight_len(), 0);

    loader.pending.store(false, Ordering::Release);
    let body = coordinator
        .fetch(request, &PinSet::new(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(body.size(), 1);
    assert_eq!(loader.calls.load(Ordering::Acquire), 2);
}

#[tokio::test]
async fn cache_misses_become_batches_and_loaded_segments_are_cached() {
    let cache = Arc::new(MemorySegmentCache::default());
    let loader = Arc::new(TestLoader::new(false));
    let coordinator = BatchCoordinator::new(cache.clone(), loader);
    let first = request("year", 1, vec![ScalarValue::Integer(1997)]);
    let second = request("year", 1, vec![ScalarValue::Integer(1998)]);
    let pins = PinSet::new();
    let plan = coordinator
        .plan_misses(vec![first.clone(), second], &pins)
        .await;
    assert_eq!(plan.batches.len(), 1);
    assert_eq!(plan.batches[0].cell_request_count(), 2);

    let segments = coordinator
        .load_batch(plan.batches[0].clone(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(segments.len(), 1);
    let loaded_header = segments[0].header().clone();
    assert!(cache.get(&loaded_header).await.is_some());
    let merged_request = crate::test_support::request(
        "year",
        1,
        vec![ScalarValue::Integer(1997), ScalarValue::Integer(1998)],
    );
    let plan = coordinator.plan_misses(vec![merged_request], &pins).await;
    assert!(plan.batches.is_empty());
    assert_eq!(pins.len(), 1);
}

#[tokio::test]
async fn unsatisfiable_request_never_calls_loader() {
    let cache = Arc::new(MemorySegmentCache::default());
    let loader = Arc::new(TestLoader::new(false));
    let coordinator = BatchCoordinator::new(cache, loader.clone());
    let mut request = request("year", 1, vec![ScalarValue::Integer(1997)]);
    request.add_constrained_column(crate::test_support::column(
        1,
        "year",
        Some(vec![ScalarValue::Integer(1998)]),
    ));
    assert!(matches!(
        coordinator
            .fetch(request, &PinSet::new(), CancellationToken::new())
            .await,
        Err(BatchError::Unsatisfiable)
    ));
    assert_eq!(loader.calls.load(Ordering::Acquire), 0);
}
