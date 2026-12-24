use super::*;
use crate::{DefaultEvalContext, FunctionRegistry};

fn context() -> DefaultEvalContext {
    DefaultEvalContext::new(
        NaiveDate::from_ymd_opt(1969, 4, 29)
            .unwrap()
            .and_hms_opt(20, 9, 6)
            .unwrap(),
    )
}

fn number(value: f64) -> FunctionValue {
    FunctionValue::from_f64(value).unwrap()
}

fn string(value: &str) -> FunctionValue {
    FunctionValue::string(value)
}

fn call(name: &str, arguments: Vec<FunctionValue>) -> FunctionValue {
    FunctionRegistry::with_builtins()
        .execute_values(name, &mut context(), arguments)
        .unwrap()
}

fn close(actual: FunctionValue, expected: f64, tolerance: f64) {
    assert!(
        (actual.as_f64().unwrap() - expected).abs() < tolerance,
        "{actual:?} != {expected}"
    );
}

#[test]
fn conversion_math_and_null_semantics_match_vba_cases() {
    assert_eq!(int(-1.7), -2);
    assert_eq!(fix(-1.7), -1);
    assert_eq!(c_int(2.5), 2);
    assert_eq!(c_int(3.5), 4);
    // Expected values were produced by the Java formula: 1.005 * 100 is below 100.5.
    assert_eq!(round(1.005, 2), 1.0);
    assert_eq!(round(2.5, 0), 3.0);
    assert_eq!(round(-2.5, 0), -2.0);
    assert_eq!(round(-1.25, 1), -1.2);
    assert_eq!(round(123.45, -1), 120.0);
    assert_eq!(hex(255), "FF");
    assert_eq!(oct(8), "10");
    assert_eq!(val(" 1615 198th Street"), 1_615_198.0);
    // The remaining cases are taken from VbaTest.testVal.
    assert_eq!(val(" -  1615 198th Street N.E."), -1_615_198.0);
    assert_eq!(val(" 1615 . 198th Street N.E."), 1615.198);
    assert_eq!(val(" 1615 . 19 . 8th Street N.E."), 1615.19);
    assert_eq!(val("&HFFFF"), 65_535.0);
    assert_eq!(val("&O1234"), 668.0);
    close(call("Abs", vec![number(-2.5)]), 2.5, 1e-12);
    close(call("Sqr", vec![number(9.0)]), 3.0, 1e-12);
    close(
        call("Round", vec![number(2.675), FunctionValue::integer(2)]),
        2.68,
        1e-12,
    );
    assert!(call("Abs", vec![FunctionValue::null()]).is_null());
    assert_eq!(call("Sgn", vec![number(-0.1)]), FunctionValue::integer(-1));
}

#[test]
fn string_functions_cover_vba_golden_cases() {
    assert_eq!(left("hello", 2), "he");
    assert_eq!(right("hello", 2), "lo");
    assert_eq!(mid("hello", 2, Some(3)), "ell");
    assert_eq!(in_str("aXXbXX", "XX", 2, false), 2);
    assert_eq!(in_str_rev("aXXbXX", "xx", true), 5);
    assert_eq!(str_comp("a", "B", true), -1);
    assert_eq!(replace("a-b-c", "-", "_", 1, -1, false), "a_b_c");
    assert_eq!(replace("a-b-c", "-", "_", 3, 1, false), "a-b_c");
    assert_eq!(replace("AaA", "a", "x", 1, -1, true), "xxx");
    assert_eq!(call("LCase", vec![string("ABC")]).as_str().unwrap(), "abc");
    assert_eq!(call("Trim", vec![string("  x  ")]).as_str().unwrap(), "x");
    assert_eq!(
        call("Space", vec![FunctionValue::integer(3)])
            .as_str()
            .unwrap(),
        "   "
    );
    assert_eq!(
        call("StrReverse", vec![string("abc")]).as_str().unwrap(),
        "cba"
    );
    assert_eq!(call("Asc", vec![string("A")]), FunctionValue::integer(65));
    assert_eq!(
        call("Chr", vec![FunctionValue::integer(65)])
            .as_str()
            .unwrap(),
        "A"
    );
}

