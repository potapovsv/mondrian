use mondrian_test_support::{
    FoodMartValue, InsertBatcher, MySqlColumnType, TableSchema, analyze_foodmart,
    analyze_foodmart_zip, foodmart_data_zip_path, parse_insert_statement,
};
use std::io::Cursor;
use std::num::NonZeroUsize;
use std::sync::OnceLock;

static FOODMART_SCHEMA: OnceLock<Vec<TableSchema>> = OnceLock::new();

#[test]
fn parses_and_analyzes_the_complete_real_zip() {
    let tables = foodmart_schema();
    assert_eq!(
        tables.len(),
        26,
        "actual tables: {:?}",
        tables.iter().map(|table| &table.name).collect::<Vec<_>>()
    );
    assert_eq!(
        tables.iter().map(|table| table.row_count).sum::<u64>(),
        328_060
    );
    assert!(tables.iter().all(|table| !table.columns.is_empty()));
    for name in [
        "account",
        "category",
        "currency",
        "customer",
        "days",
        "department",
        "employee",
        "employee_closure",
        "expense_fact",
        "inventory_fact_1997",
        "inventory_fact_1998",
        "position",
        "product",
        "product_class",
        "promotion",
        "region",
        "reserve_employee",
        "salary",
        "sales_fact_1997",
        "sales_fact_1998",
        "sales_fact_dec_1998",
        "store",
        "store_ragged",
        "time_by_day",
        "warehouse",
        "warehouse_class",
    ] {
        assert!(
            tables.iter().any(|table| table.name == name),
            "missing {name}"
        );
    }
}

#[test]
fn generates_java_compatible_ddl_for_core_tables() {
    let product = table("product");
    assert_eq!(
        column(product, "SKU").data_type,
        MySqlColumnType::BigInteger
    );
    assert_eq!(
        column(product, "product_name").data_type,
        MySqlColumnType::String { length: 60 }
    );
    assert_eq!(
        column(product, "SRP").data_type,
        MySqlColumnType::Decimal {
            precision: 10,
            scale: 4
        }
    );
    assert_eq!(
        column(product, "gross_weight").data_type,
        MySqlColumnType::Real
    );
    assert_eq!(
        column(product, "recyclable_package").data_type,
        MySqlColumnType::Boolean
    );
    let ddl = product.create_table_sql(false);
    assert!(ddl.contains("PRIMARY KEY (`product_id`)"));
    assert!(ddl.contains("KEY `i_prod_class_id` (`product_class_id`)"));
    assert!(ddl.contains("KEY `i_product_SKU` (`SKU`)"));

    let time = table("time_by_day");
    assert_eq!(
        column(time, "the_date").data_type,
        MySqlColumnType::DateTime
    );
    let ddl = time.create_table_sql(false);
    assert!(ddl.contains("PRIMARY KEY (`time_id`)"));
    assert!(ddl.contains("UNIQUE KEY `i_time_day` (`the_date`)"));
    assert!(ddl.contains("KEY `i_time_month` (`month_of_year`)"));

    let sales = table("sales_fact_1997");
    assert_eq!(sales.row_count, 86_837);
    assert_eq!(sales.indexes.len(), 5);
    for name in ["store_sales", "store_cost", "unit_sales"] {
        assert_eq!(
            column(sales, name).data_type,
            MySqlColumnType::Decimal {
                precision: 10,
                scale: 4
            }
        );
        assert!(!column(sales, name).nullable);
    }
    let ddl = sales.create_table_sql(false);
    assert!(ddl.contains("KEY `i_sls_97_cust_id` (`customer_id`)"));
    assert!(ddl.contains("KEY `i_sls_97_time_id` (`time_id`)"));

    let customer = table("customer");
    assert_eq!(
        column(customer, "account_num").data_type,
        MySqlColumnType::BigInteger
    );
    assert_eq!(
        column(customer, "birthdate").data_type,
        MySqlColumnType::Date
    );
    assert_eq!(
        column(customer, "date_accnt_opened").data_type,
        MySqlColumnType::Date
    );
    assert!(column(customer, "mi").nullable);
    let ddl = customer.create_table_sql(false);
    assert!(ddl.contains("PRIMARY KEY (`customer_id`)"));
    assert!(ddl.contains("KEY `i_customer_lname` (`lname`)"));
    assert!(ddl.contains("KEY `i_cust_region_id` (`customer_region_id`)"));
}

