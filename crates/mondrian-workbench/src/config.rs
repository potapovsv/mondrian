use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

pub const DEFAULT_RECENT_LIMIT: usize = 4;
pub const MAX_RECENT_LIMIT: usize = 50;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorkbenchLanguage {
    #[default]
    English,
    Japanese,
}

impl WorkbenchLanguage {
    pub fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Japanese => "ja",
        }
    }

    pub fn from_code(code: &str) -> Self {
        match code {
            "ja" | "ja_JP" => Self::Japanese,
            _ => Self::English,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Japanese => "日本語",
        }
    }
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("configuration path is not set")]
    NoPath,
    #[error("could not read configuration '{}': {source}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not write configuration '{}': {source}", path.display())]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid Java property at line {line}: {message}")]
    Parse { line: usize, message: String },
}

#[derive(Clone, Debug)]
pub struct WorkbenchConfig {
    path: Option<PathBuf>,
    recent_limit: usize,
    language: WorkbenchLanguage,
    recent_schemas: Vec<PathBuf>,
    extra_properties: BTreeMap<String, String>,
}

impl WorkbenchConfig {
    pub fn new_at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
            ..Self::default()
        }
    }

    pub fn default_path() -> Option<PathBuf> {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
        Some(
            PathBuf::from(home)
                .join(".schemaWorkbench")
                .join("workbench.properties"),
        )
    }

    pub fn load_default() -> Result<Self, ConfigError> {
        match Self::default_path() {
            Some(path) => Self::load_at(path),
            None => Ok(Self::default()),
        }
    }

    pub fn load_at(path: impl Into<PathBuf>) -> Result<Self, ConfigError> {
        let path = path.into();
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::new_at(path));
            }
            Err(source) => {
                return Err(ConfigError::Read { path, source });
            }
        };
        let source = bytes
            .iter()
            .map(|byte| char::from(*byte))
            .collect::<String>();
        let properties = parse_java_properties(&source)?;
        let mut config = Self::new_at(path);
        config.recent_limit = properties
            .get("recentSchemaLimit")
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|limit| (1..=MAX_RECENT_LIMIT).contains(limit))
            .unwrap_or(DEFAULT_RECENT_LIMIT);
        config.language = properties
            .get("language")
            .map_or(WorkbenchLanguage::English, |value| {
                WorkbenchLanguage::from_code(value)
            });
        config.extra_properties = properties
            .iter()
            .filter(|(key, _)| !managed_property(key))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let read_limit = config.recent_limit.max(DEFAULT_RECENT_LIMIT);
        for index in (1..=read_limit).rev() {
            if let Some(value) = properties.get(format!("lastUsed{index}").as_str()) {
                config.push_recent(PathBuf::from(value));
            }
        }
        config.recent_schemas.truncate(config.recent_limit);
        Ok(config)
    }

    pub fn save_atomic(&self) -> Result<(), ConfigError> {
        let path = self.path.as_deref().ok_or(ConfigError::NoPath)?;
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(parent).map_err(|source| ConfigError::Write {
            path: parent.to_path_buf(),
            source,
        })?;
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("workbench.properties");
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let temporary = parent.join(format!(".{file_name}.{}.{}.tmp", std::process::id(), nonce));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|source| ConfigError::Write {
                path: temporary.clone(),
                source,
            })?;
        let contents = self.to_java_properties();
        let result = (|| -> Result<(), ConfigError> {
            file.write_all(contents.as_bytes())
                .map_err(|source| ConfigError::Write {
                    path: temporary.clone(),
                    source,
                })?;
            file.sync_all().map_err(|source| ConfigError::Write {
                path: temporary.clone(),
                source,
            })?;
            drop(file);
            std::fs::rename(&temporary, path).map_err(|source| ConfigError::Write {
                path: path.to_path_buf(),
                source,
            })?;
            #[cfg(unix)]
            std::fs::File::open(parent)
                .and_then(|directory| directory.sync_all())
                .map_err(|source| ConfigError::Write {
                    path: parent.to_path_buf(),
                    source,
                })?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        result
    }

    pub fn to_java_properties(&self) -> String {
        let mut properties = self.extra_properties.clone();
        properties.insert("recentSchemaLimit".into(), self.recent_limit.to_string());
        properties.insert("language".into(), self.language.code().into());
        for (index, path) in self.recent_schemas.iter().enumerate() {
            properties.insert(
                format!("lastUsed{}", index + 1),
                path.to_string_lossy().into_owned(),
            );
        }
        let mut output = String::from("#Workbench configuration\n");
        for (key, value) in properties {
            output.push_str(&escape_java_property(&key, true));
            output.push('=');
            output.push_str(&escape_java_property(&value, false));
            output.push('\n');
        }
        output
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn recent_limit(&self) -> usize {
        self.recent_limit
    }

    pub fn set_recent_limit(&mut self, limit: usize) {
        self.recent_limit = limit.clamp(1, MAX_RECENT_LIMIT);
        self.recent_schemas.truncate(self.recent_limit);
    }

    pub fn language(&self) -> WorkbenchLanguage {
        self.language
    }

    pub fn set_language(&mut self, language: WorkbenchLanguage) {
        self.language = language;
    }

    pub fn recent_schemas(&self) -> &[PathBuf] {
        &self.recent_schemas
    }

    pub fn record_recent(&mut self, path: impl Into<PathBuf>) {
        let path = path.into();
        let canonical = std::fs::canonicalize(&path).unwrap_or(path);
        self.push_recent(canonical);
        self.recent_schemas.truncate(self.recent_limit);
    }

    fn push_recent(&mut self, path: PathBuf) {
        self.recent_schemas
            .retain(|existing| !paths_equal(existing, &path));
        self.recent_schemas.insert(0, path);
        self.recent_schemas.truncate(self.recent_limit);
    }

    pub fn remove_missing_recent(&mut self) -> usize {
        let before = self.recent_schemas.len();
        self.recent_schemas.retain(|path| path.is_file());
        before - self.recent_schemas.len()
    }

    pub fn property(&self, key: &str) -> Option<&str> {
        self.extra_properties.get(key).map(String::as_str)
    }

    pub fn set_property(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        if !managed_property(&key) {
            self.extra_properties.insert(key, value.into());
        }
    }
}

impl Default for WorkbenchConfig {
    fn default() -> Self {
        Self {
            path: None,
            recent_limit: DEFAULT_RECENT_LIMIT,
            language: WorkbenchLanguage::English,
            recent_schemas: Vec::new(),
            extra_properties: BTreeMap::new(),
        }
    }
}

fn managed_property(key: &str) -> bool {
    matches!(
        key,
        "recentSchemaLimit" | "language" | "jdbcPassword" | "jdbcConnectionUrl" | "jdbcUsername"
    ) || key
        .strip_prefix("lastUsedUrl")
        .is_some_and(|suffix| suffix.chars().all(|character| character.is_ascii_digit()))
        || key
            .strip_prefix("lastUsed")
            .is_some_and(|suffix| suffix.chars().all(|character| character.is_ascii_digit()))
}

fn paths_equal(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        left.to_string_lossy()
            .replace('/', "\\")
            .eq_ignore_ascii_case(&right.to_string_lossy().replace('/', "\\"))
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

struct LogicalLine {
    number: usize,
    text: String,
}

fn parse_java_properties(source: &str) -> Result<BTreeMap<String, String>, ConfigError> {
    let mut properties = BTreeMap::new();
    for logical in logical_lines(source) {
        let trimmed = logical.text.trim_start_matches([' ', '\t', '\x0c']);
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
            continue;
        }
        let (key, value) = split_property(trimmed);
        let key = unescape_java_property(key).map_err(|message| ConfigError::Parse {
            line: logical.number,
            message,
        })?;
        let value = unescape_java_property(value).map_err(|message| ConfigError::Parse {
            line: logical.number,
            message,
        })?;
        properties.insert(key, value);
    }
    Ok(properties)
}

fn logical_lines(source: &str) -> Vec<LogicalLine> {
    let mut physical = Vec::new();
    let mut start = 0;
    let bytes = source.as_bytes();
    let mut index = 0;
    while index < source.len() {
        if matches!(bytes[index], b'\n' | b'\r') {
            physical.push((start, &source[start..index]));
            if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
                index += 1;
            }
            start = index + 1;
        }
        index += 1;
    }
    if start < source.len() {
        physical.push((start, &source[start..]));
    }

    let mut result = Vec::new();
    let mut current = String::new();
    let mut current_number = 1;
    let mut continuing = false;
    for (offset, line) in physical {
        let number = source[..offset]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count()
            + 1;
        if !continuing {
            current_number = number;
        }
        let part = if continuing {
            line.trim_start_matches([' ', '\t', '\x0c'])
        } else {
            line
        };
        let backslashes = part
            .as_bytes()
            .iter()
            .rev()
            .take_while(|byte| **byte == b'\\')
            .count();
        let continued = backslashes % 2 == 1;
        let end = if continued {
            part.len() - 1
        } else {
            part.len()
        };
        current.push_str(&part[..end]);
        if !continued {
            result.push(LogicalLine {
                number: current_number,
                text: std::mem::take(&mut current),
            });
        }
        continuing = continued;
    }
    if continuing {
        result.push(LogicalLine {
            number: current_number,
            text: current,
        });
    }
    result
}

