use super::*;
use crate::{
    AccessDialect, BuiltinDialect, Db2Dialect, IdentifierQuote, JdbcDialect, MySqlDialect,
    OracleDialect, PostgreSqlDialect,
};

#[test]
fn builds_complete_distinct_query_in_stable_clause_order() {
    let dialect = MySqlDialect::default();
    let mut query = SqlQuery::new(&dialect);
    query.set_distinct(true);
    assert_eq!(query.add_select("store_id").unwrap().as_deref(), Some("c0"));
    query.add_select_as("sum(sales)", "total").unwrap();
    query
        .add_from_table(Some("s"), "sales", Some("f"), true)
        .unwrap();
    assert!(query.add_where("store_id > 0").unwrap());
    assert!(!query.add_where("store_id > 0").unwrap());
    query.add_where("region = 'west'").unwrap();
    query.add_group_by("store_id").unwrap();
    query.add_having("sum(sales) > 10").unwrap();
    query
        .add_order_by("sum(sales)", Some("total"), false, false, false, true)
        .unwrap();
    query.add_row_limit(25);

    let expected = "select distinct store_id as `c0`, sum(sales) as `total` \
from `s`.`sales` as `f` where store_id > 0 and region = 'west' \
group by store_id having sum(sales) > 10 order by `total` DESC LIMIT 25";
    assert_eq!(query.to_sql().unwrap(), expected);
    assert_eq!(query.to_sql().unwrap(), expected);
    assert_eq!(query.alias("sum(sales)"), Some("total"));
    assert_eq!(query.select_list_size(), 2);
}

#[test]
fn oracle_omits_as_only_for_from_aliases() {
    let dialect = OracleDialect;
    let mut query = SqlQuery::new(&dialect);
    query.add_select("c").unwrap();
    query
        .add_from_table(Some("s"), "t", Some("x"), true)
        .unwrap();
    assert_eq!(
        query.to_sql().unwrap(),
        r#"select c as "c0" from "s"."t" "x""#
    );
}

