use crate::{CellBatch, CellRequest};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BatchPlan {
    pub batches: Vec<CellBatch>,
    pub unsatisfiable: Vec<CellRequest>,
}

#[derive(Clone, Debug, Default)]
pub struct BatchPlanner;

impl BatchPlanner {
    pub fn new() -> Self {
        Self
    }

    pub fn plan(&self, requests: impl IntoIterator<Item = CellRequest>) -> BatchPlan {
        let mut requests = requests.into_iter().collect::<Vec<_>>();
        requests.sort_by_key(CellRequest::sort_key);
        let mut plan = BatchPlan::default();
        for request in requests {
            if request.is_unsatisfiable() {
                plan.unsatisfiable.push(request);
                continue;
            }
            if plan
                .batches
                .iter_mut()
                .any(|batch| batch.try_add(request.clone()))
            {
                continue;
            }
            match CellBatch::new(request.clone()) {
                Ok(batch) => plan.batches.push(batch),
                Err(_) => plan.unsatisfiable.push(request),
            }
        }
        plan.batches.sort_by_key(CellBatch::sort_key);
        plan.unsatisfiable.sort_by_key(CellRequest::sort_key);
        plan
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompositeBatch {
    pub detailed: CellBatch,
    pub summaries: Vec<CellBatch>,
}

impl CompositeBatch {
    pub fn group(batches: &[CellBatch]) -> Vec<Self> {
        let mut remaining = batches.to_vec();
        remaining.sort_by(|left, right| {
            right
                .columns
                .len()
                .cmp(&left.columns.len())
                .then_with(|| left.sort_key().cmp(&right.sort_key()))
        });
        let mut composites = Vec::new();
        while !remaining.is_empty() {
            let detailed = remaining.remove(0);
            let mut summaries = Vec::new();
            let mut index = 0;
            while index < remaining.len() {
                if detailed.can_subsume(&remaining[index]) {
                    summaries.push(remaining.remove(index));
                } else {
                    index += 1;
                }
            }
            summaries.sort_by_key(CellBatch::sort_key);
            composites.push(Self {
                detailed,
                summaries,
            });
        }
        composites.sort_by_key(|composite| composite.detailed.sort_key());
        composites
    }
}

#[cfg(test)]
mod tests;
