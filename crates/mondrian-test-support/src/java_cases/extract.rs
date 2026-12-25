use super::lexer::{Token, tokenize};
use super::model::{CaseFile, CaseKind, JavaCase, JavaCaseError, Requirement, io_error};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::ops::Range;
use std::path::Path;

type Tokens = [(Token, usize)];

const PROPERTY_WORDS: [&str; 4] = ["propSaver", "props", "MondrianProperties", "properties"];

/// Why an assertion was not turned into a case.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum SkipReason {
    /// It runs against a schema, role or connection that the test builds itself.
    CustomContext,
    /// The query or the expected result is not a constant.
    ComputedArgument,
}

#[derive(Debug, Default)]
pub struct Extraction {
    pub files: Vec<CaseFile>,
    pub skipped: BTreeMap<SkipReason, usize>,
}

/// Facts about the whole suite that a single class depends on.
#[derive(Default)]
struct Suite {
    /// String constants as `Class.NAME`.
    constants: HashMap<String, String>,
    parents: HashMap<String, String>,
    /// Classes that replace the default test context.
    custom: HashSet<String>,
}

impl Suite {
    fn new(sources: &[(String, Vec<(Token, usize)>)]) -> Self {
        let mut suite = Self::default();
        for (class, tokens) in sources {
            if let Some(index) = tokens
                .iter()
                .position(|(token, _)| token.is_word("extends"))
            {
                if let Some(parent) = tokens.get(index + 1).and_then(|(token, _)| token.word()) {
                    suite.parents.insert(class.clone(), parent.to_owned());
                }
            }
            let is_base = matches!(class.as_str(), "FoodMartTestCase" | "TestContext");
            if !is_base && replaces_context(tokens) {
                suite.custom.insert(class.clone());
            }
        }
        // Constants may refer to constants of classes that come later.
        for _ in 0..2 {
            for (class, tokens) in sources {
                suite.collect_constants(class, tokens);
            }
        }
        suite
    }

    fn collect_constants(&mut self, class: &str, tokens: &Tokens) {
        let mut depth = 0;
        for index in 0..tokens.len() {
            match tokens[index].0 {
                Token::Symbol('{') => depth += 1,
                Token::Symbol('}') => depth -= 1,
                _ => {}
            }
            if depth != 1 || !tokens[index].0.is_word("String") {
                continue;
            }
            let Some((name, value)) = initializer(tokens, index) else {
                continue;
            };
            let scope = Scope::new(self, class);
            if let Some(value) = scope.text(&tokens[value]) {
                self.constants.insert(format!("{class}.{name}"), value);
            }
        }
    }

    fn ancestry<'a>(&'a self, class: &'a str) -> impl Iterator<Item = &'a str> {
        std::iter::successors(Some(class), |class| {
            self.parents.get(*class).map(String::as_str)
        })
        .take(16)
    }

    fn constant(&self, class: &str, name: &str) -> Option<&String> {
        self.ancestry(class)
            .find_map(|class| self.constants.get(&format!("{class}.{name}")))
    }
}

/// A test context that differs from the default one at most by the cube.
#[derive(Clone, Debug, Default)]
struct Context {
    cube: Option<String>,
}

enum Value {
    Text(Option<String>),
    Context(Option<Context>),
}

struct Local {
    name: String,
    depth: usize,
    value: Value,
}

struct Scope<'a> {
    suite: &'a Suite,
    class: &'a str,
    locals: Vec<Local>,
}

impl<'a> Scope<'a> {
    fn new(suite: &'a Suite, class: &'a str) -> Self {
        Self {
            suite,
            class,
            locals: Vec::new(),
        }
    }

    /// Evaluates a constant string expression.
    fn text(&self, tokens: &Tokens) -> Option<String> {
        let mut text = String::new();
        let mut rest = tokens;
        loop {
            let (value, consumed) = self.term(rest)?;
            text.push_str(&value);
            rest = &rest[consumed..];
            match rest.first() {
                None => return Some(text),
                Some((Token::Symbol('+'), _)) => rest = &rest[1..],
                Some(_) => return None,
            }
        }
    }

