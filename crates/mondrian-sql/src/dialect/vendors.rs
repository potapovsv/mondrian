use super::{
    Datatype, IdentifierQuote, MySqlDialect, PostgreSqlDialect, SqlDialect, ansi_order_item,
    direction, inline, invalid_literal, parse_date_value, parse_timestamp,
    postgresql_regular_expression, quote_double_literal,
    quote_string_with_backslash_escaped_quotes, quote_string_with_escaped_backslashes,
    regex as dialect_regex, version_at_least,
};
use crate::Result;
use std::cmp::Ordering;

macro_rules! define_dialect {
    ($type:ident, $name:literal, $quote:expr $(, $method:item)*) => {
        #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
        pub struct $type;

        impl SqlDialect for $type {
            fn name(&self) -> &'static str {
                $name
            }

            fn identifier_quote(&self) -> IdentifierQuote {
                $quote
            }

            $($method)*
        }
    };
}

macro_rules! mysql_common {
    ($field:ident) => {
        fn identifier_quote(&self) -> IdentifierQuote {
            self.$field.identifier_quote()
        }

        fn quote_string_literal(&self, value: &str) -> String {
            self.$field.quote_string_literal(value)
        }

        fn quote_boolean_literal(&self, value: &str) -> Result<String> {
            self.$field.quote_boolean_literal(value)
        }

        fn allows_from_query(&self) -> bool {
            self.$field.allows_from_query()
        }

        fn requires_alias_for_from_query(&self) -> bool {
            true
        }

        fn requires_having_alias(&self) -> bool {
            true
        }

        fn allows_select_not_in_group_by(&self) -> bool {
            self.$field.allows_select_not_in_group_by()
        }

        fn row_limit_clause(&self, max_rows: u64) -> Option<String> {
            self.$field.row_limit_clause(max_rows)
        }

        fn table_hint(&self, name: &str, value: &str) -> Result<Option<String>> {
            self.$field.table_hint(name, value)
        }

        fn allows_regular_expression_in_where_clause(&self) -> bool {
            true
        }

        fn generate_regular_expression(&self, source: &str, java_regex: &str) -> Option<String> {
            self.$field.generate_regular_expression(source, java_regex)
        }

        fn generate_inline(
            &self,
            column_names: &[&str],
            column_types: &[Datatype],
            rows: &[Vec<Option<String>>],
        ) -> Result<String> {
            self.$field
                .generate_inline(column_names, column_types, rows)
        }
    };
}

macro_rules! postgres_common {
    ($field:ident) => {
        fn identifier_quote(&self) -> IdentifierQuote {
            IdentifierQuote::Double
        }

        fn requires_alias_for_from_query(&self) -> bool {
            true
        }

        fn generate_order_item(
            &self,
            expression: &str,
            nullable: bool,
            ascending: bool,
            collate_nulls_last: bool,
        ) -> String {
            self.$field
                .generate_order_item(expression, nullable, ascending, collate_nulls_last)
        }

        fn row_limit_clause(&self, max_rows: u64) -> Option<String> {
            self.$field.row_limit_clause(max_rows)
        }
    };
}

