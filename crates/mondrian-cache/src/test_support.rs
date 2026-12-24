use crate::{
    ColumnBitKey, DenseIntSegmentBody, FlushRegion, SchemaChecksum, SegmentBody, SegmentColumn,
    SegmentHeader, SegmentKey,
};
use mondrian::ScalarValue;
use std::sync::Arc;

pub(crate) fn key(measure: &str, compound_predicates: &[&str]) -> SegmentKey {
    SegmentKey::new(
        "FoodMart",
        SchemaChecksum::new(vec![1, 2, 3]),
        "Sales",
        measure,
        "sales_fact",
        ColumnBitKey::from_ordinals([0, 1]),
        compound_predicates
            .iter()
            .map(|value| (*value).to_owned())
            .collect(),
    )
}

pub(crate) fn header(measure: &str, states: Option<&[&str]>, compounds: &[&str]) -> SegmentHeader {
    let state = SegmentColumn::new(
        "store.state",
        3,
        states.map(|values| {
            values
                .iter()
                .map(|value| ScalarValue::String((*value).to_owned()))
                .collect()
        }),
    );
    SegmentHeader::new(key(measure, compounds), vec![state], Vec::new())
}

pub(crate) fn body(value: i32) -> Arc<dyn SegmentBody> {
    Arc::new(DenseIntSegmentBody::new(vec![value], vec![false], Vec::new()).unwrap())
}

pub(crate) fn region(states: Option<&[&str]>) -> FlushRegion {
    FlushRegion::new(
        "FoodMart",
        SchemaChecksum::new(vec![1, 2, 3]),
        "Sales",
        "Unit Sales",
        "sales_fact",
        vec![SegmentColumn::new(
            "store.state",
            3,
            states.map(|values| {
                values
                    .iter()
                    .map(|value| ScalarValue::String((*value).to_owned()))
                    .collect()
            }),
        )],
    )
}
