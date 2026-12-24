use crate::{EvalError, FunctionValue, Result};
use chrono::NaiveDateTime;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ValueType {
    Any,
    Null,
    Boolean,
    Integer,
    Number,
    String,
    Date,
    Time,
    DateTime,
    List,
}

impl ValueType {
    pub fn of(value: &FunctionValue) -> Self {
        match value {
            FunctionValue::Scalar(mondrian::ScalarValue::Null) => Self::Null,
            FunctionValue::Scalar(mondrian::ScalarValue::Boolean(_)) => Self::Boolean,
            FunctionValue::Scalar(mondrian::ScalarValue::Integer(_)) => Self::Integer,
            FunctionValue::Scalar(
                mondrian::ScalarValue::Number(_) | mondrian::ScalarValue::NonFinite(_),
            ) => Self::Number,
            FunctionValue::Scalar(mondrian::ScalarValue::String(_)) => Self::String,
            FunctionValue::Date(_) => Self::Date,
            FunctionValue::Time(_) => Self::Time,
            FunctionValue::DateTime(_) => Self::DateTime,
            FunctionValue::List(_) => Self::List,
        }
    }

    pub fn accepts(self, actual: Self) -> bool {
        self == Self::Any
            || actual == Self::Null
            || self == actual
            || (self == Self::Number && actual == Self::Integer)
            || (matches!(self, Self::Date | Self::DateTime)
                && matches!(actual, Self::Date | Self::DateTime))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FunctionSignature {
    pub parameters: Vec<ValueType>,
    pub return_type: ValueType,
    pub min_arity: usize,
    pub max_arity: Option<usize>,
    pub lazy: bool,
}

impl FunctionSignature {
    pub fn new(parameters: Vec<ValueType>, return_type: ValueType) -> Self {
        let arity = parameters.len();
        Self {
            parameters,
            return_type,
            min_arity: arity,
            max_arity: Some(arity),
            lazy: false,
        }
    }

    pub fn optional(mut self, min_arity: usize, max_arity: Option<usize>) -> Self {
        self.min_arity = min_arity;
        self.max_arity = max_arity;
        self
    }

    pub fn varargs(mut self, min_arity: usize) -> Self {
        self.min_arity = min_arity;
        self.max_arity = None;
        self
    }

    pub fn lazy(mut self) -> Self {
        self.lazy = true;
        self
    }

    pub fn validate(&self, name: &str, arguments: &[FunctionValue]) -> Result<()> {
        if arguments.len() < self.min_arity
            || self.max_arity.is_some_and(|max| arguments.len() > max)
        {
            return Err(EvalError::Arity {
                name: name.to_owned(),
                min: self.min_arity,
                max: self.max_arity,
                actual: arguments.len(),
            });
        }
        for (index, argument) in arguments.iter().enumerate() {
            if let Some(expected) = self
                .parameters
                .get(index)
                .or_else(|| self.parameters.last())
            {
                let actual = ValueType::of(argument);
                if !expected.accepts(actual) {
                    return Err(EvalError::TypeMismatch {
                        expected: match expected {
                            ValueType::Number => "number",
                            ValueType::String => "string",
                            ValueType::Boolean => "boolean",
                            ValueType::List => "list",
                            _ => "compatible scalar",
                        },
                        actual: format!("{actual:?}"),
                    });
                }
            }
        }
        Ok(())
    }
}

pub trait EvalContext {
    fn now(&self) -> NaiveDateTime;
    fn locale(&self) -> &str {
        "en-US"
    }
}

#[derive(Clone, Debug)]
pub struct DefaultEvalContext {
    now: NaiveDateTime,
    locale: String,
}

impl DefaultEvalContext {
    pub fn new(now: NaiveDateTime) -> Self {
        Self {
            now,
            locale: "en-US".into(),
        }
    }

    pub fn with_locale(mut self, locale: impl Into<String>) -> Self {
        self.locale = locale.into();
        self
    }
}

impl EvalContext for DefaultEvalContext {
    fn now(&self) -> NaiveDateTime {
        self.now
    }

    fn locale(&self) -> &str {
        &self.locale
    }
}

pub trait Argument: Send + Sync {
    fn value_type(&self) -> ValueType;
    fn evaluate(&self, context: &mut dyn EvalContext) -> Result<FunctionValue>;

    fn evaluate_scalar(&self, context: &mut dyn EvalContext) -> Result<FunctionValue> {
        self.evaluate(context)
    }
}

#[derive(Clone, Debug)]
pub struct ValueArgument {
    pub value: FunctionValue,
}

impl ValueArgument {
    pub fn new(value: FunctionValue) -> Self {
        Self { value }
    }
}

impl Argument for ValueArgument {
    fn value_type(&self) -> ValueType {
        ValueType::of(&self.value)
    }

    fn evaluate(&self, _context: &mut dyn EvalContext) -> Result<FunctionValue> {
        Ok(self.value.clone())
    }
}

pub trait UserDefinedFunction: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn signature(&self) -> &FunctionSignature;
    fn execute(
        &self,
        context: &mut dyn EvalContext,
        arguments: &[Arc<dyn Argument>],
    ) -> Result<FunctionValue>;

    fn return_type(&self, _parameter_types: &[ValueType]) -> ValueType {
        self.signature().return_type
    }

    fn reserved_words(&self) -> &[String] {
        &[]
    }
}

type Evaluator = dyn Fn(&[FunctionValue], &dyn EvalContext) -> Result<FunctionValue> + Send + Sync;

pub struct NativeFunction {
    name: String,
    description: String,
    signature: FunctionSignature,
    evaluator: Arc<Evaluator>,
}

impl NativeFunction {
    pub fn new(
        name: impl Into<String>,
        signature: FunctionSignature,
        evaluator: fn(&[FunctionValue], &dyn EvalContext) -> Result<FunctionValue>,
    ) -> Self {
        Self::with_evaluator(name, signature, evaluator)
    }

