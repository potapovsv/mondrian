use super::*;
use crate::{
    AccessDialect, BuiltinDialect, Datatype, DerbyDialect, JdbcDialect, MySqlDialect,
    OracleDialect, PostgreSqlDialect, SqlError, SqlQuery,
};

fn sample_rows() -> Vec<Vec<Option<String>>> {
    vec![
        vec![Some("a".into()), Some("1".into())],
        vec![Some("bb".into()), Some("2".into())],
    ]
}

fn single_column_rows() -> Vec<Vec<Option<String>>> {
    vec![vec![Some("a".into())], vec![Some("bb".into())]]
}

#[test]
fn registry_covers_every_concrete_java_dialect_and_common_aliases() {
    assert_eq!(BuiltinDialect::ALL.len(), 34);
    for (name, expected) in [
        ("MariaDB", BuiltinDialect::MariaDB),
        ("Teradata", BuiltinDialect::Teradata),
        ("Adaptive Server", BuiltinDialect::Sybase),
        ("Snowflake", BuiltinDialect::Snowflake),
        ("Redshift", BuiltinDialect::Redshift),
        ("ClickHouse", BuiltinDialect::ClickHouse),
        ("Firebird", BuiltinDialect::Firebird),
        ("HSQLDB", BuiltinDialect::Hsqldb),
        ("Apache Hive", BuiltinDialect::Hive),
        ("Impala", BuiltinDialect::Impala),
        ("Informix", BuiltinDialect::Informix),
        ("Ingres", BuiltinDialect::Ingres),
        ("Interbase", BuiltinDialect::Interbase),
        ("MonetDB", BuiltinDialect::MonetDb),
        ("Netezza", BuiltinDialect::Netezza),
        ("Vertica Database", BuiltinDialect::Vertica),
        ("Greenplum", BuiltinDialect::Greenplum),
        ("LucidDB", BuiltinDialect::LucidDb),
        ("HP Neoview", BuiltinDialect::Neoview),
        ("NuoDB", BuiltinDialect::NuoDb),
        ("MySQL (Infobright)", BuiltinDialect::Infobright),
        ("Google BigQuery", BuiltinDialect::GoogleBigQuery),
        ("Vectorwise", BuiltinDialect::Vectorwise),
        ("SQLstream", BuiltinDialect::SqlStream),
        ("PDI Data Service", BuiltinDialect::PdiDataService),
        ("DB2_OLD_AS400", BuiltinDialect::Db2OldAs400),
    ] {
        assert_eq!(BuiltinDialect::from_name(name), Some(expected), "{name}");
    }
}

#[test]
fn mysql_family_preserves_shared_sql_and_infobright_restrictions() {
    let maria = MariaDBDialect::default();
    assert_eq!(maria.quote_identifier("a`b").unwrap(), "`a``b`");
    assert_eq!(
        maria.quote_string_literal("back\\slash 'x'"),
        "'back\\\\slash ''x'''"
    );
    assert_eq!(maria.row_limit_clause(12).as_deref(), Some("LIMIT 12"));
    assert!(maria.allows_compound_count_distinct());
    assert!(maria.requires_order_by_alias());

    let infobright = InfobrightDialect::default();
    assert!(!infobright.allows_compound_count_distinct());
    assert!(!infobright.supports_group_by_expressions());
    assert!(infobright.requires_group_by_alias());
    assert!(infobright.requires_order_by_alias());
    assert!(!infobright.allows_order_by_alias());
    assert!(!infobright.supports_multi_value_in_expr());
    assert_eq!(
        infobright.generate_order_item("x", true, true, true),
        "x ASC"
    );
    assert_eq!(
        infobright.generate_order_item("x", true, false, false),
        "x DESC"
    );
}

#[test]
fn from_subquery_and_as_restrictions_match_java() {
    assert!(!SybaseDialect.allows_as());
    assert!(!SybaseDialect.allows_from_query());
    assert!(SybaseDialect.requires_alias_for_from_query());
    assert!(!InterbaseDialect.allows_as());
    assert!(!InterbaseDialect.allows_from_query());
    assert!(!InformixDialect.allows_from_query());
    assert!(!Db2OldAs400Dialect.allows_from_query());
    assert!(!FirebirdDialect.allows_as());
    assert!(!HiveDialect.allows_as());
    assert!(!ImpalaDialect.allows_as());
    assert!(TeradataDialect.requires_alias_for_from_query());
    assert!(MonetDbDialect::default().requires_alias_for_from_query());
    assert!(VerticaDialect.requires_alias_for_from_query());
    assert!(VectorwiseDialect.requires_alias_for_from_query());
}

