use crate::{EvalError, FunctionValue, Result};
use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use mondrian::ScalarValue;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};

#[derive(Clone, Debug, PartialEq)]
pub enum FormatValue {
    Null,
    Number(Decimal),
    Float(f64),
    Date(NaiveDate),
    Time(NaiveTime),
    DateTime(NaiveDateTime),
    String(String),
    Boolean(bool),
}

impl From<ScalarValue> for FormatValue {
    fn from(value: ScalarValue) -> Self {
        match value {
            ScalarValue::Null => Self::Null,
            ScalarValue::Boolean(value) => Self::Boolean(value),
            ScalarValue::Integer(value) => Self::Number(Decimal::from(value)),
            ScalarValue::Number(value) => Self::Number(value),
            ScalarValue::NonFinite(value) => Self::Float(value.as_f64()),
            ScalarValue::String(value) => Self::String(value),
        }
    }
}

impl From<Decimal> for FormatValue {
    fn from(value: Decimal) -> Self {
        Self::Number(value)
    }
}

impl From<i64> for FormatValue {
    fn from(value: i64) -> Self {
        Self::Number(Decimal::from(value))
    }
}

impl From<f64> for FormatValue {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

impl From<&str> for FormatValue {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl From<String> for FormatValue {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<NaiveDateTime> for FormatValue {
    fn from(value: NaiveDateTime) -> Self {
        Self::DateTime(value)
    }
}

impl From<NaiveDate> for FormatValue {
    fn from(value: NaiveDate) -> Self {
        Self::Date(value)
    }
}

impl From<FunctionValue> for FormatValue {
    fn from(value: FunctionValue) -> Self {
        match value {
            FunctionValue::Scalar(value) => value.into(),
            FunctionValue::Date(value) => Self::Date(value),
            FunctionValue::Time(value) => Self::Time(value),
            FunctionValue::DateTime(value) => Self::DateTime(value),
            FunctionValue::List(_) => Self::Null,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Format {
    pattern: String,
    sections: Vec<String>,
}

impl Format {
    pub fn new(pattern: impl Into<String>) -> Result<Self> {
        let pattern = pattern.into();
        let named = named_format(&pattern).to_owned();
        let sections = split_sections(&named);
        if sections.is_empty() {
            return Err(EvalError::InvalidFormat("empty format".into()));
        }
        Ok(Self {
            pattern,
            sections: sections.into_iter().map(str::to_owned).collect(),
        })
    }

    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    pub fn format_scalar(&self, value: ScalarValue) -> String {
        self.format(value)
    }

    pub fn format(&self, value: impl Into<FormatValue>) -> String {
        let value = value.into();
        if matches!(value, FormatValue::Null) {
            return self
                .sections
                .get(3)
                .map(|section| render_literals(section))
                .unwrap_or_default();
        }
        match value {
            FormatValue::Null => String::new(),
            FormatValue::Boolean(value) => self.format_boolean(value),
            FormatValue::String(value) => self.format_text(value),
            FormatValue::Number(value) => self.format_decimal(value),
            FormatValue::Float(value) => {
                if value.is_nan() {
                    "NaN".into()
                } else if value == f64::INFINITY {
                    "Infinity".into()
                } else if value == f64::NEG_INFINITY {
                    "-Infinity".into()
                } else {
                    Decimal::from_f64_retain(value)
                        .map(|value| self.format_decimal(value))
                        .unwrap_or_else(|| value.to_string())
                }
            }
            FormatValue::Date(value) => {
                self.format_datetime(value.and_hms_opt(0, 0, 0).expect("midnight"))
            }
            FormatValue::Time(value) => self.format_datetime(excel_epoch().and_time(value)),
            FormatValue::DateTime(value) => self.format_datetime(value),
        }
    }

    fn format_boolean(&self, value: bool) -> String {
        match self.pattern.to_ascii_lowercase().as_str() {
            "true/false" => if value { "True" } else { "False" }.into(),
            "yes/no" => if value { "Yes" } else { "No" }.into(),
            "on/off" => if value { "On" } else { "Off" }.into(),
            _ => self.format_decimal(if value { Decimal::ONE } else { Decimal::ZERO }),
        }
    }

    fn format_decimal(&self, value: Decimal) -> String {
        if self.pattern.is_empty() || self.pattern.eq_ignore_ascii_case("General Number") {
            return general_number(value);
        }
        if matches!(
            self.pattern.to_ascii_lowercase().as_str(),
            "true/false" | "yes/no" | "on/off"
        ) {
            let nonzero = !value.is_zero();
            return match self.pattern.to_ascii_lowercase().as_str() {
                "true/false" => if nonzero { "True" } else { "False" }.into(),
                "yes/no" => if nonzero { "Yes" } else { "No" }.into(),
                "on/off" => if nonzero { "On" } else { "Off" }.into(),
                _ => unreachable!(),
            };
        }
        if is_string_pattern(&self.sections[0]) {
            let text = general_number(value);
            return format_string_tokens(&self.sections[0], &text).unwrap_or(text);
        }
        let negative = value.is_sign_negative() && !value.is_zero();
        let explicit_negative = negative && self.sections.len() > 1;
        let index = if negative && self.sections.len() > 1 {
            1
        } else if value.is_zero() && self.sections.len() > 2 {
            2
        } else {
            0
        };
        let rendered = render_numeric_section(
            &self.sections[index],
            value.abs(),
            !explicit_negative && negative,
        );
        if rendered.rounded_zero && !value.is_zero() && self.sections.len() > 1 {
            let zero_index = if self.sections.len() > 2 { 2 } else { 0 };
            return render_numeric_section(&self.sections[zero_index], Decimal::ZERO, false).text;
        }
        rendered.text
    }

    fn format_text(&self, value: String) -> String {
        format_string_tokens(&self.sections[0], &value).unwrap_or(value)
    }

    fn format_datetime(&self, value: NaiveDateTime) -> String {
        let named = match self.pattern.to_ascii_lowercase().as_str() {
            "long date" => Some("dddd, mmmm dd, yyyy"),
            "medium date" => Some("dd-mmm-yy"),
            "short date" => Some("m/d/yy"),
            "long time" => Some("h:mm:ss AM/PM"),
            "medium time" => Some("h:mm AM/PM"),
            "short time" => Some("hh:mm"),
            "general date" => Some("m/d/yy h:mm:ss AM/PM"),
            _ => None,
        };
        let pattern = named.unwrap_or(&self.sections[0]);
        if is_string_pattern(pattern) {
            let text = general_datetime(value);
            return format_string_tokens(pattern, &text).unwrap_or(text);
        }
        if !has_date_tokens(pattern) {
            let duration =
                value.signed_duration_since(excel_epoch().and_hms_opt(0, 0, 0).expect("midnight"));
            let seconds = Decimal::from(duration.num_seconds());
            let days = seconds / Decimal::from(86_400);
            return self.format_decimal(days);
        }
        render_date(pattern, value)
    }
}

#[derive(Clone, Debug)]
enum Token {
    Literal(String),
    Zero,
    Hash,
    Comma,
    Dot,
    Percent,
    Exponent {
        uppercase: bool,
        show_plus: bool,
        digits: usize,
    },
    Upper,
    Lower,
    At,
}

fn parse_tokens(pattern: &str) -> Vec<Token> {
    let chars = pattern.chars().collect::<Vec<_>>();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '\\' if index + 1 < chars.len() => {
                index += 1;
                tokens.push(Token::Literal(chars[index].to_string()));
            }
            '"' => {
                let mut literal = String::new();
                index += 1;
                while index < chars.len() && chars[index] != '"' {
                    literal.push(chars[index]);
                    index += 1;
                }
                tokens.push(Token::Literal(literal));
            }
            '0' => tokens.push(Token::Zero),
            '#' => tokens.push(Token::Hash),
            ',' => tokens.push(Token::Comma),
            '.' => tokens.push(Token::Dot),
            '%' => tokens.push(Token::Percent),
            '>' => tokens.push(Token::Upper),
            '<' => tokens.push(Token::Lower),
            '@' => tokens.push(Token::At),
            '¤' => tokens.push(Token::Literal("$".into())),
            'E' | 'e' if index + 1 < chars.len() && matches!(chars[index + 1], '+' | '-') => {
                let uppercase = chars[index] == 'E';
                let show_plus = chars[index + 1] == '+';
                index += 2;
                let start = index;
                while index < chars.len() && chars[index] == '0' {
                    index += 1;
                }
                tokens.push(Token::Exponent {
                    uppercase,
                    show_plus,
                    digits: index - start,
                });
                continue;
            }
            character => tokens.push(Token::Literal(character.to_string())),
        }
        index += 1;
    }
    tokens
}

struct RenderedNumber {
    text: String,
    rounded_zero: bool,
}

fn render_numeric_section(pattern: &str, original: Decimal, negative: bool) -> RenderedNumber {
    let tokens = parse_tokens(pattern);
    if let Some(exponent_index) = tokens
        .iter()
        .position(|token| matches!(token, Token::Exponent { .. }))
    {
        return render_scientific(&tokens, exponent_index, original, negative);
    }
    let first = tokens
        .iter()
        .position(|token| matches!(token, Token::Zero | Token::Hash));
    let Some(first_digit) = first else {
        return RenderedNumber {
            text: render_token_literals(&tokens),
            rounded_zero: false,
        };
    };
    // A pattern such as ".00#" starts with the decimal point, not with a digit.
    let first = match first_digit.checked_sub(1) {
        Some(previous) if matches!(tokens[previous], Token::Dot) => previous,
        _ => first_digit,
    };
    let last_digit = tokens
        .iter()
        .rposition(|token| matches!(token, Token::Zero | Token::Hash))
        .unwrap();
    let mut core_end = last_digit + 1;
    while core_end < tokens.len() && matches!(tokens[core_end], Token::Comma | Token::Dot) {
        core_end += 1;
    }
    let percent = tokens
        .iter()
        .filter(|token| matches!(token, Token::Percent))
        .count() as i32;
    let dot = (first..core_end).find(|index| matches!(tokens[*index], Token::Dot));
    let trailing_commas = (first..core_end)
        .filter(|index| matches!(tokens[*index], Token::Comma))
        .filter(|index| {
            let end = dot.unwrap_or(core_end);
            *index > last_digit
                || (*index < end
                    && !(*index + 1..end)
                        .any(|next| matches!(tokens[next], Token::Zero | Token::Hash)))
        })
        .count() as i32;
    let min_integer = (first..dot.unwrap_or(core_end))
        .filter(|index| matches!(tokens[*index], Token::Zero))
        .count();
    let fraction_range = dot.map(|dot| dot + 1..core_end);
    let max_fraction = fraction_range
        .clone()
        .map(|range| {
            range
                .filter(|index| matches!(tokens[*index], Token::Zero | Token::Hash))
                .count()
        })
        .unwrap_or(0);
    let min_fraction = fraction_range
        .map(|range| {
            range
                .filter(|index| matches!(tokens[*index], Token::Zero))
                .count()
        })
        .unwrap_or(0);
    let mut value = original.abs();
    if percent > 0 {
        value *= Decimal::from(100_i64.pow(percent as u32));
    }
    if trailing_commas > 0 {
        value /= Decimal::from(1000_i64.pow(trailing_commas as u32));
    }
    let scale = max_fraction.min(28) as u32;
    let mut rounded = value.round_dp_with_strategy(scale, RoundingStrategy::MidpointAwayFromZero);
    let rounded_zero = rounded.is_zero();
    if negative && !rounded_zero {
        rounded = -rounded;
    }
    rounded.rescale(scale);
    let raw = rounded.abs().to_string();
    let (mut integer, mut fraction) = raw
        .split_once('.')
        .map(|(left, right)| (left.to_owned(), right.to_owned()))
        .unwrap_or((raw, String::new()));
    if max_fraction > 28 {
        fraction.extend(std::iter::repeat_n('0', max_fraction - 28));
    }
    while fraction.len() > min_fraction && fraction.ends_with('0') {
        fraction.pop();
    }
    let has_integer_zero =
        (first..dot.unwrap_or(core_end)).any(|index| matches!(tokens[index], Token::Zero));
    if !has_integer_zero && integer == "0" {
        integer.clear();
    }
    if integer.len() < min_integer {
        integer.insert_str(0, &"0".repeat(min_integer - integer.len()));
    }
    if has_grouping(&tokens, first, last_digit) {
        integer = group_digits(&integer, &tokens[first..dot.unwrap_or(core_end)]);
    }
    // The sign precedes the text in front of the digits: -$4,289.24.
    let mut output = String::new();
    if rounded.is_sign_negative() && !rounded_zero {
        output.push('-');
    }
    output.push_str(&render_token_literals(&tokens[..first]));
    output.push_str(&integer);
    if dot.is_some() {
        output.push('.');
        output.push_str(&fraction);
    }
    output.push_str(&render_token_literals(&tokens[core_end..]));
    RenderedNumber {
        text: output,
        rounded_zero,
    }
}

fn render_scientific(
    tokens: &[Token],
    exponent_index: usize,
    value: Decimal,
    negative: bool,
) -> RenderedNumber {
    let Some(float) = value.abs().to_f64() else {
        return RenderedNumber {
            text: value.to_string(),
            rounded_zero: value.is_zero(),
        };
    };
    let mut exponent = if float == 0.0 {
        0
    } else {
        float.log10().floor() as i32
    };
    let mut mantissa = if float == 0.0 {
        0.0
    } else {
        float / 10_f64.powi(exponent)
    };
    let fraction_digits = tokens[..exponent_index]
        .iter()
        .position(|token| matches!(token, Token::Dot))
        .map(|dot| {
            tokens[dot + 1..exponent_index]
                .iter()
                .filter(|token| matches!(token, Token::Zero | Token::Hash))
                .count()
        })
        .unwrap_or(0);
    mantissa = (mantissa * 10_f64.powi(fraction_digits as i32)).round()
        / 10_f64.powi(fraction_digits as i32);
    if mantissa >= 10.0 {
        mantissa /= 10.0;
        exponent += 1;
    }
    let mut output = render_token_literals(
        &tokens[..tokens
            .iter()
            .position(|token| matches!(token, Token::Zero | Token::Hash))
            .unwrap_or(0)],
    );
    if negative && mantissa != 0.0 {
        output.push('-');
    }
    output.push_str(&format!("{mantissa:.fraction_digits$}"));
    for token in &tokens[exponent_index..] {
        match token {
            Token::Exponent {
                uppercase,
                show_plus,
                digits,
            } => {
                output.push(if *uppercase { 'E' } else { 'e' });
                if exponent < 0 || *show_plus {
                    output.push(if exponent < 0 { '-' } else { '+' });
                }
                output.push_str(&format!("{:0width$}", exponent.abs(), width = *digits));
            }
            _ => output.push_str(&render_token_literals(std::slice::from_ref(token))),
        }
    }
    RenderedNumber {
        text: output,
        rounded_zero: mantissa == 0.0,
    }
}

fn render_token_literals(tokens: &[Token]) -> String {
    let mut output = String::new();
    for token in tokens {
        match token {
            Token::Literal(value) => output.push_str(value),
            Token::Percent => output.push('%'),
            Token::Upper => output.push('>'),
            Token::Lower => output.push('<'),
            Token::At => output.push('@'),
            Token::Dot => output.push('.'),
            Token::Exponent { uppercase, .. } => output.push(if *uppercase { 'E' } else { 'e' }),
            Token::Zero | Token::Hash | Token::Comma => {}
        }
    }
    output
}

fn has_grouping(tokens: &[Token], first: usize, last_digit: usize) -> bool {
    (first..last_digit).any(|index| matches!(tokens[index], Token::Comma))
}

fn group_digits(integer: &str, integer_tokens: &[Token]) -> String {
    if integer.is_empty() {
        return String::new();
    }
    let mut groups = Vec::new();
    let mut count = 0;
    for token in integer_tokens {
        match token {
            Token::Zero | Token::Hash => count += 1,
            Token::Comma => {
                groups.push(count);
                count = 0;
            }
            _ => {}
        }
    }
    groups.push(count);
    let right = groups.last().copied().unwrap_or(3).max(3);
    let repeated = if groups.len() > 2 {
        groups[groups.len() - 2].max(1)
    } else {
        right
    };
    let chars = integer.chars().collect::<Vec<_>>();
    let mut output = Vec::new();
    let mut end = chars.len();
    let mut size = right;
    while end > 0 {
        let start = end.saturating_sub(size);
        output.push(chars[start..end].iter().collect::<String>());
        end = start;
        size = repeated;
    }
    output.into_iter().rev().collect::<Vec<_>>().join(",")
}

fn is_string_pattern(pattern: &str) -> bool {
    let tokens = parse_tokens(pattern);
    tokens
        .iter()
        .any(|token| matches!(token, Token::Upper | Token::Lower))
        && !tokens
            .iter()
            .any(|token| matches!(token, Token::Zero | Token::Hash))
}

fn format_string_tokens(pattern: &str, value: &str) -> Option<String> {
    let tokens = parse_tokens(pattern);
    if !tokens
        .iter()
        .any(|token| matches!(token, Token::Upper | Token::Lower))
    {
        return None;
    }
    let mut output = String::new();
    for token in tokens {
        match token {
            Token::Upper => output.push_str(&value.to_uppercase()),
            Token::Lower => output.push_str(&value.to_lowercase()),
            // Mondrian treats "@" as a literal; only ">" and "<" insert the value.
            Token::At => output.push('@'),
            Token::Literal(value) => output.push_str(&value),
            Token::Percent => output.push('%'),
            Token::Dot => output.push('.'),
            _ => {}
        }
    }
    Some(output)
}

fn split_sections(pattern: &str) -> Vec<&str> {
    let mut sections = Vec::new();
    let mut start = 0;
    let mut escaped = false;
    let mut quoted = false;
    for (index, character) in pattern.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => {
                sections.push(&pattern[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    sections.push(&pattern[start..]);
    sections
}

fn named_format(pattern: &str) -> &str {
    match pattern.to_ascii_lowercase().as_str() {
        "currency" => "$#,##0.00;($#,##0.00)",
        "fixed" => "0",
        "standard" => "#,##0",
        "percent" => "0.00%",
        "scientific" => "0.00e+00",
        _ => pattern,
    }
}

fn render_literals(pattern: &str) -> String {
    render_token_literals(&parse_tokens(pattern))
}

fn general_number(value: Decimal) -> String {
    let normalized = value.normalize();
    normalized.to_string()
}

fn excel_epoch() -> NaiveDate {
    NaiveDate::from_ymd_opt(1899, 12, 30).expect("valid Excel epoch")
}

fn general_datetime(value: NaiveDateTime) -> String {
    let hour = value.hour();
    let hour12 = match hour % 12 {
        0 => 12,
        value => value,
    };
    format!(
        "{}/{}/{} {}:{:02}:{:02} {}",
        value.month(),
        value.day(),
        value.year() % 100,
        hour12,
        value.minute(),
        value.second(),
        if hour < 12 { "am" } else { "pm" }
    )
}

fn has_date_tokens(pattern: &str) -> bool {
    let mut escaped = false;
    let mut quoted = false;
    for character in pattern.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' => escaped = true,
            '"' => quoted = !quoted,
            'y' | 'Y' | 'm' | 'M' | 'd' | 'D' | 'h' | 'H' | 'n' | 'N' | 's' | 'S' | 'q' | 'Q'
            | 'w' | 'W'
                if !quoted =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn push_padded(output: &mut String, value: u32, count: usize) {
    let width = count.min(2);
    output.push_str(&format!("{value:0width$}"));
}

fn render_date(pattern: &str, value: NaiveDateTime) -> String {
    const MONTHS_LONG: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    const MONTHS_SHORT: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    const DAYS_LONG: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    const DAYS_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let chars = pattern.chars().collect::<Vec<_>>();
    let am_pm = pattern.to_ascii_lowercase().contains("am/pm");
    let mut output = String::new();
    let mut index = 0;
    let mut previous_hour = false;
    while index < chars.len() {
        if chars[index] == '\\' && index + 1 < chars.len() {
            index += 1;
            output.push(chars[index]);
            index += 1;
            previous_hour = false;
            continue;
        }
        if chars[index] == '"' {
            index += 1;
            while index < chars.len() && chars[index] != '"' {
                output.push(chars[index]);
                index += 1;
            }
            index += 1;
            previous_hour = false;
            continue;
        }
        let remaining = chars[index..]
            .iter()
            .collect::<String>()
            .to_ascii_lowercase();
        if remaining.starts_with("am/pm") {
            output.push_str(if value.hour() < 12 { "AM" } else { "PM" });
            index += 5;
            previous_hour = false;
            continue;
        }
        if remaining.starts_with("a/p") {
            output.push_str(if value.hour() < 12 { "A" } else { "P" });
            index += 3;
            previous_hour = false;
            continue;
        }
        let character = chars[index].to_ascii_lowercase();
        if matches!(character, 'y' | 'm' | 'd' | 'h' | 'n' | 's' | 'q' | 'w') {
            let mut count = 1;
            while index + count < chars.len()
                && chars[index + count].to_ascii_lowercase() == character
            {
                count += 1;
            }
            match character {
                'y' => match count {
                    1 => output.push_str(&value.ordinal().to_string()),
                    2 => output.push_str(&format!("{:02}", value.year() % 100)),
                    3 => output.push_str(&format!("{:02}{}", value.year() % 100, value.ordinal())),
                    _ => output.push_str(&format!("{:04}", value.year())),
                },
                'm' => {
                    let next_non_separator = chars[index + count..]
                        .iter()
                        .find(|character| !matches!(character, ':' | ' '));
                    let minutes =
                        previous_hour || (next_non_separator == Some(&'s') && output.contains(':'));
                    if minutes {
                        push_padded(&mut output, value.minute(), count);
                    } else {
                        match count {
                            1 => output.push_str(&value.month().to_string()),
                            2 => output.push_str(&format!("{:02}", value.month())),
                            3 => output.push_str(MONTHS_SHORT[(value.month() - 1) as usize]),
                            _ => output.push_str(MONTHS_LONG[(value.month() - 1) as usize]),
                        }
                    }
                }
                'd' => {
                    match count {
                        1 => output.push_str(&value.day().to_string()),
                        2 => output.push_str(&format!("{:02}", value.day())),
                        3 => output
                            .push_str(DAYS_SHORT[value.weekday().num_days_from_sunday() as usize]),
                        _ => output
                            .push_str(DAYS_LONG[value.weekday().num_days_from_sunday() as usize]),
                    }
                }
                'h' => {
                    let hour = if am_pm && chars[index].is_lowercase() {
                        match value.hour() % 12 {
                            0 => 12,
                            hour => hour,
                        }
                    } else {
                        value.hour()
                    };
                    push_padded(&mut output, hour, count);
                }
                'n' => push_padded(&mut output, value.minute(), count),
                's' => push_padded(&mut output, value.second(), count),
                'q' => output.push_str(&((value.month() - 1) / 3 + 1).to_string()),
                'w' if count == 1 => {
                    output.push_str(&(value.weekday().num_days_from_sunday() + 1).to_string())
                }
                'w' => output.push_str(&value.iso_week().week().to_string()),
                _ => unreachable!(),
            }
            previous_hour = character == 'h';
            index += count;
            continue;
        }
        output.push(chars[index]);
        if !matches!(chars[index], ':' | '/' | ' ') {
            previous_hour = false;
        }
        index += 1;
    }
    output
}

#[cfg(test)]
mod tests;
