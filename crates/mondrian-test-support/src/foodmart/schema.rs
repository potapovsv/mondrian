use super::insert::{FoodMartDataError, FoodMartValue, InsertStatement, read_insert_statements};
use std::collections::HashMap;
use std::io::BufRead;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MySqlColumnType {
    Integer,
    BigInteger,
    SmallInteger,
    Decimal { precision: u8, scale: u8 },
    Real,
    Boolean,
    String { length: u32 },
    Text,
    Date,
    DateTime,
}

impl MySqlColumnType {
    pub fn as_sql(&self) -> String {
        match self {
            Self::Integer => "INTEGER".to_owned(),
            Self::BigInteger => "BIGINT".to_owned(),
            Self::SmallInteger => "SMALLINT".to_owned(),
            Self::Decimal { precision, scale } => format!("DECIMAL({precision},{scale})"),
            Self::Real => "REAL".to_owned(),
            Self::Boolean => "TINYINT(1)".to_owned(),
            Self::String { length } => format!("VARCHAR({length})"),
            Self::Text => "TEXT".to_owned(),
            Self::Date => "DATE".to_owned(),
            Self::DateTime => "DATETIME".to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnSchema {
    pub name: String,
    pub data_type: MySqlColumnType,
    pub nullable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexSchema {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableSchema {
    pub name: String,
    pub columns: Vec<ColumnSchema>,
    pub indexes: Vec<IndexSchema>,
    pub row_count: u64,
}

impl TableSchema {
    pub fn create_table_sql(&self, if_not_exists: bool) -> String {
        let mut sql = String::from("CREATE TABLE ");
        sql.push_str(&quote_identifier(&self.name));
        if if_not_exists {
            sql.push_str(" IF NOT EXISTS");
        }
        sql.push_str(" (\n");
        for (index, column) in self.columns.iter().enumerate() {
            if index > 0 {
                sql.push_str(",\n");
            }
            sql.push_str("  ");
            sql.push_str(&quote_identifier(&column.name));
            sql.push(' ');
            sql.push_str(&column.data_type.as_sql());
            if !column.nullable {
                sql.push_str(" NOT NULL");
            }
        }

        let mut primary_key_used = false;
        for index in &self.indexes {
            let primary = index.unique
                && index.columns.len() == 1
                && !primary_key_used
                && self
                    .columns
                    .iter()
                    .find(|column| column.name.eq_ignore_ascii_case(&index.columns[0]))
                    .is_some_and(|column| !column.nullable);
            sql.push_str(",\n  ");
            if primary {
                primary_key_used = true;
                sql.push_str("PRIMARY KEY");
            } else {
                if index.unique {
                    sql.push_str("UNIQUE ");
                }
                sql.push_str("KEY ");
                sql.push_str(&quote_identifier(&index.name));
            }
            sql.push_str(" (");
            for (column_index, column) in index.columns.iter().enumerate() {
                if column_index > 0 {
                    sql.push_str(", ");
                }
                sql.push_str(&quote_identifier(column));
            }
            sql.push(')');
        }
        sql.push_str("\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4");
        sql
    }

    pub fn drop_table_sql(&self) -> String {
        format!("DROP TABLE IF EXISTS {}", quote_identifier(&self.name))
    }
}

pub(crate) fn quote_identifier(identifier: &str) -> String {
    format!("`{}`", identifier.replace('`', "``"))
}

pub fn analyze_foodmart<R: BufRead>(reader: R) -> Result<Vec<TableSchema>, FoodMartDataError> {
    let mut tables: Vec<TableBuilder> = Vec::new();
    let mut by_name = HashMap::new();
    for statement in read_insert_statements(reader) {
        let statement = statement?;
        let key = statement.table.to_ascii_lowercase();
        let table_index = match by_name.get(&key) {
            Some(index) => *index,
            None => {
                let index = tables.len();
                by_name.insert(key, index);
                tables.push(TableBuilder::new(&statement));
                index
            }
        };
        tables[table_index].observe(&statement)?;
    }
    tables.into_iter().map(TableBuilder::finish).collect()
}

struct TableBuilder {
    name: String,
    columns: Vec<ColumnBuilder>,
    indexes: Vec<IndexSchema>,
    row_count: u64,
}

impl TableBuilder {
    fn new(statement: &InsertStatement) -> Self {
        let columns = statement
            .columns
            .iter()
            .map(|name| ColumnBuilder::new(&statement.table, name))
            .collect();
        let indexes = java_indexes(&statement.table)
            .iter()
            .map(|(name, unique, columns)| IndexSchema {
                name: (*name).to_owned(),
                columns: columns.iter().map(|column| (*column).to_owned()).collect(),
                unique: *unique,
            })
            .collect();
        Self {
            name: statement.table.clone(),
            columns,
            indexes,
            row_count: 0,
        }
    }

    fn observe(&mut self, statement: &InsertStatement) -> Result<(), FoodMartDataError> {
        if self.columns.len() != statement.columns.len()
            || !self
                .columns
                .iter()
                .zip(&statement.columns)
                .all(|(left, right)| left.name.eq_ignore_ascii_case(right))
        {
            return Err(schema_error(
                statement,
                "column names or order changed within the table",
            ));
        }
        for (column, value) in self.columns.iter_mut().zip(&statement.values) {
            column.observe(value);
        }
        self.row_count += 1;
        Ok(())
    }

    fn finish(mut self) -> Result<TableSchema, FoodMartDataError> {
        self.indexes.retain(|index| {
            index.columns.iter().all(|indexed_column| {
                self.columns
                    .iter()
                    .any(|column| column.name.eq_ignore_ascii_case(indexed_column))
            })
        });
        let columns = self
            .columns
            .into_iter()
            .map(ColumnBuilder::finish)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|message| FoodMartDataError::Schema {
                line: 1,
                table: self.name.clone(),
                message,
            })?;
        Ok(TableSchema {
            name: self.name,
            columns,
            indexes: self.indexes,
            row_count: self.row_count,
        })
    }
}

struct ColumnBuilder {
    name: String,
    data_type: Option<MySqlColumnType>,
    nullable: bool,
    string_length: u32,
    integer_digits: u8,
    fraction_digits: u8,
    requires_bigint: bool,
}

impl ColumnBuilder {
    fn new(table: &str, name: &str) -> Self {
        let java_type = java_column(table, name);
        let mut builder = Self {
            name: name.to_owned(),
            data_type: java_type.map(|(_, data_type, _)| data_type.mysql_type()),
            nullable: java_type.is_some_and(|(_, _, nullable)| nullable),
            string_length: 0,
            integer_digits: 0,
            fraction_digits: 0,
            requires_bigint: false,
        };
        if java_type.is_some_and(|(_, data_type, _)| matches!(data_type, LogicalType::Currency)) {
            builder.integer_digits = 6;
            builder.fraction_digits = 4;
        }
        builder
    }

    fn observe(&mut self, value: &FoodMartValue) {
        match value {
            FoodMartValue::Null => {
                self.nullable = true;
                return;
            }
            FoodMartValue::String(value) => self.observe_string(value),
            FoodMartValue::Integer(value) => self.observe_integer(*value),
            FoodMartValue::Decimal(value) => self.observe_decimal(*value),
            FoodMartValue::Boolean(value) => self.observe_boolean(*value),
        }
        if matches!(&self.data_type, Some(MySqlColumnType::Decimal { .. })) {
            self.data_type = Some(self.decimal_type());
        }
    }

    fn observe_string(&mut self, value: &str) {
        let length = value.chars().count().min(u32::MAX as usize) as u32;
        self.string_length = self.string_length.max(length);
        let observed = if is_date(value) {
            MySqlColumnType::Date
        } else if is_datetime(value) {
            MySqlColumnType::DateTime
        } else {
            MySqlColumnType::String { length }
        };
        self.data_type = Some(match self.data_type.take() {
            None => observed,
            Some(MySqlColumnType::Text) => MySqlColumnType::Text,
            Some(MySqlColumnType::String { length: current }) => MySqlColumnType::String {
                length: current.max(length),
            },
            Some(MySqlColumnType::Date) => match observed {
                MySqlColumnType::Date => MySqlColumnType::Date,
                MySqlColumnType::DateTime => MySqlColumnType::DateTime,
                _ => self.string_type(10),
            },
            Some(MySqlColumnType::DateTime) => match observed {
                MySqlColumnType::Date | MySqlColumnType::DateTime => MySqlColumnType::DateTime,
                _ => self.string_type(23),
            },
            Some(_) => self.string_type(1),
        });
    }

    fn observe_integer(&mut self, value: i64) {
        self.requires_bigint |= i32::try_from(value).is_err();
        self.integer_digits = self
            .integer_digits
            .max(value.unsigned_abs().to_string().len().min(u8::MAX as usize) as u8);
        self.data_type = Some(match self.data_type.take() {
            None => self.integer_type(),
            Some(MySqlColumnType::SmallInteger) if i16::try_from(value).is_ok() => {
                MySqlColumnType::SmallInteger
            }
            Some(MySqlColumnType::SmallInteger) => self.integer_type(),
            Some(MySqlColumnType::Integer) if !self.requires_bigint => MySqlColumnType::Integer,
            Some(MySqlColumnType::Integer | MySqlColumnType::BigInteger) => {
                MySqlColumnType::BigInteger
            }
            Some(MySqlColumnType::Decimal { .. }) => self.decimal_type(),
            Some(MySqlColumnType::Real) => MySqlColumnType::Real,
            Some(MySqlColumnType::Boolean) if matches!(value, 0 | 1) => MySqlColumnType::Boolean,
            Some(MySqlColumnType::Boolean) => self.integer_type(),
            Some(MySqlColumnType::String { length }) => MySqlColumnType::String { length },
            Some(MySqlColumnType::Text) => MySqlColumnType::Text,
            Some(MySqlColumnType::Date | MySqlColumnType::DateTime) => self.string_type(23),
        });
    }

    fn observe_decimal(&mut self, value: rust_decimal::Decimal) {
        let scale = value.scale().min(u8::MAX as u32) as u8;
        let integer = value.abs().trunc();
        let digits = if integer.is_zero() {
            1
        } else {
            integer.to_string().len().min(u8::MAX as usize) as u8
        };
        self.integer_digits = self.integer_digits.max(digits);
        self.fraction_digits = self.fraction_digits.max(scale);
        self.data_type = Some(match self.data_type.take() {
            Some(MySqlColumnType::Real) => MySqlColumnType::Real,
            Some(MySqlColumnType::String { length }) => MySqlColumnType::String { length },
            Some(MySqlColumnType::Text) => MySqlColumnType::Text,
            Some(MySqlColumnType::Date | MySqlColumnType::DateTime) => self.string_type(23),
            _ => self.decimal_type(),
        });
    }

    fn observe_boolean(&mut self, _value: bool) {
        self.data_type = Some(match self.data_type.take() {
            None | Some(MySqlColumnType::Boolean) => MySqlColumnType::Boolean,
            Some(MySqlColumnType::String { length }) => MySqlColumnType::String { length },
            Some(MySqlColumnType::Text) => MySqlColumnType::Text,
            Some(MySqlColumnType::SmallInteger) => MySqlColumnType::SmallInteger,
            Some(MySqlColumnType::Integer) => MySqlColumnType::Integer,
            Some(MySqlColumnType::BigInteger) => MySqlColumnType::BigInteger,
            Some(_) => MySqlColumnType::Boolean,
        });
    }

    fn integer_type(&self) -> MySqlColumnType {
        if self.requires_bigint {
            MySqlColumnType::BigInteger
        } else {
            MySqlColumnType::Integer
        }
    }

    fn decimal_type(&self) -> MySqlColumnType {
        MySqlColumnType::Decimal {
            precision: self
                .integer_digits
                .saturating_add(self.fraction_digits)
                .max(self.fraction_digits.saturating_add(1)),
            scale: self.fraction_digits,
        }
    }

    fn string_type(&self, minimum: u32) -> MySqlColumnType {
        let length = self.string_length.max(minimum).max(1);
        if length > 16_383 {
            MySqlColumnType::Text
        } else {
            MySqlColumnType::String { length }
        }
    }

    fn finish(self) -> Result<ColumnSchema, String> {
        let data_type = match self.data_type {
            None => MySqlColumnType::String { length: 255 },
            Some(MySqlColumnType::String { length }) if length > 16_383 => MySqlColumnType::Text,
            Some(MySqlColumnType::String { length }) => MySqlColumnType::String {
                length: length.max(1),
            },
            Some(data_type) => data_type,
        };
        if let MySqlColumnType::Decimal { precision, scale } = &data_type {
            if *precision > 65 || *scale > 30 || scale > precision {
                return Err(format!(
                    "column `{}` requires unsupported DECIMAL({precision},{scale})",
                    self.name
                ));
            }
        }
        Ok(ColumnSchema {
            name: self.name,
            data_type,
            nullable: self.nullable,
        })
    }
}

fn schema_error(statement: &InsertStatement, message: impl Into<String>) -> FoodMartDataError {
    FoodMartDataError::Schema {
        line: statement.line,
        table: statement.table.clone(),
        message: message.into(),
    }
}

fn is_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let Some(year) = decimal_component(value, 0, 4) else {
        return false;
    };
    let Some(month) = decimal_component(value, 5, 2) else {
        return false;
    };
    let Some(day) = decimal_component(value, 8, 2) else {
        return false;
    };
    if !(1..=12).contains(&month) {
        return false;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    (1..=days[(month - 1) as usize]).contains(&day)
}

fn is_datetime(value: &str) -> bool {
    if value.len() < 19
        || !value.get(..10).is_some_and(is_date)
        || !matches!(value.as_bytes()[10], b' ' | b'T')
        || value.as_bytes()[13] != b':'
        || value.as_bytes()[16] != b':'
    {
        return false;
    }
    let valid_time = decimal_component(value, 11, 2).is_some_and(|hour| hour < 24)
        && decimal_component(value, 14, 2).is_some_and(|minute| minute < 60)
        && decimal_component(value, 17, 2).is_some_and(|second| second < 60);
    if !valid_time {
        return false;
    }
    if value.len() == 19 {
        return true;
    }
    value.as_bytes()[19] == b'.'
        && value.len() > 20
        && value.as_bytes()[20..].iter().all(u8::is_ascii_digit)
}

fn decimal_component(value: &str, start: usize, length: usize) -> Option<u32> {
    let bytes = value.as_bytes().get(start..start + length)?;
    if bytes.iter().all(u8::is_ascii_digit) {
        std::str::from_utf8(bytes).ok()?.parse().ok()
    } else {
        None
    }
}

#[derive(Clone, Copy)]
enum LogicalType {
    Integer,
    Currency,
    Smallint,
    Varchar30,
    Varchar60,
    Varchar255,
    Real,
    Boolean,
    Bigint,
    Date,
    Timestamp,
}

impl LogicalType {
    fn mysql_type(self) -> MySqlColumnType {
        match self {
            Self::Integer => MySqlColumnType::Integer,
            Self::Currency => MySqlColumnType::Decimal {
                precision: 10,
                scale: 4,
            },
            Self::Smallint => MySqlColumnType::SmallInteger,
            Self::Varchar30 => MySqlColumnType::String { length: 30 },
            Self::Varchar60 => MySqlColumnType::String { length: 60 },
            Self::Varchar255 => MySqlColumnType::String { length: 255 },
            Self::Real => MySqlColumnType::Real,
            Self::Boolean => MySqlColumnType::Boolean,
            Self::Bigint => MySqlColumnType::BigInteger,
            Self::Date => MySqlColumnType::Date,
            Self::Timestamp => MySqlColumnType::DateTime,
        }
    }
}

type JavaColumn = (&'static str, LogicalType, bool);

fn java_column(table: &str, column: &str) -> Option<JavaColumn> {
    java_columns(table)
        .iter()
        .find(|(name, _, _)| name.eq_ignore_ascii_case(column))
        .copied()
}

fn java_columns(table: &str) -> &'static [JavaColumn] {
    use LogicalType::{
        Bigint, Boolean, Currency, Date, Integer, Real, Smallint, Timestamp, Varchar30, Varchar60,
        Varchar255,
    };
    match table {
        "sales_fact_1997" | "sales_fact_1998" | "sales_fact_dec_1998" => &[
            ("product_id", Integer, false),
            ("time_id", Integer, false),
            ("customer_id", Integer, false),
            ("promotion_id", Integer, false),
            ("store_id", Integer, false),
            ("store_sales", Currency, false),
            ("store_cost", Currency, false),
            ("unit_sales", Currency, false),
        ],
        "inventory_fact_1997" | "inventory_fact_1998" => &[
            ("product_id", Integer, false),
            ("time_id", Integer, true),
            ("warehouse_id", Integer, true),
            ("store_id", Integer, true),
            ("units_ordered", Integer, true),
            ("units_shipped", Integer, true),
            ("warehouse_sales", Currency, true),
            ("warehouse_cost", Currency, true),
            ("supply_time", Smallint, true),
            ("store_invoice", Currency, true),
        ],
        "currency" => &[
            ("currency_id", Integer, false),
            ("date", Date, false),
            ("currency", Varchar30, false),
            ("conversion_ratio", Currency, false),
        ],
        "account" => &[
            ("account_id", Integer, false),
            ("account_parent", Integer, true),
            ("account_description", Varchar30, true),
            ("account_type", Varchar30, false),
            ("account_rollup", Varchar30, false),
            ("Custom_Members", Varchar255, true),
        ],
        "category" => &[
            ("category_id", Varchar30, false),
            ("category_parent", Varchar30, true),
            ("category_description", Varchar30, false),
            ("category_rollup", Varchar30, true),
        ],
        "customer" => &[
            ("customer_id", Integer, false),
            ("account_num", Bigint, false),
            ("lname", Varchar30, false),
            ("fname", Varchar30, false),
            ("mi", Varchar30, true),
            ("address1", Varchar30, true),
            ("address2", Varchar30, true),
            ("address3", Varchar30, true),
            ("address4", Varchar30, true),
            ("city", Varchar30, true),
            ("state_province", Varchar30, true),
            ("postal_code", Varchar30, false),
            ("country", Varchar30, false),
            ("customer_region_id", Integer, false),
            ("phone1", Varchar30, false),
            ("phone2", Varchar30, false),
            ("birthdate", Date, false),
            ("marital_status", Varchar30, false),
            ("yearly_income", Varchar30, false),
            ("gender", Varchar30, false),
            ("total_children", Smallint, false),
            ("num_children_at_home", Smallint, false),
            ("education", Varchar30, false),
            ("date_accnt_opened", Date, false),
            ("member_card", Varchar30, true),
            ("occupation", Varchar30, true),
            ("houseowner", Varchar30, true),
            ("num_cars_owned", Integer, true),
            ("fullname", Varchar60, false),
        ],
        "days" => &[("day", Integer, false), ("week_day", Varchar30, false)],
        "department" => &[
            ("department_id", Integer, false),
            ("department_description", Varchar30, false),
        ],
        "employee" => &[
            ("employee_id", Integer, false),
            ("full_name", Varchar30, false),
            ("first_name", Varchar30, false),
            ("last_name", Varchar30, false),
            ("position_id", Integer, true),
            ("position_title", Varchar30, true),
            ("store_id", Integer, false),
            ("department_id", Integer, false),
            ("birth_date", Date, false),
            ("hire_date", Timestamp, true),
            ("end_date", Timestamp, true),
            ("salary", Currency, false),
            ("supervisor_id", Integer, true),
            ("education_level", Varchar30, false),
            ("marital_status", Varchar30, false),
            ("gender", Varchar30, false),
            ("management_role", Varchar30, true),
        ],
        "employee_closure" => &[
            ("employee_id", Integer, false),
            ("supervisor_id", Integer, false),
            ("distance", Integer, true),
        ],
        "expense_fact" => &[
            ("store_id", Integer, false),
            ("account_id", Integer, false),
            ("exp_date", Timestamp, false),
            ("time_id", Integer, false),
            ("category_id", Varchar30, false),
            ("currency_id", Integer, false),
            ("amount", Currency, false),
        ],
        "position" => &[
            ("position_id", Integer, false),
            ("position_title", Varchar30, false),
            ("pay_type", Varchar30, false),
            ("min_scale", Currency, false),
            ("max_scale", Currency, false),
            ("management_role", Varchar30, false),
        ],
        "product" => &[
            ("product_class_id", Integer, false),
            ("product_id", Integer, false),
            ("brand_name", Varchar60, true),
            ("product_name", Varchar60, false),
            ("SKU", Bigint, false),
            ("SRP", Currency, true),
            ("gross_weight", Real, true),
            ("net_weight", Real, true),
            ("recyclable_package", Boolean, true),
            ("low_fat", Boolean, true),
            ("units_per_case", Smallint, true),
            ("cases_per_pallet", Smallint, true),
            ("shelf_width", Real, true),
            ("shelf_height", Real, true),
            ("shelf_depth", Real, true),
        ],
        "product_class" => &[
            ("product_class_id", Integer, false),
            ("product_subcategory", Varchar30, true),
            ("product_category", Varchar30, true),
            ("product_department", Varchar30, true),
            ("product_family", Varchar30, true),
        ],
        "promotion" => &[
            ("promotion_id", Integer, false),
            ("promotion_district_id", Integer, true),
            ("promotion_name", Varchar30, true),
            ("media_type", Varchar30, true),
            ("cost", Currency, true),
            ("start_date", Timestamp, true),
            ("end_date", Timestamp, true),
        ],
        "region" => &[
            ("region_id", Integer, false),
            ("sales_city", Varchar30, true),
            ("sales_state_province", Varchar30, true),
            ("sales_district", Varchar30, true),
            ("sales_region", Varchar30, true),
            ("sales_country", Varchar30, true),
            ("sales_district_id", Integer, true),
        ],
        "reserve_employee" => &[
            ("employee_id", Integer, false),
            ("full_name", Varchar30, false),
            ("first_name", Varchar30, false),
            ("last_name", Varchar30, false),
            ("position_id", Integer, true),
            ("position_title", Varchar30, true),
            ("store_id", Integer, false),
            ("department_id", Integer, false),
            ("birth_date", Timestamp, false),
            ("hire_date", Timestamp, true),
            ("end_date", Timestamp, true),
            ("salary", Currency, false),
            ("supervisor_id", Integer, true),
            ("education_level", Varchar30, false),
            ("marital_status", Varchar30, false),
            ("gender", Varchar30, false),
        ],
        "salary" => &[
            ("pay_date", Timestamp, false),
            ("employee_id", Integer, false),
            ("department_id", Integer, false),
            ("currency_id", Integer, false),
            ("salary_paid", Currency, false),
            ("overtime_paid", Currency, false),
            ("vacation_accrued", Real, false),
            ("vacation_used", Real, false),
        ],
        "store" | "store_ragged" => &[
            ("store_id", Integer, false),
            ("store_type", Varchar30, true),
            ("region_id", Integer, true),
            ("store_name", Varchar30, true),
            ("store_number", Integer, true),
            ("store_street_address", Varchar30, true),
            ("store_city", Varchar30, true),
            ("store_state", Varchar30, true),
            ("store_postal_code", Varchar30, true),
            ("store_country", Varchar30, true),
            ("store_manager", Varchar30, true),
            ("store_phone", Varchar30, true),
            ("store_fax", Varchar30, true),
            ("first_opened_date", Timestamp, true),
            ("last_remodel_date", Timestamp, true),
            ("store_sqft", Integer, true),
            ("grocery_sqft", Integer, true),
            ("frozen_sqft", Integer, true),
            ("meat_sqft", Integer, true),
            ("coffee_bar", Boolean, true),
            ("video_store", Boolean, true),
            ("salad_bar", Boolean, true),
            ("prepared_food", Boolean, true),
            ("florist", Boolean, true),
        ],
        "time_by_day" => &[
            ("time_id", Integer, false),
            ("the_date", Timestamp, true),
            ("the_day", Varchar30, true),
            ("the_month", Varchar30, true),
            ("the_year", Smallint, true),
            ("day_of_month", Smallint, true),
            ("week_of_year", Integer, true),
            ("month_of_year", Smallint, true),
            ("quarter", Varchar30, true),
            ("fiscal_period", Varchar30, true),
        ],
        "warehouse" => &[
            ("warehouse_id", Integer, false),
            ("warehouse_class_id", Integer, true),
            ("stores_id", Integer, true),
            ("warehouse_name", Varchar60, true),
            ("wa_address1", Varchar30, true),
            ("wa_address2", Varchar30, true),
            ("wa_address3", Varchar30, true),
            ("wa_address4", Varchar30, true),
            ("warehouse_city", Varchar30, true),
            ("warehouse_state_province", Varchar30, true),
            ("warehouse_postal_code", Varchar30, true),
            ("warehouse_country", Varchar30, true),
            ("warehouse_owner_name", Varchar30, true),
            ("warehouse_phone", Varchar30, true),
            ("warehouse_fax", Varchar30, true),
        ],
        "warehouse_class" => &[
            ("warehouse_class_id", Integer, false),
            ("description", Varchar30, true),
        ],
        _ => &[],
    }
}

type JavaIndex = (&'static str, bool, &'static [&'static str]);

fn java_indexes(table: &str) -> &'static [JavaIndex] {
    match table {
        "account" => &[
            ("i_account_id", true, &["account_id"]),
            ("i_account_parent", false, &["account_parent"]),
        ],
        "category" => &[
            ("i_category_id", true, &["category_id"]),
            ("i_category_parent", false, &["category_parent"]),
        ],
        "currency" => &[("i_currency", true, &["currency_id", "date"])],
        "customer" => &[
            ("i_cust_acct_num", false, &["account_num"]),
            ("i_customer_fname", false, &["fname"]),
            ("i_customer_lname", false, &["lname"]),
            ("i_cust_child_home", false, &["num_children_at_home"]),
            ("i_customer_id", true, &["customer_id"]),
            ("i_cust_postal_code", false, &["postal_code"]),
            ("i_cust_region_id", false, &["customer_region_id"]),
        ],
        "department" => &[("i_department_id", true, &["department_id"])],
        "employee" => &[
            ("i_employee_id", true, &["employee_id"]),
            ("i_empl_dept_id", false, &["department_id"]),
            ("i_empl_store_id", false, &["store_id"]),
            ("i_empl_super_id", false, &["supervisor_id"]),
        ],
        "employee_closure" => &[
            ("i_empl_closure", true, &["supervisor_id", "employee_id"]),
            ("i_empl_closure_emp", false, &["employee_id"]),
        ],
        "expense_fact" => &[
            ("i_expense_store_id", false, &["store_id"]),
            ("i_expense_acct_id", false, &["account_id"]),
            ("i_expense_time_id", false, &["time_id"]),
        ],
        "inventory_fact_1997" => &[
            ("i_inv_97_prod_id", false, &["product_id"]),
            ("i_inv_97_store_id", false, &["store_id"]),
            ("i_inv_97_time_id", false, &["time_id"]),
            ("i_inv_97_wrhse_id", false, &["warehouse_id"]),
        ],
        "inventory_fact_1998" => &[
            ("i_inv_98_prod_id", false, &["product_id"]),
            ("i_inv_98_store_id", false, &["store_id"]),
            ("i_inv_98_time_id", false, &["time_id"]),
            ("i_inv_98_wrhse_id", false, &["warehouse_id"]),
        ],
        "position" => &[("i_position_id", true, &["position_id"])],
        "product" => &[
            ("i_prod_brand_name", false, &["brand_name"]),
            ("i_product_id", true, &["product_id"]),
            ("i_prod_class_id", false, &["product_class_id"]),
            ("i_product_name", false, &["product_name"]),
            ("i_product_SKU", false, &["SKU"]),
        ],
        "promotion" => &[
            ("i_promotion_id", true, &["promotion_id"]),
            ("i_promo_dist_id", false, &["promotion_district_id"]),
        ],
        "reserve_employee" => &[
            ("i_rsrv_empl_id", true, &["employee_id"]),
            ("i_rsrv_empl_dept", false, &["department_id"]),
            ("i_rsrv_empl_store", false, &["store_id"]),
            ("i_rsrv_empl_sup", false, &["supervisor_id"]),
        ],
        "salary" => &[
            ("i_salary_pay_date", false, &["pay_date"]),
            ("i_salary_employee", false, &["employee_id"]),
        ],
        "sales_fact_1997" => &[
            ("i_sls_97_cust_id", false, &["customer_id"]),
            ("i_sls_97_prod_id", false, &["product_id"]),
            ("i_sls_97_promo_id", false, &["promotion_id"]),
            ("i_sls_97_store_id", false, &["store_id"]),
            ("i_sls_97_time_id", false, &["time_id"]),
        ],
        "sales_fact_dec_1998" => &[
            ("i_sls_dec98_cust", false, &["customer_id"]),
            ("i_sls_dec98_prod", false, &["product_id"]),
            ("i_sls_dec98_promo", false, &["promotion_id"]),
            ("i_sls_dec98_store", false, &["store_id"]),
            ("i_sls_dec98_time", false, &["time_id"]),
        ],
        "sales_fact_1998" => &[
            ("i_sls_98_cust_id", false, &["customer_id"]),
            ("i_sls_1998_prod_id", false, &["product_id"]),
            ("i_sls_1998_promo", false, &["promotion_id"]),
            ("i_sls_1998_store", false, &["store_id"]),
            ("i_sls_1998_time_id", false, &["time_id"]),
        ],
        "store" => &[
            ("i_store_id", true, &["store_id"]),
            ("i_store_region_id", false, &["region_id"]),
        ],
        "store_ragged" => &[
            ("i_store_raggd_id", true, &["store_id"]),
            ("i_store_rggd_reg", false, &["region_id"]),
        ],
        "time_by_day" => &[
            ("i_time_id", true, &["time_id"]),
            ("i_time_day", true, &["the_date"]),
            ("i_time_year", false, &["the_year"]),
            ("i_time_quarter", false, &["quarter"]),
            ("i_time_month", false, &["month_of_year"]),
        ],
        _ => &[],
    }
}
