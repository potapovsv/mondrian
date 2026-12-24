use mondrian::{ConnectionConfig, ScalarValue};
use mondrian_workbench::{
    DatabaseColumn, DatabaseTable, MetadataController, MetadataStatus, QueryController,
    QueryStatus, WorkbenchModel, execute_mdx, load_database_metadata,
};
use std::path::PathBuf;

const QUARTERS_MDX: &str =
    "SELECT {[Measures].[Unit Sales]} ON COLUMNS, [Time].[1997].Children ON ROWS FROM [Sales]";

fn live_configuration() -> (String, PathBuf) {
    let url = std::env::var("MONDRIAN_TEST_MYSQL_URL")
        .expect("MONDRIAN_TEST_MYSQL_URL is required for ignored live tests");
    let catalog = std::env::var_os("MONDRIAN_TEST_CATALOG")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join("demo")
                .join("FoodMart.xml")
        });
    (url, catalog)
}

fn assert_no_credentials(message: &str, url: &str) {
    assert!(!message.contains(url));
    assert!(!message.contains("password"));
    assert!(!message.contains("root"));
}

fn column<'a>(table: &'a DatabaseTable, name: &str) -> &'a DatabaseColumn {
    table
        .columns
        .iter()
        .find(|column| column.name == name)
        .unwrap_or_else(|| panic!("missing column {}.{}", table.name, name))
}

#[tokio::test]
#[ignore = "requires MONDRIAN_TEST_MYSQL_URL and a read-only FoodMart MySQL database"]
async fn foodmart_query_controller_loads_quarters_and_typed_values() {
    let (url, catalog) = live_configuration();
    let model = WorkbenchModel::from_file(&catalog).unwrap();
    assert!(model.validation().is_valid());
    let config = ConnectionConfig::new(&url, model.path().unwrap().to_path_buf());
    let mut controller = QueryController::default();
    let request = controller.start();
    let outcome = execute_mdx(config, QUARTERS_MDX.into(), request.cancellation.clone()).await;
    let result = match outcome {
        Ok(result) => result,
        Err(error) => {
            assert_no_credentials(&error, &url);
            panic!("live FoodMart query failed: {error}");
        }
    };
    assert!(controller.complete(request.id, Ok(result)));
    assert_eq!(controller.status(), QueryStatus::Succeeded);

    let result = controller.result().unwrap();
    assert_eq!(result.axes.len(), 2);
    assert_eq!(result.axes[1].positions.len(), 4);
    let table = controller.table().unwrap();
    assert_eq!(table.columns, ["ROWS / COLUMNS", "Unit Sales"]);
    assert_eq!(table.rows.len(), 4);
    let captions = table
        .rows
        .iter()
        .map(|row| row[0].as_str())
        .collect::<Vec<_>>();
    assert_eq!(captions, ["Q1", "Q2", "Q3", "Q4"]);

    let mut total = 0.0;
    for row_index in 0..4 {
        let cell = result.cell(&[0, row_index]).unwrap();
        assert!(matches!(
            &cell.value,
            ScalarValue::Integer(_) | ScalarValue::Number(_)
        ));
        let value = cell.value.as_f64().expect("numeric typed cell value");
        assert!(value > 0.0);
        total += value;
        assert_eq!(table.rows[row_index][1], cell.formatted_value);
    }
    assert!((total - 266_773.0).abs() < 0.001);
}

#[tokio::test]
#[ignore = "requires MONDRIAN_TEST_MYSQL_URL and a read-only FoodMart MySQL database"]
async fn foodmart_cancel_before_start_rejects_stale_response() {
    let (url, catalog) = live_configuration();
    let config = ConnectionConfig::new(&url, &catalog);
    let mut controller = QueryController::default();
    let stale = controller.start();
    let current = controller.start();
    assert!(stale.cancellation.is_cancelled());

    let stale_outcome = execute_mdx(
        config.clone(),
        QUARTERS_MDX.into(),
        stale.cancellation.clone(),
    )
    .await;
    assert!(stale_outcome.is_err());
    assert!(!controller.complete(stale.id, stale_outcome));
    assert_eq!(controller.status(), QueryStatus::Running);

    let outcome = execute_mdx(config, QUARTERS_MDX.into(), current.cancellation.clone()).await;
    let result = match outcome {
        Ok(result) => result,
        Err(error) => {
            assert_no_credentials(&error, &url);
            panic!("current FoodMart query failed: {error}");
        }
    };
    assert!(controller.complete(current.id, Ok(result)));
    assert_eq!(controller.status(), QueryStatus::Succeeded);
    assert_eq!(controller.table().unwrap().rows.len(), 4);
}

#[tokio::test]
#[ignore = "requires MONDRIAN_TEST_MYSQL_URL and a read-only FoodMart MySQL database"]
async fn foodmart_metadata_controller_loads_types_and_nullability() {
    let (url, _) = live_configuration();
    let mut controller = MetadataController::default();
    let request = controller.start();
    let outcome = load_database_metadata(&url, request.cancellation.clone()).await;
    let tables = match outcome {
        Ok(tables) => tables,
        Err(error) => {
            assert_no_credentials(&error, &url);
            panic!("live metadata request failed: {error}");
        }
    };
    assert!(controller.complete(request.id, Ok(tables)));
    assert_eq!(controller.status(), MetadataStatus::Ready);
    let tables = controller.tables();
    let sales = tables
        .iter()
        .find(|table| table.name == "sales_fact_1997")
        .expect("sales_fact_1997 metadata");
    let time = tables
        .iter()
        .find(|table| table.name == "time_by_day")
        .expect("time_by_day metadata");
    assert_eq!(sales.schema.as_deref(), Some("foodmart"));

    let product_id = column(sales, "product_id");
    assert!(product_id.data_type.contains("int"));
    assert!(!product_id.nullable);
    let unit_sales = column(sales, "unit_sales");
    assert!(unit_sales.data_type.contains("decimal"));
    assert!(!unit_sales.nullable);
    let time_id = column(time, "time_id");
    assert!(time_id.data_type.contains("int"));
    assert!(!time_id.nullable);
    assert!(column(time, "the_day").data_type.contains("char"));

    let debug = format!("{tables:?}");
    assert_no_credentials(&debug, &url);
    let unsupported = "unsupported://root:password@127.0.0.1:13306/foodmart";
    let error = load_database_metadata(unsupported, Default::default())
        .await
        .unwrap_err();
    assert_no_credentials(&error, unsupported);
}