#[test]
fn date_functions_cover_serial_arithmetic_parts_and_names() {
    let date = NaiveDate::from_ymd_opt(2020, 2, 29)
        .unwrap()
        .and_hms_opt(12, 30, 15)
        .unwrap();
    assert_eq!(
        date_add("d", 1, date).unwrap().date().to_string(),
        "2020-03-01"
    );
    assert_eq!(
        date_add("m", -1, date).unwrap().date().to_string(),
        "2020-01-29"
    );
    assert_eq!(
        date_diff("d", date, date_add("d", 2, date).unwrap()).unwrap(),
        2
    );
    assert_eq!(date_part("yyyy", date).unwrap(), 2020);
    assert_eq!(date_part("q", date).unwrap(), 1);
    assert_eq!(date_part("y", date).unwrap(), 60);
    assert_eq!(
        date_serial(2020, 14, 1).unwrap().date().to_string(),
        "2021-02-01"
    );
    assert_eq!(
        time_serial(25, 0, 0).unwrap().to_string(),
        "1899-12-31 01:00:00"
    );
    assert_eq!(weekday(date, 1), 7);
    assert_eq!(month_name(2, false).unwrap(), "February");
    assert_eq!(weekday_name(1, false, 1).unwrap(), "Sunday");
    close(
        call("Timer", vec![]),
        20.0 * 3600.0 + 9.0 * 60.0 + 6.0,
        1e-9,
    );
}

#[test]
fn financial_functions_use_real_annuity_and_cashflow_math() {
    close(
        call(
            "NPV",
            vec![
                number(0.1),
                FunctionValue::List(vec![
                    number(-10_000.0),
                    number(3_000.0),
                    number(4_200.0),
                    number(6_800.0),
                ]),
            ],
        ),
        1_188.443_578,
        0.001,
    );
    close(
        call(
            "IRR",
            vec![FunctionValue::List(vec![
                number(-70_000.0),
                number(12_000.0),
                number(15_000.0),
                number(18_000.0),
                number(21_000.0),
                number(26_000.0),
            ])],
        ),
        0.086_630_948,
        0.000_01,
    );
    close(
        call(
            "Pmt",
            vec![
                number(0.08 / 12.0),
                FunctionValue::integer(10),
                number(10_000.0),
            ],
        ),
        -1_037.032_089,
        0.001,
    );
    close(
        call(
            "SLN",
            vec![
                number(30_000.0),
                number(7_500.0),
                FunctionValue::integer(10),
            ],
        ),
        2_250.0,
        1e-12,
    );
    close(
        call(
            "Rate",
            vec![FunctionValue::integer(48), number(-200.0), number(8_000.0)],
        ),
        0.007_701_472,
        0.000_01,
    );
    let payment = pmt(0.05, 10.0, 1000.0, 0.0, false);
    assert!(
        (ppmt(0.05, 1.0, 10.0, 1000.0, 0.0, false) + ipmt(0.05, 1.0, 10.0, 1000.0, 0.0, false)
            - payment)
            .abs()
            < 1e-9
    );
}

#[test]
fn statistical_functions_accept_lists_and_ignore_nulls() {
    let list = FunctionValue::List(vec![
        number(1.0),
        FunctionValue::null(),
        number(2.0),
        number(3.0),
    ]);
    close(call("Sum", vec![list.clone()]), 6.0, 1e-12);
    close(call("Avg", vec![list.clone()]), 2.0, 1e-12);
    close(call("Min", vec![list.clone()]), 1.0, 1e-12);
    close(call("Max", vec![list.clone()]), 3.0, 1e-12);
    close(call("Var", vec![list.clone()]), 2.0 / 3.0, 1e-12);
    close(call("StDev", vec![list]), (2.0_f64 / 3.0).sqrt(), 1e-12);
}

#[test]
fn formatting_functions_use_shared_format_engine() {
    assert_eq!(
        format_number(decimal("1234.5"), 2, true, false, true),
        "1,234.50"
    );
    assert_eq!(
        format_percent(decimal("0.0364"), 2, true, false, true),
        "3.64%"
    );
    assert_eq!(format_currency(decimal("6"), 2, true, true, true), "$6.00");
    assert_eq!(
        call("Format", vec![number(0.0364), string("#.00%")])
            .as_str()
            .unwrap(),
        "3.64%"
    );
}
