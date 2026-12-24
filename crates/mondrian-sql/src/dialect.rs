use crate::{Result, SqlError};

mod inline;
mod regex;
mod vendors;

pub use inline::Datatype;
pub use vendors::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IdentifierQuote {
    None,
    Double,
    Backtick,
    Brackets,
    Custom { open: String, close: String },
}

pub trait SqlDialect {
    fn name(&self) -> &'static str;

    fn identifier_quote(&self) -> IdentifierQuote;

    fn quote_identifier(&self, value: &str) -> Result<String> {
        quote_identifier(value, &self.identifier_quote())
    }

    fn quote_qualified_identifier(&self, names: &[&str]) -> Result<String> {
        if names.is_empty() {
            return Err(SqlError::EmptyIdentifier);
        }
        names
            .iter()
            .map(|name| self.quote_identifier(name))
            .collect::<Result<Vec<_>>>()
            .map(|quoted| quoted.join("."))
    }

    fn quote_string_literal(&self, value: &str) -> String {
        single_quote_string(value)
    }

    fn quote_numeric_literal(&self, value: &str) -> Result<String> {
        validate_numeric(value)?;
        Ok(value.to_owned())
    }

    fn quote_boolean_literal(&self, value: &str) -> Result<String> {
        if value.eq_ignore_ascii_case("TRUE") || value.eq_ignore_ascii_case("FALSE") {
            Ok(value.to_owned())
        } else {
            Err(invalid_literal("BOOLEAN", value))
        }
    }

    fn quote_date_literal(&self, value: &str) -> Result<String> {
        let date = parse_date_value(value)?;
        Ok(format!("DATE {}", self.quote_string_literal(&date.iso())))
    }

    fn quote_time_literal(&self, value: &str) -> Result<String> {
        parse_time(value)?;
        Ok(format!("TIME {}", self.quote_string_literal(value)))
    }

    fn quote_timestamp_literal(&self, value: &str) -> Result<String> {
        parse_timestamp(value)?;
        Ok(format!("TIMESTAMP {}", self.quote_string_literal(value)))
    }

    fn quote_double_literal(&self, value: f64) -> Result<String> {
        quote_double_literal(value, false)
    }

    fn to_upper(&self, expression: &str) -> String {
        format!("UPPER({expression})")
    }

    fn case_when_else(&self, condition: &str, then_expr: &str, else_expr: &str) -> String {
        format!("CASE WHEN {condition} THEN {then_expr} ELSE {else_expr} END")
    }

    fn allows_as(&self) -> bool {
        true
    }

    fn allows_from_query(&self) -> bool {
        true
    }

    fn requires_alias_for_from_query(&self) -> bool {
        false
    }

    fn allows_compound_count_distinct(&self) -> bool {
        false
    }

    fn allows_count_distinct(&self) -> bool {
        true
    }

    fn allows_multiple_count_distinct(&self) -> bool {
        self.allows_count_distinct()
    }

    fn allows_multiple_distinct_sql_measures(&self) -> bool {
        self.allows_multiple_count_distinct()
    }

    fn allows_count_distinct_with_other_aggs(&self) -> bool {
        self.allows_count_distinct()
    }

    fn supports_group_by_expressions(&self) -> bool {
        true
    }

    fn supports_grouping_sets(&self) -> bool {
        false
    }

    fn supports_unlimited_value_list(&self) -> bool {
        false
    }

    fn requires_group_by_alias(&self) -> bool {
        false
    }

    fn requires_order_by_alias(&self) -> bool {
        false
    }

    fn requires_having_alias(&self) -> bool {
        false
    }

    fn allows_order_by_alias(&self) -> bool {
        self.requires_order_by_alias()
    }

    fn requires_union_order_by_ordinal(&self) -> bool {
        true
    }

    fn requires_union_order_by_expr_to_be_in_select_clause(&self) -> bool {
        true
    }

    fn supports_multi_value_in_expr(&self) -> bool {
        false
    }

    fn allows_select_not_in_group_by(&self) -> bool {
        false
    }

    fn generate_order_item(
        &self,
        expression: &str,
        nullable: bool,
        ascending: bool,
        collate_nulls_last: bool,
    ) -> String {
        if !nullable {
            return direction(expression, ascending);
        }
        let null_value = if collate_nulls_last { 1 } else { 0 };
        format!(
            "CASE WHEN {expression} IS NULL THEN {null_value} ELSE {} END, {}",
            1 - null_value,
            direction(expression, ascending)
        )
    }

