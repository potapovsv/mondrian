use mondrian::ScalarValue;
use mondrian_functions::Format;

/// Formats a cell; without a format string Mondrian uses `Standard`.
pub(crate) fn format_value(value: &ScalarValue, pattern: Option<&str>) -> String {
    match (value, Format::new(pattern.unwrap_or("Standard"))) {
        (ScalarValue::Boolean(_), _) | (_, Err(_)) => value.to_string(),
        (value, Ok(format)) => format.format(value.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;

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
