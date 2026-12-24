use super::*;

fn decimal(value: &str) -> Decimal {
    value.parse().unwrap()
}

fn check(pattern: &str, value: impl Into<FormatValue>, expected: &str) {
    let actual = Format::new(pattern).unwrap().format(value);
    assert_eq!(actual, expected, "format {pattern:?}");
}

#[test]
fn numbers_match_java_basic_and_named_formats() {
    for (pattern, positive, negative, zero, fraction) in [
        ("", "6", "-6", "0", "0.6"),
        ("0", "6", "-6", "0", "1"),
        ("0.00", "6.00", "-6.00", "0.00", "0.60"),
        ("#,##0", "6", "-6", "0", "1"),
        ("$#,##0;($#,##0)", "$6", "($6)", "$0", "$1"),
        ("0%", "600%", "-600%", "0%", "60%"),
        ("0.00%", "600.00%", "-600.00%", "0.00%", "60.00%"),
        ("Currency", "$6.00", "($6.00)", "$0.00", "$0.60"),
        ("Fixed", "6", "-6", "0", "1"),
        ("Standard", "6", "-6", "0", "1"),
        ("Percent", "600.00%", "-600.00%", "0.00%", "60.00%"),
        (
            "Scientific",
            "6.00e+00",
            "-6.00e+00",
            "0.00e+00",
            "6.00e-01",
        ),
    ] {
        check(pattern, decimal("6"), positive);
        check(pattern, decimal("-6"), negative);
        check(pattern, Decimal::ZERO, zero);
        check(pattern, decimal("0.6"), fraction);
        check(pattern, FormatValue::Null, "");
    }
}

#[test]
fn numeric_placeholders_round_half_up_and_preserve_decimal_rules() {
    for (value, pattern, expected) in [
        ("40.385", "##0.0#", "40.39"),
        ("40.384", "##0.0#", "40.38"),
        ("0.040385", "#0.000", "0.040"),
        ("0.040385", "#0.####", "0.0404"),
        ("0.040385", "00.####", "00.0404"),
        ("0.040785", ".00#", ".041"),
        ("99.9999", "##", "100"),
        ("99.9999", "##.#", "100."),
        ("99.9999", "##.00#", "100.00"),
        ("0.00099", "#.00", ".00"),
        ("0.00099", "#.00#", ".001"),
        ("12.34", "#.000##", "12.340"),
        ("23", "#.#", "23."),
        ("0", "#.#", "."),
        ("0.50", "0", "1"),
        ("-1.5", "0", "-2"),
        ("-0.50", "0", "-1"),
        ("-0.49999", "0.0", "-0.5"),
    ] {
        check(pattern, decimal(value), expected);
    }
}

#[test]
fn sections_null_zero_negative_and_escapes_match_java() {
    check("#,##0.00;;;N", FormatValue::Null, "N");
    check("$#,##0;;\\Z\\e\\r\\o", Decimal::ZERO, "Zero");
    check(
        "\\P\\o\\s;\\N\\e\\g;\\Z\\e\\r\\o;\\N\\u\\l\\l",
        FormatValue::Null,
        "Null",
    );
    check(
        "\\P\\o\\s;\\N\\e\\g;\\Z\\e\\r\\o",
        decimal("-0.00001"),
        "Neg",
    );
    check("#.#;(#.#);\\Z\\e\\r\\o", decimal("-0.001"), "Zero");
    check("$\\;#;(\\;#);\\;\\Z", decimal("1"), "$;1");
    check("$\\;#;(\\;#);\\;\\Z", decimal("-1"), "(;1)");
    check("$\\;#;(\\;#);\\;\\Z", Decimal::ZERO, ";Z");
    check("-0.0", Decimal::ZERO, "-0.0");
}

#[test]
fn small_negative_numbers_do_not_emit_negative_zero() {
    check("#.0", decimal("-0.006"), ".0");
    check("#.00", decimal("-0.006"), "-.01");
    check("#.0", decimal("-0.0499999"), ".0");
    check("#.0%", decimal("-0.00006"), ".0%");
    check("#.0%", decimal("-0.0006"), "-.1%");
    check("#.00%", decimal("-0.00004"), ".00%");
}

#[test]
fn grouping_scaling_currency_and_percent_are_us_locale() {
    check("Standard", decimal("1234567.89"), "1,234,568");
    check("#,##,###.00", decimal("123456.7"), "1,23,456.70");
    check("#,#.00", decimal("9123456.7"), "9,123,456.70");
    check("#,###.000", decimal("0.02"), ".020");
    check("#,##0.000", decimal("0.02"), "0.020");
    check("#,##0,,", decimal("1234567890"), "1,235");
    check("#,,", decimal("1234567890"), "1235");
    check("#,,,", decimal("1234567890"), "1");
    check("#,##0,.0", decimal("1234567890"), "1,234,567.9");
    check("¤#", decimal("1.2"), "$1");
    check(
        "|#.00%|style='green'",
        decimal("0.0364"),
        "|3.64%|style='green'",
    );
}

#[test]
fn dates_match_java_us_tokens_and_named_formats() {
    let date = NaiveDate::from_ymd_opt(1969, 4, 29)
        .unwrap()
        .and_hms_opt(20, 9, 6)
        .unwrap();
    check("dd-mmm-yy", date, "29-Apr-69");
    check("h:mm:ss AM/PM", date, "8:09:06 PM");
    check("hh:mm", date, "20:09");
    check("Long Date", date, "Tuesday, April 29, 1969");
    check("Medium Date", date, "29-Apr-69");
    check("Short Date", date, "4/29/69");
    check("Long Time", date, "8:09:06 PM");
    check("Medium Time", date, "8:09 PM");
    check("Short Time", date, "20:09");
    check("mmmmm-dd", date, "April-29");
    check("MMM-dd", date, "Apr-29");
    check("MMMM/dd/yyyy", date, "April/29/1969");

    let date2 = NaiveDate::from_ymd_opt(2010, 9, 7)
        .unwrap()
        .and_hms_opt(6, 5, 4)
        .unwrap();
    check("y", date2, "250");
    check("yy", date2, "10");
    check("yyy", date2, "10250");
    check("#", date2, "40428");
    check("mm/dd/yy", date2, "09/07/10");
    check("hh/mm/ss", date2, "06/05/04");
}

#[test]
fn strings_and_non_numeric_values_follow_excel_rules() {
    check(">", "This Is A Test", "THIS IS A TEST");
    check("<", "This Is A Test", "this is a test");
    check(">\\f\\i\\x\\e\\d<", "hello", "HELLOfixedhello");
    check("@", "Foo Bar", "Foo Bar");
    check("<@", "hello", "hello@");
    check("@", decimal("123.45"), "@");
    check("<E", decimal("123.45"), "123.45E");
    check("<>", "Foo Bar", "foo barFOO BAR");
    check("\"fixed\"", "hello", "hello");
    check("$#", "Foo Bar", "Foo Bar");
    check("E", "mondrian", "mondrian");
}