#[test]
fn vendor_temporal_literals_match_java_tests() {
    assert_eq!(
        SybaseDialect
            .quote_date_literal("1997-01-03 00:00:00.0")
            .unwrap(),
        "'1997-01-03'"
    );
    assert_eq!(
        HsqldbDialect.quote_date_literal("2008-01-23").unwrap(),
        "'2008-01-23'"
    );
    assert_eq!(
        HiveDialect.quote_date_literal("2008-01-23").unwrap(),
        "'2008-01-23'"
    );
    assert_eq!(
        HiveDialect
            .quote_timestamp_literal("2014-10-29 10:27:55.12")
            .unwrap(),
        "cast( '2014-10-29 10:27:55.12' as timestamp )"
    );
    assert_eq!(
        ImpalaDialect
            .quote_timestamp_literal("2014-10-29 10:27:55.12")
            .unwrap(),
        "cast( '2014-10-29 10:27:55.12' as timestamp )"
    );
    assert_eq!(
        NuoDbDialect.quote_date_literal("2008-01-23").unwrap(),
        "DATE('2008-01-23')"
    );
}

#[test]
fn vendor_string_quoting_matches_backslash_rules() {
    let value = "back\\slash 'x'";
    assert_eq!(
        ClickHouseDialect.quote_string_literal(value),
        r"'back\\slash \'x\''"
    );
    assert_eq!(
        GoogleBigQueryDialect.quote_string_literal(value),
        r"'back\\slash \'x\''"
    );
    assert_eq!(
        ImpalaDialect.quote_string_literal(value),
        r"'back\slash \'x\''"
    );
    for dialect in [
        &SnowflakeDialect as &dyn SqlDialect,
        &RedshiftDialect::default(),
        &MonetDbDialect::default(),
    ] {
        assert_eq!(dialect.quote_string_literal(value), "'back\\\\slash ''x'''");
    }
}

#[test]
fn bigquery_sanitizes_aliases_and_quotes_identifiers() {
    let dialect = GoogleBigQueryDialect;
    assert_eq!(
        dialect.quote_identifier("Level Name!").unwrap(),
        "`Level_Name`"
    );
    assert_eq!(dialect.quote_identifier("a b;DROP").unwrap(), "`a_bDROP`");
    assert_eq!(
        dialect
            .quote_qualified_identifier(&["data set", "field.one"])
            .unwrap(),
        "`data_set`.`field.one`"
    );
    assert!(dialect.quote_identifier("!!!").is_err());

    let builtin = BuiltinDialect::GoogleBigQuery;
    assert_eq!(
        builtin.quote_identifier("Level Name!").unwrap(),
        "`Level_Name`"
    );
}

#[test]
fn vendor_null_ordering_matches_java() {
    for dialect in [&FirebirdDialect as &dyn SqlDialect, &InformixDialect] {
        assert_eq!(
            dialect.generate_order_item("x", true, true, true),
            "x ASC NULLS LAST"
        );
        assert_eq!(
            dialect.generate_order_item("x", false, false, false),
            "x DESC"
        );
    }
    assert_eq!(
        HiveDialect.generate_order_item("x", true, true, true),
        "ISNULL(x) ASC, x ASC"
    );
    assert_eq!(
        ImpalaDialect.generate_order_item("x", true, true, true),
        "CASE WHEN x IS NULL THEN 1 ELSE 0 END, x ASC"
    );
    assert_eq!(
        ImpalaDialect.generate_order_item("x", false, false, true),
        "CASE WHEN x IS NULL THEN 0 ELSE 1 END, x DESC"
    );
}

