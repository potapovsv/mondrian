use crate::credentials::redact_credentials;
use sqlx::Row as _;
use sqlx::{MySqlPool, PgPool};
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;

const MYSQL_COLUMNS_QUERY: &str = "SELECT TABLE_SCHEMA AS table_schema, TABLE_NAME AS table_name, COLUMN_NAME AS column_name, DATA_TYPE AS data_type, IS_NULLABLE AS is_nullable FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = DATABASE() ORDER BY TABLE_NAME, ORDINAL_POSITION";
const POSTGRES_COLUMNS_QUERY: &str = "SELECT TABLE_SCHEMA AS table_schema, TABLE_NAME AS table_name, COLUMN_NAME AS column_name, DATA_TYPE AS data_type, IS_NULLABLE AS is_nullable FROM information_schema.COLUMNS WHERE TABLE_SCHEMA NOT IN ('pg_catalog', 'information_schema') ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatabaseColumn {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatabaseTable {
    pub schema: Option<String>,
    pub name: String,
    pub columns: Vec<DatabaseColumn>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetadataRow {
    pub schema: Option<String>,
    pub table: String,
    pub column: DatabaseColumn,
}

pub fn group_metadata_rows(rows: Vec<MetadataRow>) -> Vec<DatabaseTable> {
    let mut grouped = BTreeMap::<(Option<String>, String), Vec<DatabaseColumn>>::new();
    for row in rows {
        grouped
            .entry((row.schema, row.table))
            .or_default()
            .push(row.column);
    }
    grouped
        .into_iter()
        .map(|((schema, name), columns)| DatabaseTable {
            schema,
            name,
            columns,
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MetadataStatus {
    #[default]
    Idle,
    Loading,
    Ready,
    Failed,
    Cancelled,
}

pub struct MetadataRequest {
    pub id: u64,
    pub cancellation: CancellationToken,
}

#[derive(Default)]
pub struct MetadataController {
    generation: u64,
    status: MetadataStatus,
    tables: Vec<DatabaseTable>,
    error: Option<String>,
    cancellation: Option<CancellationToken>,
}

impl MetadataController {
    pub fn start(&mut self) -> MetadataRequest {
        if let Some(cancellation) = self.cancellation.take() {
            cancellation.cancel();
        }
        self.generation = self.generation.wrapping_add(1);
        self.status = MetadataStatus::Loading;
        self.tables.clear();
        self.error = None;
        let cancellation = CancellationToken::new();
        self.cancellation = Some(cancellation.clone());
        MetadataRequest {
            id: self.generation,
            cancellation,
        }
    }

    pub fn complete(&mut self, id: u64, outcome: Result<Vec<DatabaseTable>, String>) -> bool {
        if id != self.generation || self.status != MetadataStatus::Loading {
            return false;
        }
        self.cancellation = None;
        match outcome {
            Ok(tables) => {
                self.tables = tables;
                self.status = MetadataStatus::Ready;
            }
            Err(error) => {
                self.error = Some(error);
                self.status = MetadataStatus::Failed;
            }
        }
        true
    }

    pub fn cancel(&mut self) {
        if let Some(cancellation) = self.cancellation.take() {
            cancellation.cancel();
        }
        if self.status == MetadataStatus::Loading {
            self.status = MetadataStatus::Cancelled;
        }
    }

    pub fn status(&self) -> MetadataStatus {
        self.status
    }

    pub fn tables(&self) -> &[DatabaseTable] {
        &self.tables
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn is_loading(&self) -> bool {
        self.status == MetadataStatus::Loading
    }
}

impl Drop for MetadataController {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub async fn load_database_metadata(
    database_url: &str,
    cancellation: CancellationToken,
) -> Result<Vec<DatabaseTable>, String> {
    let outcome = if database_url.starts_with("mysql://") || database_url.starts_with("mariadb://")
    {
        load_mysql_metadata(database_url, &cancellation).await
    } else if database_url.starts_with("postgres://") || database_url.starts_with("postgresql://") {
        load_postgres_metadata(database_url, &cancellation).await
    } else {
        Err("database URL must use mysql://, mariadb://, postgres:// or postgresql://".into())
    };
    outcome.map_err(|message| redact_credentials(&message, database_url))
}

async fn load_mysql_metadata(
    database_url: &str,
    cancellation: &CancellationToken,
) -> Result<Vec<DatabaseTable>, String> {
    let normalized = database_url
        .strip_prefix("mariadb://")
        .map(|remainder| format!("mysql://{remainder}"))
        .unwrap_or_else(|| database_url.to_owned());
    let pool = tokio::select! {
        () = cancellation.cancelled() => return Err("metadata request cancelled".into()),
        result = MySqlPool::connect(&normalized) => result.map_err(|error| error.to_string())?,
    };
    let rows = tokio::select! {
        () = cancellation.cancelled() => return Err("metadata request cancelled".into()),
        result = sqlx::query(MYSQL_COLUMNS_QUERY).fetch_all(&pool) => {
            result.map_err(|error| error.to_string())?
        }
    };
    let rows = rows
        .into_iter()
        .map(mysql_metadata_row)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    Ok(group_metadata_rows(rows))
}

async fn load_postgres_metadata(
    database_url: &str,
    cancellation: &CancellationToken,
) -> Result<Vec<DatabaseTable>, String> {
    let pool = tokio::select! {
        () = cancellation.cancelled() => return Err("metadata request cancelled".into()),
        result = PgPool::connect(database_url) => result.map_err(|error| error.to_string())?,
    };
    let rows = tokio::select! {
        () = cancellation.cancelled() => return Err("metadata request cancelled".into()),
        result = sqlx::query(POSTGRES_COLUMNS_QUERY).fetch_all(&pool) => {
            result.map_err(|error| error.to_string())?
        }
    };
    let rows = rows
        .into_iter()
        .map(postgres_metadata_row)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    Ok(group_metadata_rows(rows))
}

fn mysql_metadata_row(row: sqlx::mysql::MySqlRow) -> Result<MetadataRow, sqlx::Error> {
    Ok(metadata_row(
        mysql_text(&row, "table_schema")?,
        mysql_text(&row, "table_name")?,
        mysql_text(&row, "column_name")?,
        mysql_text(&row, "data_type")?,
        mysql_text(&row, "is_nullable")?,
    ))
}

fn mysql_text(row: &sqlx::mysql::MySqlRow, name: &str) -> Result<String, sqlx::Error> {
    let bytes: Vec<u8> = row.try_get(name)?;
    String::from_utf8(bytes).map_err(|error| sqlx::Error::Decode(Box::new(error)))
}

fn postgres_metadata_row(row: sqlx::postgres::PgRow) -> Result<MetadataRow, sqlx::Error> {
    Ok(metadata_row(
        row.try_get("table_schema")?,
        row.try_get("table_name")?,
        row.try_get("column_name")?,
        row.try_get("data_type")?,
        row.try_get("is_nullable")?,
    ))
}

fn metadata_row(
    schema: String,
    table: String,
    column: String,
    data_type: String,
    is_nullable: String,
) -> MetadataRow {
    MetadataRow {
        schema: (!schema.is_empty()).then_some(schema),
        table,
        column: DatabaseColumn {
            name: column,
            data_type,
            nullable: is_nullable.eq_ignore_ascii_case("YES"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str) -> DatabaseColumn {
        DatabaseColumn {
            name: name.into(),
            data_type: "varchar".into(),
            nullable: true,
        }
    }

    fn table(name: &str) -> DatabaseTable {
        DatabaseTable {
            schema: Some("public".into()),
            name: name.into(),
            columns: vec![column("id")],
        }
    }

    #[test]
    fn groups_columns_into_clean_table_models() {
        let tables = group_metadata_rows(vec![
            MetadataRow {
                schema: Some("public".into()),
                table: "sales".into(),
                column: column("store_id"),
            },
            MetadataRow {
                schema: Some("public".into()),
                table: "sales".into(),
                column: column("amount"),
            },
            MetadataRow {
                schema: None,
                table: "stores".into(),
                column: column("id"),
            },
        ]);
        assert_eq!(tables.len(), 2);
        let sales = tables.iter().find(|table| table.name == "sales").unwrap();
        assert_eq!(sales.columns.len(), 2);
        let stores = tables.iter().find(|table| table.name == "stores").unwrap();
        assert_eq!(stores.schema, None);
    }

    #[test]
    fn new_metadata_request_cancels_previous_and_ignores_late_results() {
        let mut controller = MetadataController::default();
        let first = controller.start();
        let second = controller.start();
        assert!(first.cancellation.is_cancelled());
        assert!(controller.is_loading());

        assert!(!controller.complete(first.id, Ok(vec![table("stale")])));
        assert!(controller.tables().is_empty());
        assert!(controller.complete(second.id, Ok(vec![table("current")])));
        assert_eq!(controller.status(), MetadataStatus::Ready);
        assert_eq!(controller.tables()[0].name, "current");
    }

    #[test]
    fn cancel_and_drop_cancel_metadata_work() {
        let mut controller = MetadataController::default();
        let request = controller.start();
        controller.cancel();
        assert!(request.cancellation.is_cancelled());
        assert_eq!(controller.status(), MetadataStatus::Cancelled);
        assert!(!controller.complete(request.id, Err("late error".into())));

        let cancellation = {
            let mut controller = MetadataController::default();
            controller.start().cancellation.clone()
        };
        assert!(cancellation.is_cancelled());
    }
}
