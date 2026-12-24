use crate::{
    EvalError, Format, FormatValue, FunctionRegistry, FunctionSignature,
    FunctionValue, Result, ValueType,
};
use chrono::{Datelike, Months, NaiveDate, NaiveDateTime, Timelike};
use rust_decimal::Decimal;
use std::str::FromStr;

pub fn int(number: f64) -> i64 {
    number.floor() as i64
}

pub fn fix(number: f64) -> i64 {
    number.trunc() as i64
}

pub fn round(number: f64, digits: i32) -> f64 {
    let factor = 10_f64.powi(digits);
    (number * factor).round() / factor
}

pub fn c_int(number: f64) -> i64 {
    let rounded = number.round();
    if number.fract().abs() == 0.5 && (rounded as i64) % 2 != 0 {
        rounded as i64 - number.signum() as i64
    } else {
        rounded as i64
    }
}

pub fn hex(number: i64) -> String {
    format!("{:X}", number as i32)
}

pub fn oct(number: i64) -> String {
    format!("{:o}", number as i32)
}

pub fn val(value: &str) -> f64 {
    let compact = value
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect::<String>();
    if let Some(hex) = compact
        .strip_prefix("&H")
        .or_else(|| compact.strip_prefix("&h"))
    {
        let digits = hex
            .chars()
            .take_while(char::is_ascii_hexdigit)
            .collect::<String>();
        return i32::from_str_radix(&digits, 16)
            .map(|value| f64::from(value))
            .unwrap_or(0.0);
    }
    if let Some(octal) = compact
        .strip_prefix("&O")
        .or_else(|| compact.strip_prefix("&o"))
    {
        let digits = octal
            .chars()
            .take_while(|character| matches!(character, '0'..='7'))
            .collect::<String>();
        return i32::from_str_radix(&digits, 8)
            .map(|value| f64::from(value))
            .unwrap_or(0.0);
    }
    let mut end = 0;
    for (index, character) in compact.char_indices() {
        if character.is_ascii_digit()
            || matches!(character, '+' | '-' | '.' | 'e' | 'E')
            || (matches!(character, 'd' | 'D') && end > 0)
        {
            end = index + character.len_utf8();
        } else {
            break;
        }
    }
    compact[..end].parse().unwrap_or(0.0)
}

pub fn left(value: &str, length: usize) -> String {
    value.chars().take(length).collect()
}

pub fn right(value: &str, length: usize) -> String {
    let chars = value.chars().collect::<Vec<_>>();
    chars[chars.len().saturating_sub(length)..].iter().collect()
}

pub fn mid(value: &str, start: usize, length: Option<usize>) -> String {
    let characters = value.chars().skip(start.saturating_sub(1));
    match length {
        Some(length) => characters.take(length).collect(),
        None => characters.collect(),
    }
}

pub fn in_str(haystack: &str, needle: &str, start: usize, ignore_case: bool) -> usize {
    let offset = haystack
        .char_indices()
        .nth(start.saturating_sub(1))
        .map(|(index, _)| index)
        .unwrap_or(haystack.len());
    let remaining = &haystack[offset..];
    let found = if ignore_case {
        remaining.to_lowercase().find(&needle.to_lowercase())
    } else {
        remaining.find(needle)
    };
    found
        .map(|index| remaining[..index].chars().count() + start)
        .unwrap_or(0)
}

pub fn in_str_rev(haystack: &str, needle: &str, ignore_case: bool) -> usize {
    let found = if ignore_case {
        haystack.to_lowercase().rfind(&needle.to_lowercase())
    } else {
        haystack.rfind(needle)
    };
    found
        .map(|index| haystack[..index].chars().count() + 1)
        .unwrap_or(0)
}