macro_rules! lucid_common {
    () => {
        fn allows_multiple_distinct_sql_measures(&self) -> bool {
            false
        }

        fn supports_unlimited_value_list(&self) -> bool {
            true
        }

        fn supports_multi_value_in_expr(&self) -> bool {
            true
        }

        fn quote_double_literal(&self, value: f64) -> Result<String> {
            quote_double_literal(value, true)
        }
    };
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MariaDBDialect {
    inner: MySqlDialect,
}

impl MariaDBDialect {
    pub fn new(product_version: impl Into<String>) -> Self {
        Self {
            inner: MySqlDialect::new(product_version),
        }
    }

    pub fn with_select_not_in_group_by(mut self, allowed: bool) -> Self {
        self.inner = self.inner.with_select_not_in_group_by(allowed);
        self
    }

    pub fn product_version(&self) -> &str {
        self.inner.product_version()
    }
}

impl Default for MariaDBDialect {
    fn default() -> Self {
        Self::new("10.11")
    }
}

impl SqlDialect for MariaDBDialect {
    mysql_common!(inner);

    fn name(&self) -> &'static str {
        "mariadb"
    }

    fn allows_compound_count_distinct(&self) -> bool {
        true
    }

    fn requires_order_by_alias(&self) -> bool {
        self.inner.requires_order_by_alias()
    }

    fn allows_order_by_alias(&self) -> bool {
        self.inner.allows_order_by_alias()
    }

    fn supports_multi_value_in_expr(&self) -> bool {
        true
    }

    fn generate_order_item(
        &self,
        expression: &str,
        nullable: bool,
        ascending: bool,
        collate_nulls_last: bool,
    ) -> String {
        self.inner
            .generate_order_item(expression, nullable, ascending, collate_nulls_last)
    }
}

define_dialect!(
    TeradataDialect,
    "teradata",
    IdentifierQuote::Double,
    fn requires_alias_for_from_query(&self) -> bool {
        true
    },
    fn supports_grouping_sets(&self) -> bool {
        true
    },
    fn generate_inline(
        &self,
        column_names: &[&str],
        column_types: &[Datatype],
        rows: &[Vec<Option<String>>],
    ) -> Result<String> {
        let from_clause = (rows.len() > 1).then_some(" FROM (SELECT 1 a) z ");
        inline::generate_generic(self, column_names, column_types, rows, from_clause, true)
    }
);

define_dialect!(
    SybaseDialect,
    "sybase",
    IdentifierQuote::Double,
    fn allows_as(&self) -> bool {
        false
    },
    fn allows_from_query(&self) -> bool {
        false
    },
    fn requires_alias_for_from_query(&self) -> bool {
        true
    },
    fn quote_date_literal(&self, value: &str) -> Result<String> {
        let date = parse_date_value(value)?;
        Ok(self.quote_string_literal(&date.iso()))
    }
);

define_dialect!(
    SnowflakeDialect,
    "snowflake",
    IdentifierQuote::Double,
    fn quote_string_literal(&self, value: &str) -> String {
        quote_string_with_escaped_backslashes(value)
    },
    fn allows_order_by_alias(&self) -> bool {
        true
    },
    fn allows_regular_expression_in_where_clause(&self) -> bool {
        true
    },
    fn generate_regular_expression(&self, source: &str, java_regex: &str) -> Option<String> {
        dialect_regex::validate_java_regex(java_regex)?;
        let cleaned = dialect_regex::clean_unicode_aware_case_flag(java_regex);
        let cleaned = dialect_regex::strip_quote_markers(&cleaned);
        let (pattern, flags) = dialect_regex::extract_embedded_flags(
            &cleaned,
            &[('c', 'c'), ('i', 'i'), ('m', 'm'), ('s', 's')],
        );
        let mut sql = format!(" RLIKE ( {source}, {}", self.quote_string_literal(&pattern));
        if !flags.is_empty() {
            sql.push_str(&format!(", {}", self.quote_string_literal(&flags)));
        }
        sql.push(')');
        Some(sql)
    },
    fn generate_inline(
        &self,
        column_names: &[&str],
        column_types: &[Datatype],
        rows: &[Vec<Option<String>>],
    ) -> Result<String> {
        inline::generate_generic(self, column_names, column_types, rows, None, false)
    }
);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RedshiftDialect {
    inner: PostgreSqlDialect,
}

impl RedshiftDialect {
    pub fn new(product_version: impl Into<String>) -> Self {
        Self {
            inner: PostgreSqlDialect::new(product_version),
        }
    }
}

impl Default for RedshiftDialect {
    fn default() -> Self {
        Self::new("15.0")
    }
}

impl SqlDialect for RedshiftDialect {
    postgres_common!(inner);

