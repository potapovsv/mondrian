use crate::{BatchError, BatchPlan, BatchPlanner, CellBatch, CellRequest, Result};
use async_trait::async_trait;
use mondrian_cache::{Segment, SegmentBody, SegmentCache, SegmentHeader};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
pub struct PinSet {
    segments: Arc<Mutex<HashMap<SegmentHeader, Arc<dyn SegmentBody>>>>,
}

impl PinSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pin(&self, segment: &Segment) {
        self.lock().insert(segment.header().clone(), segment.data());
    }

    pub fn get(&self, header: &SegmentHeader) -> Option<Arc<dyn SegmentBody>> {
        self.lock().get(header).cloned()
    }

    pub fn release(&self, header: &SegmentHeader) -> bool {
        self.lock().remove(header).is_some()
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        self.lock().clear();
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<SegmentHeader, Arc<dyn SegmentBody>>> {
        self.segments.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Clone, Debug)]
pub struct SegmentLoadRequest {
    pub batch: CellBatch,
    pub headers: Vec<SegmentHeader>,
}

impl SegmentLoadRequest {
    pub fn new(batch: CellBatch) -> Self {
        let headers = batch.segment_headers();
        Self { batch, headers }
    }
}

#[async_trait]
pub trait SegmentLoader: Send + Sync {
    async fn load(
        &self,
        request: SegmentLoadRequest,
        cancellation: CancellationToken,
    ) -> Result<Vec<Segment>>;
}

type FlightOutcome = Result<Arc<dyn SegmentBody>>;

struct Flight {
    receiver: watch::Receiver<Option<FlightOutcome>>,
    cancellation: CancellationToken,
    waiters: AtomicUsize,
}

#[derive(Default)]
struct CoordinatorState {
    in_flight: HashMap<SegmentHeader, Arc<Flight>>,
}

#[derive(Default)]
struct CoordinatorInner {
    state: Mutex<CoordinatorState>,
}

#[derive(Clone)]
pub struct BatchCoordinator {
    cache: Arc<dyn SegmentCache>,
    loader: Arc<dyn SegmentLoader>,
    inner: Arc<CoordinatorInner>,
}

impl BatchCoordinator {
    pub fn new(cache: Arc<dyn SegmentCache>, loader: Arc<dyn SegmentLoader>) -> Self {
        Self {
            cache,
            loader,
            inner: Arc::new(CoordinatorInner::default()),
        }
    }

    pub async fn plan_misses(
        &self,
        requests: impl IntoIterator<Item = CellRequest>,
        pins: &PinSet,
    ) -> BatchPlan {
        let mut misses = Vec::new();
        for request in requests {
            if request.is_unsatisfiable() {
                misses.push(request);
                continue;
            }
            let header = request.segment_header();
            if let Some(body) = self.cache.get(&header).await {
                pins.pin(&Segment::new(header, body));
            } else {
                misses.push(request);
            }
        }
        BatchPlanner::new().plan(misses)
    }

    pub async fn load_batch(
        &self,
        batch: CellBatch,
        cancellation: CancellationToken,
    ) -> Result<Vec<Segment>> {
        let request = SegmentLoadRequest::new(batch);
        let segments = tokio::select! {
            _ = cancellation.cancelled() => return Err(BatchError::Canceled),
            result = self.loader.load(request, cancellation.clone()) => result?,
        };
        for segment in &segments {
            self.cache
                .put(segment.header().clone(), segment.data())
                .await;
        }
        Ok(segments)
    }

    pub async fn fetch(
        &self,
        request: CellRequest,
        pins: &PinSet,
        cancellation: CancellationToken,
    ) -> Result<Arc<dyn SegmentBody>> {
        if request.is_unsatisfiable() {
            return Err(BatchError::Unsatisfiable);
        }
        let header = request.segment_header();
        if let Some(body) = self.cache.get(&header).await {
            pins.pin(&Segment::new(header, body.clone()));
            return Ok(body);
        }

        let flight = {
            let mut state = self.lock_state();
            if let Some(flight) = state.in_flight.get(&header) {
                flight.waiters.fetch_add(1, Ordering::AcqRel);
                Arc::clone(flight)
            } else {
                let (sender, receiver) = watch::channel(None);
                let flight = Arc::new(Flight {
                    receiver,
                    cancellation: CancellationToken::new(),
                    waiters: AtomicUsize::new(1),
                });
                state.in_flight.insert(header.clone(), Arc::clone(&flight));
                let coordinator = self.clone();
                let flight_task = Arc::clone(&flight);
                let flight_header = header.clone();
                tokio::spawn(async move {
                    coordinator
                        .run_flight(request, flight_header, Arc::clone(&flight_task), sender)
                        .await;
                    coordinator
                        .lock_state()
                        .in_flight
                        .retain(|_, current| !Arc::ptr_eq(current, &flight_task));
                });
                flight
            }
        };
        let _guard = FlightGuard(Arc::clone(&flight));
        let body = wait_for_flight(&flight, cancellation).await?;
        pins.pin(&Segment::new(header, body.clone()));
        Ok(body)
    }

    pub fn cancel_all(&self) {
        for flight in self.lock_state().in_flight.values() {
            flight.cancellation.cancel();
        }
    }

    pub fn in_flight_len(&self) -> usize {
        self.lock_state().in_flight.len()
    }

    async fn run_flight(
        &self,
        request: CellRequest,
        header: SegmentHeader,
        flight: Arc<Flight>,
        sender: watch::Sender<Option<FlightOutcome>>,
    ) {
        let outcome = match CellBatch::new(request) {
            Ok(batch) => {
                let load_request = SegmentLoadRequest::new(batch);
                let loaded = tokio::select! {
                    _ = flight.cancellation.cancelled() => Err(BatchError::Canceled),
                    result = self.loader.load(load_request, flight.cancellation.clone()) => result,
                };
                match loaded {
                    Ok(segments) => {
                        for segment in &segments {
                            self.cache
                                .put(segment.header().clone(), segment.data())
                                .await;
                        }
                        segments
                            .into_iter()
                            .find(|segment| segment.header() == &header)
                            .map(|segment| segment.data())
                            .ok_or_else(|| BatchError::MissingSegment(format!("{header:?}")))
                    }
                    Err(error) => Err(error),
                }
            }
            Err(error) => Err(error),
        };
        let _ = sender.send(Some(outcome));
    }

    fn lock_state(&self) -> MutexGuard<'_, CoordinatorState> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

struct FlightGuard(Arc<Flight>);

impl Drop for FlightGuard {
    fn drop(&mut self) {
        if self.0.waiters.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.0.cancellation.cancel();
        }
    }
}

async fn wait_for_flight(
    flight: &Flight,
    cancellation: CancellationToken,
) -> Result<Arc<dyn SegmentBody>> {
    let mut receiver = flight.receiver.clone();
    loop {
        if let Some(outcome) = receiver.borrow_and_update().clone() {
            return outcome;
        }
        tokio::select! {
            _ = cancellation.cancelled() => return Err(BatchError::Canceled),
            changed = receiver.changed() => {
                if changed.is_err() {
                    return Err(BatchError::Canceled);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
