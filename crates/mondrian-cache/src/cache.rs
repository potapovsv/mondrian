use crate::{SchemaChecksum, SegmentBody, SegmentColumn, SegmentHeader};
use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct FlushRegion {
    pub schema_name: String,
    pub schema_checksum: SchemaChecksum,
    pub cube_name: String,
    pub measure_name: String,
    pub fact_table_name: String,
    pub columns: Vec<SegmentColumn>,
}

impl FlushRegion {
    pub fn new(
        schema_name: impl Into<String>,
        schema_checksum: SchemaChecksum,
        cube_name: impl Into<String>,
        measure_name: impl Into<String>,
        fact_table_name: impl Into<String>,
        columns: Vec<SegmentColumn>,
    ) -> Self {
        Self {
            schema_name: schema_name.into(),
            schema_checksum,
            cube_name: cube_name.into(),
            measure_name: measure_name.into(),
            fact_table_name: fact_table_name.into(),
            columns,
        }
    }

    pub fn intersects(&self, header: &SegmentHeader) -> bool {
        if header.key.schema_name != self.schema_name
            || header.key.schema_checksum != self.schema_checksum
            || header.key.cube_name != self.cube_name
            || header.key.measure_name != self.measure_name
            || header.key.fact_table_name != self.fact_table_name
        {
            return false;
        }
        if self.columns.is_empty() {
            return true;
        }
        for region_column in &self.columns {
            let Some(header_column) = header.constrained_column(region_column.column_expression())
            else {
                return true;
            };
            if header_column.intersects(region_column) {
                return true;
            }
        }
        false
    }
}

#[async_trait]
pub trait SegmentCache: Send + Sync {
    async fn get(&self, header: &SegmentHeader) -> Option<Arc<dyn SegmentBody>>;
    async fn put(&self, header: SegmentHeader, body: Arc<dyn SegmentBody>) -> bool;
    async fn remove(&self, header: &SegmentHeader) -> bool;
    async fn flush(&self, region: &FlushRegion) -> usize;
    async fn get_segment_headers(&self) -> Vec<SegmentHeader>;
    async fn tear_down(&self);

    fn supports_rich_index(&self) -> bool {
        true
    }
}

#[derive(Debug)]
struct CacheEntry {
    body: Arc<dyn SegmentBody>,
    sequence: u64,
}

#[derive(Debug, Default)]
struct CacheState {
    entries: HashMap<SegmentHeader, CacheEntry>,
    next_sequence: u64,
}

#[derive(Clone, Debug)]
pub struct MemorySegmentCache {
    state: Arc<RwLock<CacheState>>,
    capacity: usize,
}

impl MemorySegmentCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            state: Arc::new(RwLock::new(CacheState::default())),
            capacity,
        }
    }

    pub fn unbounded() -> Self {
        Self::new(usize::MAX)
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub async fn contains(&self, header: &SegmentHeader) -> bool {
        self.state.read().await.entries.contains_key(header)
    }

    pub async fn len(&self) -> usize {
        self.state.read().await.entries.len()
    }

    pub async fn is_empty(&self) -> bool {
        self.len().await == 0
    }

    fn evict_expired_capacity(state: &mut CacheState, capacity: usize, replacing: bool) {
        let target = if replacing {
            capacity
        } else {
            capacity.saturating_sub(1)
        };
        while state.entries.len() > target {
            let oldest = state
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.sequence)
                .map(|(header, _)| header.clone());
            if let Some(header) = oldest {
                state.entries.remove(&header);
            } else {
                break;
            }
        }
    }
}

impl Default for MemorySegmentCache {
    fn default() -> Self {
        Self::unbounded()
    }
}

#[async_trait]
impl SegmentCache for MemorySegmentCache {
    async fn get(&self, header: &SegmentHeader) -> Option<Arc<dyn SegmentBody>> {
        self.state
            .read()
            .await
            .entries
            .get(header)
            .map(|entry| Arc::clone(&entry.body))
    }

    async fn put(&self, header: SegmentHeader, body: Arc<dyn SegmentBody>) -> bool {
        if self.capacity == 0 {
            return false;
        }
        let mut state = self.state.write().await;
        let replacing = state.entries.contains_key(&header);
        Self::evict_expired_capacity(&mut state, self.capacity, replacing);
        let sequence = state.next_sequence;
        state.next_sequence = state.next_sequence.wrapping_add(1);
        state.entries.insert(header, CacheEntry { body, sequence });
        true
    }

    async fn remove(&self, header: &SegmentHeader) -> bool {
        self.state.write().await.entries.remove(header).is_some()
    }

    async fn flush(&self, region: &FlushRegion) -> usize {
        let mut state = self.state.write().await;
        let previous_len = state.entries.len();
        state.entries.retain(|header, _| !region.intersects(header));
        previous_len - state.entries.len()
    }

    async fn get_segment_headers(&self) -> Vec<SegmentHeader> {
        self.state.read().await.entries.keys().cloned().collect()
    }

    async fn tear_down(&self) {
        self.state.write().await.entries.clear();
    }
}

#[cfg(test)]
mod tests;
