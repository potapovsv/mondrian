use rust_decimal::Decimal;
use std::io::BufRead;
use std::str::FromStr;
use thiserror::Error;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FoodMartValue {
    Null,
    String(String),
    Integer(i64),
    Decimal(Decimal),
    Boolean(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InsertStatement {
    pub table: String,
    pub columns: Vec<String>,
    pub values: Vec<FoodMartValue>,
    pub line: u64,
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("column {column}: {message}")]
pub struct InsertParseError {
    pub column: usize,
    pub message: String,
}

#[derive(Debug, Error)]
pub enum FoodMartDataError {
    #[error("failed to read FoodMart data at line {line}: {source}")]
    Io {
        line: u64,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid FoodMart INSERT at line {line}, {source}")]
    Parse {
        line: u64,
        #[source]
        source: InsertParseError,
    },
    #[error("invalid FoodMart data for table `{table}` at line {line}: {message}")]
    Schema {
        line: u64,
        table: String,
        message: String,
    },
    #[error("invalid INSERT batch: {0}")]
    Batch(String),
}

pub fn parse_insert_statement(input: &str) -> Result<InsertStatement, InsertParseError> {
    let mut cursor = Cursor::new(input);
    cursor.keyword("INSERT")?;
    cursor.keyword("INTO")?;
    let table = cursor.identifier()?;
    cursor.expect(b'(')?;

    let mut columns = Vec::new();
    loop {
        columns.push(cursor.identifier()?);
        cursor.whitespace();
        if cursor.consume(b',') {
            continue;
        }
        cursor.expect(b')')?;
        break;
    }

    cursor.keyword("VALUES")?;
    cursor.expect(b'(')?;
    let mut values = Vec::new();
    loop {
        values.push(cursor.value()?);
        cursor.whitespace();
        if cursor.consume(b',') {
            continue;
        }
        cursor.expect(b')')?;
        break;
    }
    cursor.whitespace();
    cursor.consume(b';');
    cursor.whitespace();
    if !cursor.is_eof() {
        return Err(cursor.error("unexpected text after INSERT statement"));
    }
    if columns.len() != values.len() {
        return Err(cursor.error(format!(
            "{} columns but {} values",
            columns.len(),
            values.len()
        )));
    }
    Ok(InsertStatement {
        table,
        columns,
        values,
        line: 1,
    })
}

pub fn read_insert_statements<R: BufRead>(
    reader: R,
) -> impl Iterator<Item = Result<InsertStatement, FoodMartDataError>> {
    InsertReader {
        reader,
        buffer: String::new(),
        line: 0,
        finished: false,
    }
}

struct InsertReader<R> {
    reader: R,
    buffer: String,
    line: u64,
    finished: bool,
}

impl<R: BufRead> Iterator for InsertReader<R> {
    type Item = Result<InsertStatement, FoodMartDataError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.finished {
                return None;
            }
            self.buffer.clear();
            match self.reader.read_line(&mut self.buffer) {
                Ok(0) => {
                    self.finished = true;
                    return None;
                }
                Ok(_) => self.line += 1,
                Err(source) => {
                    self.finished = true;
                    return Some(Err(FoodMartDataError::Io {
                        line: self.line + 1,
                        source,
                    }));
                }
            }
            let line = self.buffer.trim_end_matches(['\r', '\n']);
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            return Some(
                parse_insert_statement(trimmed)
                    .map(|mut statement| {
                        statement.line = self.line;
                        statement
                    })
                    .map_err(|source| FoodMartDataError::Parse {
                        line: self.line,
                        source,
                    }),
            );
        }
    }
}

struct Cursor<'a> {
    input: &'a str,
    position: usize,
}

impl<'a> Cursor<'a> {
    fn new(input: &'a str) -> Self {
        Self { input, position: 0 }
    }

    fn whitespace(&mut self) {
        while let Some(character) = self.peek() {
            if !character.is_whitespace() {
                break;
            }
            self.position += character.len_utf8();
        }
    }

    fn keyword(&mut self, keyword: &str) -> Result<(), InsertParseError> {
        self.whitespace();
        let Some(candidate) = self.input.get(self.position..self.position + keyword.len()) else {
            return Err(self.error(format!("expected keyword {keyword}")));
        };
        if !candidate.eq_ignore_ascii_case(keyword) {
            return Err(self.error(format!("expected keyword {keyword}")));
        }
        let end = self.position + keyword.len();
        if self.input[end..]
            .chars()
            .next()
            .is_some_and(|character| character.is_alphanumeric() || matches!(character, '_' | '$'))
        {
            return Err(self.error(format!("expected keyword {keyword}")));
        }
        self.position = end;
        Ok(())
    }

