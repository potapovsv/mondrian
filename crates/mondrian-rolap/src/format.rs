use mondrian::ScalarValue;
use rust_decimal::Decimal;

pub(crate) fn format_value(value: &ScalarValue, pattern: Option<&str>) -> String {
    let Some(pattern) = pattern else {
        return value.to_string();
    };
    let mut decimal = match value {
        ScalarValue::Null => return String::new(),
        ScalarValue::Integer(value) => Decimal::from(*value),
        ScalarValue::Number(value) => *value,
        ScalarValue::Boolean(value) => return value.to_string(),
        ScalarValue::String(value) => return value.clone(),
    };
    let scale = pattern
        .split('.')
        .nth(1)
        .map(|fraction| {
            fraction
                .chars()
                .take_while(|character| matches!(character, '#' | '0'))
                .count() as u32
        })
        .unwrap_or(0);
    let percent = pattern.contains('%');
    if percent {
        decimal *= Decimal::from(100);
    }
    let rounded = decimal.round_dp(scale);
    let negative = rounded.is_sign_negative();
    let absolute = format!("{:.*}", scale as usize, rounded.abs());
    let mut parts = absolute.split('.');
    let integer = parts.next().unwrap_or("0");
    let fraction = parts.next().unwrap_or("");
    let integer = if pattern.contains(',') {
        group_thousands(integer)
    } else {
        integer.to_owned()
    };
    let sign = if negative { "-" } else { "" };
    let currency = if pattern.starts_with('$') { "$" } else { "" };
    let percent = if percent { "%" } else { "" };
    if scale == 0 {
        format!("{sign}{currency}{integer}{percent}")
    } else {
        format!("{sign}{currency}{integer}.{fraction}{percent}")
    }
}

fn group_thousands(value: &str) -> String {
    let mut output = String::new();
    for (index, character) in value.chars().enumerate() {
        if index > 0 && (value.len() - index) % 3 == 0 {
            output.push(',');
        }
        output.push(character);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_scale_and_groups() {
        assert_eq!(
            format_value(&ScalarValue::Integer(12345), Some("#,###")),
            "12,345"
        );
        assert_eq!(
            format_value(
                &ScalarValue::Number(Decimal::new(123456, 2)),
                Some("#,###.00")
            ),
            "1,234.56"
        );
        assert_eq!(format_value(&ScalarValue::Null, Some("#,###")), "");
        assert_eq!(
            format_value(&ScalarValue::Integer(9), Some("$#,##0.00")),
            "$9.00"
        );
        assert_eq!(
            format_value(&ScalarValue::Number(Decimal::new(125, 2)), Some("0.0%")),
            "125.0%"
        );
    }
}