    fn name(&self) -> &'static str {
        "redshift"
    }

    fn quote_string_literal(&self, value: &str) -> String {
        quote_string_with_escaped_backslashes(value)
    }

    fn allows_regular_expression_in_where_clause(&self) -> bool {
        true
    }

    fn generate_regular_expression(&self, source: &str, java_regex: &str) -> Option<String> {
        dialect_regex::validate_java_regex(java_regex)?;
        let cleaned = dialect_regex::clean_unicode_aware_case_flag(java_regex);
        let (pattern, flags) = dialect_regex::extract_embedded_flags(&cleaned, &[('i', 'i')]);
        let case_flag = if flags.contains('i') { "i" } else { "c" };
        Some(format!(
            "REGEXP_INSTR({source},{},1,1,0,'{case_flag}') > 0",
            self.quote_string_literal(&pattern)
        ))
    }

    fn generate_inline(
        &self,
        column_names: &[&str],
        column_types: &[Datatype],
        rows: &[Vec<Option<String>>],
    ) -> Result<String> {
        inline::generate_generic(self, column_names, column_types, rows, None, false)
    }
}

define_dialect!(
    ClickHouseDialect,
    "clickhouse",
    IdentifierQuote::Double,
    fn row_limit_clause(&self, max_rows: u64) -> Option<String> {
        Some(format!("LIMIT {max_rows}"))
    },
    fn quote_string_literal(&self, value: &str) -> String {
        quote_string_with_backslash_escaped_quotes(value, true)
    }
);

define_dialect!(
    FirebirdDialect,
    "firebird",
    IdentifierQuote::Double,
    fn allows_as(&self) -> bool {
        false
    },
    fn generate_order_item(
        &self,
        expression: &str,
        nullable: bool,
        ascending: bool,
        collate_nulls_last: bool,
    ) -> String {
        if nullable {
            ansi_order_item(expression, ascending, collate_nulls_last)
        } else {
            direction(expression, ascending)
        }
    }
);

define_dialect!(
    HsqldbDialect,
    "hsqldb",
    IdentifierQuote::Double,
    fn quote_date_literal(&self, value: &str) -> Result<String> {
        let date = parse_date_value(value)?;
        Ok(self.quote_string_literal(&date.iso()))
    },
    fn generate_inline(
        &self,
        column_names: &[&str],
        column_types: &[Datatype],
        rows: &[Vec<Option<String>>],
    ) -> Result<String> {
        inline::generate_generic(
            self,
            column_names,
            column_types,
            rows,
            Some(" from \"days\" where \"day\" = 1"),
            false,
        )
    }
);

define_dialect!(
    HiveDialect,
    "hive",
    IdentifierQuote::None,
    fn allows_compound_count_distinct(&self) -> bool {
        true
    },
    fn requires_alias_for_from_query(&self) -> bool {
        true
    },
    fn requires_order_by_alias(&self) -> bool {
        true
    },
    fn allows_order_by_alias(&self) -> bool {
        true
    },
    fn requires_union_order_by_expr_to_be_in_select_clause(&self) -> bool {
        false
    },
    fn requires_union_order_by_ordinal(&self) -> bool {
        false
    },
    fn allows_as(&self) -> bool {
        false
    },
    fn quote_date_literal(&self, value: &str) -> Result<String> {
        let date = parse_date_value(value)?;
        Ok(self.quote_string_literal(&date.iso()))
    },
    fn quote_timestamp_literal(&self, value: &str) -> Result<String> {
        parse_timestamp(value)?;
        Ok(format!(
            "cast( {} as timestamp )",
            self.quote_string_literal(value)
        ))
    },
    fn generate_order_item(
        &self,
        expression: &str,
        nullable: bool,
        ascending: bool,
        collate_nulls_last: bool,
    ) -> String {
        mysql_order_item(expression, nullable, ascending, collate_nulls_last)
    },
    fn generate_inline(
        &self,
        column_names: &[&str],
        column_types: &[Datatype],
        rows: &[Vec<Option<String>>],
    ) -> Result<String> {
        let inner = inline::generate_generic(
            self,
            column_names,
            column_types,
            rows,
            Some(" from dual"),
            false,
        )?;
        Ok(format!("select * from ({inner}) x limit {}", rows.len()))
    }
);

