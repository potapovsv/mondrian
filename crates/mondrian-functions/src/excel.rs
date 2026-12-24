use crate::{FunctionRegistry, FunctionSignature, FunctionValue, Result, ValueType};

pub fn modulo(number: f64, divisor: f64) -> Result<f64> {
    if divisor == 0.0 {
        Err(crate::EvalError::InvalidArgument(
            "MOD divisor must not be zero".into(),
        ))
    } else {
        Ok(number - divisor * (number / divisor).floor())
    }
}

fn unary(arguments: &[FunctionValue], function: fn(f64) -> f64) -> Result<FunctionValue> {
    if arguments[0].is_null() {
        return Ok(FunctionValue::null());
    }
    FunctionValue::from_f64(function(arguments[0].as_f64()?))
}

pub fn register(registry: &mut FunctionRegistry) {
    let signature = FunctionSignature::new(vec![ValueType::Number], ValueType::Number);
    for (name, function) in [
        ("Acos", f64::acos as fn(f64) -> f64),
        ("Acosh", f64::acosh),
        ("Asin", f64::asin),
        ("Asinh", f64::asinh),
        ("Atanh", f64::atanh),
        ("Cosh", f64::cosh),
        ("Degrees", f64::to_degrees),
        ("Log10", f64::log10),
        ("Radians", f64::to_radians),
        ("Sinh", f64::sinh),
        ("Tanh", f64::tanh),
    ] {
        registry.register_native(name, signature.clone(), move |arguments, _| {
            unary(arguments, function)
        });
    }
    registry.register_native(
        "Atan2",
        FunctionSignature::new(
            vec![ValueType::Number, ValueType::Number],
            ValueType::Number,
        ),
        |arguments, _| {
            if arguments.iter().any(FunctionValue::is_null) {
                Ok(FunctionValue::null())
            } else {
                FunctionValue::from_f64(arguments[0].as_f64()?.atan2(arguments[1].as_f64()?))
            }
        },
    );
    registry.register_native(
        "Power",
        FunctionSignature::new(
            vec![ValueType::Number, ValueType::Number],
            ValueType::Number,
        ),
        |arguments, _| {
            if arguments.iter().any(FunctionValue::is_null) {
                Ok(FunctionValue::null())
            } else {
                FunctionValue::from_f64(arguments[0].as_f64()?.powf(arguments[1].as_f64()?))
            }
        },
    );
    registry.register_native(
        "Mod",
        FunctionSignature::new(
            vec![ValueType::Number, ValueType::Number],
            ValueType::Number,
        ),
        |arguments, _| {
            if arguments.iter().any(FunctionValue::is_null) {
                Ok(FunctionValue::null())
            } else {
                FunctionValue::from_f64(modulo(arguments[0].as_f64()?, arguments[1].as_f64()?)?)
            }
        },
    );
    registry.register_native(
        "Pi",
        FunctionSignature::new(vec![], ValueType::Number),
        |_, _| FunctionValue::from_f64(std::f64::consts::PI),
    );
    registry.register_native("SqrtPi", signature, |arguments, _| {
        if arguments[0].is_null() {
            Ok(FunctionValue::null())
        } else {
            FunctionValue::from_f64((arguments[0].as_f64()? * std::f64::consts::PI).sqrt())
        }
    });
}

#[cfg(test)]
mod tests;