#[test]
fn inherited_limit_behavior_is_explicit() {
    assert_eq!(
        ClickHouseDialect.row_limit_clause(50).as_deref(),
        Some("LIMIT 50")
    );
    for dialect in [
        &MariaDBDialect::default() as &dyn SqlDialect,
        &InfobrightDialect::default(),
        &RedshiftDialect::default(),
        &GreenplumDialect::default(),
        &NetezzaDialect::default(),
    ] {
        assert_eq!(dialect.row_limit_clause(50).as_deref(), Some("LIMIT 50"));
    }
    assert_eq!(VerticaDialect.row_limit_clause(50), None);
    assert_eq!(TeradataDialect.row_limit_clause(50), None);

    let mut query = SqlQuery::new(&BuiltinDialect::ClickHouse);
    query.add_select_without_alias("1").unwrap();
    query.add_row_limit(5);
    assert_eq!(query.to_sql().unwrap(), "select 1 LIMIT 5");
}

#[test]
fn monetdb_version_rules_match_java_test_cases() {
    assert!(!MonetDbDialect::new("11.5.3").allows_count_distinct());
    assert!(MonetDbDialect::new("11.5.7").allows_count_distinct());
    assert!(MonetDbDialect::new("11.27.5").allows_count_distinct());

    let dialect = MonetDbDialect::default();
    for (left, right, expected) in [
        ("11.5.7", "11.5.7", Ordering::Equal),
        ("11.3", "11.3.28", Ordering::Less),
        ("11.3.28", "11.3", Ordering::Greater),
        ("3.3.28", "11.3.28", Ordering::Less),
        ("10.3.28", "2.3.28", Ordering::Greater),
        ("11.3.28", "11.11.28", Ordering::Less),
        ("11.11.28", "11.3.28", Ordering::Greater),
        ("11.10.3", "11.10.28", Ordering::Less),
        ("11.10.28", "11.10.3", Ordering::Greater),
        ("7", "10", Ordering::Less),
    ] {
        assert_eq!(dialect.compare_versions(left, right).unwrap(), expected);
    }
    assert!(dialect.compare_versions("invalid", "11.5.7").is_err());
    assert!(!dialect.allows_compound_count_distinct());
    assert!(!dialect.allows_multiple_count_distinct());
    assert!(!dialect.allows_multiple_distinct_sql_measures());
    assert!(!dialect.allows_count_distinct_with_other_aggs());
    assert!(!dialect.supports_group_by_expressions());
}

#[test]
fn base_regex_generation_matches_mysql_postgres_and_oracle_java_tests() {
    let mysql = MySqlDialect::default();
    assert_eq!(
        mysql.generate_regular_expression("table.column", "(a"),
        None
    );
    assert_eq!(
        mysql.generate_regular_expression("table.column", "(?i)|(?u).*a.*"),
        Some("table.column IS NOT NULL AND UPPER(table.column) REGEXP '.*A.*'".into())
    );
    assert_eq!(
        mysql.generate_regular_expression("table.column", ".*a.*"),
        Some("table.column IS NOT NULL AND table.column REGEXP '.*a.*'".into())
    );

    let postgres = PostgreSqlDialect::default();
    assert_eq!(
        postgres.generate_regular_expression("table.column", "(a"),
        None
    );
    assert_eq!(
        postgres.generate_regular_expression("table.column", "(?i)|(?u).*a.*"),
        Some(
            "cast(table.column as text) is not null and cast(table.column as text) ~ '(?i).*a.*'"
                .into()
        )
    );

    let oracle = OracleDialect;
    assert_eq!(
        oracle.generate_regular_expression("table.column", "(a"),
        None
    );
    assert_eq!(
        oracle.generate_regular_expression("table.column", "(?i)|(?u).*a.*"),
        Some("table.column IS NOT NULL AND REGEXP_LIKE(table.column, '.*a.*', 'i')".into())
    );
    assert_eq!(
        oracle.generate_regular_expression("table.column", ".*a.*"),
        Some("table.column IS NOT NULL AND REGEXP_LIKE(table.column, '.*a.*', '')".into())
    );
}

#[test]
fn redshift_regex_generation_matches_java_tests() {
    let dialect = RedshiftDialect::default();
    assert!(dialect.allows_regular_expression_in_where_clause());
    assert_eq!(
        dialect.generate_regular_expression("table.column", "(a"),
        None
    );
    assert_eq!(
        dialect.generate_regular_expression("table.column", "(?is)|(?u).*a.*"),
        Some("REGEXP_INSTR(table.column,'.*a.*',1,1,0,'i') > 0".into())
    );
    assert_eq!(
        dialect.generate_regular_expression("table.column", ".*a.*"),
        Some("REGEXP_INSTR(table.column,'.*a.*',1,1,0,'c') > 0".into())
    );
}