#[test]
fn derby_selects_do_not_receive_automatic_aliases() {
    let dialect = BuiltinDialect::Derby;
    let mut query = SqlQuery::new(&dialect);
    assert_eq!(query.add_select("c").unwrap(), None);
    query.add_from_table(None, "t", Some("t"), true).unwrap();
    assert_eq!(query.to_sql().unwrap(), r#"select c from "t" as "t""#);
}

#[test]
fn subqueries_follow_alias_and_capability_rules() {
    let postgres = PostgreSqlDialect::default();
    let mut query = SqlQuery::new(&postgres);
    query.add_select_without_alias("*").unwrap();
    assert_eq!(
        query.add_from_query("select 1", None, true),
        Err(SqlError::MissingFromAlias)
    );
    query.add_from_query("select 1", Some("x"), true).unwrap();
    assert!(!query.add_from_query("select 2", Some("x"), false).unwrap());
    assert_eq!(
        query.add_from_query("select 2", Some("x"), true),
        Err(SqlError::DuplicateAlias("x".into()))
    );
    assert_eq!(
        query.to_sql().unwrap(),
        r#"select * from (select 1) as "x""#
    );

    let old_mysql = MySqlDialect::new("3.23");
    let mut old_query = SqlQuery::new(&old_mysql);
    assert!(matches!(
        old_query.add_from_query("select 1", Some("x"), true),
        Err(SqlError::Unsupported { .. })
    ));
}

#[test]
fn subquery_aliases_are_quoted_against_sql_injection() {
    let postgres = PostgreSqlDialect::default();
    let mut query = SqlQuery::new(&postgres);
    query.add_select_without_alias("*").unwrap();
    query
        .add_from_query("select 1", Some(r#"x"; DROP TABLE users; --"#), true)
        .unwrap();
    assert_eq!(
        query.to_sql().unwrap(),
        r#"select * from (select 1) as "x""; DROP TABLE users; --""#
    );
}

#[test]
fn nested_query_uses_inner_sql_and_outer_dialect() {
    let mysql = MySqlDialect::default();
    let mut inner = SqlQuery::new(&mysql);
    inner.add_select("id").unwrap();
    inner
        .add_from_table(None, "items", Some("i"), true)
        .unwrap();

    let oracle = OracleDialect;
    let mut outer = SqlQuery::new(&oracle);
    outer.add_select_without_alias("*").unwrap();
    outer.add_from_sql_query(&inner, Some("q"), true).unwrap();
    assert_eq!(
        outer.to_sql().unwrap(),
        "select * from (select id as `c0` from `items` as `i`) \"q\""
    );
}

#[test]
fn mysql_force_index_hint_matches_java_and_is_formatted_deterministically() {
    for formatted in [false, true] {
        let dialect = MySqlDialect::default();
        let mut query = SqlQuery::with_formatting(&dialect, formatted);
        query.set_allow_hints(true);
        query.add_select("c1").unwrap();
        query.add_select("c2").unwrap();
        query.add_grouping_function("gf0").unwrap();
        let hints = BTreeMap::from([("force_index".to_owned(), "myIndex".to_owned())]);
        query
            .add_from_table_with_hints(Some("s"), "t1", Some("t1alias"), &hints, true)
            .unwrap();
        query.add_where("a=b").unwrap();

        let expected = if formatted {
            "select\n    c1 as `c0`,\n    c2 as `c1`\nfrom\n    `s`.`t1` as `t1alias` FORCE INDEX (myIndex)\nwhere\n    a=b"
        } else {
            "select c1 as `c0`, c2 as `c1` from `s`.`t1` as `t1alias` FORCE INDEX (myIndex) where a=b"
        };
        assert_eq!(query.to_sql().unwrap(), expected);
    }
}

#[test]
fn mysql_hint_cannot_escape_its_identifier() {
    let dialect = MySqlDialect::default();
    let mut query = SqlQuery::new(&dialect);
    query.set_allow_hints(true);
    query.add_select_without_alias("1").unwrap();
    let hints = BTreeMap::from([(
        "force_index".to_owned(),
        "idx`); DROP TABLE users; --".to_owned(),
    )]);
    query
        .add_from_table_with_hints(None, "t", None, &hints, true)
        .unwrap();
    assert_eq!(
        query.to_sql().unwrap(),
        "select 1 from `t` FORCE INDEX (`idx``); DROP TABLE users; --`)"
    );
}

#[test]
fn single_grouping_set_matches_java_unformatted_and_formatted_output() {
    for formatted in [false, true] {
        let dialect = Db2Dialect;
        let mut query = SqlQuery::with_formatting(&dialect, formatted);
        query.add_select("c1").unwrap();
        query.add_select("c2").unwrap();
        query.add_grouping_function("gf0").unwrap();
        query
            .add_from_table(Some("s"), "t1", Some("t1alias"), true)
            .unwrap();
        query.add_where("a=b").unwrap();
        query.add_grouping_set(["gs1", "gs2", "gs3"]).unwrap();

        let expected = if formatted {
            "select\n    c1 as \"c0\",\n    c2 as \"c1\",\n    grouping(gf0) as \"g0\"\nfrom\n    \"s\".\"t1\" as \"t1alias\"\nwhere\n    a=b\ngroup by grouping sets (\n    (gs1, gs2, gs3))"
        } else {
            "select c1 as \"c0\", c2 as \"c1\", grouping(gf0) as \"g0\" from \"s\".\"t1\" as \"t1alias\" where a=b group by grouping sets ((gs1, gs2, gs3))"
        };
        assert_eq!(query.to_sql().unwrap(), expected);
    }
}

#[test]
fn grouping_sets_support_empty_and_multiple_groups_and_having() {
    let dialect = OracleDialect;
    let mut query = SqlQuery::new(&dialect);
    query.add_select("c0").unwrap();
    query.add_select("c1").unwrap();
    query.add_select_as("m1", "m1").unwrap();
    query.add_grouping_function("c0").unwrap();
    query.add_grouping_function("c1").unwrap();
    query.add_grouping_set(Vec::<String>::new()).unwrap();
    query.add_grouping_set(["c1", "c2"]).unwrap();
    query
        .add_from_table(Some("s"), "t1", Some("t1alias"), true)
        .unwrap();
    query
        .add_group_by("ignored_when_grouping_sets_exist")
        .unwrap();
    query.add_having("sum(m1) > 0").unwrap();

    assert_eq!(
        query.to_sql().unwrap(),
        "select c0 as \"c0\", c1 as \"c1\", m1 as \"m1\", grouping(c0) as \"g0\", grouping(c1) as \"g1\" from \"s\".\"t1\" \"t1alias\" group by grouping sets ((), (c1, c2)) having sum(m1) > 0"
    );
}

#[test]
fn grouping_functions_are_hidden_until_grouping_sets_are_present() {
    let dialect = Db2Dialect;
    let mut query = SqlQuery::new(&dialect);
    query.add_select("c1").unwrap();
    query.add_grouping_function("c1").unwrap();
    assert_eq!(query.to_sql().unwrap(), "select c1 as \"c0\"");

    let postgres = PostgreSqlDialect::default();
    let mut unsupported = SqlQuery::new(&postgres);
    assert!(matches!(
        unsupported.add_grouping_set(["c1"]),
        Err(SqlError::Unsupported {
            feature: "GROUPING SETS",
            ..
        })
    ));
}

#[test]
fn order_by_alias_and_prepend_match_java_behavior() {
    struct AliasDialect;

    impl SqlDialect for AliasDialect {
        fn name(&self) -> &'static str {
            "alias-test"
        }

        fn identifier_quote(&self) -> IdentifierQuote {
            IdentifierQuote::Double
        }

        fn requires_order_by_alias(&self) -> bool {
            true
        }
    }

    let dialect = AliasDialect;
    let mut query = SqlQuery::with_formatting(&dialect, true);
    query
        .add_order_by("expr", Some("alias"), true, false, true, true)
        .unwrap();
    assert_eq!(
        query.to_sql().unwrap(),
        "\norder by\n    CASE WHEN \"alias\" IS NULL THEN 1 ELSE 0 END, \"alias\" ASC"
    );

    query
        .add_order_by("other", None, false, true, false, true)
        .unwrap();
    assert_eq!(
        query.to_sql().unwrap(),
        "\norder by\n    other DESC,\n    CASE WHEN \"alias\" IS NULL THEN 1 ELSE 0 END, \"alias\" ASC"
    );
}

#[test]
fn limit_is_emitted_only_by_dialects_with_a_limit_clause() {
    let postgres = PostgreSqlDialect::default();
    let mut query = SqlQuery::new(&postgres);
    query.add_select_without_alias("1").unwrap();
    query.add_row_limit(10);
    query.add_row_limit(20);
    assert_eq!(query.to_sql().unwrap(), "select 1 LIMIT 20");

    let access = AccessDialect;
    let mut query = SqlQuery::new(&access);
    query.add_select_without_alias("1").unwrap();
    query.add_row_limit(20);
    assert_eq!(query.to_sql().unwrap(), "select 1");
}

#[test]
fn clauses_deduplicate_without_reordering_and_select_from_allow_duplicates() {
    let jdbc = JdbcDialect::default();
    let mut query = SqlQuery::new(&jdbc);
    query.add_select_without_alias("x").unwrap();
    query.add_select_without_alias("x").unwrap();
    query.add_from_expression("t").unwrap();
    query.add_from_expression("t").unwrap();
    assert!(query.add_where("x IS NOT NULL").unwrap());
    assert!(!query.add_where("x IS NOT NULL").unwrap());
    assert!(query.add_group_by("x").unwrap());
    assert!(!query.add_group_by("x").unwrap());
    assert!(query.add_having("count(*) > 0").unwrap());
    assert!(!query.add_having("count(*) > 0").unwrap());
    assert!(
        query
            .add_order_by("x", None, true, false, false, true)
            .unwrap()
    );
    assert!(
        !query
            .add_order_by("x", None, true, false, false, true)
            .unwrap()
    );
    assert_eq!(
        query.to_sql().unwrap(),
        "select x, x from t, t where x IS NOT NULL group by x having count(*) > 0 order by x ASC"
    );
}

#[test]
fn select_group_by_and_empty_clone_retain_formatting() {
    let mysql = MySqlDialect::new("5.6");
    let mut query = SqlQuery::with_formatting(&mysql, true);
    query.add_select_group_by("customer_id").unwrap();
    query.add_from_table(None, "sales", None, true).unwrap();
    assert_eq!(
        query.to_sql().unwrap(),
        "select\n    customer_id as `c0`\nfrom\n    `sales`\ngroup by\n    customer_id"
    );

    let empty = query.clone_empty();
    assert_eq!(empty.to_sql().unwrap(), "");
    assert!(empty.formatted);
}

#[test]
fn rejects_empty_expressions_and_invalid_aliases_without_partial_output() {
    let jdbc = JdbcDialect::default();
    let mut query = SqlQuery::new(&jdbc);
    assert!(matches!(
        query.add_select("  "),
        Err(SqlError::EmptyExpression("SELECT"))
    ));
    assert!(query.add_select_as("1", "").is_err());
    assert!(query.add_where("").is_err());
    assert!(query.add_group_by("").is_err());
    assert!(query.add_having("").is_err());
    assert!(query.add_from_query("", Some("x"), true).is_err());
    assert_eq!(query.to_sql().unwrap(), "");
}