define_dialect!(
    ImpalaDialect,
    "impala",
    IdentifierQuote::Backtick,
    fn allows_as(&self) -> bool {
        false
    },
    fn allows_multiple_count_distinct(&self) -> bool {
        false
    },
    fn allows_compound_count_distinct(&self) -> bool {
        true
    },
    fn requires_alias_for_from_query(&self) -> bool {
        true
    },
    fn allows_order_by_alias(&self) -> bool {
        true
    },
    fn requires_union_order_by_expr_to_be_in_select_clause(&self) -> bool {
        false
    },
    fn requires_union_order_by_ordinal(&self) -> bool {
        false
    },
    fn supports_group_by_expressions(&self) -> bool {
        false
    },
    fn quote_date_literal(&self, value: &str) -> Result<String> {
        let date = parse_date_value(value)?;
        Ok(self.quote_string_literal(&date.iso()))
    },
    fn quote_timestamp_literal(&self, value: &str) -> Result<String> {
        parse_timestamp(value)?;
        Ok(format!(
            "cast( {} as timestamp )",
            self.quote_string_literal(value)
        ))
    },
    fn quote_string_literal(&self, value: &str) -> String {
        quote_string_with_backslash_escaped_quotes(value, false)
    },
    fn generate_order_item(
        &self,
        expression: &str,
        nullable: bool,
        ascending: bool,
        collate_nulls_last: bool,
    ) -> String {
        let null_value = if nullable && collate_nulls_last { 1 } else { 0 };
        format!(
            "CASE WHEN {expression} IS NULL THEN {null_value} ELSE {} END, {}",
            1 - null_value,
            direction(expression, ascending)
        )
    },
    fn allows_regular_expression_in_where_clause(&self) -> bool {
        true
    },
    fn generate_regular_expression(&self, source: &str, java_regex: &str) -> Option<String> {
        dialect_regex::validate_java_regex(java_regex)?;
        let cleaned = dialect_regex::clean_unicode_aware_case_flag(java_regex);
        let (pattern, flags) = dialect_regex::extract_embedded_flags(&cleaned, &[('i', 'i')]);
        let pattern = dialect_regex::strip_quote_markers(&pattern);
        let cast = format!("cast({source} as string)");
        let insensitive = flags.contains('i');
        let matched = if insensitive {
            format!("UPPER({cast})")
        } else {
            cast.clone()
        };
        let pattern = if insensitive {
            pattern.to_uppercase()
        } else {
            pattern
        };
        Some(format!(
            "{cast} IS NOT NULL AND {matched} REGEXP {}",
            self.quote_string_literal(&pattern)
        ))
    },
    fn generate_inline(
        &self,
        column_names: &[&str],
        column_types: &[Datatype],
        rows: &[Vec<Option<String>>],
    ) -> Result<String> {
        inline::generate_generic(self, column_names, column_types, rows, None, false)
    }
);

define_dialect!(
    InformixDialect,
    "informix",
    IdentifierQuote::None,
    fn allows_from_query(&self) -> bool {
        false
    },
    fn supports_group_by_expressions(&self) -> bool {
        false
    },
    fn generate_order_item(
        &self,
        expression: &str,
        nullable: bool,
        ascending: bool,
        collate_nulls_last: bool,
    ) -> String {
        if nullable {
            ansi_order_item(expression, ascending, collate_nulls_last)
        } else {
            direction(expression, ascending)
        }
    }
);