#[test]
fn vertica_regex_generation_matches_java_tests() {
    let dialect = VerticaDialect;
    assert!(dialect.allows_regular_expression_in_where_clause());
    assert_eq!(
        dialect.generate_regular_expression("table.column", "(a"),
        None
    );
    assert_eq!(
        dialect.generate_regular_expression("table.column", "(?is)|(?u).*a.*"),
        Some(" REGEXP_LIKE ( CAST (table.column AS VARCHAR), '.*a.*', 'in')".into())
    );
    assert_eq!(
        dialect.generate_regular_expression("table.column", ".*a.*"),
        Some(" REGEXP_LIKE ( CAST (table.column AS VARCHAR), '.*a.*')".into())
    );
}

#[test]
fn impala_regex_generation_matches_java_tests() {
    let dialect = ImpalaDialect;
    assert!(dialect.allows_regular_expression_in_where_clause());
    assert_eq!(
        dialect.generate_regular_expression("table.column", "(a"),
        None
    );
    assert_eq!(
        dialect.generate_regular_expression("table.column", "(?i)|(?u).*a.*"),
        Some("cast(table.column as string) IS NOT NULL AND UPPER(cast(table.column as string)) REGEXP '.*A.*'".into())
    );
    assert_eq!(
        dialect.generate_regular_expression("table.column", ".*1.*"),
        Some("cast(table.column as string) IS NOT NULL AND cast(table.column as string) REGEXP '.*1.*'".into())
    );
}

#[test]
fn snowflake_bigquery_and_greenplum_regex_differences_are_preserved() {
    assert_eq!(
        SnowflakeDialect.generate_regular_expression("table.column", "(?is)|(?u).*a.*"),
        Some(" RLIKE ( table.column, '.*a.*', 'is')".into())
    );
    assert_eq!(
        SnowflakeDialect.generate_regular_expression("table.column", ".*a.*"),
        Some(" RLIKE ( table.column, '.*a.*')".into())
    );
    assert_eq!(
        GoogleBigQueryDialect.generate_regular_expression("table.column", "(?i)|(?u).*a.*"),
        Some("cast(table.column as string) is not null and REGEXP_CONTAINS( cast(table.column as string), r'(?i).*a.*')".into())
    );
    assert!(!GreenplumDialect::new("3.1").allows_regular_expression_in_where_clause());
    assert!(GreenplumDialect::new("3.2").allows_regular_expression_in_where_clause());
    assert_eq!(
        GreenplumDialect::default().generate_regular_expression("table.column", "(?i)|(?u).*a.*"),
        Some(
            "cast(table.column as text) is not null and cast(table.column as text) ~ '(?i).*a.*'"
                .into()
        )
    );
    assert!(!NetezzaDialect::default().allows_regular_expression_in_where_clause());
    assert_eq!(
        NetezzaDialect::default().generate_regular_expression("x", ".*"),
        None
    );
}

#[test]
fn regex_patterns_are_quoted_as_literals() {
    let regex = r"(?i).*\Qa'); DROP TABLE users; --\E.*";
    let sql = MySqlDialect::default()
        .generate_regular_expression("customer.name", regex)
        .unwrap();
    assert_eq!(
        sql,
        "customer.name IS NOT NULL AND UPPER(customer.name) REGEXP '.*A''); DROP TABLE USERS; --.*'"
    );
    assert_eq!(
        ImpalaDialect.generate_regular_expression("x", "ab[cd"),
        None
    );
}

#[test]
fn ansi_inline_dataset_quotes_values_and_columns() {
    let rows = sample_rows();
    let sql = JdbcDialect::default()
        .generate_inline(&["x", "y"], &[Datatype::String, Datatype::Numeric], &rows)
        .unwrap();
    assert_eq!(
        sql,
        "SELECT * FROM (VALUES ('a', 1), ('bb', 2)) AS \"t\" (\"x\", \"y\")"
    );

    let special = vec![vec![Some("can't \"stop\"".into()), Some("1".into())]];
    assert_eq!(
        PostgreSqlDialect::default()
            .generate_inline(
                &["x", "y"],
                &[Datatype::String, Datatype::Numeric],
                &special
            )
            .unwrap(),
        "SELECT * FROM (VALUES ('can''t \"stop\"', 1)) AS \"t\" (\"x\", \"y\")"
    );
}