    fn term(&self, tokens: &Tokens) -> Option<(String, usize)> {
        match &tokens.first()?.0 {
            Token::Text(text) => Some((text.clone(), 1)),
            Token::Number(number) => Some((number.clone(), 1)),
            Token::Symbol('(') => {
                let end = closing(tokens, 0)?;
                Some((self.text(&tokens[1..end])?, end + 1))
            }
            Token::Word(_) => {
                let mut path = Vec::new();
                let mut index = 0;
                while let Some(word) = tokens.get(index).and_then(|(token, _)| token.word()) {
                    path.push(word);
                    index += 1;
                    if !tokens.get(index).is_some_and(|(token, _)| token.is('.')) {
                        break;
                    }
                    index += 1;
                }
                if tokens.get(index).is_some_and(|(token, _)| token.is('(')) {
                    // `fold` only marks a string for the comparison of line ends.
                    let end = closing(tokens, index)?;
                    return (path.last() == Some(&"fold"))
                        .then(|| self.text(&tokens[index + 1..end]))
                        .flatten()
                        .map(|text| (text, end + 1));
                }
                Some((self.variable(&path)?, index))
            }
            Token::Symbol(_) => None,
        }
    }

    fn variable(&self, path: &[&str]) -> Option<String> {
        let name = path.last()?;
        if name.eq_ignore_ascii_case("nl") {
            return Some("\n".into());
        }
        if let [name] = path {
            if let Some(local) = self.locals.iter().rev().find(|local| local.name == *name) {
                return match &local.value {
                    Value::Text(text) => text.clone(),
                    Value::Context(_) => None,
                };
            }
            return self.suite.constant(self.class, name).cloned();
        }
        let class = path[path.len() - 2];
        let class = if class == "this" { self.class } else { class };
        self.suite.constant(class, name).cloned()
    }

    /// Evaluates the receiver of an assertion; no tokens mean the test case itself.
    fn context(&self, tokens: &Tokens) -> Option<Context> {
        let words = |count: usize| {
            tokens
                .iter()
                .take(count)
                .map(|(token, _)| match token {
                    Token::Word(word) => word.clone(),
                    Token::Symbol(symbol) => symbol.to_string(),
                    _ => String::new(),
                })
                .collect::<String>()
        };
        let own = !self
            .suite
            .ancestry(self.class)
            .any(|class| self.suite.custom.contains(class));
        let (mut context, mut index) = if tokens.is_empty() {
            (own.then(Context::default)?, 0)
        } else if matches!(words(1).as_str(), "this" | "super") && tokens.len() == 1 {
            (own.then(Context::default)?, 1)
        } else if words(3) == "getTestContext()" {
            (own.then(Context::default)?, 3)
        } else if words(5) == "TestContext.instance()" {
            (Context::default(), 5)
        } else {
            let name = tokens[0].0.word()?;
            let local = self.locals.iter().rev().find(|local| local.name == name)?;
            match &local.value {
                Value::Context(context) => (context.clone()?, 1),
                Value::Text(_) => return None,
            }
        };
        while index < tokens.len() {
            let is_with_cube = tokens[index].0.is('.')
                && tokens.get(index + 1)?.0.is_word("withCube")
                && tokens.get(index + 2)?.0.is('(');
            if !is_with_cube {
                return None;
            }
            let end = closing(tokens, index + 2)?;
            context.cube = Some(self.text(&tokens[index + 3..end])?);
            index = end + 1;
        }
        Some(context)
    }

