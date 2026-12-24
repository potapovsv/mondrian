use mondrian::ScalarValue;
use rust_decimal::Decimal;
use std::fmt::{Display, Formatter};

#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub formulas: Vec<Formula>,
    pub axes: Vec<AxisSpecification>,
    pub cube: Identifier,
    pub slicer: Option<Expr>,
    pub cell_properties: Vec<Identifier>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Formula {
    Member {
        name: Identifier,
        expression: Expr,
        properties: Vec<MemberProperty>,
    },
    Set {
        name: Identifier,
        expression: Expr,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct MemberProperty {
    pub name: Identifier,
    pub value: ScalarValue,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AxisSpecification {
    pub ordinal: usize,
    pub non_empty: bool,
    pub expression: Expr,
    pub properties: Vec<Identifier>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Literal(ScalarValue),
    Identifier(Identifier),
    Set(Vec<Expr>),
    Tuple(Vec<Expr>),
    Function {
        name: String,
        args: Vec<Expr>,
    },
    Method {
        expression: Box<Expr>,
        name: String,
        args: Vec<Expr>,
    },
    Property {
        expression: Box<Expr>,
        name: String,
    },
    Binary {
        left: Box<Expr>,
        operator: BinaryOperator,
        right: Box<Expr>,
    },
    Unary {
        operator: UnaryOperator,
        expression: Box<Expr>,
    },
    Case {
        operand: Option<Box<Expr>>,
        branches: Vec<(Expr, Expr)>,
        else_expression: Option<Box<Expr>>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BinaryOperator {
    Or,
    Xor,
    And,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Add,
    Subtract,
    Concat,
    Multiply,
    Divide,
    Range,
    Is,
    In,
    Matches,
}

impl BinaryOperator {
    pub fn text(self) -> &'static str {
        match self {
            Self::Or => "OR",
            Self::Xor => "XOR",
            Self::And => "AND",
            Self::Equal => "=",
            Self::NotEqual => "<>",
            Self::Less => "<",
            Self::LessEqual => "<=",
            Self::Greater => ">",
            Self::GreaterEqual => ">=",
            Self::Add => "+",
            Self::Subtract => "-",
            Self::Concat => "||",
            Self::Multiply => "*",
            Self::Divide => "/",
            Self::Range => ":",
            Self::Is => "IS",
            Self::In => "IN",
            Self::Matches => "MATCHES",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnaryOperator {
    Not,
    Plus,
    Minus,
    Existing,
    IsNull,
    IsEmpty,
}

impl UnaryOperator {
    pub fn text(self) -> &'static str {
        match self {
            Self::Not => "NOT",
            Self::Plus => "+",
            Self::Minus => "-",
            Self::Existing => "EXISTING",
            Self::IsNull => "IS NULL",
            Self::IsEmpty => "IS EMPTY",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Identifier {
    pub segments: Vec<Segment>,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Segment {
    pub name: String,
    pub quoting: Quoting,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Quoting {
    Unquoted,
    Quoted,
    Key,
}

impl Segment {
    pub fn quoted(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            quoting: Quoting::Quoted,
        }
    }
}

impl Identifier {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            segments: vec![Segment::quoted(name)],
        }
    }

    pub fn last(&self) -> Option<&str> {
        self.segments.last().map(|segment| segment.name.as_str())
    }

    pub fn matches(&self, other: &str) -> bool {
        self.last()
            .is_some_and(|name| name.eq_ignore_ascii_case(other))
    }
}

impl Display for Identifier {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        for (index, segment) in self.segments.iter().enumerate() {
            if index > 0 {
                formatter.write_str(".")?;
            }
            match segment.quoting {
                Quoting::Unquoted => formatter.write_str(&segment.name)?,
                Quoting::Quoted => write!(formatter, "[{}]", segment.name.replace(']', "]]"))?,
                Quoting::Key => write!(formatter, "&[{}]", segment.name.replace(']', "]]"))?,
            }
        }
        Ok(())
    }
}

impl Display for Expr {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Literal(ScalarValue::Null) => formatter.write_str("NULL"),
            Self::Literal(ScalarValue::Boolean(value)) => {
                write!(formatter, "{}", if *value { "TRUE" } else { "FALSE" })
            }
            Self::Literal(ScalarValue::Integer(value)) => Display::fmt(value, formatter),
            Self::Literal(ScalarValue::Number(value)) => Display::fmt(value, formatter),
            Self::Literal(ScalarValue::NonFinite(value)) => Display::fmt(value, formatter),
            Self::Literal(ScalarValue::String(value)) => {
                write!(formatter, "'{}'", value.replace('\'', "''"))
            }
            Self::Identifier(identifier) => Display::fmt(identifier, formatter),
            Self::Set(expressions) => write_delimited(formatter, "{", "}", expressions),
            Self::Tuple(expressions) => write_delimited(formatter, "(", ")", expressions),
            Self::Function { name, args } => {
                write!(formatter, "{name}")?;
                write_delimited(formatter, "(", ")", args)
            }
            Self::Method {
                expression,
                name,
                args,
            } => {
                write!(formatter, "{expression}.{name}")?;
                write_delimited(formatter, "(", ")", args)
            }
            Self::Property { expression, name } => write!(formatter, "{expression}.[{name}]"),
            Self::Binary {
                left,
                operator,
                right,
            } => write!(formatter, "({left} {} {right})", operator.text()),
            Self::Unary {
                operator,
                expression,
            } if matches!(operator, UnaryOperator::IsNull | UnaryOperator::IsEmpty) => {
                write!(formatter, "({expression} {})", operator.text())
            }
            Self::Unary {
                operator,
                expression,
            } => write!(formatter, "{} {expression}", operator.text()),
            Self::Case {
                operand,
                branches,
                else_expression,
            } => {
                formatter.write_str("CASE")?;
                if let Some(operand) = operand {
                    write!(formatter, " {operand}")?;
                }
                for (when, then) in branches {
                    write!(formatter, " WHEN {when} THEN {then}")?;
                }
                if let Some(expression) = else_expression {
                    write!(formatter, " ELSE {expression}")?;
                }
                formatter.write_str(" END")
            }
        }
    }
}

fn write_delimited(
    formatter: &mut Formatter<'_>,
    open: &str,
    close: &str,
    expressions: &[Expr],
) -> std::fmt::Result {
    formatter.write_str(open)?;
    for (index, expression) in expressions.iter().enumerate() {
        if index > 0 {
            formatter.write_str(", ")?;
        }
        Display::fmt(expression, formatter)?;
    }
    formatter.write_str(close)
}

impl Display for Query {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        if !self.formulas.is_empty() {
            formatter.write_str("with ")?;
            for formula in &self.formulas {
                match formula {
                    Formula::Member {
                        name,
                        expression,
                        properties,
                    } => {
                        write!(formatter, "member {name} as '{expression}'")?;
                        for property in properties {
                            write!(formatter, ", {} = '{}'", property.name, property.value)?;
                        }
                        writeln!(formatter)?;
                    }
                    Formula::Set { name, expression } => {
                        writeln!(formatter, "set {name} as '{expression}'")?
                    }
                }
            }
        }
        formatter.write_str("select ")?;
        for (index, axis) in self.axes.iter().enumerate() {
            if index > 0 {
                formatter.write_str(",\n  ")?;
            }
            if axis.non_empty {
                formatter.write_str("NON EMPTY ")?;
            }
            write!(formatter, "{}", axis.expression)?;
            if !axis.properties.is_empty() {
                formatter.write_str(" DIMENSION PROPERTIES ")?;
                for (index, property) in axis.properties.iter().enumerate() {
                    if index > 0 {
                        formatter.write_str(", ")?;
                    }
                    Display::fmt(property, formatter)?;
                }
            }
            write!(formatter, " ON AXIS({})", axis.ordinal)?;
        }
        write!(formatter, "\nfrom {}", self.cube)?;
        if let Some(slicer) = &self.slicer {
            write!(formatter, "\nwhere {slicer}")?;
        }
        Ok(())
    }
}

impl From<Decimal> for Expr {
    fn from(value: Decimal) -> Self {
        Self::Literal(ScalarValue::Number(value))
    }
}