define_dialect!(
    IngresDialect,
    "ingres",
    IdentifierQuote::Double,
    fn requires_order_by_alias(&self) -> bool {
        true
    },
    fn generate_inline(
        &self,
        column_names: &[&str],
        column_types: &[Datatype],
        rows: &[Vec<Option<String>>],
    ) -> Result<String> {
        inline::generate_generic(self, column_names, column_types, rows, None, false)
    }
);

define_dialect!(
    InterbaseDialect,
    "interbase",
    IdentifierQuote::Double,
    fn allows_as(&self) -> bool {
        false
    },
    fn allows_from_query(&self) -> bool {
        false
    }
);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MonetDbDialect {
    product_version: String,
}

impl MonetDbDialect {
    pub fn new(product_version: impl Into<String>) -> Self {
        Self {
            product_version: product_version.into(),
        }
    }

    pub fn product_version(&self) -> &str {
        &self.product_version
    }

    pub fn compare_versions(&self, left: &str, right: &str) -> Result<Ordering> {
        let left_parts = parse_version_parts(left)?;
        let right_parts = parse_version_parts(right)?;
        for (left, right) in left_parts.iter().zip(&right_parts) {
            let ordering = left.cmp(right);
            if ordering != Ordering::Equal {
                return Ok(ordering);
            }
        }
        Ok(left_parts.len().cmp(&right_parts.len()))
    }
}

impl Default for MonetDbDialect {
    fn default() -> Self {
        Self::new("11.27.5")
    }
}

impl SqlDialect for MonetDbDialect {
    fn name(&self) -> &'static str {
        "monetdb"
    }

    fn identifier_quote(&self) -> IdentifierQuote {
        IdentifierQuote::Double
    }

    fn allows_multiple_distinct_sql_measures(&self) -> bool {
        false
    }

    fn allows_count_distinct(&self) -> bool {
        version_at_least(&self.product_version, &[11, 5, 7])
    }

    fn allows_count_distinct_with_other_aggs(&self) -> bool {
        false
    }

    fn allows_multiple_count_distinct(&self) -> bool {
        false
    }

    fn requires_alias_for_from_query(&self) -> bool {
        true
    }

    fn supports_group_by_expressions(&self) -> bool {
        false
    }

    fn quote_string_literal(&self, value: &str) -> String {
        quote_string_with_escaped_backslashes(value)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetezzaDialect {
    inner: PostgreSqlDialect,
}

impl NetezzaDialect {
    pub fn new(product_version: impl Into<String>) -> Self {
        Self {
            inner: PostgreSqlDialect::new(product_version),
        }
    }
}

impl Default for NetezzaDialect {
    fn default() -> Self {
        Self::new("15.0")
    }
}

impl SqlDialect for NetezzaDialect {
    postgres_common!(inner);

    fn name(&self) -> &'static str {
        "netezza"
    }
}

define_dialect!(
    VerticaDialect,
    "vertica",
    IdentifierQuote::Double,
    fn requires_alias_for_from_query(&self) -> bool {
        true
    },
    fn allows_multiple_count_distinct(&self) -> bool {
        false
    },
    fn allows_count_distinct_with_other_aggs(&self) -> bool {
        false
    },
    fn supports_multi_value_in_expr(&self) -> bool {
        true
    },
    fn allows_regular_expression_in_where_clause(&self) -> bool {
        true
    },
    fn generate_regular_expression(&self, source: &str, java_regex: &str) -> Option<String> {
        dialect_regex::validate_java_regex(java_regex)?;
        let cleaned = dialect_regex::clean_unicode_aware_case_flag(java_regex);
        let cleaned = dialect_regex::strip_quote_markers(&cleaned);
        let (pattern, flags) = dialect_regex::extract_embedded_flags(
            &cleaned,
            &[('c', 'c'), ('i', 'i'), ('m', 'm'), ('x', 'x'), ('s', 'n')],
        );
        let mut sql = format!(
            " REGEXP_LIKE ( CAST ({source} AS VARCHAR), {}",
            self.quote_string_literal(&pattern)
        );
        if !flags.is_empty() {
            sql.push_str(&format!(", {}", self.quote_string_literal(&flags)));
        }
        sql.push(')');
        Some(sql)
    },
    fn generate_inline(
        &self,
        column_names: &[&str],
        column_types: &[Datatype],
        rows: &[Vec<Option<String>>],
    ) -> Result<String> {
        inline::generate_generic(self, column_names, column_types, rows, None, false)
    }
);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GreenplumDialect {
    inner: PostgreSqlDialect,
}