    /// Tracks the statement at `start` when it declares or changes a string or a context.
    fn track(&mut self, tokens: &Tokens, start: usize, depth: usize) {
        let start = start + usize::from(tokens[start].0.is_word("final"));
        let Some(first) = tokens.get(start).and_then(|(token, _)| token.word()) else {
            return;
        };
        if first == "String" || first == "TestContext" {
            let Some(name) = tokens.get(start + 1).and_then(|(token, _)| token.word()) else {
                return;
            };
            let value = initializer(tokens, start).map(|(_, value)| &tokens[value]);
            let value = if first == "String" {
                Value::Text(value.and_then(|value| self.text(value)))
            } else {
                Value::Context(value.and_then(|value| self.context(value)))
            };
            self.locals.push(Local {
                name: name.to_owned(),
                depth,
                value,
            });
            return;
        }
        let Some(position) = self.locals.iter().rposition(|local| local.name == first) else {
            return;
        };
        let appends = tokens
            .get(start + 1)
            .is_some_and(|(token, _)| token.is('+'));
        let assign = start + 1 + usize::from(appends);
        if !tokens.get(assign).is_some_and(|(token, _)| token.is('=')) {
            return;
        }
        let value = &tokens[assign + 1..statement_end(tokens, assign)];
        let known = self.locals[position].depth == depth;
        self.locals[position].value = match &self.locals[position].value {
            // A change inside a nested block may or may not happen.
            Value::Text(_) if !known => Value::Text(None),
            Value::Text(old) if appends => {
                let old = old.clone();
                Value::Text(old.and_then(|old| Some(old + &self.text(value)?)))
            }
            Value::Text(_) => Value::Text(self.text(value)),
            Value::Context(_) if !known => Value::Context(None),
            Value::Context(_) => Value::Context(self.context(value)),
        };
    }
}

/// Reads every Java test class below `directory`.
pub fn extract_directory(directory: &Path) -> Result<Extraction, JavaCaseError> {
    let mut paths = Vec::new();
    collect_sources(directory, &mut paths)?;
    paths.sort();
    let mut sources = Vec::new();
    let mut names = Vec::new();
    for path in paths {
        let text = fs::read(&path).map_err(io_error(&path))?;
        let name = path.strip_prefix(directory).unwrap_or(&path);
        names.push(name.to_string_lossy().replace('\\', "/"));
        let class = path.file_stem().unwrap_or_default().to_string_lossy();
        sources.push((
            class.into_owned(),
            tokenize(&String::from_utf8_lossy(&text)),
        ));
    }
    Ok(extract(&names, &sources))
}

/// Extracts the cases of a single class that needs no other class.
pub fn extract_source(name: &str, source: &str) -> Extraction {
    let class = name.rsplit('/').next().unwrap_or(name);
    let class = class.strip_suffix(".java").unwrap_or(class).to_owned();
    extract(&[name.to_owned()], &[(class, tokenize(source))])
}

fn extract(names: &[String], sources: &[(String, Vec<(Token, usize)>)]) -> Extraction {
    let suite = Suite::new(sources);
    let mut extraction = Extraction::default();
    for (name, (class, tokens)) in names.iter().zip(sources) {
        let mut file = CaseFile {
            source: name.clone(),
            cases: Vec::new(),
        };
        let methods = test_methods(tokens);
        let changes_properties = methods.iter().any(|(method, body)| {
            method == "setUp" && (body.clone()).any(|index| sets_property(tokens, index))
        });
        for (method, body) in methods {
            if method.starts_with("test") {
                let mut reader = MethodReader {
                    scope: Scope::new(&suite, class),
                    method: &method,
                    properties: changes_properties,
                    replaced_context: false,
                    may_have_returned: false,
                    assertions: 0,
                };
                reader.read(&tokens[body], &mut file.cases, &mut extraction.skipped);
            }
        }
        if !file.cases.is_empty() {
            extraction.files.push(file);
        }
    }
    extraction
}

fn collect_sources(
    directory: &Path,
    paths: &mut Vec<std::path::PathBuf>,
) -> Result<(), JavaCaseError> {
    for entry in fs::read_dir(directory).map_err(io_error(directory))? {
        let path = entry.map_err(io_error(directory))?.path();
        if path.is_dir() {
            collect_sources(&path, paths)?;
        } else if path
            .extension()
            .is_some_and(|extension| extension == "java")
        {
            paths.push(path);
        }
    }
    Ok(())
}

struct Block {
    is_branch: bool,
    checks_properties: bool,
}

struct MethodReader<'a> {
    scope: Scope<'a>,
    method: &'a str,
    /// Whether Mondrian properties may differ from the defaults at this point.
    properties: bool,
    /// Whether the test has replaced the context of its class.
    replaced_context: bool,
    /// Whether a branch above may have left the method, as `if (!Bug.Fixed) { return; }` does.
    may_have_returned: bool,
    assertions: usize,
}