    fn identifier(&mut self) -> Result<String, InsertParseError> {
        self.whitespace();
        match self.peek_byte() {
            Some(quote @ (b'`' | b'"')) => self.quoted(quote, false),
            Some(_) => {
                let start = self.position;
                while let Some(character) = self.peek() {
                    if character.is_whitespace() || matches!(character, '(' | ')' | ',' | ';') {
                        break;
                    }
                    self.position += character.len_utf8();
                }
                if self.position == start {
                    Err(self.error("expected identifier"))
                } else {
                    Ok(self.input[start..self.position].to_owned())
                }
            }
            None => Err(self.error("expected identifier")),
        }
    }

    fn value(&mut self) -> Result<FoodMartValue, InsertParseError> {
        self.whitespace();
        if let Some(quote @ (b'\'' | b'"')) = self.peek_byte() {
            return self.quoted(quote, true).map(FoodMartValue::String);
        }

        let start = self.position;
        while let Some(character) = self.peek() {
            if matches!(character, ',' | ')') {
                break;
            }
            self.position += character.len_utf8();
        }
        let token = self.input[start..self.position].trim();
        if token.is_empty() {
            return Err(self.error("expected value"));
        }
        if token.eq_ignore_ascii_case("NULL") {
            return Ok(FoodMartValue::Null);
        }
        if token.eq_ignore_ascii_case("true") {
            return Ok(FoodMartValue::Boolean(true));
        }
        if token.eq_ignore_ascii_case("false") {
            return Ok(FoodMartValue::Boolean(false));
        }
        if let Ok(value) = token.parse::<i64>() {
            return Ok(FoodMartValue::Integer(value));
        }
        if let Ok(value) = Decimal::from_str(token) {
            return Ok(FoodMartValue::Decimal(value));
        }
        if let Ok(value) = Decimal::from_scientific(token) {
            return Ok(FoodMartValue::Decimal(value));
        }
        Err(self.error(format!("invalid unquoted value {token:?}")))
    }

    fn quoted(&mut self, quote: u8, backslash_escapes: bool) -> Result<String, InsertParseError> {
        self.position += 1;
        let mut output = String::new();
        loop {
            let Some(character) = self.peek() else {
                return Err(self.error("unterminated quoted value"));
            };
            if character == char::from(quote) {
                self.position += 1;
                if self.peek_byte() == Some(quote) {
                    output.push(character);
                    self.position += 1;
                    continue;
                }
                return Ok(output);
            }
            if backslash_escapes && character == '\\' {
                self.position += 1;
                let Some(escaped) = self.peek() else {
                    return Err(self.error("unterminated backslash escape"));
                };
                self.position += escaped.len_utf8();
                match escaped {
                    '0' => output.push('\0'),
                    'n' => output.push('\n'),
                    'r' => output.push('\r'),
                    't' => output.push('\t'),
                    'b' => output.push('\u{0008}'),
                    'Z' => output.push('\u{001a}'),
                    '%' | '_' => {
                        output.push('\\');
                        output.push(escaped);
                    }
                    _ => output.push(escaped),
                }
                continue;
            }
            output.push(character);
            self.position += character.len_utf8();
        }
    }

    fn expect(&mut self, expected: u8) -> Result<(), InsertParseError> {
        self.whitespace();
        if self.consume(expected) {
            Ok(())
        } else {
            Err(self.error(format!("expected {:?}", char::from(expected))))
        }
    }

    fn consume(&mut self, expected: u8) -> bool {
        if self.peek_byte() == Some(expected) {
            self.position += 1;
            true
        } else {
            false
        }
    }

    fn peek(&self) -> Option<char> {
        self.input[self.position..].chars().next()
    }

    fn peek_byte(&self) -> Option<u8> {
        self.input.as_bytes().get(self.position).copied()
    }

    fn is_eof(&self) -> bool {
        self.position == self.input.len()
    }

    fn error(&self, message: impl Into<String>) -> InsertParseError {
        InsertParseError {
            column: self.input[..self.position].chars().count() + 1,
            message: message.into(),
        }
    }
}
