use crate::{ConfigDiagnostic, DiagnosticKind};
use std::collections::BTreeMap;

pub type JavaProperties = BTreeMap<String, String>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedProperties {
    pub values: JavaProperties,
    pub diagnostics: Vec<ConfigDiagnostic>,
}

pub fn parse_java_properties(input: &[u8]) -> ParsedProperties {
    let units = input
        .iter()
        .map(|byte| u16::from(*byte))
        .collect::<Vec<_>>();
    parse_units(&units)
}

pub fn parse_java_properties_str(input: &str) -> ParsedProperties {
    let units = input.encode_utf16().collect::<Vec<_>>();
    parse_units(&units)
}

fn parse_units(units: &[u16]) -> ParsedProperties {
    let lines = natural_lines(units);
    let mut parsed = ParsedProperties::default();
    let mut index = 0;
    while index < lines.len() {
        let (line_number, mut logical) = lines[index].clone();
        index += 1;
        while has_odd_trailing_backslashes(&logical) {
            logical.pop();
            let Some((_, continuation)) = lines.get(index) else {
                break;
            };
            index += 1;
            let start = continuation
                .iter()
                .position(|unit| !is_space(*unit))
                .unwrap_or(continuation.len());
            logical.extend_from_slice(&continuation[start..]);
        }
        match parse_logical_line(&logical) {
            Ok(Some((key, value))) => {
                parsed.values.insert(key, value);
            }
            Ok(None) => {}
            Err(message) => parsed.diagnostics.push(ConfigDiagnostic {
                kind: DiagnosticKind::MalformedProperties,
                source: None,
                path: None,
                line: Some(line_number),
                message,
            }),
        }
    }
    parsed
}

fn natural_lines(units: &[u16]) -> Vec<(usize, Vec<u16>)> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut position = 0;
    let mut line_number = 1;
    while position < units.len() {
        if matches!(units[position], 0x0a | 0x0d) {
            lines.push((line_number, units[start..position].to_vec()));
            if units[position] == 0x0d && units.get(position + 1) == Some(&0x0a) {
                position += 1;
            }
            position += 1;
            start = position;
            line_number += 1;
        } else {
            position += 1;
        }
    }
    if start < units.len() || units.is_empty() {
        lines.push((line_number, units[start..].to_vec()));
    }
    lines
}

fn has_odd_trailing_backslashes(line: &[u16]) -> bool {
    let count = line
        .iter()
        .rev()
        .take_while(|unit| **unit == b'\\' as u16)
        .count();
    count % 2 == 1
}

fn parse_logical_line(line: &[u16]) -> Result<Option<(String, String)>, String> {
    let mut position = line
        .iter()
        .position(|unit| !is_space(*unit))
        .unwrap_or(line.len());
    if position == line.len() || matches!(line[position], 0x23 | 0x21) {
        return Ok(None);
    }
    let key_start = position;
    let mut escaped = false;
    let mut key_end = line.len();
    let mut value_start = line.len();
    while position < line.len() {
        let unit = line[position];
        if escaped {
            escaped = false;
            position += 1;
            continue;
        }
        if unit == b'\\' as u16 {
            escaped = true;
            position += 1;
            continue;
        }
        if matches!(unit, 0x3d | 0x3a) {
            key_end = position;
            position += 1;
            while position < line.len() && is_space(line[position]) {
                position += 1;
            }
            value_start = position;
            break;
        }
        if is_space(unit) {
            key_end = position;
            while position < line.len() && is_space(line[position]) {
                position += 1;
            }
            if position < line.len() && matches!(line[position], 0x3d | 0x3a) {
                position += 1;
            }
            while position < line.len() && is_space(line[position]) {
                position += 1;
            }
            value_start = position;
            break;
        }
        position += 1;
    }
    let key = unescape(&line[key_start..key_end])?;
    let value = unescape(&line[value_start..])?;
    Ok(Some((key, value)))
}

fn unescape(input: &[u16]) -> Result<String, String> {
    let mut output = Vec::new();
    let mut position = 0;
    while position < input.len() {
        if input[position] != b'\\' as u16 {
            output.push(input[position]);
            position += 1;
            continue;
        }
        position += 1;
        let Some(unit) = input.get(position).copied() else {
            output.push(b'\\' as u16);
            break;
        };
        position += 1;
        match unit {
            0x74 => output.push(0x09),
            0x6e => output.push(0x0a),
            0x72 => output.push(0x0d),
            0x66 => output.push(0x0c),
            0x75 => {
                if position + 4 > input.len() {
                    return Err("incomplete Unicode escape".to_owned());
                }
                let mut value = 0u16;
                for digit in &input[position..position + 4] {
                    value = value
                        .checked_mul(16)
                        .and_then(|value| hex_value(*digit).map(|digit| value + digit))
                        .ok_or_else(|| "invalid Unicode escape".to_owned())?;
                }
                output.push(value);
                position += 4;
            }
            _ => output.push(unit),
        }
    }
    Ok(String::from_utf16_lossy(&output))
}

fn hex_value(unit: u16) -> Option<u16> {
    match unit {
        0x30..=0x39 => Some(unit - 0x30),
        0x41..=0x46 => Some(unit - 0x41 + 10),
        0x61..=0x66 => Some(unit - 0x61 + 10),
        _ => None,
    }
}

fn is_space(unit: u16) -> bool {
    matches!(unit, 0x20 | 0x09 | 0x0c)
}

pub fn escape_java_property(value: &str, key: bool) -> String {
    let mut output = String::new();
    for (index, character) in value.chars().enumerate() {
        match character {
            '\t' => output.push_str("\\t"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\u{000c}' => output.push_str("\\f"),
            '\\' => output.push_str("\\\\"),
            ' ' if key || index == 0 => output.push_str("\\ "),
            '=' | ':' if key => {
                output.push('\\');
                output.push(character);
            }
            '#' | '!' if key || index == 0 => {
                output.push('\\');
                output.push(character);
            }
            character if character <= '\u{00ff}' => output.push(character),
            character => {
                let mut units = [0u16; 2];
                for unit in character.encode_utf16(&mut units) {
                    output.push_str(&format!("\\u{unit:04X}"));
                }
            }
        }
    }
    output
}