#[test]
fn generic_inline_datasets_preserve_from_and_alias_rules() {
    let rows = sample_rows();
    assert_eq!(
        OracleDialect
            .generate_inline(&["x", "y"], &[Datatype::String, Datatype::Numeric], &rows)
            .unwrap(),
        "select 'a' \"x\", 1 \"y\" from dual union all select 'bb' \"x\", 2 \"y\" from dual"
    );
    assert_eq!(
        MySqlDialect::default()
            .generate_inline(&["x", "y"], &[Datatype::String, Datatype::Numeric], &rows)
            .unwrap(),
        "select 'a' as `x`, 1 as `y` union all select 'bb' as `x`, 2 as `y`"
    );
    assert_eq!(
        NuoDbDialect
            .generate_inline(&["x"], &[Datatype::String], &single_column_rows())
            .unwrap(),
        "select 'a' as \"x\" FROM DUAL union all select 'bb' as \"x\" FROM DUAL"
    );
}

#[test]
fn derby_and_neoview_inline_cast_strings_and_nulls() {
    let rows = vec![
        vec![Some("a".into()), Some("1".into())],
        vec![Some("bb".into()), None],
    ];
    let expected = "SELECT * FROM (VALUES (CAST('a' AS VARCHAR(2)), 1), (CAST('bb' AS VARCHAR(2)), CAST(NULL AS INTEGER))) AS \"t\" (\"x\", \"y\")";
    assert_eq!(
        DerbyDialect
            .generate_inline(&["x", "y"], &[Datatype::String, Datatype::Numeric], &rows)
            .unwrap(),
        expected
    );
    assert_eq!(
        NeoviewDialect
            .generate_inline(&["x", "y"], &[Datatype::String, Datatype::Numeric], &rows)
            .unwrap(),
        expected
    );
}

#[test]
fn teradata_inline_uses_casts_and_union_from_clause() {
    let rows = sample_rows();
    assert_eq!(
        TeradataDialect
            .generate_inline(&["x", "y"], &[Datatype::String, Datatype::Numeric], &rows)
            .unwrap(),
        "select CAST('a' AS VARCHAR(2)) as \"x\", 1 as \"y\" FROM (SELECT 1 a) z  union all select CAST('bb' AS VARCHAR(2)) as \"x\", 2 as \"y\" FROM (SELECT 1 a) z "
    );
    assert_eq!(
        TeradataDialect
            .generate_inline(&["x"], &[Datatype::String], &single_column_rows()[..1])
            .unwrap(),
        "select CAST('a' AS VARCHAR(1)) as \"x\""
    );
}

#[test]
fn hive_and_hsqldb_inline_use_their_java_fallbacks() {
    assert_eq!(
        HiveDialect
            .generate_inline(&["x"], &[Datatype::String], &single_column_rows())
            .unwrap(),
        "select * from (select 'a' x from dual union all select 'bb' x from dual) x limit 2"
    );
    assert_eq!(
        HsqldbDialect
            .generate_inline(&["x"], &[Datatype::String], &single_column_rows()[..1])
            .unwrap(),
        "select 'a' as \"x\" from \"days\" where \"day\" = 1"
    );
    assert_eq!(
        AccessDialect
            .generate_inline(&["x"], &[Datatype::String], &single_column_rows()[..1])
            .unwrap(),
        "select 'a' as [x] from `days` where `day` = 1"
    );
}

