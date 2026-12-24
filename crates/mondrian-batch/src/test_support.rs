use crate::{BatchContext, CellRequest, Measure, MeasureAggregator, RequestColumn};
use mondrian::ScalarValue;
use mondrian_cache::{
    ColumnBitKey, DenseIntSegmentBody, SchemaChecksum, SegmentBody, SegmentColumn,
};
use std::sync::Arc;

pub(crate) fn context() -> BatchContext {
    BatchContext::new(
        "FoodMart",
        SchemaChecksum::new(vec![1]),
        "Sales",
        "sales_fact",
    )
}

pub(crate) fn measure(name: &str, position: u32) -> Measure {
    Measure::new(
        name,
        position,
        format!("`sales`.`{}`", name.to_ascii_lowercase().replace(' ', "_")),
        MeasureAggregator::Sum,
    )
}

pub(crate) fn column(position: u32, name: &str, values: Option<Vec<ScalarValue>>) -> RequestColumn {
    RequestColumn::new(
        position,
        SegmentColumn::new(name, 100, values),
        format!("`t`.`{name}`"),
    )
}

pub(crate) fn request(name: &str, position: u32, values: Vec<ScalarValue>) -> CellRequest {
    let mut request = CellRequest::new(measure("Unit Sales", 100), context());
    request.add_constrained_column(column(position, name, Some(values)));
    request
}

pub(crate) fn body(value: i32) -> Arc<dyn SegmentBody> {
    Arc::new(DenseIntSegmentBody::new(vec![value], vec![false], Vec::new()).unwrap())
}

pub(crate) fn compound(request: &mut CellRequest, predicate: &str) {
    request.add_compound_predicate(ColumnBitKey::from_ordinals([1, 2]), predicate);
}