impl GreenplumDialect {
    pub fn new(product_version: impl Into<String>) -> Self {
        Self {
            inner: PostgreSqlDialect::new(product_version),
        }
    }
}

impl Default for GreenplumDialect {
    fn default() -> Self {
        Self::new("3.2")
    }
}

impl SqlDialect for GreenplumDialect {
    postgres_common!(inner);

    fn name(&self) -> &'static str {
        "greenplum"
    }

    fn supports_grouping_sets(&self) -> bool {
        true
    }

    fn requires_group_by_alias(&self) -> bool {
        true
    }

    fn generate_count_expression(&self, expression: &str) -> String {
        self.case_when_else(
            &format!("{expression} ISNULL"),
            "'0'",
            &format!("TEXT({expression})"),
        )
    }

    fn allows_regular_expression_in_where_clause(&self) -> bool {
        version_at_least(self.inner.product_version(), &[3, 2])
    }

    fn generate_regular_expression(&self, source: &str, java_regex: &str) -> Option<String> {
        postgresql_regular_expression(self, source, java_regex)
    }
}

define_dialect!(
    LucidDbDialect,
    "luciddb",
    IdentifierQuote::Double,
    lucid_common! {}
);

define_dialect!(
    NeoviewDialect,
    "neoview",
    IdentifierQuote::Double,
    fn requires_order_by_alias(&self) -> bool {
        true
    },
    fn requires_alias_for_from_query(&self) -> bool {
        true
    },
    fn supports_group_by_expressions(&self) -> bool {
        false
    },
    fn generate_inline(
        &self,
        column_names: &[&str],
        column_types: &[Datatype],
        rows: &[Vec<Option<String>>],
    ) -> Result<String> {
        inline::generate_ansi(self, column_names, column_types, rows, true)
    }
);

define_dialect!(
    NuoDbDialect,
    "nuodb",
    IdentifierQuote::Double,
    fn quote_date_literal(&self, value: &str) -> Result<String> {
        let date = parse_date_value(value)?;
        Ok(format!("DATE({})", self.quote_string_literal(&date.iso())))
    },
    fn generate_inline(
        &self,
        column_names: &[&str],
        column_types: &[Datatype],
        rows: &[Vec<Option<String>>],
    ) -> Result<String> {
        inline::generate_generic(
            self,
            column_names,
            column_types,
            rows,
            Some(" FROM DUAL"),
            false,
        )
    }
);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InfobrightDialect {
    inner: MySqlDialect,
}

impl InfobrightDialect {
    pub fn new(product_version: impl Into<String>) -> Self {
        Self {
            inner: MySqlDialect::new(product_version),
        }
    }

    pub fn with_select_not_in_group_by(mut self, allowed: bool) -> Self {
        self.inner = self.inner.with_select_not_in_group_by(allowed);
        self
    }
}

impl Default for InfobrightDialect {
    fn default() -> Self {
        Self::new("5.1")
    }
}

impl SqlDialect for InfobrightDialect {
    mysql_common!(inner);

    fn name(&self) -> &'static str {
        "infobright"
    }

    fn allows_compound_count_distinct(&self) -> bool {
        false
    }

    fn supports_group_by_expressions(&self) -> bool {
        false
    }

    fn requires_group_by_alias(&self) -> bool {
        true
    }

    fn allows_order_by_alias(&self) -> bool {
        false
    }

    fn requires_order_by_alias(&self) -> bool {
        true
    }

    fn supports_multi_value_in_expr(&self) -> bool {
        false
    }

    fn generate_order_item(
        &self,
        expression: &str,
        _nullable: bool,
        ascending: bool,
        _collate_nulls_last: bool,
    ) -> String {
        direction(expression, ascending)
    }
}

