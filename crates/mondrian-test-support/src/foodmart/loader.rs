use super::insert::{FoodMartDataError, FoodMartValue, InsertStatement, read_insert_statements};
use super::schema::{TableSchema, analyze_foodmart, quote_identifier};
use super::sql::{SqlExecutionReport, SqlLoadError, execute_sql_file, execute_sql_script};
use sqlx::{MySql, MySqlPool, Transaction};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use thiserror::Error;
use zip::ZipArchive;

const DATA_ENTRY: &str = "FoodMartCreateData.sql";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoodMartLoadOptions {
    pub drop_existing: bool,
    pub batch_size: NonZeroUsize,
}

impl Default for FoodMartLoadOptions {
    fn default() -> Self {
        Self {
            drop_existing: false,
            batch_size: NonZeroUsize::new(500).expect("500 is non-zero"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FoodMartLoadReport {
    pub tables: usize,
    pub rows_inserted: u64,
    pub batches_executed: u64,
}

#[derive(Debug, Error)]
pub enum FoodMartLoadError {
    #[error("failed to open FoodMart ZIP {path}: {source}")]
    OpenZip {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to read FoodMart ZIP {path}: {source}")]
    Zip {
        path: PathBuf,
        #[source]
        source: zip::result::ZipError,
    },
    #[error(transparent)]
    Data(#[from] FoodMartDataError),
    #[error("failed to {operation} for table `{table}`: {source}")]
    Table {
        operation: &'static str,
        table: String,
        #[source]
        source: sqlx::Error,
    },
    #[error("failed to start FoodMart transaction: {source}")]
    Begin {
        #[source]
        source: sqlx::Error,
    },
    #[error("failed to commit FoodMart transaction: {source}")]
    Commit {
        #[source]
        source: sqlx::Error,
    },
    #[error("failed to roll back FoodMart transaction after {original}: {source}")]
    Rollback {
        original: Box<FoodMartLoadError>,
        #[source]
        source: sqlx::Error,
    },
    #[error(
        "failed to insert rows {first_row}..={last_row} into `{table}` in batch {batch_number}: {source}"
    )]
    Insert {
        table: String,
        first_row: u64,
        last_row: u64,
        batch_number: u64,
        #[source]
        source: sqlx::Error,
    },
}

pub struct FoodMartLoader<'a> {
    pool: &'a MySqlPool,
    options: FoodMartLoadOptions,
}

impl<'a> FoodMartLoader<'a> {
    pub fn new(pool: &'a MySqlPool) -> Self {
        Self {
            pool,
            options: FoodMartLoadOptions::default(),
        }
    }

    pub fn with_options(mut self, options: FoodMartLoadOptions) -> Self {
        self.options = options;
        self
    }

    pub async fn load(&self) -> Result<FoodMartLoadReport, FoodMartLoadError> {
        self.load_zip(foodmart_data_zip_path()).await
    }

    pub async fn load_zip(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<FoodMartLoadReport, FoodMartLoadError> {
        let path = path.as_ref();
        let tables = analyze_foodmart_zip(path)?;
        for table in &tables {
            if self.options.drop_existing {
                self.execute_table_ddl("drop table", table.drop_table_sql(), table)
                    .await?;
            }
            let ddl = table.create_table_sql(!self.options.drop_existing);
            self.execute_table_ddl("create table", ddl, table).await?;
        }

        let mut archive = open_archive(path)?;
        let reader = open_entry(&mut archive, path)?;
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|source| FoodMartLoadError::Begin { source })?;
        let load_result = self.load_rows(&mut transaction, reader, tables.len()).await;
        let report = match load_result {
            Ok(report) => report,
            Err(original) => {
                if let Err(source) = transaction.rollback().await {
                    return Err(FoodMartLoadError::Rollback {
                        original: Box::new(original),
                        source,
                    });
                }
                return Err(original);
            }
        };
        transaction
            .commit()
            .await
            .map_err(|source| FoodMartLoadError::Commit { source })?;
        Ok(report)
    }

    pub async fn run_file(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<SqlExecutionReport, SqlLoadError> {
        execute_sql_file(self.pool, path).await
    }

    pub async fn run_script(&self, sql: &str) -> Result<SqlExecutionReport, SqlLoadError> {
        execute_sql_script(self.pool, sql).await
    }

    async fn execute_table_ddl(
        &self,
        operation: &'static str,
        sql: String,
        table: &TableSchema,
    ) -> Result<(), FoodMartLoadError> {
        sqlx::query(&sql)
            .execute(self.pool)
            .await
            .map_err(|source| FoodMartLoadError::Table {
                operation,
                table: table.name.clone(),
                source,
            })?;
        Ok(())
    }

    async fn load_rows<R: BufRead>(
        &self,
        transaction: &mut Transaction<'_, MySql>,
        reader: R,
        table_count: usize,
    ) -> Result<FoodMartLoadReport, FoodMartLoadError> {
        let mut report = FoodMartLoadReport {
            tables: table_count,
            ..FoodMartLoadReport::default()
        };
        let mut batcher = InsertBatcher::new(self.options.batch_size);
        for statement in read_insert_statements(reader) {
            let statement = statement?;
            if !batcher.matches(&statement) {
                self.flush_batch(transaction, &mut batcher, &mut report)
                    .await?;
            }
            batcher.push(statement)?;
            if batcher.is_full() {
                self.flush_batch(transaction, &mut batcher, &mut report)
                    .await?;
            }
        }
        self.flush_batch(transaction, &mut batcher, &mut report)
            .await?;
        Ok(report)
    }

    async fn flush_batch(
        &self,
        transaction: &mut Transaction<'_, MySql>,
        batcher: &mut InsertBatcher,
        report: &mut FoodMartLoadReport,
    ) -> Result<(), FoodMartLoadError> {
        let Some(batch) = batcher.take() else {
            return Ok(());
        };
        let sql = batch.sql()?;
        let first_row = report.rows_inserted + 1;
        let last_row = report.rows_inserted + batch.rows.len() as u64;
        let batch_number = report.batches_executed + 1;
        let mut query = sqlx::query(&sql);
        for value in batch.rows.iter().flatten() {
            query = match value {
                FoodMartValue::Null => query.bind(Option::<String>::None),
                FoodMartValue::String(value) => query.bind(value),
                FoodMartValue::Integer(value) => query.bind(value),
                FoodMartValue::Decimal(value) => query.bind(value),
                FoodMartValue::Boolean(value) => query.bind(value),
            };
        }
        query
            .execute(&mut **transaction)
            .await
            .map_err(|source| FoodMartLoadError::Insert {
                table: batch.table.clone(),
                first_row,
                last_row,
                batch_number,
                source,
            })?;
        report.rows_inserted = last_row;
        report.batches_executed = batch_number;
        Ok(())
    }
}

pub fn foodmart_data_zip_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../mondrian/src/it/resources/mondrian/test/loader/FoodMartCreateData.zip")
}

pub fn analyze_foodmart_zip(path: impl AsRef<Path>) -> Result<Vec<TableSchema>, FoodMartLoadError> {
    let path = path.as_ref();
    let mut archive = open_archive(path)?;
    let reader = open_entry(&mut archive, path)?;
    analyze_foodmart(reader).map_err(FoodMartLoadError::Data)
}

fn open_archive(path: &Path) -> Result<ZipArchive<File>, FoodMartLoadError> {
    let file = File::open(path).map_err(|source| FoodMartLoadError::OpenZip {
        path: path.to_path_buf(),
        source,
    })?;
    ZipArchive::new(file).map_err(|source| FoodMartLoadError::Zip {
        path: path.to_path_buf(),
        source,
    })
}

fn open_entry<'a>(
    archive: &'a mut ZipArchive<File>,
    path: &Path,
) -> Result<BufReader<zip::read::ZipFile<'a, File>>, FoodMartLoadError> {
    archive
        .by_name(DATA_ENTRY)
        .map(BufReader::new)
        .map_err(|source| FoodMartLoadError::Zip {
            path: path.to_path_buf(),
            source,
        })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InsertBatch {
    pub table: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<FoodMartValue>>,
}

impl InsertBatch {
    pub fn new(
        table: String,
        columns: Vec<String>,
        rows: Vec<Vec<FoodMartValue>>,
    ) -> Result<Self, FoodMartDataError> {
        let batch = Self {
            table,
            columns,
            rows,
        };
        batch.validate()?;
        if batch.rows.is_empty() {
            return Err(FoodMartDataError::Batch("batch is empty".to_owned()));
        }
        Ok(batch)
    }

    pub fn sql(&self) -> Result<String, FoodMartDataError> {
        self.validate()?;
        if self.rows.is_empty() {
            return Err(FoodMartDataError::Batch("batch is empty".to_owned()));
        }
        let mut sql = format!("INSERT INTO {}", quote_identifier(&self.table));
        sql.push_str(" (");
        for (index, column) in self.columns.iter().enumerate() {
            if index > 0 {
                sql.push_str(", ");
            }
            sql.push_str(&quote_identifier(column));
        }
        sql.push_str(") VALUES ");
        for row_index in 0..self.rows.len() {
            if row_index > 0 {
                sql.push_str(", ");
            }
            sql.push('(');
            for column_index in 0..self.columns.len() {
                if column_index > 0 {
                    sql.push_str(", ");
                }
                sql.push('?');
            }
            sql.push(')');
        }
        Ok(sql)
    }

    fn validate(&self) -> Result<(), FoodMartDataError> {
        if self.table.is_empty() || self.columns.is_empty() {
            return Err(FoodMartDataError::Batch(
                "table and columns must not be empty".to_owned(),
            ));
        }
        if let Some((index, row)) = self
            .rows
            .iter()
            .enumerate()
            .find(|(_, row)| row.len() != self.columns.len())
        {
            return Err(FoodMartDataError::Batch(format!(
                "row {index} has {} values, expected {}",
                row.len(),
                self.columns.len()
            )));
        }
        Ok(())
    }
}

pub struct InsertBatcher {
    batch_size: NonZeroUsize,
    current: Option<InsertBatch>,
}

impl InsertBatcher {
    pub fn new(batch_size: NonZeroUsize) -> Self {
        Self {
            batch_size,
            current: None,
        }
    }

    pub fn matches(&self, statement: &InsertStatement) -> bool {
        self.current.as_ref().is_none_or(|batch| {
            batch.table.eq_ignore_ascii_case(&statement.table)
                && batch.columns.len() == statement.columns.len()
                && batch
                    .columns
                    .iter()
                    .zip(&statement.columns)
                    .all(|(left, right)| left.eq_ignore_ascii_case(right))
        })
    }

    pub fn push(&mut self, statement: InsertStatement) -> Result<(), FoodMartDataError> {
        if self.is_full() {
            return Err(FoodMartDataError::Batch(
                "full batch must be taken before pushing another row".to_owned(),
            ));
        }
        if !self.matches(&statement) {
            return Err(FoodMartDataError::Batch(format!(
                "cannot combine table `{}` with the current batch for `{}`",
                statement.table,
                self.current
                    .as_ref()
                    .map_or("", |batch| batch.table.as_str())
            )));
        }
        let batch = self.current.get_or_insert_with(|| InsertBatch {
            table: statement.table.clone(),
            columns: statement.columns.clone(),
            rows: Vec::with_capacity(self.batch_size.get()),
        });
        if statement.values.len() != batch.columns.len() {
            return Err(FoodMartDataError::Batch(format!(
                "row at line {} has {} values, expected {}",
                statement.line,
                statement.values.len(),
                batch.columns.len()
            )));
        }
        batch.rows.push(statement.values);
        Ok(())
    }

    pub fn is_full(&self) -> bool {
        self.len() == self.batch_size.get()
    }

    pub fn len(&self) -> usize {
        self.current.as_ref().map_or(0, |batch| batch.rows.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn take(&mut self) -> Option<InsertBatch> {
        self.current.take().filter(|batch| !batch.rows.is_empty())
    }
}