pub fn str_comp(left: &str, right: &str, ignore_case: bool) -> i64 {
    let ordering = if ignore_case {
        left.to_lowercase().cmp(&right.to_lowercase())
    } else {
        left.cmp(right)
    };
    match ordering {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub fn replace(
    value: &str,
    find: &str,
    replacement: &str,
    start: usize,
    count: i64,
    ignore_case: bool,
) -> String {
    if find.is_empty() || count == 0 {
        return value.to_owned();
    }
    let offset = value
        .char_indices()
        .nth(start.saturating_sub(1))
        .map(|(index, _)| index)
        .unwrap_or(value.len());
    let mut output = value[..offset].to_owned();
    let mut remaining = &value[offset..];
    let mut replacements = 0_i64;
    loop {
        if count >= 0 && replacements >= count {
            output.push_str(remaining);
            break;
        }
        let found = if ignore_case {
            remaining.to_lowercase().find(&find.to_lowercase())
        } else {
            remaining.find(find)
        };
        let Some(index) = found else {
            output.push_str(remaining);
            break;
        };
        output.push_str(&remaining[..index]);
        output.push_str(replacement);
        remaining = &remaining[index + find.len()..];
        replacements += 1;
    }
    output
}

pub fn date_add(interval: &str, number: i64, date: NaiveDateTime) -> Result<NaiveDateTime> {
    let result = match interval.to_ascii_lowercase().as_str() {
        "yyyy" => add_months(
            date,
            number
                .checked_mul(12)
                .ok_or_else(|| EvalError::InvalidArgument("date overflow".into()))?,
        ),
        "q" => add_months(
            date,
            number
                .checked_mul(3)
                .ok_or_else(|| EvalError::InvalidArgument("date overflow".into()))?,
        ),
        "m" => add_months(date, number),
        "y" | "d" | "w" => date.checked_add_signed(chrono::Duration::days(number)),
        "ww" => date.checked_add_signed(chrono::Duration::days(
            number
                .checked_mul(7)
                .ok_or_else(|| EvalError::InvalidArgument("date overflow".into()))?,
        )),
        "h" => date.checked_add_signed(chrono::Duration::hours(number)),
        "n" => date.checked_add_signed(chrono::Duration::minutes(number)),
        "s" => date.checked_add_signed(chrono::Duration::seconds(number)),
        _ => {
            return Err(EvalError::InvalidArgument(format!(
                "unknown date interval {interval:?}"
            )));
        }
    };
    result.ok_or_else(|| EvalError::InvalidArgument("date result is out of range".into()))
}

fn add_months(date: NaiveDateTime, months: i64) -> Option<NaiveDateTime> {
    if months >= 0 {
        date.checked_add_months(Months::new(months as u32))
    } else {
        date.checked_sub_months(Months::new(months.unsigned_abs() as u32))
    }
}

pub fn date_diff(interval: &str, first: NaiveDateTime, second: NaiveDateTime) -> Result<i64> {
    let duration = second - first;
    Ok(match interval.to_ascii_lowercase().as_str() {
        "yyyy" => i64::from(second.year() - first.year()),
        "q" => {
            (i64::from(second.year() - first.year()) * 12 + i64::from(second.month())
                - i64::from(first.month()))
                / 3
        }
        "m" => {
            i64::from(second.year() - first.year()) * 12 + i64::from(second.month())
                - i64::from(first.month())
        }
        "y" | "d" | "w" => second.date().signed_duration_since(first.date()).num_days(),
        "ww" => second
            .date()
            .signed_duration_since(first.date())
            .num_weeks(),
        "h" => duration.num_hours(),
        "n" => duration.num_minutes(),
        "s" => duration.num_seconds(),
        _ => {
            return Err(EvalError::InvalidArgument(format!(
                "unknown date interval {interval:?}"
            )));
        }
    })
}

pub fn date_part(interval: &str, date: NaiveDateTime) -> Result<i64> {
    Ok(match interval.to_ascii_lowercase().as_str() {
        "yyyy" => i64::from(date.year()),
        "q" => i64::from((date.month() - 1) / 3 + 1),
        "m" => i64::from(date.month()),
        "y" => i64::from(date.ordinal()),
        "d" => i64::from(date.day()),
        "w" => i64::from(weekday(date, 1)),
        "ww" => i64::from(date.iso_week().week()),
        "h" => i64::from(date.hour()),
        "n" => i64::from(date.minute()),
        "s" => i64::from(date.second()),
        _ => {
            return Err(EvalError::InvalidArgument(format!(
                "unknown date interval {interval:?}"
            )));
        }
    })
}

pub fn date_serial(year: i32, month: i32, day: i32) -> Result<NaiveDateTime> {
    let base = NaiveDate::from_ymd_opt(year, 1, 1)
        .ok_or_else(|| EvalError::InvalidArgument("invalid year".into()))?;
    let base = if month >= 1 {
        base.checked_add_months(Months::new((month - 1) as u32))
    } else {
        base.checked_sub_months(Months::new((1 - month) as u32))
    }
    .ok_or_else(|| EvalError::InvalidArgument("invalid month".into()))?;
    let date = base
        .checked_add_signed(chrono::Duration::days(i64::from(day - 1)))
        .ok_or_else(|| EvalError::InvalidArgument("invalid day".into()))?;
    Ok(date.and_hms_opt(0, 0, 0).expect("midnight is valid"))
}

pub fn time_serial(hour: i64, minute: i64, second: i64) -> Result<NaiveDateTime> {
    NaiveDate::from_ymd_opt(1899, 12, 30)
        .expect("valid epoch")
        .and_hms_opt(0, 0, 0)
        .expect("midnight")
        .checked_add_signed(chrono::Duration::seconds(
            hour * 3600 + minute * 60 + second,
        ))
        .ok_or_else(|| EvalError::InvalidArgument("time is out of range".into()))
}

pub fn weekday(date: NaiveDateTime, first_day: u32) -> u32 {
    let current = date.weekday().num_days_from_sunday() + 1;
    ((current + 7 - first_day) % 7) + 1
}

pub fn month_name(month: u32, abbreviate: bool) -> Result<&'static str> {
    const LONG: [&str; 12] = [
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
    const SHORT: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    if !(1..=12).contains(&month) {
        return Err(EvalError::InvalidArgument(
            "month must be between 1 and 12".into(),
        ));
    }
    Ok(if abbreviate {
        SHORT[(month - 1) as usize]
    } else {
        LONG[(month - 1) as usize]
    })
}

pub fn weekday_name(day: u32, abbreviate: bool, first_day: u32) -> Result<&'static str> {
    const LONG: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    const SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    if !(1..=7).contains(&day) || !(1..=7).contains(&first_day) {
        return Err(EvalError::InvalidArgument(
            "weekday must be between 1 and 7".into(),
        ));
    }
    let index = (day + first_day - 2) % 7;
    Ok(if abbreviate {
        SHORT[index as usize]
    } else {
        LONG[index as usize]
    })
}

pub fn fv(rate: f64, nper: f64, pmt: f64, pv: f64, due: bool) -> f64 {
    if rate == 0.0 {
        -(pv + nper * pmt)
    } else {
        let r1 = rate + 1.0;
        ((1.0 - r1.powf(nper)) * if due { r1 } else { 1.0 } * pmt) / rate - pv * r1.powf(nper)
    }
}

pub fn pv(rate: f64, nper: f64, pmt: f64, fv: f64, due: bool) -> f64 {
    if rate == 0.0 {
        -(nper * pmt + fv)
    } else {
        let r1 = rate + 1.0;
        (((1.0 - r1.powf(nper)) / rate) * if due { r1 } else { 1.0 } * pmt - fv) / r1.powf(nper)
    }
}

pub fn pmt(rate: f64, nper: f64, pv: f64, fv: f64, due: bool) -> f64 {
    if rate == 0.0 {
        -(fv + pv) / nper
    } else {
        let r1 = rate + 1.0;
        (fv + pv * r1.powf(nper)) * rate / (if due { r1 } else { 1.0 } * (1.0 - r1.powf(nper)))
    }
}

pub fn ipmt(rate: f64, period: f64, nper: f64, pv: f64, fv: f64, due: bool) -> f64 {
    let payment = pmt(rate, nper, pv, fv, due);
    -(pv - self::pv(rate, period - 1.0, payment, fv, due)) * rate
}

pub fn ppmt(rate: f64, period: f64, nper: f64, pv: f64, fv: f64, due: bool) -> f64 {
    pmt(rate, nper, pv, fv, due) - ipmt(rate, period, nper, pv, fv, due)
}

pub fn nper(rate: f64, payment: f64, pv: f64, fv: f64, due: bool) -> f64 {
    if rate == 0.0 {
        return -(fv + pv) / payment;
    }
    let r1 = rate + 1.0;
    let adjusted = if due { r1 } else { 1.0 } * payment / rate;
    ((adjusted - fv).abs().ln() - (pv + adjusted).abs().ln()) / r1.ln()
}

pub fn npv(rate: f64, cashflows: &[f64]) -> f64 {
    cashflows
        .iter()
        .enumerate()
        .map(|(index, value)| value / (1.0 + rate).powi(index as i32 + 1))
        .sum()
}

pub fn irr(cashflows: &[f64], guess: f64) -> Result<f64> {
    if cashflows.len() < 2
        || !cashflows.iter().any(|value| *value < 0.0)
        || !cashflows.iter().any(|value| *value > 0.0)
    {
        return Err(EvalError::InvalidArgument(
            "IRR requires positive and negative cash flows".into(),
        ));
    }
    let mut low = -0.999_999_999;
    let mut high = 1.0_f64.max(guess.abs() * 2.0);
    let npv_at = |rate| {
        cashflows
            .iter()
            .enumerate()
            .map(|(index, value)| *value / (1.0 + rate).powi(index as i32))
            .sum::<f64>()
    };
    for _ in 0..200 {
        let middle = (low + high) / 2.0;
        if npv_at(middle) * npv_at(low) <= 0.0 {
            high = middle;
        } else {
            low = middle;
        }
    }
    Ok((low + high) / 2.0)
}

pub fn mirr(cashflows: &[f64], finance_rate: f64, reinvest_rate: f64) -> Result<f64> {
    if cashflows.len() < 2 {
        return Err(EvalError::InvalidArgument(
            "MIRR requires at least two cash flows".into(),
        ));
    }
    let n = cashflows.len() as i32;
    let positive = cashflows
        .iter()
        .enumerate()
        .filter(|(_, value)| **value > 0.0)
        .map(|(index, value)| value * (1.0 + reinvest_rate).powi(n - index as i32 - 1))
        .sum::<f64>();
    let negative = cashflows
        .iter()
        .enumerate()
        .filter(|(_, value)| **value < 0.0)
        .map(|(index, value)| value / (1.0 + finance_rate).powi(index as i32))
        .sum::<f64>();
    Ok((-positive / negative).powf(1.0 / f64::from(n - 1)) - 1.0)
}

pub fn rate(nper: f64, payment: f64, pv: f64, future: f64, due: bool, guess: f64) -> Result<f64> {
    if nper <= 0.0 {
        return Err(EvalError::InvalidArgument(
            "number of periods must be positive".into(),
        ));
    }
    let mut low = -0.999_999_999;
    let mut high = 1.0_f64.max(guess.abs() * 2.0);
    for _ in 0..200 {
        let middle = (low + high) / 2.0;
        if (fv(middle, nper, payment, pv, due) - future)
            * (fv(low, nper, payment, pv, due) - future)
            <= 0.0
        {
            high = middle;
        } else {
            low = middle;
        }
    }
    Ok((low + high) / 2.0)
}

fn unary_number(arguments: &[FunctionValue], function: fn(f64) -> f64) -> Result<FunctionValue> {
    if arguments[0].is_null() {
        return Ok(FunctionValue::null());
    }
    FunctionValue::from_f64(function(arguments[0].as_f64()?))
}

fn binary_number(
    arguments: &[FunctionValue],
    function: fn(f64, f64) -> f64,
) -> Result<FunctionValue> {
    if arguments.iter().any(FunctionValue::is_null) {
        return Ok(FunctionValue::null());
    }
    FunctionValue::from_f64(function(arguments[0].as_f64()?, arguments[1].as_f64()?))
}

fn signature(parameters: Vec<ValueType>, return_type: ValueType) -> FunctionSignature {
    FunctionSignature::new(parameters, return_type)
}

fn scalar_stat(arguments: &[FunctionValue], operation: &str) -> Result<FunctionValue> {
    let values = arguments
        .iter()
        .flat_map(|argument| match argument {
            FunctionValue::List(values) => values.clone(),
            value => vec![value.clone()],
        })
        .filter(|value| !value.is_null())
        .map(|value| value.as_f64())
        .collect::<Result<Vec<_>>>()?;
    if values.is_empty() {
        return Ok(FunctionValue::null());
    }
    let result = match operation {
        "sum" => values.iter().sum(),
        "avg" => values.iter().sum::<f64>() / values.len() as f64,
        "min" => values.into_iter().fold(f64::INFINITY, f64::min),
        "max" => values.into_iter().fold(f64::NEG_INFINITY, f64::max),
        "var" | "stdev" => {
            let mean = values.iter().sum::<f64>() / values.len() as f64;
            let variance = values
                .iter()
                .map(|value| (value - mean).powi(2))
                .sum::<f64>()
                / values.len() as f64;
            if operation == "var" {
                variance
            } else {
                variance.sqrt()
            }
        }
        _ => unreachable!(),
    };
    FunctionValue::from_f64(result)
}

pub fn register(registry: &mut FunctionRegistry) {
    let number = ValueType::Number;
    let string = ValueType::String;
    for (name, function) in [
        ("Abs", f64::abs as fn(f64) -> f64),
        ("Atn", f64::atan),
        ("Cos", f64::cos),
        ("Exp", f64::exp),
        ("Log", f64::ln),
        ("Sin", f64::sin),
        ("Sqr", f64::sqrt),
        ("Tan", f64::tan),
    ] {
        registry.register_native(
            name,
            signature(vec![number], number),
            move |arguments, _| unary_number(arguments, function),
        );
    }
    registry.register_native(
        "Int",
        signature(vec![number], ValueType::Integer),
        |arguments, _| {
            if arguments[0].is_null() {
                Ok(FunctionValue::null())
            } else {
                Ok(FunctionValue::integer(int(arguments[0].as_f64()?)))
            }
        },
    );
    registry.register_native(
        "Fix",
        signature(vec![number], ValueType::Integer),
        |arguments, _| {
            if arguments[0].is_null() {
                Ok(FunctionValue::null())
            } else {
                Ok(FunctionValue::integer(fix(arguments[0].as_f64()?)))
            }
        },
    );
    registry.register_native(
        "Sgn",
        signature(vec![number], ValueType::Integer),
        |arguments, _| {
            if arguments[0].is_null() {
                Ok(FunctionValue::null())
            } else {
                Ok(FunctionValue::integer(
                    arguments[0].as_f64()?.signum() as i64
                ))
            }
        },
    );
    registry.register_native(
        "Round",
        signature(vec![number, ValueType::Integer], number).optional(1, Some(2)),
        |arguments, _| {
            if arguments[0].is_null() {
                Ok(FunctionValue::null())
            } else {
                FunctionValue::from_f64(round(
                    arguments[0].as_f64()?,
                    arguments
                        .get(1)
                        .map(FunctionValue::as_i64)
                        .transpose()?
                        .unwrap_or(0) as i32,
                ))
            }
        },
    );
    registry.register_native(
        "CInt",
        signature(vec![ValueType::Any], ValueType::Integer),
        |arguments, _| {
            if arguments[0].is_null() {
                Ok(FunctionValue::null())
            } else {
                Ok(FunctionValue::integer(c_int(arguments[0].as_f64()?)))
            }
        },
    );
    registry.register_native(
        "CBool",
        signature(vec![ValueType::Any], ValueType::Boolean),
        |arguments, _| Ok(FunctionValue::boolean(arguments[0].as_bool()?)),
    );
    registry.register_native(
        "CDbl",
        signature(vec![ValueType::Any], number),
        |arguments, _| FunctionValue::from_f64(arguments[0].as_f64()?),
    );
    registry.register_native("Hex", signature(vec![number], string), |arguments, _| {
        Ok(FunctionValue::string(hex(arguments[0].as_i64()?)))
    });
    registry.register_native("Oct", signature(vec![number], string), |arguments, _| {
        Ok(FunctionValue::string(oct(arguments[0].as_i64()?)))
    });
    registry.register_native("Val", signature(vec![string], number), |arguments, _| {
        FunctionValue::from_f64(val(&arguments[0].as_str()?))
    });
    registry.register_native("Str", signature(vec![number], string), |arguments, _| {
        let value = arguments[0].as_f64()?;
        Ok(FunctionValue::string(if value >= 0.0 {
            format!(" {value}")
        } else {
            value.to_string()
        }))
    });
    registry.register_native(
        "Len",
        signature(vec![ValueType::Any], ValueType::Integer),
        |arguments, _| {
            Ok(FunctionValue::integer(
                arguments[0].as_str()?.chars().count() as i64,
            ))
        },
    );
    registry.register_native("LCase", signature(vec![string], string), |arguments, _| {
        if arguments[0].is_null() {
            Ok(FunctionValue::null())
        } else {
            Ok(FunctionValue::string(arguments[0].as_str()?.to_lowercase()))
        }
    });
    registry.register_native("UCase", signature(vec![string], string), |arguments, _| {
        if arguments[0].is_null() {
            Ok(FunctionValue::null())
        } else {
            Ok(FunctionValue::string(arguments[0].as_str()?.to_uppercase()))
        }
    });
    for (name, trimmer) in [
        ("LTrim", str::trim_start as fn(&str) -> &str),
        ("RTrim", str::trim_end),
        ("Trim", str::trim),
    ] {
        registry.register_native(
            name,
            signature(vec![string], string),
            move |arguments, _| {
                if arguments[0].is_null() {
                    Ok(FunctionValue::null())
                } else {
                    Ok(FunctionValue::string(trimmer(&arguments[0].as_str()?)))
                }
            },
        );
    }
    registry.register_native(
        "Left",
        signature(vec![string, ValueType::Integer], string),
        |arguments, _| {
            Ok(FunctionValue::string(left(
                &arguments[0].as_str()?,
                arguments[1].as_i64()?.max(0) as usize,
            )))
        },
    );
    registry.register_native(
        "Right",
        signature(vec![string, ValueType::Integer], string),
        |arguments, _| {
            Ok(FunctionValue::string(right(
                &arguments[0].as_str()?,
                arguments[1].as_i64()?.max(0) as usize,
            )))
        },
    );
    registry.register_native(
        "Mid",
        signature(vec![string, ValueType::Integer], string).optional(2, Some(3)),
        |arguments, _| {
            let length = arguments
                .get(2)
                .map(FunctionValue::as_i64)
                .transpose()?
                .map(|value| value.max(0) as usize);
            Ok(FunctionValue::string(mid(
                &arguments[0].as_str()?,
                arguments[1].as_i64()?.max(1) as usize,
                length,
            )))
        },
    );
    registry.register_native(
        "Space",
        signature(vec![ValueType::Integer], string),
        |arguments, _| {
            Ok(FunctionValue::string(
                " ".repeat(arguments[0].as_i64()?.max(0) as usize),
            ))
        },
    );
    registry.register_native(
        "String",
        signature(vec![ValueType::Integer, string], string),
        |arguments, _| {
            let character =
                arguments[1].as_str()?.chars().next().ok_or_else(|| {
                    EvalError::InvalidArgument("String requires a character".into())
                })?;
            Ok(FunctionValue::string(
                std::iter::repeat_n(character, arguments[0].as_i64()?.max(0) as usize)
                    .collect::<String>(),
            ))
        },
    );
    registry.register_native(
        "StrReverse",
        signature(vec![string], string),
        |arguments, _| {
            Ok(FunctionValue::string(
                arguments[0].as_str()?.chars().rev().collect::<String>(),
            ))
        },
    );
    registry.register_native(
        "Asc",
        signature(vec![string], ValueType::Integer),
        |arguments, _| {
            arguments[0]
                .as_str()?
                .chars()
                .next()
                .map(|character| FunctionValue::integer(i64::from(u32::from(character))))
                .ok_or_else(|| EvalError::InvalidArgument("Asc requires a nonempty string".into()))
        },
    );
    registry.register_native(
        "Chr",
        signature(vec![ValueType::Integer], string),
        |arguments, _| {
            char::from_u32(arguments[0].as_i64()? as u32)
                .map(FunctionValue::string)
                .ok_or_else(|| EvalError::InvalidArgument("invalid character code".into()))
        },
    );
    registry.register_native(
        "InStr",
        signature(vec![ValueType::Any; 4], ValueType::Integer).optional(2, Some(4)),
        |arguments, _| {
            let (haystack, needle, start, ignore) = if arguments.len() >= 3
                && matches!(
                    arguments[0],
                    FunctionValue::Scalar(mondrian::ScalarValue::Integer(_))
                ) {
                (
                    arguments[1].as_str()?,
                    arguments[2].as_str()?,
                    arguments[0].as_i64()?.max(1) as usize,
                    arguments
                        .get(3)
                        .map(FunctionValue::as_bool)
                        .transpose()?
                        .unwrap_or(false),
                )
            } else {
                (
                    arguments[0].as_str()?,
                    arguments[1].as_str()?,
                    1,
                    arguments
                        .get(2)
                        .map(FunctionValue::as_bool)
                        .transpose()?
                        .unwrap_or(false),
                )
            };
            Ok(FunctionValue::integer(
                in_str(&haystack, &needle, start, ignore) as i64,
            ))
        },
    );
    registry.register_native(
        "InStrRev",
        signature(vec![string, string, ValueType::Boolean], ValueType::Integer)
            .optional(2, Some(3)),
        |arguments, _| {
            Ok(FunctionValue::integer(in_str_rev(
                &arguments[0].as_str()?,
                &arguments[1].as_str()?,
                arguments
                    .get(2)
                    .map(FunctionValue::as_bool)
                    .transpose()?
                    .unwrap_or(false),
            ) as i64))
        },
    );
    registry.register_native(
        "StrComp",
        signature(vec![string, string, ValueType::Boolean], ValueType::Integer)
            .optional(2, Some(3)),
        |arguments, _| {
            Ok(FunctionValue::integer(str_comp(
                &arguments[0].as_str()?,
                &arguments[1].as_str()?,
                arguments
                    .get(2)
                    .map(FunctionValue::as_bool)
                    .transpose()?
                    .unwrap_or(false),
            )))
        },
    );
    registry.register_native(
        "Replace",
        signature(vec![ValueType::Any; 6], string).optional(3, Some(6)),
        |arguments, _| {
            if arguments[0].is_null() {
                return Ok(FunctionValue::null());
            }
            let value = arguments[0].as_str()?;
            let find = arguments[1].as_str()?;
            let replacement = arguments[2].as_str()?;
            let start = arguments
                .get(3)
                .map(FunctionValue::as_i64)
                .transpose()?
                .unwrap_or(1)
                .max(1) as usize;
            let count = arguments
                .get(4)
                .map(FunctionValue::as_i64)
                .transpose()?
                .unwrap_or(-1);
            let ignore_case = arguments
                .get(5)
                .map(FunctionValue::as_bool)
                .transpose()?
                .unwrap_or(false);
            Ok(FunctionValue::string(replace(
                &value,
                &find,
                &replacement,
                start,
                count,
                ignore_case,
            )))
        },
    );
    for (name, operation) in [
        ("Sum", "sum"),
        ("Avg", "avg"),
        ("Min", "min"),
        ("Max", "max"),
        ("Var", "var"),
        ("StDev", "stdev"),
    ] {
        registry.register_native(
            name,
            signature(vec![ValueType::Any], number).varargs(1),
            move |arguments, _| scalar_stat(arguments, operation),
        );
    }
    registry.register_native(
        "Format",
        signature(vec![ValueType::Any, ValueType::String], ValueType::String),
        |arguments, _| {
            if arguments[0].is_null() {
                return Ok(FunctionValue::null());
            }
            let pattern = arguments[1].as_str()?;
            let format = Format::new(pattern)?;
            Ok(FunctionValue::string(
                format.format(FormatValue::from(arguments[0].clone())),
            ))
        },
    );
    for (name, kind) in [
        ("FormatNumber", "number"),
        ("FormatPercent", "percent"),
        ("FormatCurrency", "currency"),
    ] {
        registry.register_native(
            name,
            signature(vec![ValueType::Any; 5], ValueType::String).optional(1, Some(5)),
            move |arguments, _| {
                if arguments[0].is_null() {
                    return Ok(FunctionValue::string(""));
                }
                let value = Decimal::from_f64_retain(arguments[0].as_f64()?)
                    .ok_or(EvalError::NonFiniteNumber)?;
                let digits = arguments
                    .get(1)
                    .map(FunctionValue::as_i64)
                    .transpose()?
                    .unwrap_or(2)
                    .clamp(0, 28) as u32;
                let leading = arguments
                    .get(2)
                    .map(FunctionValue::as_bool)
                    .transpose()?
                    .unwrap_or(true);
                let parentheses = arguments
                    .get(3)
                    .map(FunctionValue::as_bool)
                    .transpose()?
                    .unwrap_or(false);
                let grouping = arguments
                    .get(4)
                    .map(FunctionValue::as_bool)
                    .transpose()?
                    .unwrap_or(true);
                let output = match kind {
                    "number" => format_number(value, digits, leading, parentheses, grouping),
                    "percent" => format_percent(value, digits, leading, parentheses, grouping),
                    _ => format_currency(value, digits, leading, parentheses, grouping),
                };
                Ok(FunctionValue::string(output))
            },
        );
    }
    registry.register_native(
        "FormatDateTime",
        signature(
            vec![ValueType::DateTime, ValueType::Integer],
            ValueType::String,
        )
        .optional(1, Some(2)),
        |arguments, _| {
            let named = match arguments
                .get(1)
                .map(FunctionValue::as_i64)
                .transpose()?
                .unwrap_or(0)
            {
                1 => "Long Date",
                2 => "Short Date",
                3 => "Long Time",
                4 => "Short Time",
                _ => "General Date",
            };
            let format = Format::new(named)?;
            Ok(FunctionValue::string(
                format.format(arguments[0].as_datetime()?),
            ))
        },
    );
    register_dates(registry);
    register_financial(registry);
}

fn register_dates(registry: &mut FunctionRegistry) {
    let datetime = ValueType::DateTime;
    registry.register_native(
        "DateAdd",
        signature(
            vec![ValueType::String, ValueType::Number, datetime],
            datetime,
        ),
        |arguments, _| {
            Ok(FunctionValue::DateTime(date_add(
                &arguments[0].as_str()?,
                arguments[1].as_i64()?,
                arguments[2].as_datetime()?,
            )?))
        },
    );
    registry.register_native(
        "DateDiff",
        signature(
            vec![ValueType::String, datetime, datetime],
            ValueType::Integer,
        ),
        |arguments, _| {
            Ok(FunctionValue::integer(date_diff(
                &arguments[0].as_str()?,
                arguments[1].as_datetime()?,
                arguments[2].as_datetime()?,
            )?))
        },
    );
    registry.register_native(
        "DatePart",
        signature(vec![ValueType::String, datetime], ValueType::Integer),
        |arguments, _| {
            Ok(FunctionValue::integer(date_part(
                &arguments[0].as_str()?,
                arguments[1].as_datetime()?,
            )?))
        },
    );
    registry.register_native(
        "DateSerial",
        signature(
            vec![ValueType::Integer, ValueType::Integer, ValueType::Integer],
            datetime,
        ),
        |arguments, _| {
            Ok(FunctionValue::DateTime(date_serial(
                arguments[0].as_i64()? as i32,
                arguments[1].as_i64()? as i32,
                arguments[2].as_i64()? as i32,
            )?))
        },
    );
    registry.register_native(
        "TimeSerial",
        signature(
            vec![ValueType::Integer, ValueType::Integer, ValueType::Integer],
            datetime,
        ),
        |arguments, _| {
            Ok(FunctionValue::DateTime(time_serial(
                arguments[0].as_i64()?,
                arguments[1].as_i64()?,
                arguments[2].as_i64()?,
            )?))
        },
    );
    for (name, part) in [
        ("Year", "yyyy"),
        ("Month", "m"),
        ("Day", "d"),
        ("Hour", "h"),
        ("Minute", "n"),
        ("Second", "s"),
    ] {
        registry.register_native(
            name,
            signature(vec![datetime], ValueType::Integer),
            move |arguments, _| {
                Ok(FunctionValue::integer(date_part(
                    part,
                    arguments[0].as_datetime()?,
                )?))
            },
        );
    }
    registry.register_native(
        "Weekday",
        signature(vec![datetime, ValueType::Integer], ValueType::Integer).optional(1, Some(2)),
        |arguments, _| {
            Ok(FunctionValue::integer(i64::from(weekday(
                arguments[0].as_datetime()?,
                arguments
                    .get(1)
                    .map(FunctionValue::as_i64)
                    .transpose()?
                    .unwrap_or(1) as u32,
            ))))
        },
    );
    registry.register_native("Now", signature(vec![], datetime), |_, context| {
        Ok(FunctionValue::DateTime(context.now()))
    });
    registry.register_native("Date", signature(vec![], datetime), |_, context| {
        Ok(FunctionValue::Date(context.now().date()))
    });
    registry.register_native(
        "Timer",
        signature(vec![], ValueType::Number),
        |_, context| {
            FunctionValue::from_f64(f64::from(context.now().time().num_seconds_from_midnight()))
        },
    );
    registry.register_native(
        "MonthName",
        signature(
            vec![ValueType::Integer, ValueType::Boolean],
            ValueType::String,
        )
        .optional(1, Some(2)),
        |arguments, _| {
            Ok(FunctionValue::string(month_name(
                arguments[0].as_i64()? as u32,
                arguments
                    .get(1)
                    .map(FunctionValue::as_bool)
                    .transpose()?
                    .unwrap_or(false),
            )?))
        },
    );
    registry.register_native(
        "WeekdayName",
        signature(
            vec![ValueType::Integer, ValueType::Boolean, ValueType::Integer],
            ValueType::String,
        )
        .optional(1, Some(3)),
        |arguments, _| {
            Ok(FunctionValue::string(weekday_name(
                arguments[0].as_i64()? as u32,
                arguments
                    .get(1)
                    .map(FunctionValue::as_bool)
                    .transpose()?
                    .unwrap_or(false),
                arguments
                    .get(2)
                    .map(FunctionValue::as_i64)
                    .transpose()?
                    .unwrap_or(1) as u32,
            )?))
        },
    );
}

fn register_financial(registry: &mut FunctionRegistry) {
    let number = ValueType::Number;
    registry.register_native(
        "FV",
        signature(vec![ValueType::Any; 5], number).optional(3, Some(5)),
        |arguments, _| {
            FunctionValue::from_f64(fv(
                arguments[0].as_f64()?,
                arguments[1].as_f64()?,
                arguments[2].as_f64()?,
                optional_number(arguments, 3, 0.0)?,
                optional_bool(arguments, 4, false)?,
            ))
        },
    );
    registry.register_native(
        "PV",
        signature(vec![ValueType::Any; 5], number).optional(3, Some(5)),
        |arguments, _| {
            FunctionValue::from_f64(pv(
                arguments[0].as_f64()?,
                arguments[1].as_f64()?,
                arguments[2].as_f64()?,
                optional_number(arguments, 3, 0.0)?,
                optional_bool(arguments, 4, false)?,
            ))
        },
    );
    registry.register_native(
        "Pmt",
        signature(vec![ValueType::Any; 5], number).optional(3, Some(5)),
        |arguments, _| {
            FunctionValue::from_f64(pmt(
                arguments[0].as_f64()?,
                arguments[1].as_f64()?,
                arguments[2].as_f64()?,
                optional_number(arguments, 3, 0.0)?,
                optional_bool(arguments, 4, false)?,
            ))
        },
    );
    registry.register_native(
        "NPer",
        signature(vec![ValueType::Any; 5], number).optional(3, Some(5)),
        |arguments, _| {
            FunctionValue::from_f64(nper(
                arguments[0].as_f64()?,
                arguments[1].as_f64()?,
                arguments[2].as_f64()?,
                optional_number(arguments, 3, 0.0)?,
                optional_bool(arguments, 4, false)?,
            ))
        },
    );
    registry.register_native(
        "IPmt",
        signature(vec![ValueType::Any; 6], number).optional(4, Some(6)),
        |arguments, _| {
            FunctionValue::from_f64(ipmt(
                arguments[0].as_f64()?,
                arguments[1].as_f64()?,
                arguments[2].as_f64()?,
                arguments[3].as_f64()?,
                optional_number(arguments, 4, 0.0)?,
                optional_bool(arguments, 5, false)?,
            ))
        },
    );
    registry.register_native(
        "PPmt",
        signature(vec![ValueType::Any; 6], number).optional(4, Some(6)),
        |arguments, _| {
            FunctionValue::from_f64(ppmt(
                arguments[0].as_f64()?,
                arguments[1].as_f64()?,
                arguments[2].as_f64()?,
                arguments[3].as_f64()?,
                optional_number(arguments, 4, 0.0)?,
                optional_bool(arguments, 5, false)?,
            ))
        },
    );
    registry.register_native(
        "NPV",
        signature(vec![number, ValueType::List], number),
        |arguments, _| {
            FunctionValue::from_f64(npv(arguments[0].as_f64()?, &list_numbers(&arguments[1])?))
        },
    );
    registry.register_native(
        "IRR",
        signature(vec![ValueType::List, number], number).optional(1, Some(2)),
        |arguments, _| {
            FunctionValue::from_f64(irr(
                &list_numbers(&arguments[0])?,
                optional_number(arguments, 1, 0.1)?,
            )?)
        },
    );
    registry.register_native(
        "MIRR",
        signature(vec![ValueType::List, number, number], number),
        |arguments, _| {
            FunctionValue::from_f64(mirr(
                &list_numbers(&arguments[0])?,
                arguments[1].as_f64()?,
                arguments[2].as_f64()?,
            )?)
        },
    );
    registry.register_native(
        "Rate",
        signature(vec![ValueType::Any; 6], number).optional(3, Some(6)),
        |arguments, _| {
            FunctionValue::from_f64(rate(
                arguments[0].as_f64()?,
                arguments[1].as_f64()?,
                arguments[2].as_f64()?,
                optional_number(arguments, 3, 0.0)?,
                optional_bool(arguments, 4, false)?,
                optional_number(arguments, 5, 0.1)?,
            )?)
        },
    );
    registry.register_native(
        "SLN",
        signature(vec![number, number, number], number),
        |arguments, _| {
            FunctionValue::from_f64(
                (arguments[0].as_f64()? - arguments[1].as_f64()?) / arguments[2].as_f64()?,
            )
        },
    );
    registry.register_native(
        "DDB",
        signature(vec![number, number, number, number, number], number).optional(4, Some(5)),
        |arguments, _| {
            FunctionValue::from_f64(
                ((arguments[0].as_f64()? - arguments[1].as_f64()?)
                    * optional_number(arguments, 4, 2.0)?
                    / arguments[2].as_f64()?)
                    * arguments[3].as_f64()?,
            )
        },
    );
    registry.register_native(
        "SYD",
        signature(vec![number, number, number, number], number),
        |arguments, _| {
            let cost = arguments[0].as_f64()?;
            let salvage = arguments[1].as_f64()?;
            let life = arguments[2].as_f64()?;
            let period = arguments[3].as_f64()?;
            FunctionValue::from_f64(
                (cost - salvage) * (life - period + 1.0) * 2.0 / (life * (life + 1.0)),
            )
        },
    );
}

fn optional_number(arguments: &[FunctionValue], index: usize, default: f64) -> Result<f64> {
    arguments
        .get(index)
        .map(FunctionValue::as_f64)
        .transpose()
        .map(|value| value.unwrap_or(default))
}

fn optional_bool(arguments: &[FunctionValue], index: usize, default: bool) -> Result<bool> {
    arguments
        .get(index)
        .map(FunctionValue::as_bool)
        .transpose()
        .map(|value| value.unwrap_or(default))
}

fn list_numbers(value: &FunctionValue) -> Result<Vec<f64>> {
    match value {
        FunctionValue::List(values) => values
            .iter()
            .filter(|value| !value.is_null())
            .map(FunctionValue::as_f64)
            .collect(),
        _ => Err(EvalError::TypeMismatch {
            expected: "list",
            actual: format!("{value:?}"),
        }),
    }
}

pub fn format_number(
    value: Decimal,
    digits: u32,
    leading_zero: bool,
    parentheses: bool,
    grouping: bool,
) -> String {
    let pattern = numeric_format_pattern("", "", digits, leading_zero, parentheses, grouping);
    Format::new(pattern)
        .map(|format| format.format(value))
        .unwrap_or_default()
}

pub fn format_percent(
    value: Decimal,
    digits: u32,
    leading_zero: bool,
    parentheses: bool,
    grouping: bool,
) -> String {
    let pattern = numeric_format_pattern("", "%", digits, leading_zero, parentheses, grouping);
    Format::new(pattern)
        .map(|format| format.format(value))
        .unwrap_or_default()
}

pub fn format_currency(
    value: Decimal,
    digits: u32,
    leading_zero: bool,
    parentheses: bool,
    grouping: bool,
) -> String {
    let pattern = numeric_format_pattern("$", "", digits, leading_zero, parentheses, grouping);
    Format::new(pattern)
        .map(|format| format.format(value))
        .unwrap_or_default()
}

fn numeric_format_pattern(
    prefix: &str,
    suffix: &str,
    digits: u32,
    leading_zero: bool,
    parentheses: bool,
    grouping: bool,
) -> String {
    let integer = if grouping {
        "#,##0"
    } else if leading_zero {
        "0"
    } else {
        "#"
    };
    let fraction = if digits == 0 {
        String::new()
    } else {
        format!(".{}", "0".repeat(digits as usize))
    };
    let positive = format!("{prefix}{integer}{fraction}{suffix}");
    if parentheses {
        format!("{positive};({prefix}{integer}{fraction}{suffix})")
    } else {
        positive
    }
}

pub fn decimal(value: &str) -> Decimal {
    Decimal::from_str(value).expect("valid decimal")
}

#[cfg(test)]
mod tests;
