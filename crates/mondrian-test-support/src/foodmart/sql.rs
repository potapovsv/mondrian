use sqlx::MySqlPool;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SqlExecutionReport {
    pub statements_executed: usize,
    pub rows_affected: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqlSplitErrorKind {
    SingleQuotedString,
    DoubleQuotedString,
    BacktickIdentifier,
    BlockComment,
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("unterminated {kind:?} at line {line}, column {column}")]
pub struct SqlSplitError {
    pub kind: SqlSplitErrorKind,
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Error)]
pub enum SqlLoadError {
    #[error(transparent)]
    Split(#[from] SqlSplitError),
    #[error("failed to read SQL script {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("MySQL statement {statement_index} failed: {source}")]
    Execute {
        statement_index: usize,
        #[source]
        source: sqlx::Error,
    },
}

pub(crate) async fn execute_sql_file(
    pool: &MySqlPool,
    path: impl AsRef<Path>,
) -> Result<SqlExecutionReport, SqlLoadError> {
    let path = path.as_ref();
    let sql = std::fs::read_to_string(path).map_err(|source| SqlLoadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    execute_sql_script(pool, &sql).await
}

pub(crate) async fn execute_sql_script(
    pool: &MySqlPool,
    sql: &str,
) -> Result<SqlExecutionReport, SqlLoadError> {
    let statements = split_mysql_statements(sql)?;
    let mut report = SqlExecutionReport::default();
    for (index, statement) in statements.iter().enumerate() {
        let result = sqlx::query(statement)
            .execute(pool)
            .await
            .map_err(|source| SqlLoadError::Execute {
                statement_index: index + 1,
                source,
            })?;
        report.statements_executed += 1;
        report.rows_affected = report.rows_affected.saturating_add(result.rows_affected());
    }
    Ok(report)
}

pub fn foodmart_create_script_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../mondrian/src/it/resources/sql/create-foodmart.sql")
}

pub fn split_mysql_statements(sql: &str) -> Result<Vec<String>, SqlSplitError> {
    let mut statements = Vec::new();
    let mut current = String::new();
    let mut state = LexState::Normal;
    let mut has_code = false;
    let mut index = 0;
    let bytes = sql.as_bytes();

    while index < bytes.len() {
        match state {
            LexState::Normal => match bytes[index] {
                b';' => {
                    finish_statement(&mut current, has_code, &mut statements);
                    has_code = false;
                    index += 1;
                }
                b'-' if bytes.get(index + 1) == Some(&b'-')
                    && bytes.get(index + 2).is_none_or(|byte| {
                        byte.is_ascii_whitespace() || byte.is_ascii_control()
                    }) =>
                {
                    current.push_str("--");
                    state = LexState::LineComment;
                    index += 2;
                }
                b'#' => {
                    current.push('#');
                    state = LexState::LineComment;
                    index += 1;
                }
                b'/' if bytes.get(index + 1) == Some(&b'*') => {
                    if matches!(bytes.get(index + 2), Some(b'!') | Some(b'+')) {
                        has_code = true;
                    }
                    current.push_str("/*");
                    state = LexState::BlockComment { start: index };
                    index += 2;
                }
                delimiter @ (b'\'' | b'"' | b'`') => {
                    has_code = true;
                    current.push(char::from(delimiter));
                    state = LexState::Quote {
                        delimiter,
                        start: index,
                    };
                    index += 1;
                }
                _ => {
                    let character = next_character(sql, index);
                    if !character.is_whitespace() {
                        has_code = true;
                    }
                    current.push(character);
                    index += character.len_utf8();
                }
            },
            LexState::Quote { delimiter, .. } => {
                if delimiter != b'`' && bytes[index] == b'\\' && index + 1 < bytes.len() {
                    current.push('\\');
                    index += 1;
                    let character = next_character(sql, index);
                    current.push(character);
                    index += character.len_utf8();
                    continue;
                }
                if bytes[index] == delimiter {
                    current.push(char::from(delimiter));
                    if bytes.get(index + 1) == Some(&delimiter) {
                        current.push(char::from(delimiter));
                        index += 2;
                    } else {
                        state = LexState::Normal;
                        index += 1;
                    }
                } else {
                    let character = next_character(sql, index);
                    current.push(character);
                    index += character.len_utf8();
                }
            }
            LexState::LineComment => {
                let character = next_character(sql, index);
                current.push(character);
                index += character.len_utf8();
                if matches!(character, '\n' | '\r') {
                    state = LexState::Normal;
                }
            }
            LexState::BlockComment { .. } => {
                if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                    current.push_str("*/");
                    state = LexState::Normal;
                    index += 2;
                } else {
                    let character = next_character(sql, index);
                    current.push(character);
                    index += character.len_utf8();
                }
            }
        }
    }

    match state {
        LexState::Normal | LexState::LineComment => {
            finish_statement(&mut current, has_code, &mut statements);
            Ok(statements)
        }
        LexState::Quote { delimiter, start } => {
            let kind = match delimiter {
                b'\'' => SqlSplitErrorKind::SingleQuotedString,
                b'"' => SqlSplitErrorKind::DoubleQuotedString,
                b'`' => SqlSplitErrorKind::BacktickIdentifier,
                _ => unreachable!("only SQL quote delimiters enter quote state"),
            };
            Err(split_error(sql, start, kind))
        }
        LexState::BlockComment { start } => {
            Err(split_error(sql, start, SqlSplitErrorKind::BlockComment))
        }
    }
}

fn finish_statement(current: &mut String, has_code: bool, statements: &mut Vec<String>) {
    if has_code {
        let statement = current.trim();
        if !statement.is_empty() {
            statements.push(statement.to_owned());
        }
    }
    current.clear();
}

fn split_error(sql: &str, offset: usize, kind: SqlSplitErrorKind) -> SqlSplitError {
    let prefix = &sql[..offset];
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() + 1;
    let line_start = prefix.rfind('\n').map_or(0, |index| index + 1);
    let column = sql[line_start..offset].chars().count() + 1;
    SqlSplitError { kind, line, column }
}

fn next_character(sql: &str, index: usize) -> char {
    sql[index..]
        .chars()
        .next()
        .expect("index is within the SQL string")
}

#[derive(Clone, Copy, Debug)]
enum LexState {
    Normal,
    Quote { delimiter: u8, start: usize },
    LineComment,
    BlockComment { start: usize },
}