impl MethodReader<'_> {
    fn read(
        &mut self,
        tokens: &Tokens,
        cases: &mut Vec<JavaCase>,
        skipped: &mut BTreeMap<SkipReason, usize>,
    ) {
        let mut blocks: Vec<Block> = Vec::new();
        let mut starts_statement = true;
        for index in 0..tokens.len() {
            let token = &tokens[index].0;
            if starts_statement {
                self.scope.track(tokens, index, blocks.len());
            }
            starts_statement = matches!(token, Token::Symbol(';' | '{' | '}'));
            match token {
                Token::Symbol('{') => blocks.push(block_kind(tokens, index)),
                Token::Symbol('}') => {
                    blocks.pop();
                    let depth = blocks.len();
                    self.scope.locals.retain(|local| local.depth <= depth);
                }
                Token::Word(word) if word == "return" => {
                    // The rest of the method runs only for some property values.
                    self.properties |= blocks.iter().any(|block| block.checks_properties);
                    self.may_have_returned |= blocks.iter().any(|block| block.is_branch);
                }
                Token::Word(word) if word == "setTestContext" => self.replaced_context = true,
                Token::Word(word) if word == "propSaver" => {
                    let is_reset = tokens
                        .get(index + 2)
                        .is_some_and(|(token, _)| token.is_word("reset"));
                    self.properties &= !is_reset;
                }
                _ => {}
            }
            self.properties |= sets_property(tokens, index);
            let Some(assertion) = token.word().and_then(Assertion::named) else {
                continue;
            };
            if !tokens
                .get(index + 1)
                .is_some_and(|(token, _)| token.is('('))
            {
                continue;
            }
            let Some(end) = closing(tokens, index + 1) else {
                continue;
            };
            self.assertions += 1;
            let receiver = receiver(tokens, index);
            let arguments = split_arguments(&tokens[index + 2..end]);
            let context = (!self.replaced_context)
                .then(|| self.scope.context(&tokens[receiver]))
                .flatten();
            let result = match context {
                None => Err(SkipReason::CustomContext),
                Some(context) => assertion
                    .case(&self.scope, &context, &arguments)
                    .ok_or(SkipReason::ComputedArgument),
            };
            match result {
                Ok(case) => cases.push(JavaCase {
                    name: format!("{}#{}", self.method, self.assertions),
                    line: tokens[index].1,
                    kind: case.kind,
                    requires: if self.properties {
                        Some(Requirement::Properties)
                    } else if self.may_have_returned || blocks.iter().any(|block| block.is_branch) {
                        Some(Requirement::Branch)
                    } else {
                        None
                    },
                    mdx: case.mdx,
                    expected: case.expected,
                    delta: case.delta,
                }),
                Err(reason) => *skipped.entry(reason).or_default() += 1,
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Subject {
    Query,
    Axis,
    Expression,
    Boolean,
}

struct Expectation {
    kind: CaseKind,
    mdx: String,
    expected: String,
    delta: Option<f64>,
}

#[derive(Clone, Copy)]
struct Assertion {
    subject: Subject,
    kind: CaseKind,
}

impl Assertion {
    fn named(name: &str) -> Option<Self> {
        let (subject, kind) = match name {
            "assertQueryReturns" => (Subject::Query, CaseKind::Query),
            "assertAxisReturns" => (Subject::Axis, CaseKind::Axis),
            "assertExprReturns" => (Subject::Expression, CaseKind::Value),
            "assertBooleanExprReturns" => (Subject::Boolean, CaseKind::Value),
            "assertQueryThrows" => (Subject::Query, CaseKind::Error),
            "assertAxisThrows" => (Subject::Axis, CaseKind::Error),
            "assertExprThrows" => (Subject::Expression, CaseKind::Error),
            _ => return None,
        };
        Some(Self { subject, kind })
    }

    /// Builds the query like Java `TestContext`.
    fn case(
        self,
        scope: &Scope<'_>,
        context: &Context,
        arguments: &[&Tokens],
    ) -> Option<Expectation> {
        let cube = context.cube.as_deref().unwrap_or("Sales");
        if let (Subject::Expression, [expression, expected, delta]) = (self.subject, arguments) {
            return Some(Expectation {
                kind: CaseKind::Number,
                mdx: value_query(&scope.text(expression)?, cube),
                expected: number(expected)?.to_string(),
                delta: Some(number(delta)?),
            });
        }
        // One overload of assertQueryReturns starts with a message.
        let [.., query, expected] = arguments else {
            return None;
        };
        let query = scope.text(query)?;
        let expected = match expected {
            [(Token::Word(word), _)] if word == "null" => String::new(),
            [(Token::Word(word), _)] if matches!(self.subject, Subject::Boolean) => word.clone(),
            expected => scope.text(expected)?,
        };
        let mdx = match self.subject {
            Subject::Query => query,
            Subject::Axis => format!("select {{{query}}} on columns from {cube}"),
            Subject::Expression => value_query(&query, cube),
            Subject::Boolean => value_query(&format!("Iif ({query},\"true\",\"false\")"), cube),
        };
        Some(Expectation {
            kind: self.kind,
            mdx,
            expected,
            delta: None,
        })
    }
}

/// Reads a numeric literal with an optional sign and type suffix.
fn number(tokens: &Tokens) -> Option<f64> {
    match tokens {
        [(Token::Symbol('-'), _), rest @ ..] => number(rest).map(|value| -value),
        [(Token::Number(text), _)] => text.trim_end_matches(['d', 'D', 'f', 'F']).parse().ok(),
        _ => None,
    }
}

fn value_query(expression: &str, cube: &str) -> String {
    let cube = if cube.contains(' ') && !cube.starts_with('[') {
        format!("[{cube}]")
    } else {
        cube.to_owned()
    };
    format!(
        "with member [Measures].[Foo] as '{}' select {{[Measures].[Foo]}} on columns from {cube}",
        expression.replace('\'', "''")
    )
}

/// Finds the methods of a class with their bodies.
fn test_methods(tokens: &Tokens) -> Vec<(String, Range<usize>)> {
    let mut methods = Vec::new();
    let mut depth = 0;
    let mut index = 0;
    while index < tokens.len() {
        match &tokens[index].0 {
            Token::Symbol('{') => depth += 1,
            Token::Symbol('}') => depth -= 1,
            Token::Word(name) if depth == 1 && index > 0 => {
                let is_method = tokens[index - 1].0.is_word("void")
                    && tokens
                        .get(index + 1)
                        .is_some_and(|(token, _)| token.is('('));
                let body = is_method
                    .then(|| closing(tokens, index + 1))
                    .flatten()
                    .and_then(|end| {
                        (end..tokens.len())
                            .find(|index| matches!(tokens[*index].0, Token::Symbol('{' | ';')))
                    })
                    .filter(|open| tokens[*open].0.is('{'));
                if let Some(open) = body {
                    if let Some(close) = closing(tokens, open) {
                        methods.push((name.clone(), open + 1..close));
                        index = close;
                    }
                }
            }
            _ => {}
        }
        index += 1;
    }
    methods
}

/// Whether the class itself, not a class nested in it, supplies another default context.
///
/// An override that falls back to the inherited context is not a replacement; the test then
/// calls `setTestContext` before it uses another one.
fn replaces_context(tokens: &Tokens) -> bool {
    let mut depth = 0;
    for index in 0..tokens.len() {
        match &tokens[index].0 {
            Token::Symbol('{') => depth += 1,
            Token::Symbol('}') => depth -= 1,
            Token::Word(word) if word == "getTestContext" && depth == 1 => {
                let Some(open) = (index..tokens.len()).find(|index| tokens[*index].0.is('{'))
                else {
                    continue;
                };
                let body = open..closing(tokens, open).unwrap_or(open);
                let falls_back = tokens[body].iter().any(|(token, _)| token.is_word("super"));
                if index > 0 && tokens[index - 1].0.is_word("TestContext") {
                    return !falls_back;
                }
            }
            _ => {}
        }
    }
    false
}

/// Name and value range of the declaration whose type is at `index`.
fn initializer(tokens: &Tokens, index: usize) -> Option<(&str, Range<usize>)> {
    let name = tokens.get(index + 1)?.0.word()?;
    tokens
        .get(index + 2)?
        .0
        .is('=')
        .then(|| (name, index + 3..statement_end(tokens, index + 3)))
}

fn statement_end(tokens: &Tokens, start: usize) -> usize {
    let mut index = start;
    while index < tokens.len() && !tokens[index].0.is(';') {
        index = match tokens[index].0 {
            Token::Symbol('(' | '{' | '[') => closing(tokens, index).unwrap_or(tokens.len()),
            _ => index + 1,
        };
        index += usize::from(index < tokens.len() && is_closing(&tokens[index].0));
    }
    index.min(tokens.len())
}

fn is_closing(token: &Token) -> bool {
    matches!(token, Token::Symbol(')' | '}' | ']'))
}

/// Index of the bracket that closes the one at `open`.
fn closing(tokens: &Tokens, open: usize) -> Option<usize> {
    let mut depth = 0;
    for (index, (token, _)) in tokens.iter().enumerate().skip(open) {
        match token {
            Token::Symbol('(' | '{' | '[') => depth += 1,
            token if is_closing(token) => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

fn opening(tokens: &Tokens, close: usize) -> Option<usize> {
    let mut depth = 0;
    for index in (0..=close).rev() {
        match &tokens[index].0 {
            token if is_closing(token) => depth += 1,
            Token::Symbol('(' | '{' | '[') => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_arguments(tokens: &Tokens) -> Vec<&Tokens> {
    let mut arguments = Vec::new();
    let mut start = 0;
    let mut depth = 0;
    for (index, (token, _)) in tokens.iter().enumerate() {
        match token {
            Token::Symbol('(' | '{' | '[') => depth += 1,
            token if is_closing(token) => depth -= 1,
            Token::Symbol(',') if depth == 0 => {
                arguments.push(&tokens[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    arguments.push(&tokens[start..]);
    arguments
}

/// Range of the expression before the dot that precedes the call at `index`.
fn receiver(tokens: &Tokens, index: usize) -> Range<usize> {
    if index == 0 || !tokens[index - 1].0.is('.') {
        return index..index;
    }
    let end = index - 1;
    let mut start = end;
    // One link of the chain at a time: a name, or a name with arguments.
    while let Some(last) = start.checked_sub(1) {
        let mut link = last;
        if tokens[link].0.is(')') {
            match opening(tokens, link) {
                Some(open) if open > 0 && tokens[open - 1].0.word().is_some() => link = open - 1,
                Some(open) => return open..end,
                None => break,
            }
        }
        if tokens[link].0.word().is_none() {
            break;
        }
        start = link;
        if start == 0 || !tokens[start - 1].0.is('.') {
            break;
        }
        start -= 1;
    }
    start..end
}

fn block_kind(tokens: &Tokens, open: usize) -> Block {
    let no_branch = Block {
        is_branch: false,
        checks_properties: false,
    };
    let Some(previous) = open.checked_sub(1) else {
        return no_branch;
    };
    if tokens[previous].0.is_word("else") {
        return Block {
            is_branch: true,
            ..no_branch
        };
    }
    let Some(condition) = tokens[previous]
        .0
        .is(')')
        .then(|| opening(tokens, previous))
        .flatten()
        .filter(|start| *start > 0)
    else {
        return no_branch;
    };
    let keyword = &tokens[condition - 1].0;
    Block {
        is_branch: keyword.is_word("if") || keyword.is_word("switch"),
        checks_properties: keyword.is_word("if")
            && tokens[condition..previous].iter().any(is_property_word),
    }
}

fn is_property_word((token, _): &(Token, usize)) -> bool {
    token
        .word()
        .is_some_and(|word| PROPERTY_WORDS.contains(&word))
}

/// Whether the token at `index` is the `set` of a statement that changes a Mondrian property.
fn sets_property(tokens: &Tokens, index: usize) -> bool {
    let is_call = tokens[index].0.is_word("set")
        && index > 0
        && tokens[index - 1].0.is('.')
        && tokens
            .get(index + 1)
            .is_some_and(|(token, _)| token.is('('));
    is_call
        && tokens[..index]
            .iter()
            .rev()
            .take_while(|(token, _)| !matches!(token, Token::Symbol(';' | '{' | '}')))
            .any(is_property_word)
}
