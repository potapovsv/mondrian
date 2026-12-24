use mondrian_test_support::{
    SqlSplitErrorKind, foodmart_create_script_path, split_mysql_statements,
};

#[test]
fn splits_the_repository_foodmart_script() {
    let path = foodmart_create_script_path();
    let sql = std::fs::read_to_string(&path).unwrap();
    let statements = split_mysql_statements(&sql).unwrap();

    assert_eq!(
        statements,
        [
            "drop database if exists foodmart",
            "create database foodmart",
            "SET @@global.time_zone='-05:00'",
            "SET @@global.default_storage_engine=MEMORY",
            "SET @@global.max_heap_table_size=4294967295",
            "SET @@global.tmp_table_size=4294967295",
        ]
    );
}

#[test]
fn ignores_semicolons_inside_quotes_identifiers_and_comments() {
    let sql = r#"
        -- leading ; comment
        SELECT 'a;''b', "c;""d", `e;``f`; # trailing ; comment
        /* block ; comment */ SELECT 'it\'s;fine';
        SELECT "another;\"value";
        /* comment-only ; statement */;
        # another comment-only statement
    "#;
    let statements = split_mysql_statements(sql).unwrap();

    assert_eq!(statements.len(), 3, "{statements:#?}");
    assert!(statements[0].contains("SELECT 'a;''b', \"c;\"\"d\", `e;``f`"));
    assert!(statements[1].contains("SELECT 'it\\'s;fine'"));
    assert!(statements[2].contains("SELECT \"another;\\\"value\""));
}

#[test]
fn honors_mysql_dash_comment_whitespace_rule() {
    let statements = split_mysql_statements("SELECT 1--2; SELECT 3-- comment ;\n;").unwrap();
    assert_eq!(statements.len(), 2);
    assert_eq!(statements[0], "SELECT 1--2");
    assert!(statements[1].starts_with("SELECT 3-- comment ;"));
}

#[test]
fn preserves_executable_mysql_comments() {
    let statements =
        split_mysql_statements("/*!40101 SET @value='a;b' */; /*+ hint; */ SELECT 1;").unwrap();
    assert_eq!(statements.len(), 2);
    assert_eq!(statements[0], "/*!40101 SET @value='a;b' */");
    assert_eq!(statements[1], "/*+ hint; */ SELECT 1");
}

#[test]
fn reports_unterminated_constructs_with_locations() {
    let cases = [
        (
            "SELECT 1;\n SELECT 'x",
            SqlSplitErrorKind::SingleQuotedString,
            2,
        ),
        ("SELECT \"x", SqlSplitErrorKind::DoubleQuotedString, 1),
        ("SELECT `x", SqlSplitErrorKind::BacktickIdentifier, 1),
        ("SELECT 1; /* x", SqlSplitErrorKind::BlockComment, 1),
    ];
    for (sql, kind, line) in cases {
        let error = split_mysql_statements(sql).unwrap_err();
        assert_eq!(error.kind, kind);
        assert_eq!(error.line, line);
        assert!(error.column > 1);
    }
}

#[test]
fn accepts_unicode_and_escaped_quotes() {
    let statements =
        split_mysql_statements("INSERT INTO t VALUES ('ё;ж', 'a\\\\'); SELECT 1;").unwrap();
    assert_eq!(statements.len(), 2);
    assert!(statements[0].contains("'ё;ж'"));
}