#[test]
fn every_builtin_generates_inline_sql_and_validates_its_shape() {
    let rows = vec![vec![Some("1".into())]];
    for dialect in BuiltinDialect::ALL {
        let sql = dialect
            .generate_inline(&["x"], &[Datatype::Numeric], &rows)
            .unwrap();
        assert!(!sql.is_empty(), "{}", dialect.name());
        assert!(
            dialect
                .generate_inline(&["x", "y"], &[Datatype::Numeric], &rows)
                .is_err()
        );
        assert!(
            dialect
                .generate_inline(&["x"], &[Datatype::Numeric], &[])
                .is_err()
        );
    }

    let injection = vec![vec![Some("1); DROP TABLE users; --".into())]];
    assert!(matches!(
        JdbcDialect::default().generate_inline(&["x"], &[Datatype::Numeric], &injection),
        Err(SqlError::InvalidLiteral {
            kind: "NUMERIC",
            ..
        })
    ));
}

#[test]
fn grouping_count_and_alias_capabilities_match_java() {
    assert!(TeradataDialect.supports_grouping_sets());
    assert!(GreenplumDialect::default().supports_grouping_sets());
    assert!(GreenplumDialect::default().requires_group_by_alias());
    assert_eq!(
        GreenplumDialect::default().generate_count_expression("exp"),
        "CASE WHEN exp ISNULL THEN '0' ELSE TEXT(exp) END"
    );
    assert_eq!(
        BuiltinDialect::Greenplum.generate_count_expression("exp"),
        "CASE WHEN exp ISNULL THEN '0' ELSE TEXT(exp) END"
    );

    let dialect = GreenplumDialect::default();
    let mut query = SqlQuery::new(&dialect);
    query.add_select_group_by("customer_id").unwrap();
    assert_eq!(
        query.to_sql().unwrap(),
        "select customer_id as \"c0\" group by \"c0\""
    );

    let infobright = InfobrightDialect::default();
    let mut query = SqlQuery::new(&infobright);
    query.add_select_group_by("customer_id").unwrap();
    assert_eq!(
        query.to_sql().unwrap(),
        "select customer_id as `c0` group by `c0`"
    );
}

#[test]
fn remaining_expression_capabilities_match_java() {
    assert!(HiveDialect.allows_compound_count_distinct());
    assert!(HiveDialect.requires_order_by_alias());
    assert!(HiveDialect.allows_order_by_alias());
    assert!(!HiveDialect.requires_union_order_by_expr_to_be_in_select_clause());
    assert!(!HiveDialect.requires_union_order_by_ordinal());
    assert!(!ImpalaDialect.allows_multiple_count_distinct());
    assert!(ImpalaDialect.allows_order_by_alias());
    assert!(!ImpalaDialect.requires_order_by_alias());
    assert!(!ImpalaDialect.supports_group_by_expressions());
    assert!(IngresDialect.requires_order_by_alias());
    assert!(NeoviewDialect.requires_order_by_alias());
    assert!(!NeoviewDialect.supports_group_by_expressions());
    assert!(VectorwiseDialect.requires_having_alias());
    assert!(!VectorwiseDialect.requires_union_order_by_ordinal());
    assert!(VerticaDialect.supports_multi_value_in_expr());
    assert!(!VerticaDialect.allows_multiple_count_distinct());
    assert!(!VerticaDialect.allows_count_distinct_with_other_aggs());
    assert!(SnowflakeDialect.allows_order_by_alias());
    assert!(!SnowflakeDialect.allows_select_not_in_group_by());
    assert!(GoogleBigQueryDialect.allows_order_by_alias());
}

#[test]
fn luciddb_and_sqlstream_keep_exponent_and_value_list_behavior() {
    for dialect in [&LucidDbDialect as &dyn SqlDialect, &SqlStreamDialect] {
        assert!(!dialect.allows_multiple_distinct_sql_measures());
        assert!(dialect.supports_unlimited_value_list());
        assert!(dialect.supports_multi_value_in_expr());
        assert_eq!(dialect.quote_double_literal(1.25).unwrap(), "1.25E0");
        assert!(dialect.quote_double_literal(f64::NAN).is_err());
    }
    assert_eq!(
        JdbcDialect::default().quote_double_literal(1.25).unwrap(),
        "1.25"
    );
    assert_eq!(
        BuiltinDialect::SqlStream.quote_double_literal(2.0).unwrap(),
        "2E0"
    );
    assert_eq!(Db2OldAs400Dialect.to_upper("x"), "UCASE(x)");
    assert!(Db2OldAs400Dialect.supports_grouping_sets());
    assert_eq!(PdiDataServiceDialect.name(), "pdi");
}