fn split_property(line: &str) -> (&str, &str) {
    let mut escaped = false;
    let mut separator = line.len();
    let mut whitespace_separator = false;
    for (index, character) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
        } else if matches!(character, '=' | ':') {
            separator = index;
            break;
        } else if matches!(character, ' ' | '\t' | '\x0c') {
            separator = index;
            whitespace_separator = true;
            break;
        }
    }
    if separator == line.len() {
        return (line, "");
    }
    let mut value_start = separator;
    if whitespace_separator {
        while let Some(character) = line[value_start..].chars().next() {
            if !matches!(character, ' ' | '\t' | '\x0c') {
                break;
            }
            value_start += character.len_utf8();
        }
    }
    if matches!(line[value_start..].chars().next(), Some('=' | ':')) {
        value_start += 1;
    }
    while let Some(character) = line[value_start..].chars().next() {
        if !matches!(character, ' ' | '\t' | '\x0c') {
            break;
        }
        value_start += character.len_utf8();
    }
    (&line[..separator], &line[value_start..])
}

pub(crate) fn unescape_java_property(value: &str) -> Result<String, String> {
    let mut characters = value.char_indices();
    let mut output = String::new();
    while let Some((index, character)) = characters.next() {
        if character != '\\' {
            output.push(character);
            continue;
        }
        let Some((_, escaped)) = characters.next() else {
            return Err("dangling escape".into());
        };
        match escaped {
            't' => output.push('\t'),
            'n' => output.push('\n'),
            'r' => output.push('\r'),
            'f' => output.push('\x0c'),
            'u' => {
                let (first, consumed) = parse_unicode_escape(value, index + 2)?;
                for _ in 0..consumed {
                    characters.next();
                }
                if (0xd800..=0xdbff).contains(&first) {
                    let remaining = value[index + 2 + consumed..]
                        .strip_prefix("\\u")
                        .ok_or_else(|| {
                            "high surrogate is not followed by a low surrogate".to_owned()
                        })?;
                    let (second, second_consumed) = parse_unicode_escape(remaining, 0)?;
                    if !(0xdc00..=0xdfff).contains(&second) {
                        return Err("invalid low surrogate".into());
                    }
                    for _ in 0..second_consumed + 2 {
                        characters.next();
                    }
                    let code = 0x10000
                        + ((u32::from(first) - 0xd800) << 10)
                        + (u32::from(second) - 0xdc00);
                    output.push(
                        char::from_u32(code).ok_or_else(|| "invalid unicode escape".to_owned())?,
                    );
                } else if (0xdc00..=0xdfff).contains(&first) {
                    return Err("unpaired low surrogate".into());
                } else {
                    output.push(
                        char::from_u32(u32::from(first))
                            .ok_or_else(|| "invalid unicode escape".to_owned())?,
                    );
                }
            }
            other => output.push(other),
        }
    }
    Ok(output)
}