define_dialect!(
    GoogleBigQueryDialect,
    "googlebigquery",
    IdentifierQuote::Backtick,
    fn quote_identifier(&self, value: &str) -> Result<String> {
        let sanitized = value
            .chars()
            .map(|character| if character == ' ' { '_' } else { character })
            .filter(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '_' | '.' | '`')
            })
            .collect::<String>();
        super::quote_identifier(&sanitized, &IdentifierQuote::Backtick)
    },
    fn allows_order_by_alias(&self) -> bool {
        true
    },
    fn quote_string_literal(&self, value: &str) -> String {
        quote_string_with_backslash_escaped_quotes(value, true)
    },
    fn allows_regular_expression_in_where_clause(&self) -> bool {
        true
    },
    fn generate_regular_expression(&self, source: &str, java_regex: &str) -> Option<String> {
        dialect_regex::validate_java_regex(java_regex)?;
        let cleaned = dialect_regex::clean_unicode_aware_case_flag(java_regex);
        let pattern = dialect_regex::strip_quote_markers(&cleaned);
        Some(format!(
            "cast({source} as string) is not null and REGEXP_CONTAINS( cast({source} as string), r{})",
            self.quote_string_literal(&pattern)
        ))
    },
    fn generate_inline(
        &self,
        column_names: &[&str],
        column_types: &[Datatype],
        rows: &[Vec<Option<String>>],
    ) -> Result<String> {
        inline::generate_generic(self, column_names, column_types, rows, None, false)
    }
);

define_dialect!(
    VectorwiseDialect,
    "vectorwise",
    IdentifierQuote::Double,
    fn requires_order_by_alias(&self) -> bool {
        true
    },
    fn requires_having_alias(&self) -> bool {
        true
    },
    fn requires_alias_for_from_query(&self) -> bool {
        true
    },
    fn requires_union_order_by_ordinal(&self) -> bool {
        false
    },
    fn generate_inline(
        &self,
        column_names: &[&str],
        column_types: &[Datatype],
        rows: &[Vec<Option<String>>],
    ) -> Result<String> {
        inline::generate_generic(self, column_names, column_types, rows, None, false)
    }
);

define_dialect!(
    SqlStreamDialect,
    "sqlstream",
    IdentifierQuote::Double,
    lucid_common! {}
);

define_dialect!(PdiDataServiceDialect, "pdi", IdentifierQuote::Double);

define_dialect!(
    Db2OldAs400Dialect,
    "db2_old_as400",
    IdentifierQuote::Double,
    fn to_upper(&self, expression: &str) -> String {
        format!("UCASE({expression})")
    },
    fn supports_grouping_sets(&self) -> bool {
        true
    },
    fn allows_from_query(&self) -> bool {
        false
    }
);

fn mysql_order_item(
    expression: &str,
    nullable: bool,
    ascending: bool,
    collate_nulls_last: bool,
) -> String {
    if !nullable {
        return direction(expression, ascending);
    }
    match (ascending, collate_nulls_last) {
        (true, true) => format!("ISNULL({expression}) ASC, {}", direction(expression, true)),
        (false, true) => direction(expression, false),
        (true, false) => direction(expression, true),
        (false, false) => format!(
            "ISNULL({expression}) DESC, {}",
            direction(expression, false)
        ),
    }
}

fn parse_version_parts(value: &str) -> Result<Vec<u64>> {
    value
        .split('.')
        .map(|part| {
            part.parse::<u64>()
                .map_err(|_| invalid_literal("VERSION", value))
        })
        .collect()
}

#[cfg(test)]
mod tests;
