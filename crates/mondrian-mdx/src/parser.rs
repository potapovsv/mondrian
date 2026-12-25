use crate::{
    AxisSpecification, BinaryOperator, Expr, Formula, Identifier, MemberProperty, Query, Quoting,
    Segment, UnaryOperator,
};
use logos::Logos;
use mondrian::{Error, Result, ScalarValue};
use rust_decimal::Decimal;
use std::str::FromStr;

#[derive(Logos, Clone, Copy, Debug, PartialEq)]
enum Token<'a> {
    #[regex(r"[ \t\r\n]+", logos::skip)]
    #[regex(r"//[^\r\n]*", logos::skip)]
    #[regex(r"--[^\r\n]*", logos::skip)]
    #[regex(r"/\*([^*]|\*+[^*/])*\*+/", logos::skip)]
    Error,
    #[regex(r"[[:alpha:]_$][[:alnum:]_$]*")]
    Word(&'a str),
    #[regex(r"\[(?:[^\]]|\]\])*\]")]
    Quoted(&'a str),
    #[regex(r"&\[(?:[^\]]|\]\])*\]")]
    KeyQuoted(&'a str),
    #[regex(r"&[[:alpha:]_$][[:alnum:]_$]*")]
    KeyWord(&'a str),
    #[regex(r"(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?")]
    Number(&'a str),
    #[regex(r"'(?:[^']|'')*'")]
    String(&'a str),
    #[regex(r#""(?:[^"]|"")*""#)]
    DoubleString(&'a str),
    #[token("+")]
    Plus,
    #[token("-")]
    Minus,
    #[token("*")]
    Asterisk,
    #[token("/")]
    Slash,
    #[token("||")]
    Concat,
    #[token("=")]
    Equal,
    #[token("<>")]
    NotEqual,
    #[token("<")]
    Less,
    #[token("<=")]
    LessEqual,
    #[token(">")]
    Greater,
    #[token(">=")]
    GreaterEqual,
    #[token("(")]
    LeftParen,
    #[token(")")]
    RightParen,
    #[token("{")]
    LeftBrace,
    #[token("}")]
    RightBrace,
    #[token(",")]
    Comma,
    #[token(".")]
    Dot,
    #[token(":")]
    Colon,
    #[token("!")]
    Bang,
}

#[derive(Clone, Copy, Debug)]
struct SpannedToken<'a> {
    token: Token<'a>,
    offset: usize,
}

pub fn parse_query(source: &str) -> Result<Query> {
    let mut parser = Parser::new(source)?;
    parser.parse_select()
}

pub fn parse_expression(source: &str) -> Result<Expr> {
    let mut parser = Parser::new(source)?;
    let expression = parser.parse_binary(1)?;
    parser.expect_end()?;
    Ok(expression)
}

struct Parser<'a> {
    source: &'a str,
    tokens: Vec<SpannedToken<'a>>,
    position: usize,
    negated_binary_operator: bool,
}

impl<'a> Parser<'a> {
    fn new(source: &'a str) -> Result<Self> {
        let mut tokens = Vec::new();
        for (token, span) in Token::lexer(source).spanned() {
            let token = token.map_err(|_| {
                let (line, column) = line_column(source, span.start);
                Error::Parse {
                    message: format!("Unexpected character '{}'", &source[span.clone()]),
                    line,
                    column,
                }
            })?;
            tokens.push(SpannedToken {
                token,
                offset: span.start,
            });
        }
        Ok(Self {
            source,
            tokens,
            position: 0,
            negated_binary_operator: false,
        })
    }

    fn parse_select(&mut self) -> Result<Query> {
        let mut formulas = Vec::new();
        if self.consume_word("WITH") {
            loop {
                if self.consume_word("MEMBER") {
                    let name = self.parse_identifier()?;
                    self.expect_word("AS")?;
                    let expression = self.parse_formula_expression()?;
                    let properties = self.parse_member_properties()?;
                    formulas.push(Formula::Member {
                        name,
                        expression,
                        properties,
                    });
                } else if self.consume_word("SET") {
                    let name = self.parse_identifier()?;
                    self.expect_word("AS")?;
                    formulas.push(Formula::Set {
                        name,
                        expression: self.parse_formula_expression()?,
                    });
                } else {
                    break;
                }
            }
        }
        self.expect_word("SELECT")?;
        if self.peek_word("DRILLTHROUGH") {
            return Err(self.error("DRILLTHROUGH parsing is not implemented yet"));
        }
        let mut axes = Vec::new();
        loop {
            let non_empty = if self.consume_word("NON") {
                self.expect_word("EMPTY")?;
                true
            } else {
                false
            };
            let expression = self.parse_binary(1)?;
            let mut properties = Vec::new();
            if self.consume_word("DIMENSION") {
                self.expect_word("PROPERTIES")?;
                properties = self.parse_identifier_list()?;
            } else if self.consume_word("PROPERTIES") {
                properties = self.parse_identifier_list()?;
            }
            self.expect_word("ON")?;
            let ordinal = self.parse_axis_ordinal()?;
            axes.push(AxisSpecification {
                ordinal,
                non_empty,
                expression,
                properties,
            });
            if !self.consume(Token::Comma) {
                break;
            }
        }
        self.expect_word("FROM")?;
        if self.peek_word("SELECT") {
            return Err(self.error("subcube SELECT is not implemented yet"));
        }
        let cube = self.parse_identifier()?;
        let slicer = if self.consume_word("WHERE") {
            Some(self.parse_binary(1)?)
        } else {
            None
        };
        let mut cell_properties = Vec::new();
        if self.consume_word("CELL") {
            self.expect_word("PROPERTIES")?;
            loop {
                cell_properties.push(self.parse_identifier()?);
                if !self.consume(Token::Comma) {
                    break;
                }
            }
        }
        self.expect_end()?;
        Ok(Query {
            formulas,
            axes,
            cube,
            slicer,
            cell_properties,
        })
    }

    fn parse_formula_expression(&mut self) -> Result<Expr> {
        let expression = self.parse_binary(1)?;
        match expression {
            Expr::Literal(ScalarValue::String(formula)) => parse_expression(&formula),
            expression => Ok(expression),
        }
    }

    fn parse_member_properties(&mut self) -> Result<Vec<MemberProperty>> {
        let mut properties = Vec::new();
        while self.consume(Token::Comma) {
            let name = self.parse_identifier()?;
            self.expect(Token::Equal)?;
            let expression = self.parse_binary(1)?;
            let value = match expression {
                Expr::Literal(value) => value,
                Expr::Unary {
                    operator: UnaryOperator::Minus,
                    expression,
                } => match *expression {
                    Expr::Literal(ScalarValue::Number(value)) => ScalarValue::Number(-value),
                    Expr::Literal(ScalarValue::Integer(value)) => ScalarValue::Integer(-value),
                    _ => return Err(self.error("Member property value must be a literal")),
                },
                _ => return Err(self.error("Member property value must be a literal")),
            };
            properties.push(MemberProperty { name, value });
        }
        Ok(properties)
    }

    fn parse_identifier_list(&mut self) -> Result<Vec<Identifier>> {
        let mut identifiers = vec![self.parse_identifier()?];
        while self.consume(Token::Comma) {
            identifiers.push(self.parse_identifier()?);
        }
        Ok(identifiers)
    }

    fn parse_axis_ordinal(&mut self) -> Result<usize> {
        if let Some(Token::Number(number)) = self.peek() {
            if number.contains(['.', 'e', 'E']) {
                return Err(self.error(&format!(
                    "Invalid axis specification. The axis number must be a non-negative integer, but it was {number}."
                )));
            }
            self.advance();
            return number
                .parse()
                .map_err(|_| self.error("Invalid axis specification"));
        }
        if self.consume(Token::Minus) {
            return Err(
                self.error("Invalid axis specification. The axis number must be non-negative.")
            );
        }
        if self.consume_word("AXIS") {
            self.expect(Token::LeftParen)?;
            let number = match self.peek() {
                Some(Token::Number(number)) if !number.contains(['.', 'e', 'E']) => number,
                _ => return Err(self.error("Invalid axis specification")),
            };
            self.advance();
            self.expect(Token::RightParen)?;
            return number
                .parse()
                .map_err(|_| self.error("Invalid axis specification"));
        }
        let word = match self.peek() {
            Some(Token::Word(word)) => word,
            _ => return Err(self.error("Expected axis name or number")),
        };
        let ordinal = if word.eq_ignore_ascii_case("COLUMNS") {
            0
        } else if word.eq_ignore_ascii_case("ROWS") {
            1
        } else if word.eq_ignore_ascii_case("PAGES") {
            2
        } else if word.eq_ignore_ascii_case("CHAPTERS") {
            3
        } else if word.eq_ignore_ascii_case("SECTIONS") {
            4
        } else {
            return Err(self.error(&format!("Unknown axis '{word}'")));
        };
        self.advance();
        Ok(ordinal)
    }

    fn parse_binary(&mut self, minimum_precedence: u8) -> Result<Expr> {
        let mut left = self.parse_unary()?;
        while let Some((operator, precedence)) = self.peek_binary_operator() {
            if precedence < minimum_precedence {
                break;
            }
            self.consume_binary_operator(operator);
            if operator == BinaryOperator::Is && self.consume_word("NULL") {
                left = Expr::Unary {
                    operator: UnaryOperator::IsNull,
                    expression: Box::new(left),
                };
                continue;
            }
            if operator == BinaryOperator::Is && self.consume_word("EMPTY") {
                left = Expr::Unary {
                    operator: UnaryOperator::IsEmpty,
                    expression: Box::new(left),
                };
                continue;
            }
            let right = self.parse_binary(precedence + 1)?;
            let binary = Expr::Binary {
                left: Box::new(left),
                operator,
                right: Box::new(right),
            };
            left = if self.negated_binary_operator {
                self.negated_binary_operator = false;
                Expr::Unary {
                    operator: UnaryOperator::Not,
                    expression: Box::new(binary),
                }
            } else {
                binary
            };
        }
        Ok(left)
    }
}

impl<'a> Parser<'a> {
    fn parse_unary(&mut self) -> Result<Expr> {
        let operator = if self.consume_word("NOT") {
            Some(UnaryOperator::Not)
        } else if self.consume_word("EXISTING") {
            Some(UnaryOperator::Existing)
        } else if self.consume(Token::Plus) {
            Some(UnaryOperator::Plus)
        } else if self.consume(Token::Minus) {
            Some(UnaryOperator::Minus)
        } else {
            None
        };
        if let Some(operator) = operator {
            // NOT binds weaker than a comparison: `NOT a = b` negates the comparison.
            let expression = if operator == UnaryOperator::Not {
                self.parse_binary(3)?
            } else {
                self.parse_unary()?
            };
            return Ok(Expr::Unary {
                operator,
                expression: Box::new(expression),
            });
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        let mut expression = self.parse_atom()?;
        while self.consume(Token::Dot) {
            let segment = self.parse_segment()?;
            if self.consume(Token::LeftParen) {
                let args = self.parse_arguments_after_open()?;
                expression = Expr::Method {
                    expression: Box::new(expression),
                    name: segment.name,
                    args,
                };
            } else if is_property(&segment.name) || !matches!(expression, Expr::Identifier(_)) {
                expression = Expr::Property {
                    expression: Box::new(expression),
                    name: segment.name,
                };
            } else if let Expr::Identifier(identifier) = &mut expression {
                identifier.segments.push(segment);
            }
        }
        Ok(expression)
    }

    fn parse_atom(&mut self) -> Result<Expr> {
        match self.peek() {
            Some(Token::Number(number)) => {
                self.advance();
                let number =
                    Decimal::from_str(number).map_err(|_| self.error("Invalid numeric literal"))?;
                Ok(Expr::Literal(ScalarValue::Number(number)))
            }
            Some(Token::String(value)) => {
                self.advance();
                Ok(Expr::Literal(ScalarValue::String(unquote(
                    value, '\'', "''",
                ))))
            }
            Some(Token::DoubleString(value)) => {
                self.advance();
                Ok(Expr::Literal(ScalarValue::String(unquote(
                    value, '"', "\"\"",
                ))))
            }
            Some(Token::LeftBrace) => {
                self.advance();
                let expressions = if self.consume(Token::RightBrace) {
                    Vec::new()
                } else {
                    let expressions = self.parse_expression_list()?;
                    self.expect(Token::RightBrace)?;
                    expressions
                };
                Ok(Expr::Set(expressions))
            }
            Some(Token::LeftParen) => {
                self.advance();
                let expressions = if self.consume(Token::RightParen) {
                    Vec::new()
                } else {
                    let expressions = self.parse_expression_list()?;
                    self.expect(Token::RightParen)?;
                    expressions
                };
                Ok(Expr::Tuple(expressions))
            }
            Some(Token::Word(word)) if word.eq_ignore_ascii_case("NULL") => {
                self.advance();
                Ok(Expr::Literal(ScalarValue::Null))
            }
            Some(Token::Word(word))
                if word.eq_ignore_ascii_case("TRUE") || word.eq_ignore_ascii_case("FALSE") =>
            {
                self.advance();
                Ok(Expr::Literal(ScalarValue::Boolean(
                    word.eq_ignore_ascii_case("TRUE"),
                )))
            }
            Some(Token::Word(word)) if word.eq_ignore_ascii_case("CASE") => self.parse_case(),
            Some(Token::Word(word)) if word.eq_ignore_ascii_case("CAST") => {
                self.advance();
                self.expect(Token::LeftParen)?;
                let expression = self.parse_binary(1)?;
                self.expect_word("AS")?;
                let target_type = self.parse_segment()?;
                self.expect(Token::RightParen)?;
                Ok(Expr::Function {
                    name: "CAST".into(),
                    args: vec![
                        expression,
                        Expr::Literal(ScalarValue::String(target_type.name)),
                    ],
                })
            }
            Some(Token::Word(_))
            | Some(Token::Quoted(_))
            | Some(Token::KeyQuoted(_))
            | Some(Token::KeyWord(_)) => {
                let segment = self.parse_segment()?;
                if self.consume(Token::LeftParen) {
                    let args = self.parse_arguments_after_open()?;
                    return Ok(Expr::Function {
                        name: segment.name,
                        args,
                    });
                }
                Ok(Expr::Identifier(Identifier {
                    segments: vec![segment],
                }))
            }
            _ => Err(self.error("Expected expression")),
        }
    }

    fn parse_case(&mut self) -> Result<Expr> {
        self.expect_word("CASE")?;
        let operand = if self.peek_word("WHEN") {
            None
        } else {
            Some(Box::new(self.parse_binary(1)?))
        };
        let mut branches = Vec::new();
        while self.consume_word("WHEN") {
            let when = self.parse_binary(1)?;
            self.expect_word("THEN")?;
            let then = self.parse_binary(1)?;
            branches.push((when, then));
        }
        let else_expression = if self.consume_word("ELSE") {
            Some(Box::new(self.parse_binary(1)?))
        } else {
            None
        };
        self.expect_word("END")?;
        Ok(Expr::Case {
            operand,
            branches,
            else_expression,
        })
    }

    fn parse_arguments_after_open(&mut self) -> Result<Vec<Expr>> {
        if self.consume(Token::RightParen) {
            return Ok(Vec::new());
        }
        let args = self.parse_expression_list()?;
        self.expect(Token::RightParen)?;
        Ok(args)
    }

    fn parse_expression_list(&mut self) -> Result<Vec<Expr>> {
        let mut expressions = vec![self.parse_binary(1)?];
        while self.consume(Token::Comma) {
            expressions.push(self.parse_binary(1)?);
        }
        Ok(expressions)
    }

    fn parse_identifier(&mut self) -> Result<Identifier> {
        let mut segments = vec![self.parse_segment()?];
        while self.consume(Token::Dot) {
            segments.push(self.parse_segment()?);
        }
        Ok(Identifier { segments })
    }

    fn parse_segment(&mut self) -> Result<Segment> {
        match self.peek() {
            Some(Token::Word(name)) => {
                self.advance();
                Ok(Segment {
                    name: name.into(),
                    quoting: Quoting::Unquoted,
                })
            }
            Some(Token::Quoted(name)) => {
                self.advance();
                Ok(Segment {
                    name: name[1..name.len() - 1].replace("]]", "]"),
                    quoting: Quoting::Quoted,
                })
            }
            Some(Token::KeyQuoted(name)) => {
                self.advance();
                let inner = &name[2..name.len() - 1];
                Ok(Segment {
                    name: inner.replace("]]", "]"),
                    quoting: Quoting::Key,
                })
            }
            Some(Token::KeyWord(name)) => {
                self.advance();
                Ok(Segment {
                    name: name[1..].into(),
                    quoting: Quoting::Key,
                })
            }
            _ => Err(self.error("Expected identifier")),
        }
    }

    fn peek_binary_operator(&self) -> Option<(BinaryOperator, u8)> {
        match self.peek()? {
            Token::Word(word) if word.eq_ignore_ascii_case("OR") => Some((BinaryOperator::Or, 1)),
            Token::Word(word) if word.eq_ignore_ascii_case("XOR") => Some((BinaryOperator::Xor, 1)),
            Token::Colon => Some((BinaryOperator::Range, 1)),
            Token::Word(word) if word.eq_ignore_ascii_case("AND") => Some((BinaryOperator::And, 2)),
            Token::Equal => Some((BinaryOperator::Equal, 3)),
            Token::NotEqual => Some((BinaryOperator::NotEqual, 3)),
            Token::Less => Some((BinaryOperator::Less, 3)),
            Token::LessEqual => Some((BinaryOperator::LessEqual, 3)),
            Token::Greater => Some((BinaryOperator::Greater, 3)),
            Token::GreaterEqual => Some((BinaryOperator::GreaterEqual, 3)),
            Token::Word(word) if word.eq_ignore_ascii_case("IS") => Some((BinaryOperator::Is, 3)),
            Token::Word(word) if word.eq_ignore_ascii_case("IN") => Some((BinaryOperator::In, 3)),
            Token::Word(word) if word.eq_ignore_ascii_case("MATCHES") => {
                Some((BinaryOperator::Matches, 3))
            }
            Token::Word(word) if word.eq_ignore_ascii_case("NOT") => {
                match self.tokens.get(self.position + 1).map(|token| token.token) {
                    Some(Token::Word(next)) if next.eq_ignore_ascii_case("IN") => {
                        Some((BinaryOperator::In, 3))
                    }
                    Some(Token::Word(next)) if next.eq_ignore_ascii_case("MATCHES") => {
                        Some((BinaryOperator::Matches, 3))
                    }
                    _ => None,
                }
            }
            Token::Plus => Some((BinaryOperator::Add, 4)),
            Token::Minus => Some((BinaryOperator::Subtract, 4)),
            Token::Concat => Some((BinaryOperator::Concat, 4)),
            Token::Asterisk => Some((BinaryOperator::Multiply, 5)),
            Token::Slash => Some((BinaryOperator::Divide, 5)),
            _ => None,
        }
    }

    fn consume_binary_operator(&mut self, operator: BinaryOperator) {
        let negated =
            matches!(self.peek(), Some(Token::Word(word)) if word.eq_ignore_ascii_case("NOT"));
        if negated {
            self.advance();
        }
        match operator {
            BinaryOperator::Or
            | BinaryOperator::Xor
            | BinaryOperator::And
            | BinaryOperator::Is
            | BinaryOperator::In
            | BinaryOperator::Matches => self.advance(),
            BinaryOperator::Equal => self.expect(Token::Equal).unwrap(),
            BinaryOperator::NotEqual => self.expect(Token::NotEqual).unwrap(),
            BinaryOperator::Less => self.expect(Token::Less).unwrap(),
            BinaryOperator::LessEqual => self.expect(Token::LessEqual).unwrap(),
            BinaryOperator::Greater => self.expect(Token::Greater).unwrap(),
            BinaryOperator::GreaterEqual => self.expect(Token::GreaterEqual).unwrap(),
            BinaryOperator::Add => self.expect(Token::Plus).unwrap(),
            BinaryOperator::Subtract => self.expect(Token::Minus).unwrap(),
            BinaryOperator::Concat => self.expect(Token::Concat).unwrap(),
            BinaryOperator::Multiply => self.expect(Token::Asterisk).unwrap(),
            BinaryOperator::Divide => self.expect(Token::Slash).unwrap(),
            BinaryOperator::Range => self.expect(Token::Colon).unwrap(),
        }
        if negated {
            self.negated_binary_operator = true;
        }
    }

    fn peek(&self) -> Option<Token<'a>> {
        self.tokens.get(self.position).map(|token| token.token)
    }

    fn advance(&mut self) {
        self.position += 1;
    }

    fn consume(&mut self, expected: Token<'_>) -> bool {
        if self.peek().is_some_and(|token| {
            std::mem::discriminant(&token) == std::mem::discriminant(&expected)
        }) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: Token<'_>) -> Result<()> {
        if self.consume(expected) {
            Ok(())
        } else {
            Err(self.error(&format!("Expected {expected:?}")))
        }
    }

    fn peek_word(&self, expected: &str) -> bool {
        matches!(self.peek(), Some(Token::Word(word)) if word.eq_ignore_ascii_case(expected))
    }

    fn consume_word(&mut self, expected: &str) -> bool {
        if self.peek_word(expected) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect_word(&mut self, expected: &str) -> Result<()> {
        if self.consume_word(expected) {
            Ok(())
        } else {
            Err(self.error(&format!("Expected {expected}")))
        }
    }

    fn expect_end(&self) -> Result<()> {
        if self.position == self.tokens.len() {
            Ok(())
        } else {
            Err(self.error("Unexpected token after statement"))
        }
    }

    fn error(&self, message: &str) -> Error {
        let offset = self
            .tokens
            .get(self.position)
            .map(|token| token.offset)
            .unwrap_or(self.source.len());
        let (line, column) = line_column(self.source, offset);
        Error::Parse {
            message: message.into(),
            line,
            column,
        }
    }
}

fn unquote(value: &str, delimiter: char, escaped: &str) -> String {
    value[1..value.len() - 1].replace(escaped, &delimiter.to_string())
}

fn is_property(name: &str) -> bool {
    [
        "ALLMEMBERS",
        "CAPTION",
        "CHILDREN",
        "CURRENTMEMBER",
        "DEFAULTMEMBER",
        "DIMENSION",
        "FIRSTCHILD",
        "FIRSTSIBLING",
        "HIERARCHY",
        "LASTCHILD",
        "LASTSIBLING",
        "LEVEL",
        "LEVELS",
        "MEMBERS",
        "NAME",
        "NEXTMEMBER",
        "ORDINAL",
        "PARENT",
        "PREVMEMBER",
        "PROPERTIES",
        "SIBLINGS",
        "UNIQUENAME",
        "VALUE",
    ]
    .iter()
    .any(|property| name.eq_ignore_ascii_case(property))
}

fn line_column(source: &str, offset: usize) -> (usize, usize) {
    let prefix = &source[..offset];
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() + 1;
    let column = prefix
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .chars()
        .count()
        + 1;
    (line, column)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_axes_in_all_standard_forms() {
        for (axis, ordinal) in [("0", 0), ("COLUMNS", 0), ("AXIS(0)", 0), ("ROWS", 1)] {
            let query = parse_query(&format!("select [member] on {axis} from [cube]")).unwrap();
            assert_eq!(query.axes[0].ordinal, ordinal);
        }
    }

    #[test]
    fn parses_foodmart_query_and_formats_it() {
        let query = parse_query(
            "WITH MEMBER [Measures].[Profit] AS '[Measures].[Store Sales] - [Measures].[Store Cost]' \
             SELECT NON EMPTY CrossJoin([Measures].allMembers, [Time].[Time].children) ON ROWS, \
             {[Product]} ON COLUMNS FROM [Sales] WHERE [Marital Status].[S]",
        )
        .unwrap();
        assert_eq!(query.formulas.len(), 1);
        assert_eq!(query.axes.len(), 2);
        assert_eq!(query.cube.last(), Some("Sales"));
        assert!(query.axes[0].non_empty);
        assert!(query.to_string().contains("from [Sales]"));
    }

    #[test]
    fn respects_arithmetic_precedence() {
        let expression = parse_expression("1 + 2 * 3").unwrap();
        let Expr::Binary {
            operator: BinaryOperator::Add,
            right,
            ..
        } = expression
        else {
            panic!("expected addition")
        };
        assert!(matches!(
            *right,
            Expr::Binary {
                operator: BinaryOperator::Multiply,
                ..
            }
        ));
    }

    #[test]
    fn supports_escaped_identifiers_and_strings() {
        let expression = parse_expression("{[a]]b].&[x]]y], 'it''s'}").unwrap();
        assert_eq!(expression.to_string(), "{[a]]b].&[x]]y], 'it''s'}");
    }

    #[test]
    fn reports_invalid_axes_and_characters() {
        assert!(parse_query("select [member] on axis(1.7) from [cube]").is_err());
        assert!(parse_query("select [member] on axes(0) from [cube]").is_err());
        assert!(parse_query("select # on columns from [cube]").is_err());
    }

    #[test]
    fn parses_case_and_empty_set() {
        assert!(parse_expression("CASE WHEN 1 = 1 THEN 'yes' ELSE 'no' END").is_ok());
        assert_eq!(parse_expression("{}").unwrap(), Expr::Set(Vec::new()));
    }
}
