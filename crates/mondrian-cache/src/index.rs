use crate::{FlushRegion, SchemaChecksum, SegmentHeader, SegmentKey};
use mondrian::ScalarValue;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct FactKey {
    schema_name: String,
    schema_checksum: SchemaChecksum,
    cube_name: String,
    fact_table_name: String,
    measure_name: String,
}

impl FactKey {
    fn from_key(key: &SegmentKey) -> Self {
        Self {
            schema_name: key.schema_name.clone(),
            schema_checksum: key.schema_checksum.clone(),
            cube_name: key.cube_name.clone(),
            fact_table_name: key.fact_table_name.clone(),
            measure_name: key.measure_name.clone(),
        }
    }

    fn from_region(region: &FlushRegion) -> Self {
        Self {
            schema_name: region.schema_name.clone(),
            schema_checksum: region.schema_checksum.clone(),
            cube_name: region.cube_name.clone(),
            fact_table_name: region.fact_table_name.clone(),
            measure_name: region.measure_name.clone(),
        }
    }
}

#[derive(Debug, Default)]
struct IndexState {
    headers: HashSet<SegmentHeader>,
    by_key: HashMap<SegmentKey, HashSet<SegmentHeader>>,
    by_fact: HashMap<FactKey, HashSet<SegmentHeader>>,
    loading: HashSet<SegmentHeader>,
    stale_loads: HashSet<SegmentHeader>,
}

impl IndexState {
    fn insert(&mut self, header: SegmentHeader) {
        self.by_key
            .entry(header.key.clone())
            .or_default()
            .insert(header.clone());
        self.by_fact
            .entry(FactKey::from_key(&header.key))
            .or_default()
            .insert(header.clone());
        self.headers.insert(header);
    }

    fn remove_maps(&mut self, header: &SegmentHeader) -> bool {
        let removed = self.headers.remove(header);
        if !removed {
            return false;
        }
        remove_from_multimap(&mut self.by_key, &header.key, header);
        remove_from_multimap(&mut self.by_fact, &FactKey::from_key(&header.key), header);
        true
    }

    fn remove(&mut self, header: &SegmentHeader) -> bool {
        let was_loading = self.loading.remove(header);
        let was_stale = self.stale_loads.contains(header);
        let removed = self.remove_maps(header);
        if was_loading || was_stale {
            self.stale_loads.insert(header.clone());
        }
        removed || was_loading
    }
}

fn remove_from_multimap<K: Eq + std::hash::Hash>(
    map: &mut HashMap<K, HashSet<SegmentHeader>>,
    key: &K,
    header: &SegmentHeader,
) {
    let remove_key = if let Some(headers) = map.get_mut(key) {
        headers.remove(header);
        headers.is_empty()
    } else {
        false
    };
    if remove_key {
        map.remove(key);
    }
}

#[derive(Clone, Debug, Default)]
pub struct SegmentCacheIndex {
    state: Arc<RwLock<IndexState>>,
}

impl SegmentCacheIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&self, header: SegmentHeader) {
        let mut state = self.write();
        state.loading.remove(&header);
        state.stale_loads.remove(&header);
        state.insert(header);
    }

    pub fn begin_load(&self, header: SegmentHeader) {
        let mut state = self.write();
        state.stale_loads.remove(&header);
        state.insert(header.clone());
        state.loading.insert(header);
    }

    pub fn update(&self, old_header: &SegmentHeader, new_header: SegmentHeader) -> bool {
        let mut state = self.write();
        if !state.headers.contains(old_header) {
            return false;
        }
        let loading = state.loading.remove(old_header);
        state.remove_maps(old_header);
        state.stale_loads.remove(old_header);
        state.insert(new_header.clone());
        if loading {
            state.loading.insert(new_header);
        }
        true
    }

    pub fn load_succeeded(&self, header: &SegmentHeader) -> bool {
        let mut state = self.write();
        if state.stale_loads.remove(header) {
            state.remove_maps(header);
            return false;
        }
        state.headers.contains(header) && state.loading.remove(header)
    }

    pub fn load_failed(&self, header: &SegmentHeader) -> bool {
        self.remove(header)
    }

    pub fn remove(&self, header: &SegmentHeader) -> bool {
        self.write().remove(header)
    }

    pub fn contains(&self, header: &SegmentHeader) -> bool {
        self.read().headers.contains(header)
    }

    pub fn len(&self) -> usize {
        self.read().headers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn is_loading(&self, header: &SegmentHeader) -> bool {
        self.read().loading.contains(header)
    }

    pub fn locate(
        &self,
        key: &SegmentKey,
        coordinates: &BTreeMap<String, ScalarValue>,
    ) -> Vec<SegmentHeader> {
        let state = self.read();
        let mut headers = state
            .by_key
            .get(key)
            .into_iter()
            .flatten()
            .filter(|header| Self::matches(header, coordinates, &key.compound_predicates))
            .cloned()
            .collect::<Vec<_>>();
        headers.sort_by(|left, right| left.key.cmp(&right.key));
        headers
    }

    pub fn matches(
        header: &SegmentHeader,
        coordinates: &BTreeMap<String, ScalarValue>,
        compound_predicates: &[String],
    ) -> bool {
        if header.key.compound_predicates != compound_predicates {
            return false;
        }
        for (expression, value) in coordinates {
            if header
                .excluded_region(expression)
                .is_some_and(|excluded| excluded.contains(value))
            {
                return false;
            }
            let Some(constrained) = header.constrained_column(expression) else {
                return false;
            };
            if !constrained.contains(value) {
                return false;
            }
        }
        true
    }

    pub fn intersect_region(&self, region: &FlushRegion) -> Vec<SegmentHeader> {
        let state = self.read();
        let mut headers = state
            .by_fact
            .get(&FactKey::from_region(region))
            .into_iter()
            .flatten()
            .filter(|header| region.intersects(header))
            .cloned()
            .collect::<Vec<_>>();
        headers.sort_by(|left, right| left.key.cmp(&right.key));
        headers
    }

    pub fn flush(&self, region: &FlushRegion) -> Vec<SegmentHeader> {
        let headers = self.intersect_region(region);
        let mut state = self.write();
        for header in &headers {
            state.remove(header);
        }
        headers
    }

    pub fn headers(&self) -> Vec<SegmentHeader> {
        let mut headers = self.read().headers.iter().cloned().collect::<Vec<_>>();
        headers.sort_by(|left, right| left.key.cmp(&right.key));
        headers
    }

    pub fn clear(&self) {
        *self.write() = IndexState::default();
    }

    fn read(&self) -> RwLockReadGuard<'_, IndexState> {
        self.state.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, IndexState> {
        self.state.write().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests;
