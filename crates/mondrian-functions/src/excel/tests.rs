use super::*;
use crate::{DefaultEvalContext, FunctionRegistry};
use chrono::NaiveDate;

fn call(name: &str, arguments: Vec<FunctionValue>) -> FunctionValue {
    let now = NaiveDate::from_ymd_opt(2000, 1, 1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap();
    FunctionRegistry::with_builtins()
        .execute_values(name, &mut DefaultEvalContext::new(now), arguments)
        .unwrap()
}

fn number(value: f64) -> FunctionValue {
    FunctionValue::from_f64(value).unwrap()
}

fn close(name: &str, arguments: Vec<FunctionValue>, expected: f64) {
    let actual = call(name, arguments).as_f64().unwrap();
    assert!(
        (actual - expected).abs() < 1e-10,
        "{name}: {actual} != {expected}"
    );
}

#[test]
fn excel_math_matches_java_test_cases() {
    close("Acos", vec![number(1.0)], 0.0);
    close("Acosh", vec![number(1.0)], 0.0);
    close("Asin", vec![number(0.0)], 0.0);
    close("Asinh", vec![number(0.0)], 0.0);
    close(
        "Atan2",
        vec![number(1.0), number(1.0)],
        std::f64::consts::FRAC_PI_4,
    );
    close("Atanh", vec![number(0.0)], 0.0);
    close("Cosh", vec![number(0.0)], 1.0);
    close("Degrees", vec![number(std::f64::consts::PI)], 180.0);
    close("Log10", vec![number(100.0)], 2.0);
    close("Pi", vec![], std::f64::consts::PI);
    close("Power", vec![number(2.0), number(10.0)], 1024.0);
    close("Radians", vec![number(180.0)], std::f64::consts::PI);
    close("Sinh", vec![number(0.0)], 0.0);
    close("SqrtPi", vec![number(1.0)], std::f64::consts::PI.sqrt());
    close("Tanh", vec![number(0.0)], 0.0);
}

#[test]
fn excel_mod_uses_divisor_sign_and_rejects_zero() {
    close("Mod", vec![number(3.0), number(2.0)], 1.0);
    close("Mod", vec![number(-3.0), number(2.0)], 1.0);
    close("Mod", vec![number(3.0), number(-2.0)], -1.0);
    assert!(modulo(1.0, 0.0).is_err());
    assert!(call("Acos", vec![FunctionValue::null()]).is_null());
}
