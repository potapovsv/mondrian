use super::*;

#[test]
fn builtin_registry_accepts_java_and_jdbc_names() {
    for dialect in BuiltinDialect::ALL {
        assert_eq!(BuiltinDialect::from_name(dialect.name()), Some(dialect));
    }
    assert_eq!(
        BuiltinDialect::from_name(" Microsoft SQL Server "),
        Some(BuiltinDialect::MicrosoftSqlServer)
    );
    assert_eq!(
        BuiltinDialect::from_name("Apache-Derby"),
        Some(BuiltinDialect::Derby)
    );
    assert_eq!(
        BuiltinDialect::from_name("postgres"),
        Some(BuiltinDialect::PostgreSql)
    );
    assert_eq!(
        BuiltinDialect::from_name("generic"),
        Some(BuiltinDialect::Jdbc)
    );
    assert_eq!(BuiltinDialect::from_name("unknown"), None);
}

#[test]
fn quotes_each_identifier_component_and_escapes_delimiters() {
    let postgres = PostgreSqlDialect::default();
    assert_eq!(
        postgres
            .quote_qualified_identifier(&["table.one", "field.one"])
            .unwrap(),
        r#""table.one"."field.one""#
    );
    assert_eq!(
        postgres.quote_identifier(r#"odd"name"#).unwrap(),
        r#""odd""name""#
    );
    assert_eq!(
        postgres
            .quote_identifier(r#"x"; DROP TABLE "users"; --"#)
            .unwrap(),
        r#""x""; DROP TABLE ""users""; --""#
    );

    let mysql = MySqlDialect::default();
    assert_eq!(mysql.quote_identifier("a`b").unwrap(), "`a``b`");

    let access = AccessDialect;
    assert_eq!(
        access
            .quote_identifier("x]; DROP TABLE [users]; --")
            .unwrap(),
        "[x]]; DROP TABLE [users]]; --]"
    );
    assert_eq!(access.quote_identifier("emp").unwrap(), "[emp]");

    let custom = JdbcDialect::new(IdentifierQuote::Custom {
        open: "<".into(),
        close: ">".into(),
    });
    assert_eq!(custom.quote_identifier("a>b").unwrap(), "<a>>b>");
}

#[test]
fn rejects_empty_and_nul_identifiers_instead_of_emitting_broken_sql() {
    let dialect = JdbcDialect::default();
    assert_eq!(dialect.quote_identifier(""), Err(SqlError::EmptyIdentifier));
    assert!(matches!(
        dialect.quote_identifier("a\0b"),
        Err(SqlError::InvalidIdentifier(_))
    ));
    assert_eq!(
        dialect.quote_qualified_identifier(&[]),
        Err(SqlError::EmptyIdentifier)
    );
}

#[test]
fn string_literals_escape_quotes_and_mysql_backslashes() {
    let jdbc = JdbcDialect::default();
    assert_eq!(
        jdbc.quote_string_literal("can't \"stop\""),
        "'can''t \"stop\"'"
    );
    let injection = "x'; DROP TABLE users; --";
    assert_eq!(
        jdbc.quote_string_literal(injection),
        "'x''; DROP TABLE users; --'"
    );

    let mysql = MySqlDialect::default();
    assert_eq!(
        mysql.quote_string_literal("back\\slash 'oops'"),
        "'back\\\\slash ''oops'''"
    );
    assert_eq!(
        mysql.quote_string_literal("\\'; DROP TABLE users; --"),
        "'\\\\''; DROP TABLE users; --'"
    );
}

#[test]
fn numeric_literals_accept_sql_numbers_and_reject_injection() {
    let dialect = JdbcDialect::default();
    for value in ["0", "+1", "-1.", ".5", "-1.25", "1e10", "1.2E-10"] {
        assert_eq!(dialect.quote_numeric_literal(value).unwrap(), value);
    }
    for value in ["", "NaN", "1 2", "0x10", "1e", "1; DROP TABLE users", "1--"] {
        assert!(matches!(
            dialect.quote_numeric_literal(value),
            Err(SqlError::InvalidLiteral {
                kind: "NUMERIC",
                ..
            })
        ));
    }
}

#[test]
fn boolean_literals_match_jdbc_mysql_and_sql_server_rules() {
    let jdbc = JdbcDialect::default();
    assert_eq!(jdbc.quote_boolean_literal("True").unwrap(), "True");
    assert_eq!(jdbc.quote_boolean_literal("False").unwrap(), "False");
    assert!(jdbc.quote_boolean_literal("1").is_err());
    assert!(jdbc.quote_boolean_literal("0").is_err());

    let mysql = MySqlDialect::default();
    assert_eq!(mysql.quote_boolean_literal("1").unwrap(), "1");
    assert_eq!(mysql.quote_boolean_literal("0").unwrap(), "0");
    assert_eq!(mysql.quote_boolean_literal("TRUE").unwrap(), "TRUE");

    let mssql = MicrosoftSqlServerDialect;
    assert_eq!(mssql.quote_boolean_literal("True").unwrap(), "'True'");
    assert_eq!(mssql.quote_boolean_literal("1").unwrap(), "'1'");
    assert_eq!(mssql.quote_boolean_literal(" 0 ").unwrap(), "' 0 '");
    for dialect in [&jdbc as &dyn SqlDialect, &mysql, &mssql] {
        assert!(
            dialect
                .quote_boolean_literal("true'; DELETE FROM t; --")
                .is_err()
        );
    }
}

#[test]
fn temporal_literals_match_java_dialects() {
    let jdbc = JdbcDialect::default();
    assert_eq!(
        jdbc.quote_date_literal("2003-12-12").unwrap(),
        "DATE '2003-12-12'"
    );
    assert_eq!(
        jdbc.quote_date_literal("2007-01-15 00:00:00.0").unwrap(),
        "DATE '2007-01-15'"
    );
    assert_eq!(
        jdbc.quote_time_literal("12:34:56").unwrap(),
        "TIME '12:34:56'"
    );
    assert_eq!(
        jdbc.quote_timestamp_literal("1969-03-17 12:34:56.123")
            .unwrap(),
        "TIMESTAMP '1969-03-17 12:34:56.123'"
    );

    assert_eq!(
        MicrosoftSqlServerDialect
            .quote_date_literal("2008-01-23")
            .unwrap(),
        "CONVERT(DATE, '20080123', 112)"
    );
    assert_eq!(
        MicrosoftSqlServerDialect
            .quote_timestamp_literal("2008-01-23 12:34:56.0")
            .unwrap(),
        "CONVERT(datetime, '2008-01-23 12:34:56.0', 120)"
    );
    assert_eq!(
        AccessDialect.quote_date_literal("2008-01-23").unwrap(),
        "#1/23/2008#"
    );
    assert_eq!(
        DerbyDialect.quote_date_literal("2008-01-23").unwrap(),
        "DATE('2008-01-23')"
    );
}

#[test]
fn temporal_literals_validate_dates_and_block_injection() {
    let jdbc = JdbcDialect::default();
    assert_eq!(
        jdbc.quote_date_literal("2000-02-29").unwrap(),
        "DATE '2000-02-29'"
    );
    for value in ["1900-02-29", "2001-02-29", "2001-13-01", "2001-01-32"] {
        assert!(jdbc.quote_date_literal(value).is_err());
    }
    assert!(jdbc.quote_time_literal("24:00:00").is_err());
    assert!(jdbc.quote_timestamp_literal("2001-01-01T00:00:00").is_err());
    assert!(
        jdbc.quote_date_literal("2001-01-01'); DROP TABLE users; --")
            .is_err()
    );
    assert!(
        MicrosoftSqlServerDialect
            .quote_timestamp_literal("2001-01-01 00:00:00', 120); DROP TABLE users; --")
            .is_err()
    );
}

#[test]
fn null_ordering_matches_generic_and_vendor_specific_sql() {
    let jdbc = JdbcDialect::default();
    assert_eq!(
        jdbc.generate_order_item("expr", true, true, true),
        "CASE WHEN expr IS NULL THEN 1 ELSE 0 END, expr ASC"
    );
    assert_eq!(
        jdbc.generate_order_item("expr", true, false, false),
        "CASE WHEN expr IS NULL THEN 0 ELSE 1 END, expr DESC"
    );
    assert_eq!(
        jdbc.generate_order_item("expr", false, true, true),
        "expr ASC"
    );

    let mysql = MySqlDialect::default();
    assert_eq!(
        mysql.generate_order_item("expr", true, true, true),
        "ISNULL(expr) ASC, expr ASC"
    );
    assert_eq!(
        mysql.generate_order_item("expr", true, false, true),
        "expr DESC"
    );
    assert_eq!(
        mysql.generate_order_item("expr", true, true, false),
        "expr ASC"
    );
    assert_eq!(
        mysql.generate_order_item("expr", true, false, false),
        "ISNULL(expr) DESC, expr DESC"
    );

    let postgres = PostgreSqlDialect::default();
    assert_eq!(
        postgres.generate_order_item("expr", true, true, true),
        "expr ASC NULLS LAST"
    );
    assert_eq!(
        OracleDialect.generate_order_item("expr", true, false, false),
        "expr DESC NULLS FIRST"
    );
    assert_eq!(
        AccessDialect.generate_order_item("expr", true, true, true),
        "Iif(expr IS NULL, 1, 0), expr ASC"
    );
}

#[test]
fn version_specific_mysql_and_postgres_behavior_is_numeric() {
    assert!(!MySqlDialect::new("3.23").allows_from_query());
    assert!(MySqlDialect::new("4.0").allows_from_query());
    assert!(!MySqlDialect::new("5.6").requires_order_by_alias());
    assert!(MySqlDialect::new("5.7").requires_order_by_alias());
    assert!(MySqlDialect::new("10.0").requires_order_by_alias());
    assert!(
        MySqlDialect::new("8.0")
            .with_select_not_in_group_by(true)
            .allows_select_not_in_group_by()
    );

    let old_postgres = PostgreSqlDialect::new("8.2");
    assert_eq!(
        old_postgres.generate_order_item("expr", true, true, true),
        "CASE WHEN expr IS NULL THEN 1 ELSE 0 END, expr ASC"
    );
    assert_eq!(
        PostgreSqlDialect::new("8.3").generate_order_item("expr", true, true, true),
        "expr ASC NULLS LAST"
    );
}

#[test]
fn exposes_dialect_capabilities_used_by_query_planning() {
    assert!(MySqlDialect::default().allows_compound_count_distinct());
    assert!(MySqlDialect::default().supports_multi_value_in_expr());
    assert!(MySqlDialect::default().requires_having_alias());
    assert!(!AccessDialect.allows_count_distinct());
    assert!(!AccessDialect.allows_multiple_count_distinct());
    assert!(!DerbyDialect.allows_multiple_count_distinct());
    assert!(!DerbyDialect.supports_group_by_expressions());
    assert!(Db2Dialect.supports_grouping_sets());
    assert!(OracleDialect.supports_grouping_sets());
    assert!(!PostgreSqlDialect::default().supports_grouping_sets());
    assert!(!MicrosoftSqlServerDialect.requires_union_order_by_ordinal());
    assert!(MySqlDialect::default().supports_limit());
    assert!(PostgreSqlDialect::default().supports_limit());
    assert!(!OracleDialect.supports_limit());
    assert_eq!(Db2Dialect.to_upper("x"), "UCASE(x)");
    assert_eq!(AccessDialect.case_when_else("b", "1", "0"), "IIF(b,1,0)");
}
