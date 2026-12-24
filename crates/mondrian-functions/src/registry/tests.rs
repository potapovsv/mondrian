use super::*;
use chrono::NaiveDate;
use std::sync::atomic::{AtomicUsize, Ordering};

struct LazyIf;

impl UserDefinedFunction for LazyIf {
    fn name(&self) -> &str {
        "LazyIf"
    }
    fn description(&self) -> &str {
        "lazy conditional"
    }
    fn signature(&self) -> &FunctionSignature {
        static SIGNATURE: std::sync::OnceLock<FunctionSignature> = std::sync::OnceLock::new();
        SIGNATURE.get_or_init(|| {
            FunctionSignature::new(
                vec![ValueType::Boolean, ValueType::Any, ValueType::Any],
                ValueType::Any,
            )
            .lazy()
        })
    }

    fn execute(
        &self,
        context: &mut dyn EvalContext,
        arguments: &[Arc<dyn Argument>],
    ) -> Result<FunctionValue> {
        if arguments[0].evaluate_scalar(context)?.as_bool()? {
            arguments[1].evaluate_scalar(context)
        } else {
            arguments[2].evaluate_scalar(context)
        }
    }
}

struct CountingArgument {
    value: FunctionValue,
    evaluations: Arc<AtomicUsize>,
}

impl Argument for CountingArgument {
    fn value_type(&self) -> ValueType {
        ValueType::of(&self.value)
    }
    fn evaluate(&self, _context: &mut dyn EvalContext) -> Result<FunctionValue> {
        self.evaluations.fetch_add(1, Ordering::AcqRel);
        Ok(self.value.clone())
    }
}

#[test]
fn object_safe_udf_supports_lazy_arguments_and_typed_signature() {
    let mut registry = FunctionRegistry::new();
    registry.register(Arc::new(LazyIf)).unwrap();
    let now = NaiveDate::from_ymd_opt(2000, 1, 1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap();
    let mut context = DefaultEvalContext::new(now);
    let selected = Arc::new(AtomicUsize::new(0));
    let skipped = Arc::new(AtomicUsize::new(0));
    let arguments: Vec<Arc<dyn Argument>> = vec![
        Arc::new(ValueArgument::new(FunctionValue::boolean(true))),
        Arc::new(CountingArgument {
            value: FunctionValue::string("yes"),
            evaluations: selected.clone(),
        }),
        Arc::new(CountingArgument {
            value: FunctionValue::string("no"),
            evaluations: skipped.clone(),
        }),
    ];
    let value = registry
        .execute("lazyif", &mut context, &arguments)
        .unwrap();
    assert_eq!(value.as_str().unwrap(), "yes");
    assert_eq!(selected.load(Ordering::Acquire), 1);
    assert_eq!(skipped.load(Ordering::Acquire), 0);
    assert!(registry.get("LAZYIF").unwrap().signature().lazy);
    assert!(registry.register(Arc::new(LazyIf)).is_err());
}

#[test]
fn builtins_are_case_insensitive_and_validate_arity() {
    let registry = FunctionRegistry::with_builtins();
    assert!(registry.len() > 50);
    assert!(registry.get("POWER").is_some());
    assert!(registry.get("FormatCurrency").is_some());
    let now = NaiveDate::from_ymd_opt(2000, 1, 1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap();
    let mut context = DefaultEvalContext::new(now);
    assert!(matches!(
        registry.execute_values("Power", &mut context, vec![]),
        Err(EvalError::Arity { .. })
    ));
    assert!(matches!(
        registry.execute_values("missing", &mut context, vec![]),
        Err(EvalError::UnknownFunction(_))
    ));
}