    fn row_limit_clause(&self, _max_rows: u64) -> Option<String> {
        None
    }

    fn supports_limit(&self) -> bool {
        self.row_limit_clause(0).is_some()
    }

    fn table_hint(&self, _name: &str, _value: &str) -> Result<Option<String>> {
        Ok(None)
    }

    fn generate_count_expression(&self, expression: &str) -> String {
        expression.to_owned()
    }

    fn allows_regular_expression_in_where_clause(&self) -> bool {
        false
    }

    fn generate_regular_expression(&self, _source: &str, _java_regex: &str) -> Option<String> {
        None
    }

    fn generate_inline(
        &self,
        column_names: &[&str],
        column_types: &[Datatype],
        rows: &[Vec<Option<String>>],
    ) -> Result<String> {
        inline::generate_ansi(self, column_names, column_types, rows, false)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JdbcDialect {
    identifier_quote: IdentifierQuote,
}

impl JdbcDialect {
    pub fn new(identifier_quote: IdentifierQuote) -> Self {
        Self { identifier_quote }
    }

    pub fn unquoted() -> Self {
        Self::new(IdentifierQuote::None)
    }
}

impl Default for JdbcDialect {
    fn default() -> Self {
        Self::new(IdentifierQuote::Double)
    }
}

impl SqlDialect for JdbcDialect {
    fn name(&self) -> &'static str {
        "jdbc"
    }

    fn identifier_quote(&self) -> IdentifierQuote {
        self.identifier_quote.clone()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MySqlDialect {
    product_version: String,
    select_not_in_group_by: bool,
}

impl MySqlDialect {
    pub fn new(product_version: impl Into<String>) -> Self {
        Self {
            product_version: product_version.into(),
            select_not_in_group_by: false,
        }
    }

    pub fn with_select_not_in_group_by(mut self, allowed: bool) -> Self {
        self.select_not_in_group_by = allowed;
        self
    }

    pub fn product_version(&self) -> &str {
        &self.product_version
    }
}

impl Default for MySqlDialect {
    fn default() -> Self {
        Self::new("8.0")
    }
}

impl SqlDialect for MySqlDialect {
    fn name(&self) -> &'static str {
        "mysql"
    }

    fn identifier_quote(&self) -> IdentifierQuote {
        IdentifierQuote::Backtick
    }

    fn quote_string_literal(&self, value: &str) -> String {
        quote_string_with_escaped_backslashes(value)
    }

    fn quote_boolean_literal(&self, value: &str) -> Result<String> {
        if value == "0" || value == "1" {
            Ok(value.to_owned())
        } else {
            JdbcDialect::default().quote_boolean_literal(value)
        }
    }

    fn requires_alias_for_from_query(&self) -> bool {
        true
    }

    fn allows_from_query(&self) -> bool {
        version_at_least(&self.product_version, &[4, 0])
    }

    fn allows_compound_count_distinct(&self) -> bool {
        true
    }

    fn requires_having_alias(&self) -> bool {
        true
    }

    fn requires_order_by_alias(&self) -> bool {
        version_at_least(&self.product_version, &[5, 7])
    }

    fn supports_multi_value_in_expr(&self) -> bool {
        true
    }

    fn allows_select_not_in_group_by(&self) -> bool {
        self.select_not_in_group_by
    }

    fn generate_order_item(
        &self,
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

    fn row_limit_clause(&self, max_rows: u64) -> Option<String> {
        Some(format!("LIMIT {max_rows}"))
    }

    fn table_hint(&self, name: &str, value: &str) -> Result<Option<String>> {
        mysql_table_hint(self, name, value)
    }

    fn allows_regular_expression_in_where_clause(&self) -> bool {
        true
    }

    fn generate_regular_expression(&self, source: &str, java_regex: &str) -> Option<String> {
        mysql_regular_expression(self, source, java_regex)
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PostgreSqlDialect {
    product_version: String,
}

impl PostgreSqlDialect {
    pub fn new(product_version: impl Into<String>) -> Self {
        Self {
            product_version: product_version.into(),
        }
    }

    pub fn product_version(&self) -> &str {
        &self.product_version
    }
}

impl Default for PostgreSqlDialect {
    fn default() -> Self {
        Self::new("15.0")
    }
}

impl SqlDialect for PostgreSqlDialect {
    fn name(&self) -> &'static str {
        "postgresql"
    }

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
        if nullable && version_at_least(&self.product_version, &[8, 3]) {
            ansi_order_item(expression, ascending, collate_nulls_last)
        } else {
            JdbcDialect::default().generate_order_item(
                expression,
                nullable,
                ascending,
                collate_nulls_last,
            )
        }
    }

    fn row_limit_clause(&self, max_rows: u64) -> Option<String> {
        Some(format!("LIMIT {max_rows}"))
    }

    fn allows_regular_expression_in_where_clause(&self) -> bool {
        true
    }

    fn generate_regular_expression(&self, source: &str, java_regex: &str) -> Option<String> {
        postgresql_regular_expression(self, source, java_regex)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct OracleDialect;

impl SqlDialect for OracleDialect {
    fn name(&self) -> &'static str {
        "oracle"
    }

    fn identifier_quote(&self) -> IdentifierQuote {
        IdentifierQuote::Double
    }

    fn allows_as(&self) -> bool {
        false
    }

    fn supports_grouping_sets(&self) -> bool {
        true
    }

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

    fn allows_regular_expression_in_where_clause(&self) -> bool {
        true
    }

    fn generate_regular_expression(&self, source: &str, java_regex: &str) -> Option<String> {
        oracle_regular_expression(self, source, java_regex)
    }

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
            Some(" from dual"),
            false,
        )
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MicrosoftSqlServerDialect;

impl SqlDialect for MicrosoftSqlServerDialect {
    fn name(&self) -> &'static str {
        "mssql"
    }

    fn identifier_quote(&self) -> IdentifierQuote {
        IdentifierQuote::Brackets
    }

    fn requires_alias_for_from_query(&self) -> bool {
        true
    }

    fn requires_union_order_by_ordinal(&self) -> bool {
        false
    }

    fn quote_boolean_literal(&self, value: &str) -> Result<String> {
        let trimmed = value.trim();
        if trimmed.eq_ignore_ascii_case("TRUE")
            || trimmed.eq_ignore_ascii_case("FALSE")
            || trimmed == "1"
            || trimmed == "0"
        {
            Ok(self.quote_string_literal(value))
        } else {
            Err(invalid_literal("BOOLEAN", value))
        }
    }

    fn quote_date_literal(&self, value: &str) -> Result<String> {
        let date = parse_date_value(value)?;
        Ok(format!(
            "CONVERT(DATE, '{:04}{:02}{:02}', 112)",
            date.year, date.month, date.day
        ))
    }

    fn quote_timestamp_literal(&self, value: &str) -> Result<String> {
        parse_timestamp(value)?;
        Ok(format!("CONVERT(datetime, '{value}', 120)"))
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

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AccessDialect;

impl SqlDialect for AccessDialect {
    fn name(&self) -> &'static str {
        "access"
    }

    fn identifier_quote(&self) -> IdentifierQuote {
        IdentifierQuote::Brackets
    }

    fn to_upper(&self, expression: &str) -> String {
        format!("UCASE({expression})")
    }

    fn case_when_else(&self, condition: &str, then_expr: &str, else_expr: &str) -> String {
        format!("IIF({condition},{then_expr},{else_expr})")
    }

    fn quote_date_literal(&self, value: &str) -> Result<String> {
        let date = parse_date_value(value)?;
        Ok(format!("#{}/{}/{}#", date.month, date.day, date.year))
    }

    fn allows_count_distinct(&self) -> bool {
        false
    }

    fn generate_order_item(
        &self,
        expression: &str,
        nullable: bool,
        ascending: bool,
        collate_nulls_last: bool,
    ) -> String {
        if !nullable {
            return direction(expression, ascending);
        }
        let null_value = if collate_nulls_last { 1 } else { 0 };
        format!(
            "Iif({expression} IS NULL, {null_value}, {}), {}",
            1 - null_value,
            direction(expression, ascending)
        )
    }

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
            Some(" from `days` where `day` = 1"),
            false,
        )
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Db2Dialect;

impl SqlDialect for Db2Dialect {
    fn name(&self) -> &'static str {
        "db2"
    }

    fn identifier_quote(&self) -> IdentifierQuote {
        IdentifierQuote::Double
    }

    fn to_upper(&self, expression: &str) -> String {
        format!("UCASE({expression})")
    }

    fn supports_grouping_sets(&self) -> bool {
        true
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DerbyDialect;

impl SqlDialect for DerbyDialect {
    fn name(&self) -> &'static str {
        "derby"
    }

    fn identifier_quote(&self) -> IdentifierQuote {
        IdentifierQuote::Double
    }

    fn quote_date_literal(&self, value: &str) -> Result<String> {
        let date = parse_date_value(value)?;
        Ok(format!("DATE({})", self.quote_string_literal(&date.iso())))
    }

    fn requires_alias_for_from_query(&self) -> bool {
        true
    }

    fn allows_multiple_count_distinct(&self) -> bool {
        false
    }

    fn supports_group_by_expressions(&self) -> bool {
        false
    }

    fn generate_inline(
        &self,
        column_names: &[&str],
        column_types: &[Datatype],
        rows: &[Vec<Option<String>>],
    ) -> Result<String> {
        inline::generate_ansi(self, column_names, column_types, rows, true)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BuiltinDialect {
    Jdbc,
    MySql,
    PostgreSql,
    Oracle,
    MicrosoftSqlServer,
    Access,
    Db2,
    Derby,
    MariaDB,
    Teradata,
    Sybase,
    Snowflake,
    Redshift,
    ClickHouse,
    Firebird,
    Hsqldb,
    Hive,
    Impala,
    Informix,
    Ingres,
    Interbase,
    MonetDb,
    Netezza,
    Vertica,
    Greenplum,
    LucidDb,
    Neoview,
    NuoDb,
    Infobright,
    GoogleBigQuery,
    Vectorwise,
    SqlStream,
    PdiDataService,
    Db2OldAs400,
}

impl BuiltinDialect {
    pub const ALL: [Self; 34] = [
        Self::Jdbc,
        Self::MySql,
        Self::PostgreSql,
        Self::Oracle,
        Self::MicrosoftSqlServer,
        Self::Access,
        Self::Db2,
        Self::Derby,
        Self::MariaDB,
        Self::Teradata,
        Self::Sybase,
        Self::Snowflake,
        Self::Redshift,
        Self::ClickHouse,
        Self::Firebird,
        Self::Hsqldb,
        Self::Hive,
        Self::Impala,
        Self::Informix,
        Self::Ingres,
        Self::Interbase,
        Self::MonetDb,
        Self::Netezza,
        Self::Vertica,
        Self::Greenplum,
        Self::LucidDb,
        Self::Neoview,
        Self::NuoDb,
        Self::Infobright,
        Self::GoogleBigQuery,
        Self::Vectorwise,
        Self::SqlStream,
        Self::PdiDataService,
        Self::Db2OldAs400,
    ];

    pub fn from_name(name: &str) -> Option<Self> {
        let normalized: String = name
            .trim()
            .chars()
            .filter(|character| !matches!(character, ' ' | '_' | '-' | '(' | ')'))
            .flat_map(char::to_lowercase)
            .collect();
        match normalized.as_str() {
            "jdbc" | "generic" | "ansi" => Some(Self::Jdbc),
            "mysql" => Some(Self::MySql),
            "postgresql" | "postgres" | "pgsql" => Some(Self::PostgreSql),
            "oracle" => Some(Self::Oracle),
            "mssql" | "microsoftsqlserver" | "sqlserver" => Some(Self::MicrosoftSqlServer),
            "access" | "msaccess" | "microsoftaccess" => Some(Self::Access),
            "db2" | "db2as400" => Some(Self::Db2),
            "derby" | "apachederby" => Some(Self::Derby),
            "mariadb" => Some(Self::MariaDB),
            "teradata" => Some(Self::Teradata),
            "sybase" | "adaptiveserver" | "sqlanywhere" => Some(Self::Sybase),
            "snowflake" => Some(Self::Snowflake),
            "redshift" => Some(Self::Redshift),
            "clickhouse" => Some(Self::ClickHouse),
            "firebird" => Some(Self::Firebird),
            "hsqldb" | "hsql" => Some(Self::Hsqldb),
            "hive" | "apachehive" => Some(Self::Hive),
            "impala" => Some(Self::Impala),
            "informix" => Some(Self::Informix),
            "ingres" => Some(Self::Ingres),
            "interbase" => Some(Self::Interbase),
            "monetdb" => Some(Self::MonetDb),
            "netezza" => Some(Self::Netezza),
            "vertica" | "verticadatabase" => Some(Self::Vertica),
            "greenplum" => Some(Self::Greenplum),
            "luciddb" | "optiq" => Some(Self::LucidDb),
            "neoview" | "hpneoview" => Some(Self::Neoview),
            "nuodb" => Some(Self::NuoDb),
            "infobright" | "mysqlinfobright" => Some(Self::Infobright),
            "googlebigquery" | "bigquery" => Some(Self::GoogleBigQuery),
            "vectorwise" => Some(Self::Vectorwise),
            "sqlstream" => Some(Self::SqlStream),
            "pdi" | "pdidataservice" => Some(Self::PdiDataService),
            "db2oldas400" | "db2as400old" => Some(Self::Db2OldAs400),
            _ => None,
        }
    }
}

macro_rules! dispatch_builtin {
    ($self:expr, $method:ident($($argument:expr),*)) => {
        match $self {
            BuiltinDialect::Jdbc => JdbcDialect::default().$method($($argument),*),
            BuiltinDialect::MySql => MySqlDialect::default().$method($($argument),*),
            BuiltinDialect::PostgreSql => PostgreSqlDialect::default().$method($($argument),*),
            BuiltinDialect::Oracle => OracleDialect.$method($($argument),*),
            BuiltinDialect::MicrosoftSqlServer => {
                MicrosoftSqlServerDialect.$method($($argument),*)
            }
            BuiltinDialect::Access => AccessDialect.$method($($argument),*),
            BuiltinDialect::Db2 => Db2Dialect.$method($($argument),*),
            BuiltinDialect::Derby => DerbyDialect.$method($($argument),*),
            BuiltinDialect::MariaDB => MariaDBDialect::default().$method($($argument),*),
            BuiltinDialect::Teradata => TeradataDialect.$method($($argument),*),
            BuiltinDialect::Sybase => SybaseDialect.$method($($argument),*),
            BuiltinDialect::Snowflake => SnowflakeDialect.$method($($argument),*),
            BuiltinDialect::Redshift => RedshiftDialect::default().$method($($argument),*),
            BuiltinDialect::ClickHouse => ClickHouseDialect.$method($($argument),*),
            BuiltinDialect::Firebird => FirebirdDialect.$method($($argument),*),
            BuiltinDialect::Hsqldb => HsqldbDialect.$method($($argument),*),
            BuiltinDialect::Hive => HiveDialect.$method($($argument),*),
            BuiltinDialect::Impala => ImpalaDialect.$method($($argument),*),
            BuiltinDialect::Informix => InformixDialect.$method($($argument),*),
            BuiltinDialect::Ingres => IngresDialect.$method($($argument),*),
            BuiltinDialect::Interbase => InterbaseDialect.$method($($argument),*),
            BuiltinDialect::MonetDb => MonetDbDialect::default().$method($($argument),*),
            BuiltinDialect::Netezza => NetezzaDialect::default().$method($($argument),*),
            BuiltinDialect::Vertica => VerticaDialect.$method($($argument),*),
            BuiltinDialect::Greenplum => GreenplumDialect::default().$method($($argument),*),
            BuiltinDialect::LucidDb => LucidDbDialect.$method($($argument),*),
            BuiltinDialect::Neoview => NeoviewDialect.$method($($argument),*),
            BuiltinDialect::NuoDb => NuoDbDialect.$method($($argument),*),
            BuiltinDialect::Infobright => InfobrightDialect::default().$method($($argument),*),
            BuiltinDialect::GoogleBigQuery => GoogleBigQueryDialect.$method($($argument),*),
            BuiltinDialect::Vectorwise => VectorwiseDialect.$method($($argument),*),
            BuiltinDialect::SqlStream => SqlStreamDialect.$method($($argument),*),
            BuiltinDialect::PdiDataService => PdiDataServiceDialect.$method($($argument),*),
            BuiltinDialect::Db2OldAs400 => Db2OldAs400Dialect.$method($($argument),*),
        }
    };
}

impl SqlDialect for BuiltinDialect {
    fn name(&self) -> &'static str {
        dispatch_builtin!(*self, name())
    }

    fn identifier_quote(&self) -> IdentifierQuote {
        dispatch_builtin!(*self, identifier_quote())
    }

    fn quote_identifier(&self, value: &str) -> Result<String> {
        dispatch_builtin!(*self, quote_identifier(value))
    }

    fn quote_string_literal(&self, value: &str) -> String {
        dispatch_builtin!(*self, quote_string_literal(value))
    }

    fn quote_boolean_literal(&self, value: &str) -> Result<String> {
        dispatch_builtin!(*self, quote_boolean_literal(value))
    }

    fn quote_date_literal(&self, value: &str) -> Result<String> {
        dispatch_builtin!(*self, quote_date_literal(value))
    }

    fn quote_timestamp_literal(&self, value: &str) -> Result<String> {
        dispatch_builtin!(*self, quote_timestamp_literal(value))
    }

    fn quote_double_literal(&self, value: f64) -> Result<String> {
        dispatch_builtin!(*self, quote_double_literal(value))
    }

    fn to_upper(&self, expression: &str) -> String {
        dispatch_builtin!(*self, to_upper(expression))
    }

    fn case_when_else(&self, condition: &str, then_expr: &str, else_expr: &str) -> String {
        dispatch_builtin!(*self, case_when_else(condition, then_expr, else_expr))
    }

    fn allows_as(&self) -> bool {
        dispatch_builtin!(*self, allows_as())
    }

    fn allows_from_query(&self) -> bool {
        dispatch_builtin!(*self, allows_from_query())
    }

    fn requires_alias_for_from_query(&self) -> bool {
        dispatch_builtin!(*self, requires_alias_for_from_query())
    }

    fn allows_compound_count_distinct(&self) -> bool {
        dispatch_builtin!(*self, allows_compound_count_distinct())
    }

    fn allows_count_distinct(&self) -> bool {
        dispatch_builtin!(*self, allows_count_distinct())
    }

    fn allows_multiple_count_distinct(&self) -> bool {
        dispatch_builtin!(*self, allows_multiple_count_distinct())
    }

    fn allows_multiple_distinct_sql_measures(&self) -> bool {
        dispatch_builtin!(*self, allows_multiple_distinct_sql_measures())
    }

    fn allows_count_distinct_with_other_aggs(&self) -> bool {
        dispatch_builtin!(*self, allows_count_distinct_with_other_aggs())
    }

    fn supports_group_by_expressions(&self) -> bool {
        dispatch_builtin!(*self, supports_group_by_expressions())
    }

    fn supports_grouping_sets(&self) -> bool {
        dispatch_builtin!(*self, supports_grouping_sets())
    }

    fn supports_unlimited_value_list(&self) -> bool {
        dispatch_builtin!(*self, supports_unlimited_value_list())
    }

    fn requires_group_by_alias(&self) -> bool {
        dispatch_builtin!(*self, requires_group_by_alias())
    }

    fn requires_order_by_alias(&self) -> bool {
        dispatch_builtin!(*self, requires_order_by_alias())
    }

    fn allows_order_by_alias(&self) -> bool {
        dispatch_builtin!(*self, allows_order_by_alias())
    }

    fn requires_having_alias(&self) -> bool {
        dispatch_builtin!(*self, requires_having_alias())
    }

    fn requires_union_order_by_ordinal(&self) -> bool {
        dispatch_builtin!(*self, requires_union_order_by_ordinal())
    }

    fn requires_union_order_by_expr_to_be_in_select_clause(&self) -> bool {
        dispatch_builtin!(*self, requires_union_order_by_expr_to_be_in_select_clause())
    }

    fn supports_multi_value_in_expr(&self) -> bool {
        dispatch_builtin!(*self, supports_multi_value_in_expr())
    }

    fn allows_select_not_in_group_by(&self) -> bool {
        dispatch_builtin!(*self, allows_select_not_in_group_by())
    }

    fn generate_order_item(
        &self,
        expression: &str,
        nullable: bool,
        ascending: bool,
        collate_nulls_last: bool,
    ) -> String {
        dispatch_builtin!(
            *self,
            generate_order_item(expression, nullable, ascending, collate_nulls_last)
        )
    }

    fn row_limit_clause(&self, max_rows: u64) -> Option<String> {
        dispatch_builtin!(*self, row_limit_clause(max_rows))
    }

    fn table_hint(&self, name: &str, value: &str) -> Result<Option<String>> {
        dispatch_builtin!(*self, table_hint(name, value))
    }

    fn generate_count_expression(&self, expression: &str) -> String {
        dispatch_builtin!(*self, generate_count_expression(expression))
    }

    fn allows_regular_expression_in_where_clause(&self) -> bool {
        dispatch_builtin!(*self, allows_regular_expression_in_where_clause())
    }

    fn generate_regular_expression(&self, source: &str, java_regex: &str) -> Option<String> {
        dispatch_builtin!(*self, generate_regular_expression(source, java_regex))
    }

    fn generate_inline(
        &self,
        column_names: &[&str],
        column_types: &[Datatype],
        rows: &[Vec<Option<String>>],
    ) -> Result<String> {
        dispatch_builtin!(*self, generate_inline(column_names, column_types, rows))
    }
}

fn quote_identifier(value: &str, quote: &IdentifierQuote) -> Result<String> {
    validate_identifier(value)?;
    match quote {
        IdentifierQuote::None => Ok(value.to_owned()),
        IdentifierQuote::Double => Ok(delimit_identifier(value, "\"", "\"")),
        IdentifierQuote::Backtick => Ok(delimit_identifier(value, "`", "`")),
        IdentifierQuote::Brackets => Ok(delimit_identifier(value, "[", "]")),
        IdentifierQuote::Custom { open, close } => {
            if open.is_empty() || close.is_empty() {
                Err(SqlError::InvalidIdentifierQuote)
            } else {
                Ok(delimit_identifier(value, open, close))
            }
        }
    }
}

fn validate_identifier(value: &str) -> Result<()> {
    if value.is_empty() {
        Err(SqlError::EmptyIdentifier)
    } else if value.contains('\0') {
        Err(SqlError::InvalidIdentifier(value.to_owned()))
    } else {
        Ok(())
    }
}

fn delimit_identifier(value: &str, open: &str, close: &str) -> String {
    let escaped = value.replace(close, &close.repeat(2));
    format!("{open}{escaped}{close}")
}

fn single_quote_string(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn quote_string_with_escaped_backslashes(value: &str) -> String {
    single_quote_string(&value.replace('\\', "\\\\"))
}

fn quote_string_with_backslash_escaped_quotes(value: &str, escape_backslashes: bool) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('\'');
    for character in value.chars() {
        match character {
            '\\' if escape_backslashes => quoted.push_str("\\\\"),
            '\'' => quoted.push_str("\\'"),
            _ => quoted.push(character),
        }
    }
    quoted.push('\'');
    quoted
}

fn quote_double_literal(value: f64, exponent_required: bool) -> Result<String> {
    if !value.is_finite() {
        return Err(invalid_literal("DOUBLE", &value.to_string()));
    }
    let mut rendered = value.to_string().replace('e', "E");
    if exponent_required && !rendered.contains('E') {
        rendered.push_str("E0");
    }
    Ok(rendered)
}

fn mysql_table_hint<D: SqlDialect + ?Sized>(
    dialect: &D,
    name: &str,
    value: &str,
) -> Result<Option<String>> {
    if name != "force_index" {
        return Ok(None);
    }
    let index = if is_bare_identifier(value) {
        value.to_owned()
    } else {
        dialect.quote_identifier(value)?
    };
    Ok(Some(format!(" FORCE INDEX ({index})")))
}

fn mysql_regular_expression<D: SqlDialect + ?Sized>(
    dialect: &D,
    source: &str,
    java_regex: &str,
) -> Option<String> {
    regex::validate_java_regex(java_regex)?;
    let cleaned = regex::clean_unicode_aware_case_flag(java_regex);
    let (pattern, flags) = regex::extract_embedded_flags(&cleaned, &[('i', 'i')]);
    let pattern = regex::strip_quote_markers(&pattern);
    let insensitive = flags.contains('i');
    let matched = if insensitive {
        format!("UPPER({source})")
    } else {
        source.to_owned()
    };
    let pattern = if insensitive {
        pattern.to_uppercase()
    } else {
        pattern
    };
    Some(format!(
        "{source} IS NOT NULL AND {matched} REGEXP {}",
        dialect.quote_string_literal(&pattern)
    ))
}

fn postgresql_regular_expression<D: SqlDialect + ?Sized>(
    dialect: &D,
    source: &str,
    java_regex: &str,
) -> Option<String> {
    regex::validate_java_regex(java_regex)?;
    let cleaned = regex::clean_unicode_aware_case_flag(java_regex);
    let pattern = regex::strip_quote_markers(&cleaned);
    Some(format!(
        "cast({source} as text) is not null and cast({source} as text) ~ {}",
        dialect.quote_string_literal(&pattern)
    ))
}

fn oracle_regular_expression<D: SqlDialect + ?Sized>(
    dialect: &D,
    source: &str,
    java_regex: &str,
) -> Option<String> {
    regex::validate_java_regex(java_regex)?;
    let cleaned = regex::clean_unicode_aware_case_flag(java_regex);
    let (pattern, flags) =
        regex::extract_embedded_flags(&cleaned, &[('c', 'c'), ('i', 'i'), ('m', 'm')]);
    let pattern = regex::strip_quote_markers(&pattern);
    Some(format!(
        "{source} IS NOT NULL AND REGEXP_LIKE({source}, {}, {})",
        dialect.quote_string_literal(&pattern),
        dialect.quote_string_literal(&flags)
    ))
}

fn validate_numeric(value: &str) -> Result<()> {
    let bytes = value.as_bytes();
    let mut index = 0;
    if bytes
        .first()
        .is_some_and(|byte| matches!(*byte, b'+' | b'-'))
    {
        index += 1;
    }
    let mut mantissa_digits = 0;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
        mantissa_digits += 1;
    }
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
            mantissa_digits += 1;
        }
    }
    if mantissa_digits == 0 {
        return Err(invalid_literal("NUMERIC", value));
    }
    if bytes
        .get(index)
        .is_some_and(|byte| matches!(*byte, b'e' | b'E'))
    {
        index += 1;
        if bytes
            .get(index)
            .is_some_and(|byte| matches!(*byte, b'+' | b'-'))
        {
            index += 1;
        }
        let exponent_start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if exponent_start == index {
            return Err(invalid_literal("NUMERIC", value));
        }
    }
    if index == bytes.len() {
        Ok(())
    } else {
        Err(invalid_literal("NUMERIC", value))
    }
}

fn invalid_literal(kind: &'static str, value: &str) -> SqlError {
    SqlError::InvalidLiteral {
        kind,
        value: value.to_owned(),
    }
}

fn direction(expression: &str, ascending: bool) -> String {
    format!("{expression} {}", if ascending { "ASC" } else { "DESC" })
}

fn ansi_order_item(expression: &str, ascending: bool, collate_nulls_last: bool) -> String {
    format!(
        "{} NULLS {}",
        direction(expression, ascending),
        if collate_nulls_last { "LAST" } else { "FIRST" }
    )
}

fn is_bare_identifier(value: &str) -> bool {
    let mut characters = value.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn version_at_least(version: &str, required: &[u64]) -> bool {
    let actual = version
        .split(|character: char| !character.is_ascii_digit())
        .filter(|component| !component.is_empty())
        .filter_map(|component| component.parse::<u64>().ok())
        .collect::<Vec<_>>();
    for (index, required_component) in required.iter().enumerate() {
        let actual_component = actual.get(index).copied().unwrap_or(0);
        match actual_component.cmp(required_component) {
            std::cmp::Ordering::Greater => return true,
            std::cmp::Ordering::Less => return false,
            std::cmp::Ordering::Equal => {}
        }
    }
    true
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct DateParts {
    year: u32,
    month: u32,
    day: u32,
}

impl DateParts {
    fn iso(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

fn parse_date_value(value: &str) -> Result<DateParts> {
    parse_date(value).or_else(|_| {
        parse_timestamp(value)
            .map(|timestamp| timestamp.0)
            .map_err(|_| invalid_literal("DATE", value))
    })
}

fn parse_date(value: &str) -> Result<DateParts> {
    let bytes = value.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 4 | 7) || byte.is_ascii_digit())
    {
        return Err(invalid_literal("DATE", value));
    }
    let year = parse_decimal(&value[0..4]);
    let month = parse_decimal(&value[5..7]);
    let day = parse_decimal(&value[8..10]);
    if year == 0 || !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return Err(invalid_literal("DATE", value));
    }
    Ok(DateParts { year, month, day })
}

fn parse_time(value: &str) -> Result<()> {
    let bytes = value.as_bytes();
    if bytes.len() != 8
        || bytes[2] != b':'
        || bytes[5] != b':'
        || !bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 2 | 5) || byte.is_ascii_digit())
    {
        return Err(invalid_literal("TIME", value));
    }
    let hour = parse_decimal(&value[0..2]);
    let minute = parse_decimal(&value[3..5]);
    let second = parse_decimal(&value[6..8]);
    if hour > 23 || minute > 59 || second > 59 {
        return Err(invalid_literal("TIME", value));
    }
    Ok(())
}

fn parse_timestamp(value: &str) -> Result<(DateParts, &str)> {
    if value.len() < 19 || value.as_bytes().get(10) != Some(&b' ') {
        return Err(invalid_literal("TIMESTAMP", value));
    }
    let date = parse_date(&value[0..10]).map_err(|_| invalid_literal("TIMESTAMP", value))?;
    parse_time(&value[11..19]).map_err(|_| invalid_literal("TIMESTAMP", value))?;
    let fraction = &value[19..];
    if !fraction.is_empty()
        && (!fraction.starts_with('.')
            || fraction.len() == 1
            || fraction.len() > 10
            || !fraction[1..].bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Err(invalid_literal("TIMESTAMP", value));
    }
    Ok((date, value))
}

fn parse_decimal(value: &str) -> u32 {
    value
        .bytes()
        .fold(0, |result, byte| result * 10 + u32::from(byte - b'0'))
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => 0,
    }
}

#[cfg(test)]
mod tests;
