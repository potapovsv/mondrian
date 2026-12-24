use crate::settings::is_sensitive_path;
use std::fmt;
use thiserror::Error;

#[derive(Clone, Default, PartialEq, Eq)]
pub struct PropertyList {
    entries: Vec<(String, String)>,
}

impl PropertyList {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(key))
            .map(|(_, value)| value.as_str())
    }

    pub fn put(&mut self, key: impl Into<String>, value: impl Into<String>) -> Option<String> {
        let key = key.into();
        let value = value.into();
        if let Some((_, current)) = self
            .entries
            .iter_mut()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(&key))
        {
            let old = std::mem::replace(current, value);
            if key.eq_ignore_ascii_case("Provider") {
                *current = old.clone();
            }
            return Some(old);
        }
        self.entries.push((key, value));
        None
    }

    pub fn remove(&mut self, key: &str) -> bool {
        let old_len = self.entries.len();
        self.entries
            .retain(|(candidate, _)| !candidate.eq_ignore_ascii_case(key));
        self.entries.len() != old_len
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
    }

    pub fn to_connect_string(&self) -> String {
        self.entries
            .iter()
            .map(|(key, value)| format!("{}={}", key.replace('=', "=="), quote_value(value)))
            .collect::<Vec<_>>()
            .join("; ")
    }

    pub fn redacted(&self) -> Self {
        let mut redacted = self.clone();
        for (key, value) in &mut redacted.entries {
            if is_sensitive_key(key) {
                *value = "<redacted>".to_owned();
            }
        }
        redacted
    }
}

impl fmt::Display for PropertyList {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.redacted().to_connect_string())
    }
}

impl fmt::Debug for PropertyList {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("PropertyList")
            .field(&self.to_string())
            .finish()
    }
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("connect string error at character {position}: {message}")]
pub struct ConnectStringError {
    pub position: usize,
    pub message: String,
}

pub fn parse_connect_string(input: &str) -> Result<PropertyList, ConnectStringError> {
    Parser {
        input: input.chars().collect(),
        position: 0,
    }
    .parse()
}

struct Parser {
    input: Vec<char>,
    position: usize,
}

impl Parser {
    fn parse(mut self) -> Result<PropertyList, ConnectStringError> {
        let mut list = PropertyList::new();
        while self.position < self.input.len() {
            self.skip_whitespace();
            while self.consume(';') {
                self.skip_whitespace();
            }
            if self.position == self.input.len() {
                break;
            }
            let (name, has_value) = self.parse_name()?;
            let value = if has_value {
                self.parse_value()?
            } else {
                String::new()
            };
            list.put(name, value);
        }
        Ok(list)
    }

    fn parse_name(&mut self) -> Result<(String, bool), ConnectStringError> {
        let mut name = String::new();
        while self.position < self.input.len() {
            match self.input[self.position] {
                '=' if self.input.get(self.position + 1) == Some(&'=') => {
                    name.push('=');
                    self.position += 2;
                }
                '=' => {
                    self.position += 1;
                    return Ok((name.trim().to_owned(), true));
                }
                ';' => return Err(self.error("expected `=` in property name")),
                character => {
                    name.push(character);
                    self.position += 1;
                }
            }
        }
        Ok((name.trim().to_owned(), false))
    }

    fn parse_value(&mut self) -> Result<String, ConnectStringError> {
        self.skip_whitespace();
        if self.position == self.input.len() {
            return Ok(String::new());
        }
        if matches!(self.input[self.position], '\'' | '"') {
            let quote = self.input[self.position];
            self.position += 1;
            let mut value = String::new();
            loop {
                let Some(character) = self.input.get(self.position).copied() else {
                    return Err(self.error("unterminated quoted value"));
                };
                self.position += 1;
                if character == quote {
                    if self.input.get(self.position) == Some(&quote) {
                        value.push(quote);
                        self.position += 1;
                    } else {
                        break;
                    }
                } else {
                    value.push(character);
                }
            }
            self.skip_whitespace();
            if self.position < self.input.len() && !self.consume(';') {
                return Err(self.error("unexpected text after quoted value"));
            }
            Ok(value)
        } else {
            let start = self.position;
            while self.position < self.input.len() && self.input[self.position] != ';' {
                self.position += 1;
            }
            let value = self.input[start..self.position]
                .iter()
                .collect::<String>()
                .trim()
                .to_owned();
            self.consume(';');
            Ok(value)
        }
    }

    fn skip_whitespace(&mut self) {
        while self
            .input
            .get(self.position)
            .is_some_and(|character| character.is_whitespace())
        {
            self.position += 1;
        }
    }

    fn consume(&mut self, expected: char) -> bool {
        if self.input.get(self.position) == Some(&expected) {
            self.position += 1;
            true
        } else {
            false
        }
    }

    fn error(&self, message: impl Into<String>) -> ConnectStringError {
        ConnectStringError {
            position: self.position + 1,
            message: message.into(),
        }
    }
}

fn quote_value(value: &str) -> String {
    let needs_quote = value.contains(';')
        || value.starts_with(['\'', '"'])
        || value.chars().next().is_some_and(char::is_whitespace)
        || value.chars().last().is_some_and(char::is_whitespace);
    if needs_quote {
        format!("'{}'", value.replace('\'', "''"))
    } else {
        value.to_owned()
    }
}

fn is_sensitive_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("jdbc") || is_sensitive_path(key)
}