    pub fn with_evaluator<F>(
        name: impl Into<String>,
        signature: FunctionSignature,
        evaluator: F,
    ) -> Self
    where
        F: Fn(&[FunctionValue], &dyn EvalContext) -> Result<FunctionValue> + Send + Sync + 'static,
    {
        Self {
            name: name.into(),
            description: String::new(),
            signature,
            evaluator: Arc::new(evaluator),
        }
    }

    pub fn described(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }
}

impl UserDefinedFunction for NativeFunction {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn signature(&self) -> &FunctionSignature {
        &self.signature
    }

    fn execute(
        &self,
        context: &mut dyn EvalContext,
        arguments: &[Arc<dyn Argument>],
    ) -> Result<FunctionValue> {
        let values = arguments
            .iter()
            .map(|argument| argument.evaluate_scalar(context))
            .collect::<Result<Vec<_>>>()?;
        self.signature.validate(&self.name, &values)?;
        (self.evaluator)(&values, context)
    }
}

#[derive(Default)]
pub struct FunctionRegistry {
    functions: BTreeMap<String, Arc<dyn UserDefinedFunction>>,
}

impl FunctionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_builtins() -> Self {
        let mut registry = Self::new();
        registry.register_builtins();
        registry
    }

    pub fn register_builtins(&mut self) {
        crate::vba::register(self);
        crate::excel::register(self);
    }

    pub fn register(&mut self, function: Arc<dyn UserDefinedFunction>) -> Result<()> {
        let name = function.name().to_ascii_lowercase();
        if self.functions.contains_key(&name) {
            return Err(EvalError::DuplicateFunction(function.name().to_owned()));
        }
        self.functions.insert(name, function);
        Ok(())
    }

    pub(crate) fn register_native<F>(
        &mut self,
        name: &str,
        signature: FunctionSignature,
        evaluator: F,
    ) where
        F: Fn(&[FunctionValue], &dyn EvalContext) -> Result<FunctionValue> + Send + Sync + 'static,
    {
        self.register(Arc::new(NativeFunction::with_evaluator(
            name, signature, evaluator,
        )))
        .expect("built-in function names are unique");
    }

    pub fn get(&self, name: &str) -> Option<&Arc<dyn UserDefinedFunction>> {
        self.functions.get(&name.to_ascii_lowercase())
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.functions.keys().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.functions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.functions.is_empty()
    }

    pub fn execute(
        &self,
        name: &str,
        context: &mut dyn EvalContext,
        arguments: &[Arc<dyn Argument>],
    ) -> Result<FunctionValue> {
        self.get(name)
            .ok_or_else(|| EvalError::UnknownFunction(name.to_owned()))?
            .execute(context, arguments)
    }

    pub fn execute_values(
        &self,
        name: &str,
        context: &mut dyn EvalContext,
        arguments: Vec<FunctionValue>,
    ) -> Result<FunctionValue> {
        let arguments = arguments
            .into_iter()
            .map(|value| Arc::new(ValueArgument::new(value)) as Arc<dyn Argument>)
            .collect::<Vec<_>>();
        self.execute(name, context, &arguments)
    }
}

#[cfg(test)]
mod tests;
