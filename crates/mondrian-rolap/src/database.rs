use mondrian::{Error, Result};
use sqlx::{MySqlPool, PgPool, Row};

#[derive(Clone)]
pub(crate) enum Database {
    MySql(MySqlPool),
    Postgres(PgPool),
}

impl Database {
    pub async fn connect(url: &str) -> Result<Self> {
        if url.starts_with("mysql://") || url.starts_with("mariadb://") {
            let normalized_url = url
                .strip_prefix("mariadb://")
                .map(|rest| format!("mysql://{rest}"));
            MySqlPool::connect(normalized_url.as_deref().unwrap_or(url))
                .await
                .map(Self::MySql)
                .map_err(|error| Error::Database(error.to_string()))
        } else if url.starts_with("postgres://") || url.starts_with("postgresql://") {
            PgPool::connect(url)
                .await
                .map(Self::Postgres)
                .map_err(|error| Error::Database(error.to_string()))
        } else {
            Err(Error::Unsupported(format!(
                "database URL must use mysql://, mariadb://, postgres:// or postgresql://, got '{url}'"
            )))
        }
    }

    pub fn dialect(&self) -> &'static str {
        match self {
            Self::MySql(_) => "mysql",
            Self::Postgres(_) => "postgres",
        }
    }

    pub fn quote_identifier(&self, identifier: &str) -> String {
        match self {
            Self::MySql(_) => format!("`{}`", identifier.replace('`', "``")),
            Self::Postgres(_) => format!("\"{}\"", identifier.replace('"', "\"\"")),
        }
    }

    pub fn string_type(&self) -> &'static str {
        match self {
            Self::MySql(_) => "CHAR",
            Self::Postgres(_) => "TEXT",
        }
    }

    pub async fn text_rows(&self, sql: &str) -> Result<Vec<Vec<Option<String>>>> {
        match self {
            Self::MySql(pool) => {
                let rows = sqlx::query(sql)
                    .fetch_all(pool)
                    .await
                    .map_err(|error| Error::Database(format!("{error}; SQL: {sql}")))?;
                rows.iter()
                    .map(|row| {
                        (0..row.columns().len())
                            .map(|index| {
                                row.try_get::<Option<String>, _>(index).map_err(|error| {
                                    Error::Database(format!(
                                        "cannot read text column {index}: {error}"
                                    ))
                                })
                            })
                            .collect()
                    })
                    .collect()
            }
            Self::Postgres(pool) => {
                let rows = sqlx::query(sql)
                    .fetch_all(pool)
                    .await
                    .map_err(|error| Error::Database(format!("{error}; SQL: {sql}")))?;
                rows.iter()
                    .map(|row| {
                        (0..row.columns().len())
                            .map(|index| {
                                row.try_get::<Option<String>, _>(index).map_err(|error| {
                                    Error::Database(format!(
                                        "cannot read text column {index}: {error}"
                                    ))
                                })
                            })
                            .collect()
                    })
                    .collect()
            }
        }
    }
}

pub(crate) fn quote_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}
