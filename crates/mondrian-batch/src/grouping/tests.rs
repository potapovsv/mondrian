use super::*;
use crate::test_support::{column, context, measure};
use crate::{CellBatch, CellRequest, CompositeBatch};
use mondrian_sql::{Db2Dialect, MySqlDialect, PostgreSqlDialect};

fn batch(columns: Vec<RequestColumn>) -> CellBatch {
    let mut request = CellRequest::new(measure("Unit Sales", 100), context());
    for column in columns {
        request.add_constrained_column(column);
    }
    CellBatch::new(request).unwrap()
}

fn year_gender_batches() -> (CellBatch, CellBatch) {
    let year = RequestColumn::new(
        1,
        mondrian_cache::SegmentColumn::new(
            "year",
            2,
            Some(vec![ScalarValue::Integer(1997), ScalarValue::Integer(1998)]),
        ),
        "`time`.`year`",
    );
    let gender = RequestColumn::new(
        2,
        mondrian_cache::SegmentColumn::wildcard("gender", 2),
        "`customer`.`gender`",
    );
    let detailed = batch(vec![year.clone(), gender]);
    let summary = batch(vec![year]);
    (detailed, summary)
}

fn source() -> SegmentQuery {
    SegmentQuery::new(QueryRelation::new("sales_fact", "sales"))
}

#[test]
fn grouping_metadata_matches_java_rollup_columns_and_bit_keys() {
    let detailed = batch(vec![
        column(1, "c1", None),
        column(2, "c2", None),
        column(3, "c3", None),
        column(4, "c4", None),
    ]);
    let three = batch(vec![
        column(1, "c1", None),
        column(2, "c2", None),
        column(3, "c3", None),
    ]);
    let two = batch(vec![column(1, "c1", None), column(2, "c2", None)]);
    let list = GroupingSetsList::new(vec![
        GroupingSet::new(detailed),
        GroupingSet::new(three),
        GroupingSet::new(two),
    ]);
    assert!(list.use_grouping_sets());
    assert_eq!(
        list.rollup_columns()
            .iter()
            .map(|column| column.bit_position)
            .collect::<Vec<_>>(),
        vec![3, 4]
    );
    let keys = list.rollup_bit_keys();
    assert!(keys[0].is_empty());
    assert!(keys[1].contains(1));
    assert!(keys[2].contains(0) && keys[2].contains(1));
    assert_eq!(list.find_grouping_function_index(2), Some(0));
    assert_eq!(list.find_grouping_function_index(3), Some(1));
    assert_eq!(list.find_grouping_function_index(0), None);
}

#[test]
fn mysql_and_postgres_generate_deterministic_group_by_sql() {
    let list = GroupingSetsList::from_batch(year_gender_batches().0);
    let mysql = list
        .to_sql(&MySqlDialect::default(), &source(), false)
        .unwrap();
    assert_eq!(mysql.statements.len(), 1);
    assert_eq!(
        mysql.statements[0],
        "select `time`.`year` as `c0`, `customer`.`gender` as `c1`, sum(`sales`.`unit_sales`) as `m0` from `sales_fact` as `sales` where `time`.`year` IN (1997, 1998) group by `time`.`year`, `customer`.`gender`"
    );
    let postgres = list
        .to_sql(&PostgreSqlDialect::default(), &source(), false)
        .unwrap();
    assert_eq!(
        postgres.statements[0],
        "select `time`.`year` as \"c0\", `customer`.`gender` as \"c1\", sum(`sales`.`unit_sales`) as \"m0\" from \"sales_fact\" as \"sales\" where `time`.`year` IN (1997, 1998) group by `time`.`year`, `customer`.`gender`"
    );
}

#[test]
fn unsupported_dialects_fall_back_to_separate_detailed_and_summary_sql() {
    let (detailed, summary) = year_gender_batches();
    let list = GroupingSetsList::new(vec![GroupingSet::new(detailed), GroupingSet::new(summary)]);
    for dialect in [
        &MySqlDialect::default() as &dyn SqlDialect,
        &PostgreSqlDialect::default(),
    ] {
        let plan = list.to_sql(dialect, &source(), false).unwrap();
        assert!(!plan.uses_grouping_sets);
        assert_eq!(plan.statements.len(), 2);
        assert!(plan.statements[0].contains("group by `time`.`year`, `customer`.`gender`"));
        assert!(plan.statements[1].contains("group by `time`.`year`"));
        assert!(!plan.statements[1].contains("grouping sets"));
        assert_eq!(plan.headers.len(), 2);
    }
}

#[test]
fn supported_dialect_uses_grouping_sets_and_grouping_functions() {
    let (detailed, summary) = year_gender_batches();
    let composites = CompositeBatch::group(&[detailed, summary]);
    let list = GroupingSetsList::new(composites[0].detailed.clone().pipe(|detailed| {
        let mut groups = vec![GroupingSet::new(detailed)];
        groups.extend(
            composites[0]
                .summaries
                .iter()
                .cloned()
                .map(GroupingSet::new),
        );
        groups
    }));
    let plan = list.to_sql(&Db2Dialect, &source(), false).unwrap();
    assert!(plan.uses_grouping_sets);
    assert_eq!(plan.statements.len(), 1);
    assert_eq!(
        plan.statements[0],
        "select `time`.`year` as \"c0\", `customer`.`gender` as \"c1\", sum(`sales`.`unit_sales`) as \"m0\", grouping(`customer`.`gender`) as \"g0\" from \"sales_fact\" as \"sales\" where `time`.`year` IN (1997, 1998) group by grouping sets ((`time`.`year`, `customer`.`gender`), (`time`.`year`))"
    );
}

#[test]
fn null_keys_generate_is_null_without_losing_non_null_values() {
    let mut request = CellRequest::new(measure("Unit Sales", 100), context());
    request.add_constrained_column(RequestColumn::new(
        1,
        mondrian_cache::SegmentColumn::new(
            "state",
            3,
            Some(vec![ScalarValue::Null, ScalarValue::String("CA".into())]),
        ),
        "`customer`.`state`",
    ));
    let list = GroupingSetsList::from_batch(CellBatch::new(request).unwrap());
    let plan = list
        .to_sql(&MySqlDialect::default(), &source(), false)
        .unwrap();
    assert!(
        plan.statements[0].contains("(`customer`.`state` IN ('CA') OR `customer`.`state` IS NULL)")
    );
}

trait Pipe: Sized {
    fn pipe<T>(self, function: impl FnOnce(Self) -> T) -> T {
        function(self)
    }
}

impl<T> Pipe for T {}