fn parse_unicode_escape(value: &str, digits_start: usize) -> Result<(u16, usize), String> {
    let end = digits_start + 4;
    let digits = value
        .get(digits_start..end)
        .ok_or_else(|| "incomplete unicode escape".to_owned())?;
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("invalid unicode escape '{digits}'"));
    }
    Ok((
        u16::from_str_radix(digits, 16).map_err(|error| error.to_string())?,
        4,
    ))
}

fn escape_java_property(value: &str, key: bool) -> String {
    let mut output = String::new();
    for (index, character) in value.chars().enumerate() {
        match character {
            '\\' => output.push_str("\\\\"),
            '\t' => output.push_str("\\t"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\x0c' => output.push_str("\\f"),
            ' ' if key || index == 0 => output.push_str("\\ "),
            '=' | ':' if key => {
                output.push('\\');
                output.push(character);
            }
            '#' | '!' if key || index == 0 => {
                output.push('\\');
                output.push(character);
            }
            character if character.is_ascii() => output.push(character),
            character => {
                let mut buffer = [0u16; 2];
                for unit in character.encode_utf16(&mut buffer) {
                    output.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDirectory(PathBuf);

    impl TempDirectory {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "mondrian-workbench-config-{name}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self) -> PathBuf {
            self.0.join("workbench.properties")
        }
    }

    impl Drop for TempDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn java_properties_roundtrip_preserves_escaping_and_recents() {
        let directory = TempDirectory::new("roundtrip");
        let path = directory.file();
        let mut config = WorkbenchConfig::new_at(&path);
        config.set_recent_limit(6);
        config.set_language(WorkbenchLanguage::Japanese);
        config.set_property("custom:key", "value with spaces\tand\nnewline");
        config.set_property("jdbcPassword", "s3cret");
        config.set_property("jdbcConnectionUrl", "postgres://alice:s3cret@localhost/db");
        config.record_recent(PathBuf::from("C:\\Schemas\\Food Mart.xml"));
        config.record_recent(PathBuf::from("日本語.xml"));
        config.save_atomic().unwrap();

        let stored = std::fs::read_to_string(&path).unwrap();
        assert!(stored.contains("custom\\:key=value with spaces\\tand\\nnewline"));
        assert!(stored.contains("C:\\\\Schemas\\\\Food Mart.xml"));
        assert!(stored.contains("\\u65e5"));
        assert!(!stored.contains("jdbcPassword"));
        assert!(!stored.contains("jdbcConnectionUrl"));
        assert!(!stored.contains("s3cret"));

        let loaded = WorkbenchConfig::load_at(&path).unwrap();
        assert_eq!(loaded.recent_limit(), 6);
        assert_eq!(loaded.language(), WorkbenchLanguage::Japanese);
        assert_eq!(
            loaded.property("custom:key"),
            Some("value with spaces\tand\nnewline")
        );
        assert_eq!(loaded.recent_schemas(), config.recent_schemas());
        loaded.save_atomic().unwrap();
        assert_eq!(
            WorkbenchConfig::load_at(&path).unwrap().recent_schemas(),
            config.recent_schemas()
        );
        assert!(
            std::fs::read_dir(directory.0.clone())
                .unwrap()
                .all(|entry| !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".tmp"))
        );
    }

    #[test]
    fn reads_existing_java_format_and_continuations() {
        let directory = TempDirectory::new("java-format");
        let path = directory.file();
        std::fs::write(&path, b"# Java properties\r\nrecentSchemaLimit=5\r\nlanguage=ja\r\ncustom=hello\\u0020world\r\ncontinued=first\\\r\n  second\r\nlastUsed1=C\\:\\\\FoodMart.xml\r\n").unwrap();
        let config = WorkbenchConfig::load_at(&path).unwrap();
        assert_eq!(config.recent_limit(), 5);
        assert_eq!(config.language(), WorkbenchLanguage::Japanese);
        assert_eq!(config.property("custom"), Some("hello world"));
        assert_eq!(config.property("continued"), Some("firstsecond"));
        assert_eq!(
            config.recent_schemas()[0],
            PathBuf::from("C:\\FoodMart.xml")
        );
    }

    #[test]
    fn missing_and_corrupted_files_are_safe() {
        let directory = TempDirectory::new("corrupted");
        let path = directory.file();
        let missing = WorkbenchConfig::load_at(&path).unwrap();
        assert_eq!(missing.recent_limit(), DEFAULT_RECENT_LIMIT);
        assert!(missing.recent_schemas().is_empty());

        std::fs::write(&path, "lastUsed1=bad\\u12G4").unwrap();
        assert!(matches!(
            WorkbenchConfig::load_at(&path),
            Err(ConfigError::Parse { .. })
        ));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "lastUsed1=bad\\u12G4"
        );
    }

    #[test]
    fn recent_schemas_are_deduplicated_ordered_and_limited() {
        let mut config = WorkbenchConfig::default();
        let a = PathBuf::from("a.xml");
        let b = PathBuf::from("b.xml");
        let c = PathBuf::from("c.xml");
        config.record_recent(&a);
        config.record_recent(&b);
        config.record_recent(&a);
        config.record_recent(&c);
        assert_eq!(config.recent_schemas(), &[c.clone(), a.clone(), b.clone()]);
        config.set_recent_limit(2);
        assert_eq!(config.recent_schemas(), &[c.clone(), a.clone()]);
        config.record_recent(PathBuf::from("d.xml"));
        assert_eq!(config.recent_schemas(), &[PathBuf::from("d.xml"), c]);
        assert_eq!(config.recent_schemas().len(), 2);
    }

    #[test]
    fn missing_recents_are_removed_only_by_explicit_action() {
        let directory = TempDirectory::new("missing-recents");
        let existing = directory.0.join("existing.xml");
        std::fs::write(&existing, "schema").unwrap();
        let missing = directory.0.join("missing.xml");
        let mut config = WorkbenchConfig::default();
        config.record_recent(&existing);
        config.record_recent(&missing);
        assert_eq!(config.recent_schemas().len(), 2);
        assert_eq!(config.remove_missing_recent(), 1);
        assert_eq!(
            config.recent_schemas(),
            &[std::fs::canonicalize(existing).unwrap()]
        );
    }

    #[test]
    fn unicode_surrogate_pairs_roundtrip() {
        let parsed = unescape_java_property("smile \\ud83d\\ude00").unwrap();
        assert_eq!(parsed, "smile 😀");
        assert_eq!(escape_java_property(&parsed, false), "smile \\ud83d\\ude00");
    }
}