#[test]
fn parses_quotes_nulls_and_infers_and_widens_types() {
    let sql = r#"
INSERT INTO `demo` (`text`,`integer`,`amount`,`active`,`date`,`timestamp`,`nothing`) VALUES('a,b ''quote''\n',-42,12.3400,true,'2024-02-29','2024-02-29 12:34:56.123',NULL);
INSERT INTO `demo` (`text`,`integer`,`amount`,`active`,`date`,`timestamp`,`nothing`) VALUES('longer value',5000000000,12345.67,false,'2024-03-01','2024-03-01 01:02:03.0',NULL);
"#;
    let statements = sql
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(parse_insert_statement)
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        statements[0].values[0],
        FoodMartValue::String("a,b 'quote'\n".to_owned())
    );
    assert_eq!(statements[0].values[1], FoodMartValue::Integer(-42));
    assert_eq!(statements[0].values[3], FoodMartValue::Boolean(true));
    assert_eq!(statements[0].values[6], FoodMartValue::Null);

    let tables = analyze_foodmart(Cursor::new(sql)).unwrap();
    assert_eq!(tables.len(), 1);
    let table = &tables[0];
    assert_eq!(table.row_count, 2);
    assert_eq!(
        column(table, "text").data_type,
        MySqlColumnType::String { length: 12 }
    );
    assert_eq!(
        column(table, "integer").data_type,
        MySqlColumnType::BigInteger
    );
    assert_eq!(
        column(table, "amount").data_type,
        MySqlColumnType::Decimal {
            precision: 9,
            scale: 4
        }
    );
    assert_eq!(column(table, "active").data_type, MySqlColumnType::Boolean);
    assert_eq!(column(table, "date").data_type, MySqlColumnType::Date);
    assert_eq!(
        column(table, "timestamp").data_type,
        MySqlColumnType::DateTime
    );
    assert!(column(table, "nothing").nullable);
    assert_eq!(
        column(table, "nothing").data_type,
        MySqlColumnType::String { length: 255 }
    );
}

#[test]
fn batches_rows_into_multi_row_parameterized_inserts() {
    let mut batcher = InsertBatcher::new(NonZeroUsize::new(2).unwrap());
    let mut batches = Vec::new();
    for index in 0..5 {
        let statement = parse_insert_statement(&format!(
            "INSERT INTO demo (id,name) VALUES({index},'name,{index}');"
        ))
        .unwrap();
        batcher.push(statement).unwrap();
        if batcher.is_full() {
            batches.push(batcher.take().unwrap());
        }
    }
    if !batcher.is_empty() {
        batches.push(batcher.take().unwrap());
    }

    assert_eq!(
        batches
            .iter()
            .map(|batch| batch.rows.len())
            .collect::<Vec<_>>(),
        [2, 2, 1]
    );
    assert_eq!(
        batches[0].sql().unwrap(),
        "INSERT INTO `demo` (`id`, `name`) VALUES (?, ?), (?, ?)"
    );
    assert_eq!(
        batches[0].rows[1][1],
        FoodMartValue::String("name,1".to_owned())
    );
    assert_eq!(
        batches[2].sql().unwrap(),
        "INSERT INTO `demo` (`id`, `name`) VALUES (?, ?)"
    );
}

#[test]
fn rejects_changed_columns_and_invalid_dates_without_panicking() {
    let changed = "INSERT INTO demo (a,b) VALUES(1,2);\nINSERT INTO demo (b,a) VALUES(1,2);";
    let error = analyze_foodmart(Cursor::new(changed)).unwrap_err();
    assert!(error.to_string().contains("column names or order changed"));

    let tables =
        analyze_foodmart(Cursor::new("INSERT INTO demo (d) VALUES('2023-02-29');")).unwrap();
    assert!(matches!(
        column(&tables[0], "d").data_type,
        MySqlColumnType::String { .. }
    ));

    let unicode = analyze_foodmart(Cursor::new("INSERT INTO demo (d) VALUES('ёжик');")).unwrap();
    assert_eq!(
        column(&unicode[0], "d").data_type,
        MySqlColumnType::String { length: 4 }
    );
}

fn foodmart_schema() -> &'static [TableSchema] {
    FOODMART_SCHEMA
        .get_or_init(|| analyze_foodmart_zip(foodmart_data_zip_path()).unwrap())
        .as_slice()
}

fn table(name: &str) -> &'static TableSchema {
    foodmart_schema()
        .iter()
        .find(|table| table.name == name)
        .unwrap()
}

fn column<'a>(table: &'a TableSchema, name: &str) -> &'a mondrian_test_support::ColumnSchema {
    table
        .columns
        .iter()
        .find(|column| column.name.eq_ignore_ascii_case(name))
        .unwrap()
}
